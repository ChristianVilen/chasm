//! The `Live` topic: a session's state beside its transcript.

use chasm_model::{ActionId, AgentCommand, Attachment, LiveState, ModelOption};
use serde::{Deserialize, Serialize};

use crate::action::{DraftRev, SendMode};

/// [`LiveState`] from the evidence, plus chasmd's durable state for the
/// session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveSnapshot {
    pub state: LiveState,
    pub draft: Draft,
    /// Prompts waiting for the turn to end, in the order they go out.
    #[serde(default)]
    pub queued: Vec<QueuedPrompt>,
    /// Drafts set aside with `StashDraft`, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stash: Vec<StashedDraft>,
    /// Writes to the agent not yet written, and those whose delivery
    /// failed or is uncertain. Written ones are left out.
    #[serde(default)]
    pub outbox: Vec<OutboxRow>,
    /// Why the last resume from the session's current run, which has
    /// ended, was blocked, such as by a transcript changed outside Chasm.
    /// Prompts queued meanwhile wait until a resume is tried again, as
    /// sending one now does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_blocked: Option<String>,
    /// The session's heartbeats: the live ones by next slot, then the
    /// latest ended ones, so a wake-up the agent set shows how it ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heartbeats: Vec<crate::Heartbeat>,
    /// What chasmd lists a prompt can name, for a session whose agent hasn't
    /// reported its commands (`state.commands` is empty): read off a run
    /// of the agent started only to list them, or off its files. `None`
    /// for a harness chasmd can't list commands of that way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<CommandCatalog>,
    /// The side question open on the session, if any. It is chasmd's
    /// alone: nothing of it is in the timeline, the agent's context or
    /// the session's index row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aside: Option<AsideView>,
}

/// A side question and what it was answered ([`Action::AskAside`](crate::Action::AskAside)).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsideView {
    /// The session's turn was running when it was opened: that turn isn't
    /// in what the fork saw.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mid_turn: bool,
    /// The session had no finished reply: the fork saw nothing of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_context: bool,
    /// Oldest first; only the last can be unanswered.
    pub exchanges: Vec<AsideExchange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsideExchange {
    pub question: String,
    /// The answer so far.
    pub answer: String,
    pub status: AsideStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsideStatus {
    Thinking {},
    Answered {},
    /// The fork ended or failed without an answer.
    Failed {
        message: String,
    },
}

impl AsideView {
    /// Whether the last question waits for its answer.
    pub fn busy(&self) -> bool {
        self.exchanges
            .last()
            .is_some_and(|x| matches!(x.status, AsideStatus::Thinking {}))
    }
}

impl LiveSnapshot {
    /// What a prompt can name: what the agent reported, else the catalog.
    pub fn commands(&self) -> &[AgentCommand] {
        match &self.catalog {
            Some(catalog) if self.state.commands.is_empty() => &catalog.commands,
            _ => &self.state.commands,
        }
    }

    /// Whether chasmd is still listing the commands, so the list may grow.
    pub fn commands_pending(&self) -> bool {
        self.state.commands.is_empty() && self.catalog.as_ref().is_some_and(|c| c.pending)
    }

    /// The models a session can switch to: what the agent reported, else
    /// the catalog's, which is read before the agent runs.
    pub fn models(&self) -> &[ModelOption] {
        match &self.catalog {
            Some(catalog) if self.state.models.is_empty() => &catalog.models,
            _ => &self.state.models,
        }
    }

    /// The model of this ID among [`models`](Self::models), as
    /// [`ModelOption::find`] has it.
    pub fn model_option(&self, id: &str) -> Option<&ModelOption> {
        ModelOption::find(self.models(), id)
    }
}

/// The commands chasmd listed for a session's harness in its directory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandCatalog {
    /// The latest list; empty before the first is read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<AgentCommand>,
    /// The models a session can start on, for a harness that lists them
    /// only to a running agent; empty before the first list is read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelOption>,
    /// A new list is being read, which replaces this one once read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub rev: DraftRev,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Draft {
    /// Whether it has nothing to send.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

/// A draft set aside from the composer, to restore later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashedDraft {
    /// The action that stashed it.
    pub id: ActionId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub stashed_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    /// The `Send` that queued it.
    pub action: ActionId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub mode: SendMode,
    pub queued_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxRow {
    pub intent_id: String,
    pub kind: String,
    pub status: OutboxStatus,
    pub created_ms: i64,
    /// A prompt's text, so an uncertain prompt can be shown and resent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A prompt's attachments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// The action that caused the write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionId>,
}

/// Delivery state of a write, as chasmd's outbox records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutboxStatus {
    Pending,
    Written,
    /// It may or may not have reached the agent; the UI offers Resend.
    Uncertain,
    Failed,
    /// Its run ended before it was written.
    Unsent,
}
