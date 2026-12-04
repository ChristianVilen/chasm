//! One chasmd per channel.
//!
//! `chasmd.lock` lives in the data directory next to `chasm.sqlite` and
//! `sessions/`, which it guards; `/tmp` cleanup can't remove it from under a
//! running chasmd. The file is never deleted, so every chasmd locks the same
//! inode. `chasmd.sock` is published by binding a temporary socket and
//! renaming it into place, so clients never see a missing socket while a
//! restarted chasmd replaces a stale one, and it is unlinked on exit only if
//! it is still the socket this chasmd bound.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;

pub const LOCK_FILE: &str = "chasmd.lock";
pub const SOCKET: &str = "chasmd.sock";
const TMP_PREFIX: &str = "chasmd.";
const TMP_SUFFIX: &str = ".tmp.sock";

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

/// The published `chasmd.sock`. Dropping it unlinks the path if it still
/// names the socket bound here.
#[derive(Debug)]
pub struct SocketGuard {
    pub listener: UnixListener,
    path: PathBuf,
    id: (u64, u64),
}

impl SocketGuard {
    /// Binds a temporary socket in the runtime directory and renames it to
    /// `chasmd.sock`, replacing whatever is there. Only the holder of the
    /// [`DaemonLock`] may call this.
    pub fn publish(paths: &ChannelPaths, _lock: &DaemonLock) -> io::Result<Self> {
        let dir = paths.ensure_runtime_dir()?.to_owned();
        let path = paths.socket_path(SOCKET).map_err(io::Error::other)?;
        // Temporary sockets left by a chasmd killed while publishing.
        for entry in fs::read_dir(&dir)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TMP_PREFIX) && name.ends_with(TMP_SUFFIX) {
                let _ = fs::remove_file(dir.join(&*name));
            }
        }
        let tmp = paths
            .socket_path(&format!("{TMP_PREFIX}{}{TMP_SUFFIX}", std::process::id()))
            .map_err(io::Error::other)?;
        let listener = UnixListener::bind(&tmp)?;
        let meta = fs::symlink_metadata(&tmp)?;
        let id = (meta.dev(), meta.ino());
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(Self { listener, path, id })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.id) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_core::channel::Channel;

    use super::*;

    fn paths(tmp: &Path, name: &str) -> ChannelPaths {
        let channel = format!("test-single-{}-{name}", std::process::id());
        ChannelPaths::new(
            Channel::parse(&channel).unwrap(),
            tmp,
            // SAFETY: no preconditions.
            unsafe { libc::geteuid() },
        )
    }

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
    fn socket_is_unlinked_only_if_still_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path(), "unlink");
        let lock = DaemonLock::try_acquire(tmp.path()).unwrap().unwrap();

        let guard = SocketGuard::publish(&paths, &lock).unwrap();
        let path = guard.path().to_owned();
        assert!(path.exists());
        drop(guard);
        assert!(!path.exists());

        let guard = SocketGuard::publish(&paths, &lock).unwrap();
        // A newer chasmd replaced the socket: it must survive our exit.
        let replacement = SocketGuard::publish(&paths, &lock).unwrap();
        drop(guard);
        assert!(path.exists());
        drop(replacement);
        assert!(!path.exists());
        let leftovers: Vec<_> = fs::read_dir(&paths.runtime_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = fs::remove_dir_all(&paths.runtime_dir);
    }

    #[test]
    fn stale_socket_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path(), "stale");
        let lock = DaemonLock::try_acquire(tmp.path()).unwrap().unwrap();
        // As after kill -9: the file stays, nothing listens.
        paths.ensure_runtime_dir().unwrap();
        let path = paths.socket_path(SOCKET).unwrap();
        drop(UnixListener::bind(&path).unwrap());
        assert!(std::os::unix::net::UnixStream::connect(&path).is_err());
        let guard = SocketGuard::publish(&paths, &lock).unwrap();
        assert!(std::os::unix::net::UnixStream::connect(guard.path()).is_ok());
        drop(guard);
        let _ = fs::remove_dir_all(&paths.runtime_dir);
    }
}
