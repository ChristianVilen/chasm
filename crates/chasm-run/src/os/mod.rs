//! What the kernel says about processes and the host, one module per
//! system. Each turns the system's answers into the shared types of
//! [`crate::sample`], [`crate::procs`] and [`crate::listen`], which hold the
//! logic built on them.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;
