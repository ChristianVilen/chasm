//! What a shim process does to stand on its own: leaving its launcher,
//! pointing its stdio at the run's log and binding the run's socket.
//! Shared by every process that outlives chasmd and the app.

use std::path::Path;
#[cfg(unix)]
use std::{
    fs::{self, File},
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::PathBuf,
};

use chasm_core::channel::ChannelPaths;
use chasm_core::ipc::IpcListener;
#[cfg(unix)]
use chasm_core::ipc::IpcStream;

#[cfg(unix)]
use crate::session_dir::{self, SHIM_LOG};

/// Leaves the launcher's session and process group, so the shim survives
/// its parent's group being signaled. Ignores SIGHUP and SIGPIPE and closes
/// inherited descriptors, so neither the shim nor the child keeps the
/// launcher's pipes or sockets open.
#[cfg(unix)]
pub fn detach() -> Result<(), String> {
    // SAFETY: setting dispositions to SIG_IGN has no preconditions.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    // SAFETY: no preconditions.
    if unsafe { libc::setsid() } == -1 {
        let err = io::Error::last_os_error();
        // SAFETY: no preconditions.
        let leader = unsafe { libc::getsid(0) == libc::getpid() };
        if !leader {
            return Err(format!("setsid failed: {err}"));
        }
    }
    close_inherited_fds();
    Ok(())
}

/// Closes every descriptor above 2. Nothing in this process has opened one
/// yet, so each is inherited.
///
/// The open ones are listed in `/dev/fd`: trying every number up to the
/// table's size, which can be tens of thousands, takes milliseconds that
/// every start waits for.
#[cfg(unix)]
fn close_inherited_fds() {
    let open: Option<Vec<libc::c_int>> = fs::read_dir("/dev/fd").ok().map(|entries| {
        entries
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    });
    if let Some(open) = open {
        for fd in open.into_iter().filter(|fd| *fd > 2) {
            // SAFETY: closing a descriptor that is already closed, as the
            // listing's own is by now, fails with EBADF.
            unsafe { libc::close(fd) };
        }
        return;
    }
    // SAFETY: no preconditions.
    let max = unsafe { libc::getdtablesize() }.clamp(3, 65536);
    for fd in 3..max {
        // SAFETY: as above.
        unsafe { libc::close(fd) };
    }
}

/// Points stdin and stdout at `/dev/null` and stderr at `shim.log`, so the
/// shim doesn't depend on descriptors its launcher may close.
#[cfg(unix)]
pub fn redirect_stdio(dir: &Path) -> Result<(), String> {
    let log = session_dir::open_append(&dir.join(SHIM_LOG))
        .map_err(|e| format!("cannot open {SHIM_LOG}: {e}"))?;
    let null = File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
        .map_err(|e| format!("cannot open /dev/null: {e}"))?;
    for (from, to) in [(&null, 0), (&null, 1), (&log, 2)] {
        // SAFETY: both descriptors are open.
        if unsafe { libc::dup2(from.as_raw_fd(), to) } == -1 {
            return Err(format!("dup2: {}", io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// The shim's listening socket, removed when dropped if it is still the one
/// this shim bound.
#[cfg(unix)]
pub struct BoundSocket {
    pub listener: IpcListener,
    path: PathBuf,
    /// The socket file's identity, so a path taken over by another shim is
    /// left alone.
    id: Option<(u64, u64)>,
}

#[cfg(unix)]
impl Drop for BoundSocket {
    fn drop(&mut self) {
        if self.id.is_some()
            && fs::symlink_metadata(&self.path).is_ok_and(|m| Some((m.dev(), m.ino())) == self.id)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Binds the run's socket. Only the holder of the run's lock binds it, so
/// a socket file left there is a dead shim's and is replaced. One that still
/// answers belongs to another run whose IDs hash the same; that is refused.
#[cfg(unix)]
pub fn bind(paths: &ChannelPaths, path: &Path) -> Result<BoundSocket, String> {
    paths
        .ensure_shim_socket_dir()
        .map_err(|e| format!("cannot create the socket directory: {e}"))?;
    if IpcStream::connect(path).is_ok() {
        return Err(format!("another shim is serving {}", path.display()));
    }
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove stale {}: {e}", path.display())),
    }
    let listener =
        IpcListener::bind(path).map_err(|e| format!("cannot bind {}: {e}", path.display()))?;
    Ok(BoundSocket {
        listener,
        path: path.to_owned(),
        id: fs::symlink_metadata(path).map(|m| (m.dev(), m.ino())).ok(),
    })
}

#[cfg(windows)]
pub struct BoundSocket {
    pub listener: IpcListener,
}

#[cfg(windows)]
impl Drop for BoundSocket {
    fn drop(&mut self) {
        self.listener.close();
    }
}

#[cfg(windows)]
pub fn bind(_: &ChannelPaths, path: &Path) -> Result<BoundSocket, String> {
    IpcListener::bind(path)
        .map(|listener| BoundSocket { listener })
        .map_err(|e| format!("cannot bind {}: {e}", path.display()))
}
