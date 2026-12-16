use chasm_core::channel::ChannelPaths;
use std::{fs::File, io, path::PathBuf};
fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private secret storage is unavailable on Windows",
    ))
}
pub(super) fn sweep(_: &ChannelPaths) -> io::Result<()> {
    unsupported()
}
pub(super) struct Stored {
    pub path: PathBuf,
}
impl Stored {
    pub fn create(_: &ChannelPaths) -> io::Result<(Self, File)> {
        unsupported()
    }
    pub fn write(_: File, _: &[u8]) -> io::Result<()> {
        unsupported()
    }
    pub fn remove(&self) -> io::Result<()> {
        unsupported()
    }
}
