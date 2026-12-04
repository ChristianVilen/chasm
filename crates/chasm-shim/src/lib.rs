//! `chasm-shim`: the long-lived process that owns one session's child.
//!
//! The shim keeps its child running and its output safe while chasmd and the
//! UI restart, crash or upgrade. [`session_dir`] and [`procs`] are shared
//! with chasmd's recovery, which reads what a shim left behind.

#[macro_use]
mod common;
pub mod agent;
pub mod encode;
pub mod frames;
pub mod procs;
pub mod pty;
pub mod session_dir;
pub mod vt;
