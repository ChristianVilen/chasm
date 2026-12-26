//! A run of a session: its directory, the records its shim writes there,
//! and the identity of its processes. Shared by `chasm-shim`, which writes
//! them, and chasmd's recovery, which reads what a shim left behind.

pub mod fence;
pub mod host;
pub mod interaction;
pub mod lines;
pub mod listen;
mod os;
#[cfg_attr(windows, path = "os/windows_procs.rs")]
pub mod procs;
pub mod sample;
pub mod session_dir;

use std::path::PathBuf;

use chasm_core::channel::ChannelPaths;

pub const SESSIONS_DIR: &str = "sessions";
pub const RUNS_DIR: &str = "runs";

/// The directory of run `run_id` of session `session_id`:
/// `<data>/sessions/<session_id>/runs/<run_id>/`.
pub fn run_dir(paths: &ChannelPaths, session_id: &str, run_id: &str) -> PathBuf {
    paths
        .data_dir
        .join(SESSIONS_DIR)
        .join(session_id)
        .join(RUNS_DIR)
        .join(run_id)
}
