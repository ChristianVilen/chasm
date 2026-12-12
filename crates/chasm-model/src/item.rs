//! Timeline items: what a session's transcript shows.

use serde::{Deserialize, Serialize};

use crate::attachment::Attachment;
use crate::event::{Request, Resolution};
use crate::id::{ActionId, ItemId, RequestId, ScopeId, SessionId, TaskId, TurnId};
use crate::spool::SpoolPos;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncQuestion {
    /// Provider identity of this question within its message.
    pub id: String,
    pub title: String,
    pub options: Vec<String>,
}

/// One row of a transcript. See the crate docs for item granularity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub scope: ScopeId,
    /// The item this one belongs under, such as the subagent item of an
    /// agent-scope item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ItemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    pub status: ItemStatus,
    /// When the item's first evidence was observed, in Unix milliseconds,
    /// taken from `out.idx` or `in.log`, never from a clock.
    pub at_ms: i64,
    pub body: ItemBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemStatus {
    /// Still receiving deltas. Held in memory, never written to the cache.
    Streaming,
    Complete,
    /// Its run ended before the item completed.
    Interrupted,
}

impl Item {
    /// Whether it is a subagent still at work: one with no end recorded,
    /// that wasn't cut short and hasn't failed. A detached subagent's
    /// launch, once acknowledged, says nothing of its work, so it isn't.
    pub fn subagent_runs(&self) -> bool {
        let ItemBody::Subagent {
            result,
            ended_ms,
            agent,
            ..
        } = &self.body
        else {
            return false;
        };
        self.status != ItemStatus::Interrupted
            && ended_ms.is_none()
            && match result {
                None => true,
                Some(r) => r.outcome == ToolOutcome::Success && !agent.detached,
            }
    }

    /// Whether it is a detached subagent whose launch succeeded: its work
    /// goes on outside the evidence ([`AgentInfo::detached`]).
    pub fn subagent_launched(&self) -> bool {
        matches!(
            &self.body,
            ItemBody::Subagent { result: Some(r), agent, .. }
                if agent.detached && r.outcome == ToolOutcome::Success
        ) && self.status != ItemStatus::Interrupted
    }
}

/// Who sent a prompt the user didn't.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptSource {
    /// The agent of chasm session `session`.
    Agent { session: SessionId },
    /// chasm itself.
    Chasm { reason: ChasmSource },
}

/// Why chasm sent a prompt of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChasmSource {
    /// To continue a turn a rate limit failed, once it reset.
    RateLimit {},
    /// A heartbeat, or a wake-up (`once`), fell due. `run` counts the
    /// heartbeat's admitted wakes, this one included.
    Heartbeat {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        once: bool,
        run: u32,
    },
    /// To report on a turn of the agent of `session` that took a prompt of
    /// this session's agent: the turn ended, or waits on the user.
    Report { session: SessionId },
}

impl PromptSource {
    /// The session whose agent sent it, if an agent did.
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Self::Agent { session } => Some(*session),
            Self::Chasm { .. } => None,
        }
    }
}

/// What an item is, without its content: announced by
/// [`CanonicalEvent::ItemStarted`](crate::CanonicalEvent::ItemStarted).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    UserMessage {},
    AssistantText {},
    Reasoning {},
    ToolCall {
        tool: ToolKind,
        /// The provider's tool name, which a call's card shows while its
        /// input streams in.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
    },
    Subagent {},
    TodoList {},
    Plan {},
    Request {},
    Notice {},
    SkillInstructions {},
    TurnDiff {},
    Raw {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ItemBody {
    UserMessage {
        text: String,
        /// The action that sent it, when chasm did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        /// What it carried beside `text`, when chasm sent it with any:
        /// `text` is then the text typed, without the pasted texts.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// Who sent it, when not the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<PromptSource>,
    },
    AssistantText {
        text: String,
        /// Where in the provider's conversation this text ends, for a fork
        /// to continue from: Claude's transcript entry uuid. `None` where
        /// the harness can't fork at a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_at: Option<String>,
    },
    /// An assistant message answered by an ordinary prompt. Its questions
    /// do not block the turn or open a request.
    AsyncQuestions {
        context: String,
        questions: Vec<AsyncQuestion>,
    },
    Reasoning {
        text: String,
    },
    /// A tool call, and its result once it arrives.
    ToolCall {
        tool: ToolKind,
        /// The provider's tool name.
        name: String,
        input: serde_json::Value,
        /// The end of what the call has printed so far, at most
        /// [`TAIL_MAX`](crate::TAIL_MAX) bytes, while it runs and the
        /// harness streams its output. Gone once `result` comes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live_tail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<ToolResult>,
        /// When it finished, in evidence time: its result came, or its turn
        /// or run ended first. The reducer sets it; `None` while it runs,
        /// and for a call closed by a later run's start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_ms: Option<i64>,
    },
    /// A subagent the agent started. Its own items are in
    /// [`ScopeId::Agent`] with this item as their parent.
    Subagent {
        /// Known once the provider reports the task started.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        description: String,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<ToolResult>,
        /// When it finished, in evidence time: its result came, or the
        /// background task it ran as ended after its result, or its turn
        /// or run ended first. The reducer sets it; `None` while it runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_ms: Option<i64>,
        /// What the harness says of the agent beyond its task.
        #[serde(default, skip_serializing_if = "AgentInfo::is_empty")]
        agent: AgentInfo,
    },
    TodoList {
        todos: Vec<Todo>,
    },
    Plan {
        markdown: String,
    },
    /// A blocking request and, once known, how it was resolved. Open
    /// requests are also in [`LiveState`](crate::LiveState).
    Request {
        id: RequestId,
        req: Request,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
    },
    Notice {
        notice: Notice,
    },
    /// The instructions the agent received with a skill, as it received
    /// them: the item's `parent` is the skill call
    /// ([`ToolKind::Skill`]) or the prompt that named the skill.
    SkillInstructions {
        text: String,
    },
    /// Cumulative unified diffs by edited path. Supplements the individual
    /// calls in the turn's files card without adding a step to the work.
    TurnDiff {
        files: std::collections::BTreeMap<String, String>,
    },
    /// A frame the mapper didn't recognize, shown as is.
    Raw {
        at: SpoolPos,
        preview: String,
    },
}

impl ItemBody {
    pub fn kind(&self) -> ItemKind {
        match self {
            ItemBody::UserMessage { .. } => ItemKind::UserMessage {},
            ItemBody::AssistantText { .. } | ItemBody::AsyncQuestions { .. } => {
                ItemKind::AssistantText {}
            }
            ItemBody::Reasoning { .. } => ItemKind::Reasoning {},
            ItemBody::ToolCall { tool, name, .. } => ItemKind::ToolCall {
                tool: *tool,
                name: name.clone(),
            },
            ItemBody::Subagent { .. } => ItemKind::Subagent {},
            ItemBody::TodoList { .. } => ItemKind::TodoList {},
            ItemBody::Plan { .. } => ItemKind::Plan {},
            ItemBody::Request { .. } => ItemKind::Request {},
            ItemBody::Notice { .. } => ItemKind::Notice {},
            ItemBody::SkillInstructions { .. } => ItemKind::SkillInstructions {},
            ItemBody::TurnDiff { .. } => ItemKind::TurnDiff {},
            ItemBody::Raw { .. } => ItemKind::Raw {},
        }
    }
}

/// What a harness reports of a subagent beyond its task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    /// The model it runs, and the reasoning effort it runs at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The agent that started it closed it before it finished.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// The provider's ID of the call that started it, for a harness that
    /// reports the subagent's own work by it outside the evidence
    /// ([`LiveState::children`](crate::LiveState::children)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// It works on past its call, whose successful result only says it
    /// started: its end isn't in the evidence, and the subagent item has
    /// none ([`LiveState::children`](crate::LiveState::children) may
    /// tell it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detached: bool,
}

impl AgentInfo {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Tool families the UI renders differently. Anything else is `Other`; the
/// item's `name` keeps the provider's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolKind {
    Bash,
    Read,
    Edit,
    Write,
    Glob,
    Grep,
    WebFetch,
    WebSearch,
    Mcp,
    /// The agent loading a skill: input `skill`, the skill's name, and
    /// `args`, what it was given, if anything.
    Skill,
    /// The agent managing its subagents rather than working: waiting for
    /// them, sending them input, closing them. Input `action` (`wait`,
    /// `send`, `close`, `resume`, `interrupt`), and `agents`, the
    /// [`TaskId`]s of the subagents it names, beside the provider's own
    /// fields.
    Agents,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub outcome: ToolOutcome,
    /// The start of the output, bounded in size. A call cut short with no
    /// output of its own keeps the end of what it printed while it ran.
    pub preview: String,
    /// The whole output, present when `preview` is cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<SpoolPos>,
    /// The command's exit status, where the harness reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// How a file edit changed the file, where the harness reports hunks
    /// with their positions; empty for other tools and harnesses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patch: Vec<Hunk>,
}

/// Part of a file edit, as a unified diff shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// The hunk's first line in the file before and after the edit, from 1.
    pub old_start: u32,
    pub new_start: u32,
    /// Its lines, each led by ` ` (unchanged), `-` (removed) or `+`
    /// (added).
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolOutcome {
    Success,
    Error,
    /// The run ended before a result arrived. The tool may still have
    /// finished outside chasm's view.
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// What made the agent drop its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResetCause {
    /// The user's command: Claude Code's `/clear`, `/reset` or `/new`.
    Clear,
    /// Leaving plan mode with the option to clear the context.
    PlanExit,
    /// A fresh session started to carry out an approved plan.
    FreshSession,
    /// Onboarding run again in the session.
    Onboarding,
    /// The agent didn't say, or said something chasm doesn't know.
    Other,
}

impl Notice {
    /// Whether it tells of the agent's context itself being compacted or
    /// dropped: a context command's whole outcome.
    pub fn is_context(&self) -> bool {
        matches!(
            self,
            Self::Compacting {}
                | Self::Compacted { .. }
                | Self::CompactFailed { .. }
                | Self::ContextReset { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Notice {
    /// The last attempt of a provider retry run.
    ProviderRetry {
        retry: crate::ProviderRetry,
    },
    /// The agent is compacting its context. The item streams until the
    /// compaction ends, when it becomes [`Notice::Compacted`] or
    /// [`Notice::CompactFailed`]; one its turn or run cut short is
    /// interrupted.
    Compacting {},
    /// The agent compacted its context; token counts before and after.
    Compacted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_tokens: Option<u64>,
    },
    /// The agent couldn't compact its context, for the reason it gave.
    CompactFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The agent dropped the conversation above and started a new one.
    ContextReset {
        cause: ResetCause,
    },
    /// The user interrupted the turn.
    Interrupted {},
    /// The agent changed the repository at `cwd`: `kind` is what it did,
    /// as `commit`, `push`, `merge` or `rebase`, on `branch`.
    Vcs {
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// The agent published a code change: `action`, as `created`, on pull
    /// request `identifier` of `repo` at `url`, on `provider`, as
    /// `github` or `gitlab`.
    Published {
        provider: String,
        url: String,
        repo: String,
        identifier: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// A one-line note from the agent, a warning if `warn`, with `detail`
    /// shown on demand.
    Note {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        warn: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// The agent's goal changed: `objective` now stands at `status`, or
    /// was cleared when `status` is `None`.
    Goal {
        objective: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<crate::GoalStatus>,
    },
    /// The session switched to `model`, as the agent reported it, from
    /// its next turn on.
    ModelChanged {
        model: String,
    },
    /// A run ended; shown on the boundary to the next run.
    RunEnded {
        outcome: crate::event::RunOutcome,
    },
    /// A new run started after one ended, given the session's allow
    /// `rules` again: what the earlier process held besides them is gone.
    Restarted {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<crate::PermissionRule>,
    },
    Error {
        message: String,
    },
    /// The turn didn't run: the agent needs the user to sign in to it.
    SignedOut {},
    /// The session was forked from session `from`, titled `title` then:
    /// what is above it is that session's conversation, up to the fork.
    Forked {
        from: crate::SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// The session is a side chat of session `from`, titled `title` when
    /// it started: it heads the side chat's timeline in place of `from`'s
    /// conversation, which its agent continues up to `from`'s last finished
    /// reply then.
    SideChat {
        from: crate::SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// `from`'s turn was running when the side chat started: that turn
        /// isn't in the conversation continued, and the side chat's first
        /// prompt carries only a digest of it as it was then.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mid_turn: bool,
        /// `from` had no finished reply when the side chat started: there
        /// was no conversation to continue, so its agent started afresh.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_reply: bool,
    },
    /// The session was handed over from session `from`, titled `title`
    /// then, whose agent ran `harness`: what is above it is that session's
    /// conversation, which the agent gets with its first prompt.
    HandedOver {
        from: crate::SessionId,
        harness: crate::Harness,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// The session resumed a conversation `harness` ran outside chasm: what
    /// is above it is that conversation as the agent's own transcript has
    /// it, less its first `omitted` prompts when it was too long to show.
    Imported {
        harness: crate::Harness,
        #[serde(default)]
        omitted: u32,
    },
    /// The session was rewound to before `prompt` (its text, cut short)
    /// by action `rewind`: the conversation above is what the agent has.
    Rewound {
        rewind: crate::ActionId,
        prompt: String,
        files: crate::event::RewoundFiles,
        /// The agent starts afresh and gets the conversation kept with
        /// the next prompt, as context.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        context: bool,
    },
}
