//! The user's login shell environment, for a chasmd started outside it.
//!
//! An app launched from a Linux desktop entry has the session's
//! environment, and one opened from Finder or the Dock on macOS has
//! launchd's, whose `PATH` is `/usr/bin:/bin:/usr/sbin:/sbin`. Either
//! often lacks what the user's shell startup files add, such as
//! `~/.local/bin`, where Claude Code's installer puts `claude`. chasmd
//! finds harnesses on its own `PATH` and passes it to every terminal and
//! agent it starts, so it takes `PATH`, and variables its children would
//! inherit that it lacks, from the user's login and interactive shell once,
//! at startup, whichever process started it.
//!
//! A shell whose startup files hang, fail or print no environment is given
//! up on after [`TIMEOUT`]; chasmd then keeps the `PATH` it has, with the
//! user's usual install directories added.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use memchr::memmem;

/// `1` has chasmd take its login shell's environment, `0` stops it. Unset,
/// it does when it is an installed app's chasmd: one with the installed
/// Linux tree's `.chasm-channel` beside it, or in a macOS `.app` bundle.
pub const SHELL_ENV: &str = "CHASM_SHELL_ENV";
/// Set in the environment of the shell chasmd reads, so the user's startup
/// files can tell and skip what shouldn't run there.
pub const RESOLVING_ENV: &str = "CHASM_RESOLVING_SHELL_ENV";
/// How long the shell's startup files may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Brackets the environment the shell prints, apart from anything its
/// startup files print.
const MARK: &str = "__CHASM_SHELL_ENV_5f1c9e__";
/// Directories under the home directory user tools are often installed
/// to, with OpenCode's installer's own, added when the shell can't be read and after the shell's own
/// `PATH`.
const USER_BIN_DIRS: [&str; 3] = [".local/bin", ".cargo/bin", ".opencode/bin"];
/// Homebrew's directories, added after [`USER_BIN_DIRS`] on macOS.
const SYSTEM_BIN_DIRS: &[&str] = if cfg!(target_os = "macos") {
    &["/opt/homebrew/bin", "/usr/local/bin"]
} else {
    &[]
};

/// Whether this chasmd takes its login shell's environment: see
/// [`SHELL_ENV`].
pub fn wanted() -> bool {
    match std::env::var_os(SHELL_ENV) {
        Some(v) if v == "1" => true,
        Some(v) if v == "0" => false,
        _ => chasm_core::executable().is_ok_and(|exe| {
            exe.with_file_name(".chasm-channel").is_file()
                || chasm_core::channel::bundle_info_plist(&exe).is_some()
        }),
    }
}

/// Takes `PATH`, and the variables [`crate::launch`] passes to children
/// that this process lacks, from the user's login shell; logs what it did.
///
/// # Safety
///
/// Sets this process's environment: no other thread may be running.
pub unsafe fn adopt() {
    let started = Instant::now();
    let shell = login_shell();
    let captured = match &shell {
        Some(shell) => capture(shell, TIMEOUT),
        None => Err("no login shell".to_owned()),
    };
    let shown = shell.as_deref().unwrap_or(Path::new("?")).display();
    let shell_path = match &captured {
        Ok(vars) => {
            eprintln!(
                "chasmd: took PATH from {shown} in {} ms",
                started.elapsed().as_millis()
            );
            vars.iter()
                .find(|(k, _)| k == "PATH")
                .map(|(_, v)| v.as_os_str())
        }
        Err(e) => {
            eprintln!("chasmd: cannot read the environment of {shown}: {e}; keeping PATH");
            None
        }
    };
    let path = merged_path(
        shell_path,
        std::env::var_os("PATH").as_deref(),
        std::env::home_dir().as_deref(),
    );
    // SAFETY: the caller guarantees no other thread runs.
    unsafe { std::env::set_var("PATH", path) };
    for (key, value) in captured.iter().flatten() {
        let Some(name) = key.to_str() else { continue };
        if name != "PATH" && std::env::var_os(key).is_none() && crate::launch::inherits(name) {
            // SAFETY: as above.
            unsafe { std::env::set_var(key, value) };
        }
    }
}

/// The user's shell: `SHELL`, else the password database's.
fn login_shell() -> Option<PathBuf> {
    let shell = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|s| s.is_absolute())
        .or_else(passwd_shell)?;
    let name = shell.file_name()?;
    (name != "nologin" && name != "false").then_some(shell)
}

fn passwd_shell() -> Option<PathBuf> {
    // SAFETY: getpwuid's result is read at once, before anything else
    // could call it again; chasmd has no other thread yet.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*pw).pw_shell).to_bytes();
        Some(PathBuf::from(OsStr::from_bytes(shell))).filter(|s| s.is_absolute())
    }
}

/// The environment `shell`, run as a login and interactive shell, has
/// once its startup files have run; an error if it takes longer than
/// `timeout`, fails, or prints none. The shell and whatever its startup
/// files started in its process group are killed on timeout.
pub fn capture(shell: &Path, timeout: Duration) -> Result<Vec<(OsString, OsString)>, String> {
    let mut out = tempfile::tempfile().map_err(|e| format!("cannot make a temporary file: {e}"))?;
    let script = format!("printf '%s' {MARK}; env -0; printf '%s' {MARK}");
    let mut child = chasm_core::spawn::spawn(
        Command::new(shell)
            .args(["-l", "-i", "-c", &script])
            .env(RESOLVING_ENV, "1")
            .stdin(Stdio::null())
            .stdout(out.try_clone().map_err(|e| e.to_string())?)
            .stderr(Stdio::null())
            // Its own group, which a timeout ends whole, and no terminal.
            .process_group(0),
    )
    .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                // SAFETY: killpg on the group the child leads.
                unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                let _ = child.wait();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut bytes = Vec::new();
    out.rewind()
        .and_then(|()| out.read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    match parse(&bytes) {
        Some(vars) if vars.iter().any(|(k, _)| k == "PATH") => Ok(vars),
        _ if !status.success() => Err(format!("it exited with {status}")),
        _ => Err("it printed no environment".to_owned()),
    }
}

/// The variables of `env -0`'s output between the first two [`MARK`]s
/// in `out`.
fn parse(out: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let mark = memmem::Finder::new(MARK.as_bytes());
    let start = mark.find(out)? + mark.needle().len();
    let end = start + mark.find(&out[start..])?;
    Some(
        out[start..end]
            .split(|b| *b == 0)
            .filter_map(|entry| {
                let eq = entry.iter().position(|b| *b == b'=')?;
                (eq > 0).then(|| {
                    (
                        OsStr::from_bytes(&entry[..eq]).to_owned(),
                        OsStr::from_bytes(&entry[eq + 1..]).to_owned(),
                    )
                })
            })
            .collect(),
    )
}

/// The `PATH` chasmd runs with: the shell's, if read, then the directories
/// of `inherited` it lacks, then the user's usual install directories
/// under `home`, then [`SYSTEM_BIN_DIRS`]. Only absolute directories,
/// each once.
fn merged_path(shell: Option<&OsStr>, inherited: Option<&OsStr>, home: Option<&Path>) -> OsString {
    let inherited = inherited
        .filter(|p| !p.is_empty())
        .unwrap_or(OsStr::new("/usr/local/bin:/usr/bin:/bin"));
    let user = home
        .into_iter()
        .flat_map(|home| USER_BIN_DIRS.map(|dir| home.join(dir)))
        .chain(SYSTEM_BIN_DIRS.iter().map(PathBuf::from));
    let mut dirs: Vec<PathBuf> = Vec::new();
    let all = shell
        .into_iter()
        .chain([inherited])
        .flat_map(std::env::split_paths)
        .chain(user);
    for dir in all {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| inherited.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn shell(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-shell");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn parses_between_the_marks() {
        let out = format!("motd {MARK}PATH=/a:/b\0EMPTY=\0X=1=2\0junk\0{MARK}bye");
        let vars = parse(out.as_bytes()).unwrap();
        let vars: Vec<_> = vars
            .iter()
            .map(|(k, v)| (k.to_str().unwrap(), v.to_str().unwrap()))
            .collect();
        assert_eq!(vars, [("PATH", "/a:/b"), ("EMPTY", ""), ("X", "1=2")]);
        assert!(parse(b"no marks").is_none());
        assert!(parse(format!("{MARK}PATH=/a").as_bytes()).is_none());
        assert_eq!(parse(format!("{MARK}{MARK}").as_bytes()), Some(Vec::new()));
    }

    #[test]
    fn the_shells_path_leads_and_nothing_inherited_is_lost() {
        let home = Path::new("/home/u");
        let system: String = SYSTEM_BIN_DIRS.iter().map(|d| format!(":{d}")).collect();
        let path = merged_path(
            Some(OsStr::new("/home/u/.local/bin:/usr/bin:relative")),
            Some(OsStr::new("/usr/bin:/opt/app")),
            Some(home),
        );
        assert_eq!(
            path.to_str().unwrap(),
            format!(
                "/home/u/.local/bin:/usr/bin:/opt/app:/home/u/.cargo/bin:/home/u/.opencode/bin{system}"
            )
        );
        let path = merged_path(None, None, Some(home));
        let system = system.replace(":/usr/local/bin", "");
        assert_eq!(
            path.to_str().unwrap(),
            format!(
                "/usr/local/bin:/usr/bin:/bin:/home/u/.local/bin:/home/u/.cargo/bin:/home/u/.opencode/bin{system}"
            )
        );
    }

    /// The shell runs as a login and interactive one, and what its
    /// startup files print around the environment is ignored.
    #[test]
    fn reads_a_login_shells_environment() {
        let dir = tempfile::tempdir().unwrap();
        let sh = shell(
            dir.path(),
            r#"[ "$1 $2 $3" = "-l -i -c" ] || exit 9
echo "welcome"
PATH="/from/rc:$PATH" FROM_RC=yes exec /bin/sh -c "$4""#,
        );
        let vars = capture(&sh, Duration::from_secs(10)).unwrap();
        let get = |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert!(
            get("PATH")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("/from/rc:"),
            "{vars:?}"
        );
        assert_eq!(get("FROM_RC").unwrap(), "yes");
        assert_eq!(get(RESOLVING_ENV).unwrap(), "1");
    }

    #[test]
    fn a_hanging_shell_is_given_up_on() {
        let dir = tempfile::tempdir().unwrap();
        let sh = shell(dir.path(), "sleep 30 & sleep 30");
        let started = Instant::now();
        let e = capture(&sh, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_broken_shell_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sh = shell(dir.path(), "echo oops; exit 3");
        let e = capture(&sh, Duration::from_secs(10)).unwrap_err();
        assert!(e.contains("exited"), "{e}");
        assert!(capture(&dir.path().join("missing"), Duration::from_secs(1)).is_err());
    }
}
