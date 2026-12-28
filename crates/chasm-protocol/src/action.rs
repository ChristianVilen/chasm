//! Commands and their results.

use chasm_model::{
    ActionId, Attachment, GoalChange, Harness, ItemId, PaneId, RequestId, RunSeq, SessionId,
    TaskId, TerminalId, TurnId, WindowId,
};
use serde::{Deserialize, Serialize};

use crate::index::{ProjectIcon, ProjectId, TurnClock, WorktreeRef, is_default};
use crate::layout::{Binding, LayoutAction, LayoutRev, Placed};
use crate::review::{PullRef, ThreadSeen};

/// A draft's revision; compare-and-set on it guards against overwriting a
/// newer draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DraftRev(pub u64);

/// An issue or pull request as the user saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenItem {
    pub number: u64,
    /// It involved them then.
    pub involved: bool,
}

/// Where [`Action::MoveSidebarProject`] puts a project: next to another
/// the sidebar lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidebarPlace {
    Before(ProjectId),
    After(ProjectId),
}

/// The work a window reviewed before asking to close a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectClosePlan {
    pub agents: Vec<SessionId>,
    pub side_chats: Vec<SessionId>,
    pub tabs: Vec<ProjectCloseTab>,
    /// Live shells outside tabs.
    pub shells: Vec<(TerminalId, RunSeq)>,
    /// Current runs of the terminals bound to the reviewed panes.
    pub tab_terminals: Vec<(TerminalId, RunSeq)>,
    /// The agents or side chats with a running turn or an open request.
    pub active_agents: Vec<(SessionId, ProjectCloseActivity)>,
    /// Open requests on the reviewed agents and side chats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_requests: Vec<(SessionId, RequestId)>,
    /// The reported non-shell foreground processes on the reviewed terminals.
    pub foreground_commands: Vec<(TerminalId, String)>,
}

/// The part of an agent's activity that can change what close interrupts.
/// A clock identifies the current stretch of work or wait where available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectCloseActivity {
    Working { since_ms: Option<i64> },
    Waiting { since_ms: Option<i64> },
}

impl ProjectCloseActivity {
    pub fn observed(clock: Option<TurnClock>, working: bool, waiting: bool) -> Option<Self> {
        if waiting {
            Some(Self::Waiting {
                since_ms: match clock {
                    Some(TurnClock::Waiting { since_ms, .. }) => Some(since_ms),
                    _ => None,
                },
            })
        } else if working {
            Some(Self::Working {
                since_ms: match clock {
                    Some(TurnClock::Working { since_ms, .. }) => Some(since_ms),
                    _ => None,
                },
            })
        } else {
            None
        }
    }
}

/// A terminal's reported foreground command, excluding shells at a prompt.
pub fn project_close_command(name: &str) -> Option<&str> {
    let binary = name
        .trim_start_matches('-')
        .rsplit('/')
        .next()
        .unwrap_or(name);
    (!name.is_empty()
        && !matches!(
            binary,
            "sh" | "bash"
                | "zsh"
                | "fish"
                | "dash"
                | "ksh"
                | "tcsh"
                | "csh"
                | "elvish"
                | "xonsh"
                | "pwsh"
                | "nu"
        ))
    .then_some(name)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectCloseTab {
    pub worktree: WorktreeRef,
    pub window: WindowId,
    pub panes: Vec<(PaneId, Binding)>,
}

/// Where [`Action::MoveQueued`] puts a queued prompt: next to another,
/// named by the action that queued it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueuePlace {
    Before(ActionId),
    After(ActionId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendMode {
    /// Runs after the current turn ends.
    Queue,
    /// Goes into the running turn.
    Steer,
}

/// What a [`Action::RemoveWorktree`] may remove, checked again under the
/// removal's fence before anything is archived, and on a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemovalPolicy {
    /// The user decided on this worktree itself, reviewed alone or chosen
    /// in a list that shows what holds it: what they saw is what goes, and
    /// processes chasm didn't start are left running only with
    /// `allow_processes`.
    Manual { allow_processes: bool },
    /// Cleanup of many, none decided on by itself: a hard [`Hold`](crate::Hold) refuses it.
    Cleanup {},
}

/// The most bytes of display preferences chasmd keeps.
pub const DISPLAY_STATE_LIMIT: usize = 1024;

/// A command. Each names its exact target, and chasmd checks its
/// preconditions in the same transaction that stores its receipt.
///
/// A receipt's payload hash covers the action as decoded and encoded again
/// by the receiving chasmd, so fields it doesn't know and key order never
/// make a retry look like another payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    /// Allocates a session; its first run launches on its first `Send`.
    NewSession {
        cwd: String,
        /// The agent its runs run. chasmd rejects one it has no driver for.
        harness: Harness,
        /// A session of `harness` its agent continues (`claude --resume`):
        /// the chasm session then stands for it in search.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<String>,
        /// With `resume`, its agent continues a copy of that session's
        /// conversation, which leaves the session as it is and doesn't
        /// make the chasm session stand for it: Claude's forked at its
        /// latest reply that waits on no tool, Pi's and agy's whole.
        /// Rejected as `CannotFork` for a harness that can't fork, or a
        /// session its agent no longer has.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fork: bool,
        /// Its agent asks the user before it runs a tool, for a harness
        /// that otherwise runs them without asking (agy).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ask_approvals: bool,
        /// The agent that started this one, as its
        /// [`SessionSummary::parent`](crate::SessionSummary::parent).
        /// Attributes; chasmd doesn't check it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<SessionId>,
        /// The model, effort and mode its first turn takes, as `SetModel`,
        /// `SetEffort` and `SetMode` would choose them. Without a `mode`
        /// it starts in the configured one. Rejected as `Unsupported` for
        /// one its harness doesn't have.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<chasm_model::AgentMode>,
        /// The user opens it as a new chat in the app: it starts with the
        /// model and effort they last picked for the harness, as far as it
        /// lists them, rather than its own settings'. Ignored with
        /// `resume`, a `model` or an `effort`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        last_picked: bool,
    },
    /// Queues or steers a prompt and clears the draft at
    /// `consumes_draft_rev`, if given, only when it is still current.
    Send {
        session: SessionId,
        text: String,
        /// Files sent with `text`, in the attachment store. A prompt may
        /// be attachments alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        mode: SendMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consumes_draft_rev: Option<DraftRev>,
        /// The chasm session whose agent sends it, when another agent does
        /// rather than the user. Its user message names it as
        /// [`ItemBody::UserMessage`](chasm_model::ItemBody)'s `from`. Taken
        /// as given: it attributes, it doesn't authenticate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        /// The turn that takes it isn't reported back to `from`: the sender
        /// hands work or information over and needs no answer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_report: bool,
    },
    /// Sends a prompt as [`Action::Send`] does for the user, that holds
    /// review `threads` of a pull request, and records in the same commit
    /// that it does, as far as they were seen. What becomes of the prompt
    /// becomes of them: they are queued while it is, sent once it goes out,
    /// and as they were before when it is taken off the queue.
    ///
    /// Rejected as `AlreadyResolved` if one of them is queued or sent in
    /// another prompt than it was seen in. An earlier prompt that holds one
    /// and didn't go can't be put back or sent again any more; what the user
    /// wrote in it goes to its session's draft.
    SendReview {
        session: SessionId,
        text: String,
        mode: SendMode,
        threads: (PullRef, Vec<ThreadSeen>),
    },
    /// Leaves review threads of `pull` out of what is sent, or has them go,
    /// again if they went before. A comment someone else adds later has a
    /// thread go again.
    LeaveOutThreads {
        pull: PullRef,
        threads: Vec<ThreadSeen>,
        left_out: bool,
    },
    /// The user looked at review threads of `pull`, as far as they were
    /// seen: what comes later is new.
    LookedAtThreads {
        pull: PullRef,
        threads: Vec<ThreadSeen>,
    },
    /// Reads the review of the worktree's pull request again now.
    ReadReview { worktree: WorktreeRef },
    /// Has chasm wake `session` with `prompt` on `cadence`. The prompt is
    /// sent once the session is idle and nothing of the user's waits ahead
    /// of it. Rejected as `BadWakeup` for a cadence under a minute, a
    /// time already past or a name the session's live wake-ups use.
    #[serde(rename = "AddHeartbeat")]
    AddWakeup {
        session: SessionId,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        cadence: crate::WakeupCadence,
        /// It ends this long after it is added.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_in_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_runs: Option<u32>,
        /// The chasm session whose agent adds it, when one does. Attributes,
        /// doesn't authenticate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
    },
    /// Ends one of `session`'s live wake-ups, by its id, and cancels its
    /// pending wake. A turn it already started isn't interrupted. An id
    /// that has ended, or never was, is `NotFound`: no other wake-up is
    /// ended in its place.
    #[serde(rename = "RemoveHeartbeat")]
    RemoveWakeup {
        session: SessionId,
        #[serde(rename = "heartbeat")]
        wakeup: String,
    },
    /// Adds an automation, active at once ([`Created::Automation`]). Its ID
    /// is the action's. Rejected as `BadAutomation` for one chasmd can't
    /// take: a schedule that never falls due, say, or a harness that can't
    /// start.
    AddAutomation {
        automation: Box<crate::NewAutomation>,
    },
    /// Changes an automation ([`Created::Automation`]). A run going keeps
    /// what it started with. With `base`, the `rev` the change was made
    /// from, it is rejected as `AutomationChanged` once that is another.
    ChangeAutomation {
        automation: crate::AutomationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<ActionId>,
        change: Box<crate::AutomationChange>,
    },
    /// Stops an automation's schedule, or goes on with it from now
    /// ([`Created::Automation`]). A run going isn't stopped.
    PauseAutomation {
        automation: crate::AutomationId,
        paused: bool,
    },
    /// Starts a run now, paused or not ([`Created::AutomationRun`]). While
    /// a run holds up the next, it starts none and names that one.
    RunAutomation { automation: crate::AutomationId },
    /// Hides an automation and ends its schedule. A little later its runs
    /// and their chats are deleted with it, until when
    /// `UndoDeleteAutomation` brings all of it back.
    DeleteAutomation { automation: crate::AutomationId },
    /// Undoes a `DeleteAutomation`; `Expired` once it was carried out.
    UndoDeleteAutomation { automation: crate::AutomationId },
    /// The user opened an automation's run, which no longer counts as a
    /// finding. Nothing changes for one that goes on: how it ends is news.
    MarkAutomationRunSeen { run: crate::AutomationRunId },
    /// The user was told the automation's notices `notices`, by
    /// [`AutomationNotice::seq`](crate::AutomationNotice::seq), each with
    /// the earlier ones of its kind.
    MarkAutomationNoticesTold {
        automation: crate::AutomationId,
        notices: Vec<i64>,
    },
    /// Stops a run that goes on, and all it waits for: it ends as stopped,
    /// whatever its agent reported, and the next may start. Nothing changes
    /// for one that ended.
    StopAutomationRun { run: crate::AutomationRunId },
    /// What the agent of `session`, the chat of an automation's run, says
    /// came of the run. The last one before the run is over counts.
    ReportAutomation {
        session: SessionId,
        kind: crate::ReportKind,
        text: String,
    },
    /// Adds a watch of `session` from `proposal` ([`Created::Watch`]). It
    /// is active at once and checks right away. Rejected as `BadWatch`,
    /// adding nothing, for a proposal chasmd can't take or run: a program
    /// not found, say, or an unknown model.
    AddWatch {
        session: SessionId,
        proposal: Box<crate::WatchProposal>,
        /// A watch of `session` this one takes the place of, which ends as
        /// `Replaced` in the same commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<crate::WatchId>,
        /// The chasm session whose agent adds it, when one does.
        /// Attributes, doesn't authenticate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
    },
    /// Pauses an active watch and cancels its running check.
    PauseWatch {
        session: SessionId,
        watch: crate::WatchId,
    },
    /// Resumes a paused watch, keeping what it remembers, and checks once
    /// right away.
    ResumeWatch {
        session: SessionId,
        watch: crate::WatchId,
    },
    /// Ends a watch and cancels its running check.
    StopWatch {
        session: SessionId,
        watch: crate::WatchId,
    },
    /// Approves the request. `mode`, for a request whose approval ends
    /// plan mode (Claude's `ExitPlanMode`), is the mode the agent carries
    /// the plan out in, and the session keeps for its later runs; without
    /// one, the agent leaves plan mode for the mode it picks itself.
    /// Rejected as `NotFound` with a mode for any other request.
    Approve {
        session: SessionId,
        request: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<chasm_model::AgentMode>,
        /// The chasm session whose agent answers, when another agent does
        /// rather than the user. Attributes, doesn't authenticate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        /// The session in whose chat the user answered, when not in the
        /// asking session's own. The answer is the user's all the same.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<SessionId>,
    },
    /// Approves as `Approve` does, and takes the request's
    /// [`AlwaysOffer`](chasm_model::AlwaysOffer): the agent allows calls
    /// like it from then on, without asking. Rejected as `NotFound` for a
    /// request that offers none.
    ApproveAlways {
        session: SessionId,
        request: RequestId,
        /// As `Approve`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
    },
    Deny {
        session: SessionId,
        request: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// As `Approve`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        /// As `Approve`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<SessionId>,
    },
    Answer {
        session: SessionId,
        request: RequestId,
        answers: Vec<QuestionAnswer>,
        /// As `Approve`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
    },
    /// Interrupts `turn` if it is still the current turn.
    Interrupt { session: SessionId, turn: TurnId },
    /// Stops the turn the `Send` action `prompt` is on its way to start,
    /// before that turn starts. A prompt not yet written to the agent goes
    /// back into the draft, above what it holds, and the result carries
    /// the draft's new revision. The agent may already have a prompt that
    /// was written, so chasmd interrupts its turn as soon as it starts.
    /// Rejected as `AlreadyResolved` once its turn has started, which
    /// `Interrupt` stops, or its write needs recovering, and as `NotFound`
    /// for a prompt chasmd doesn't have.
    StopPrompt {
        session: SessionId,
        prompt: ActionId,
    },
    StopTask {
        session: SessionId,
        run: RunSeq,
        task: TaskId,
    },
    /// Changes the goal of the session's agent, for a harness
    /// that takes goals ([`HarnessCaps::goals`](chasm_model::HarnessCaps)).
    /// Setting an objective starts or resumes an idle session. Other
    /// changes require a writable run.
    SetGoal {
        session: SessionId,
        change: GoalChange,
    },
    /// Asks something of a worktree's device or of a base. Done with
    /// [`Created::Device`]; rejected as [`Rejection::Device`].
    Device(crate::DeviceCall),
    /// Stops flagging the job named by the process `pid` that started at
    /// `start_us` as running away, until that process ends. Kept until
    /// chasmd exits; succeeds even if there is no such job.
    DismissRunaway { pid: i32, start_us: u64 },
    /// Stops each of `processes` working inside `worktree` that is still
    /// the process that started then, with its descendants: SIGTERM, or
    /// SIGHUP to a tmux pane's shell, then SIGKILL to what is left after a
    /// few seconds. Done once it is over, also for those already gone;
    /// `Unsupported` if one is listed as `kept` by an inspection;
    /// `Internal` naming those still running after it all.
    StopProcesses {
        worktree: WorktreeRef,
        processes: Vec<ProcessStart>,
    },
    /// Stops the job the process `pid` that started at `start_us` is in,
    /// as found in the process table then, through what started it: a
    /// Claude background task by asking Claude to stop it, a terminal's
    /// foreground job by an interrupt first, and every job by SIGTERM and
    /// then SIGKILL to what is left of it after a few seconds, each
    /// process checked by its start time first. An agent told of none of
    /// that is told on its next prompt that the user stopped the command.
    /// Done once it is over, also if the process was gone already;
    /// `NotFound` if it is in no job; `Unsupported` for an agent's
    /// runtime or a shell, which other actions stop; `Internal` naming
    /// the processes still running after it all.
    StopJob { pid: i32, start_us: u64 },
    /// Stops the process of the session's current run to free its memory,
    /// if nothing could need it now: rejected as `Busy` while a turn runs
    /// or a rate limit's turn waits to be continued, a request is open, a
    /// prompt is queued or on its way, or a background task runs; as
    /// `StopPending` while the run is already being stopped; as
    /// `RunUnavailable` if the run named no provider session to resume;
    /// and as `AlreadyResolved` if no run is live, or the live one isn't
    /// `expected_run` where that is given. The session's next prompt starts
    /// it again.
    StopAgent {
        session: SessionId,
        /// The run whose process the caller saw idle: a run that started
        /// since is not stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_run: Option<RunSeq>,
    },
    /// Replaces the draft if its revision is still `base_rev`.
    SetDraft {
        session: SessionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        base_rev: DraftRev,
    },
    /// Sets `text` and `attachments`, the composer's draft, aside as the
    /// newest of the session's stashed drafts, and clears the draft at
    /// `consumes_draft_rev`, if given, rejected as `DraftConflict` unless
    /// that is still current. Rejected as `NotFound` for a blank draft.
    /// The stashed draft is named by this action's ID.
    StashDraft {
        session: SessionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consumes_draft_rev: Option<DraftRev>,
    },
    /// Takes the stashed draft `stash` back into the session's draft, if
    /// the draft's revision is still `base_rev`; a draft that isn't blank
    /// goes onto the stash in its place, named by this action's ID.
    /// Rejected as `NotFound` once `stash` is gone.
    RestoreStashed {
        session: SessionId,
        stash: ActionId,
        base_rev: DraftRev,
    },
    /// Deletes the stashed draft `stash`. Rejected as `NotFound` once it is
    /// gone.
    DropStashed { session: SessionId, stash: ActionId },
    /// Marks the session seen up to `turn`, or if `None` its latest turn
    /// to have ended, never one still running; marks only move forward,
    /// except by `MarkUnread`.
    MarkSeen {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnId>,
    },
    /// Marks the session's latest turn unseen, as when it completed: it
    /// shows finished and unread again. Rejected as `AlreadyResolved`
    /// unless the session is idle after a completed turn.
    MarkUnread { session: SessionId },
    /// Sends an uncertain or failed prompt's text again as a new prompt,
    /// retiring `intent_id`.
    Resend {
        session: SessionId,
        intent_id: String,
    },
    /// Retires an uncertain or failed prompt without sending it.
    Discard {
        session: SessionId,
        intent_id: String,
    },
    /// Opens the queued prompt the `Send` action `prompt` queued for
    /// editing, as [`LiveSnapshot::edit`](crate::LiveSnapshot::edit), named
    /// by this action's ID. It keeps its place and text, and with the
    /// prompts after it waits for the edit, until 10 minutes pass without
    /// a change. An edit already open on it goes on; one of another prompt
    /// ends, its changes going to the stash. Rejected as `AlreadyResolved`
    /// once the prompt has gone to the agent, as `NotFound` once it is off
    /// the queue otherwise, and as `Unsupported` unless it is
    /// [`QueuedPrompt::editable`](crate::QueuedPrompt::editable).
    EditQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Keeps what the edit `edit` holds now, as `SetDraft` does a draft. It
    /// changes the prompt only once saved. After the edit ended, as when
    /// its prompt went to the agent, it goes to the stash.
    SetQueuedEdit {
        session: SessionId,
        edit: ActionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        base_rev: DraftRev,
    },
    /// Gives the prompt of the edit `edit` this text and these attachments,
    /// in its place, and ends the edit. Rejected as `NotFound` once the
    /// edit ended.
    SaveQueuedEdit {
        session: SessionId,
        edit: ActionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        base_rev: DraftRev,
    },
    /// Ends the edit `edit`, dropping its changes. Rejected as `NotFound`
    /// once it ended.
    CancelQueuedEdit { session: SessionId, edit: ActionId },
    /// Sends a queued prompt next: into the running turn as a steer, or
    /// ahead of the rest of the queue once no turn runs. It goes as it is
    /// queued, and an edit of it ends. Rejected as `AlreadyResolved` once
    /// it has gone to the agent, and as `NotFound` once it is off the
    /// queue otherwise.
    SendQueuedNow {
        session: SessionId,
        prompt: ActionId,
    },
    /// Takes a queued prompt off the queue. Rejected as `SendQueuedNow` is.
    RemoveQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Puts a prompt `RemoveQueued` took off the queue within the last day
    /// back in its place. Rejected as `NotFound` if there is none.
    RestoreQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Moves a queued prompt to just before or after another of the
    /// session's queued prompts, which then go out in their new order.
    /// Rejected as `SendQueuedNow` is, for either prompt, and as `NotFound`
    /// for a prompt placed next to itself.
    MoveQueued {
        session: SessionId,
        prompt: ActionId,
        to: QueuePlace,
    },
    /// Creates a worktree on branch `name`, as the project's
    /// `.chasm.yaml` configures, optionally starting an agent in it. It
    /// runs as a worktree operation keyed by this action's ID, whose
    /// [`Row::WorktreeOp`](crate::Row::WorktreeOp) shows its steps and
    /// output. An empty `name` names the branch from `prompt` before the
    /// operation starts: the name, made free with a `-2`, `-3`… suffix,
    /// is the branch's and the directory's. Without a name in a few
    /// seconds, or with `attachments` and no `prompt`, it creates a
    /// temporary `wt-xxxx` branch, renamed from `prompt` in the
    /// operation's last step; the worktree's directory keeps the
    /// temporary name. An empty `name` needs a `prompt` or `attachments`.
    /// [`Self::StopWorktreeOp`] stops the naming before the operation
    /// starts.
    ///
    /// With an agent, the session is made as soon as the checkout exists,
    /// before files and hooks, and the operation's row names it; its
    /// prompts, `prompt` first, wait until setup ends. Its `Ack` comes once
    /// the operation ends, which may be after
    /// the `Ack`s of actions sent after it. A step that fails keeps the
    /// worktree and the operation, with the prompt, for
    /// [`Self::RetryWorktreeOp`] and [`Self::ContinueWorktreeOp`].
    ///
    /// With `pr` (a number, `#` and a number, or a github.com URL), and no
    /// `name` or `base`, the worktree is for that pull request of the
    /// project's GitHub repository ([`FetchReq::PullRequests`]): its head
    /// branch, from a fork too, fetched and tracked, based on its base. If
    /// a worktree has that branch already, nothing is made and it is
    /// [`Created::Worktree`] with `existing`; with a `prompt`, a session
    /// in it gets that.
    ///
    /// [`FetchReq::PullRequests`]: crate::FetchReq::PullRequests
    CreateWorktree {
        project: ProjectId,
        /// Starting directory inside a checkout of this project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pr: Option<String>,
        /// Queued as the new session's first prompt; implies `agent`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        /// Files in the attachment store sent with `prompt`, as a `Send`'s
        /// are. They imply `agent` too; the branch is named from `prompt`
        /// alone, and keeps its temporary name with no text to name it
        /// from.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// Allocates a session in the new worktree, as `NewSession` does.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        agent: bool,
        /// The agent the session runs. Rejected as `HarnessUnavailable`
        /// when chasmd can't start it.
        harness: Harness,
        /// The agent that sent `prompt`, as a `Send`'s `from`, and the
        /// session's [`SessionSummary::parent`](crate::SessionSummary::parent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        /// The model and effort the session's first turn takes, as
        /// `SetModel` and `SetEffort` would choose them, checked against
        /// the harness before anything is created. Rejected as a plan
        /// failure for an unknown one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// The mode the session starts in, as `SetMode` would choose it;
        /// without one, the configured mode. Rejected as a plan failure for
        /// one the harness doesn't have.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<chasm_model::AgentMode>,
        /// The GitHub issue the worktree is for, kept with it once it is
        /// made ([`WorktreeRow::issue`](crate::WorktreeRow::issue)).
        /// Ignored when `pr`'s branch already has a worktree. Without a
        /// `name`, its number and `issue_title` name the branch in place of
        /// `prompt`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        issue: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        issue_title: Option<String>,
        /// The user opens it as a new chat in the app: it starts with the
        /// model and effort they last picked for the harness, as far as it
        /// lists them, rather than its own settings'. Ignored with
        /// a `prompt`, `model` or `effort`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        last_picked: bool,
    },
    /// Removes `worktree` if it still matches `token`, the token of an
    /// [`InspectWorktree`](crate::FetchReq::InspectWorktree) shown to the
    /// user. While it runs, nothing new starts in the worktree: actions
    /// that would start or wake an agent or terminal there are rejected as
    /// [`Rejection::WorktreeBusy`]. It archives the worktree's agents, even
    /// mid-turn, and closes its terminals, and waits for their processes
    /// to end; then it snapshots what removing it would lose, runs
    /// `pre_remove`, and removes the checkout and, with `delete_branch`,
    /// its branch. Runs as a worktree operation, as `CreateWorktree` does.
    /// Processes in it that aren't chasm's are left running, as `policy`
    /// allows. A change since the inspection (a new agent, terminal or
    /// process, an agent that got busy, a file), or a hold `policy`
    /// refuses, is rejected as [`Rejection::WorktreeChanged`] before
    /// anything is archived. Done with [`Created::Removed`].
    RemoveWorktree {
        worktree: WorktreeRef,
        token: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delete_branch: bool,
        policy: RemovalPolicy,
    },
    /// `RemoveWorktree` of a worktree that `from`'s agent merged. If that
    /// agent works in it, it is done at once with nothing created, and the
    /// worktree goes once the agent is: no turn runs and nothing it left
    /// running is about to wake it.
    RemoveMergedWorktree {
        worktree: WorktreeRef,
        token: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delete_branch: bool,
        policy: RemovalPolicy,
        from: SessionId,
    },
    /// Checks out an existing local branch at its recorded former path.
    RecreateWorktree {
        worktree: WorktreeRef,
        branch: String,
    },
    /// Restores the snapshot `snapshot` names (its ref, or the ref's name
    /// under `refs/chasm/removed/`) as a new worktree: its branch, or
    /// `<branch>-restored`, with the files it had and no hooks. Runs as a
    /// worktree operation; done with [`Created::Worktree`].
    RestoreWorktree {
        project: ProjectId,
        snapshot: String,
    },
    /// Unlocks the worktree, as `git worktree unlock` does; done at once,
    /// and done for one not locked. Rejected as `WorktreeFailed` for a
    /// path that isn't a worktree of the project, or when git fails.
    UnlockWorktree { worktree: WorktreeRef },
    /// Records `base` as the base of the worktree's branch, which rebase
    /// and merge use when given no other: a local branch, or a remote's
    /// branch with a local one of its name, as `chasm worktree set-base`
    /// takes. Rejected as `WorktreeFailed` for a path that isn't a worktree
    /// of the project, a detached HEAD, a base that isn't such a branch or
    /// is the branch itself, or when git fails.
    SetWorktreeBase { worktree: WorktreeRef, base: String },
    /// Rebases the worktree's branch onto `onto`, else its base: the
    /// branch recorded as its base, else the main branch. A branch started
    /// from a commit that isn't part of main has to name one. Rejected as
    /// `Busy` while an agent in it but `from` runs a turn or waits on a
    /// request, `WorktreeBusy` under a worktree operation, and
    /// `WorktreeFailed` for the main worktree, a detached HEAD,
    /// uncommitted changes, an operation in progress, or git failing. A
    /// conflict stops the rebase and leaves it in the worktree to resolve:
    /// [`Rejection::RebaseStopped`]. Done with [`Created::Rebased`].
    ///
    /// With `set_aside`, uncommitted changes are kept, taken out of the
    /// files and put back on the rebased commits, and the rebase can be
    /// undone ([`crate::GitAct::UndoRebase`]). If they conflict with those
    /// commits, the rebase stands and they stay aside
    /// ([`crate::Returned::Kept`]) until [`crate::GitAct::PutBack`]. If the
    /// rebase stops, they wait for its end.
    RebaseWorktree {
        worktree: WorktreeRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        onto: Option<String>,
        /// The agent session asking, as `Send` names it: its own turn
        /// doesn't make the worktree busy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_aside: Option<crate::SeenRebase>,
    },
    /// A write of the git tool.
    Git {
        worktree: WorktreeRef,
        act: crate::GitAct,
    },
    /// Merges the worktree's branch into `into`, else its base, by
    /// fast-forward after the config's `pre_merge` hooks (unless
    /// `no_verify`), in the target's checkout if it has one. With `rebase`,
    /// or when omitted and `worktree.rebase` is true (the default), a
    /// branch the target has moved past is rebased onto it first in the
    /// worktree. The worktree stays; removing it is the caller's choice.
    /// Agents that run a turn or wait on a request in the worktree don't
    /// stop a merge that needs no rebase. One that needs one is rejected as
    /// `Busy`, with [`BusyAgent::rebase_onto`], unless `rebase_busy`. With
    /// `from` or `remove`, any such agent but `from` rejects it as `Busy`.
    /// Rejected as `WorktreeBusy` under a worktree operation, and `WorktreeFailed` for the main
    /// worktree, a detached HEAD, uncommitted changes in either checkout, a
    /// base checked out nowhere (the main checkout on another branch)
    /// without `into`, a diverged branch without a rebase, a hook failing,
    /// or git failing. A conflict aborts the rebase and leaves both
    /// branches as they were: [`Rejection::MergeConflict`]. Done with
    /// [`Created::Merged`], also when the target has the branch already.
    ///
    /// When `from`'s agent has a parent, chasmd reports a merge to the
    /// parent, as it reports turns' ends. With `remove`, the caller removes
    /// the worktree next, and the agent's own report tells of the merge.
    MergeWorktree {
        worktree: WorktreeRef,
        /// Cancel the merge if this connection closes before `into`
        /// moves. Without it the merge, queued or running, outlives the
        /// connection. Merges into the same branch take turns either way;
        /// other busy checks still refuse.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        into: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rebase: Option<bool>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_verify: bool,
        /// As `RebaseWorktree`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove: bool,
        /// The user agreed to have the branch rebased under the agents at
        /// work in the worktree. Ignored with `from` or `remove`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        rebase_busy: bool,
    },
    /// Runs the failed or interrupted worktree operation `op` again from
    /// the step it stopped at; a removal starts again with its check. The
    /// `Ack` comes once it ends, as the operation's own would.
    ///
    /// This and the five actions after it name the run of `op` they were
    /// shown, its row's [`attempt`](crate::WorktreeOpRow::attempt), and
    /// are rejected as `AlreadyResolved` once another has taken its place.
    RetryWorktreeOp { op: ActionId, attempt: ActionId },
    /// Retry a manual removal, skipping only the failed hook recorded
    /// for this attempt. External resources may remain.
    RemoveAnyway { op: ActionId, attempt: ActionId },
    /// Skips the step a create stopped at and runs the rest. Rejected as
    /// `Unsupported` for a removal.
    ContinueWorktreeOp { op: ActionId, attempt: ActionId },
    /// Ends the running step of the create `op` and goes on with the next,
    /// so that the agent starts without it. Rejected as `Unsupported` for
    /// one that makes the worktree and its files.
    SkipWorktreeStep { op: ActionId, attempt: ActionId },
    /// Stops the running step of worktree operation `op`, which then fails
    /// as stopped. A create whose worktree doesn't have its files yet is
    /// undone: the worktree goes, and what was queued for its agent is
    /// stashed. It also stops a create naming its branch before it starts, whose
    /// `Ack` is then a rejection as stopped, with no operation; `attempt`
    /// is the create's ID then. Rejected as `AlreadyResolved` for a run
    /// that ended.
    StopWorktreeOp { op: ActionId, attempt: ActionId },
    /// Forgets the failed or interrupted worktree operation `op`, and the
    /// prompt it held. The worktree stays as it is, unless it is a create's
    /// that doesn't have its files yet, which is undone as by
    /// `StopWorktreeOp`. `Unsupported` for another whose session waits on
    /// it: `ContinueWorktreeOp` releases that.
    DismissWorktreeOp { op: ActionId, attempt: ActionId },
    /// Replaces the app's stored UI state, the [`Topic::Workspace`] blob,
    /// of `profile`, else of the active profile. Rejected as `NotFound` for
    /// a profile config.yaml doesn't set.
    ///
    /// [`Topic::Workspace`]: crate::Topic::Workspace
    SetUiState {
        ui_state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// Lists each of `projects` the sidebar doesn't list yet, after those it
    /// does, in the order given; those it lists keep their places, and a
    /// project that was closed needs current managed work to be listed again.
    /// The list is
    /// [`Topic::Workspace`]'s `sidebar_projects`.
    ///
    /// [`Topic::Workspace`]: crate::Topic::Workspace
    KeepSidebarProjects { projects: Vec<ProjectId> },
    /// Lists `project` in the sidebar, after those it lists, even if it was
    /// closed; a listed project keeps its place. Rejected as `NotFound`
    /// unless `project` is a project.
    ListSidebarProject { project: ProjectId },
    /// Moves `project`, which the sidebar lists, next to another it lists.
    /// Rejected as `NotFound` unless both are listed.
    MoveSidebarProject {
        project: ProjectId,
        to: SidebarPlace,
    },
    /// Removes an empty project from the sidebar, leaving its tabs of
    /// set-aside agents as they were.
    RemoveSidebarProject { project: ProjectId },
    /// Closes the reviewed tabs and shells, archives the reviewed agents,
    /// and removes the project from the sidebar in one transaction.
    CloseProject {
        project: ProjectId,
        plan: ProjectClosePlan,
    },
    /// Replaces the app's stored display preferences, the
    /// [`Topic::Workspace`] `display` blob: the text and terminal sizes
    /// and the chat's agent pane width, which are the person's, not a
    /// profile's. Rejected as `LayoutLimit` past [`DISPLAY_STATE_LIMIT`]
    /// bytes.
    ///
    /// [`Topic::Workspace`]: crate::Topic::Workspace
    SetDisplayState { display: String },
    /// Makes `profile` the active one, whose UI state and selected
    /// worktree [`Topic::Workspace`] carries. Rejected as `NotFound` for a
    /// profile config.yaml doesn't set.
    ///
    /// [`Topic::Workspace`]: crate::Topic::Workspace
    SetActiveProfile { profile: String },
    /// Moves `project` to `profile`: its new sessions and shells run with
    /// it, while its sessions keep theirs. Rejected as `CannotChangeProfile`
    /// while it has a working session, an open shell or a worktree
    /// operation, and as `NotFound` for a profile or project chasmd doesn't
    /// know.
    MoveProjectProfile { project: ProjectId, profile: String },
    /// Chooses `profile` for the directory `path`, outside every profile's
    /// roots: for its project, if it is one with no profile yet, else for
    /// the place. Rejected as `CannotChangeProfile` for a directory a
    /// root or another profile's project already decides.
    AssignPlaceProfile { path: String, profile: String },
    /// Registers the git repository holding `path` as a project, if it
    /// isn't one already; `Done` names it with [`Created::Project`], after
    /// its rows. A directory in no repository is registered as a folder
    /// project, and the home directory as the active profile's Home.
    /// Rejected as `NotARepository` for a path that is neither, as one
    /// that doesn't exist.
    OpenProject { path: String },
    /// Makes a new project at `path`, absolute: a new directory there, or
    /// with `init` the folder there, set up as a git repository with an
    /// empty first commit, then registered as by `OpenProject`. A folder
    /// project there becomes a git project. Rejected as
    /// `CreateProjectFailed`, with what was made undone.
    CreateProject {
        path: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        init: bool,
    },
    /// Starts a new shell in `worktree`; `Done` names it with
    /// [`Created::Terminal`].
    CreateShell { worktree: WorktreeRef },
    /// Names the worktree's live popup shell in [`Created::Terminal`],
    /// starting one if there is none. Concurrent calls get the same one.
    EnsurePopup { worktree: WorktreeRef },
    /// Names `profile`'s global popup shell (`terminal.popup_scope:
    /// global`) in [`Created::Terminal`], starting one if there is none:
    /// an interactive shell in the home directory, in no worktree, with
    /// the profile's accounts. Its row is of kind
    /// [`TerminalKind::GlobalPopup`](crate::TerminalKind::GlobalPopup).
    /// `None` is the active profile. Concurrent calls get the same one;
    /// rejected as `NotFound` for a profile config.yaml doesn't set.
    EnsureGlobalPopup {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// Starts a terminal that runs `command` once, in `cwd`, with `env`
    /// added to its environment, outside the worktree's layout; `Done`
    /// names it with [`Created::Terminal`]. Its row is of kind
    /// [`TerminalKind::CommandPopup`](crate::TerminalKind::CommandPopup)
    /// and stays until `CloseTerminal`. `env` names must start with
    /// `CHASM_`; anything else is `NotPlaceable`. `size` is the `(cols,
    /// rows)` the command starts at, the size its view will have, so that
    /// a program that draws as it starts doesn't draw twice; chasmd limits
    /// it to what a terminal can be. Without it the terminal starts at a
    /// default size until a view resizes it.
    ///
    /// The command finds a private, empty file for its result in
    /// `CHASM_POPUP_OUTPUT`, which
    /// [`FetchReq::PopupOutput`](crate::FetchReq::PopupOutput) reads and
    /// closing the terminal removes. A `cwd` that starts with `~` is in
    /// chasmd's home.
    RunPopup {
        worktree: WorktreeRef,
        command: String,
        cwd: String,
        env: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<(u16, u16)>,
    },
    /// Ends the terminal's shell and removes its row and its pane, if a
    /// window shows it.
    CloseTerminal { terminal: TerminalId },
    /// Starts a terminal that waits for its worktree's setup now. Rejected
    /// as `AlreadyResolved` for one that waits no more, and `WorktreeBusy`
    /// while the worktree doesn't have its files.
    StartTerminal { terminal: TerminalId },
    /// Starts a new run of a terminal shown in a pane whose run
    /// `expected_run` ended: an interactive login shell, whatever the
    /// terminal ran before, in the directory that run last reported, else
    /// the one it started in. Keeps the terminal's ID and pane; its row
    /// tells the new run.
    ReopenTerminal {
        terminal: TerminalId,
        expected_run: RunSeq,
        /// If that directory is gone, start in the terminal's worktree
        /// instead of rejecting with [`Rejection::CwdGone`].
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fallback_to_worktree: bool,
    },
    /// Edits the window layout on the [`Topic::Workspace`] topic.
    ///
    /// [`Topic::Workspace`]: crate::Topic::Workspace
    Layout(LayoutAction),
    /// Snoozes the session: its attention leaves counts, traversal and
    /// edges until `until`, a [`Self::Wake`], a prompt the user sends it, or
    /// an urgent cause that wasn't open when it was snoozed. Neither a
    /// prompt nor a cause ends a [`SnoozeUntil::UntilWoken`]. Replaces any snooze it has. A deadline that
    /// already passed is rejected as `Expired`.
    Snooze {
        session: SessionId,
        until: SnoozeUntil,
    },
    /// Ends the session's snooze; done for a session that isn't snoozed.
    Wake { session: SessionId },
    /// Ends the snooze the `Snooze` action `snooze` began, if it is still
    /// the session's: rejected as `AlreadyResolved` once a later snooze, a
    /// wake or its deadline ended it.
    UndoSnooze {
        session: SessionId,
        snooze: ActionId,
    },
    /// Archives the session: removes its pane, if one shows it, leaving the
    /// rest of its tab as it is, and stops its run and the tasks it
    /// started. It leaves the Focus list, its attention and counts, and
    /// takes no prompts, until it is restored; its transcript, draft and
    /// seen mark stay, and each prompt still queued is kept as a stashed
    /// draft. Its wake-ups, CI watch and watches end until it is restored;
    /// [`Created::Archived`] counts them. Rejected as `Busy` while a turn runs, a request is open or a
    /// prompt is on its way to its agent, and as `Archived` if it is
    /// archived already. A blank tab's session that was never sent anything
    /// and holds no draft goes instead, as closing its pane makes it go:
    /// the result is [`Created::Discarded`].
    ///
    /// With `force` it is not refused for a running turn, an open request
    /// or a prompt on its way: the turn and request are abandoned and the
    /// run is stopped.
    Archive {
        session: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
    },
    /// Restores the session only if `archive` still names its current
    /// `Archive` action. Rejected as `AlreadyResolved` after a restore or
    /// a later archive. Otherwise as [`Self::Restore`].
    UndoArchive {
        session: SessionId,
        archive: ActionId,
    },
    /// Discards blank agents that were never sent anything and hold no
    /// draft, with their panes. A snooze keeps the agent. The app sends
    /// this as its window closes.
    DiscardUntouched {},
    /// Restores an archived session, in no pane, once its run has stopped:
    /// until then rejected as `StopPending`. No run is started or prompt sent
    /// again; its draft is as it was. The wake-ups, CI watch and watches the
    /// archive ended go on, a recurring one from its next time. A wake-up due
    /// meanwhile wakes the agent now ([`Created::Restored`]). If the
    /// session's folder is gone, they end instead. Rejected as `AlreadyResolved` for a
    /// session that isn't archived.
    Restore { session: SessionId },
    /// Names the session `title`, which then stands over every other
    /// title it has, its agent's included. Whitespace runs collapse to one
    /// space; a blank `title` drops the name, giving the session its
    /// other title back. Rejected as `NotFound` for a session chasm didn't
    /// start.
    RenameSession { session: SessionId, title: String },
    /// Names the project `name`, which then stands over its directory name
    /// in presentation surfaces. Control characters are stripped and
    /// whitespace runs collapse to one space; a blank `name` or one equal
    /// to the directory name drops the override. Rejected as `NotFound`
    /// for an unknown project and as `Unsupported` for Home.
    RenameProject { project: ProjectId, name: String },
    /// Gives the project `icon`, or without one lets it follow the images
    /// in its repository again. An image that isn't one of those is copied,
    /// so its file can go. Rejected as `NotFound` for an unknown project and
    /// as `BadProjectIcon` for a file that isn't an image or text that isn't
    /// one emoji.
    SetProjectIcon {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<ProjectIcon>,
    },
    /// Mutes the project's banners and sounds, or unmutes them
    /// ([`ProjectRow::muted`](crate::ProjectRow::muted)). Rejected as
    /// `NotFound` for an unknown project.
    MuteProject { project: ProjectId, muted: bool },
    /// Stops telling that new worktrees of the project lack its `.env` files
    /// ([`ProjectRow::env_hint_hidden`](crate::ProjectRow::env_hint_hidden)),
    /// for good. Rejected as `NotFound` for an unknown project.
    HideEnvHint { project: ProjectId },
    /// Sets which of the project's issues and pull requests count as new;
    /// `None` follows `github.show_new`.
    SetGithubLevel {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<chasm_model::config::GithubLevel>,
    },
    /// Marks items seen, each as the user saw it: one that involves them only
    /// later is new again.
    MarkGithubSeen {
        project: ProjectId,
        items: Vec<SeenItem>,
    },
    /// Makes a session that never ran run `harness`'s agent instead, and
    /// the harness of its project's next new session. Rejected as `Busy`
    /// once it has a run or a queued prompt, as `HarnessUnavailable` for a
    /// harness chasmd can't start, and as `Unsupported` for a session that
    /// resumes one of its own harness or was handed over from `harness`.
    /// It starts with the model and effort the user last picked for
    /// `harness`, as a new chat does.
    SetHarness {
        session: SessionId,
        harness: Harness,
    },
    /// Sets whether the session's agent asks before running commands and
    /// edits, from its next turn on. Codex takes it on turn/start and agy
    /// restarts. Rejected as `Unsupported` for a harness without this choice.
    SetApprovals {
        session: SessionId,
        mode: chasm_model::ApprovalMode,
    },
    /// Makes the session's agent use `model`, one of the models its agent
    /// lists ([`LiveSnapshot::models`](crate::LiveSnapshot::models)), from
    /// its next turn on: a turn that runs keeps the model it started with.
    /// Rejected as `Unsupported` for a model it doesn't list.
    SetModel {
        session: SessionId,
        model: String,
        /// The user picked it in the app: new chats start with it from
        /// then on. A preset's, an agent's or the CLI's choice isn't a pick.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        picked: bool,
    },
    /// Switches the session's agent to `mode`, one of its harness's
    /// [`modes`](Harness::modes), from its next turn on. A mode the agent
    /// leaves on its own, as approving a plan leaves plan mode, stays
    /// left. Rejected as `Unsupported` for a harness without the mode.
    SetMode {
        session: SessionId,
        mode: chasm_model::AgentMode,
    },
    /// Makes `mode` the one new sessions of `harness` start in, writing
    /// `agents.default_mode.<harness>` into the config file with the rest
    /// of the file kept as it is. Rejected as `CannotWriteConfig` if the
    /// file can't take it.
    SetDefaultMode {
        harness: Harness,
        mode: chasm_model::AgentMode,
    },
    /// Writes the fixed key `key` of the config file, a dotted path such
    /// as `ui.text_size`, as `value`, or takes its line out of the file
    /// with `None`, which leaves it to its default; the rest of the file
    /// is kept as it is. Rejected as `CannotWriteConfig` for a key chasm
    /// doesn't write, a value the key doesn't take, or a file that can't
    /// take the edit.
    SetConfig {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    /// Adds the directory `path`, absolute, to `project_roots` in the
    /// config file, the rest of the file kept as it is. Rejected as
    /// `BadProjectRoot` for one [`FetchReq::RootPreview`] says can't be
    /// one, and as `CannotWriteConfig` for a file that can't take it.
    ///
    /// [`FetchReq::RootPreview`]: crate::FetchReq::RootPreview
    AddProjectRoot { path: String },
    /// Takes the directory `path` out of `project_roots`, and the key out
    /// of the file with its last root. Projects opened from it stay
    /// registered. Rejected as `CannotWriteConfig` for a file that can't
    /// take it.
    RemoveProjectRoot { path: String },
    /// Does `act` to the user's status bar item whose program is `file`.
    /// Rejected as `NotFound` when the `statusbar` folder has no such
    /// program, and as `BadStatusItem` for a click while it doesn't run or
    /// a file that can't be moved.
    StatusItem {
        file: String,
        act: crate::StatusItemAct,
    },
    /// Moves `entry` in the status bar, in or out of it, by writing the
    /// config file's `status_bar.left` and `status_bar.right`, the rest of
    /// the file kept as it is. Rejected as `NotFound` for a program neither
    /// in the `statusbar` folder nor in the bar, and as `CannotWriteConfig`
    /// for a file that can't take it.
    ArrangeStatusBar {
        entry: chasm_model::config::BarEntry,
        to: chasm_model::config::BarMove,
    },
    /// Looks again at whether each harness's agents can start, in every
    /// profile, as after installing or updating one, and publishes the
    /// daemon row with what it finds before the `Ack`.
    RecheckHarnesses {},
    /// Gives the session's agent the reasoning effort `effort`, one of its
    /// harness's [`efforts`](Harness::efforts), from its next turn on.
    /// Rejected as `Unsupported` for a harness without the effort.
    SetEffort {
        session: SessionId,
        effort: String,
        /// The user picked it in the app: new chats start with it from
        /// then on. A preset's, an agent's or the CLI's choice isn't a pick.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        picked: bool,
    },
    /// Select a tier for this session. The first selection of each extra
    /// tier requires explicit confirmation for that tier.
    SetSpeed {
        session: SessionId,
        tier: String,
        confirmed: bool,
    },
    /// Allocates a session in `session`'s directory that continues its
    /// conversation through `at`, an assistant text with a `resume_at`.
    /// With no `at`, copies the displayed conversation of an idle session
    /// and requests a native whole-session fork. The first `Send` forks
    /// the provider session at the requested point.
    ForkSession {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<ItemId>,
    },
    /// Starts a side chat of `session` and asks it `question`: a session of
    /// its own in `session`'s directory, with
    /// [`role`](crate::SessionSummary::role) `SideChat`, that
    /// continues the conversation up to `session`'s last finished reply,
    /// outside any turn it is running (whose digest its first prompt
    /// carries), and is headed by a
    /// [`SideChat`](chasm_model::Notice::SideChat) notice. `question` is
    /// queued as its first prompt and the side chat is placed beside
    /// `session`'s pane in the selected worktree (splitting it right, or
    /// below the newest side chat already open beside it; in a new tab if
    /// no pane shows `session`) and selected, all at once, answered with
    /// [`Created::Placed`](crate::Created::Placed). `session` itself is
    /// left as it is, running or not. Rejected as `Unsupported` for a
    /// harness without [`side_chats`](chasm_model::HarnessCaps::side_chats)
    /// and for a `session` that is itself a side chat; rejected too while
    /// `session` is archived or stepping through a rewind, or its directory
    /// is gone.
    ///
    /// Without a `question` the side chat waits for its first prompt, which
    /// a `Send` gives it: no agent starts before, and it continues the
    /// conversation, with the digest, as `session` is when that prompt is
    /// sent. Until then it is discarded once closed without a draft, as a
    /// new agent tab is. If one that waits already has a pane in
    /// `session`'s worktree, that one is selected and answered with
    /// instead of another being made.
    StartSideChat {
        session: SessionId,
        question: Option<String>,
    },
    /// Deletes `session`, a side chat, for good: its pane is closed, its
    /// run stopped (once a running turn has stopped, nothing more is sent
    /// to it), and what chasm keeps of it and its agent's own transcript
    /// are removed, so History doesn't bring it back. Rejected
    /// as `Unsupported` for a session that isn't a side chat.
    DeleteSideChat { session: SessionId },
    /// Shows `session`, a side chat whose pane was closed, beside its
    /// parent again, placed and selected as [`Self::StartSideChat`] places
    /// a new one, answered with [`Created::Placed`](crate::Created::Placed).
    /// Nothing is sent to it. Rejected as `Unsupported` for a
    /// session that isn't a side chat.
    ReopenSideChat { session: SessionId },
    /// Allocates a session of harness `to` in `session`'s directory that
    /// carries on its conversation; `session` is left as it is. The new
    /// session shows that conversation under a note naming `session`, and
    /// its first prompt gives its agent a transcript of it ahead of the
    /// prompt's own text. Rejected as `Busy` while a turn runs or a
    /// request is open; as `CannotHandOver` for a session with no
    /// conversation yet and for `to` its own harness; as
    /// `HarnessUnavailable` for a harness chasmd can't start.
    HandOver { session: SessionId, to: Harness },
    /// Moves `session` to another worktree of its project: it goes on
    /// there with its conversation, draft, queued prompts and title, in a
    /// tab of its own, and its agent's processes in the old one stop.
    ///
    /// It runs as a worktree operation, whose row names the session and
    /// carries [`WorktreeOpRow::moves`](crate::WorktreeOpRow::moves). While
    /// that row is there the session's prompts wait. While a turn runs or a
    /// request is open the operation is
    /// [`Waiting`](crate::WorktreeOpState::Waiting) for its end and the
    /// `Ack` comes at once, with [`Created::MoveWaits`]; otherwise the
    /// `Ack` comes once the move ends, with [`Created::Worktree`].
    ///
    /// To a new branch, its worktree is made first, as by
    /// [`Self::CreateWorktree`]; once it has its files the session moves,
    /// and then its setup runs. What stops it before the session has moved
    /// leaves the session as it was. [`Self::StopWorktreeOp`] cancels a move
    /// that waits or hasn't happened yet, [`Self::RetryWorktreeOp`] tries a
    /// failed one again and [`Self::DismissWorktreeOp`] gives it up; the
    /// last two and a cancel take what was made of the worktree away, and
    /// put prompts sent since the move was asked for back into the draft.
    /// After the session has moved, its setup's failures are those of any
    /// create.
    ///
    /// Rejected as [`Rejection::CannotMove`], with a reason to show; ask
    /// beforehand with [`FetchReq::MoveOptions`](crate::FetchReq::MoveOptions).
    MoveSession {
        session: SessionId,
        to: MoveTarget,
        /// Brings the old worktree's uncommitted changes along, staged,
        /// unstaged and untracked, and leaves it clean. Only to a new
        /// branch.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        with_changes: bool,
        /// Once it has moved, and its setup ended, its agent goes on by
        /// itself, as when it asked for the move in the turn that ends.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        go_on: bool,
    },
    /// Takes the session back to just before `to`, a prompt it sent that
    /// started a turn: that prompt and everything after it leave the
    /// timeline and the agent's conversation, and the prompt's text and
    /// attachments go into the draft. With `files`, the files of the
    /// session's worktree go back to how they were before the prompt too,
    /// the user's own edits included. The session's run is stopped; the
    /// next prompt continues the agent from before `to`.
    ///
    /// Rejected as `Busy` while a turn runs, a request is open or a prompt
    /// is queued or on its way; as `CannotRewind` where the agent can't
    /// continue from there, or `files` can't be restored.
    Rewind {
        session: SessionId,
        to: ItemId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        files: bool,
    },
    /// Takes back rewind `rewind`, the session's latest, while no prompt
    /// was sent since: the timeline and the agent's conversation are as
    /// they were, and files it restored go back to how it found them.
    /// A prompt still queued because its resume was blocked stays queued,
    /// and `resume_blocked` says how it goes. `CannotRewind`, with the
    /// reason, once a prompt was sent since or a later rewind was made.
    UndoRewind {
        session: SessionId,
        rewind: ActionId,
    },
    /// Deletes a past session from History: moves its transcripts, and
    /// what its harness keeps of it beside them, to the Trash, deletes the
    /// archived chasm sessions that ran it, and drops it from the history
    /// index. `paths` and `archived` are the [`HistoryDeletion`] it was
    /// confirmed on; rejected as `CannotDelete` if deleting would now do
    /// something else, or while it may still be running, in chasm or
    /// outside it. Done if the history no longer holds it.
    ///
    /// [`HistoryDeletion`]: crate::HistoryDeletion
    DeleteHistory {
        harness: Harness,
        native_id: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        archived: u32,
    },
    /// Starts an idempotent remote launch bound to `launch.request_id` and
    /// the destination `(store_id, channel)`. Its durable outcome is queried
    /// via [`FetchReq::LaunchStatus`](crate::FetchReq::LaunchStatus).
    LaunchRemote { launch: Box<crate::RemoteLaunch> },
    /// Records a terminal cancellation tombstone for `request_id` on
    /// `(store_id, channel)`, preventing any delayed acceptance.
    CancelLaunch {
        store_id: String,
        channel: String,
        request_id: crate::LaunchRequestId,
    },
    /// Optional file copy, repository pairing, staging, import, reservation,
    /// and reverse-return operations.
    Transfer { action: Box<crate::TransferAction> },
}

/// When a snooze ends by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnoozeUntil {
    /// At this time, in ms since the epoch.
    Deadline { at_ms: i64 },
    /// Only when an urgent cause arises.
    UntilNeeded {},
    /// Never, whatever happens in the session.
    UntilWoken {},
}

/// The answer to one question of a `Question` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub question: String,
    /// Chosen option labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Free text instead of, or beside, the options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ActResult {
    Done {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created: Option<Created>,
        /// The draft's revision after a `SetDraft` or a draft-consuming
        /// `Send`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_rev: Option<DraftRev>,
    },
    Rejected {
        reason: Rejection,
    },
}

/// Where a [`Action::MoveSession`] goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoveTarget {
    /// A new worktree on the new branch `name`, started from `base`, else
    /// from what a new worktree's branch starts from.
    NewBranch {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    /// The worktree of the session's project at `path`, its main checkout
    /// included.
    Worktree { path: String },
}

/// What archiving a session stopped, by kind; what was paused already
/// doesn't count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    /// Wake-ups that wake the agent once.
    #[serde(default, skip_serializing_if = "is_default")]
    pub wake_ups: u32,
    /// Repeating wake-ups.
    #[serde(rename = "heartbeats", default, skip_serializing_if = "is_default")]
    pub repeating: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ci_watches: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub watches: u32,
}

impl Stopped {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What stopped, counted: "1 wake-up and 2 watches". Empty for nothing.
    pub fn words(&self) -> String {
        let kinds = [
            (self.wake_ups, "wake-up", "wake-ups"),
            (self.repeating, "heartbeat", "heartbeats"),
            (self.ci_watches, "CI watch", "CI watches"),
            (self.watches, "watch", "watches"),
        ];
        let mut parts: Vec<String> = (kinds.into_iter())
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        match (parts.pop(), parts.is_empty()) {
            (None, _) => String::new(),
            (Some(last), true) => last,
            (Some(last), false) => format!("{} and {last}", parts.join(", ")),
        }
    }
}

impl std::ops::AddAssign for Stopped {
    fn add_assign(&mut self, other: Self) {
        self.wake_ups += other.wake_ups;
        self.repeating += other.repeating;
        self.ci_watches += other.ci_watches;
        self.watches += other.watches;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Created {
    /// What an `Archive` stopped, its side chats' included, if anything was
    /// armed. Restoring the session brings it back.
    Archived {
        stopped: Stopped,
    },
    /// How many wake-ups a `Restore` or `UndoArchive` brought back that fell
    /// due while archived, if any: they start the agent now.
    Restored {
        waking: u32,
    },
    /// The automation as an `AddAutomation`, `ChangeAutomation` or
    /// `PauseAutomation` left it.
    Automation {
        automation: Box<crate::AutomationRow>,
    },
    /// The run a `RunAutomation` started, or the one that keeps it from
    /// starting another, with why.
    AutomationRun {
        run: crate::AutomationRunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<Box<crate::AutomationHold>>,
    },
    /// The wake-up an `AddWakeup` made.
    #[serde(rename = "Heartbeat")]
    Wakeup {
        id: String,
    },
    /// The watch an `AddWatch` made.
    Watch {
        id: crate::WatchId,
    },
    Session {
        session: SessionId,
    },
    Worktree {
        path: String,
        /// The session started in it, if one was asked for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        /// The worktree was there already: a pull request's that had its
        /// branch.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        existing: bool,
    },
    /// What a `RemoveWorktree` kept and did with the branch.
    Removed {
        /// The snapshot's ref.
        snapshot: String,
        branch: RemovedBranch,
        /// Why clearing workmux's git config for the worktree failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config_error: Option<String>,
    },
    /// What a `RebaseWorktree` did. `moved` is false when the branch had
    /// its base already.
    Rebased {
        branch: String,
        onto: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        moved: bool,
        /// The branch's commits beyond `onto`, if git counted them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commits: Option<u64>,
        /// What became of the changes set aside, if there were any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_aside: Option<Box<crate::Returned>>,
    },
    Git(crate::GitDone),
    /// What a `MergeWorktree` did: `into` gained `commits`, the commits of
    /// `branch` it lacked, if git counted them; `rebased` says whether the
    /// branch was rebased onto it first. `moved` is false when `into` had
    /// every commit of the branch already.
    Merged {
        branch: String,
        into: String,
        /// Missing means moved, as stored merges from before a merge
        /// could move nothing say.
        #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
        moved: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commits: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        rebased: bool,
    },
    /// A `MoveSession` waits for the session's turn to end, as worktree
    /// operation `op`.
    MoveWaits {
        op: ActionId,
    },
    Device(crate::DeviceDone),
    /// The project an `OpenProject` registered or found, and its main
    /// worktree.
    Project {
        project: ProjectId,
        root: String,
    },
    /// The terminal a `CreateShell` started, an `EnsurePopup` found or
    /// started, or a `ReopenTerminal` started again. Its row tells its
    /// current run.
    Terminal {
        terminal: TerminalId,
    },
    /// The pane a layout `Place` or `OpenAgent` committed in the action's
    /// worktree, and what it shows.
    Placed {
        window: WindowId,
        pane: PaneId,
        resource: Placed,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<Box<crate::pane::Row>>,
    },
    /// An `Archive`'s session went instead: a blank tab's, never sent
    /// anything and with no draft. There is nothing to undo.
    Discarded {},
    /// The durable state of a [`Action::LaunchRemote`] or
    /// [`Action::CancelLaunch`] request. Treat as a snapshot;
    /// [`FetchReq::LaunchStatus`](crate::FetchReq::LaunchStatus) is
    /// authoritative after receipt replay or reconnect.
    Launch {
        request_id: crate::LaunchRequestId,
        status: Box<crate::LaunchStatus>,
    },
    /// Result of an [`Action::Transfer`] operation.
    Transfer {
        result: Box<crate::TransferCreated>,
    },
}

/// A process by its pid and when it started, which together name it even
/// after the pid is reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStart {
    pub pid: i32,
    /// Microseconds since the epoch.
    pub start_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rejection {
    /// chasmd is recovering or stopping and takes no actions yet. Recovery
    /// ends with `DaemonReady`; a client keeps the action and sends it
    /// again then. Not stored as the action's receipt.
    NotReady {},
    /// chasmd failed to recover or lost a database or shim connection it
    /// needs, and takes no actions until it is restarted. Its phase,
    /// [`crate::index::DaemonPhase::Failed`], says why. Not stored as the action's
    /// receipt.
    DaemonFailed {},
    /// An earlier send of this action is still being carried out; once it
    /// ends, sending the action again returns its result. Not stored as the
    /// action's receipt.
    InProgress {},
    /// The run it targets can't take a write now: chasmd isn't attached to
    /// it, or the session is blocked. Unlike `NotReady`, it concerns that
    /// run alone and is the action's result; try again with a new action.
    RunUnavailable {},
    /// The action ID was used before with another payload.
    PayloadMismatch {},
    /// The target doesn't exist.
    NotFound {},
    /// The request was answered, the snooze or archive an undo names
    /// already ended, the session a restore names isn't archived, or the
    /// run of a worktree operation an action names ended or was followed
    /// by another.
    AlreadyResolved {},
    /// The request's run ended, a snooze's deadline already passed, or
    /// the action's ID is older than chasmd keeps results for and none is
    /// stored: it may have been decided, so it isn't carried out now.
    Expired {},
    NotCurrentTurn {},
    TaskNotRunning {},
    /// The draft moved on; this is the current one.
    DraftConflict {
        current: crate::live::Draft,
    },
    /// The request is one chasm doesn't understand: only `Deny` and
    /// `Interrupt` apply.
    UnsupportedRequest {},
    /// chasmd doesn't implement this action.
    Unsupported {},
    /// The request targets a different daemon store or channel.
    WrongStore {},
    /// A prompt's attachment can't be sent, for `reason`: its file is
    /// missing from the store, say.
    BadAttachment {
        reason: String,
    },
    /// The file can't be a project's icon, for `reason`.
    BadProjectIcon {
        reason: String,
    },
    /// An automation can't be saved, or a run's result taken, for `reason`.
    BadAutomation {
        reason: String,
    },
    /// An automation was changed since the `base` of a `ChangeAutomation`,
    /// which changed nothing.
    AutomationChanged {},
    /// A wake-up can't be added, for `reason`.
    #[serde(rename = "BadHeartbeat")]
    BadWakeup {
        reason: String,
    },
    /// A watch can't be added, paused or resumed, for `reason`.
    BadWatch {
        reason: String,
    },
    /// The status bar item can't do that, for `reason`.
    BadStatusItem {
        reason: String,
    },
    /// The session can't be forked at that reply, for `reason`: its agent
    /// can't continue from there, or what it needs to is gone.
    CannotFork {
        reason: String,
    },
    /// The session can't be handed over, for `reason`.
    CannotHandOver {
        reason: String,
    },
    /// The session can't move to that worktree, for `reason`.
    CannotMove {
        reason: String,
    },
    /// The session can't be rewound to that prompt, or the rewind can't be
    /// undone, for `reason`.
    CannotRewind {
        reason: String,
    },
    /// The past session can't be deleted, for `reason`.
    CannotDelete {
        reason: String,
    },
    /// The config file can't be written, for `reason`.
    CannotWriteConfig {
        reason: String,
    },
    /// The directory can't be a project root, for `reason`.
    BadProjectRoot {
        reason: String,
    },
    /// The project or place can't take that profile now, for `reason`.
    CannotChangeProfile {
        reason: String,
    },
    /// No profile's roots decide the directory `path`, outside them, so
    /// nothing can start there until one is chosen for it
    /// ([`Action::AssignPlaceProfile`]).
    ProfileRequired {
        path: String,
    },
    /// chasmd can't run sessions of `harness`, for `reason`.
    HarnessUnavailable {
        harness: Harness,
        reason: String,
    },
    /// The layout record the action expects moved on: `current` is its
    /// revision now, `None` if it has no record.
    LayoutConflict {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current: Option<LayoutRev>,
    },
    /// The project’s work changed since the caller reviewed it.
    ProjectCloseChanged {},
    /// The session or terminal is already shown by a pane.
    AlreadyPlaced {},
    /// The session or terminal can't go in the target worktree's layout:
    /// it belongs to another worktree, or it is a popup shell.
    NotPlaceable {},
    /// The layout, or the whole `Workspace` topic, would grow past its
    /// limits.
    LayoutLimit {},
    /// The terminal's current run is `current`, not the one the action
    /// expected.
    StaleRun {
        current: RunSeq,
    },
    /// The terminal's current run hasn't ended, or chasmd doesn't know yet
    /// that it has.
    RunNotEnded {},
    /// The directory a reopened terminal would start in, `path`, is gone;
    /// `worktree` is the terminal's worktree, where `fallback_to_worktree`
    /// starts it instead. `path` is `worktree` if that is gone too.
    CwdGone {
        path: String,
        worktree: String,
    },
    /// `path` is in no git repository and can't be a folder project, or
    /// git couldn't read it.
    NotARepository {
        path: String,
        message: String,
    },
    /// A `CreateProject` at `path` made nothing, for the reason `message`
    /// says.
    CreateProjectFailed {
        path: String,
        message: String,
    },
    WorktreeFailed(WorktreeFailure),
    Device(crate::DeviceProblem),
    /// The worktree changed since the inspection the removal named, so
    /// nothing was deleted: `changes` says how, and `inspection` is a new
    /// one to show, if chasmd could make it. `snapshot` is the ref of a
    /// snapshot taken before a `pre_remove` hook changed it.
    WorktreeChanged {
        changes: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inspection: Option<Box<crate::WorktreeInspection>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
    },
    /// A rebase onto `onto` stopped at a conflict, left in progress in the
    /// worktree for the user to resolve or abort; `conflicts` are the files
    /// in conflict. With `set_aside`, uncommitted changes wait for its end.
    RebaseStopped {
        onto: String,
        conflicts: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        set_aside: bool,
    },
    Git(crate::GitRefused),
    /// A merge into `into` needed a rebase onto it that conflicts in
    /// `conflicts`; the rebase was aborted, so neither branch changed.
    MergeConflict {
        into: String,
        conflicts: Vec<String>,
    },
    /// The worktree operation is running, so it can't be retried,
    /// continued or dismissed, or another operation holds the worktree.
    WorktreeBusy {},
    /// The session is archived: it takes no prompts, snooze or pane until
    /// it is restored.
    Archived {},
    /// The session can't be archived, or its process stopped, now: `reason`
    /// is what it is busy with. `agent` names the busy agent where it isn't
    /// the session acted on, as for another agent in a checkout a worktree
    /// operation changes.
    Busy {
        reason: BusyReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<BusyAgent>,
    },
    /// A run of the session is being stopped: a restore waits for it, and
    /// a prompt would only wait behind it. Not stored as the action's
    /// receipt: retry the same action once the session's row shows no
    /// stop.
    StopPending {},
    Internal {
        message: String,
    },
}

/// An agent whose work keeps another action from going ahead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusyAgent {
    pub session: SessionId,
    /// The checkout it works in.
    pub checkout: String,
    /// The branch a refused merge has to rebase the checkout's onto, under
    /// the agent: the same merge with `rebase_busy` goes ahead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase_onto: Option<String>,
}

/// What keeps a session from being archived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusyReason {
    /// A turn is running.
    Turn {},
    /// A request waits for the user.
    Request {},
    /// A prompt is queued, or written and its turn not started yet.
    Prompt {},
    /// A background task the agent started is running.
    Task {},
    /// The session has had a run, which a change that only a session never
    /// run can take refuses, however idle it is now.
    AlreadyRan {},
}

/// What a removal did with the worktree's branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemovedBranch {
    /// Not asked to delete it, or HEAD was detached.
    Kept {},
    Deleted {
        name: String,
    },
    /// Asked to, but not deleted, for `reason`.
    NotDeleted {
        name: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeFailure {
    pub stage: WorktreeStage,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The operation's latest output, bounded in size.
    #[serde(default)]
    pub output: String,
    /// `output` was cut short.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeStage {
    /// The request couldn't be planned: a bad or taken branch name, a
    /// path in use, a configuration that doesn't parse.
    Plan,
    /// Fetching a pull request's or a remote's branch, or adding a pull
    /// request's remote, failed.
    Fetch,
    /// Creating the branch or worktree failed.
    Create,
    /// Copying or linking the configured files failed.
    Files,
    /// A `post_create` or `pre_remove` hook failed.
    Hook,
    /// A step ran past its time limit.
    Timeout,
    /// A step was stopped.
    Stopped,
    /// chasmd stopped while the operation ran.
    Interrupted,
    /// Inspecting the worktree again failed.
    Check,
    /// Archiving the worktree's agents and closing its terminals failed, or
    /// they didn't end in time.
    Settle,
    Snapshot,
    /// `git worktree remove` failed.
    Remove,
    /// The worktree was made, but the session asked for wasn't.
    Session,
    /// The session couldn't be moved to the worktree.
    Move,
}

fn yes() -> bool {
    true
}
