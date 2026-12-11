//! References into a run's raw evidence.

use serde::{Deserialize, Serialize};

use crate::id::{RunSeq, TaskId};

/// A run's raw evidence files. Offsets are uncompressed, so they stay valid
/// after a run's files are sealed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpoolFile {
    /// The agent's stdout, `out.bin`.
    Out,
    /// The agent's stderr, `err.bin`.
    Err,
    /// What chasm wrote to the agent, `in.log`. A position in it names one
    /// write: its offset is the write's `obs_seq`, which orders it among
    /// the run's evidence, and its length the bytes written.
    In,
    /// Facts chasmd observed about the run, `life.log`.
    Life,
    /// A subagent's transcript, which alone holds its text and thinking.
    Sidecar { task: TaskId },
}

/// A byte range of one run's evidence, within the session it appears in.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpoolPos {
    pub run: RunSeq,
    pub file: SpoolFile,
    pub offset: u64,
    pub len: u64,
}

/// A borrowed stdout line, its original spool offset, and when it was observed.
pub struct StdoutLine<'a> {
    offset: u64,
    bytes: &'a [u8],
    at_ms: i64,
}

impl<'a> StdoutLine<'a> {
    pub fn new(offset: u64, bytes: &'a [u8], at_ms: i64) -> Self {
        Self {
            offset,
            bytes,
            at_ms,
        }
    }

    pub fn at_ms(&self) -> i64 {
        self.at_ms
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// The line with its trailing LF and CR removed, if present.
    pub fn payload(&self) -> &'a [u8] {
        let bytes = self.bytes.strip_suffix(b"\n").unwrap_or(self.bytes);
        bytes.strip_suffix(b"\r").unwrap_or(bytes)
    }

    pub fn position(&self, run: RunSeq) -> SpoolPos {
        SpoolPos {
            run,
            file: SpoolFile::Out,
            offset: self.offset,
            len: self.bytes.len() as u64,
        }
    }
}
