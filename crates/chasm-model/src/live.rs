//! Session state derived from evidence, beside the transcript.

use serde::{Deserialize, Serialize};

use crate::event::{Request, RunOutcome, TurnCause, TurnOutcome};
use crate::id::{ItemId, RequestId, RunSeq, TaskId, TurnId};
use crate::item::{SubagentOutcome, SubagentPhase, TodoStatus};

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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

impl PendingQuestion {
    pub fn as_question(&self) -> crate::AsyncQuestion {
        crate::AsyncQuestion {
            id: self.id.clone(),
            title: self.title.clone(),
            options: self.options.clone(),
        }
    }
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
    /// Approvals of the latest run that chasm answers itself, by sending
    /// the call back to the agent ([`Request::Approval`]'s `flagged`), and
    /// whose answer the agent hasn't taken yet. The user is never asked
    /// these, so they aren't among [`Self::open_requests`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sending_back: Vec<OpenRequest>,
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
    /// kept across runs; empty until it lists them.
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
    #[serde(default, skip_serializing_if = "is_zero_u32")]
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
    /// The provider's latest rate-limit rejection, until the provider allows
    /// requests again. One whose reset time is known outlasts the end of its
    /// run, unless the user or a rewind stopped it, until a later run could
    /// find otherwise: one started for anything but a restart by chasm, or
    /// a turn of one. Whether its reset time has passed is for the reader to
    /// judge.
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
    /// The tool calls it has made.
    #[serde(default)]
    pub step_count: u32,
    /// Its tool calls one by one, as its transcript records them. Empty
    /// while it is at work: its task carries the tape then.
    #[serde(default, skip_serializing_if = "StepTape::is_empty")]
    pub tape: StepTape,
    /// The messages it sent the agent that started it, oldest first, each
    /// whole.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<ChildMessage>,
}

impl ChildWork {
    /// Its task, and so its scope: what it did, as the agent's own
    /// transcript of it records, is that scope's items.
    pub fn task(&self) -> TaskId {
        TaskId::detached(&self.call)
    }

    /// Its last message to the agent that started it: its report, once it
    /// has settled.
    pub fn report(&self) -> Option<&str> {
        (self.messages.last())
            .map(|m| m.text.trim())
            .filter(|t| !t.is_empty())
    }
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// What it is for, as the agent's own picker says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The model ID it stands for, where `id` is an alias the agent
    /// resolves, as Claude Code's `opus` is `claude-opus-5-5`: the agent
    /// reports the model it runs by this ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
}

impl ModelOption {
    pub fn supports_speed(&self, tier: &str) -> bool {
        self.speeds.iter().any(|t| t.id == tier)
    }

    /// Whether it is known not to take `effort`. OpenCode lists efforts for
    /// the selected model only, which it marks as the default: another's
    /// aren't known.
    pub fn refuses_effort(&self, harness: crate::Harness, effort: &str) -> bool {
        let known = harness != crate::Harness::OpenCode || self.default || !self.efforts.is_empty();
        known && !self.efforts.iter().any(|e| e == effort)
    }

    /// The model `id` is among `models` ([`find`](Self::find)), else the
    /// one the agent marks its default.
    pub fn speed_model<'a>(models: &'a [Self], id: Option<&str>) -> Option<&'a Self> {
        match id {
            Some(id) => Self::find(models, id),
            None => models.iter().find(|m| m.default),
        }
    }

    /// The model of this ID among `models`; else the first that resolves
    /// to `id` ([`resolved`](Self::resolved)), in a cloud provider's form
    /// or not ([`canonical_model_id`](crate::canonical_model_id)), with a
    /// `[1m]` window or without; else the
    /// only one whose ID ends in `/` and `id`, a model named without its
    /// provider, as Pi's settings may; else the only one named `id`, as
    /// agy's settings name a model; else the one whose ID that name spells,
    /// as those settings keep a name agy has since changed: "Gemini 4 Neon"
    /// is `gemini-4-neon`, now listed as "Gemini Neon".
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
                let canonical = crate::canonical_model_id(id);
                // `claude-opus-5-5[1m]` is `opus` unless `opus[1m]` is listed.
                let base = canonical.split_once('[').map(|(base, _)| base);
                let resolves = |to: &dyn Fn(&str) -> bool| {
                    (models.iter()).find(|m| m.resolved.as_deref().is_some_and(to))
                };
                resolves(&|r| r == id || r == canonical).or_else(|| resolves(&|r| Some(r) == base))
            })
            .or_else(|| {
                only(
                    (models.iter())
                        .filter(|m| m.id.strip_suffix(id).is_some_and(|p| p.ends_with('/'))),
                )
            })
            .or_else(|| only(models.iter().filter(|m| m.name == id)))
            .or_else(|| {
                let spelled = id.to_lowercase().replace([' ', '.'], "-");
                models.iter().find(|m| m.id == spelled)
            })
    }
}

impl LiveState {
    /// The listed model `model` is, as [`ModelOption::find`] has it.
    pub fn model_option(&self, model: &str) -> Option<&ModelOption> {
        ModelOption::find(&self.models, model)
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

impl LiveState {
    /// The rejection that failed the latest turn and when it resets, if one
    /// of known reset did and the session waits for a prompt since, whether
    /// or not its run still runs.
    pub fn limited_turn(&self) -> Option<(&RateLimitEpisode, i64)> {
        let episode = self.rate_limit_rejection.as_ref()?;
        let reset = episode.resets_at_ms?;
        let end = self.last_turn_end.as_ref()?;
        let failed = !matches!(self.run, RunState::NotStarted {})
            && matches!(self.turn, TurnState::Idle {})
            && self.open_requests.is_empty()
            && end.turn.run == episode.run
            && Some(end.turn) <= self.last_turn
            && end.at_ms >= episode.since_ms
            && matches!(end.outcome, TurnOutcome::Error { .. });
        failed.then_some((episode, reset))
    }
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

impl TurnState {
    /// Whether a quiet idle compaction started by Chasm is running.
    pub fn is_idle_compacting(&self) -> bool {
        matches!(self, Self::Running { cause, .. } if cause.is_idle_compact())
    }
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

/// A background task or a subagent. Its [`TaskId`] is the provider's, the
/// one a stop names, and for a subagent the identity of everything of it:
/// its launch item's `task`, its scope ([`ScopeId::Agent`]), its report
/// item and the approvals attributed to it.
///
/// [`ScopeId::Agent`]: crate::ScopeId::Agent
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskState {
    pub id: TaskId,
    pub kind: TaskKind,
    /// What it is for, in a few words. An update that leaves it empty
    /// keeps it, and a subagent's that has none takes its launch
    /// item's.
    pub description: String,
    /// The task's whole lifecycle. An update tells it anew, but for a
    /// subagent whose report item is made: that one has ended for good.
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
    /// The subagent whose task it is, by that subagent's task: a command
    /// a subagent left running, say. `None` for the agent's own, and
    /// where the harness doesn't say; an update that leaves it out
    /// keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TaskId>,
    /// The model a subagent runs, or was asked to run, when known. Where
    /// its launch item names one
    /// ([`AgentInfo::model`](crate::AgentInfo::model)),
    /// the reducer keeps this the same; an update that leaves it out
    /// keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The kind of agent a subagent is
    /// ([`AgentInfo::agent_type`](crate::AgentInfo::agent_type)), kept
    /// as [`Self::model`] is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// What it last reported of its work, while it runs; an update that
    /// leaves a field out keeps it. Once it has ended, its last.
    #[serde(default, skip_serializing_if = "TaskProgress::is_empty")]
    pub progress: TaskProgress,
    /// The steps it has taken, as told one by one
    /// ([`CanonicalEvent::TaskStep`]). The reducer's alone: an update's
    /// own is left out. Once the task has ended, its latest
    /// [`STEP_TAPE_ENDED_MAX`] at most, every one still counted.
    ///
    /// [`CanonicalEvent::TaskStep`]: crate::CanonicalEvent::TaskStep
    #[serde(default, skip_serializing_if = "StepTape::is_empty")]
    pub tape: StepTape,
}

/// Bytes of [`TaskProgress::activity`] the reducer keeps at most.
pub const TASK_ACTIVITY_MAX: usize = 200;

/// What a running task reports of its work so far. A field the harness
/// doesn't report is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProgress {
    /// What it is doing now, in a few words, such as `Reading dock.rs`;
    /// at most [`TASK_ACTIVITY_MAX`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// The provider's name of the tool it used last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The tool calls it has made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    /// The tokens it has used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
}

impl TaskProgress {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Takes what `newer` tells, its activity on one line as
    /// [`command_line`] shows it, as an activity may name a command of
    /// several lines, and cut to [`TASK_ACTIVITY_MAX`]; what it leaves
    /// out stays.
    pub fn merge(&mut self, newer: Self) {
        if let Some(activity) = newer.activity {
            let mut activity = command_line(&activity);
            activity.truncate(activity.floor_char_boundary(TASK_ACTIVITY_MAX));
            self.activity = Some(activity);
        }
        self.tool = newer.tool.or(self.tool.take());
        self.steps = newer.steps.or(self.steps);
        self.tokens = newer.tokens.or(self.tokens);
    }
}

/// Steps a [`StepTape`] keeps at most: its latest.
pub const STEP_TAPE_MAX: usize = 300;

/// Steps the tape of a task that has ended keeps at most in
/// [`LiveState`]: its latest, enough for a row to show. The item that
/// tells how the task ended keeps them up to [`STEP_TAPE_MAX`].
pub const STEP_TAPE_ENDED_MAX: usize = 32;

/// What a step did, as far as its tool tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StepKind {
    /// Read a file or a page.
    Read,
    /// Searched files, their contents or the web.
    Search,
    /// Ran a command.
    Command,
    /// Changed a file.
    Edit,
    /// Anything else.
    Other,
}

/// How far a step has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StepState {
    /// Under way: its result is still to come.
    Running,
    /// Under way and held until an approval of its own is answered. The
    /// reducer tells it of the step an open approval names
    /// ([`Request::Approval`](crate::Request::Approval)'s `item`).
    Waiting,
    /// Went through.
    #[default]
    Done,
    /// Ended in an error.
    Failed,
    /// Was refused: the user, or a rule, denied its approval.
    Denied,
}

impl StepState {
    fn is_done(&self) -> bool {
        *self == Self::Done
    }

    /// Whether its result is still to come.
    pub fn is_under_way(&self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

/// One step a task took: one tool call of a subagent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Step {
    pub kind: StepKind,
    #[serde(default, skip_serializing_if = "StepState::is_done")]
    pub state: StepState,
}

/// How many steps a task took of each [`StepKind`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepCounts {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub read: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub search: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub command: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub edit: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub other: u32,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

impl StepCounts {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The steps of every kind together.
    pub fn total(&self) -> u32 {
        [self.read, self.search, self.command, self.edit, self.other]
            .into_iter()
            .fold(0, u32::saturating_add)
    }

    pub fn of(&self, kind: StepKind) -> u32 {
        match kind {
            StepKind::Read => self.read,
            StepKind::Search => self.search,
            StepKind::Command => self.command,
            StepKind::Edit => self.edit,
            StepKind::Other => self.other,
        }
    }

    fn of_mut(&mut self, kind: StepKind) -> &mut u32 {
        match kind {
            StepKind::Read => &mut self.read,
            StepKind::Search => &mut self.search,
            StepKind::Command => &mut self.command,
            StepKind::Edit => &mut self.edit,
            StepKind::Other => &mut self.other,
        }
    }
}

/// The steps a task has taken, in the order it took them: its latest
/// one by one, and all of them counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepTape {
    /// Its latest steps, oldest first: at most [`STEP_TAPE_MAX`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// Every step it took by kind, those [`Self::steps`] no longer
    /// keeps too.
    #[serde(default, skip_serializing_if = "StepCounts::is_empty")]
    pub counts: StepCounts,
}

/// How a step of a [`StepTape`] is to be shown ([`StepTape::marks`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepMark {
    /// Went through, or was under way when its task ended.
    Done,
    /// Failed or was denied.
    Failed,
    /// Under way now: more than one is, of a task that takes steps side
    /// by side.
    Current,
    /// Under way and waiting on an approval.
    Waiting,
}

impl StepTape {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.counts.is_empty()
    }

    /// Every step taken, those no longer kept too.
    pub fn total(&self) -> u32 {
        self.counts.total()
    }

    /// The steps taken before the oldest one kept.
    pub fn dropped(&self) -> u32 {
        (self.total()).saturating_sub(u32::try_from(self.steps.len()).unwrap_or(u32::MAX))
    }

    /// Adds a step as the latest, dropping the oldest past
    /// [`STEP_TAPE_MAX`], and returns which step of all it is, from 0.
    pub fn push(&mut self, step: Step) -> u32 {
        let nth = self.total();
        *self.counts.of_mut(step.kind) = self.counts.of(step.kind).saturating_add(1);
        self.steps.push(step);
        self.keep_last(STEP_TAPE_MAX);
        nth
    }

    /// The `nth` step of all, if still kept.
    pub fn get(&self, nth: u32) -> Option<Step> {
        let ix = usize::try_from(nth.checked_sub(self.dropped())?).ok()?;
        self.steps.get(ix).copied()
    }

    /// Makes the `nth` step of all, counted as a `was` so far, `step`:
    /// counted as its kind now, and changed among [`Self::steps`] if
    /// still kept. Whether there is such a step.
    pub fn set(&mut self, nth: u32, was: StepKind, step: Step) -> bool {
        if nth >= self.total() {
            return false;
        }
        let dropped = self.dropped();
        if step.kind != was && self.counts.of(was) > 0 {
            *self.counts.of_mut(was) -= 1;
            *self.counts.of_mut(step.kind) = self.counts.of(step.kind).saturating_add(1);
        }
        let kept =
            (nth.checked_sub(dropped)).and_then(|ix| self.steps.get_mut(usize::try_from(ix).ok()?));
        if let Some(slot) = kept {
            *slot = step;
        }
        true
    }

    /// The steps taken: the most this tape or the `told` count tells,
    /// `None` where neither tells any.
    pub fn step_count(&self, told: Option<u32>) -> Option<u32> {
        match self.total() {
            0 => told,
            n => Some(n.max(told.unwrap_or(0))),
        }
    }

    /// Keeps its latest `n` steps at most; every step stays counted.
    pub fn keep_last(&mut self, n: usize) {
        let over = self.steps.len().saturating_sub(n);
        self.steps.drain(..over);
    }

    /// Where among [`Self::steps`] the current step is: the latest one
    /// under way.
    pub(crate) fn current(&self) -> Option<usize> {
        self.steps.iter().rposition(|s| s.state.is_under_way())
    }

    /// How each of [`Self::steps`] is to be shown, oldest first; take
    /// the latest few from its end. Of a task no longer `at_work` none
    /// is under way. Of one whose subagent `waits` on an approval that
    /// no step is known to be held for ([`StepState::Waiting`]), the
    /// current step is the one waiting.
    pub fn marks(
        &self,
        at_work: bool,
        waits: bool,
    ) -> impl DoubleEndedIterator<Item = (StepKind, StepMark)> + ExactSizeIterator + '_ {
        let held = self.steps.iter().any(|s| s.state == StepState::Waiting);
        let guessed = (waits && !held).then(|| self.current()).flatten();
        self.steps.iter().enumerate().map(move |(ix, step)| {
            let mark = match step.state {
                StepState::Failed | StepState::Denied => StepMark::Failed,
                StepState::Done => StepMark::Done,
                StepState::Running | StepState::Waiting if !at_work => StepMark::Done,
                StepState::Waiting => StepMark::Waiting,
                StepState::Running if guessed == Some(ix) => StepMark::Waiting,
                StepState::Running => StepMark::Current,
            };
            (step.kind, mark)
        })
    }
}

/// `text`, a command or what describes one, on one line: its first line
/// that isn't a shell comment, trimmed, with `…` for the lines left out.
pub fn command_line(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let Some(&first) = lines.first() else {
        return String::new();
    };
    let line = lines.iter().find(|l| !l.starts_with('#')).unwrap_or(&first);
    match lines.len() {
        1 => line.to_string(),
        _ => format!("{line} …"),
    }
}

/// `text` on one line: its runs of whitespace, line breaks among them,
/// folded into single spaces, and trimmed.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl TaskState {
    /// The task on one line, as a status line names it: its description
    /// as [`command_line`] shows it. A harness's own description of a
    /// command is a line; a command with no description is described by
    /// itself.
    pub fn label(&self) -> String {
        command_line(&self.description)
    }

    /// Whether it is a subagent the agent launched itself: a
    /// [`TaskKind::Subagent`] that is no subagent's own
    /// ([`Self::parent`]). A subagent's own subagents are left to its
    /// transcript; every surface that lists or counts a session's
    /// subagents counts these.
    pub fn is_own_subagent(&self) -> bool {
        self.kind == TaskKind::Subagent && self.parent.is_none()
    }

    /// A task as its start reports it: running, in the foreground, with
    /// nothing else known of it.
    pub fn started(id: TaskId, kind: TaskKind, description: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            description: description.into(),
            status: TaskStatus::Running,
            item: None,
            started_ms: None,
            backgrounded: false,
            parent: None,
            model: None,
            agent_type: None,
            progress: TaskProgress::default(),
            tape: StepTape::default(),
        }
    }

    /// Takes what `newer`, an update of the same task, tells; what it
    /// leaves out stays, and its tape is the reducer's alone. Of a
    /// `settled` task, one whose report told how it ended, the status
    /// and what made the report stay what they were.
    pub fn merge(&mut self, newer: Self, settled: bool) {
        let status = if settled { self.status } else { newer.status };
        // An ended task's progress is its last.
        if self.status == TaskStatus::Running || status == TaskStatus::Running {
            self.progress.merge(newer.progress);
        }
        if !newer.description.is_empty() {
            self.description = newer.description;
        }
        self.item = newer.item.or(self.item.take());
        self.started_ms = self.started_ms.or(newer.started_ms);
        self.parent = newer.parent.or(self.parent.take());
        self.model = newer.model.or(self.model.take());
        self.agent_type = newer.agent_type.or(self.agent_type.take());
        if !settled {
            self.kind = newer.kind;
            self.backgrounded = newer.backgrounded;
        }
        self.status = status;
    }

    /// The steps it has taken as its tape is to be shown
    /// ([`StepTape::marks`]): of one at work in `live`, the current
    /// step, waiting where an approval of its own is open.
    pub fn step_marks(
        &self,
        live: &LiveState,
    ) -> impl DoubleEndedIterator<Item = (StepKind, StepMark)> + ExactSizeIterator + '_ {
        let at_work =
            self.status == TaskStatus::Running && matches!(live.run, RunState::Running { .. });
        self.tape.marks(at_work, live.subagent_waits(&self.id))
    }

    /// The steps it has taken: the most its tape or its own report
    /// ([`TaskProgress::steps`]) tells, `None` where neither tells any.
    pub fn step_count(&self) -> Option<u32> {
        self.tape.step_count(self.progress.steps)
    }

    /// Where a subagent's task is: at work, waiting on an approval of
    /// its own in `live`, or ended as its status says. Never
    /// [`SubagentPhase::Starting`], which is a launch without a task.
    pub fn phase(&self, live: &LiveState) -> SubagentPhase {
        match SubagentOutcome::of(self.status) {
            Some(outcome) => outcome.into(),
            None if live.subagent_waits(&self.id) => SubagentPhase::NeedsApproval,
            None => SubagentPhase::Working,
        }
    }
}

impl LiveState {
    /// The task with this ID, running or ended, if the latest run has
    /// reported one.
    pub fn task(&self, id: &TaskId) -> Option<&TaskState> {
        self.tasks.iter().find(|t| &t.id == id)
    }

    /// The task with this ID if it still runs.
    pub(crate) fn running_task_mut(&mut self, id: &TaskId) -> Option<&mut TaskState> {
        (self.tasks.iter_mut()).find(|t| &t.id == id && t.status == TaskStatus::Running)
    }

    /// The agent's own subagents at work ([`TaskState::is_own_subagent`]),
    /// in start order: none once the run ended.
    pub fn live_subagents(&self) -> impl Iterator<Item = &TaskState> {
        let up = matches!(self.run, RunState::Running { .. });
        (self.tasks.iter())
            .filter(move |t| up && t.is_own_subagent() && t.status == TaskStatus::Running)
    }

    /// The tasks still running that are the agent's own, none of a
    /// subagent's ([`TaskState::parent`]) and no subagent: what it left
    /// running in the background itself.
    pub fn own_background_tasks(&self) -> impl Iterator<Item = &TaskState> + Clone {
        (self.tasks.iter()).filter(|t| {
            t.status == TaskStatus::Running && t.kind != TaskKind::Subagent && t.parent.is_none()
        })
    }

    /// Whether open request `req` keeps the agent itself from working:
    /// any does, but one a subagent in the background asks
    /// ([`Request::subagent`]), which waits alone.
    pub fn blocks_agent(&self, req: &Request) -> bool {
        (req.subagent())
            .and_then(|task| self.task(task))
            .is_none_or(|task| !task.backgrounded)
    }

    /// Whether an open approval is attributed to subagent `task`
    /// ([`Request::subagent`]).
    pub fn subagent_waits(&self, task: &TaskId) -> bool {
        (self.open_requests.iter()).any(|r| r.req.subagent() == Some(task))
    }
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

impl PlanWindow {
    /// When the window, as reported at `at_ms`, is over and its figure void:
    /// at its reset, or without one, once as long as it lasts has passed.
    pub fn ends_ms(&self, at_ms: i64) -> i64 {
        self.resets_at_ms
            .unwrap_or_else(|| at_ms.saturating_add(self.span.duration_ms()))
    }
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

impl PlanUsage {
    /// How old a report may be to be taken as current.
    const CURRENT_MS: i64 = 10 * 60_000;

    /// Whether a report observed at `at_ms` is too old by `now_ms` to be
    /// taken as current, so that its age is worth telling.
    pub fn is_old(at_ms: i64, now_ms: i64) -> bool {
        now_ms - at_ms > Self::CURRENT_MS
    }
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
mod task_label_tests {
    use super::*;

    #[test]
    fn a_progress_activity_naming_a_multi_line_command_is_kept_on_one_line() {
        let mut progress = TaskProgress::default();
        progress.merge(TaskProgress {
            activity: Some("Running cd /tmp/aud && python3 -I - <<'E'\nimport json\nE".into()),
            ..TaskProgress::default()
        });
        assert_eq!(
            progress.activity.as_deref(),
            Some("Running cd /tmp/aud && python3 -I - <<'E' …")
        );
        progress.merge(TaskProgress {
            activity: Some("Reading dock.rs".into()),
            ..TaskProgress::default()
        });
        assert_eq!(progress.activity.as_deref(), Some("Reading dock.rs"));
    }
}

#[cfg(test)]
mod model_option_tests {
    use super::*;

    fn option(id: &str) -> ModelOption {
        ModelOption {
            description: None,
            resolved: None,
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
}
