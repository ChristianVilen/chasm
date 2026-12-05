//! Session state derived from evidence, beside the transcript.

use serde::{Deserialize, Serialize};

use crate::event::{Request, RunOutcome, TurnCause};
use crate::id::{ItemId, RequestId, RunSeq, TaskId, TurnId};

/// What the reducer knows about a session apart from its items: what gates
/// scheduling and what the session pane shows beside the transcript.
///
/// Only evidence-derived state lives here. Drafts, queued prompts and outbox
/// status are chasmd's database state, published next to this by the sync
/// protocol.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    /// The latest run.
    #[serde(default)]
    pub run: RunState,
    #[serde(default)]
    pub turn: TurnState,
    /// The latest turn to start, running or not: what marking the session
    /// seen covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<TurnId>,
    /// The error the latest turn ended with, if it ended with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_error: Option<String>,
    /// The provider session the latest run reported; a resume continues it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session: Option<String>,
    /// Requests of the latest run still awaiting an answer, oldest first.
    #[serde(default)]
    pub open_requests: Vec<OpenRequest>,
    /// Background tasks and subagents, in start order.
    #[serde(default)]
    pub tasks: Vec<TaskState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    /// No run has started yet: a session allocated before its first send.
    NotStarted {},
    Running {
        run: RunSeq,
    },
    Ended {
        run: RunSeq,
        outcome: RunOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnState {
    Idle {},
    Running {
        turn: TurnId,
        cause: TurnCause,
        since_ms: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub id: RequestId,
    pub req: Request,
    pub opened_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskState {
    pub id: TaskId,
    pub kind: TaskKind,
    pub description: String,
    pub status: TaskStatus,
    /// The item that started it: a subagent's item, a background command's
    /// tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskKind {
    Subagent,
    Bash,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Stopped,
}

/// Token usage of the latest turn, as the provider reported it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSnapshot {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    /// The provider's status string, such as `allowed` or `rejected`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
}

impl Default for RunState {
    fn default() -> Self {
        RunState::NotStarted {}
    }
}

impl Default for TurnState {
    fn default() -> Self {
        TurnState::Idle {}
    }
}
