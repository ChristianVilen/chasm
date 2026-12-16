//! `chasm-shim`: the long-lived process that owns one session's child.
//!
//! The shim keeps its child running and its output safe while chasmd and the
//! UI restart, crash or upgrade. The files it writes and the process
//! identity checks it shares with chasmd's recovery live in `chasm-run`.

#[cfg(unix)]
#[macro_use]
mod common;
pub mod agent;
pub mod encode;
#[cfg_attr(windows, allow(dead_code))]
pub mod find;
pub mod frames;
#[cfg_attr(windows, allow(dead_code))]
mod handshake;
pub mod pty;
#[cfg(unix)]
mod pty_writer;
#[cfg(unix)]
mod redact;
pub mod vt;
