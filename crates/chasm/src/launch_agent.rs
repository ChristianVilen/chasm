//! `chasm ctl launch-agent`: a per-user LaunchAgent that runs the channel's
//! chasmd under launchd, from login on.
//!
//! The job runs the chasmd next to this `chasm` (or `CHASMD_BIN`) by its
//! resolved path, so replacing the bundle at that path in one rename
//! upgrades the job with no new registration. It is a plist in
//! `~/Library/LaunchAgents` loaded with `launchctl bootstrap`, which works
//! without a Developer ID signature or a Login Items approval.
//!
//! While the job is loaded, the app and `chasm ctl start` start chasmd with
//! `launchctl kickstart` ([`daemon::kickstart_launch_agent`]) rather than
//! as their own child, so a chasmd that replaced an older one stays under
//! launchd too; without the job they start it themselves. `chasmd.lock`
//! decides who serves the channel either way.
//!
//! `install` unloads the job to replace it. It holds `chasmd.lock` from the
//! old chasmd's exit until the new job is loaded ([`swap`]), so a client
//! that is open meanwhile sees a chasmd starting and starts none itself.
//!
//! `KeepAlive` has launchd restart chasmd after any unsuccessful exit: a
//! crash, a panic, `kill -9`, or a start that fails, which it retries
//! every ten seconds. A clean exit leaves it stopped until a client starts
//! it again: after `chasm ctl stop`, after `ShutdownForUpgrade`, and when
//! the job starts while another chasmd holds the channel, which a chasmd with
//! [`LAUNCH_AGENT_ENV`] in its environment treats as success.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chasm_config::CONFIG_ENV;
use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};
use chasm_core::daemon::{self, DaemonLock, LAUNCH_AGENT_ENV};
use clap::Subcommand;

#[derive(Subcommand)]
pub enum LaunchAgent {
    /// Write the channel's LaunchAgent plist for the chasmd next to this
    /// chasm and load it, replacing a loaded one; chasmd starts now if the
    /// channel has none running
    Install,
    /// Unload the channel's LaunchAgent and delete its plist; a chasmd it
    /// started stops, leaving its shims running
    Uninstall,
    /// Print the channel's label and plist and whether launchd has the job
    Status,
}

/// How long `install` waits for launchd to let go of a job it unloads.
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(5);

/// How long [`swap`] waits for the lock once the job is unloaded. Its chasmd
/// has exited by then, so a lock still held is another chasmd's.
const LOCK_TIMEOUT: Duration = Duration::from_millis(200);

/// `launchctl print`'s exit status for a service the domain doesn't have.
const LAUNCHCTL_NOT_FOUND: i32 = 113;

pub fn run(paths: &ChannelPaths, command: LaunchAgent) -> Result<()> {
    let home = std::env::home_dir().context("cannot determine the home directory")?;
    let agent = Agent::new(paths, &home);
    match command {
        LaunchAgent::Install => {
            let chasmd = daemon::chasmd_bin()?;
            let chasmd = fs::canonicalize(&chasmd)
                .with_context(|| format!("cannot find chasmd at {}", chasmd.display()))?;
            daemon::ensure_data_dir(&paths.data_dir)?;
            let dir = agent.plist.parent().expect("the plist has a directory");
            fs::create_dir_all(dir)?;
            let path = std::env::var("PATH").unwrap_or_default();
            let config_home = std::env::var("XDG_CONFIG_HOME").ok();
            let config = config_file(std::env::var_os(CONFIG_ENV), std::env::current_dir)?;
            let plist = render(
                paths,
                &agent.label,
                &chasmd,
                &path,
                config_home.as_deref(),
                config.as_deref(),
            );
            let tmp = agent
                .plist
                .with_extension(format!("plist.{}.tmp", std::process::id()));
            write_new(&tmp, &plist)?;
            let unload = || {
                let installed = agent.unload().and_then(|()| {
                    fs::rename(&tmp, &agent.plist)
                        .with_context(|| format!("cannot write {}", agent.plist.display()))
                });
                if installed.is_err() {
                    let _ = fs::remove_file(&tmp);
                }
                installed
            };
            swap(&paths.data_dir, unload, || agent.load())?;
            agent.print();
            println!("chasmd={}", chasmd.display());
        }
        LaunchAgent::Uninstall => {
            agent.unload()?;
            match fs::remove_file(&agent.plist) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).context(format!("cannot remove {}", agent.plist.display()));
                }
            }
            agent.print();
        }
        LaunchAgent::Status => agent.print(),
    }
    Ok(())
}

/// Runs `unload`, which ends the job's chasmd, then `load`, which has
/// launchd start the new one, holding the channel's lock in between: with no
/// job loaded, a client that finds the lock free starts a chasmd outside
/// launchd. The new chasmd waits for the lock
/// ([`daemon::LAUNCH_AGENT_WAIT`]). The lock ends with this process, so an
/// install that dies halfway leaves the start to the clients.
///
/// A chasmd launchd doesn't run keeps the lock and is left running.
fn swap(
    data_dir: &Path,
    unload: impl FnOnce() -> Result<()>,
    load: impl FnOnce() -> Result<()>,
) -> Result<()> {
    // Already waiting when the old chasmd exits, ahead of polling clients.
    // Once `lock` is gone, a lock taken late is dropped at once.
    let (tx, lock) = mpsc::sync_channel(0);
    let dir = data_dir.to_owned();
    std::thread::spawn(move || tx.send(DaemonLock::acquire(&dir)));
    unload()?;
    let _held = lock.recv_timeout(LOCK_TIMEOUT);
    load()
}

struct Agent {
    label: String,
    plist: PathBuf,
    /// `gui/<uid>`
    domain: String,
}

impl Agent {
    fn new(paths: &ChannelPaths, home: &Path) -> Self {
        let label = daemon::launch_agent_label(paths);
        Self {
            plist: home
                .join("Library/LaunchAgents")
                .join(format!("{label}.plist")),
            domain: format!("gui/{}", paths.uid()),
            label,
        }
    }

    fn target(&self) -> String {
        format!("{}/{}", self.domain, self.label)
    }

    /// The job's PID if launchd has it loaded: `Some(None)` when loaded but
    /// not running. Any failure other than launchd not finding the job is
    /// an error.
    fn loaded(&self) -> Result<Option<Option<u32>>> {
        let out = launchctl(&["print", &self.target()])?;
        if out.status.code() == Some(LAUNCHCTL_NOT_FOUND) {
            return Ok(None);
        }
        if !out.status.success() {
            bail!(
                "launchctl print {}: {}",
                self.target(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let pid = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("pid = "))
            .and_then(|pid| pid.parse().ok());
        Ok(Some(pid))
    }

    /// Unloads the job if loaded and waits until launchd has let go of it,
    /// since a `bootstrap` right after a `bootout` can otherwise fail.
    fn unload(&self) -> Result<()> {
        if self.loaded()?.is_none() {
            return Ok(());
        }
        let out = launchctl(&["bootout", &self.target()])?;
        let deadline = Instant::now() + UNLOAD_TIMEOUT;
        while self.loaded()?.is_some() {
            if Instant::now() >= deadline {
                bail!(
                    "launchctl bootout {} did not unload it: {}",
                    self.target(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    fn load(&self) -> Result<()> {
        let out = launchctl(&["bootstrap", &self.domain, &path_str(&self.plist)?])?;
        if !out.status.success() {
            bail!(
                "launchctl bootstrap {}: {}",
                self.plist.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }

    fn print(&self) {
        println!("label={}", self.label);
        println!("plist={}", self.plist.display());
        println!("plist_exists={}", self.plist.exists());
        match self.loaded() {
            Ok(Some(pid)) => {
                println!("loaded=true");
                if let Some(pid) = pid {
                    println!("pid={pid}");
                }
            }
            Ok(None) => println!("loaded=false"),
            Err(e) => println!("loaded=unknown ({e:#})"),
        }
    }
}

fn launchctl(args: &[&str]) -> Result<Output> {
    Command::new("/bin/launchctl")
        .args(args)
        .output()
        .context("cannot run launchctl")
}

/// Writes `contents` to a file that must not exist yet, so a leftover file
/// or a symlink at `path` is never followed or truncated.
fn write_new(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    file.write_all(contents.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

fn path_str(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("{} is not UTF-8", path.display()))
}

/// The installing shell's [`CONFIG_ENV`], `cwd` making a relative one
/// absolute, as chasmd runs elsewhere; `None` when unset or empty. The file
/// needn't exist.
fn config_file(
    var: Option<OsString>,
    cwd: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<Option<PathBuf>> {
    let Some(file) = var.filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return Ok(None);
    };
    if file.is_absolute() {
        return Ok(Some(file));
    }
    let cwd = cwd().context("cannot read the current directory")?;
    Ok(Some(cwd.join(file)))
}

/// The job's plist: chasmd on the channel, with `path` as its `PATH` so it
/// finds `claude` and the tools agents run where the installing shell
/// does, and `config_home` as its `XDG_CONFIG_HOME` and `config` as its
/// [`CONFIG_ENV`] so it reads the config file `chasm config` there edits,
/// logging where a chasmd the app starts does.
fn render(
    paths: &ChannelPaths,
    label: &str,
    chasmd: &Path,
    path: &str,
    config_home: Option<&str>,
    config: Option<&Path>,
) -> String {
    let log = paths.data_dir.join(daemon::LOG_FILE);
    let s = |value: &str| format!("<string>{}</string>", escape(value));
    let var = |key: &str, value: &str| format!("\n    <key>{key}</key>\n    {}", s(value));
    let config_home = config_home
        .filter(|dir| Path::new(dir).is_absolute())
        .map(|dir| var("XDG_CONFIG_HOME", dir))
        .unwrap_or_default();
    let config = config
        .map(|file| var(CONFIG_ENV, &file.to_string_lossy()))
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  {label}
  <key>ProgramArguments</key>
  <array>
    {chasmd}
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>{channel_env}</key>
    {channel}
    <key>{agent_env}</key>
    <string>1</string>
    <key>PATH</key>
    {path}{config_home}{config}
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ProcessType</key>
  <string>Interactive</string>
  <key>StandardOutPath</key>
  {log}
  <key>StandardErrorPath</key>
  {log}
</dict>
</plist>
"#,
        label = s(label),
        chasmd = s(&chasmd.to_string_lossy()),
        channel_env = CHANNEL_ENV,
        agent_env = LAUNCH_AGENT_ENV,
        channel = s(paths.channel.as_str()),
        path = s(path),
        log = s(&log.to_string_lossy()),
    )
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use chasm_core::channel::Channel;

    use super::*;

    fn free(dir: &Path) -> bool {
        DaemonLock::try_acquire(dir).unwrap().is_some()
    }

    #[test]
    fn a_swap_holds_the_lock_from_the_old_chasmds_exit_until_the_job_is_loaded() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let old = DaemonLock::try_acquire(dir).unwrap().unwrap();
        let unload = || {
            // Long enough for the waiter to be there first, as it is
            // while a chasmd shuts down.
            std::thread::sleep(Duration::from_millis(100));
            drop(old);
            Ok(())
        };
        let load = || {
            assert!(!free(dir), "a client would start a chasmd of its own");
            Ok(())
        };
        swap(dir, unload, load).unwrap();
        assert!(free(dir), "the job's chasmd can't start");
    }

    #[test]
    fn a_swap_that_fails_lets_go_of_the_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let failed = swap(dir, || Ok(()), || bail!("no bootstrap"));
        assert_eq!(failed.unwrap_err().to_string(), "no bootstrap");
        assert!(free(dir));
    }

    #[test]
    fn a_swap_goes_on_beside_a_chasmd_launchd_doesnt_run() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let other = DaemonLock::try_acquire(dir).unwrap().unwrap();
        let mut loaded = false;
        let load = || {
            loaded = true;
            Ok(())
        };
        swap(dir, || Ok(()), load).unwrap();
        assert!(loaded);
        assert!(!free(dir), "the other chasmd still serves");
        drop(other);
    }

    #[test]
    fn plist_names_the_channel_and_escapes_paths() {
        let paths = ChannelPaths::new(Channel::parse("pkg-1").unwrap(), Path::new("/Users/u"), 501);
        let agent = Agent::new(&paths, Path::new("/Users/u"));
        assert_eq!(agent.label, "fi.zendit.chasm.chasmd.pkg-1");
        assert_eq!(
            agent.plist,
            Path::new("/Users/u/Library/LaunchAgents/fi.zendit.chasm.chasmd.pkg-1.plist")
        );
        assert_eq!(agent.target(), "gui/501/fi.zendit.chasm.chasmd.pkg-1");
        let xdg = if cfg!(windows) {
            "C:/Users/u/.xdg"
        } else {
            "/Users/u/.xdg"
        };
        let plist = render(
            &paths,
            &agent.label,
            Path::new("/Apps/a&b <1>.app/Contents/MacOS/chasmd"),
            "/usr/bin:/bin",
            Some(xdg),
            Some(Path::new("/Users/u/chasm.yaml")),
        );
        assert!(
            plist.contains("<string>/Apps/a&amp;b &lt;1&gt;.app/Contents/MacOS/chasmd</string>")
        );
        assert!(plist.contains("<key>CHASM_CHANNEL</key>\n    <string>pkg-1</string>"));
        assert!(plist.contains("<key>CHASM_LAUNCH_AGENT</key>\n    <string>1</string>"));
        assert!(plist.contains(&format!(
            "<key>XDG_CONFIG_HOME</key>\n    <string>{xdg}</string>"
        )));
        assert!(
            plist.contains("<key>CHASM_CONFIG</key>\n    <string>/Users/u/chasm.yaml</string>")
        );
        // A relative one is ignored, as the config file's lookup ignores it.
        let plist = render(
            &paths,
            &agent.label,
            Path::new("/g"),
            "/bin",
            Some("rel"),
            None,
        );
        assert!(!plist.contains("XDG_CONFIG_HOME"));
        assert!(!plist.contains("CHASM_CONFIG"));
        assert!(plist.contains(&format!(
            "<string>{}</string>",
            paths.data_dir.join("chasmd.log").display()
        )));
    }

    #[test]
    fn the_config_file_is_taken_absolute_and_only_when_set() {
        let config = if cfg!(windows) {
            "C:/etc/chasm.yaml"
        } else {
            "/etc/chasm.yaml"
        };
        let cwd = || Ok(PathBuf::from("/Users/u/src"));
        let file = |v: &str| config_file(Some(v.into()), cwd).unwrap();
        assert_eq!(file(config).unwrap(), Path::new(config));
        assert_eq!(
            file("conf/chasm.yaml").unwrap(),
            Path::new("/Users/u/src/conf/chasm.yaml")
        );
        assert_eq!(file(""), None);
        assert_eq!(config_file(None, cwd).unwrap(), None);
        // The current directory is read only for a relative one.
        let gone = || Err(std::io::ErrorKind::NotFound.into());
        let absolute = config_file(Some(config.into()), gone).unwrap();
        assert_eq!(absolute.unwrap(), Path::new(config));
        assert!(config_file(Some("g.yaml".into()), gone).is_err());
    }
}
