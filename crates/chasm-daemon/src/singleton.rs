//! One chasmd per channel.
//!
//! The lock is [`chasm_core::daemon`]'s, shared with the clients that start
//! chasmd. `chasmd.sock` is published by binding a temporary socket and
//! renaming it into place, so clients never see a missing socket while a
//! restarted chasmd replaces a stale one, and it is unlinked on exit only if
//! it is still the socket this chasmd bound.

use chasm_core::ipc::IpcListener;
#[cfg(unix)]
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;
pub use chasm_core::daemon::{DaemonLock, LOCK_FILE, SOCKET};

#[cfg(unix)]
use chasm_core::daemon::{TMP_PREFIX, TMP_SUFFIX, temporary_socket};

/// The published `chasmd.sock`. Dropping it unlinks the path if it still
/// names the socket bound here.
#[derive(Debug)]
pub struct SocketGuard {
    pub listener: IpcListener,
    path: PathBuf,
    #[cfg(unix)]
    id: (u64, u64),
}

impl SocketGuard {
    /// The first pipe instance reserves the name. The pipe DACL controls
    /// access and there is no filesystem entry to rename or unlink.
    #[cfg(windows)]
    pub fn publish(paths: &ChannelPaths, _lock: &DaemonLock) -> io::Result<Self> {
        let path = paths.socket_path(SOCKET).map_err(io::Error::other)?;
        Ok(Self {
            listener: IpcListener::bind(&path)?,
            path,
        })
    }

    /// Binds a temporary socket in the runtime directory and renames it to
    /// `chasmd.sock`, replacing whatever is there. Only the holder of the
    /// [`DaemonLock`] may call this.
    #[cfg(unix)]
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
            .socket_path(&temporary_socket(std::process::id()))
            .map_err(io::Error::other)?;
        let listener = IpcListener::bind(&tmp)?;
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

#[cfg(windows)]
impl Drop for SocketGuard {
    fn drop(&mut self) {
        self.listener.close();
    }
}

#[cfg(unix)]
impl Drop for SocketGuard {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.id) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(all(test, unix))]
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
    fn socket_is_unlinked_only_if_still_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path(), "unlink");
        let _end = chasm_run::procs::ChannelGuard::new(paths.clone());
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
    }

    #[test]
    fn stale_socket_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path(), "stale");
        let _end = chasm_run::procs::ChannelGuard::new(paths.clone());
        let lock = DaemonLock::try_acquire(tmp.path()).unwrap().unwrap();
        // As after kill -9: the file stays, nothing listens.
        paths.ensure_runtime_dir().unwrap();
        let path = paths.socket_path(SOCKET).unwrap();
        drop(IpcListener::bind(&path).unwrap());
        assert!(chasm_core::ipc::IpcStream::connect(&path).is_err());
        let guard = SocketGuard::publish(&paths, &lock).unwrap();
        assert!(chasm_core::ipc::IpcStream::connect(guard.path()).is_ok());
        drop(guard);
    }
}
