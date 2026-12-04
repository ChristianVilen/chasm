//! `Index` topic rows: the sidebar.

use chasm_model::SessionId;
use serde::{Deserialize, Serialize};

use crate::msg::AttentionLevel;

/// A registered project: chasmd's `projects` table key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub String);

/// One session in the sidebar. Changes on state transitions, never per
/// streamed token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    /// Activity the user hasn't seen.
    #[serde(default)]
    pub unseen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_preview: Option<String>,
    #[serde(default)]
    pub queued: u32,
    /// One line describing the oldest open request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_request: Option<String>,
    pub created_ms: i64,
    pub last_activity_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatus {
    /// Allocated, no run yet.
    New {},
    /// A run is live and its agent waits for a prompt.
    Idle {},
    Working {},
    /// Waiting on an open request.
    Blocked {},
    /// No live run; sending resumes it.
    Ended {},
    /// The last run failed to start or crashed.
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attention {
    pub level: AttentionLevel,
    /// The cause, as in [`ServerMsg::AttentionRaised`](crate::ServerMsg).
    pub cause_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRow {
    pub id: ProjectId,
    pub name: String,
    /// The main worktree.
    pub root: String,
    /// The canonical common git directory, which identifies the repository.
    pub common_git_dir: String,
}

/// A worktree of a project, from `git worktree list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRow {
    pub project: ProjectId,
    pub path: String,
    /// `None` for a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default)]
    pub main: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub prunable: bool,
}

/// The `Index` topic's daemon row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonRow {
    pub phase: DaemonPhase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonPhase {
    /// Reattaching to runs and folding their evidence; actions wait.
    Recovering {
        done: u64,
        total: u64,
    },
    Ready {},
    ShuttingDown {},
}
