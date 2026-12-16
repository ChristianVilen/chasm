//! Child processes with a deadline and bounded output capture.

use std::process::ExitStatus;

/// The tail of a child's stderr, or of both its streams when they are
/// read as lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Log {
    pub text: String,
    /// The start was dropped to stay within the size cap.
    pub truncated: bool,
}

/// How a run read as lines ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Exited(ExitStatus),
    /// The timeout passed; the process group was stopped.
    TimedOut,
    /// The stop flag was set; the process group was stopped.
    Stopped,
}

/// The longest line passed on whole; a longer one is cut into pieces of
/// this many bytes, so a child printing no newline can't grow a buffer.
pub const MAX_LINE: usize = 4096;

mod run;
pub use run::*;
