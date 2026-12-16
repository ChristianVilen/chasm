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

#[cfg(unix)]
pub use unix::*;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        io,
        process::{Command, Output},
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "timed process groups are unavailable on Windows",
        ))
    }
    pub struct Run {
        never: std::convert::Infallible,
        pub stdout: Vec<u8>,
        pub stdout_truncated: bool,
        pub stdout_eof: bool,
    }
    pub fn output_by(_: &mut Command, _: Instant) -> io::Result<Option<Output>> {
        unsupported()
    }
    impl Run {
        pub fn spawn(_: &mut Command, _: usize) -> io::Result<Self> {
            unsupported()
        }
        pub fn spawn_lines(_: &mut Command) -> io::Result<Self> {
            unsupported()
        }
        pub fn wait_lines(
            &mut self,
            _: Duration,
            _: &AtomicBool,
            _: &mut dyn FnMut(&str),
        ) -> io::Result<Ended> {
            unsupported()
        }
        pub fn wait(&mut self, _: Duration) -> io::Result<Option<ExitStatus>> {
            unsupported()
        }
        pub fn stop_at_cap(&mut self) {
            match self.never {}
        }
        pub fn pid(&self) -> u32 {
            match self.never {}
        }
        pub fn log(&mut self) -> Log {
            match self.never {}
        }
    }
}
