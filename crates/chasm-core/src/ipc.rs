//! Blocking local IPC for daemon and shim connections.
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as IpcListener, UnixStream as IpcStream};
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows;

/// The process that connected `stream`, or `None` if the system doesn't
/// say.
#[cfg(windows)]
pub fn peer_pid(_: &IpcStream) -> Option<i32> {
    None
}
#[cfg(unix)]
pub fn peer_pid(stream: &IpcStream) -> Option<i32> {
    use std::os::fd::AsRawFd as _;
    #[cfg(target_os = "macos")]
    let (level, option, mut value) = (libc::SOL_LOCAL, libc::LOCAL_PEERPID, 0 as libc::pid_t);
    #[cfg(not(target_os = "macos"))]
    let (level, option, mut value) = (
        libc::SOL_SOCKET,
        libc::SO_PEERCRED,
        libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        },
    );
    let mut len = size_of_val(&value) as libc::socklen_t;
    // SAFETY: `value` is `len` bytes, and the descriptor is open while
    // `stream` is borrowed.
    let read = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            level,
            option,
            (&raw mut value).cast(),
            &mut len,
        )
    };
    #[cfg(target_os = "macos")]
    let pid = value;
    #[cfg(not(target_os = "macos"))]
    let pid = value.pid;
    (read == 0 && pid > 0).then_some(pid)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_streams_peer_is_the_process_that_connected_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let listener = IpcListener::bind(&path).unwrap();
        let _client = IpcStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        assert_eq!(peer_pid(&server), Some(std::process::id() as i32));
    }
}
