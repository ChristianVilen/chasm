//! Canonical events: what the provider mapper emits and the reducer folds.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::id::{ActionId, ItemId, RequestId, RunSeq, ScopeId, TaskId, TurnId};
use crate::item::{AgentInfo, Item, ItemKind, SubagentStats, Todo, TodoStatus, ToolResult};
use crate::live::{RateLimitInfo, StepKind, StepState, TaskProgress, TaskState, UsageSnapshot};
use crate::spool::SpoolPos;

/// What the provider reported about its next attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRetry {
    pub attempt: Option<u64>,
    pub max_attempts: Option<u64>,
    pub delay_ms: Option<u64>,
    pub reason: Option<String>,
}

impl ProviderRetry {
    /// Providers can add fractional milliseconds of jitter to a backoff.
    pub fn new(
        attempt: Option<u64>,
        max_attempts: Option<u64>,
        delay_ms: Option<f64>,
        reason: Option<String>,
    ) -> Self {
        Self {
            attempt: attempt.filter(|&n| n > 0),
            max_attempts: max_attempts.filter(|&n| n > 0),
            delay_ms: delay_ms
                .filter(|&ms| ms >= 0.0 && ms.is_finite())
                .map(|ms| ms.ceil() as u64),
            reason: reason.filter(|s| !s.trim().is_empty()),
        }
    }
}

/// One fact about a session, in evidence order. The caller supplies each
/// event's evidence position and time alongside it; the reducer keys items
/// it creates itself, such as notices, by that position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "events are folded one at a time, never held in bulk, and a completed \
              item, the largest, is among the commonest"
)]
pub enum CanonicalEvent {
    RunStarted {
        run: RunSeq,
        /// The provider's session ID from this run's init frame. The next
        /// resume uses the latest one recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_session: Option<String>,
    },
    TurnStarted {
        turn: TurnId,
        cause: TurnCause,
    },
    /// The agent's own ID of running turn `turn`, for an agent whose
    /// interrupts and steers name the turn they are for.
    TurnNamed {
        turn: TurnId,
        native: String,
    },
    /// The harness reports separately when it takes up this steer.
    SteerPending {
        turn: TurnId,
        action: ActionId,
    },
    /// The harness recorded the user message, beyond accepting the write.
    UserMessageRecorded {
        action: ActionId,
    },
    ItemStarted {
        id: ItemId,
        kind: ItemKind,
        scope: ScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<ItemId>,
    },
    ItemDelta {
        id: ItemId,
        delta: Delta,
    },
    /// The item's authoritative state, replacing any delta state.
    ItemCompleted {
        item: Item,
    },
    /// A result for a completed tool call or subagent item, which the
    /// reducer attaches to it.
    ItemResult {
        id: ItemId,
        result: ToolResult,
    },
    /// The end of what a running tool call has printed so far, at most
    /// [`TAIL_MAX`](crate::TAIL_MAX) bytes, replacing the last. Its result
    /// still closes it.
    ToolProgress {
        id: ItemId,
        tail: String,
    },
    /// The agent reported progress without a timeline update.
    WorkObserved {},
    RequestOpened {
        id: RequestId,
        req: Request,
    },
    RequestResolved {
        id: RequestId,
        how: Resolution,
    },
    /// A task as the harness now reports it, whole: its start, a change of
    /// its status or of what else it tells. The reducer keeps what an
    /// update leaves out where [`TaskState`] says so.
    TaskUpdated {
        task: TaskState,
    },
    /// What running task `task` reports of its work; a field left out
    /// keeps its value. Dropped unless the task is running, so a late one
    /// changes nothing of a task that ended.
    TaskProgress {
        task: TaskId,
        progress: TaskProgress,
    },
    /// A step running task `task` takes, or what became of one: a
    /// subagent's tool call. `step` is the call's item, which tells the
    /// task's steps apart and is what an approval of the call names
    /// ([`Request::Approval`]'s `item`): while such an approval is
    /// open, the step is [`StepState::Waiting`], and one denied is
    /// [`StepState::Denied`] whatever its end tells. A step is told as
    /// it starts ([`StepState::Running`]) and again as it ends, or only
    /// once it has ended; one not told before is the task's next.
    /// `kind` left out keeps what was told before, and is
    /// [`StepKind::Other`] for a step first told. Dropped unless the
    /// task is running.
    TaskStep {
        task: TaskId,
        step: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<StepKind>,
        state: StepState,
    },
    /// What the harness learned of subagent item `id` since its launch:
    /// the model it resolved to, its agent ID or output file, a
    /// background launch's acknowledgement, its stats. A field left out
    /// keeps its value ([`AgentInfo::merge`]). Once the item has ended,
    /// only what its report item carries too is kept, there: the model,
    /// the agent type and the output file.
    ///
    /// A subagent launched into the background gets its call's immediate
    /// result here, as [`AgentInfo::launch_ack`], and no
    /// [`Self::ItemResult`]: with no result of its own, its task's end
    /// ends it and makes its report item.
    SubagentInfo {
        id: ItemId,
        agent: AgentInfo,
    },
    /// What subagent `task` reported back, and what its work came to, as
    /// far as this evidence tells: it fills the subagent's report item
    /// in place, before or after the task's end made it, and what it
    /// leaves out stays. For a subagent that reports in its launch
    /// item's result instead, the stats go to that item while it is
    /// open, so before its result, and are held for one still to come;
    /// `text` is dropped. A tape among the stats is taken only where it
    /// counts more steps than the one [`Self::TaskStep`] made.
    SubagentReported {
        task: TaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "SubagentStats::is_empty")]
        stats: SubagentStats,
    },
    Usage {
        usage: UsageSnapshot,
    },
    /// A change the agent made to its main-scope task list, once the
    /// provider confirmed it.
    Todos {
        op: TodoOp,
    },
    /// What the provider said about the model and the main context; a
    /// field left out keeps its value.
    Context {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Input tokens of a main-scope model call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<u64>,
        /// The context window of `model`, or of the current model if
        /// `model` is left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<u64>,
    },
    /// The slash commands, skills and agents a prompt can name, as the
    /// agent now reports them, replacing what it reported before.
    Commands {
        commands: Vec<crate::AgentCommand>,
    },
    /// Something went wrong that doesn't end the turn, as the agent
    /// reported it: a setting it refused, or a failure of its own
    /// extensions. Shows as an error notice in the running turn.
    AgentError {
        message: String,
    },
    /// The agent answered a model or effort chasm gave it, taking it or
    /// not.
    ChoiceAnswered {},
    /// The models the agent can switch to and their reasoning efforts, as
    /// it now lists them, replacing what it listed before.
    Models {
        models: Vec<crate::ModelOption>,
    },
    /// The agent switched to `model` because chasm asked it to: the
    /// model its next turns use.
    ModelSwitched {
        model: String,
    },
    /// A permission switch answered by the agent, identified by its write.
    ModeAnswered {
        id: String,
        accepted: bool,
        restoring: bool,
    },
    /// The provider's effective settings or a refusal rule out Auto.
    AutoUnavailable {
        reason: String,
        code: Option<String>,
    },
    /// Models that explicitly exclude Claude Auto.
    AutoUnsupported {
        models: Vec<String>,
    },
    /// The agent's permission mode, as it reports it at a turn's start or
    /// on a switch: for example Claude Code's `auto`.
    Mode {
        mode: String,
    },
    /// The agent's reasoning effort, as it reports it or as it took one
    /// chasm gave it; `None` for its own default.
    Effort {
        effort: Option<String>,
    },
    Speed {
        report: crate::SpeedReport,
    },
    /// The provider's breakdown of the main context, measured between
    /// turns.
    ContextSplit {
        /// The whole context, as `system` and the conversation.
        tokens: u64,
        /// Its system prompt, tools and other content beside the
        /// conversation.
        system: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<u64>,
        /// Where it compacts by itself; `None` if it doesn't.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compacts_at: Option<u64>,
    },
    RateLimit {
        limit: RateLimitInfo,
    },
    /// A provider backoff, or an explicit end to the wait.
    ProviderRetry {
        retry: Option<ProviderRetry>,
    },
    /// The agent began compacting its context: on a compact command, or by
    /// itself once the context filled. `Compacted` or `CompactFailed`
    /// ends it.
    Compacting {},
    /// The agent compacted its context, with the token counts before and
    /// after where it gives them.
    Compacted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_tokens: Option<u64>,
    },
    /// The agent couldn't compact its context: the context it had stands.
    CompactFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The agent dropped the conversation and goes on in a new one, empty
    /// but for its system prompt, as Claude Code's `/clear` does.
    ContextReset {
        cause: crate::ResetCause,
    },
    /// The agent told of something across the transcript: one of the
    /// notices an agent reports, as [`crate::Notice::Vcs`],
    /// [`crate::Notice::Published`] or [`crate::Notice::Note`].
    Noted {
        notice: crate::Notice,
    },
    TurnEnded {
        turn: TurnId,
        outcome: TurnOutcome,
    },
    /// The harness answered `turn`'s prompt itself, as a slash command,
    /// with no model call: the turn did no work to time.
    AnsweredLocally {
        turn: TurnId,
    },
    /// The agent's goal as it now reports it; `None` once it has none.
    Goal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<crate::Goal>,
    },
    /// chasm's answer to an approval allowed calls matching `rules` from
    /// now on: rules the session keeps across runs.
    RulesAllowed {
        rules: Vec<PermissionRule>,
    },
    /// Every request still open resolves to [`Resolution::Expired`].
    RunEnded {
        outcome: RunOutcome,
    },
    /// How far the run's opening exchange with an agent that has one
    /// (such as ACP's `initialize` and `session/new`) has got. Prompts
    /// can only go to a run whose handshake is [`Handshake::Ready`].
    Handshake {
        stage: Handshake,
    },
    /// A frame the mapper doesn't know, kept verbatim.
    Raw {
        at: SpoolPos,
        json: RawJson,
    },
}

/// Exact JSON text from the evidence. Compares by its text.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RawJson(pub Box<RawValue>);

impl PartialEq for RawJson {
    fn eq(&self, other: &Self) -> bool {
        self.0.get() == other.0.get()
    }
}

impl Eq for RawJson {}

/// The exact text of a JSON line, without its line ending. Panics unless
/// `line` is UTF-8 JSON, as a line a JSON parser accepted is.
pub fn raw_json(line: &[u8]) -> RawJson {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let text = String::from_utf8(line.to_vec()).expect("serde_json parsed it, so it is UTF-8");
    RawJson(RawValue::from_string(text).expect("serde_json parsed it"))
}

/// `line` as [`raw_json`] keeps it when it is JSON, and otherwise as a JSON
/// string of its text, for output a provider printed that isn't JSON.
pub fn raw_json_or_text(line: &[u8]) -> RawJson {
    match serde_json::from_slice::<&RawValue>(line) {
        Ok(_) => raw_json(line),
        Err(_) => {
            let text = String::from_utf8_lossy(line);
            RawJson(serde_json::value::to_raw_value(&text).expect("a string"))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnCause {
    /// A prompt, by the action that sent it when chasm did.
    Prompt {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        /// The provider's ID of the user message that started it, which
        /// an interrupt names so it stops this turn and no later one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// A prompt sent into the running turn. Only harnesses with a separate
    /// pickup signal also report [`CanonicalEvent::SteerPending`].
    Steer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
    },
    /// The agent continued on its own after a resume.
    Resume {},
    /// A background task finished and woke the agent.
    Task { task: TaskId },
    /// A compaction turn, which takes no prompt until it ends. `idle` is true
    /// when Chasm triggered it while the chat was idle so it stays quiet.
    Compact {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        idle: bool,
    },
}

impl TurnCause {
    /// Whether this turn is an idle compaction started by Chasm.
    pub fn is_idle_compact(&self) -> bool {
        matches!(self, Self::Compact { idle: true })
    }
}

/// A change to the agent's task list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TodoOp {
    /// The whole list, written at once.
    Replace {
        todos: Vec<Todo>,
    },
    /// A step added under the provider's ID, at the end.
    Create {
        id: String,
        todo: Todo,
    },
    /// Fields of the step with the provider's ID; one left out keeps its
    /// value.
    Update {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<TodoStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_form: Option<String>,
    },
    Delete {
        id: String,
    },
}

/// Text that extends a streaming item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delta {
    /// Extends assistant text, reasoning or plan Markdown.
    Text { text: String },
    /// Extends a tool call's input JSON, which the reducer reads as far
    /// as it goes.
    ToolInput { partial_json: String },
}

/// What a blocking request asks for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "an approval outgrows the lint's limit only where serde_json's \
              preserve_order feature is on, as in the GPUI graph; requests are few, \
              and most are approvals"
)]
pub enum Request {
    /// The shim holds the request and its response outside durable evidence.
    Interactive {},
    /// Permission to run a tool.
    Approval {
        tool: String,
        input: serde_json::Value,
        /// The tool call item it gates, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<ItemId>,
        /// The subagent whose tool call asks, by its task; `None` when
        /// the agent itself asks, or the harness doesn't say who does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent: Option<TaskId>,
        /// What the provider offers to stop asking for calls like this
        /// one, if anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<AlwaysOffer>,
        /// The provider's own options that allow or reject this call
        /// once, for a provider whose answer picks one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<ApprovalOptions>,
        /// Why the agent's own safety check holds this call, in its words,
        /// when the agent may be able to write the call so that the check
        /// passes it. While the agent bypasses permissions, chasm sends
        /// such a call back to it instead of asking the user
        /// ([`LiveState::sending_back`](crate::LiveState::sending_back)).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flagged: Option<String>,
    },
    Question {
        questions: Vec<Question>,
    },
    /// A request chasm doesn't understand. It can only be denied, or the turn
    /// interrupted, so it never deadlocks a session silently.
    Unsupported {
        subtype: String,
        raw: RawJson,
    },
}

impl Request {
    /// The subagent an approval is attributed to.
    pub fn subagent(&self) -> Option<&TaskId> {
        match self {
            Self::Approval { subagent, .. } => subagent.as_ref(),
            Self::Question { .. } | Self::Interactive {} | Self::Unsupported { .. } => None,
        }
    }
}

impl CanonicalEvent {
    /// Only the shim-issued handle and disposition belong in history.
    pub fn interaction(run: RunSeq, frame: &serde_json::Value) -> Option<Self> {
        if frame["chasm_withheld"]["error"] == "too long"
            && let Some(len) = frame["chasm_withheld"]["bytes"].as_u64()
        {
            return Some(Self::Noted {
                notice: crate::Notice::Note {
                    text: format!(
                        "Skipped a {len}-byte line of the agent's output, too long to read"
                    ),
                    warn: true,
                    detail: None,
                },
            });
        }
        let provider = frame["chasm_interaction"].as_str()?.to_owned();
        let id = RequestId { run, provider };
        let how = match frame["outcome"].as_str()? {
            "open" => {
                return Some(Self::RequestOpened {
                    id,
                    req: Request::Interactive {},
                });
            }
            "accept" => Resolution::Answered {
                action: None,
                answers: Vec::new(),
            },
            "decline" => Resolution::Denied {
                action: None,
                message: None,
                sent_back: false,
            },
            "cancel" => Resolution::Cancelled {},
            _ => return None,
        };
        Some(Self::RequestResolved { id, how })
    }
}

/// The options of a permission request that allow or reject the call
/// once, by the provider's IDs; one it didn't offer is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject: Option<String>,
}

/// A stage of a run's handshake (see [`CanonicalEvent::Handshake`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Handshake {
    /// The agent accepted the client: the session can be opened.
    /// `appends_system_prompt` says the agent takes text to add to its
    /// system prompt when a session opens.
    Initialized {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        appends_system_prompt: bool,
    },
    /// The agent told its configuration, of which chasm needs the
    /// instructions the user gave it, to add its own to: the session can
    /// be opened. When the configuration couldn't be read, `unread` is
    /// set: a thread opened with instructions of chasm's own would replace
    /// the user's, so it is opened without.
    Configured {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        developer_instructions: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unread: bool,
    },
    /// The agent's session `session` is open in this run.
    Ready { session: String },
    /// The handshake failed; the run can take no prompt.
    Failed {},
}

/// How an approval can also allow calls like it from now on, without
/// asking, in the provider's own terms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlwaysOffer {
    /// Allow rules added for the rest of the run; never empty.
    Rules { rules: Vec<PermissionRule> },
    /// A choice among the request's own options that allows always.
    Option {
        option_id: String,
        label: String,
        /// What the provider warns allowing always risks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
}

/// A permission rule: calls of `tool` matching `content`, or every call
/// of `tool` if `content` is `None`. `content` is in the provider's rule
/// syntax, such as a Bash command or a `prefix:*` pattern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// The agent's ID of the question, for an agent that takes answers by
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What an agent that needs a reason with a denial is told when the user
/// gives none: chasm's words, not the user's.
pub const DENIED_WITHOUT_MESSAGE: &str = "The user denied this.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    /// The tool was allowed. `action` is the chasm action that answered, when
    /// one did. `always` when the answer also allowed calls like it from
    /// then on; `rules`, the allow rules it added, for an agent whose answer
    /// names them. `mode`, the mode the answer put the agent in, as a
    /// plan's approval may.
    Approved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        always: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<PermissionRule>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<crate::AgentMode>,
    },
    Denied {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// chasm sent the call back by itself, for the agent to check and
        /// write differently; the user wasn't asked.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sent_back: bool,
    },
    /// A question was answered. `answers` holds the answer to each
    /// question, in the questions' order, for an agent whose answer says:
    /// the options picked and the user's own words, joined by `, `, and an
    /// empty string for a question left unanswered.
    Answered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        answers: Vec<String>,
    },
    /// chasm refused it unseen, being a request it doesn't serve; the
    /// agent carries on without it.
    Refused {},
    /// The agent withdrew it.
    Cancelled {},
    /// Its run ended while it was open.
    Expired {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnOutcome {
    Completed {},
    Interrupted {},
    Error {
        message: String,
    },
    /// The agent can't run turns until the user signs in to it again.
    SignedOut {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOutcome {
    /// The agent process exited, with a status or by a signal.
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
    },
    /// The agent process ended in response to a user-requested stop.
    Stopped {},
    /// The agent process exited because chasm stopped it to start it again
    /// in a new run, to apply a change of the session's approvals mode or
    /// to have it find a login it couldn't use.
    Restarted {},
    /// The agent process exited because chasm stopped it after it waited
    /// too long for a prompt, to free its memory. The session goes on: the
    /// next prompt resumes the conversation in a new run.
    IdleStopped {},
    /// chasm lost the run without seeing it exit.
    Interrupted {
        reason: InterruptReason,
    },
    SpawnFailed {
        message: String,
    },
    /// The session was rewound to before a prompt of this run: what came
    /// after is no longer the conversation. Rewind `rewind` took it back
    /// to before `prompt` (its text, cut short), with `files`.
    Rewound {
        rewind: crate::ActionId,
        prompt: String,
        files: RewoundFiles,
        /// The agent starts afresh and gets the conversation kept with
        /// the next prompt, as context.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        context: bool,
    },
}

/// What a rewind did to the session's files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RewoundFiles {
    /// They were left as they were.
    Kept {},
    /// They went back to how they were before the prompt: `paths` changed.
    Restored { paths: u32 },
    /// Putting them back failed; they are as they were.
    Failed { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterruptReason {
    /// The machine restarted.
    HostRestart,
    /// The shim died; the agent died with it.
    ShimCrash,
}

impl std::fmt::Display for InterruptReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ShimCrash => "shim_crash",
            Self::HostRestart => "host_restart",
        })
    }
}
