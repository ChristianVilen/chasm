//! Looking back through what happened on a device: its recording, with who
//! did what and what went wrong. It shows under the screen while the user
//! looks back, and not beside the live device.
//!
//! A [`reader`] turns a run's files into a [`story`], also while they are
//! written. [`pane`] moves through it and [`playback`] has the pictures;
//! [`band`] draws it. Nothing here reaches the device: looking back takes no
//! control and sends no input.

mod axis;
mod band;
// A Mac's pictures are its decoder's own.
#[cfg(all(test, unix, not(target_os = "macos")))]
mod kept_tests;
mod logs;
mod pane;
mod playback;
mod reader;
mod runs;
mod stills;
mod story;
#[cfg(all(test, unix))]
pub(super) mod tests;

pub(super) use band::Room;
pub(super) use pane::{MomentNote, Timeline};
pub(super) use playback::{Past, paint as paint_past};
pub(crate) use stills::{MomentPicture, then};
