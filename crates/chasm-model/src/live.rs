//! Session state derived from evidence, beside the transcript.

use serde::{Deserialize, Serialize};

use crate::event::{Request, RunOutcome, TurnCause, TurnOutcome};
use crate::id::{ItemId, RequestId, RunSeq, TaskId, TurnId};
use crate::item::TodoStatus;

/// Retained across runs to distinguish a confirmed choice from a refusal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeAnswer {
    pub run: RunSeq,
    pub id: String,
    pub accepted: bool,
    pub restoring: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRestriction {
    pub reason: String,
    pub code: Option<String>,
}

/// The latest attempt of a retry run. Its evidence keys the notice once
/// the wait ends, even when the reducer resumes from a checkpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetryWait {
    pub retry: crate::ProviderRetry,
    pub at_ms: i64,
    pub pos: crate::SpoolPos,
}

/// A steer awaiting its harness's user message echo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSteer {
    pub turn: TurnId,
    pub action: crate::ActionId,
    pub since_ms: i64,
}

/// An inline question still awaiting a reply in the main transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    pub id: String,
    pub asked_ms: i64,
}

/// What the reducer knows about a session apart from its items: what gates
/// scheduling and what the session pane shows beside the transcript.
///
/// The reducer derives it from evidence alone. Drafts, queued prompts and
/// outbox status are chasmd's database state, published next to this by the
/// sync protocol. [`Self::model_call`] and [`Self::title`] are what chasmd
/// reads of the agent's own files beside the evidence; the reducer never
/// sets them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    /// The latest run.
    #[serde(default)]
    pub run: RunState,
    #[serde(default)]
    pub turn: TurnState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_steers: Vec<PendingSteer>,
    /// The latest turn to start, running or not: what marking the session
    /// seen covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<TurnId>,
    /// The error the latest turn ended with, if it ended with one: the
    /// message of [`Self::last_turn_end`]'s error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_error: Option<String>,
    /// How the latest turn ended; `None` while it runs, before any turn,
    /// and for a turn its run's end cut off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_end: Option<TurnEnd>,
    /// How long the latest turn to end worked ([`WorkClock`]), whether it
    /// ended or its run's end cut it off; `None` while one runs and when
    /// its start time isn't known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_worked_ms: Option<i64>,
    /// The provider session the latest run reported; a resume continues it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session: Option<String>,
    /// The agent's own ID of the running turn, once it named it
    /// ([`CanonicalEvent::TurnNamed`](crate::CanonicalEvent::TurnNamed)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn: Option<String>,
    /// The handshake of the run that reported it last, for a harness with
    /// one: a run whose number it doesn't carry hasn't got past sending it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake: Option<RunHandshake>,
    /// Requests of the latest run still awaiting an answer, oldest first.
    #[serde(default)]
    pub open_requests: Vec<OpenRequest>,
    /// Oldest first. Unlike open requests these never pause a turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_questions: Vec<PendingQuestion>,
    /// Background tasks and subagents, in start order.
    #[serde(default)]
    pub tasks: Vec<TaskState>,
    /// The agent's latest task list in the main scope, kept across runs:
    /// empty until it writes one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<LiveTodo>,
    /// The slash commands, skills and agents the agent last reported a
    /// prompt can name, kept across runs; empty until it reports them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<AgentCommand>,
    /// The models the agent last listed as ones a session can switch to,
    /// kept across runs; empty for a harness whose models chasm knows
    /// itself ([`Harness::models`](crate::Harness::models)).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelOption>,
    /// Speed the provider reported, independent of any pending user choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedReport>,
    /// The model the agent last reported starting a turn with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How many of the models and efforts chasm gave the latest run it
    /// answered, for a harness that answers them.
    #[serde(default, skip_serializing_if = "is_none_yet")]
    pub choices_answered: u32,
    /// The last permission switch the provider answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_answer: Option<ModeAnswer>,
    /// Why Claude cannot currently enter Auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_unavailable: Option<AutoRestriction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_unsupported: Vec<String>,
    /// The permission mode the latest run last reported, in the agent's
    /// own words ([`AgentMode::parse`](crate::AgentMode::parse)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The latest run's reasoning effort, as it reported it or took it
    /// from chasm; `None` when it said nothing of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// How full the main context is, as of the agent's latest model call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageSnapshot>,
    /// The provider's latest report of how much of the user's plan is
    /// used, kept across runs: a report without it leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_usage: Option<PlanUsage>,
    /// The running run's provider rate-limit rejection, until the provider
    /// allows requests again or the run ends. Whether its reset time has
    /// passed is for the reader to judge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_rejection: Option<RateLimitEpisode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_retry: Option<RetryWait>,
    /// The agent's latest model call as its own transcript records it, for
    /// a harness whose live protocol doesn't report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_call: Option<ModelCall>,
    /// The session's name as the agent's own store keeps it, or, when the
    /// agent named it nothing, the first prompt its store records,
    /// shortened by [`prompt_title`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The session's first prompt in the main scope, shortened by
    /// [`prompt_title`]: its title when the agent's store gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// The rules the user allowed calls by in any run, in the order first
    /// allowed: what a new run is started with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_rules: Vec<crate::PermissionRule>,
    /// The objective the agent keeps working towards across turns, as it
    /// last reported it, kept across runs; `None` once cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Goal>,
    /// What the agent's own files say of its detached subagents' work
    /// ([`AgentInfo::detached`](crate::AgentInfo::detached)), for a
    /// harness whose live protocol doesn't report it. Never in the
    /// projection: chasmd reads it afresh beside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildWork>,
}

/// A detached subagent's work, as the agent's files record it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildWork {
    /// The provider's ID of the call that started it: its subagent item's
    /// [`AgentInfo::call`](crate::AgentInfo::call).
    pub call: String,
    pub status: ChildStatus,
    /// When it was given its first assignment, and when it last settled,
    /// in Unix milliseconds, by the agent's own clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    /// The model it ran on, as the agent names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its latest steps, oldest first: at most [`ChildWork::MAX_STEPS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ChildStep>,
    /// How many steps it took in all, those left out included.
    #[serde(default)]
    pub step_count: u32,
    /// The messages it sent the agent that started it, oldest first, each
    /// whole.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<ChildMessage>,
}

impl ChildWork {
    /// How many of its latest steps it keeps.
    pub const MAX_STEPS: usize = 50;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChildStatus {
    /// At work on an assignment.
    Working,
    /// It ended its turn, having done what it was asked or waiting for
    /// guidance.
    Idle,
    /// It failed, for the reason the agent gave, if it gave one.
    Failed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// It was stopped, or its agent's run ended while it worked.
    Stopped,
}

/// A tool call a subagent made, named and with input as the agent's own
/// tool calls are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildStep {
    pub tool: crate::ToolKind,
    pub name: String,
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
    /// How it ended; `None` while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<crate::ToolOutcome>,
}

/// A message a subagent sent the agent that started it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildMessage {
    /// The provider's ID of the message.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
    /// Its Markdown, whole.
    pub text: String,
}

/// An objective the agent pursues turn after turn, starting the next
/// itself, until it reports the objective met or something stops it:
/// Codex's thread goal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    pub status: GoalStatus,
    /// Tokens spent on it so far.
    #[serde(default)]
    pub tokens_used: u64,
    /// The tokens it may spend, if it has a budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// Seconds spent on it so far, in turns.
    #[serde(default)]
    pub time_used_secs: u64,
}

/// Where a [`Goal`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalStatus {
    /// Being worked on: the agent goes on after each turn.
    Active,
    /// The user paused it.
    Paused,
    /// The agent can't make progress without the user.
    Blocked,
    /// Stopped by the provider's usage limit.
    UsageLimited,
    /// Its token budget is spent.
    BudgetLimited,
    /// The agent reported the objective met.
    Complete,
}

impl GoalStatus {
    /// Whether the user can resume it: it stopped short of being met.
    pub fn resumable(self) -> bool {
        matches!(self, Self::Paused | Self::Blocked | Self::UsageLimited)
    }
}

/// A change the user makes to a session's [`Goal`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalChange {
    /// Starts working towards `objective`, in place of any goal before.
    Set {
        objective: String,
    },
    Pause {},
    Resume {},
    Clear {},
}

/// An extra speed offered by a model. Standard is always implicit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

pub const STANDARD: &str = "default";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedReport {
    pub tier: String,
    pub cooldown: bool,
    pub disabled_reason: Option<String>,
}

impl SpeedReport {
    /// Claude's SDK opt-in is the flag chasm sends when the user chooses
    /// Fast. Other restrictions cannot be lifted by that choice.
    pub fn blocked(&self) -> Option<&str> {
        self.disabled_reason
            .as_deref()
            .filter(|reason| *reason != "sdk_opt_in_required")
    }
}

/// A model the agent listed as one a session can switch to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// What the agent takes to switch to it.
    pub id: String,
    /// Its name as the agent shows it, which it also reports the model
    /// by once switched.
    pub name: String,
    /// Who serves it, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The reasoning efforts it takes, lowest first; empty if it takes
    /// none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The agent starts new sessions on it where nothing chooses a model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    /// The effort it runs at where nothing chooses one, when the agent
    /// says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speeds: Vec<SpeedTier>,
}

impl ModelOption {
    pub fn supports_speed(&self, tier: &str) -> bool {
        self.speeds.iter().any(|t| t.id == tier)
    }

    /// Claude lists several aliases for the same resolved model.
    pub fn speed_model<'a>(models: &'a [Self], id: Option<&str>) -> Option<&'a Self> {
        match id {
            Some(id) => models
                .iter()
                .find(|m| m.id == id)
                .or_else(|| models.iter().find(|m| m.name == id)),
            None => models.iter().find(|m| m.default),
        }
    }

    /// The model of this ID among `models`; else the only one whose ID
    /// ends in `/` and `id`, a model named without its provider, as Pi's
    /// settings may; else the only one named `id`, as agy's settings name
    /// a model.
    pub fn find<'a>(models: &'a [Self], id: &str) -> Option<&'a Self> {
        if id.is_empty() {
            return None;
        }
        fn only<'a, T>(mut found: impl Iterator<Item = &'a T>) -> Option<&'a T> {
            found.next().filter(|_| found.next().is_none())
        }
        models
            .iter()
            .find(|m| m.id == id)
            .or_else(|| {
                only(
                    (models.iter())
                        .filter(|m| m.id.strip_suffix(id).is_some_and(|p| p.ends_with('/'))),
                )
            })
            .or_else(|| only(models.iter().filter(|m| m.name == id)))
    }
}

impl LiveState {
    /// The listed model whose ID is `model`.
    pub fn model_option(&self, model: &str) -> Option<&ModelOption> {
        self.models.iter().find(|m| m.id == model)
    }
}

/// Something a prompt can name for the agent to run: a slash command or
/// skill, or a subagent, typed as [`AgentCommand::invocation`] says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommand {
    pub kind: CommandKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What its arguments are, such as `<file>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    /// Where it is defined, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CommandSource>,
}

/// Where a command is defined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandSource {
    /// The project's own, such as its `.claude/commands/`.
    Project,
    /// The user's own, such as `~/.claude/commands/` or skills.
    User,
    /// A plugin's, named.
    Plugin { name: String },
    /// Synced from the user's account, such as claude.ai's.
    Synced,
    /// Part of the agent.
    BuiltIn,
}

impl AgentCommand {
    /// How a prompt names it for `harness`: `/name` for a command, and
    /// for a skill but on Codex, which takes `$name`; `@agent-name` for a
    /// subagent.
    pub fn invocation(&self, harness: crate::Harness) -> String {
        format!("{}{}", self.kind.prefix(harness), self.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandKind {
    /// A slash command, or a skill the agent doesn't tell apart from one.
    Command,
    /// A skill, as the agent marks it.
    Skill,
    /// A subagent the agent can delegate to.
    Agent,
}

impl CommandKind {
    /// What a prompt puts before the name of one of `harness`'s.
    pub fn prefix(self, harness: crate::Harness) -> &'static str {
        match (self, harness) {
            (Self::Skill, crate::Harness::Codex) => "$",
            (Self::Command | Self::Skill, _) => "/",
            (Self::Agent, _) => "@agent-",
        }
    }
}

/// What a session without a title is called: one that hasn't had its
/// first prompt. Sessions alike are told apart by where they are and
/// their harness, never by their IDs.
pub const UNTITLED: &str = "New session";

/// One model call of the agent, as its transcript records it: the model
/// that actually ran, which may differ from the one asked for, and the
/// call's own tokens. A count the transcript leaves out is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCall {
    /// The transcript's step number of the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Input tokens not read from the cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

/// A run's handshake stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunHandshake {
    pub run: RunSeq,
    pub stage: crate::Handshake,
}

impl LiveState {
    /// The agent session run `run` opened, once its handshake is done.
    pub fn ready_session(&self, run: RunSeq) -> Option<&str> {
        match &self.handshake {
            Some(RunHandshake {
                run: r,
                stage: crate::Handshake::Ready { session },
            }) if *r == run => Some(session),
            _ => None,
        }
    }
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEnd {
    pub turn: TurnId,
    pub outcome: TurnOutcome,
    /// When the turn started, as [`TurnState::Running`] had it.
    #[serde(default)]
    pub since_ms: i64,
    pub at_ms: i64,
}

/// Consecutive rejections of one run by the provider's rate limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitEpisode {
    pub run: RunSeq,
    /// The stdout offset of the rejection that started it: with `run`, its
    /// identity.
    pub offset: u64,
    pub since_ms: i64,
    /// When the provider said the limit resets, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
}

impl RateLimitEpisode {
    /// Whether the limit still applies at `now_ms`: its reset time, if
    /// known, is still ahead.
    pub fn active_at(&self, now_ms: i64) -> bool {
        self.resets_at_ms.is_none_or(|reset| now_ms < reset)
    }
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
        /// When the end was observed.
        #[serde(default)]
        at_ms: i64,
        /// The turn that was running when the run ended, which never
        /// finished.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cut_turn: Option<TurnId>,
        /// A background task was still running when the run ended, and
        /// ended with it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cut_tasks: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnState {
    Idle {},
    Running {
        turn: TurnId,
        cause: TurnCause,
        /// When it started.
        since_ms: i64,
        /// How long it has worked: its clock pauses while a request waits
        /// on the user.
        work: WorkClock,
    },
}

/// A running turn's work time: wall time since it started, less the
/// stretches it spent waiting on the user's answer to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkClock {
    /// Working since `since_ms`, after `prior_ms` of work before a pause.
    Running {
        since_ms: i64,
        #[serde(default, skip_serializing_if = "is_zero")]
        prior_ms: i64,
    },
    /// Waiting on the user, after `worked_ms` of work.
    Paused { worked_ms: i64 },
}

impl WorkClock {
    /// A clock started at `at_ms`.
    pub fn start(at_ms: i64) -> Self {
        Self::Running {
            since_ms: at_ms,
            prior_ms: 0,
        }
    }

    /// The work done as of `now_ms`.
    pub fn worked_ms(&self, now_ms: i64) -> i64 {
        match *self {
            Self::Running { since_ms, prior_ms } => prior_ms + (now_ms - since_ms).max(0),
            Self::Paused { worked_ms } => worked_ms,
        }
    }

    /// Stops it at `at_ms`; a paused one stays as it is.
    pub fn pause(&mut self, at_ms: i64) {
        *self = Self::Paused {
            worked_ms: self.worked_ms(at_ms),
        };
    }

    /// Starts it again at `at_ms`; a running one stays as it is.
    pub fn resume(&mut self, at_ms: i64) {
        if let Self::Paused { worked_ms } = *self {
            *self = Self::Running {
                since_ms: at_ms,
                prior_ms: worked_ms,
            };
        }
    }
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
    /// When its start was seen, in Unix milliseconds, from the evidence
    /// that reported it; kept by later updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    /// It runs in the background, past the tool call that started it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backgrounded: bool,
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

/// One step of the agent's task list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveTodo {
    /// The provider's ID for a step its task tools keep by ID; `None` for
    /// one from a list written whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    /// When the step last went in progress, in evidence time; `None` if it
    /// never did, or was put back to pending since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    /// When the step went from in progress to completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    /// Time since `started_ms` that no turn ran, which the step's time
    /// leaves out, not counting a stretch still open (`idle_since`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub idle_ms: i64,
    /// Since when no turn has run while the step is in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_since: Option<i64>,
}

impl LiveTodo {
    /// How long the step has been worked on, in ms: from `started_ms` to
    /// its end, the start of the current idle stretch, or `now_ms`, less
    /// the time no turn ran. `None` if it has no time.
    pub fn worked_ms(&self, now_ms: i64) -> Option<i64> {
        let start = self.started_ms?;
        let end = self.ended_ms.or(self.idle_since).unwrap_or(now_ms);
        Some((end - start - self.idle_ms).max(0))
    }
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

fn is_none_yet(n: &u32) -> bool {
    *n == 0
}

/// The main context's size at the agent's latest model call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    /// Input tokens of the latest main model call, cached or not; `None`
    /// after a compaction that didn't say how much it left, until the next
    /// call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// The context window of [`LiveState::model`], once the provider has
    /// reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// The system prompt, tools and other content beside the conversation,
    /// as the provider's latest breakdown measured it; the rest of
    /// `tokens` is the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<u64>,
    /// Where the provider compacts the context by itself, as its latest
    /// breakdown said; `None` if unknown or it doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacts_at: Option<u64>,
}

/// Token usage of the latest turn, as the provider reported it: summed over
/// the turn's model calls, so not the context's size.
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
    /// The provider's status string, such as `allowed`, `allowed_warning`
    /// or `rejected`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// How much of each of the plan's usage windows is used, as far as
    /// the report says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<PlanWindow>,
}

/// One usage window of the user's plan, as the provider reported it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWindow {
    pub span: PlanSpan,
    /// The share of the window's allowance used, in whole percent; above
    /// 100 when the provider says so.
    pub used_pct: u16,
    /// When the window starts afresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// The model group this window meters, when a provider splits quota
    /// across groups (e.g. Antigravity's "Gemini Models").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// How long a plan usage window lasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PlanSpan {
    FiveHours,
    SevenDays,
}

impl PlanSpan {
    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::FiveHours => 5 * 3_600_000,
            Self::SevenDays => 7 * 86_400_000,
        }
    }
}

/// A provider's report of plan usage, with when it was observed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUsage {
    pub at_ms: i64,
    /// Each window once per group, shortest first within each group.
    pub windows: Vec<PlanWindow>,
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

#[cfg(test)]
mod model_option_tests {
    use super::*;

    fn option(id: &str) -> ModelOption {
        ModelOption {
            id: id.into(),
            name: id.into(),
            provider: None,
            efforts: Vec::new(),
            default: false,
            default_effort: None,
            speeds: Vec::new(),
        }
    }

    #[test]
    fn a_model_is_found_by_its_id_or_its_only_provider() {
        let models: Vec<_> = ["openai/gpt", "deepseek/flash", "other/flash"]
            .map(option)
            .into();
        assert_eq!(
            ModelOption::find(&models, "openai/gpt").unwrap().id,
            "openai/gpt"
        );
        assert_eq!(ModelOption::find(&models, "gpt").unwrap().id, "openai/gpt");
        // Two providers serve it: no one is named.
        assert!(ModelOption::find(&models, "flash").is_none());
        assert!(ModelOption::find(&models, "").is_none());
    }

    #[test]
    fn a_model_is_found_by_its_only_name() {
        let named = |id: &str, name: &str| ModelOption {
            name: name.into(),
            ..option(id)
        };
        let models = vec![
            named("gemini-4-neon", "Gemini 4 Neon"),
            named("a", "Twice"),
            named("b", "Twice"),
        ];
        assert_eq!(
            ModelOption::find(&models, "Gemini 4 Neon").unwrap().id,
            "gemini-4-neon"
        );
        assert!(ModelOption::find(&models, "Twice").is_none());
    }
}
