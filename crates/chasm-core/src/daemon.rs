//! Finding and starting a channel's chasmd, shared by `chasm ctl` and the app.
//!
//! `chasmd.lock` lives in the data directory next to `chasm.sqlite` and
//! `sessions/`, which it guards; `/tmp` cleanup can't remove it from under a
//! running chasmd. The file is never deleted, so every chasmd locks the same
//! inode. Whoever finds the lock free may start a chasmd; chasmd itself takes
//! the lock, so of several started at once all but one exit with
//! [`ALREADY_RUNNING`].

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::channel::{CHANNEL_ENV, ChannelPaths};

pub const LOCK_FILE: &str = "chasmd.lock";
/// chasmd's socket in the channel's runtime directory.
pub const SOCKET: &str = "chasmd.sock";
/// chasmd's log in the channel's data directory, appended to by every chasmd
/// started here.
pub const LOG_FILE: &str = "chasmd.log";
/// chasmd's exit code when another chasmd holds the channel.
pub const ALREADY_RUNNING: i32 = 3;
/// Set to `1` in the environment of a chasmd that launchd starts for the
/// channel's LaunchAgent. Such a chasmd exits 0 instead of
/// [`ALREADY_RUNNING`] when another chasmd holds the channel, so launchd,
/// which restarts it after any unsuccessful exit, leaves it stopped.
pub const LAUNCH_AGENT_ENV: &str = "CHASM_LAUNCH_AGENT";
/// Overrides where chasmd is found; by default it is the `chasmd` next to the
/// running executable.
pub const CHASMD_BIN_ENV: &str = "CHASMD_BIN";
/// Environment variable a shim sets in its child to the run's token, so
/// leftover descendants of the run can be found after the child is gone.
pub const RUN_TOKEN_ENV: &str = "CHASM_RUN_ID";

/// The held `chasmd.lock`.
#[derive(Debug)]
pub struct DaemonLock {
    _file: File,
}

impl DaemonLock {
    /// Takes the lock without waiting; `None` if another chasmd holds it.
    pub fn try_acquire(data_dir: &Path) -> io::Result<Option<Self>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(data_dir.join(LOCK_FILE))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

/// Whether no chasmd holds the channel's lock. Taken and released at once.
pub fn lock_free(paths: &ChannelPaths) -> io::Result<bool> {
    if !paths.data_dir.exists() {
        return Ok(true);
    }
    Ok(DaemonLock::try_acquire(&paths.data_dir)?.is_some())
}

/// The launchd label of the channel's LaunchAgent, which `chasm ctl
/// launch-agent install` registers.
pub fn launch_agent_label(paths: &ChannelPaths) -> String {
    format!("fi.zendit.chasm.chasmd.{}", paths.channel)
}

/// There is no launchd elsewhere than macOS, so no LaunchAgent job to
/// start: see the macOS version.
#[cfg(not(target_os = "macos"))]
pub fn kickstart_launch_agent(_paths: &ChannelPaths) -> io::Result<bool> {
    Ok(false)
}

/// Has launchd start the channel's LaunchAgent job, if one is loaded, so
/// the chasmd it runs stays under launchd's supervision. Returns whether a
/// job was loaded; then the caller starts no chasmd of its own. A job whose
/// chasmd already runs is left as it is.
#[cfg(target_os = "macos")]
pub fn kickstart_launch_agent(paths: &ChannelPaths) -> io::Result<bool> {
    let target = format!("gui/{}/{}", paths.uid(), launch_agent_label(paths));
    let status = crate::spawn::status(
        Command::new("/bin/launchctl")
            .args(["kickstart", &target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )?;
    Ok(status.success())
}

/// The chasmd to start: [`CHASMD_BIN_ENV`], else the `chasmd` next to the
/// running executable, symlinks resolved, so a `chasm` linked onto `PATH`
/// starts the chasmd of its bundle.
pub fn chasmd_bin() -> io::Result<PathBuf> {
    match std::env::var_os(CHASMD_BIN_ENV) {
        Some(path) => Ok(PathBuf::from(path)),
        None => Ok(std::fs::canonicalize(std::env::current_exe()?)?.with_file_name("chasmd")),
    }
}

/// Starts chasmd for the channel detached, in its own session, appending its
/// output to [`LOG_FILE`]. Creates the data directory if missing. The caller
/// checks [`lock_free`] first; a chasmd that loses the race for the lock
/// exits with [`ALREADY_RUNNING`].
pub fn spawn_chasmd(paths: &ChannelPaths) -> io::Result<Child> {
    let chasmd = chasmd_bin()?;
    fs::create_dir_all(&paths.data_dir)?;
    let log_path = paths.data_dir.join(LOG_FILE);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| {
            io::Error::new(e.kind(), format!("cannot open {}: {e}", log_path.display()))
        })?;
    let mut command = Command::new(&chasmd);
    command
        .env(CHANNEL_ENV, paths.channel.as_str())
        // Started from a chasm terminal, chasmd would otherwise carry that
        // run's token and be ended with the run's leftovers.
        .env_remove(RUN_TOKEN_ENV)
        // Not launchd's: losing the lock race exits ALREADY_RUNNING.
        .env_remove(LAUNCH_AGENT_ENV)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: setsid is async-signal-safe. chasmd leaves the caller's
    // session, so closing its terminal doesn't end chasmd.
    unsafe {
        command.pre_exec(|| {
            let _ = rustix::process::setsid();
            Ok(())
        });
    }
    crate::spawn::spawn(&mut command)
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start {}: {e}", chasmd.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive() {
        let tmp = tempfile::tempdir().unwrap();
        let held = DaemonLock::try_acquire(tmp.path()).unwrap();
        assert!(held.is_some());
        assert!(DaemonLock::try_acquire(tmp.path()).unwrap().is_none());
        drop(held);
        assert!(DaemonLock::try_acquire(tmp.path()).unwrap().is_some());
    }
}
