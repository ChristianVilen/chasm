//! Blocking local IPC for daemon and shim connections.
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as IpcListener, UnixStream as IpcStream};
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows {
    use std::{
        io::{self, Read, Write},
        net::Shutdown,
        path::Path,
        time::Duration,
    };
    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "local IPC is unavailable on Windows",
        ))
    }
    #[derive(Debug)]
    pub struct IpcStream {
        _private: (),
    }
    #[derive(Debug)]
    pub struct IpcListener {
        _private: (),
    }
    impl IpcListener {
        pub fn try_clone(&self) -> io::Result<Self> {
            unsupported()
        }
        pub fn bind(_: impl AsRef<Path>) -> io::Result<Self> {
            unsupported()
        }
        pub fn accept(&self) -> io::Result<(IpcStream, ())> {
            unsupported()
        }
        pub fn incoming(&self) -> impl Iterator<Item = io::Result<IpcStream>> {
            std::iter::once(unsupported())
        }
    }
    impl IpcStream {
        pub fn connect(_: impl AsRef<Path>) -> io::Result<Self> {
            unsupported()
        }
        pub fn pair() -> io::Result<(Self, Self)> {
            unsupported()
        }
        pub fn try_clone(&self) -> io::Result<Self> {
            unsupported()
        }
        pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
            unsupported()
        }
        pub fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            unsupported()
        }
        pub fn set_write_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            unsupported()
        }
    }
    impl Read for &IpcStream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unsupported()
        }
    }
    impl Write for &IpcStream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            unsupported()
        }
        fn flush(&mut self) -> io::Result<()> {
            unsupported()
        }
    }
    impl Read for IpcStream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unsupported()
        }
    }
    impl Write for IpcStream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            unsupported()
        }
        fn flush(&mut self) -> io::Result<()> {
            unsupported()
        }
    }
}

#[cfg(windows)]
#[test]
fn unavailable_transport_reports_unsupported() {
    use std::io::ErrorKind::Unsupported;
    assert_eq!(IpcStream::connect("test").unwrap_err().kind(), Unsupported);
    assert_eq!(IpcListener::bind("test").unwrap_err().kind(), Unsupported);
    assert_eq!(IpcStream::pair().unwrap_err().kind(), Unsupported);
}
