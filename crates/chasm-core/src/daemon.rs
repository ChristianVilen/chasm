//! Finding and starting a channel's chasmd, shared by `chasm ctl` and the app.
//!
//! `chasmd.lock` lives in the data directory next to `chasm.sqlite` and
//! `sessions/`, which it guards; `/tmp` cleanup can't remove it from under a
//! running chasmd. The file is never deleted, so every chasmd locks the same
//! inode. Whoever finds the lock free may start a chasmd; chasmd itself takes
//! the lock, so of several started at once all but one exit with
//! [`ALREADY_RUNNING`]. `chasm ctl launch-agent install` also holds it while
//! no job is loaded, so clients wait for launchd's chasmd.

use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::channel::{CHANNEL_ENV, ChannelPaths};

pub const LOCK_FILE: &str = "chasmd.lock";
/// chasmd's socket in the channel's runtime directory.
pub const SOCKET: &str = "chasmd.sock";
pub const TMP_PREFIX: &str = "chasmd.";
pub const TMP_SUFFIX: &str = ".tmp.sock";

pub fn temporary_socket(pid: u32) -> String {
    format!("{TMP_PREFIX}{pid}{TMP_SUFFIX}")
}

/// chasmd's log in the channel's data directory, appended to by every chasmd
/// started here.
pub const LOG_FILE: &str = "chasmd.log";
/// chasmd's exit code when another chasmd holds the channel.
pub const ALREADY_RUNNING: i32 = 3;
/// Set to `1` in the environment of a chasmd that launchd starts for the
/// channel's LaunchAgent. Such a chasmd waits [`LAUNCH_AGENT_WAIT`] for the
/// channel's lock, then exits 0 instead of [`ALREADY_RUNNING`] if another
/// chasmd still holds it, so launchd, which restarts it after any
/// unsuccessful exit, leaves it stopped.
pub const LAUNCH_AGENT_ENV: &str = "CHASM_LAUNCH_AGENT";
/// How long a chasmd launchd starts waits for the channel's lock:
/// `chasm ctl launch-agent install` holds it until launchd has loaded the
/// job, which starts chasmd.
pub const LAUNCH_AGENT_WAIT: Duration = Duration::from_secs(2);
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
    /// A shell and desktop launcher can have different runtime environments.
    /// Publish the selected directory in the inode shared by both.
    #[cfg(target_os = "linux")]
    pub fn record_runtime(&self, runtime: &Self, dir: &Path) -> io::Result<()> {
        runtime.write_hint(&lock_identity(&self._file.metadata()?))?;
        self.write_hint(dir.as_os_str().as_encoded_bytes())
    }

    #[cfg(target_os = "linux")]
    fn write_hint(&self, bytes: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
        let meta = self._file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::other("unsafe chasmd.lock"));
        }
        if meta.mode() & 0o077 != 0 {
            self._file
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        // An empty hint is ignored until publication. Never expose a new
        // path with a suffix left by a longer one.
        self._file.set_len(0)?;
        self._file.write_all_at(bytes, 0)
    }

    /// Takes the lock without waiting; `None` if another chasmd holds it.
    pub fn try_acquire(data_dir: &Path) -> io::Result<Option<Self>> {
        let file = Self::open(data_dir)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// Takes the lock as soon as whoever holds it lets go, however long
    /// that takes.
    pub fn acquire(data_dir: &Path) -> io::Result<Self> {
        let file = Self::open(data_dir)?;
        file.lock()?;
        Ok(Self { _file: file })
    }

    fn open(data_dir: &Path) -> io::Result<File> {
        let mut options = crate::os::private_file();
        #[cfg(target_os = "linux")]
        options.custom_flags(libc::O_NOFOLLOW);
        options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join(LOCK_FILE))
    }
}

/// The runtime lock identifies the persistent lock it serves. A different
/// data home may reuse the same channel and runtime directory after shutdown.
#[cfg(target_os = "linux")]
pub(crate) fn lock_identity(meta: &fs::Metadata) -> [u8; 16] {
    use std::os::unix::fs::MetadataExt;
    let id = (u128::from(meta.dev()) << 64) | u128::from(meta.ino());
    id.to_le_bytes()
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
        None => Ok(crate::os::canonicalize(crate::executable()?)?
            .with_file_name(crate::os::binary("chasmd"))),
    }
}

/// Creates the data directory `dir`, and any missing parent, readable by
/// its owner alone, and narrows an existing one of this user's to that:
/// the database, spools and transcript copies live there. One another
/// user owns is left as it is.
pub fn ensure_data_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    crate::os::private_dir().recursive(true).create(dir)?;
    #[cfg(unix)]
    {
        let meta = fs::metadata(dir)?;
        let mine = meta.uid() == rustix::process::geteuid().as_raw();
        if mine && meta.mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Starts chasmd for the channel detached, in its own session, appending its
/// output to [`LOG_FILE`]. Creates the data directory if missing
/// ([`ensure_data_dir`]). The caller
/// checks [`lock_free`] first; a chasmd that loses the race for the lock
/// exits with [`ALREADY_RUNNING`].
pub fn spawn_chasmd(paths: &ChannelPaths) -> io::Result<Child> {
    let chasmd = chasmd_bin()?;
    ensure_data_dir(&paths.data_dir)?;
    let log_path = paths.data_dir.join(LOG_FILE);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| {
            io::Error::new(e.kind(), format!("cannot open {}: {e}", log_path.display()))
        })?;
    let mut command = Command::new(&chasmd);
    #[cfg(target_os = "linux")]
    command.envs(paths.channel_env());
    command
        .env(CHANNEL_ENV, paths.channel.as_str())
        // Started from a chasm terminal, chasmd would otherwise carry that
        // run's token and be ended with the run's leftovers.
        .env_remove(RUN_TOKEN_ENV)
        // Not launchd's: losing the lock race exits ALREADY_RUNNING.
        .env_remove(LAUNCH_AGENT_ENV)
        // Not the caller's directory, which chasmd would keep in use for
        // as long as it runs.
        .current_dir(&paths.data_dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(unix)]
    crate::os::detach(&mut command);
    #[cfg(unix)]
    let result = crate::spawn::spawn(&mut command);
    #[cfg(windows)]
    let result = crate::spawn::detached(&mut command);
    result.map_err(|e| io::Error::new(e.kind(), format!("cannot start {}: {e}", chasmd.display())))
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

    #[test]
    fn acquire_waits_for_the_holder() {
        let tmp = tempfile::tempdir().unwrap();
        let held = DaemonLock::try_acquire(tmp.path()).unwrap().unwrap();
        let dir = tmp.path().to_owned();
        let waiter = std::thread::spawn(move || DaemonLock::acquire(&dir).unwrap());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished());
        drop(held);
        let _held = waiter.join().unwrap();
        assert!(DaemonLock::try_acquire(tmp.path()).unwrap().is_none());
    }

    #[test]
    #[cfg(unix)]
    fn the_data_dir_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tmp.path().join("chasm/test");
        ensure_data_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(dir.parent().unwrap()), 0o700);
        // One made with the umask's mode is narrowed.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_data_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
    }
}
