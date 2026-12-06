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
    /// The provider's own session transcript, as copied at run end.
    ClaudeJsonl,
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
