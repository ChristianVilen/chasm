//! `Index` topic rows: the sidebar.

use chasm_model::{RunSeq, SessionId, TerminalId};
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

/// A worktree of a project, as [`WorktreeRow`] and
/// [`Key::Worktree`](crate::Key::Worktree) name it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorktreeRef {
    pub project: ProjectId,
    pub path: String,
}

/// One terminal in the sidebar. Changes on lifecycle and metadata changes,
/// never per byte of output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRow {
    pub id: TerminalId,
    /// The worktree the terminal belongs to, fixed at creation. The shell's
    /// own directory is [`Self::cwd`].
    pub worktree: WorktreeRef,
    pub kind: TerminalKind,
    /// The current run: with [`Self::id`], the PTY shim to attach to.
    pub run: RunSeq,
    pub lifecycle: TerminalLifecycle,
    /// Set by the shell (OSC 0/2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The shell's working directory as it reports it (OSC 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The name of the foreground process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    pub created_ms: i64,
    /// When the terminal last produced output, coarsely.
    pub last_activity_ms: i64,
    /// The run's bell count; 0 before its first bell. A bell is a rise of
    /// it within one run: a snapshot's value is a baseline, not a bell.
    #[serde(default)]
    pub bell_seq: u64,
    /// The last command the shell reported finished (OSC 133 `D`). Like
    /// [`Self::bell_seq`], a rise of its `seq` within one run is a
    /// completion, and a snapshot's value is a baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_command: Option<CommandEnd>,
}

/// A command the shell reported finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandEnd {
    /// Counts the completions chasmd has seen of the run, from 1. Starts
    /// again when a chasmd starts.
    pub seq: u64,
    /// The command's exit status, when the shell reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalKind {
    /// A shell the user created; a worktree may have any number.
    Shell,
    /// The worktree's popup shell; at most one per worktree is live.
    Popup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalLifecycle {
    /// Reserved; the shell isn't running yet.
    Starting {},
    Running {},
    /// The shell exited, with its status or the signal that ended it.
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
    },
    /// The run failed to start or was lost.
    Failed {
        message: String,
    },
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
    /// Changes against the worktree's base; absent until read or when git
    /// couldn't tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<DiffStat>,
}

/// A worktree's changes, committed, staged, unstaged, and untracked files
/// that aren't ignored, against its base: HEAD for the main checkout, and
/// the merge base with the main checkout's HEAD for a linked worktree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub files: u64,
    pub added: u64,
    pub deleted: u64,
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
