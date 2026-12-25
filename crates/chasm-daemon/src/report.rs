//! Reports to agents on the turns of other agents they prompted.
//!
//! A prompt one agent sends another (`chasm agent send`, a prompt from
//! [`PromptSource::Agent`]) joins a turn of the receiver. When that turn
//! ends, chasm tells the sender with a prompt of its own
//! ([`ChasmSource::Report`]) carrying the receiver's last reply: steered
//! into the sender's running turn, or starting one. So a coordinator learns
//! what its workers did without waiting inside its turn or polling, and a
//! worker answers by ending its turn instead of sending a message back.
//! A turn that stops to wait on the user is reported once for each request
//! it waits on, until the user answers one of the turn's requests in the
//! agent itself: the user is then at the agent, as in an interview the
//! sender started, and its later requests in that turn aren't reported.
//! An answer an agent gave (`chasm agent answer`, `approve`, `deny`, whose
//! actions name it and chasmd records in `agent_answers`) doesn't count,
//! and the turn's end is reported all the same. A turn the user or an
//! agent interrupted is not reported. The user's own prompts, and chasm's,
//! are reported to nobody, but a turn they start while a report is held
//! for background work takes that report over.
//!
//! A turn that ends with background work still running that will wake its
//! agent ([`HarnessDriver::wakes_for_tasks`]) is no stopping point: its
//! report is held ([`Wake`], [`Held`]) and the turn the work starts takes
//! over its prompts, so the sender hears once, when the agent's turn ends
//! with nothing left to wake it. A held report goes out anyway when the
//! work ends and no turn follows within [`WAKE_GRACE`], or when the work
//! goes on for [`WORK_WAIT`]. That wait counts from the first turn end held
//! for work since the turn's prompts came ([`Turn::hold`]), or from the
//! session's last report if that is later, and not from the latest turn
//! end: a worker that starts a server again each time its harness stops it
//! would never be reported. A turn end is reported once, so work that
//! outlasts the wait again without a turn in between isn't. A failed turn
//! and a request waiting on the user are reported at once.
//!
//! A heartbeat's wake is chasm's prompt, and a turn it starts is the
//! agent's own, but for a wake-up (one that fires once) the agent armed
//! for itself in a turn other agents' prompts joined: the wake-up carries
//! those prompts ([`crate::schedule::Carry`]), and the turn its wake
//! starts reports on them, and carries them on to a wake-up it arms in
//! turn. So a worker that waits on a long job by arming a wake-up still
//! reports its outcome to the agent that asked for it. The turn that armed
//! the wake-up holds its report, if the wake-up carries every prompt it is
//! on and is due within [`WAKE_UP_WAIT`] of its end, until [`WAKE_GRACE`]
//! after the wake-up is due (or after the report was offered, for one
//! overdue), and the wake's turn takes it over, as for background work.
//! Otherwise it goes out at once, and the wake's turn is reported too. A recurring heartbeat
//! carries nothing, nor does a wake-up armed in a turn no other agent
//! prompted. An agent that asked to move to another worktree goes on there
//! after the turn that asked: that turn's report is held for it, and its
//! prompts are carried, in the same way.
//!
//! A turn's prompts are those its user messages carry: the one that
//! started it, any steered into it, those of the turn before it when a
//! background task's end started it ([`TurnCause::Task`]) or that turn's
//! background work still ran as it started ([`Turn::go_on`]), and those a
//! wake-up's wake carries, as the receiver's items show them. Its answers are the actions that answered
//! its requests, as their items show them, and none for an answer given
//! outside chasm, which the user gave. The session's actor works out what it owes
//! ([`owed`]) whenever its latest ended turn, open requests, senders or
//! the background work that wakes it change. A thread sends it
//! ([`spawn`]): in the transaction that queues a report, `reports` records
//! each prompt with the turn end or request it was reported on, so none is
//! reported twice, however often the actor offers it again or chasmd
//! restarts. Only a turn that ended, whose agent was last active, or whose
//! wait for background work ran out, in the last [`RECENT`] is reported,
//! so a chasmd that replays old runs doesn't report what was long since
//! read.
//!
//! A worker that merges its worktree is stopped by the worktree's removal,
//! so its turn ends interrupted and reports nothing. Instead, the merge
//! itself is reported to the parent of the agent that asked for it
//! ([`merged`]) once the removal that follows it ends ([`removed`]), or
//! after [`REMOVAL_WAIT`] without one. The report names that agent's
//! session, as a worktree may have had several, lists the subjects of the
//! commits merged, and carries the report the worker wrote in the turn that
//! ran the merge: its last reply before the turn's first merge attempt that
//! chasm saw. A failed attempt doesn't replace it, in that turn or in one
//! the attempt's end woke: the worker's last reply after it, if it wrote
//! one, follows it, marked as later. A worker that merges in the background
//! may have ended its turn before the merge lands, its report held for the
//! command: the merge's report says what that one would, so it settles it
//! ([`Pending::ended`]) with the parent, in the transaction that queues it.
//! Until then a report of a worker being removed waits ([`leaving`]), as
//! the removal may stop it before the merge is reported. Agents other than
//! the parent get the turn's report all the same. A merge that
//! keeps the worktree, or whose removal is refused, leaves the worker
//! running, so its own turn-end report carries its replies and the
//! merge's report doesn't. A refused merge isn't reported: the worker is
//! still running, and its turn-end report says how it dealt with it. Nor is
//! one canceled because the command that asked for it went away. If that
//! command goes away once the merge landed, the worker is told so ahead of
//! its next prompt ([`landed`]).
//!
//! [`HarnessDriver::wakes_for_tasks`]: crate::harness::HarnessDriver::wakes_for_tasks
//! [`TurnCause::Task`]: chasm_model::TurnCause::Task

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::reducer::{ItemChange, ItemSeq};
use chasm_model::{
    ActionId, ChasmSource, ItemBody, LiveState, PromptSource, Request, Resolution, RunState,
    ScopeId, SessionId, TaskKind, TaskState, TaskStatus, TurnEnd, TurnId, TurnOutcome, TurnState,
};
use chasm_protocol::{ActResult, Created, Rejection, RemovedBranch, SendMode};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::Shared;
use crate::publish::out::{Conn, ConnId};

/// How long after a turn ended it is still reported.
pub const RECENT: Duration = Duration::from_secs(10 * 60);

/// The most of a reply a report carries, in bytes; the rest is left to
/// `chasm agent read`.
pub const MAX_REPLY: usize = 4096;

/// How long reports wait on background work that will wake the agent,
/// over all the turns that end meanwhile.
pub const WORK_WAIT: Duration = Duration::from_secs(60 * 60);

/// How far after its turn ended a wake-up carrying the turn's prompts may
/// be due for the turn's report to wait on it.
pub const WAKE_UP_WAIT: Duration = Duration::from_secs(10 * 60);

/// How long a held report waits, once the work it waited on ended, for the
/// turn that work starts.
pub const WAKE_GRACE: Duration = Duration::from_secs(60);

/// How often a turn's report looks whether the merge it waits on
/// ([`leaving`]) was reported.
const LEAVING_CHECK: Duration = Duration::from_millis(500);

/// [`WAKE_GRACE`], or what a test shortens it to, in milliseconds.
fn wake_grace() -> i64 {
    static GRACE: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    let grace =
        GRACE.get_or_init(|| crate::test_time::or_env("CHASM_TEST_WAKE_GRACE_MS", WAKE_GRACE));
    grace.as_millis() as i64
}

/// [`WORK_WAIT`], or what a test shortens it to, in milliseconds.
fn work_wait() -> i64 {
    static WAIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    let wait = WAIT.get_or_init(|| crate::test_time::or_env("CHASM_TEST_WORK_WAIT_MS", WORK_WAIT));
    wait.as_millis() as i64
}

/// The reportable parts of one logical turn, checkpointed with the
/// projection. A steer advances the turn ID without starting a new group.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Turn {
    first: Option<TurnId>,
    prompts: Vec<(ActionId, SessionId)>,
    reply: Option<(ItemSeq, String)>,
    /// The actions that answered the turn's requests; `None` for an answer
    /// that came from outside chasm.
    #[serde(default)]
    answers: Vec<Option<ActionId>>,
    /// When the first turn end held for background work was.
    #[serde(default)]
    held_ms: Option<i64>,
}

/// What chasmd's database says of a turn.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Recorded {
    /// The user answered one of its requests ([`Turn::user_answered`]).
    pub user_answered: bool,
    /// When its session was last reported on, for a turn held for
    /// background work.
    pub heard_ms: Option<i64>,
}

impl Turn {
    pub fn start(&mut self, turn: TurnId) {
        *self = Self {
            first: Some(turn),
            ..Self::default()
        };
    }

    /// Notes the end of a turn at `end_ms` that left background work which
    /// wakes the agent: the first since the prompts came starts
    /// [`WORK_WAIT`].
    pub fn hold(&mut self, end_ms: i64) {
        if !self.prompts.is_empty() {
            self.held_ms.get_or_insert(end_ms);
        }
    }

    /// What `db` says of it, the turn of `session`.
    pub fn recorded(&self, session: SessionId, db: &rusqlite::Connection) -> Recorded {
        let heard = || {
            db.query_row(
                "SELECT MAX(at_ms) FROM reports WHERE session_id = ?1",
                [session.to_string()],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| {
                eprintln!("chasmd: session {session}: cannot read its reports: {e}");
                None
            })
        };
        Recorded {
            user_answered: self.user_answered(db),
            heard_ms: self.held_ms.and_then(|_| heard()),
        }
    }

    /// Starts `turn`, before the background work its last one left has
    /// ended: it takes over the prompts, whose report waits on that work.
    pub fn go_on(&mut self, turn: TurnId) {
        *self = Self {
            first: Some(turn),
            prompts: std::mem::take(&mut self.prompts),
            held_ms: self.held_ms,
            ..Self::default()
        };
    }

    pub fn prompt_count(&self) -> usize {
        self.prompts.len()
    }

    /// The prompts of agents other than `session`'s, whose turn it is, that
    /// it reports on: each one's action and sender.
    pub fn owes(&self, session: SessionId) -> Vec<(ActionId, SessionId)> {
        (self.prompts.iter().copied())
            .filter(|(_, from)| *from != session)
            .collect()
    }

    /// Whether the user answered one of the turn's requests: an answer
    /// that no agent gave, as `db`'s `agent_answers` records them.
    fn user_answered(&self, db: &rusqlite::Connection) -> bool {
        self.answers.iter().any(|action| match action {
            None => true,
            Some(action) => db
                .query_row(
                    "SELECT 1 FROM agent_answers WHERE action_id = ?1",
                    [action.to_string()],
                    |_| Ok(()),
                )
                .optional()
                .is_ok_and(|agent| agent.is_none()),
        })
    }

    /// Its first turn ID, which a steer doesn't change.
    pub fn first(&self) -> Option<TurnId> {
        self.first
    }

    /// Its last reply so far, as its report would carry it.
    pub fn reply(&self) -> Option<&str> {
        self.reply.as_ref().map(|(_, text)| text.as_str())
    }

    pub fn record(&mut self, change: &ItemChange) {
        let ItemChange::Upsert { seq, item } = change else {
            return;
        };
        let (Some(first), Some(turn)) = (self.first, item.turn) else {
            return;
        };
        if turn.run != first.run || turn < first || item.scope != (ScopeId::Main {}) {
            return;
        }
        match &item.body {
            ItemBody::UserMessage {
                action: Some(action),
                source:
                    Some(PromptSource::Agent {
                        session,
                        no_report: false,
                    }),
                ..
            } => self.prompts.push((*action, *session)),
            ItemBody::UserMessage {
                source:
                    Some(PromptSource::Chasm {
                        reason:
                            ChasmSource::Heartbeat { reports, .. } | ChasmSource::Moved { reports },
                    }),
                ..
            } => {
                for prompt in reports {
                    if !self.prompts.contains(prompt) {
                        self.prompts.push(*prompt);
                    }
                }
            }
            ItemBody::Request {
                resolution:
                    Some(
                        Resolution::Approved { action, .. }
                        | Resolution::Denied { action, .. }
                        | Resolution::Answered { action, .. },
                    ),
                ..
            } if !self.answers.contains(action) => self.answers.push(*action),
            ItemBody::AssistantText { text, .. }
                if self.reply.as_ref().is_none_or(|(last, _)| seq >= last) =>
            {
                let text = text.trim();
                if !text.is_empty() {
                    // Keep enough for cut() to tell when to add the read command.
                    let end = text.ceil_char_boundary(MAX_REPLY + 1);
                    self.reply = Some((*seq, text[..end].to_owned()));
                }
            }
            _ => {}
        }
    }
}

/// Everything the actor of `session` owes the agents that prompted it,
/// as it stands: what the reports thread holds of the session's is
/// replaced by it.
#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub session: SessionId,
    pub owed: Vec<Owed>,
}

/// What the actor of the session `session` owes the agents that prompted
/// it.
#[derive(Clone, Debug, PartialEq)]
pub struct Owed {
    pub session: SessionId,
    pub what: What,
    /// The prompts from agents it reports on: each one's action and
    /// sender.
    pub prompts: Vec<(ActionId, SessionId)>,
    pub wake: Wake,
}

/// Whether the agent may start a turn of its own that takes over a report
/// of its ended turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// Nothing will: report now.
    No,
    /// Background work that wakes the agent when it ends still runs: hold
    /// the report until `until_ms` at most.
    Pending { until_ms: i64 },
    /// The agent could still be woken by work that just ended: hold a
    /// report already held for [`WAKE_GRACE`] more, send any other now.
    Maybe,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// Turn `turn` ended: its outcome and the agent's last words in the
    /// turns it reports on.
    Ended {
        turn: TurnId,
        outcome: TurnOutcome,
        reply: Option<String>,
    },
    /// The turn waits on the user for a request: its key and what it
    /// asks.
    Waits { request: String, asks: String },
}

/// The tasks the agent left running whose end wakes it, for a harness
/// that wakes for them: its own background subagents and commands.
pub(crate) fn wakers(live: &LiveState) -> impl Iterator<Item = &TaskState> {
    let up = matches!(live.run, RunState::Running { .. });
    (live.tasks.iter()).filter(move |t| {
        up && t.status == TaskStatus::Running
            && t.parent.is_none()
            && (t.backgrounded || t.kind != TaskKind::Subagent)
    })
}

/// Whether the latest turn of `live` ended with work running whose end
/// starts another, for a harness that wakes for it.
pub(crate) fn left_work(live: &LiveState) -> bool {
    (live.last_turn_end.as_ref()).is_some_and(|end| end.outcome == TurnOutcome::Completed {})
        && wakers(live).next().is_some()
}

/// Whether the agent may yet start a turn for work of its own that ends,
/// after `turn`, whose latest end was `end`, for a harness that `wakes`
/// for it. `heard_ms` is when the session was last reported on.
fn wake(live: &LiveState, turn: &Turn, end: &TurnEnd, heard_ms: Option<i64>, wakes: bool) -> Wake {
    if !wakes
        || end.outcome != (TurnOutcome::Completed {})
        || !matches!(live.run, RunState::Running { .. })
    {
        return Wake::No;
    }
    if !left_work(live) {
        return Wake::Maybe;
    }
    let held_ms = turn.held_ms.unwrap_or(end.at_ms);
    let since_ms = heard_ms.map_or(held_ms, |heard| heard.max(held_ms));
    Wake::Pending {
        until_ms: since_ms.saturating_add(work_wait()),
    }
}

/// Holds the report in `owed` of a completed turn, `live`'s latest, for a
/// wake-up armed in it (`wake_ups`) that carries every prompt the report
/// is on and is due within [`WAKE_UP_WAIT`] of the turn's end: until
/// [`WAKE_GRACE`] after it is due, or after `now_ms` for one overdue.
pub(crate) fn hold_for_wake_up(
    owed: &mut [Owed],
    live: &LiveState,
    wake_ups: &[crate::schedule::WakeUp],
    now_ms: i64,
) {
    let Some(end) = &live.last_turn_end else {
        return;
    };
    for owed in owed {
        if !matches!(
            owed.what,
            What::Ended {
                outcome: TurnOutcome::Completed {},
                ..
            }
        ) {
            continue;
        }
        let due = (wake_ups.iter())
            .filter(|w| w.due_ms.saturating_sub(end.at_ms) <= WAKE_UP_WAIT.as_millis() as i64)
            .filter(|w| owed.prompts.iter().all(|p| w.reports.contains(p)))
            .map(|w| w.due_ms)
            .min();
        let Some(due) = due else {
            continue;
        };
        let until = (due.max(end.at_ms).max(now_ms)).saturating_add(wake_grace());
        owed.wake = Wake::Pending {
            until_ms: match owed.wake {
                Wake::Pending { until_ms } => until_ms.max(until),
                Wake::No | Wake::Maybe => until,
            },
        };
    }
}

/// Reports of the latest ended turn or each request the session waits on;
/// of no request once the user answered one of the turn's. `recorded` is
/// what the database says of `turn`, `active_ms`
/// when its agent was last active; `wakes` whether its harness wakes the
/// agent for background work that ends.
pub(crate) fn owed(
    session: SessionId,
    live: &LiveState,
    turn: &Turn,
    recorded: Recorded,
    now_ms: i64,
    active_ms: i64,
    wakes: bool,
) -> Vec<Owed> {
    if live.last_turn_end.is_none() && live.open_requests.is_empty() {
        return Vec::new();
    }
    let prompts = turn.owes(session);
    if prompts.is_empty() {
        return Vec::new();
    }
    let ended = live.last_turn_end.as_ref().map(|end| {
        let wake = wake(live, turn, end, recorded.heard_ms, wakes);
        let latest_ms = match wake {
            Wake::Pending { until_ms } => end.at_ms.max(active_ms).max(until_ms),
            Wake::No | Wake::Maybe => end.at_ms.max(active_ms),
        };
        (end, wake, latest_ms)
    });
    if let Some((end, wake, latest_ms)) = ended
        && now_ms.saturating_sub(latest_ms) < RECENT.as_millis() as i64
    {
        return vec![Owed {
            session,
            what: What::Ended {
                turn: end.turn,
                outcome: with_reset(live, &end.outcome, now_ms),
                reply: turn.reply.as_ref().map(|(_, text)| text.clone()),
            },
            prompts,
            wake,
        }];
    }
    let mut owed = Vec::new();
    if matches!(live.turn, TurnState::Running { .. }) && !recorded.user_answered {
        for open in &live.open_requests {
            owed.push(Owed {
                session,
                what: What::Waits {
                    request: format!("{}:{}", open.id.run.0, open.id.provider),
                    asks: asks(&open.req),
                },
                prompts: prompts.clone(),
                wake: Wake::No,
            });
        }
    }
    owed
}

/// `outcome`, a failure by a usage limit saying when the limit resets.
fn with_reset(live: &LiveState, outcome: &TurnOutcome, now_ms: i64) -> TurnOutcome {
    let reset = (live.limited_turn())
        .map(|(_, reset)| reset)
        .filter(|reset| now_ms < *reset);
    match (outcome, reset) {
        (TurnOutcome::Error { message }, Some(reset)) => TurnOutcome::Error {
            message: format!(
                "{message}\n\nThe usage limit resets {}.",
                crate::schedule::local(reset, now_ms)
            ),
        },
        _ => outcome.clone(),
    }
}

/// What a request asks of the user, in a few words.
fn asks(req: &Request) -> String {
    match req {
        Request::Approval { tool, .. } => format!("approval to run {tool}"),
        Request::Question { questions } => match questions.as_slice() {
            [one] => format!("an answer: {}", one.question),
            _ => format!("answers to {} questions", questions.len()),
        },
        Request::Interactive {} | Request::Unsupported { .. } => "the user".to_owned(),
    }
}

/// The key `reports` records a prompt reported on under.
fn key(what: &What, action: ActionId) -> String {
    match what {
        What::Ended { turn, .. } => end_key(*turn, action),
        What::Waits { request, .. } => format!("request:{request}:{action}"),
    }
}

/// The key of the report of the end of `turn` on the prompt `action`.
fn end_key(turn: TurnId, action: ActionId) -> String {
    format!("end:{action}:{}.{}", turn.run.0, turn.n)
}

/// The report on `what` of the agent named `name`, whose session ID
/// starts with `id`; `None` for one not reported.
pub fn text(what: &What, name: &str, id: &str) -> Option<String> {
    let read = format!("chasm agent read {id}");
    Some(match what {
        What::Ended {
            outcome: TurnOutcome::Interrupted {},
            ..
        } => return None,
        What::Ended {
            outcome: TurnOutcome::Completed {},
            reply,
            ..
        } => {
            let reply = match reply {
                Some(reply) => cut(reply, &read),
                None => format!("It said nothing. Look with: {read}"),
            };
            format!("[Agent {name} finished its turn, sent through chasm.]\n\n{reply}")
        }
        What::Ended {
            outcome: TurnOutcome::Error { message },
            ..
        } => format!(
            "[Agent {name}'s turn failed, sent through chasm.]\n\n{message}\n\nLook with: {read}"
        ),
        What::Ended {
            outcome: TurnOutcome::SignedOut {},
            ..
        } => format!(
            "[Agent {name}'s turn failed, sent through chasm.]\n\n\
             Its agent is signed out and can't run until the user signs in again."
        ),
        What::Waits { asks, .. } => {
            let stop = if asks.ends_with(['.', '?', '!']) {
                ""
            } else {
                "."
            };
            format!(
                "[Agent {name} is waiting for the user, sent through chasm.]\n\n\
                 It waits on {asks}{stop} The user sees this in that agent's chat and can \
                 answer there. Don't ask them again, or answer for them unless they \
                 told you to. Look with: {read}"
            )
        }
    })
}

/// `reply`, cut to [`MAX_REPLY`] bytes at a character boundary with a
/// pointer to the rest.
fn cut(reply: &str, read: &str) -> String {
    cut_to(reply, MAX_REPLY, read)
}

/// `reply`, cut to `max` bytes at a character boundary with a pointer to
/// the rest.
fn cut_to(reply: &str, max: usize, read: &str) -> String {
    if reply.len() <= max {
        return reply.to_owned();
    }
    let mut end = max;
    while !reply.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…\n\n(cut short; the rest: {read})", &reply[..end])
}

/// How long a merge's report waits for the removal its caller said
/// follows; past it, it reports the merge alone.
pub const REMOVAL_WAIT: Duration = Duration::from_secs(60);

/// The most commit subjects a merge's report lists.
pub const MAX_SUBJECTS: usize = 20;

/// A merge whose report waits for its worktree's removal.
struct Pending {
    /// The merge action, which keys its report.
    action: ActionId,
    /// The agent that asked for it, and that agent's parent.
    worker: SessionId,
    parent: SessionId,
    /// What the report calls the worker.
    name: String,
    /// The report's text so far: what the merge did.
    merged: String,
    /// The subjects of the commits the target gained, oldest first.
    subjects: Vec<String>,
    /// The worker's report: its last reply in the turn that ran the merge
    /// from before that turn's first merge attempt, if it had one.
    reply: Option<String>,
    /// Its last reply since, if it differs.
    later: Option<String>,
    /// The worker is in the worktree, so the removal stops it.
    inside: bool,
    /// The keys of the worker's turn-end report to the parent, which this
    /// report takes the place of.
    ended: Vec<String>,
}

/// The merges waiting on their worktrees' removals, and the reply each
/// agent's turn had at its first merge attempt.
#[derive(Default)]
pub(crate) struct Merges {
    /// By worktree.
    pending: Mutex<HashMap<PathBuf, Pending>>,
    /// By agent: the turn, by its first ID, and its last reply then.
    first: Mutex<HashMap<SessionId, (TurnId, Option<String>)>>,
    /// By the connection of the command that asked: the merges that landed
    /// whose removal it has yet to ask for.
    unremoved: Mutex<HashMap<ConnId, MergeNote>>,
    /// The agents in worktrees whose merge landed and whose removal is to
    /// follow, by the merge, until it is reported.
    leaving: Mutex<HashMap<SessionId, ActionId>>,
}

/// Whether a merge that will report on `worker` as its worktree goes has
/// yet to be reported.
fn leaving(shared: &Shared, worker: SessionId) -> bool {
    (shared.merges.leaving.lock().unwrap()).contains_key(&worker)
}

/// The merge `action` was reported, or no removal follows it: `worker`'s
/// own reports wait for it no more.
fn stays(shared: &Shared, worker: SessionId, action: ActionId) {
    let mut leaving = shared.merges.leaving.lock().unwrap();
    if leaving.get(&worker) == Some(&action) {
        leaving.remove(&worker);
    }
}

/// What an agent is told of its merge if the command that asked for it
/// ends too early.
struct MergeNote {
    action: ActionId,
    worker: SessionId,
    text: String,
}

/// A merge that landed for a command that waits on it.
pub(crate) struct Landed<'a> {
    pub action: ActionId,
    /// The agent that asked for it.
    pub worker: SessionId,
    /// The command removes the worktree next.
    pub remove: bool,
    /// The target's commit after it.
    pub head: Option<&'a str>,
}

/// If `result` moved the target and the command on `conn` went away
/// meanwhile, or does before it asks for the removal it said follows,
/// leaves the agent a note ahead of its next prompt ([`crate::stop_job`]).
/// Starts no turn: the user may have interrupted this one.
pub(crate) fn landed(shared: &Shared, conn: &Conn, merge: Landed<'_>, result: &ActResult) {
    let ActResult::Done {
        created:
            Some(Created::Merged {
                branch,
                into,
                moved: true,
                commits,
                ..
            }),
        ..
    } = result
    else {
        return;
    };
    let head = merge.head.unwrap_or_default();
    let note = MergeNote {
        action: merge.action,
        worker: merge.worker,
        text: landed_text(branch, into, head, *commits, merge.remove),
    };
    if !merge.remove {
        if conn.is_closed() {
            tell(shared, &note);
        }
        return;
    }
    (shared.merges.unremoved.lock().unwrap()).insert(conn.id, note);
    // It may have closed before the note was there to find.
    if conn.is_closed() {
        connection_closed(shared, conn.id);
    }
}

fn landed_text(branch: &str, into: &str, head: &str, commits: Option<u64>, remove: bool) -> String {
    let at = head.get(..7).unwrap_or(head);
    let commits = match commits {
        Some(1) => " (1 commit)".to_owned(),
        Some(n) => format!(" ({n} commits)"),
        None => String::new(),
    };
    let worktree = match remove {
        true => "but the worktree wasn't removed. It and its branch are still there",
        false => "and the worktree stays, as asked",
    };
    format!(
        "Your `chasm worktree merge` ended early, after the merge had landed: \
         {branch} was merged into {into} at {at}{commits}, {worktree}."
    )
}

/// The command on connection `conn` asked for a removal, whose own end
/// tells how it went.
pub(crate) fn removal_asked(shared: &Shared, conn: ConnId) {
    shared.merges.unremoved.lock().unwrap().remove(&conn);
}

/// Connection `conn` closed.
pub(crate) fn connection_closed(shared: &Shared, conn: ConnId) {
    let note = shared.merges.unremoved.lock().unwrap().remove(&conn);
    if let Some(note) = note {
        stays(shared, note.worker, note.action);
        tell(shared, &note);
    }
}

fn tell(shared: &Shared, note: &MergeNote) {
    let told = crate::stop_job::tell(&shared.db(), note.worker, note.action, &note.text);
    if let Err(e) = told {
        eprintln!(
            "chasmd: session {}: cannot note that its merge landed: {e}",
            note.worker
        );
    }
}

/// Notes that `worker` asked for a merge: the first it asked for in its
/// latest turn keeps that turn's last reply so far as its report.
pub(crate) fn attempted(shared: &Shared, worker: SessionId) {
    let Some((turn, reply)) = snapshot(shared, worker).and_then(words) else {
        return;
    };
    let mut first = shared.merges.first.lock().unwrap();
    if first.get(&worker).is_none_or(|(seen, _)| *seen != turn) {
        first.insert(worker, (turn, reply));
    }
}

/// The worktree at `path`, as both a merge and a removal name it.
fn checkout(path: &Path) -> PathBuf {
    chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// A merge of a worktree, to report.
pub(crate) struct Merge<'a> {
    pub action: ActionId,
    /// The worktree's.
    pub path: &'a Path,
    /// The agent that asked for it.
    pub from: Option<SessionId>,
    /// Its caller removes the worktree next.
    pub remove: bool,
    /// The target's commit after a merge done.
    pub head: Option<&'a str>,
    /// The subjects of the commits the target gained, oldest first.
    pub subjects: Vec<String>,
}

/// Reports `merge`, if `result` says it was done, to the parent of the
/// agent that asked for it, if it has one. With `remove`, the report waits
/// for the removal.
pub(crate) fn merged(shared: &Arc<Shared>, merge: Merge<'_>, result: &ActResult) {
    let Merge {
        action,
        path,
        from,
        remove,
        head,
        subjects,
    } = merge;
    let Some(worker) = from else {
        return;
    };
    let ActResult::Done {
        created:
            Some(Created::Merged {
                branch,
                into,
                moved,
                commits,
                ..
            }),
        ..
    } = result
    else {
        return;
    };
    let Some(parent) = parent_of(shared, worker) else {
        return;
    };
    let name = name_of(path);
    let head = head.unwrap_or_default();
    let at = head.get(..7).unwrap_or(head);
    let merged = match (moved, commits) {
        (false, _) => format!("{name}'s branch {branch} is in {into} already, at {at}"),
        (true, Some(n)) => format!(
            "{name} merged into {into} at {at} ({n} commit{})",
            if *n == 1 { "" } else { "s" }
        ),
        (true, None) => format!("{name} merged into {into} at {at}"),
    };
    let mut pending = Pending {
        action,
        worker,
        parent,
        name,
        merged,
        subjects,
        reply: None,
        later: None,
        inside: false,
        ended: Vec::new(),
    };
    if !remove {
        return send_merge(shared, pending, "its worktree stays");
    }
    // Read now: the removal cuts short a reply under way.
    if let Some(now) = snapshot(shared, worker) {
        pending.read(shared, now);
    }
    let key = checkout(path);
    pending.inside = cwd_of(shared, worker).is_some_and(|cwd| checkout(&cwd).starts_with(&key));
    if pending.inside {
        (shared.merges.leaving.lock().unwrap()).insert(worker, action);
    }
    let replaced = (shared.merges.pending.lock().unwrap()).insert(key.clone(), pending);
    if let Some(old) = replaced {
        stays(shared, old.worker, old.action);
    }
    let weak = Arc::downgrade(shared);
    let _ = thread::Builder::new()
        .name("chasmd-merge-report".into())
        .spawn(move || {
            loop {
                thread::sleep(REMOVAL_WAIT);
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if !matches!(expire(&shared, &key, action), Expiry::Waiting) {
                    return;
                }
            }
        });
}

/// What the wait's end did to a merge's pending report.
#[derive(Debug, PartialEq, Eq)]
enum Expiry {
    /// A removal of the worktree still queued or runs: the report keeps
    /// waiting for its end.
    Waiting,
    /// The report went without the removal's outcome.
    Sent,
    /// The report went already, or another merge's took the place.
    Gone,
}

/// Ends the wait of the merge `action` on the worktree `key`: reports it
/// unless a removal of that worktree is still active, whose end reports it.
fn expire(shared: &Arc<Shared>, key: &Path, action: ActionId) -> Expiry {
    let mut merges = shared.merges.pending.lock().unwrap();
    if !merges.get(key).is_some_and(|p| p.action == action) {
        return Expiry::Gone;
    }
    // On a read error the removal is taken as active: its end, or the next
    // wait's, reports.
    if crate::worktree::removing(&shared.db(), key).unwrap_or(true) {
        return Expiry::Waiting;
    }
    let pending = merges.remove(key).expect("present");
    drop(merges);
    send_merge(shared, pending, "its worktree wasn't removed yet");
    Expiry::Sent
}

/// Completes the report of a merge waiting on the removal of the worktree
/// at `path`, which ended with `result`.
pub(crate) fn removed(shared: &Arc<Shared>, path: &Path, result: &ActResult) {
    let Some(mut pending) = shared
        .merges
        .pending
        .lock()
        .unwrap()
        .remove(&checkout(path))
    else {
        return;
    };
    let now = snapshot(shared, pending.worker);
    let ended = now.as_ref().and_then(completed);
    if let (ActResult::Done { .. }, Some(turn), true) = (result, ended, pending.inside) {
        // It may have ended its turn since the merge landed.
        let now = now.expect("its turn ended");
        pending.ended = (now.owes.iter())
            .filter(|(_, from)| *from == pending.parent)
            .map(|(prompt, _)| end_key(turn, *prompt))
            .collect();
        pending.read(shared, now);
        if reported(shared, &pending.ended) {
            pending.later = None;
        }
    } else if let ActResult::Rejected { .. } = result {
        // A worker that runs on reports its replies as its turn ends, and
        // one stopped after its turn ended reports the last.
        let runs = !now.is_some_and(|now| matches!(now.live.run, RunState::Ended { .. }));
        if runs {
            pending.reply = None;
        }
        if runs || ended.is_some() {
            pending.later = None;
        }
    }
    let how = match result {
        ActResult::Done {
            created: Some(Created::Removed {
                snapshot, branch, ..
            }),
            ..
        } => {
            let branch = match branch {
                RemovedBranch::NotDeleted { name, reason } => {
                    format!("; its branch {name} wasn't deleted: {reason}")
                }
                _ => String::new(),
            };
            format!("worktree removed (restore it with: chasm worktree restore {snapshot}){branch}")
        }
        ActResult::Done { .. } => "worktree removed".to_owned(),
        ActResult::Rejected { reason } => {
            format!("its worktree wasn't removed: {}", refusal(reason))
        }
    };
    send_merge(shared, pending, &how);
}

impl Pending {
    /// Takes what the report carries of the worker's words from `now`.
    fn read(&mut self, shared: &Shared, now: crate::session::Snapshot) {
        let first = (shared.merges.first.lock().unwrap())
            .get(&self.worker)
            .cloned();
        (self.reply, self.later) = carried(first.map(|(_, reply)| reply), now.reply);
    }
}

/// What a merge's report carries of its agent's words, `last` being its
/// last reply and `first` the one it had at the first merge attempt of the
/// turn that last attempted one: that one, and the last if it differs. A
/// turn begun since, as by a prompt while the merge ran, doesn't replace it.
fn carried(
    first: Option<Option<String>>,
    last: Option<String>,
) -> (Option<String>, Option<String>) {
    match first {
        Some(report) => {
            let later = last.filter(|last| report.as_ref() != Some(last));
            (report, later)
        }
        None => (last, None),
    }
}

/// Whether there are `keys` and each was reported on.
fn reported(shared: &Shared, keys: &[String]) -> bool {
    let db = shared.db();
    let told = |key: &String| {
        db.query_row("SELECT 1 FROM reports WHERE key = ?1", [key], |_| Ok(()))
            .is_ok()
    };
    !keys.is_empty() && keys.iter().all(told)
}

/// The latest turn of `now` if it completed and none runs.
fn completed(now: &crate::session::Snapshot) -> Option<TurnId> {
    (now.live.last_turn_end.as_ref())
        .filter(|end| end.outcome == TurnOutcome::Completed {})
        .map(|end| end.turn)
}

fn snapshot(shared: &Shared, session: SessionId) -> Option<crate::session::Snapshot> {
    shared.engine().snapshot(&session.to_string()).ok()
}

/// The first ID and last reply of the latest turn of `now`, running or not.
fn words(now: crate::session::Snapshot) -> Option<(TurnId, Option<String>)> {
    Some((now.turn?, now.reply))
}

/// The first ID of `worker`'s turn, if one is running.
pub(crate) fn turn(shared: &Shared, worker: SessionId) -> Option<TurnId> {
    snapshot(shared, worker)
        .filter(|now| matches!(now.live.turn, TurnState::Running { .. }))?
        .turn
}

/// What a wake-up `session`'s agent arms now carries on: the prompts of
/// other agents its running turn reports on, if it has any.
pub(crate) fn carry(shared: &Shared, session: SessionId) -> Option<crate::schedule::Carry> {
    let snapshot = match shared.engine().snapshot(&session.to_string()) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            eprintln!("chasmd: session {session}: its wake-up carries no reports: {e}");
            return None;
        }
    };
    if !matches!(snapshot.live.turn, TurnState::Running { .. }) || snapshot.owes.is_empty() {
        return None;
    }
    Some(crate::schedule::Carry {
        armed_in: crate::schedule::armed_in(session, snapshot.turn?),
        reports: snapshot.owes,
    })
}

/// Sends `pending`'s report, `how` saying what became of the worktree, on a
/// thread of its own, so the action's caller isn't kept waiting. What it
/// takes the place of is recorded with it, so neither goes without the
/// other.
fn send_merge(shared: &Arc<Shared>, pending: Pending, how: &str) {
    let text = merge_text(&pending, how);
    let shared = shared.clone();
    let _ = thread::Builder::new()
        .name("chasmd-merge-report".into())
        .spawn(move || {
            let Pending {
                action,
                worker,
                parent,
                ..
            } = pending;
            let mut keys = pending.ended;
            keys.push(format!("merge:{action}"));
            if let Err(e) = send_one(&shared, worker, parent, &keys, &text) {
                eprintln!("chasmd: session {worker}: cannot report its merge: {e}");
            }
            stays(&shared, worker, action);
        });
}

/// The report of `pending`, `how` saying what became of the worktree.
fn merge_text(pending: &Pending, how: &str) -> String {
    let worker = pending.worker.to_string();
    let id = &worker[..10.min(worker.len())];
    let mut text = format!(
        "[Agent {} ({id}) merged its worktree, sent through chasm.]\n\n{}; {how}.",
        pending.name, pending.merged
    );
    if !pending.subjects.is_empty() {
        text.push_str("\n\nCommits:");
        for subject in pending.subjects.iter().take(MAX_SUBJECTS) {
            text.push_str("\n- ");
            text.push_str(subject);
        }
        if let Some(more) = pending.subjects.len().checked_sub(MAX_SUBJECTS)
            && more > 0
        {
            text.push_str(&format!("\n- and {more} more"));
        }
    }
    let read = format!("chasm agent read {id}");
    let mut room = MAX_REPLY;
    if let Some(reply) = &pending.reply {
        let first = if pending.later.is_some() {
            "its first merge attempt"
        } else {
            "the merge"
        };
        text.push_str(&format!("\n\nIts last message before {first}:\n\n"));
        let reply = cut_to(reply, MAX_REPLY, &read);
        room = room.saturating_sub(reply.len());
        text.push_str(&reply);
    }
    if let Some(later) = &pending.later {
        text.push_str(
            "\n\nIts last message, written after its first merge attempt and before \
             the merge was done:\n\n",
        );
        // The report comes first: what follows gets what room it left.
        text.push_str(&match room {
            ..MIN_LATER => format!("(left out; read it with: {read})"),
            _ => cut_to(later, room, &read),
        });
    }
    text
}

/// The least room left by a merge's report that its later message is cut
/// to rather than left out.
const MIN_LATER: usize = 256;

/// The agent that started `session`, if one did.
fn parent_of(shared: &Shared, session: SessionId) -> Option<SessionId> {
    let parent: Option<String> = shared
        .db()
        .query_row(
            "SELECT parent_session FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    parent?.parse().ok()
}

/// The directory `session` is in.
fn cwd_of(shared: &Shared, session: SessionId) -> Option<PathBuf> {
    let cwd: String = shared
        .db()
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .ok()?;
    Some(cwd.into())
}

/// What a report calls the agent of the worktree at `path`.
fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Why chasmd refused a merge or removal, in a line.
pub(crate) fn refusal(reason: &Rejection) -> String {
    match reason {
        Rejection::WorktreeFailed(f) => f.message.clone(),
        Rejection::WorktreeChanged { changes, .. } => {
            format!("it changed since it was checked: {}", changes.join(", "))
        }
        Rejection::Busy { .. } => "an agent there is working".to_owned(),
        Rejection::WorktreeBusy {} => "another worktree operation runs there".to_owned(),
        other => format!("{other:?}"),
    }
}

/// The reports of ended turns held for a turn of the agent's own
/// ([`Wake`]), by session: each with when it goes out at the latest.
#[derive(Default)]
pub(crate) struct Held(HashMap<SessionId, (i64, Owed)>);

impl Held {
    /// Takes what `due`'s session owes now, in place of any report held
    /// of it, and returns what goes out now.
    pub fn offer(&mut self, due: Due, now_ms: i64) -> Vec<Owed> {
        let before = self.0.remove(&due.session);
        let mut send = Vec::new();
        for owed in due.owed {
            let until = match (owed.wake, &before) {
                (Wake::Pending { until_ms }, _) => Some(until_ms),
                (Wake::Maybe, Some((until, held))) if held.what == owed.what => {
                    Some(match held.wake {
                        // The work ended: the turn it starts is due.
                        Wake::Pending { .. } => now_ms.saturating_add(wake_grace()),
                        Wake::No | Wake::Maybe => *until,
                    })
                }
                (Wake::Maybe | Wake::No, _) => None,
            };
            match until {
                Some(until) if until > now_ms => {
                    self.0.insert(due.session, (until, owed));
                }
                _ => send.push(owed),
            }
        }
        send
    }

    /// Holds `owed` until `until_ms`.
    fn hold(&mut self, owed: Owed, until_ms: i64) {
        self.0.insert(owed.session, (until_ms, owed));
    }

    /// The held reports whose time has come by `now_ms`, released.
    pub fn expired(&mut self, now_ms: i64) -> Vec<Owed> {
        let ripe: Vec<_> = (self.0.iter())
            .filter(|(_, (until, _))| *until <= now_ms)
            .map(|(session, _)| *session)
            .collect();
        ripe.into_iter()
            .filter_map(|session| self.0.remove(&session).map(|(_, owed)| owed))
            .collect()
    }

    /// When the next held report goes out.
    pub fn next(&self) -> Option<i64> {
        self.0.values().map(|(until, _)| *until).min()
    }
}

/// Starts the thread that sends what actors find owed, sent to `rx`.
pub(crate) fn spawn(shared: Weak<Shared>, rx: Receiver<Due>) {
    let _ = thread::Builder::new()
        .name("chasmd-reports".into())
        .spawn(move || {
            let mut held = Held::default();
            loop {
                let received = match held.next() {
                    Some(until) => {
                        let wait = until.saturating_sub(crate::now_ms()).max(0);
                        rx.recv_timeout(Duration::from_millis(wait as u64))
                    }
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                let now = crate::now_ms();
                let heard = received.as_ref().ok().map(|due| due.session);
                let ready = match received {
                    Ok(due) => held.offer(due, now),
                    Err(RecvTimeoutError::Timeout) => held.expired(now),
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Some(session) = heard {
                    crate::worktree::settle_merges(&shared, session);
                }
                for owed in ready {
                    if matches!(owed.what, What::Ended { .. }) && leaving(&shared, owed.session) {
                        held.hold(owed, now + LEAVING_CHECK.as_millis() as i64);
                        continue;
                    }
                    if let Err(e) = send(&shared, &owed) {
                        eprintln!("chasmd: session {}: cannot report: {e}", owed.session);
                    }
                }
            }
        });
}

/// Sends each sender `owed` names its report, unless it had it already.
fn send(shared: &Arc<Shared>, owed: &Owed) -> Result<(), String> {
    let mut senders: BTreeMap<SessionId, Vec<String>> = BTreeMap::new();
    for (action, from) in &owed.prompts {
        senders
            .entry(*from)
            .or_default()
            .push(key(&owed.what, *action));
    }
    let session = owed.session.to_string();
    let cwd: Option<String> = shared
        .db()
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [&session],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(cwd) = cwd else {
        return Ok(());
    };
    let name = std::path::Path::new(&cwd)
        .file_name()
        .map_or_else(|| session.clone(), |n| n.to_string_lossy().into_owned());
    // An interrupt tells the sender nothing, so nothing is recorded either:
    // it doesn't restart [`WORK_WAIT`].
    let Some(text) = text(&owed.what, &name, &session[..10.min(session.len())]) else {
        return Ok(());
    };
    // One recipient's failure doesn't keep the others from their reports.
    let mut failed = Ok(());
    for (to, keys) in senders {
        if let Err(e) = send_one(shared, owed.session, to, &keys, &text) {
            failed = Err(e);
        }
    }
    failed
}

/// Records `keys` reported to `to` and queues `text` for it, unless every
/// key was reported already.
fn send_one(
    shared: &Arc<Shared>,
    session: SessionId,
    to: SessionId,
    keys: &[String],
    text: &str,
) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let to_id = to.to_string();
    // Read first: the session's actor answers, which mustn't wait on the
    // transaction below.
    // A failure here records nothing, so that a later send is still owed.
    let live = (shared.engine().live(&to_id)).map_err(|e| format!("cannot report to {to}: {e}"))?;
    let now = crate::now_ms();
    let queued = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let mut fresh = false;
        for key in keys {
            fresh |= tx
                .execute(
                    "INSERT OR IGNORE INTO reports (key, session_id, at_ms) VALUES (?1, ?2, ?3)",
                    params![key, session.to_string(), now],
                )
                .map_err(sql)?
                > 0;
        }
        if !fresh {
            return Ok(());
        }
        let source = PromptSource::Chasm {
            reason: ChasmSource::Report { session },
        };
        let queued = crate::command::queue_system_prompt(
            &tx,
            &shared.settings.config(),
            &shared.paths,
            &live,
            now,
            crate::command::SystemPrompt {
                session: to,
                action_id: ActionId(ulid::Ulid::generate()),
                text,
                source: &source,
                mode: SendMode::Steer,
            },
        )
        .map_err(sql)?;
        if let Err(reason) = &queued {
            // Archived, stopping or unable to run: the report is dropped,
            // as the user's prompt would be refused.
            eprintln!("chasmd: session {session}: not reported to {to}: {reason:?}");
        }
        tx.commit().map_err(sql)?;
        queued.is_ok()
    };
    if queued {
        eprintln!("chasmd: session {session}: reported to {to}");
        shared.poke(&to_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_model::{Item, ItemId, ItemStatus, OpenRequest, RequestId, RunSeq};

    use super::*;

    const ME: &str = "01M9JANFQKREJR4NTC1E4RA3QT";
    const BOSS: &str = "01M9JABEMG9Y039PAYAPSHKQ57";
    const NOW: i64 = 10_000_000;

    fn turn(n: u32) -> TurnId {
        TurnId { run: RunSeq(1), n }
    }

    fn action(n: u8) -> ActionId {
        format!("01JF00000000000000000000{n:02}").parse().unwrap()
    }

    fn prompt(n: u8, t: u32, at_ms: i64, source: Option<PromptSource>) -> Item {
        Item {
            id: ItemId::for_action(action(n)),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(t)),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::UserMessage {
                text: format!("prompt {n}"),
                action: Some(action(n)),
                attachments: Vec::new(),
                source,
                steers: None,
            },
        }
    }

    fn reply(t: u32, at_ms: i64, text: &str) -> Item {
        Item {
            id: ItemId::user(&format!("a{t}-{at_ms}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(t)),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::AssistantText {
                text: text.into(),
                resume_at: None,
            },
        }
    }

    fn boss() -> Option<PromptSource> {
        Some(PromptSource::Agent {
            session: BOSS.parse().unwrap(),
            no_report: false,
        })
    }

    fn ended(t: u32, at_ms: i64, outcome: TurnOutcome) -> LiveState {
        LiveState {
            last_turn: Some(turn(t)),
            last_turn_end: Some(TurnEnd {
                turn: turn(t),
                outcome,
                since_ms: at_ms - 100,
                at_ms,
            }),
            ..LiveState::default()
        }
    }

    fn me() -> SessionId {
        ME.parse().unwrap()
    }

    fn reports(live: &LiveState, first: u32, items: &[Item]) -> Vec<Owed> {
        let mut group = Turn::default();
        group.start(turn(first));
        for (n, item) in items.iter().enumerate() {
            group.record(&ItemChange::Upsert {
                seq: ItemSeq(n as u64),
                item: item.clone(),
            });
        }
        owed(me(), live, &group, Recorded::default(), NOW, 0, false)
    }

    #[test]
    fn codex_steers_share_a_report_across_checkpoints_but_new_turns_do_not() {
        use crate::projector::Projector;
        use chasm_model::{CanonicalEvent, Harness, RunEvidence};

        let driver = crate::harness::driver(Harness::Codex);
        let mut p = Projector::new(driver);
        p.begin_run(RunSeq(1));
        let input = |n, method: &str| {
            serde_json::json!({
                "id": n, "method": method, "params": {"clientUserMessageId": action(n)}
            })
            .to_string()
        };
        let send = |p: &mut Projector, n: u8, method: &str, from: Option<PromptSource>| {
            p.input(
                n.into(),
                input(n, method).as_bytes(),
                NOW,
                n.into(),
                &mut |event, _| {
                    if let CanonicalEvent::ItemCompleted { item } = event
                        && let ItemBody::UserMessage { source, .. } = &mut item.body
                    {
                        *source = from.clone();
                    }
                },
            );
        };
        let finish = |p: &mut Projector| {
            let line = br#"{"method":"turn/completed","params":{"turn":{"status":"completed"}}}"#;
            p.line(p.cursor().offset, line, NOW, None, &mut |_, _| {});
            owed(
                me(),
                p.live(),
                p.report(),
                Recorded::default(),
                NOW,
                0,
                false,
            )
        };
        send(&mut p, 1, "turn/start", boss());
        send(&mut p, 2, "turn/steer", None);
        p = Projector::restore(driver, &p.checkpoint(), |_| Ok(Vec::new())).unwrap();
        for (n, method) in [(1, "turn/start"), (2, "turn/steer")] {
            p.warm(RunEvidence::In {
                req_id: n.into(),
                bytes: input(n, method).as_bytes(),
                at_ms: NOW,
            });
        }
        let other = "01JF0000000000000000000000".parse().unwrap();
        send(
            &mut p,
            3,
            "turn/steer",
            Some(PromptSource::Agent {
                session: other,
                no_report: false,
            }),
        );
        send(
            &mut p,
            4,
            "turn/steer",
            Some(PromptSource::Chasm {
                reason: ChasmSource::Report { session: other },
            }),
        );
        let reports = finish(&mut p);
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].prompts,
            [(action(1), BOSS.parse().unwrap()), (action(3), other)]
        );
        let restored = Projector::restore(driver, &p.checkpoint(), |_| Ok(Vec::new())).unwrap();
        assert_eq!(
            owed(
                me(),
                restored.live(),
                restored.report(),
                Recorded::default(),
                NOW,
                0,
                false
            ),
            reports
        );

        send(&mut p, 5, "turn/start", None);
        assert!(finish(&mut p).is_empty());
        send(&mut p, 6, "turn/start", boss());
        p.begin_run(RunSeq(2));
        send(&mut p, 7, "turn/start", None);
        assert!(finish(&mut p).is_empty());
    }

    /// A turn only the user prompted, or one long since ended, owes
    /// nothing.
    #[test]
    fn nothing_is_owed_for_the_user_s_turn_or_an_old_one() {
        let at = NOW - 1000;
        let items = [prompt(1, 1, at - 10, None), reply(1, at - 5, "hi")];
        let live = ended(1, at, TurnOutcome::Completed {});
        assert!(reports(&live, 1, &items).is_empty());
        let items = [prompt(1, 1, 5, boss())];
        let live = ended(1, 10, TurnOutcome::Completed {});
        assert!(reports(&live, 1, &items).is_empty());
    }

    #[test]
    fn a_prompt_sent_without_a_report_is_owed_nothing() {
        let quiet = Some(PromptSource::Agent {
            session: BOSS.parse().unwrap(),
            no_report: true,
        });
        let live = ended(1, NOW, TurnOutcome::Completed {});
        let items = [
            prompt(1, 1, NOW - 10, quiet.clone()),
            reply(1, NOW - 5, "ok"),
        ];
        assert!(reports(&live, 1, &items).is_empty());
        let items = [
            prompt(1, 1, NOW - 10, quiet),
            prompt(2, 1, NOW - 9, boss()),
            reply(1, NOW - 5, "ok"),
        ];
        let owed = reports(&live, 1, &items);
        assert_eq!(owed.len(), 1);
    }

    #[test]
    fn a_long_turn_keeps_its_agent_prompts_and_last_main_reply() {
        let live = ended(3, NOW, TurnOutcome::Completed {});
        let mut items = vec![
            prompt(1, 1, NOW - 10, boss()),
            prompt(2, 2, NOW - 9, boss()),
            reply(2, NOW - 8, "  done  "),
            prompt(
                3,
                3,
                NOW - 7,
                Some(PromptSource::Chasm {
                    reason: ChasmSource::Report { session: me() },
                }),
            ),
        ];
        items.extend((0..600).map(|i| reply(3, NOW - 600 + i, "   ")));
        let mut child = reply(3, NOW - 1, "child");
        child.scope = ScopeId::Agent {
            task: chasm_model::TaskId("other".into()),
        };
        items.push(child);
        let owed = reports(&live, 1, &items);
        assert_eq!(owed.len(), 1);
        let from = BOSS.parse().unwrap();
        assert_eq!(owed[0].prompts, [(action(1), from), (action(2), from)]);
        assert_eq!(
            owed[0].what,
            What::Ended {
                turn: turn(3),
                outcome: TurnOutcome::Completed {},
                reply: Some("done".into()),
            }
        );
    }

    /// A turn that waits on the user owes a report of the request.
    #[test]
    fn a_turn_waiting_on_the_user_owes_a_report_of_each_request() {
        let mut live = LiveState {
            turn: TurnState::Running {
                turn: turn(3),
                cause: chasm_model::TurnCause::Steer {
                    action: Some(action(3)),
                },
                since_ms: NOW - 2000,
                work: chasm_model::WorkClock::start(0),
            },
            ..LiveState::default()
        };
        live.open_requests.push(OpenRequest {
            id: RequestId {
                run: RunSeq(1),
                provider: "r1".into(),
            },
            req: Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                item: None,
                always: None,
                options: None,
                subagent: None,
                flagged: None,
            },
            opened_ms: NOW,
        });
        let mut items = vec![
            prompt(1, 1, NOW - 3000, boss()),
            prompt(2, 2, NOW - 2000, boss()),
        ];
        items.extend((0..600).map(|i| reply(2, NOW - 1900 + i, "working")));
        items.push(prompt(3, 3, NOW - 1000, boss()));
        let owed = reports(&live, 2, &items);
        assert_eq!(owed.len(), 1, "{owed:?}");
        let boss: SessionId = BOSS.parse().unwrap();
        assert_eq!(owed[0].prompts, [(action(2), boss), (action(3), boss)]);
        assert_eq!(
            text(&owed[0].what, "scene", "01M9JANFQK").unwrap(),
            "[Agent scene is waiting for the user, sent through chasm.]\n\n\
             It waits on approval to run Bash. The user sees this in that agent's chat and \
             can answer there. Don't ask them again, or answer for them unless they \
             told you to. Look with: chasm agent read 01M9JANFQK"
        );
        let question = What::Waits {
            request: "1:r2".into(),
            asks: "an answer: Which one?".into(),
        };
        let text = text(&question, "scene", "01M9JANFQK").unwrap();
        assert!(
            text.contains("an answer: Which one? The user sees"),
            "{text}"
        );
    }

    fn task(id: &str, kind: TaskKind, backgrounded: bool) -> TaskState {
        TaskState {
            backgrounded,
            ..TaskState::started(chasm_model::TaskId(id.into()), kind, id)
        }
    }

    /// The report of a turn that ended with work running that wakes the
    /// agent is held; and for a turn the work may yet follow, briefly.
    #[test]
    fn a_turn_left_with_work_that_wakes_the_agent_is_held() {
        let items = [prompt(1, 1, NOW - 10, boss()), reply(1, NOW - 5, "later")];
        let mut live = ended(1, NOW, TurnOutcome::Completed {});
        live.run = RunState::Running { run: RunSeq(1) };
        let wake = |live: &LiveState, wakes: bool| {
            let mut group = Turn::default();
            group.start(turn(1));
            for (n, item) in items.iter().enumerate() {
                group.record(&ItemChange::Upsert {
                    seq: ItemSeq(n as u64),
                    item: item.clone(),
                });
            }
            let owed = owed(me(), live, &group, Recorded::default(), NOW, 0, wakes);
            assert_eq!(owed.len(), 1);
            owed[0].wake
        };
        let held = Wake::Pending {
            until_ms: NOW + WORK_WAIT.as_millis() as i64,
        };
        assert_eq!(wake(&live, true), Wake::Maybe);
        assert_eq!(wake(&live, false), Wake::No);

        // A foreground subagent and a subagent's own command don't wake it.
        live.tasks.push(task("fg", TaskKind::Subagent, false));
        live.tasks.push(TaskState {
            parent: Some(chasm_model::TaskId("fg".into())),
            ..task("nested", TaskKind::Bash, true)
        });
        assert_eq!(wake(&live, true), Wake::Maybe);

        live.tasks.push(task("cmd", TaskKind::Bash, true));
        assert_eq!(wake(&live, true), held);
        live.tasks.push(task("sub", TaskKind::Subagent, true));
        assert_eq!(wake(&live, true), held);
        assert_eq!(wake(&live, false), Wake::No);
        live.tasks.last_mut().unwrap().status = TaskStatus::Completed;
        assert_eq!(wake(&live, true), held);

        // A failed turn, or one whose run ended, is reported at once.
        let mut failed = live.clone();
        failed.last_turn_end.as_mut().unwrap().outcome = TurnOutcome::Error {
            message: "boom".into(),
        };
        assert_eq!(wake(&failed, true), Wake::No);
        live.run = RunState::Ended {
            run: RunSeq(1),
            outcome: chasm_model::RunOutcome::Exited {
                status: Some(0),
                signal: None,
            },
            at_ms: NOW,
            cut_turn: None,
            cut_tasks: false,
        };
        assert_eq!(wake(&live, true), Wake::No);
    }

    /// A turn whose report waited on work long past [`RECENT`] is still
    /// reported if its agent was active since.
    #[test]
    fn a_turn_is_recent_while_its_agent_is_active() {
        let at = NOW - 2 * RECENT.as_millis() as i64;
        let live = ended(1, at, TurnOutcome::Completed {});
        let mut group = Turn::default();
        group.start(turn(1));
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(0),
            item: prompt(1, 1, at - 10, boss()),
        });
        assert!(owed(me(), &live, &group, Recorded::default(), NOW, at, true).is_empty());
        assert_eq!(
            owed(
                me(),
                &live,
                &group,
                Recorded::default(),
                NOW,
                NOW - 1000,
                true
            )
            .len(),
            1
        );
    }

    const MINUTE: i64 = 60_000;

    /// A Claude worker whose frames come at given minutes, and what its
    /// reports thread would send.
    struct Worker {
        p: crate::projector::Projector,
        lines: Vec<(u64, i64, String)>,
        held: Held,
        /// The turn ends sent, each with the minute, as `reports` has them.
        sent: Vec<(i64, u32)>,
    }

    impl Worker {
        fn new() -> Self {
            let driver = crate::harness::driver(chasm_model::Harness::Claude);
            let mut p = crate::projector::Projector::new(driver);
            p.begin_run(RunSeq(1));
            let mut worker = Self {
                p,
                lines: Vec::new(),
                held: Held::default(),
                sent: Vec::new(),
            };
            worker.frame(
                0,
                serde_json::json!({"type": "system", "subtype": "init", "model": "m"}),
            );
            worker
        }

        fn frame(&mut self, at: i64, frame: serde_json::Value) {
            self.frame_from(at, frame, None);
        }

        fn frame_from(&mut self, at: i64, frame: serde_json::Value, from: Option<PromptSource>) {
            let line = format!("{frame}\n");
            let offset = self.p.cursor().offset;
            let n = self.lines.len() as u8;
            self.p.line(
                offset,
                line.as_bytes(),
                at * MINUTE,
                None,
                &mut |event, _| {
                    if let chasm_model::CanonicalEvent::ItemCompleted { item } = event
                        && let ItemBody::UserMessage {
                            source, action: a, ..
                        } = &mut item.body
                    {
                        *source = from.clone();
                        *a = Some(action(n));
                    }
                },
            );
            self.lines.push((offset, at * MINUTE, line));
        }

        /// A turn's prompt.
        fn prompt(&mut self, at: i64, from: Option<PromptSource>) {
            let uuid = format!("00000000-0000-4000-8000-{:012}", self.lines.len());
            let frame = serde_json::json!({"type": "user", "isReplay": true, "uuid": uuid,
                "message": {"role": "user", "content": "go"}});
            self.frame_from(at, frame, from);
            self.look(at);
        }

        /// Starts background command `task`.
        fn starts(&mut self, at: i64, task: &str) {
            self.frame(
                at,
                serde_json::json!({"type": "system", "subtype": "task_started",
                    "task_id": task, "tool_use_id": format!("toolu_{task}"),
                    "task_type": "local_bash", "description": task, "is_backgrounded": true}),
            );
        }

        /// `task` ends as `status`.
        fn ends(&mut self, at: i64, task: &str, status: &str) {
            self.frame(
                at,
                serde_json::json!({"type": "system", "subtype": "task_notification",
                    "task_id": task, "status": status}),
            );
            self.look(at);
        }

        /// The agent writes `text`, in a turn of its own if none is open.
        fn says(&mut self, at: i64, text: &str) {
            let id = format!("msg_{}", self.lines.len());
            self.frame(
                at,
                serde_json::json!({"type": "assistant", "parent_tool_use_id": null,
                    "message": {"id": id, "content": [{"type": "text", "text": text}]}}),
            );
            self.look(at);
        }

        fn turn_ends(&mut self, at: i64) {
            self.frame(
                at,
                serde_json::json!({"type": "result", "subtype": "success", "is_error": false,
                    "terminal_reason": "completed"}),
            );
            self.look(at);
        }

        fn owed(&self, at: i64) -> Vec<Owed> {
            let recorded = Recorded {
                user_answered: false,
                heard_ms: (self.p.report().held_ms)
                    .and_then(|_| self.sent.last().map(|(at, _)| at * MINUTE)),
            };
            let active_ms = self.p.last_activity_ms();
            let (live, turn) = (self.p.live(), self.p.report());
            owed(me(), live, turn, recorded, at * MINUTE, active_ms, true)
        }

        /// The actor offers what it owes.
        fn look(&mut self, at: i64) {
            self.passes(at);
            let owed = self.owed(at);
            let out = self.held.offer(
                Due {
                    session: me(),
                    owed,
                },
                at * MINUTE,
            );
            self.send(at, out);
        }

        /// Time passes up to `at`.
        fn passes(&mut self, at: i64) {
            while let Some(until) = self.held.next().filter(|until| *until <= at * MINUTE) {
                let out = self.held.expired(until);
                self.send(until / MINUTE, out);
            }
        }

        fn send(&mut self, at: i64, out: Vec<Owed>) {
            for owed in out {
                let What::Ended { turn, .. } = owed.what else {
                    panic!("a request");
                };
                assert_eq!(owed.prompts.len(), 1);
                if !self.sent.iter().any(|(_, n)| *n == turn.n) {
                    self.sent.push((at, turn.n));
                }
            }
        }

        /// chasmd restarts from its checkpoint.
        fn restart(&mut self, at: i64) {
            let driver = crate::harness::driver(chasm_model::Harness::Claude);
            let json = self.p.checkpoint();
            let restore = crate::projector::Projector::restore;
            self.p = restore(driver, &json, |_| Ok(Vec::new())).unwrap();
            for (offset, at_ms, line) in &self.lines {
                self.p.warm(chasm_model::RunEvidence::Out {
                    offset: *offset,
                    line: line.as_bytes(),
                    at_ms: *at_ms,
                });
            }
            self.held = Held::default();
            self.look(at);
        }

        /// Prompted by the boss, leaves command `a` running at minute 0.
        fn left_working() -> Self {
            let mut worker = Self::new();
            worker.prompt(0, boss());
            worker.starts(0, "a");
            worker.says(0, "It runs.");
            worker.turn_ends(0);
            worker
        }
    }

    #[test]
    fn work_that_ends_within_the_hour_is_reported_once_from_the_last_turn() {
        let mut worker = Worker::left_working();
        worker.ends(50, "a", "completed");
        worker.says(50, "Done.");
        assert_eq!(worker.sent, []);
        worker.turn_ends(51);
        worker.passes(500);
        assert_eq!(worker.sent, [(51, 2)]);
        assert_eq!(worker.p.report().reply(), Some("Done."));
    }

    /// Work that outlasts the hour is reported then, and its outcome when
    /// it ends.
    #[test]
    fn work_that_outlasts_the_hour_is_reported_at_the_hour() {
        let mut worker = Worker::left_working();
        worker.passes(59);
        assert_eq!(worker.sent, []);
        worker.passes(100);
        assert_eq!(worker.sent, [(60, 1)]);
        worker.ends(110, "a", "completed");
        worker.says(110, "Done.");
        worker.turn_ends(111);
        assert_eq!(worker.sent, [(60, 1), (111, 2)]);
    }

    /// A worker that serves again each time Claude stops its server at the
    /// time limit is reported hourly, counted over its turns and from the
    /// report before.
    #[test]
    fn a_chain_of_woken_turns_is_reported_hourly() {
        let mut worker = Worker::left_working();
        for (n, at) in [25, 50, 75, 100, 125].into_iter().enumerate() {
            let (old, new) = if n % 2 == 0 { ("a", "b") } else { ("b", "a") };
            worker.ends(at, old, "stopped");
            worker.says(at, "Serving again.");
            worker.starts(at, new);
            worker.turn_ends(at);
        }
        worker.passes(130);
        assert_eq!(worker.sent, [(60, 3), (120, 5)]);
    }

    #[test]
    fn the_hour_survives_a_restart() {
        // Its agent quiet for longer than RECENT, and a turn since.
        let mut worker = Worker::left_working();
        worker.ends(25, "a", "completed");
        worker.starts(25, "b");
        worker.says(25, "One more.");
        worker.turn_ends(25);
        worker.restart(45);
        worker.passes(59);
        assert_eq!(worker.sent, []);
        worker.passes(60);
        assert_eq!(worker.sent, [(60, 2)]);

        // Down as the hour passed: reported once it is back, unless that
        // is long since.
        let mut worker = Worker::left_working();
        worker.restart(65);
        assert_eq!(worker.sent, [(65, 1)]);
        let mut worker = Worker::left_working();
        worker.restart(75);
        assert_eq!(worker.sent, []);
    }

    /// A checkpoint without the hour's start counts from the latest end.
    #[test]
    fn a_checkpoint_of_the_previous_release_opens() {
        let mut worker = Worker::left_working();
        let mut json: serde_json::Value = serde_json::from_str(&worker.p.checkpoint()).unwrap();
        let report = json["report"].as_object_mut().unwrap();
        assert!(report.remove("held_ms").is_some());
        let driver = crate::harness::driver(chasm_model::Harness::Claude);
        let restore = crate::projector::Projector::restore;
        worker.p = restore(driver, &json.to_string(), |_| Ok(Vec::new())).unwrap();
        worker.restart(30);
        worker.passes(60);
        assert_eq!(worker.sent, [(60, 1)]);
    }

    /// The user's prompt to a worker whose report is held doesn't lose the
    /// report; one after the work ended is the user's alone.
    #[test]
    fn a_prompt_while_a_report_is_held_takes_it_over() {
        let mut worker = Worker::left_working();
        worker.prompt(20, None);
        worker.says(20, "Still building.");
        worker.turn_ends(21);
        worker.passes(59);
        assert_eq!(worker.sent, []);
        worker.passes(60);
        assert_eq!(worker.sent, [(60, 2)]);
        worker.ends(70, "a", "completed");
        worker.says(70, "Built.");
        worker.turn_ends(71);
        assert_eq!(worker.sent, [(60, 2), (71, 3)]);
        worker.prompt(80, None);
        worker.says(80, "You're welcome.");
        worker.turn_ends(81);
        worker.passes(500);
        assert_eq!(worker.sent, [(60, 2), (71, 3)]);
    }

    fn due(wake: Wake, n: u32) -> Due {
        Due {
            session: me(),
            owed: vec![Owed {
                session: me(),
                what: What::Ended {
                    turn: turn(n),
                    outcome: TurnOutcome::Completed {},
                    reply: Some(format!("turn {n}")),
                },
                prompts: vec![(action(1), BOSS.parse().unwrap())],
                wake,
            }],
        }
    }

    #[test]
    fn a_held_report_gives_way_to_the_turn_the_work_starts() {
        let mut held = Held::default();
        let pending = Wake::Pending {
            until_ms: NOW + 1000,
        };
        assert!(held.offer(due(pending, 1), NOW).is_empty());
        assert_eq!(held.next(), Some(NOW + 1000));
        // The woken turn runs: nothing is owed, and the held report goes.
        let running = Due {
            session: me(),
            owed: Vec::new(),
        };
        assert!(held.offer(running, NOW + 10).is_empty());
        assert_eq!(held.next(), None);
        // Its end, with nothing left to wake the agent, goes out at once.
        assert_eq!(
            held.offer(due(Wake::Maybe, 2), NOW + 20),
            due(Wake::Maybe, 2).owed
        );
        assert_eq!(
            held.offer(due(Wake::No, 3), NOW + 30),
            due(Wake::No, 3).owed
        );
    }

    #[test]
    fn a_held_report_goes_out_when_no_turn_follows_the_work() {
        let mut held = Held::default();
        let pending = Wake::Pending {
            until_ms: NOW + 1000,
        };
        assert!(held.offer(due(pending, 1), NOW).is_empty());
        // The work ended: the turn it starts has a grace to come.
        let grace = WAKE_GRACE.as_millis() as i64;
        assert!(held.offer(due(Wake::Maybe, 1), NOW + 500).is_empty());
        assert_eq!(held.next(), Some(NOW + 500 + grace));
        // Offered again meanwhile, it keeps its time.
        assert!(held.offer(due(Wake::Maybe, 1), NOW + 600).is_empty());
        assert_eq!(held.next(), Some(NOW + 500 + grace));
        assert!(held.expired(NOW + 499 + grace).is_empty());
        let out = held.expired(NOW + 500 + grace);
        assert_eq!(out, due(Wake::Maybe, 1).owed);
        assert_eq!(held.next(), None);
    }

    #[test]
    fn a_held_report_goes_out_when_the_work_outlasts_its_wait() {
        let mut held = Held::default();
        let pending = Wake::Pending {
            until_ms: NOW + 1000,
        };
        assert!(held.offer(due(pending, 1), NOW).is_empty());
        assert!(held.expired(NOW + 999).is_empty());
        assert_eq!(held.expired(NOW + 1000), due(pending, 1).owed);
        // Past its wait already, it isn't held at all.
        assert_eq!(
            held.offer(due(pending, 1), NOW + 1000),
            due(pending, 1).owed
        );
    }

    /// Each turn end is its own report, so the end of a turn a task woke
    /// is reported even if the one before it was.
    #[test]
    fn each_ended_turn_reports_under_a_key_of_its_own() {
        let end = |n| What::Ended {
            turn: turn(n),
            outcome: TurnOutcome::Completed {},
            reply: None,
        };
        assert_ne!(key(&end(1), action(1)), key(&end(2), action(1)));
    }

    #[test]
    fn a_report_carries_the_reply_cut_short_and_none_for_an_interrupt() {
        let done = |reply: &str| What::Ended {
            turn: turn(1),
            outcome: TurnOutcome::Completed {},
            reply: Some(reply.into()),
        };
        assert_eq!(
            text(&done("RESULT: success"), "scene", "01M9").unwrap(),
            "[Agent scene finished its turn, sent through chasm.]\n\nRESULT: success"
        );
        let long = text(&done(&"é".repeat(MAX_REPLY)), "scene", "01M9").unwrap();
        assert!(long.ends_with("(cut short; the rest: chasm agent read 01M9)"));
        assert!(long.len() < MAX_REPLY + 200);
        let interrupted = What::Ended {
            turn: turn(1),
            outcome: TurnOutcome::Interrupted {},
            reply: None,
        };
        assert_eq!(text(&interrupted, "scene", "01M9"), None);
    }

    fn pending(subjects: &[&str], reply: Option<&str>) -> Pending {
        Pending {
            action: action(1),
            worker: me(),
            parent: BOSS.parse().unwrap(),
            name: "kid".into(),
            merged: "kid merged into main at abc1234 (2 commits)".into(),
            subjects: subjects.iter().map(|s| (*s).to_owned()).collect(),
            reply: reply.map(str::to_owned),
            later: None,
            inside: true,
            ended: Vec::new(),
        }
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// One attempt: the reply before it is the report, and nothing came
    /// after it.
    #[test]
    fn a_merge_done_at_its_first_attempt_carries_the_reply_before_it() {
        let report = some("Fixed a; tests pass.");
        assert_eq!(
            carried(Some(report.clone()), report.clone()),
            (report.clone(), None)
        );
        // No attempt recorded, as for a merge asked for outside chasm's view.
        assert_eq!(carried(None, report.clone()), (report, None));
    }

    /// A failed attempt and the worker's words while it fixed it don't
    /// replace the report it wrote before the first attempt.
    #[test]
    fn a_merge_retried_carries_the_report_from_before_its_first_attempt() {
        let (report, later) = carried(
            Some(some("Fixed a; tests pass.")),
            some("Keeping main's text and adding mine."),
        );
        assert_eq!(report.as_deref(), Some("Fixed a; tests pass."));
        assert_eq!(
            later.as_deref(),
            Some("Keeping main's text and adding mine.")
        );
        let mut retried = pending(&["fix a"], report.as_deref());
        retried.later = later;
        assert!(merge_text(&retried, "worktree removed").ends_with(
            "Its last message before its first merge attempt:\n\nFixed a; tests pass.\n\n\
             Its last message, written after its first merge attempt and before \
             the merge was done:\n\n\
             Keeping main's text and adding mine."
        ));
    }

    /// With nothing written before its first attempt, the worker's later
    /// words are carried, labelled as later.
    #[test]
    fn a_merge_with_no_reply_before_its_first_attempt_carries_the_later_one() {
        let (report, later) = carried(Some(None), some("Resolved it."));
        assert_eq!(
            (report.as_deref(), later.as_deref()),
            (None, Some("Resolved it."))
        );
        let mut retried = pending(&[], None);
        retried.later = later;
        let text = merge_text(&retried, "worktree removed");
        assert!(text.ends_with(
            "; worktree removed.\n\n\
             Its last message, written after its first merge attempt and before \
             the merge was done:\n\nResolved it."
        ));
        assert!(!text.contains("last message before"));
        assert_eq!(carried(Some(None), None), (None, None));
    }

    /// The report keeps its room; the later message is cut, or left out,
    /// to fit.
    #[test]
    fn a_merge_report_cuts_the_later_message_first() {
        let read = "chasm agent read 01M9JANFQK";
        let mut both = pending(&[], Some(&"r".repeat(MAX_REPLY - 1000)));
        both.later = some(&"l".repeat(2000));
        let text = merge_text(&both, "worktree removed");
        assert!(text.contains(&"r".repeat(MAX_REPLY - 1000)));
        assert!(text.contains(&format!(
            "{}…\n\n(cut short; the rest: {read})",
            "l".repeat(1000)
        )));
        assert!(!text.contains(&"l".repeat(1001)));

        let mut full = pending(&[], Some(&"r".repeat(MAX_REPLY)));
        full.later = some("later words");
        let text = merge_text(&full, "worktree removed");
        assert!(text.contains(&"r".repeat(MAX_REPLY)));
        assert!(text.ends_with(&format!("(left out; read it with: {read})")));
        assert!(text.len() < MAX_REPLY + 500);
    }

    /// names the session that merged, as a worktree may have had several
    /// agents, and lists what landed with what the worker said of it.
    #[test]
    fn a_merge_report_names_its_agent_and_carries_commits_and_reply() {
        let both = pending(
            &["fix a", "test a"],
            Some("Fixed a; ran its test 30 times."),
        );
        assert_eq!(
            merge_text(&both, "worktree removed"),
            "[Agent kid (01M9JANFQK) merged its worktree, sent through chasm.]\n\n\
             kid merged into main at abc1234 (2 commits); worktree removed.\n\n\
             Commits:\n- fix a\n- test a\n\n\
             Its last message before the merge:\n\nFixed a; ran its test 30 times."
        );
        assert_eq!(
            merge_text(&pending(&[], None), "its worktree stays"),
            "[Agent kid (01M9JANFQK) merged its worktree, sent through chasm.]\n\n\
             kid merged into main at abc1234 (2 commits); its worktree stays."
        );
    }

    #[test]
    fn a_merge_report_bounds_its_commits_and_reply() {
        let subjects: Vec<_> = (0..MAX_SUBJECTS + 3).map(|n| format!("c{n}")).collect();
        let subjects: Vec<_> = subjects.iter().map(String::as_str).collect();
        let long = "é".repeat(MAX_REPLY);
        let text = merge_text(&pending(&subjects, Some(&long)), "worktree removed");
        assert!(text.contains(&format!("\n- c{}\n- and 3 more\n", MAX_SUBJECTS - 1)));
        assert!(!text.contains(&format!("- c{MAX_SUBJECTS}\n")));
        assert!(text.ends_with("(cut short; the rest: chasm agent read 01M9JANFQK)"));
        assert!(text.len() < MAX_REPLY + 500);
    }

    fn wake(reports: Vec<(ActionId, SessionId)>) -> Option<PromptSource> {
        Some(PromptSource::Chasm {
            reason: ChasmSource::Heartbeat {
                id: "h".into(),
                name: None,
                once: true,
                run: 1,
                reports,
            },
        })
    }

    /// The turn a wake-up's wake starts reports on the prompts the wake
    /// carries, and owes them on to a wake-up it arms; a wake that carries
    /// none, a heartbeat's or one armed in the user's turn, reports to
    /// nobody.
    #[test]
    fn a_wake_ups_turn_reports_on_the_prompts_its_wake_carries() {
        let carried = vec![(action(1), BOSS.parse().unwrap())];
        let live = ended(2, NOW - 1000, TurnOutcome::Completed {});
        let items = [
            prompt(2, 2, NOW - 3000, wake(carried.clone())),
            reply(2, NOW - 2000, "Screenshot done."),
        ];
        let owed = reports(&live, 2, &items);
        assert_eq!(owed.len(), 1);
        assert_eq!(owed[0].prompts, carried);
        assert_eq!(
            owed[0].what,
            What::Ended {
                turn: turn(2),
                outcome: TurnOutcome::Completed {},
                reply: Some("Screenshot done.".into()),
            }
        );
        let mut group = Turn::default();
        group.start(turn(2));
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(0),
            item: items[0].clone(),
        });
        assert_eq!(group.owes(me()), carried);
        assert!(reports(&live, 2, &[prompt(2, 2, NOW - 3000, wake(Vec::new()))]).is_empty());
    }

    /// A report waits on a wake-up its turn armed that carries its prompts
    /// and is due soon, until a grace after it is due or, overdue, after
    /// now; the turn the wake starts takes it over. One due later, one
    /// that carries less than the report is on, or a failed turn's, goes
    /// out at once.
    #[test]
    fn a_report_waits_for_a_near_wake_up_its_turn_armed() {
        use crate::schedule::WakeUp;
        let live = ended(1, NOW, TurnOutcome::Completed {});
        let owed = reports(&live, 1, &[prompt(1, 1, NOW - 1000, boss())]);
        let carried = vec![(action(1), BOSS.parse().unwrap())];
        let wake_up = |due_ms, reports: &Vec<_>| WakeUp {
            due_ms,
            reports: reports.clone(),
        };
        let held = |live: &LiveState, owed: &[Owed], wake_ups: &[WakeUp], now: i64| {
            let mut owed = owed.to_vec();
            hold_for_wake_up(&mut owed, live, wake_ups, now);
            owed[0].wake
        };
        let grace = WAKE_GRACE.as_millis() as i64;
        let near = NOW + 120_000;
        let until_ms = near + grace;
        let soon = [wake_up(near, &carried)];
        assert_eq!(held(&live, &owed, &soon, NOW), Wake::Pending { until_ms });
        // Overdue as the turn ends, or once chasmd looks again.
        let overdue = [wake_up(NOW - 60_000, &carried)];
        assert_eq!(
            held(&live, &owed, &overdue, NOW + 5000),
            Wake::Pending {
                until_ms: NOW + 5000 + grace
            }
        );
        let far = NOW + WAKE_UP_WAIT.as_millis() as i64 + 1;
        assert_eq!(held(&live, &owed, &[wake_up(far, &carried)], NOW), Wake::No);
        assert_eq!(
            held(&live, &owed, &[wake_up(near, &Vec::new())], NOW),
            Wake::No
        );
        // A prompt steered in after the wake-up was armed: it carries less.
        let steered = reports(
            &live,
            1,
            &[
                prompt(1, 1, NOW - 1000, boss()),
                prompt(2, 1, NOW - 500, boss()),
            ],
        );
        assert_eq!(held(&live, &steered, &soon, NOW), Wake::No);
        let failed = ended(
            1,
            NOW,
            TurnOutcome::Error {
                message: "boom".into(),
            },
        );
        let failed_owed = reports(&failed, 1, &[prompt(1, 1, NOW - 1000, boss())]);
        assert_eq!(held(&failed, &failed_owed, &soon, NOW), Wake::No);

        let mut owed = owed;
        hold_for_wake_up(&mut owed, &live, &soon, NOW);
        let mut reports = Held::default();
        assert!(
            reports
                .offer(
                    Due {
                        session: me(),
                        owed
                    },
                    NOW
                )
                .is_empty()
        );
        assert_eq!(reports.next(), Some(until_ms));
        // The wake's turn runs: nothing is owed until it ends.
        let due = Due {
            session: me(),
            owed: Vec::new(),
        };
        assert!(reports.offer(due, NOW + 1).is_empty());
        assert_eq!(reports.next(), None);
    }

    /// A turn a usage limit failed says when the limit resets, while that
    /// is ahead.
    #[test]
    fn a_failure_by_a_limit_says_when_it_resets() {
        let run = chasm_model::RunSeq(1);
        let turn = TurnId { run, n: 1 };
        let failed = TurnOutcome::Error {
            message: "limit".into(),
        };
        let live = LiveState {
            run: RunState::Running { run },
            last_turn: Some(turn),
            last_turn_end: Some(chasm_model::TurnEnd {
                turn,
                outcome: failed.clone(),
                since_ms: 1,
                at_ms: 3,
            }),
            rate_limit_rejection: Some(chasm_model::RateLimitEpisode {
                run,
                offset: 1,
                since_ms: 2,
                resets_at_ms: Some(NOW + 1),
            }),
            ..LiveState::default()
        };
        let TurnOutcome::Error { message } = with_reset(&live, &failed, NOW) else {
            panic!("another outcome");
        };
        let reset = crate::schedule::local(NOW + 1, NOW);
        assert_eq!(message, format!("limit\n\nThe usage limit resets {reset}."));
        assert_eq!(with_reset(&live, &failed, NOW + 1), failed);
    }
}
