use crate::{
    listen::Listener,
    sample::{OwnMemory, Pressure, Proc, Usage},
};
use std::{io, path::PathBuf};

pub(crate) fn unsupported<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn all_pids() -> io::Result<Vec<i32>> {
    unsupported()
}
pub fn hides_cwd(_: i32) -> bool {
    false
}
pub fn logical_cpus() -> Option<u32> {
    std::thread::available_parallelism()
        .ok()?
        .get()
        .try_into()
        .ok()
}

pub struct ArgsBuf;
impl ArgsBuf {
    pub fn new() -> io::Result<Self> {
        unsupported()
    }
    pub fn read(&mut self, _: i32) -> Option<(Vec<&[u8]>, Vec<&[u8]>)> {
        None
    }
}
#[derive(Default)]
pub struct ListenReader;
impl ListenReader {
    pub fn begin_sweep(&mut self) {}
    pub fn listeners(&mut self, _: i32) -> Option<Vec<Listener>> {
        None
    }
}
pub fn proc(_: i32) -> Option<Proc> {
    None
}
pub fn usage(_: i32) -> Option<Usage> {
    None
}
pub fn resident(_: i32) -> Option<u64> {
    None
}
pub fn own_memory() -> Option<OwnMemory> {
    None
}
pub fn cwd(_: i32) -> Option<PathBuf> {
    None
}
pub fn memory_pressure() -> Option<Pressure> {
    None
}
pub fn memory_size() -> Option<u64> {
    None
}
pub fn memory_used() -> Option<u64> {
    None
}
