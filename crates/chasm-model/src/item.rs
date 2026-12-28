//! Timeline items: what a session's transcript shows.

use serde::{Deserialize, Serialize};

use crate::attachment::Attachment;
use crate::event::{Request, Resolution};
use crate::id::{ActionId, ItemId, RequestId, ScopeId, SessionId, TaskId, TurnId};
use crate::live::{ChildStatus, LiveState, StepTape, TaskStatus};
use crate::spool::SpoolPos;
use crate::tool_image::ToolImage;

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

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl Item {
    /// When a tool call began to run, for clocks and how long it took: its
    /// start, later by as long as it waited for the user's approval.
    pub fn ran_from_ms(&self) -> i64 {
        match &self.body {
            ItemBody::ToolCall { waited_ms, .. } => self.at_ms + waited_ms,
            _ => self.at_ms,
        }
    }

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

    /// Where a subagent item's subagent is, as the item and `live` tell;
    /// `None` for any other item. What the item records of its end comes
    /// first, so a subagent of an earlier run, whose task `live` no longer
    /// has, still tells how it ended.
    pub fn subagent_phase(&self, live: &LiveState) -> Option<SubagentPhase> {
        let ItemBody::Subagent {
            task,
            result,
            agent,
            ended_ms,
            ..
        } = &self.body
        else {
            return None;
        };
        Some(match result {
            Some(_) if agent.closed => SubagentPhase::Stopped,
            _ if self.status == ItemStatus::Interrupted => SubagentPhase::Stopped,
            Some(r) if r.outcome == ToolOutcome::Error => SubagentPhase::Failed,
            Some(r) if r.outcome == ToolOutcome::Interrupted => SubagentPhase::Stopped,
            // Its work is told beside the evidence, if at all.
            Some(_) if agent.detached => {
                let child = (agent.call.as_ref())
                    .and_then(|call| live.children.iter().find(|c| &c.call == call));
                match child.map(|c| &c.status) {
                    None | Some(ChildStatus::Working) => SubagentPhase::Working,
                    Some(ChildStatus::Idle) => SubagentPhase::Finished,
                    Some(ChildStatus::Failed { .. }) => SubagentPhase::Failed,
                    Some(ChildStatus::Stopped) => SubagentPhase::Stopped,
                }
            }
            _ if ended_ms.is_some() => SubagentPhase::Finished,
            _ => match task.as_ref().and_then(|id| live.task(id)) {
                Some(task) => task.phase(live),
                // Asked for before it has a task.
                None if live.asks_to_run(&self.id) => SubagentPhase::NeedsApproval,
                None if self.status == ItemStatus::Streaming => SubagentPhase::Starting,
                // A harness that reports no tasks says no more of it.
                None => SubagentPhase::Working,
            },
        })
    }
}

/// Where a subagent is, for every surface that shows one. Read from an
/// item, a task or a summary where it is shown, never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubagentPhase {
    /// Being launched: its launch is still being written, and no task is
    /// reported for it.
    Starting,
    Working,
    /// A tool call of its own waits for the user's approval.
    NeedsApproval,
    Finished,
    Failed,
    /// Stopped before it finished: by the user, by the agent that started
    /// it, or with its turn or run.
    Stopped,
}

impl SubagentPhase {
    /// Whether it hasn't ended.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Starting | Self::Working | Self::NeedsApproval)
    }
}

impl From<SubagentOutcome> for SubagentPhase {
    fn from(outcome: SubagentOutcome) -> Self {
        match outcome {
            SubagentOutcome::Finished => Self::Finished,
            SubagentOutcome::Failed => Self::Failed,
            SubagentOutcome::Stopped => Self::Stopped,
        }
    }
}

/// How a subagent's work ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SubagentOutcome {
    Finished,
    Failed,
    /// Stopped before it finished, by the user or the agent that started
    /// it.
    Stopped,
}

impl SubagentOutcome {
    /// The outcome a subagent's task ending as `status` gives it; `None`
    /// while the task runs.
    pub fn of(status: TaskStatus) -> Option<Self> {
        match status {
            TaskStatus::Running => None,
            TaskStatus::Completed => Some(Self::Finished),
            TaskStatus::Failed => Some(Self::Failed),
            TaskStatus::Stopped => Some(Self::Stopped),
        }
    }

    /// The outcome of a call that ended the same way.
    pub fn tool_outcome(self) -> ToolOutcome {
        match self {
            Self::Finished => ToolOutcome::Success,
            Self::Failed => ToolOutcome::Error,
            Self::Stopped => ToolOutcome::Interrupted,
        }
    }
}

/// What a subagent's work came to, as far as the harness tells: a figure
/// it doesn't give is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentStats {
    /// How long it worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// The tool calls it made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    /// The tokens it used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// The files its own applied edits changed, in the order first
    /// changed; empty when the harness doesn't tell them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileStat>,
    /// The files it changed that [`Self::files`] leaves out, counted
    /// together: a list too long to carry whole is cut, never the
    /// figures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more_files: Option<MoreFiles>,
    /// The steps it took, as its task's tape had them when it ended
    /// ([`TaskState::tape`](crate::TaskState::tape)); empty when none
    /// were told.
    #[serde(default, skip_serializing_if = "StepTape::is_empty")]
    pub tape: StepTape,
}

/// Files a [`SubagentStats`] doesn't list: how many, and the lines
/// added to and removed from them together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoreFiles {
    pub files: u32,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub removed: u32,
}

impl SubagentStats {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Takes what `newer` tells; what it leaves out stays. Its files
    /// are told whole, the listed and the left out together, and its
    /// tape only where it counts more steps than the one kept. Whether
    /// that changed anything.
    pub fn merge(&mut self, newer: Self) -> bool {
        let mut changed = take_changed(&mut self.duration_ms, newer.duration_ms);
        changed |= take_changed(&mut self.steps, newer.steps);
        changed |= take_changed(&mut self.tokens, newer.tokens);
        if (!newer.files.is_empty() || newer.more_files.is_some())
            && (self.files != newer.files || self.more_files != newer.more_files)
        {
            self.files = newer.files;
            self.more_files = newer.more_files;
            changed = true;
        }
        if newer.tape.total() > self.tape.total() {
            self.tape = newer.tape;
            changed = true;
        }
        changed
    }

    /// Takes `tape` if it counts more steps than the one kept, cloning it
    /// only then. Whether it did.
    pub fn merge_tape(&mut self, tape: &StepTape) -> bool {
        let newer = tape.total() > self.tape.total();
        if newer {
            self.tape = tape.clone();
        }
        newer
    }

    /// The files it changed, listed or not; `None` when none is known.
    pub fn file_count(&self) -> Option<u32> {
        let listed = u32::try_from(self.files.len()).unwrap_or(u32::MAX);
        let more = self.more_files.map_or(0, |m| m.files);
        Some(listed.saturating_add(more)).filter(|n| *n > 0)
    }

    /// The lines its edits added and removed over every file it
    /// changed, listed or not; `None` when no file is known.
    pub fn lines(&self) -> Option<(u32, u32)> {
        self.file_count()?;
        let more = self.more_files.unwrap_or_default();
        Some(
            (self.files.iter()).fold((more.added, more.removed), |(added, removed), f| {
                (
                    added.saturating_add(f.added),
                    removed.saturating_add(f.removed),
                )
            }),
        )
    }

    /// Keeps the first of [`Self::files`] whose paths fit `bytes`
    /// together and counts the rest in [`Self::more_files`], so the
    /// figures stay whole.
    pub fn cut_files(&mut self, bytes: usize) {
        let mut left = bytes;
        let keep = (self.files.iter())
            .position(|f| match left.checked_sub(f.path.len().max(1)) {
                Some(rest) => {
                    left = rest;
                    false
                }
                None => true,
            })
            .unwrap_or(self.files.len());
        if keep == self.files.len() {
            return;
        }
        let mut more = self.more_files.unwrap_or_default();
        for file in self.files.drain(keep..) {
            more.files = more.files.saturating_add(1);
            more.added = more.added.saturating_add(file.added);
            more.removed = more.removed.saturating_add(file.removed);
        }
        self.more_files = Some(more);
    }

    /// The steps it took: the most its tape or the harness's count
    /// tells, `None` where neither tells any.
    pub fn step_count(&self) -> Option<u32> {
        self.tape.step_count(self.steps)
    }
}

/// The lines a subagent's edits added to and removed from one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub removed: u32,
}

/// Who sent a prompt the user didn't.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptSource {
    /// The agent of chasm session `session`. Unless `no_report`, the turn
    /// that takes the prompt is reported back to it.
    Agent {
        session: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_report: bool,
    },
    /// chasm itself.
    Chasm { reason: ChasmSource },
}

impl PromptSource {
    /// What the user reads of a prompt sent as `text`: of an automation's
    /// run the automation's own prompt, without what the agent is told
    /// around it.
    pub fn prompt<'a>(source: Option<&'a Self>, text: &'a str) -> &'a str {
        match source {
            Some(Self::Chasm {
                reason: ChasmSource::Automation { prompt, .. },
            }) => prompt,
            _ => text,
        }
    }
}

/// Why chasm sent a prompt of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChasmSource {
    Ci {},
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
        /// For a wake-up its agent armed in a turn that took prompts of
        /// other agents: those prompts, each as its action and sender. The
        /// turn this wake takes is reported to their senders too.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reports: Vec<(ActionId, SessionId)>,
    },
    /// To report on a turn of the agent of `session` that took a prompt of
    /// this session's agent: the turn ended, or waits on the user.
    Report {
        session: SessionId,
        /// The request the turn waits on, for a report on one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
    },
    /// To go on in the worktree the session was moved to: its agent asked
    /// for the move in the turn before.
    Moved {
        /// The prompts of other agents that turn took, as a wake-up's: the
        /// turn this prompt starts is reported to their senders.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reports: Vec<(ActionId, SessionId)>,
    },
    /// The session's background watches found something: the prompt
    /// carries the findings for its agent to tell the user about.
    Watch {},
    /// The user answered the agent's request for control of its worktree's
    /// device, or the device closed.
    Device {},
    /// The first prompt of an automation's run. The message holds what
    /// chasm tells the agent around the automation's own `prompt`.
    Automation {
        name: String,
        prompt: String,
        /// What it was told of the runs before it, newest first.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        earlier: Vec<EarlierRun>,
    },
}

/// What a run of an automation is told of those before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EarlierRun {
    Told {
        /// When it was due, or else began.
        at_ms: i64,
        /// How it ended, in a word or two: "attention", "failed".
        how: String,
        /// What its agent reported, or why it failed.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        /// The user wrote in its chat.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replied: bool,
    },
    /// This many in a row had nothing to say.
    Quiet { count: u32 },
}

impl PromptSource {
    /// The session whose agent sent it, if an agent did.
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Self::Agent { session, .. } => Some(*session),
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
    SubagentReport {},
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
        /// The running turn this prompt steers, before it takes over.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steers: Option<TurnId>,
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
        /// How long it waited for the user's approval, or behind a call
        /// that did, which is no part of how long it ran. The reducer sets it once a request is answered.
        #[serde(default, skip_serializing_if = "is_zero")]
        waited_ms: i64,
    },
    /// A subagent the agent started. Its own items are in
    /// [`ScopeId::Agent`] with this item as their parent.
    Subagent {
        /// Known once the provider reports the task started.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        description: String,
        prompt: String,
        /// What its call returned: its report, for one that reports
        /// there. One that ended in the background with no result of its
        /// own has its report in a report item ([`AgentInfo::report`]),
        /// and the reducer gives it a result with no text that tells only
        /// how it ended.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<ToolResult>,
        /// When it finished, in evidence time: its result came, or the
        /// background task it ran as ended, or its turn or run ended
        /// first. The reducer sets it; `None` while it runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_ms: Option<i64>,
        /// What the harness says of the agent beyond its task.
        #[serde(default, skip_serializing_if = "AgentInfo::is_empty")]
        agent: AgentInfo,
    },
    /// What a background subagent came to, where it ended: the reducer
    /// makes one, in the main scope and in no turn, when the task of a
    /// subagent that got no result of its own ends, and fills it in place
    /// as more is told ([`CanonicalEvent::SubagentReported`]). It says
    /// who reported without its launch item, which may be far above.
    ///
    /// [`CanonicalEvent::SubagentReported`]: crate::CanonicalEvent::SubagentReported
    SubagentReport {
        /// The subagent: its task, and so its scope.
        task: TaskId,
        /// Its launch item, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch: Option<ItemId>,
        /// What it was asked to do, in a few words: its task's
        /// description when it ended.
        title: String,
        /// The model it ran, or was asked to run, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// The kind of agent it was ([`AgentInfo::agent_type`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_type: Option<String>,
        /// How it ended: as its task did.
        outcome: SubagentOutcome,
        /// Its report, whole, when it gave one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Its duration is the harness's, else the time from its task's
        /// start to its end; its steps and tokens the harness's, else
        /// its last progress's; its tape its task's.
        #[serde(default, skip_serializing_if = "SubagentStats::is_empty")]
        stats: SubagentStats,
        /// The file its transcript is written to
        /// ([`AgentInfo::output_file`]), when known: its launch item's,
        /// or what was told of it since.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_file: Option<String>,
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
            ItemBody::SubagentReport { .. } => ItemKind::SubagentReport {},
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
    /// The model its launch asked for, in the launch's own words, such
    /// as `sonnet`; [`Self::model`] is what that came to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
    /// The kind of agent it is, as the harness names it, such as
    /// `Explore`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// It runs in the background, past the call that started it: that
    /// call's result, if it gets one, isn't its report.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// The provider's own ID of the agent, where it has one beside the
    /// task's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The file the provider writes its transcript or output to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    /// What its call returned on launching it in the background, cut
    /// short: an acknowledgement, never its report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_ack: Option<String>,
    /// What its work came to, for one that reports in its result; one
    /// with a report item has them there.
    #[serde(default, skip_serializing_if = "SubagentStats::is_empty")]
    pub stats: Box<SubagentStats>,
    /// Its report item, once it ended in the background with no result
    /// of its own. The reducer's alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<ItemId>,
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

    /// Takes what `newer` tells; what it leaves out stays, and a flag
    /// once set stays set. [`Self::report`] isn't `newer`'s to tell.
    /// Whether that changed anything.
    pub fn merge(&mut self, newer: Self) -> bool {
        let mut changed = take_changed(&mut self.model, newer.model);
        changed |= take_changed(&mut self.effort, newer.effort);
        changed |= take_changed(&mut self.requested_model, newer.requested_model);
        changed |= take_changed(&mut self.agent_type, newer.agent_type);
        changed |= set_flag(&mut self.background, newer.background);
        changed |= take_changed(&mut self.agent_id, newer.agent_id);
        changed |= take_changed(&mut self.output_file, newer.output_file);
        changed |= take_changed(&mut self.launch_ack, newer.launch_ack);
        changed |= self.stats.merge(*newer.stats);
        changed |= set_flag(&mut self.closed, newer.closed);
        changed |= take_changed(&mut self.call, newer.call);
        changed |= set_flag(&mut self.detached, newer.detached);
        changed
    }
}

/// Makes `slot` what `newer` tells, if it tells anything else. Whether it
/// did.
fn take_changed<T: PartialEq>(slot: &mut Option<T>, newer: Option<T>) -> bool {
    if newer.is_none() || *slot == newer {
        return false;
    }
    *slot = newer;
    true
}

/// Sets `slot` if `set` is. Whether that changed it.
fn set_flag(slot: &mut bool, set: bool) -> bool {
    let changed = set && !*slot;
    *slot |= set;
    changed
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
    /// The images it showed the agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolImage>,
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
    /// The session moved from the worktree on branch `from` to the one on
    /// `to`, at `path`; a worktree on no branch is named by its directory.
    /// `changes` counts the files whose uncommitted changes came along.
    Moved {
        from: String,
        to: String,
        path: String,
        #[serde(default)]
        changes: u32,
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

/// What the note of a session's move ([`Notice::Moved`]) says.
pub fn moved_text(from: &str, to: &str, changes: u32) -> String {
    match changes {
        0 => format!("Moved from {from} to {to}"),
        1 => format!("Moved from {from} to {to} with 1 uncommitted change"),
        n => format!("Moved from {from} to {to} with {n} uncommitted changes"),
    }
}

#[cfg(test)]
mod subagent_tests {
    use serde_json::json;

    use super::*;
    use crate::event::Request;
    use crate::id::{RequestId, RunSeq};
    use crate::live::{ChildWork, OpenRequest, TaskKind, TaskState};

    fn subagent(status: ItemStatus, task: Option<&str>, result: Option<ToolOutcome>) -> Item {
        Item {
            id: ItemId::tool(RunSeq(1), "toolu_a"),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status,
            at_ms: 0,
            body: ItemBody::Subagent {
                task: task.map(|t| TaskId(t.into())),
                description: "explore".into(),
                prompt: "go".into(),
                result: result.map(|outcome| ToolResult {
                    outcome,
                    preview: String::new(),
                    full: None,
                    exit_code: None,
                    patch: Vec::new(),
                    images: Vec::new(),
                }),
                ended_ms: None,
                agent: AgentInfo::default(),
            },
        }
    }

    fn agent_mut(item: &mut Item) -> &mut AgentInfo {
        match &mut item.body {
            ItemBody::Subagent { agent, .. } => agent,
            _ => unreachable!(),
        }
    }

    fn task(id: &str, status: TaskStatus) -> TaskState {
        TaskState {
            status,
            ..TaskState::started(TaskId(id.into()), TaskKind::Subagent, "explore")
        }
    }

    #[test]
    fn a_subagent_item_is_in_one_phase() {
        use ItemStatus::{Complete, Interrupted, Streaming};
        use SubagentPhase::*;
        let mut live = LiveState::default();
        let phase = |item: &Item, live: &LiveState| item.subagent_phase(live).unwrap();

        // No task told of it: starting while its launch is written, then
        // working for all a harness without tasks says.
        assert_eq!(phase(&subagent(Streaming, None, None), &live), Starting);
        assert_eq!(phase(&subagent(Complete, None, None), &live), Working);
        assert_eq!(phase(&subagent(Complete, Some("a1"), None), &live), Working);

        // With a task, it is where its task is.
        live.tasks = vec![task("a1", TaskStatus::Running)];
        let item = subagent(Complete, Some("a1"), None);
        assert_eq!(
            phase(&subagent(Streaming, Some("a1"), None), &live),
            Working
        );
        assert_eq!(phase(&item, &live), Working);
        live.open_requests = vec![OpenRequest {
            id: RequestId {
                run: RunSeq(1),
                provider: "r1".into(),
            },
            req: Request::Approval {
                tool: "Bash".into(),
                input: json!({}),
                item: None,
                always: None,
                options: None,
                subagent: Some(TaskId("a1".into())),
                flagged: None,
            },
            opened_ms: 0,
        }];
        assert_eq!(phase(&item, &live), NeedsApproval);
        // An approval of the lead's own, or of another subagent, isn't its.
        assert_eq!(phase(&subagent(Complete, Some("b1"), None), &live), Working);
        for (status, ended) in [
            (TaskStatus::Completed, Finished),
            (TaskStatus::Failed, Failed),
            (TaskStatus::Stopped, Stopped),
        ] {
            live.tasks = vec![task("a1", status)];
            assert_eq!(phase(&item, &live), ended, "{status:?}");
            assert!(!ended.is_live());
        }

        // What the item records of its end comes before any task.
        live.tasks = vec![task("a1", TaskStatus::Running)];
        live.open_requests.clear();
        let cut = subagent(Interrupted, Some("a1"), None);
        assert_eq!(phase(&cut, &live), Stopped);
        for (outcome, ended) in [
            (ToolOutcome::Error, Failed),
            (ToolOutcome::Interrupted, Stopped),
        ] {
            let item = subagent(Complete, Some("a1"), Some(outcome));
            assert_eq!(phase(&item, &live), ended);
        }
        // A result while its task runs only says it started.
        let held = subagent(Complete, Some("a1"), Some(ToolOutcome::Success));
        assert_eq!(phase(&held, &live), Working);
        let mut done = held.clone();
        if let ItemBody::Subagent { ended_ms, .. } = &mut done.body {
            *ended_ms = Some(5);
        }
        assert_eq!(phase(&done, &live), Finished);
        let mut closed = held.clone();
        agent_mut(&mut closed).closed = true;
        assert_eq!(phase(&closed, &live), Stopped);

        // Not a subagent: no phase.
        let mut other = held;
        other.body = ItemBody::Reasoning {
            text: String::new(),
        };
        assert_eq!(other.subagent_phase(&live), None);
        assert!(
            [Starting, Working, NeedsApproval]
                .iter()
                .all(|p| p.is_live())
        );
    }

    #[test]
    fn a_detached_subagent_is_where_its_work_beside_the_evidence_is() {
        let mut item = subagent(ItemStatus::Complete, None, Some(ToolOutcome::Success));
        *agent_mut(&mut item) = AgentInfo {
            call: Some("call_8".into()),
            detached: true,
            ..AgentInfo::default()
        };
        let mut live = LiveState::default();
        assert_eq!(item.subagent_phase(&live), Some(SubagentPhase::Working));
        for (status, phase) in [
            (json!("Working"), SubagentPhase::Working),
            (json!("Idle"), SubagentPhase::Finished),
            (json!({"Failed": {}}), SubagentPhase::Failed),
            (json!("Stopped"), SubagentPhase::Stopped),
        ] {
            let child: ChildWork =
                serde_json::from_value(json!({"call": "call_8", "status": status})).unwrap();
            live.children = vec![child];
            assert_eq!(item.subagent_phase(&live), Some(phase));
        }
    }

    #[test]
    fn agent_info_takes_what_is_new_and_keeps_the_rest() {
        let mut info = AgentInfo {
            model: Some("claude-haiku-5".into()),
            requested_model: Some("haiku".into()),
            background: true,
            report: Some(ItemId::tool(RunSeq(1), "r")),
            stats: Box::new(SubagentStats {
                steps: Some(2),
                files: vec![FileStat {
                    path: "a.rs".into(),
                    added: 1,
                    removed: 0,
                }],
                ..SubagentStats::default()
            }),
            ..AgentInfo::default()
        };
        let before = info.clone();
        assert!(!info.merge(AgentInfo::default()));
        assert_eq!(info, before);

        assert!(info.merge(AgentInfo {
            agent_type: Some("Explore".into()),
            launch_ack: Some("launched".into()),
            stats: Box::new(SubagentStats {
                duration_ms: Some(900),
                steps: Some(5),
                ..SubagentStats::default()
            }),
            // Not the newer's to tell.
            report: Some(ItemId::tool(RunSeq(1), "forged")),
            ..AgentInfo::default()
        }));
        assert_eq!(
            info,
            AgentInfo {
                agent_type: Some("Explore".into()),
                launch_ack: Some("launched".into()),
                stats: Box::new(SubagentStats {
                    duration_ms: Some(900),
                    steps: Some(5),
                    ..*before.stats.clone()
                }),
                ..before
            }
        );
        assert_eq!(info.stats.lines(), Some((1, 0)));
        assert_eq!(SubagentStats::default().lines(), None);
    }

    #[test]
    fn what_a_harness_leaves_out_is_left_out_of_the_wire() {
        assert_eq!(
            serde_json::to_value(AgentInfo::default()).unwrap(),
            json!({})
        );
        let task = task("a1", TaskStatus::Running);
        let wire = serde_json::to_value(&task).unwrap();
        for field in ["model", "agent_type", "progress"] {
            assert!(wire.get(field).is_none(), "{field} in {wire}");
        }
        let report = ItemBody::SubagentReport {
            task: TaskId("a1".into()),
            launch: None,
            title: "explore".into(),
            model: None,
            agent_type: None,
            outcome: SubagentOutcome::Stopped,
            text: None,
            stats: SubagentStats::default(),
            output_file: None,
        };
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            json!({"SubagentReport": {"task": "a1", "title": "explore", "outcome": "Stopped"}})
        );
        assert_eq!(report.kind(), ItemKind::SubagentReport {});
        // An approval that names no subagent reads as it always did.
        let old = json!({"Approval": {"tool": "Bash", "input": {}}});
        let req: Request = serde_json::from_value(old).unwrap();
        assert_eq!(req.subagent(), None);
    }
}
