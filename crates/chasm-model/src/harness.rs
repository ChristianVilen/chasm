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
                rewind: true,
                terminal_skill: true,
                model_picker: true,
                reported_models: false,
                approvals_mode: false,
                asides: true,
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
                rewind: true,
                terminal_skill: true,
                model_picker: true,
                reported_models: true,
                approvals_mode: true,
                asides: false,
            },
            Self::Pi => HarnessCaps {
                deny_message: false,
                question_free_text: true,
                question_multi_select: false,
                interrupt_turn_scoped: false,
                steer: true,
                stop_task: false,
                subagent_items: false,
                context_split: false,
                rate_limits: false,
                resume: true,
                rewind: false,
                terminal_skill: false,
                model_picker: true,
                reported_models: true,
                approvals_mode: false,
                asides: true,
            },
            Self::Codex => HarnessCaps {
                deny_message: false,
                question_free_text: true,
                question_multi_select: false,
                interrupt_turn_scoped: true,
                steer: true,
                stop_task: false,
                subagent_items: false,
                context_split: false,
                rate_limits: true,
                resume: true,
                rewind: true,
                terminal_skill: true,
                model_picker: true,
                reported_models: true,
                approvals_mode: true,
                asides: false,
            },
        }
    }

    /// The context command a prompt is, when it is one alone with no
    /// arguments: its whole outcome is a notice, not a turn's work.
    pub fn context_command(self, prompt: &str) -> Option<ContextCommand> {
        match (self, prompt.trim()) {
            (Self::Claude, "/clear" | "/reset" | "/new") => Some(ContextCommand::Clear),
            (Self::Claude, "/compact") => Some(ContextCommand::Compact),
            _ => None,
        }
    }
}

/// A command that acts on the agent's context rather than asking it
/// anything ([`Harness::context_command`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextCommand {
    /// Drops the conversation for a new, empty one.
    Clear,
    /// Replaces the conversation with a summary of it.
    Compact,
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
    /// The session can go back to before one of its prompts.
    pub rewind: bool,
    /// The agent gets chasm's skill, so it can open chasm terminals.
    pub terminal_skill: bool,
    /// The model can be chosen.
    pub model_picker: bool,
    /// The agent lists the models a session can switch to and their
    /// efforts ([`LiveState::models`](crate::LiveState::models)), which
    /// chasm doesn't know beforehand: a choice is one of those it listed.
    pub reported_models: bool,
    /// The session can switch between asking for approvals and skipping
    /// them ([`ApprovalMode`]).
    pub approvals_mode: bool,
    /// A question can be asked aside from the session: in a fork of it
    /// that only reads ([`Action::AskAside`] in chasm-protocol).
    pub asides: bool,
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

/// How a session's agent treats its tools, for a harness that switches
/// between turns ([`Harness::modes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentMode {
    /// It asks before running commands and edits that need it.
    Default,
    /// It makes edits without asking.
    AcceptEdits,
    /// It explores and proposes a plan, changing nothing until the plan
    /// is approved.
    Plan,
    /// It runs every tool without asking. A harness that takes it only
    /// at launch ([`HarnessCaps::approvals_mode`]) is restarted for it.
    Bypass,
}

impl AgentMode {
    pub const ALL: [AgentMode; 4] = [Self::Default, Self::AcceptEdits, Self::Plan, Self::Bypass];

    /// Its name in `chasm ctl` and in Claude Code's `permissionMode`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::Bypass => "bypassPermissions",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// Whether stepping through the modes (⇧⇥) comes to it: bypassing
    /// permissions is only ever chosen by name.
    pub fn cycles(self) -> bool {
        self != Self::Bypass
    }

    /// Its short name, as a menu lists it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::AcceptEdits => "Accept edits",
            Self::Plan => "Plan",
            Self::Bypass => "Bypass permissions",
        }
    }
}

/// The modes Claude Code and agy share, in the order Claude Code's ⇧⇥
/// cycles them, bypassing permissions last.
const CLAUDE_MODES: &[AgentMode] = &[
    AgentMode::Default,
    AgentMode::AcceptEdits,
    AgentMode::Plan,
    AgentMode::Bypass,
];

/// Codex's: asking for approvals, or not.
const CODEX_MODES: &[AgentMode] = &[AgentMode::Default, AgentMode::Bypass];

/// Claude Code's reasoning efforts, lowest first, as its models list them
/// (`supportedEffortLevels`).
const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// agy's thinking levels (its `thought_level` option), lowest first:
/// the most any of its models offers, which lists its own.
const AGY_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

/// Pi's thinking levels, lowest first. Pi takes any of them for any model
/// and uses the nearest one the model supports.
const PI_EFFORTS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

impl Harness {
    /// The modes a session of this harness can be switched to, in
    /// cycling order; none for a harness that has none (Pi, which never
    /// asks). For a harness with [`HarnessCaps::approvals_mode`],
    /// [`AgentMode::Bypass`] is skipping approvals and every other mode
    /// asks for them.
    pub fn modes(self) -> &'static [AgentMode] {
        match self {
            Self::Claude | Self::Agy => CLAUDE_MODES,
            Self::Codex => CODEX_MODES,
            Self::Pi => &[],
        }
    }

    /// Whether a mode given while a turn runs takes effect in that turn,
    /// as Claude Code's `set_permission_mode` does; others take it from
    /// their next turn.
    pub fn mode_mid_turn(self) -> bool {
        matches!(self, Self::Claude)
    }

    /// Whether the agent itself switches between its modes between turns,
    /// as Claude Code and agy do; Codex's are only its approvals.
    pub fn agent_modes(self) -> bool {
        matches!(self, Self::Claude | Self::Agy)
    }

    /// The reasoning efforts a session of this harness can be given,
    /// lowest first, as known without an agent running; none for a
    /// harness that takes none, or whose efforts are each model's own
    /// (Codex's), which its agent lists. For Pi, the levels it clamps a
    /// model's to: the model's own are the agent's to list.
    pub fn efforts(self) -> &'static [&'static str] {
        match self {
            Self::Claude => CLAUDE_EFFORTS,
            Self::Agy => AGY_EFFORTS,
            Self::Pi => PI_EFFORTS,
            Self::Codex => &[],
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
