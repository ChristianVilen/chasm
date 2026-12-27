//! Shell integration: starts a terminal's zsh or bash so that it marks its
//! prompts and commands with OSC 133, which is how a command that finished
//! is known. The scripts are in `shell-integration/`; chasmd writes them to
//! its data directory and points the shell at them, and the user's own
//! files stay as they are.
//!
//! - zsh reads `.zshenv` from `ZDOTDIR`, which names the script's directory
//!   until the script puts it back.
//! - bash 4 and later reads the file `ENV` names when it starts in POSIX
//!   mode, and stays the login shell it is started as.
//! - bash 3, macOS's own, ignores `ENV`. It takes the script as `--rcfile`,
//!   which only a shell that isn't a login shell reads.
//!
//! Where the script can't be loaded, or the shell would start differently
//! with it, the shell starts without it. fish 4 sends the marks itself.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const ZSH: &str = include_str!("../shell-integration/zshenv.zsh");
const BASH: &str = include_str!("../shell-integration/bash.sh");
/// Tell the scripts the values of `ZDOTDIR` and `ENV` they put back.
const ZDOTDIR_ENV: &str = "CHASM_ZDOTDIR";
const BASH_ENV: &str = "CHASM_BASH_ENV";
/// The system's own `.zshenv`, read before the one `ZDOTDIR` leads to.
const GLOBAL_ZSHENV: [&str; 2] = ["/etc/zshenv", "/etc/zsh/zshenv"];
/// How long bash may take to tell its version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(1);

/// The arguments to start login shell `shell` with, `env` changed to match:
/// with its script if it has one, else plain. The scripts are kept in
/// `data_dir`.
pub(crate) fn login(
    data_dir: &Path,
    shell: &str,
    env: &mut BTreeMap<String, String>,
) -> Vec<String> {
    let plain = || vec![shell.to_owned(), "-l".to_owned()];
    let dir = data_dir.join("shell-integration");
    let args = match Path::new(shell).file_name().and_then(|n| n.to_str()) {
        Some("zsh") => zsh(&dir, shell, env),
        Some("bash") => bash(&dir, shell, env),
        _ => Ok(None),
    };
    match args {
        Ok(Some(args)) => args,
        Ok(None) => plain(),
        Err(e) => {
            eprintln!("chasmd: {shell} starts without shell integration: {e}");
            plain()
        }
    }
}

fn zsh(
    dir: &Path,
    shell: &str,
    env: &mut BTreeMap<String, String>,
) -> io::Result<Option<Vec<String>>> {
    // One that sets ZDOTDIR leads zsh past the script, or finds it set and
    // leaves out the user's directory.
    let sets_zdotdir = |path| fs::read(path).is_ok_and(|text| contains(&text, "ZDOTDIR"));
    if GLOBAL_ZSHENV.into_iter().any(sets_zdotdir) {
        return Ok(None);
    }
    // zsh offers to create startup files if there are none, and would take
    // the script for one. macOS's doesn't offer.
    let asks = !(cfg!(target_os = "macos") && shell == "/bin/zsh");
    let home = env.get("ZDOTDIR").or_else(|| env.get("HOME"));
    let has_files = home.is_some_and(|home| {
        [".zshenv", ".zprofile", ".zshrc", ".zlogin"]
            .iter()
            .any(|name| Path::new(home).join(name).exists())
    });
    if asks && !has_files {
        return Ok(None);
    }
    let dir = dir.join("zsh");
    install(&dir.join(".zshenv"), ZSH)?;
    let zdotdir = utf8(&dir)?;
    if let Some(own) = env.insert("ZDOTDIR".to_owned(), zdotdir) {
        env.insert(ZDOTDIR_ENV.to_owned(), own);
    }
    Ok(Some(vec![shell.to_owned(), "-l".to_owned()]))
}

fn bash(
    dir: &Path,
    shell: &str,
    env: &mut BTreeMap<String, String>,
) -> io::Result<Option<Vec<String>>> {
    let script = dir.join("bash.sh");
    let path = utf8(&script)?;
    let args = match bash_version(Path::new(shell))? {
        ..3 => return Ok(None),
        3 => {
            let home = env.get("HOME").map(Path::new);
            if home.is_none_or(tells_login_shells) {
                return Ok(None);
            }
            vec![shell.to_owned(), "--rcfile".to_owned(), path]
        }
        4.. => {
            // bash expands the value of ENV.
            if path.contains(['$', '`', '\\', '"']) {
                return Err(io::Error::other(format!("bash can't be given {path}")));
            }
            if let Some(own) = env.insert("ENV".to_owned(), path) {
                env.insert(BASH_ENV.to_owned(), own);
            }
            vec![shell.to_owned(), "--posix".to_owned(), "-l".to_owned()]
        }
    };
    install(&script, BASH).inspect_err(|_| {
        // Plain bash gets the ENV it would have had.
        match env.remove(BASH_ENV) {
            Some(own) => env.insert("ENV".to_owned(), own),
            None => env.remove("ENV"),
        };
    })?;
    Ok(Some(args))
}

/// Whether the startup files under `home` depend on bash being a login
/// shell, or it has one that only a login shell reads as it exits.
fn tells_login_shells(home: &Path) -> bool {
    home.join(".bash_logout").exists()
        || [".bash_profile", ".bash_login", ".profile", ".bashrc"]
            .iter()
            .any(|name| fs::read(home.join(name)).is_ok_and(|text| contains(&text, "login_shell")))
}

fn contains(text: &[u8], word: &str) -> bool {
    memchr::memmem::find(text, word.as_bytes()).is_some()
}

fn utf8(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("{} is not UTF-8", path.display())))
}

/// Makes `path` hold `text`, unless it does. A shell starting meanwhile
/// reads the old file or the new one, whole.
fn install(path: &Path, text: &str) -> io::Result<()> {
    if fs::read(path).is_ok_and(|have| have == text.as_bytes()) {
        return Ok(());
    }
    let dir = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    io::Write::write_all(&mut file, text.as_bytes())?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// The major version of the bash at `shell`, asked once for as long as the
/// file stays the same.
fn bash_version(shell: &Path) -> io::Result<u32> {
    type Known = HashMap<PathBuf, (SystemTime, u64, u32)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let meta = fs::metadata(shell)?;
    let (modified, len) = (meta.modified()?, meta.len());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_default();
    if let Some((m, l, version)) = known.get(shell)
        && (*m, *l) == (modified, len)
    {
        return Ok(*version);
    }
    let version = ask_bash_version(shell)?;
    known.insert(shell.to_owned(), (modified, len, version));
    Ok(version)
}

fn ask_bash_version(shell: &Path) -> io::Result<u32> {
    let mut out = tempfile::tempfile()?;
    let mut child = chasm_core::spawn::spawn(
        Command::new(shell)
            .args(["--norc", "--noprofile", "-c", "echo \"$BASH_VERSINFO\""])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(Stdio::null()),
    )?;
    let deadline = Instant::now() + VERSION_TIMEOUT;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("it doesn't tell its version"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut text = String::new();
    io::Seek::rewind(&mut out)?;
    io::Read::read_to_string(&mut out, &mut text)?;
    text.trim()
        .parse()
        .map_err(|_| io::Error::other("it doesn't tell its version"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> BTreeMap<String, String> {
        vars.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// An executable named `bash` that says it is `version`.
    fn fake_bash(dir: &Path, version: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("bash");
        fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn zsh_is_led_to_the_script_and_told_the_users_zdotdir() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_str().unwrap();
        let mut vars = env(&[("HOME", home)]);
        // Without startup files zsh is left to offer them.
        assert_eq!(login(tmp.path(), "/opt/zsh", &mut vars), ["/opt/zsh", "-l"]);
        assert_eq!(vars, env(&[("HOME", home)]));

        fs::write(tmp.path().join(".zshrc"), "").unwrap();
        if GLOBAL_ZSHENV.iter().any(|p| Path::new(p).exists()) {
            return;
        }
        let dir = tmp.path().join("shell-integration/zsh");
        assert_eq!(login(tmp.path(), "/opt/zsh", &mut vars), ["/opt/zsh", "-l"]);
        assert_eq!(
            vars,
            env(&[("HOME", home), ("ZDOTDIR", dir.to_str().unwrap())])
        );
        assert_eq!(fs::read_to_string(dir.join(".zshenv")).unwrap(), ZSH);

        let mut vars = env(&[("ZDOTDIR", home)]);
        login(tmp.path(), "/opt/zsh", &mut vars);
        assert_eq!(vars[ZDOTDIR_ENV], home);
    }

    #[test]
    fn bash_is_started_by_its_version() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("shell-integration/bash.sh");
        let script = script.to_str().unwrap();
        let home = tmp.path().to_str().unwrap();
        for (version, args) in [
            ("5", vec!["--posix", "-l"]),
            ("3", vec!["--rcfile", script]),
            ("2", vec!["-l"]),
            ("what", vec!["-l"]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let shell = fake_bash(dir.path(), version);
            let mut vars = env(&[("HOME", home), ("ENV", "own")]);
            assert_eq!(login(tmp.path(), &shell, &mut vars)[1..], args, "{version}");
            let posix = version == "5";
            assert_eq!(vars["ENV"], if posix { script } else { "own" });
            assert_eq!(vars.contains_key(BASH_ENV), posix);
        }
        // What bash 3 can't be told, it is left to do itself.
        let dir = tempfile::tempdir().unwrap();
        let shell = fake_bash(dir.path(), "3");
        fs::write(tmp.path().join(".bashrc"), "shopt -q login_shell && x").unwrap();
        let mut vars = env(&[("HOME", home)]);
        assert_eq!(login(tmp.path(), &shell, &mut vars)[1..], ["-l"]);
    }

    #[test]
    fn a_shell_starts_plain_when_its_script_cant_be_written() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("shell-integration"), "a file").unwrap();
        fs::write(tmp.path().join(".zshrc"), "").unwrap();
        let shell = fake_bash(tmp.path(), "5");
        let vars = env(&[("HOME", tmp.path().to_str().unwrap()), ("ENV", "own")]);
        for shell in [shell.as_str(), "/opt/zsh", "/opt/fish"] {
            let mut changed = vars.clone();
            assert_eq!(login(tmp.path(), shell, &mut changed), [shell, "-l"]);
            assert_eq!(changed, vars, "{shell}");
        }
    }
}
