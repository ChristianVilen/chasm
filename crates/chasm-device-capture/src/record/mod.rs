//! Recording the screen as HEVC in fragmented MP4 files.
//!
//! A picture is encoded only when the screen changed, so an idle screen
//! writes nothing. What was encoded is written at most a second later, and a
//! file is playable up to its last write whenever its writer dies. A file
//! holds pictures of one geometry: turning or folding the device starts another.

mod index;
mod movie;
mod mp4;
#[cfg(any(test, target_os = "macos"))]
mod plain;
mod reel;

#[cfg(target_os = "macos")]
mod encoder;
#[cfg(target_os = "macos")]
mod recorder;

pub use index::{Entry, Index};
pub use movie::FileClock;
#[cfg(target_os = "macos")]
pub(crate) use mp4::Track;
pub use reel::{RecordingConfig, RecordingEvent, StopReason};

#[cfg(all(test, target_os = "macos"))]
pub(crate) use encoder::Encoded;
#[cfg(target_os = "macos")]
pub use encoder::probe_recording;
#[cfg(target_os = "macos")]
pub(crate) use encoder::{Encoder, Pace};
#[cfg(all(test, target_os = "macos"))]
pub(crate) use movie::Movie;
#[cfg(target_os = "macos")]
pub(crate) use mp4::{Sample, TIMESCALE, ticks};
#[cfg(target_os = "macos")]
pub(crate) use plain::PlainMovie;
#[cfg(target_os = "macos")]
pub use recorder::Recorder;
