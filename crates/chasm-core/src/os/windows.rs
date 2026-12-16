//! Windows cache stamps use creation time for identity and last write time for changes.
use std::{
    fs::{File, Metadata},
    io,
    os::windows::fs::{FileExt as _, MetadataExt as _},
};
pub trait MetadataExt {
    fn dev(&self) -> u64;
    fn ino(&self) -> u64;
    fn mtime(&self) -> i64;
    fn mtime_nsec(&self) -> i64;
    fn ctime(&self) -> i64 {
        self.mtime()
    }
    fn ctime_nsec(&self) -> i64 {
        self.mtime_nsec()
    }
}
impl MetadataExt for Metadata {
    fn dev(&self) -> u64 {
        0
    }
    fn ino(&self) -> u64 {
        self.creation_time()
    }
    fn mtime(&self) -> i64 {
        (self.last_write_time() / 10_000_000) as i64 - 11_644_473_600
    }
    fn mtime_nsec(&self) -> i64 {
        (self.last_write_time() % 10_000_000) as i64 * 100
    }
}
/// Positioned reads advance the Windows file cursor. Use a dedicated reader.
pub trait FileExt {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}
impl FileExt for File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.seek_read(buf, offset)
    }
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            let n = match self.seek_read(buf, offset) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            offset += n as u64;
        }
        Ok(())
    }
}
