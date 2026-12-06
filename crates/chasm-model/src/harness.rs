//! Which coding agent a session runs, and the trait its run decoder
//! implements.

use serde::{Deserialize, Serialize};

use crate::{CanonicalEvent, RunOutcome};

/// A coding agent: what a chasm session runs, and whose past sessions
/// search indexes. One ID for sessions, the protocol and the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Harness {
    Claude,
    Pi,
    Agy,
    Codex,
}

impl Harness {
    pub const ALL: [Harness; 4] = [Self::Claude, Self::Pi, Self::Agy, Self::Codex];

    /// The name stored in databases and taken on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Pi => "pi",
            Self::Agy => "agy",
            Self::Codex => "codex",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.as_str() == s)
    }

    /// The name people know the agent by.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Pi => "Pi",
            Self::Agy => "Antigravity",
            Self::Codex => "Codex",
        }
    }

    /// What chasm can do with a session of this harness, for the controls a
    /// client offers. Whether one request offers always-allow is the
    /// request's own [`AlwaysOffer`](crate::AlwaysOffer).
    pub fn caps(self) -> HarnessCaps {
        match self {
            Self::Claude => HarnessCaps {
                deny_message: true,
                question_free_text: true,
                question_multi_select: true,
                interrupt_turn_scoped: true,
                steer: true,
                stop_task: true,
                subagent_items: true,
                context_split: true,
                rate_limits: true,
                resume: true,
                terminal_skill: true,
                model_picker: true,
                approvals_mode: false,
            },
            Self::Agy => HarnessCaps {
                deny_message: false,
                question_free_text: true,
                question_multi_select: true,
                interrupt_turn_scoped: false,
                steer: true,
                stop_task: false,
                subagent_items: false,
                context_split: false,
                rate_limits: false,
                resume: true,
                terminal_skill: false,
                model_picker: false,
                approvals_mode: true,
            },
            Self::Pi | Self::Codex => HarnessCaps::default(),
        }
    }
}

/// What a harness supports beyond sending prompts, answering approvals and
/// interrupting ([`Harness::caps`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCaps {
    /// A denial carries the user's reason to the agent.
    pub deny_message: bool,
    /// A question takes free text besides its options.
    pub question_free_text: bool,
    /// A question can take several of its options.
    pub question_multi_select: bool,
    /// An interrupt stops only the turn it names; without, it stops
    /// whatever turn runs when it arrives.
    pub interrupt_turn_scoped: bool,
    /// A prompt sent while a turn runs joins it.
    pub steer: bool,
    /// A background task can be stopped on its own.
    pub stop_task: bool,
    /// A subagent's own items show under it.
    pub subagent_items: bool,
    /// The context's split into system and conversation is reported.
    pub context_split: bool,
    /// The provider's rate limits are reported.
    pub rate_limits: bool,
    /// An ended session continues in a new run.
    pub resume: bool,
    /// The agent can open chasm terminals (chasm's Claude plugin).
    pub terminal_skill: bool,
    /// The model can be chosen.
    pub model_picker: bool,
    /// The session can switch between asking for approvals and skipping
    /// them ([`ApprovalMode`]).
    pub approvals_mode: bool,
}

/// Whether a session's agent asks before running commands and edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApprovalMode {
    /// It runs them without asking.
    #[default]
    Skip,
    /// It asks for each one.
    Ask,
}

impl ApprovalMode {
    /// Its name in `chasm ctl`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Ask => "ask",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "skip" => Some(Self::Skip),
            "ask" => Some(Self::Ask),
            _ => None,
        }
    }
}

impl std::fmt::Display for Harness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Harness {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        Self::parse(s).ok_or_else(|| {
            let names: Vec<_> = Self::ALL.iter().map(|h| h.as_str()).collect();
            format!("unknown harness {s:?}; one of {}", names.join(", "))
        })
    }
}

/// One piece of a run's evidence, as the shim recorded it.
#[derive(Clone, Copy, Debug)]
pub enum RunEvidence<'a> {
    /// A complete line of the agent's stdout at `offset` in `out.bin`.
    Out {
        offset: u64,
        line: &'a [u8],
        at_ms: i64,
    },
    /// Bytes chasmd wrote to the agent's stdin, as write `req_id`.
    In {
        req_id: u128,
        bytes: &'a [u8],
        at_ms: i64,
    },
}

/// Decodes one run's evidence into canonical events. A mapper is a pure
/// function of the evidence fed to it, in order: feeding a run's evidence
/// again from the start leaves it in the same state, which is how a
/// restored projection rebuilds one.
pub trait RunMapper: Send {
    fn evidence(&mut self, ev: RunEvidence<'_>) -> Vec<CanonicalEvent>;

    /// Ends the run as `outcome`, after its last evidence.
    fn end(&mut self, outcome: RunOutcome) -> Vec<CanonicalEvent>;
}
