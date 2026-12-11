//! Heartbeats: prompts chasm sends a session on a clock.

use serde::{Deserialize, Serialize};

/// When a heartbeat wakes its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeartbeatCadence {
    /// Every `every_ms`, from the heartbeat's creation. Never under a
    /// minute.
    Every { every_ms: u64 },
    /// Once, at `at_ms` (Unix milliseconds): a wake-up.
    At { at_ms: i64 },
}

impl HeartbeatCadence {
    /// Whether it fires once.
    pub fn once(&self) -> bool {
        matches!(self, Self::At { .. })
    }
}

/// Why a heartbeat ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeartbeatEnd {
    /// A wake-up woke the session.
    Fired {},
    /// Removed or cancelled.
    Removed {},
    /// Its `expires_ms` passed.
    Expired {},
    /// It woke the session `max_runs` times.
    MaxRuns {},
    /// Its session was archived or its worktree removed.
    Archived {},
}

/// Where the latest wake prompt of a heartbeat is on its way to the agent,
/// until the turn it starts shows in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeState {
    /// Queued, behind a running turn or the session's start.
    Queued {},
    /// Written, or being written, to the agent; its turn hasn't begun.
    Sent {},
}

/// A session's heartbeat, as `FetchReq::Heartbeats` lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub prompt: String,
    pub cadence: HeartbeatCadence,
    pub created_ms: i64,
    /// The next slot, while it is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<i64>,
    /// The slot of its wake that is due and waits for the session to be
    /// ready for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ms: Option<i64>,
    /// Wakes sent so far.
    pub runs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
    /// When a slot last fell due while a wake was pending, and so was
    /// folded into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_coalesced_ms: Option<i64>,
    /// How and when it ended, if it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<(HeartbeatEnd, i64)>,
    /// Its latest wake prompt, while that hasn't started a turn. A wake
    /// that is neither here nor in the transcript was dropped: the session
    /// was archived or the prompt discarded before it reached the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<WakeState>,
}

/// An interval as `10m`, `2h`, `1d` or `90s`.
pub fn every_text(every_ms: u64) -> String {
    let secs = every_ms / 1000;
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}
