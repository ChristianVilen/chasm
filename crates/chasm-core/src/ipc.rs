//! Blocking local IPC for daemon and shim connections.
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as IpcListener, UnixStream as IpcStream};
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows;
