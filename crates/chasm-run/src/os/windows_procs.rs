//! Process discovery and signalling are unavailable on Windows.
use crate::{os::unsupported, sample::Proc};
use chasm_core::channel::ChannelPaths;
use std::{io, time::Duration};

pub const STOP_GRACE: Duration = Duration::from_secs(3);
#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub pid: i32,
    pub start_us: u64,
    pub ask: i32,
}
pub struct ChannelGuard;
impl ChannelGuard {
    pub fn new(_: ChannelPaths) -> Self {
        Self
    }
}
pub fn boot_session_uuid() -> io::Result<String> {
    unsupported()
}
pub fn boot_time_us() -> Option<u64> {
    None
}
pub fn earliest_start_us(wall_us: u64) -> u64 {
    wall_us.saturating_sub(1_000_000)
}
pub fn descendants(_: i32) -> io::Result<Vec<Proc>> {
    unsupported()
}
pub fn signal_stray(_: &Proc, _: i32) -> bool {
    false
}
pub fn stop_trees(
    _: &[Stop],
    _: impl Fn(&Proc) -> bool,
    _: Duration,
) -> io::Result<(Vec<i32>, Vec<i32>)> {
    unsupported()
}
pub fn of_channel(_: &ChannelPaths, _: i32) -> bool {
    false
}
pub fn env_var(_: i32, _: &str) -> Option<String> {
    None
}
pub fn exe_path(_: i32) -> Option<std::path::PathBuf> {
    None
}
pub fn terminate_leftovers(_: &str, _: Option<i32>, _: u64, _: &str) -> io::Result<Vec<i32>> {
    unsupported()
}
pub fn signal_leftovers(_: &str, _: Option<i32>, _: u64, _: &str, _: i32) -> io::Result<Vec<i32>> {
    unsupported()
}
pub fn run_members(_: &crate::session_dir::ChildInfo) -> io::Result<Vec<i32>> {
    unsupported()
}
pub fn signal_group(_: &crate::session_dir::ChildInfo) -> bool {
    false
}
pub fn signal_group_with(_: &crate::session_dir::ChildInfo, _: i32) -> bool {
    false
}
pub fn channel_processes(_: &ChannelPaths, _: u64) -> io::Result<Vec<Proc>> {
    unsupported()
}
pub fn end_channel(_: &ChannelPaths, _: u64, _: Duration) -> io::Result<()> {
    unsupported()
}
