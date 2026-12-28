//! Looking back through what happened on a device: its recording, with who
//! did what and what went wrong. It shows under the screen while the user
//! looks back, and not beside the live device.
//!
//! A [`reader`] turns a run's files into a [`story`], also while they are
//! written. [`pane`] moves through it and [`playback`] has the pictures;
//! [`band`] draws it. A stretch of it is marked in [`clip`], and [`plan`] says
//! what a video of that is made of. Nothing here reaches the device: looking back takes no
//! control and sends no input.

mod axis;
mod band;
mod clip;
// A Mac's pictures are its decoder's own.
#[cfg(all(test, unix, not(target_os = "macos")))]
mod kept_tests;
mod logs;
mod pane;
mod plan;
mod playback;
mod reader;
mod runs;
#[cfg(any(target_os = "macos", test))]
mod save;
mod stills;
mod story;
#[cfg(all(test, unix))]
pub(super) mod tests;

pub(super) use band::Room;
pub(super) use pane::{MomentNote, Timeline};
pub(super) use playback::{Past, paint as paint_past};
pub(crate) use stills::{MomentPicture, then};
