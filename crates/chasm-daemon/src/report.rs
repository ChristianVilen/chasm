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
//! A wake-up's wake is chasm's prompt, and a turn it starts is the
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
//! Otherwise it goes out at once, and the wake's turn is reported too. A repeating wake-up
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
//! A completed turn that only agents prompted draws none of the user's
//! attention while its report is held, on its way or has arrived
//! ([`crate::finish`]): one the user prompted too ([`Turn::agents_only`]),
//! or whose report doesn't get through, does as any other.
//!
//! An agent that merged the worktree it works in has it removed once it is
//! done ([`crate::worktree::agent_done`]): when nothing more is held of its
//! session, right behind the report. A turn no other agent prompted is
//! offered and held all the same, on nobody's prompts, so that removal
//! waits for it too. A merge that keeps the worktree is reported to the
//! parent of the agent that asked for it as it lands ([`merged`]), with the
//! subjects of the commits merged. If the command that asked for a merge
//! went away as it landed, the agent is told so ahead of its next prompt
//! ([`landed`]).
//!
//! [`HarnessDriver::wakes_for_tasks`]: crate::harness::HarnessDriver::wakes_for_tasks
//! [`TurnCause::Task`]: chasm_model::TurnCause::Task

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::reducer::{ItemChange, ItemSeq};
use chasm_model::{
    ActionId, ChasmSource, ItemBody, LiveState, PendingQuestion, PromptSource, Request, RequestId,
    Resolution, RunState, ScopeId, SessionId, TaskKind, TaskState, TaskStatus, TurnEnd, TurnId,
    TurnOutcome, TurnState,
};
use chasm_protocol::{ActResult, Created, Rejection, SendMode};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::Shared;
use crate::finish::{Finish, Watch};
use crate::publish::out::Conn;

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

/// [`WAKE_GRACE`], or what a test shortens it to, in milliseconds.
pub(crate) fn wake_grace() -> i64 {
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
    /// Whether the user prompted it too, or a turn whose work it goes on
    /// with; `None` when that isn't known, for a turn that started before
    /// it was recorded.
    #[serde(default)]
    user: Option<bool>,
    /// The latest prompts of agents in turns that the user prompted too, or
    /// may have: a turn a wake-up carries one of them on to is the user's
    /// as well.
    #[serde(default)]
    shared: Vec<ActionId>,
}

/// How many prompts [`Turn::shared`] remembers.
const MAX_SHARED: usize = 64;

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
            user: Some(false),
            shared: std::mem::take(&mut self.shared),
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
            user: self.user,
            shared: std::mem::take(&mut self.shared),
            ..Self::default()
        };
    }

    /// Whether agents other than `session`'s, whose turn it is, prompted it
    /// and are owed a report of it, and the user surely didn't.
    pub fn agents_only(&self, session: SessionId) -> bool {
        self.user == Some(false) && self.prompts.iter().any(|(_, from)| *from != session)
    }

    /// Notes the prompts it shares with the user.
    fn share(&mut self) {
        if self.user == Some(false) {
            return;
        }
        for (action, _) in &self.prompts {
            if !self.shared.contains(action) {
                self.shared.push(*action);
            }
        }
        let over = self.shared.len().saturating_sub(MAX_SHARED);
        self.shared.drain(..over);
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
            } => {
                self.prompts.push((*action, *session));
                self.share();
            }
            ItemBody::UserMessage {
                text,
                action,
                source: None,
                ..
            } => {
                self.user = Some(true);
                self.share();
                if chasm_model::async_questions::replies(text).is_some()
                    && !self.answers.contains(action)
                {
                    self.answers.push(*action);
                }
            }
            ItemBody::UserMessage {
                source:
                    Some(PromptSource::Chasm {
                        reason: ChasmSource::Wakeup { reports, .. } | ChasmSource::Moved { reports },
                    }),
                ..
            } => {
                for prompt in reports {
                    if self.shared.contains(&prompt.0) {
                        self.user = Some(true);
                    }
                    if !self.prompts.contains(prompt) {
                        self.prompts.push(*prompt);
                    }
                }
                self.share();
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
    /// It is of a completed turn that only those agents prompted, which
    /// draws no attention if they get it ([`crate::finish`]).
    pub agents_only: bool,
}

impl Owed {
    /// The turn whose finish is those agents' to act on.
    pub fn quiet_turn(&self) -> Option<TurnId> {
        match &self.what {
            What::Ended { turn, .. } if self.agents_only => Some(*turn),
            _ => None,
        }
    }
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
    /// Turn `turn` ended: its outcome, the agent's last words in the
    /// turns it reports on, and any inline questions still unanswered.
    Ended {
        turn: TurnId,
        outcome: TurnOutcome,
        reply: Option<String>,
        unanswered: Vec<PendingQuestion>,
    },
    /// The turn waits on the user for a request: which, and what it asks.
    Waits { request: RequestId, asks: String },
    /// The agent asked a non-blocking inline question and keeps working.
    Asks { question: PendingQuestion },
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
    wake_ups: &[crate::schedule::ArmedWakeup],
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
#[cfg(test)]
pub(crate) fn owed(
    session: SessionId,
    live: &LiveState,
    turn: &Turn,
    recorded: Recorded,
    now_ms: i64,
    active_ms: i64,
    wakes: bool,
) -> Vec<Owed> {
    owed_with_obligations(
        session,
        live,
        &live.pending_questions,
        turn,
        recorded,
        now_ms,
        active_ms,
        wakes,
        &[],
    )
}

/// Like [`owed`], except `open_questions` accounts for in-flight replies and
/// prompts listed in `enrolled` (unsettled `report_obligations` of recorded
/// work) bypass the [`RECENT`] window so delayed reports survive outages
/// longer than ten minutes without waking previously completed local
/// sessions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn owed_with_obligations(
    session: SessionId,
    live: &LiveState,
    open_questions: &[PendingQuestion],
    turn: &Turn,
    recorded: Recorded,
    now_ms: i64,
    active_ms: i64,
    wakes: bool,
    enrolled: &[(ActionId, SessionId)],
) -> Vec<Owed> {
    if live.last_turn_end.is_none() && live.open_requests.is_empty() && open_questions.is_empty() {
        return Vec::new();
    }
    let prompts = turn.owes(session);
    let ended = live.last_turn_end.as_ref().map(|end| {
        let wake = wake(live, turn, end, recorded.heard_ms, wakes);
        let latest_ms = match wake {
            Wake::Pending { until_ms } => end.at_ms.max(active_ms).max(until_ms),
            Wake::No | Wake::Maybe => end.at_ms.max(active_ms),
        };
        (end, wake, latest_ms)
    });
    if let Some((end, wake, latest_ms)) = ended {
        let recent = now_ms.saturating_sub(latest_ms) < RECENT.as_millis() as i64;
        let report_prompts: Vec<_> = (prompts.iter())
            .filter(|p| recent || enrolled.contains(p))
            .copied()
            .collect();
        if recent || !report_prompts.is_empty() {
            return vec![Owed {
                session,
                what: What::Ended {
                    turn: end.turn,
                    outcome: with_reset(live, &end.outcome, now_ms),
                    reply: turn.reply.as_ref().map(|(_, text)| text.clone()),
                    unanswered: open_questions.to_vec(),
                },
                agents_only: end.outcome == (TurnOutcome::Completed {})
                    && turn.agents_only(session),
                prompts: report_prompts,
                wake,
            }];
        }
    }
    let mut owed = Vec::new();
    if matches!(live.turn, TurnState::Running { .. }) && !recorded.user_answered {
        for open in &live.open_requests {
            owed.push(Owed {
                session,
                what: What::Waits {
                    request: open.id.clone(),
                    asks: asks(&open.req),
                },
                prompts: prompts.clone(),
                wake: Wake::No,
                agents_only: false,
            });
        }
        for question in open_questions {
            owed.push(Owed {
                session,
                what: What::Asks {
                    question: question.clone(),
                },
                prompts: prompts.clone(),
                wake: Wake::No,
                agents_only: false,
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
/// Returns unsettled `(prompt_action_id, parent_session_id)` pairs enrolled in
/// `report_obligations` for `worker`.
pub(crate) fn open_turn_prompts(
    db: &rusqlite::Connection,
    worker: SessionId,
) -> Vec<(ActionId, SessionId)> {
    let Ok(mut stmt) = db.prepare_cached(
        "SELECT action_id, parent_session_id FROM report_obligations \
         WHERE worker_session_id = ?1 AND kind = 'turn' AND settled_at IS NULL \
           AND action_id IS NOT NULL",
    ) else {
        return Vec::new();
    };
    let rows = stmt.query_map([worker.to_string()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .filter_map(|(a, p)| Some((a.parse().ok()?, p.parse().ok()?)))
        .collect()
}

/// The ID of the obligation to report `worker`'s turn on the prompt `action`.
fn turn_obligation(worker: SessionId, action: ActionId) -> String {
    format!("turn:{worker}:{action}")
}

/// Enrolls a durable `kind = 'turn'` report obligation for a newly submitted
/// agent prompt of recorded work ([`crate::remote::recorded`]) inside the caller's prompt-insert transaction.
pub(crate) fn enroll_turn_obligation(
    tx: &rusqlite::Connection,
    worker: SessionId,
    sender: SessionId,
    action_id: ActionId,
    now_ms: i64,
) -> rusqlite::Result<()> {
    if !(crate::remote::recorded(tx, sender)? || crate::remote::recorded(tx, worker)?) {
        return Ok(());
    }
    let id = turn_obligation(worker, action_id);
    tx.execute(
        "INSERT OR IGNORE INTO report_obligations \
         (obligation_id, worker_session_id, parent_session_id, action_id, kind, \
          payload, settled_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, 'turn', NULL, NULL, ?5)",
        params![
            id,
            worker.to_string(),
            sender.to_string(),
            action_id.to_string(),
            now_ms,
        ],
    )?;
    Ok(())
}

/// Prunes settled `report_obligations` older than `cutoff`. Open obligations
/// are never pruned.
pub(crate) fn prune_obligations(tx: &rusqlite::Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        "DELETE FROM report_obligations WHERE settled_at IS NOT NULL AND settled_at < ?1",
        [cutoff],
    )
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
fn key(session: SessionId, what: &What, action: ActionId, to: SessionId) -> String {
    match what {
        What::Ended { turn, .. } => end_key(*turn, action),
        What::Waits { request, .. } => {
            format!("request:{}:{}:{action}", request.run.0, request.provider)
        }
        What::Asks { question } => async_question_key(session, &question.id, to),
    }
}

/// The key of the report of inline question `question_id` of `session` to `to`.
fn async_question_key(session: SessionId, question_id: &str, to: SessionId) -> String {
    format!("async_question:{session}:{question_id}:{to}")
}

/// The key of the report of the end of `turn` on the prompt `action`.
pub(crate) fn end_key(turn: TurnId, action: ActionId) -> String {
    format!("end:{action}:{}.{}", turn.run.0, turn.n)
}

/// Whether every prompt of agents `turn`, a turn of `session` that ended as
/// `end`, reports on was reported on already.
pub(crate) fn told(
    db: &rusqlite::Connection,
    session: SessionId,
    turn: &Turn,
    end: TurnId,
) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare_cached("SELECT EXISTS (SELECT 1 FROM reports WHERE key = ?1)")?;
    for (action, _) in turn.owes(session) {
        if !stmt.query_row([end_key(end, action)], |r| r.get(0))? {
            return Ok(false);
        }
    }
    Ok(true)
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
            unanswered,
            ..
        } => {
            let mut body = match reply {
                Some(reply) => cut(reply, &read),
                None if !unanswered.is_empty() => String::new(),
                None => format!("It said nothing. Look with: {read}"),
            };
            if !unanswered.is_empty() {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                append_unanswered(&mut body, unanswered, id, &read);
            }
            format!("[Agent {name} finished its turn, sent through chasm.]\n\n{body}")
        }
        What::Ended {
            outcome: TurnOutcome::Error { message },
            unanswered,
            ..
        } => {
            let mut body = format!("{message}\n\nLook with: {read}");
            if !unanswered.is_empty() {
                body.push_str("\n\n");
                append_unanswered(&mut body, unanswered, id, &read);
            }
            format!("[Agent {name}'s turn failed, sent through chasm.]\n\n{body}")
        }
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
        What::Asks { question } => {
            let mut body = String::new();
            format_question_block(&mut body, "  ", question);
            let hint = match question.options.is_empty() {
                true => format!("chasm agent answer {id} \"<answer>\""),
                false => format!("chasm agent answer {id} <choice>"),
            };
            format!(
                "[Agent {name} asked a question, sent through chasm.]\n\n\
                 It keeps working meanwhile:\n\n\
                 {body}\n\n\
                 Answer with: {hint} (add --request N if several are open). \
                 The user also sees this in that agent's chat and can answer there. \
                 Don't ask them again, or answer for them unless they told you to. \
                 Look with: {read}"
            )
        }
    })
}

fn format_question_block(out: &mut String, indent: &str, question: &PendingQuestion) {
    use std::fmt::Write as _;
    let title = if question.title.trim().is_empty() {
        "A question (no title)"
    } else {
        question.title.trim()
    };
    out.push_str(indent);
    out.push_str(title);
    for (i, option) in question.options.iter().enumerate() {
        let _ = write!(out, "\n{indent}{}) {option}", i + 1);
    }
}

fn append_unanswered(out: &mut String, unanswered: &[PendingQuestion], id: &str, read: &str) {
    use std::fmt::Write as _;
    match unanswered {
        [one] => {
            out.push_str("It still has an unanswered question (it will resume once answered):\n");
            format_question_block(out, "  ", one);
            let hint = match one.options.is_empty() {
                true => format!("chasm agent answer {id} \"<answer>\""),
                false => format!("chasm agent answer {id} <choice>"),
            };
            let _ = write!(out, "\n\nAnswer with: {hint}. Look with: {read}");
        }
        many => {
            let _ = writeln!(
                out,
                "It still has {} unanswered questions (it will resume once answered):",
                many.len()
            );
            for (i, q) in many.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                let title = if q.title.trim().is_empty() {
                    "A question (no title)"
                } else {
                    q.title.trim()
                };
                let _ = write!(out, "  {}. {title}", i + 1);
                for (o, option) in q.options.iter().enumerate() {
                    let _ = write!(out, "\n     {}) {option}", o + 1);
                }
            }
            let _ = write!(
                out,
                "\n\nAnswer with: chasm agent answer {id} <choice> --request N. Look with: {read}"
            );
        }
    }
}

/// `reply`, cut to [`MAX_REPLY`] bytes at a character boundary with a
/// pointer to the rest.
fn cut(reply: &str, read: &str) -> String {
    if reply.len() <= MAX_REPLY {
        return reply.to_owned();
    }
    let mut end = MAX_REPLY;
    while !reply.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…\n\n(cut short; the rest: {read})", &reply[..end])
}

/// The most commit subjects a merge's report lists.
pub const MAX_SUBJECTS: usize = 20;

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
/// meanwhile, leaves the agent a note ahead of its next prompt ([`crate::stop_job`]).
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
    if !conn.is_closed() {
        return;
    }
    let head = merge.head.unwrap_or_default();
    let text = landed_text(branch, into, head, *commits, merge.remove);
    let told = crate::stop_job::tell(&shared.db(), merge.worker, merge.action, &text);
    if let Err(e) = told {
        eprintln!(
            "chasmd: session {}: cannot note that its merge landed: {e}",
            merge.worker
        );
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

/// A merge of a worktree, to report.
pub(crate) struct Merge<'a> {
    pub action: ActionId,
    /// The worktree's.
    pub path: &'a Path,
    /// The agent that asked for it.
    pub from: Option<SessionId>,
    /// The worktree is removed once the agent is done.
    pub remove: bool,
    /// The target's commit after a merge done.
    pub head: Option<&'a str>,
    /// The subjects of the commits the target gained, oldest first.
    pub subjects: Vec<String>,
}

/// Reports `merge`, if `result` says it was done, to the parent of the
/// agent that asked for it, if it has one. One that removes the worktree is
/// only recorded as remote activity: the agent's turn reports it.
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
    let obligation = format!("merge:{action}");
    let payload = MergeObligation {
        name,
        merged,
        subjects,
    };
    let recorded = (|| -> rusqlite::Result<()> {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enroll_merge(
            &tx,
            &obligation,
            worker,
            parent,
            action,
            &payload,
            remove,
            &path.to_string_lossy(),
            crate::now_ms(),
        )?;
        tx.commit()
    })();
    if let Err(e) = recorded {
        eprintln!("chasmd: session {worker}: cannot record its merge: {e}");
    }
    if remove {
        return;
    }
    let text = payload.text(worker);
    let shared = shared.clone();
    // On a thread of its own, so the action's caller isn't kept waiting.
    let _ = thread::Builder::new()
        .name("chasmd-merge-report".into())
        .spawn(move || {
            let keys = [obligation];
            let source = ChasmSource::Report {
                session: worker,
                request: None,
            };
            if let Err(e) = send_one(
                &shared,
                worker,
                parent,
                &keys,
                &keys,
                &[],
                &text,
                None,
                source,
                None,
            ) {
                eprintln!("chasmd: session {worker}: cannot report its merge: {e}");
            }
        });
}

fn snapshot(shared: &Shared, session: SessionId) -> Option<crate::session::Snapshot> {
    shared.engine().snapshot(&session.to_string()).ok()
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

/// The report of a merge by `worker`, called `name`: what it did, `merged`,
/// and the `subjects` of its commits.
fn merge_text(worker: &str, name: &str, merged: &str, subjects: &[String]) -> String {
    let id = &worker[..10.min(worker.len())];
    let mut text = format!(
        "[Agent {name} ({id}) merged its worktree, sent through chasm.]\n\n\
         {merged}; its worktree stays."
    );
    if !subjects.is_empty() {
        text.push_str("\n\nCommits:");
        for subject in subjects.iter().take(MAX_SUBJECTS) {
            text.push_str("\n- ");
            text.push_str(subject);
        }
        if let Some(more) = subjects.len().checked_sub(MAX_SUBJECTS)
            && more > 0
        {
            text.push_str(&format!("\n- and {more} more"));
        }
    }
    text
}

/// Records inside `tx` that `worker` merged its worktree, when either
/// session's work is recorded ([`crate::remote::recorded`]): as activity, and as the obligation to report it.
/// A merge that `remove`s the worktree has no report of its own, as that of
/// the worker's turn tells of it.
#[allow(clippy::too_many_arguments)]
fn enroll_merge(
    tx: &rusqlite::Connection,
    obligation_id: &str,
    worker: SessionId,
    parent: SessionId,
    action: ActionId,
    payload: &MergeObligation,
    remove: bool,
    worktree: &str,
    now: i64,
) -> rusqlite::Result<()> {
    if !(crate::remote::recorded(tx, parent)? || crate::remote::recorded(tx, worker)?) {
        return Ok(());
    }
    if !remove {
        let payload = serde_json::to_string(payload)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        tx.execute(
            "INSERT OR IGNORE INTO report_obligations \
             (obligation_id, worker_session_id, parent_session_id, action_id, kind, \
              payload, settled_at, created_at) \
             VALUES (?1, ?2, ?3, ?4, 'merge', ?5, NULL, ?6)",
            params![
                obligation_id,
                worker.to_string(),
                parent.to_string(),
                action.to_string(),
                payload,
                now,
            ],
        )?;
    }
    crate::remote::record_activity(
        tx,
        crate::remote::Activity::Merged {
            cause: obligation_id,
            session: worker,
            parent,
            worktree,
            summary: &payload.merged,
            at_ms: now,
        },
    )?;
    Ok(())
}

/// What the report of a merge says, kept in `report_obligations.payload` so
/// that a chasmd restarted before it was sent still delivers it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct MergeObligation {
    name: String,
    merged: String,
    subjects: Vec<String>,
}

impl MergeObligation {
    fn text(&self, worker: SessionId) -> String {
        merge_text(
            &worker.to_string(),
            &self.name,
            &self.merged,
            &self.subjects,
        )
    }
}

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

    /// The turn of `session`'s held report whose finish is other agents' to
    /// act on, and those agents' sessions.
    fn quiet(&self, session: SessionId) -> Option<(TurnId, Vec<SessionId>)> {
        let (_, owed) = self.0.get(&session)?;
        let to = owed.prompts.iter().map(|(_, from)| *from).collect();
        Some((owed.quiet_turn()?, to))
    }

    /// When the next held report goes out.
    pub fn next(&self) -> Option<i64> {
        self.0.values().map(|(until, _)| *until).min()
    }
}

/// What the reports thread is told.
pub enum Msg {
    Due(Due),
    /// Something may have changed about what this session does with its
    /// prompts.
    Look(SessionId),
}

/// The finish of `session`'s turn alerts at once, rather than when its held
/// report is refused, if an agent it is for is archived or gone.
fn check_held(shared: &Shared, held: &Held, session: SessionId) {
    let Some((turn, to)) = held.quiet(session) else {
        return;
    };
    let id = session.to_string();
    let failed = {
        let db = shared.db();
        (|| {
            for to in to {
                if crate::finish::unreachable(&db, to)? {
                    return crate::finish::set(&db, &id, turn, Finish::Failed);
                }
            }
            Ok::<_, rusqlite::Error>(false)
        })()
    };
    match failed {
        Ok(true) => shared.engine().control_changed(&id),
        Ok(false) => {}
        Err(e) => eprintln!("chasmd: session {session}: cannot check its held report: {e}"),
    }
}

/// Starts the thread that sends what actors find owed, sent to `rx`, and
/// follows what it sent ([`Watch`]).
pub(crate) fn spawn(shared: Weak<Shared>, rx: Receiver<Msg>) {
    let _ = thread::Builder::new()
        .name("chasmd-reports".into())
        .spawn(move || {
            let mut held = Held::default();
            let mut watch = Watch::default();
            loop {
                let received = match held.next().into_iter().chain(watch.next()).min() {
                    Some(until) => {
                        let wait = until.saturating_sub(crate::now_ms()).max(0);
                        rx.recv_timeout(Duration::from_millis(wait as u64))
                    }
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                let now = crate::now_ms();
                let mut looked = None;
                let mut heard = None;
                let ready = match received {
                    Ok(Msg::Due(due)) => {
                        heard = Some(due.session);
                        held.offer(due, now)
                    }
                    Ok(Msg::Look(session)) => {
                        looked = Some(session);
                        held.expired(now)
                    }
                    Err(RecvTimeoutError::Timeout) => held.expired(now),
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Some(session) = heard {
                    crate::worktree::settle_merges(&shared, session);
                }
                let settled: HashSet<_> = (ready.iter().map(|owed| owed.session))
                    .chain(heard)
                    .filter(|session| !held.0.contains_key(session))
                    .collect();
                for owed in ready {
                    if let Err(e) = send(&shared, &owed) {
                        eprintln!("chasmd: session {}: cannot report: {e}", owed.session);
                        failed(&shared, &owed);
                    }
                    if owed.agents_only {
                        watch.follow(&shared, owed.session);
                    }
                }
                if let Some(session) = heard {
                    check_held(&shared, &held, session);
                }
                if let Some(to) = looked {
                    let waiting: Vec<_> = (held.0.iter())
                        .filter(|(_, (_, owed))| owed.prompts.iter().any(|(_, from)| *from == to))
                        .map(|(session, _)| *session)
                        .collect();
                    for session in waiting {
                        check_held(&shared, &held, session);
                    }
                    watch.heard(&shared, to);
                }
                watch.pass(&shared);
                for session in settled {
                    crate::worktree::agent_done(&shared, session);
                    crate::automation::over::agent_done(&shared, session);
                }
            }
        });
}

/// The finish `owed` reports alerts, as an agent didn't get the report.
fn failed(shared: &Shared, owed: &Owed) {
    let Some(turn) = owed.quiet_turn() else {
        return;
    };
    let id = owed.session.to_string();
    let set = crate::finish::set(&shared.db(), &id, turn, Finish::Failed);
    if let Err(e) = set {
        eprintln!(
            "chasmd: session {}: cannot record its finish: {e}",
            owed.session
        );
    }
    shared.engine().control_changed(&id);
}

/// Sends each sender `owed` names its report, unless it had it already.
fn send(shared: &Arc<Shared>, owed: &Owed) -> Result<(), String> {
    let mut senders: BTreeMap<SessionId, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let settles_turn = matches!(owed.what, What::Ended { .. });
    for (action, from) in &owed.prompts {
        let entry = senders.entry(*from).or_default();
        let k = key(owed.session, &owed.what, *action, *from);
        if !entry.0.contains(&k) {
            entry.0.push(k);
        }
        if settles_turn {
            entry.1.push(turn_obligation(owed.session, *action));
        }
    }
    let session = owed.session.to_string();
    let cwd: Option<String> = crate::session_row::cwd(&shared.db(), &session)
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
    let completed = match &owed.what {
        What::Ended {
            turn,
            outcome:
                TurnOutcome::Completed {} | TurnOutcome::Error { .. } | TurnOutcome::SignedOut {},
            ..
        } => Some((
            format!("complete:{}:{}.{}", owed.session, turn.run.0, turn.n),
            cwd.clone(),
        )),
        _ => None,
    };
    // One recipient's failure doesn't keep the others from their reports.
    let mut failed = Ok(());
    for (to, (keys, obligations)) in senders {
        let finish = owed.quiet_turn();
        let source = ChasmSource::Report {
            session: owed.session,
            request: match &owed.what {
                What::Waits { request, .. } => Some(request.clone()),
                What::Ended { .. } | What::Asks { .. } => None,
            },
        };
        let also_record: Vec<String> = match &owed.what {
            What::Ended { unanswered, .. } => unanswered
                .iter()
                .map(|q| async_question_key(owed.session, &q.id, to))
                .collect(),
            _ => Vec::new(),
        };
        if let Err(e) = send_one(
            shared,
            owed.session,
            to,
            &keys,
            &obligations,
            &also_record,
            &text,
            completed.as_ref().map(|(c, w)| (c.as_str(), w.as_str())),
            source,
            finish,
        ) {
            failed = Err(e);
        }
    }
    if owed.agents_only {
        shared.engine().control_changed(&session);
    }
    failed
}

/// Reconciles unsettled `report_obligations` on daemon startup so delayed
/// remote reports survive outages longer than [`RECENT`] without ever waking
/// previously completed local sessions.
pub(crate) fn reconcile_obligations(shared: &Arc<Shared>) {
    struct Row {
        id: String,
        worker: String,
        parent: String,
        action: Option<String>,
        kind: String,
        payload: Option<String>,
    }
    let rows: rusqlite::Result<Vec<Row>> = shared.with_db(|db| {
        db.prepare(
            "SELECT obligation_id, worker_session_id, parent_session_id, action_id, \
                    kind, payload \
             FROM report_obligations WHERE settled_at IS NULL \
             ORDER BY created_at ASC",
        )?
        .query_map([], |r| {
            Ok(Row {
                id: r.get(0)?,
                worker: r.get(1)?,
                parent: r.get(2)?,
                action: r.get(3)?,
                kind: r.get(4)?,
                payload: r.get(5)?,
            })
        })?
        .collect()
    });
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            eprintln!("chasmd: cannot list open report obligations: {e}");
            return;
        }
    };
    for row in rows {
        let (Ok(worker), Ok(parent)) = (
            row.worker.parse::<SessionId>(),
            row.parent.parse::<SessionId>(),
        ) else {
            let _ = shared.with_db(|db| {
                db.execute(
                    "UPDATE report_obligations SET settled_at = ?1 WHERE obligation_id = ?2",
                    params![crate::now_ms(), row.id],
                )
            });
            continue;
        };
        match row.kind.as_str() {
            "merge" => {
                let (Some(action), Some(payload)) = (
                    row.action
                        .as_deref()
                        .and_then(|a| a.parse::<ActionId>().ok()),
                    row.payload.as_deref(),
                ) else {
                    continue;
                };
                let Ok(m) = serde_json::from_str::<MergeObligation>(payload) else {
                    continue;
                };
                let text = m.text(worker);
                let key = format!("merge:{action}");
                let source = ChasmSource::Report {
                    session: worker,
                    request: None,
                };
                let (keys, open) = ([key], [row.id]);
                if let Err(e) = send_one(
                    shared,
                    worker,
                    parent,
                    &keys,
                    &open,
                    &[],
                    &text,
                    None,
                    source,
                    None,
                ) {
                    eprintln!("chasmd: cannot reconcile merge obligation: {e}");
                }
            }
            "turn" => {
                let Some(action) = row
                    .action
                    .as_deref()
                    .and_then(|a| a.parse::<ActionId>().ok())
                else {
                    continue;
                };
                let settled = shared.with_db(|db| {
                    let gone = !db
                        .prepare("SELECT 1 FROM sessions WHERE session_id = ?1")?
                        .exists([&row.worker])?;
                    let status: Option<String> = db
                        .query_row(
                            "SELECT status FROM prompts WHERE action_id = ?1",
                            [action.to_string()],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if !gone && !matches!(status.as_deref(), Some("failed" | "unsent")) {
                        return Ok(false);
                    }
                    db.execute(
                        "UPDATE report_obligations SET settled_at = ?1 WHERE obligation_id = ?2",
                        params![crate::now_ms(), row.id],
                    )?;
                    Ok::<_, rusqlite::Error>(true)
                });
                // Its actor offers the report as after any turn, held for
                // background work or a wake-up where one is due.
                if matches!(settled, Ok(false)) {
                    shared.engine().reoffer_reports(&row.worker);
                }
            }
            _ => {}
        }
    }
}

/// Records `keys` reported to `to`, settles `obligations`, optionally records
/// `completed` remote activity, and queues `text` for `to` unless every key was
/// reported already, in one `IMMEDIATE` transaction. `source` is what the
/// report tells of, `finish` the turn it tells of, if that is for `to` to act
/// on rather than the user ([`crate::finish`]).
#[allow(clippy::too_many_arguments)]
fn send_one(
    shared: &Arc<Shared>,
    session: SessionId,
    to: SessionId,
    keys: &[String],
    obligations: &[String],
    also_record: &[String],
    text: &str,
    completed: Option<(&str, &str)>,
    source: ChasmSource,
    finish: Option<TurnId>,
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
        let (queued, settle) = if fresh {
            let source = PromptSource::Chasm { reason: source };
            let action = ActionId(ulid::Ulid::generate());
            let queued = crate::command::queue_system_prompt(
                &tx,
                &shared.settings.config(),
                &shared.paths,
                &live,
                now,
                crate::command::SystemPrompt {
                    session: to,
                    action_id: action,
                    text,
                    source: &source,
                    mode: SendMode::Steer,
                },
            )
            .map_err(sql)?;
            match &queued {
                Ok(()) => {
                    for extra in also_record {
                        tx.execute(
                            "INSERT OR IGNORE INTO reports (key, session_id, at_ms) \
                             VALUES (?1, ?2, ?3)",
                            params![extra, session.to_string(), now],
                        )
                        .map_err(sql)?;
                    }
                    if let Some(turn) = finish {
                        crate::finish::sent(&tx, session, turn, action, to).map_err(sql)?;
                    }
                    (true, true)
                }
                Err(reason) => {
                    let permanent =
                        matches!(reason, Rejection::Archived {} | Rejection::NotFound {});
                    let mut has_open_obligation = false;
                    if !permanent && !obligations.is_empty() {
                        for obligation_id in obligations {
                            if tx
                                .query_row(
                                    "SELECT EXISTS(SELECT 1 FROM report_obligations \
                                             WHERE obligation_id = ?1 AND settled_at IS NULL)",
                                    [obligation_id],
                                    |r| r.get::<_, bool>(0),
                                )
                                .map_err(sql)?
                            {
                                has_open_obligation = true;
                                break;
                            }
                        }
                    }
                    if has_open_obligation {
                        // Roll back reports keys so a retryable refusal
                        // leaves enrolled remote obligations intact.
                        return Err(format!("cannot deliver report to {to}: {reason:?}"));
                    }
                    if let Some(turn) = finish {
                        crate::finish::set(&tx, &session.to_string(), turn, Finish::Failed)
                            .map_err(sql)?;
                    }
                    eprintln!("chasmd: session {session}: not reported to {to}: {reason:?}");
                    (false, true)
                }
            }
        } else {
            (false, true)
        };
        if let Some((cause, worktree)) = completed
            && (crate::remote::recorded(&tx, session).map_err(sql)?
                || crate::remote::recorded(&tx, to).map_err(sql)?)
        {
            crate::remote::record_activity(
                &tx,
                crate::remote::Activity::Completed {
                    cause,
                    session,
                    parent: to,
                    worktree,
                    at_ms: now,
                },
            )
            .map_err(sql)?;
        }
        if settle {
            for obligation_id in obligations {
                tx.execute(
                    "UPDATE report_obligations SET settled_at = ?1 \
                     WHERE obligation_id = ?2 AND settled_at IS NULL",
                    params![now, obligation_id],
                )
                .map_err(sql)?;
            }
        }
        if !fresh && obligations.is_empty() {
            return Ok(());
        }
        tx.commit().map_err(sql)?;
        queued
    };
    if queued {
        eprintln!("chasmd: session {session}: reported to {to}");
        shared.poke(&to_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_model::{Item, ItemId, ItemStatus, OpenRequest, RunSeq};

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
                reason: ChasmSource::Report {
                    session: other,
                    request: None,
                },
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
        assert!(finish(&mut p)[0].prompts.is_empty());
        send(&mut p, 6, "turn/start", boss());
        p.begin_run(RunSeq(2));
        send(&mut p, 7, "turn/start", None);
        assert!(finish(&mut p)[0].prompts.is_empty());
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
        assert!(reports(&live, 1, &items)[0].prompts.is_empty());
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
                    reason: ChasmSource::Report {
                        session: me(),
                        request: None,
                    },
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
                unanswered: Vec::new(),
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
            request: RequestId {
                run: RunSeq(1),
                provider: "r2".into(),
            },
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
            for owed in out.into_iter().filter(|owed| !owed.prompts.is_empty()) {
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
        let reply = worker.p.report().reply.as_ref();
        assert_eq!(reply.map(|(_, text)| text.as_str()), Some("Done."));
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

    /// Whether the latest finish of `worker` is only other agents' to hear
    /// of.
    fn agents_only(worker: &Worker, at: i64) -> bool {
        let owed = worker.owed(at);
        assert_eq!(owed.len(), 1);
        owed[0].agents_only
    }

    /// A turn is the agents' that prompted it only if the user didn't, at
    /// its start or by a steer, and it asks to be told.
    #[test]
    fn a_finish_is_only_the_agents_that_prompted_it() {
        let silent = Some(PromptSource::Agent {
            session: BOSS.parse().unwrap(),
            no_report: true,
        });
        let own = Some(PromptSource::Agent {
            session: me(),
            no_report: false,
        });
        for (prompts, wanted) in [
            (vec![boss()], true),
            (vec![boss(), silent.clone()], true),
            (vec![boss(), None], false),
            (vec![None, boss()], false),
            (vec![None], false),
            (vec![silent], false),
            (vec![own], false),
        ] {
            let mut worker = Worker::new();
            for from in &prompts {
                worker.prompt(1, from.clone());
            }
            worker.says(2, "Done.");
            worker.turn_ends(2);
            assert_eq!(agents_only(&worker, 2), wanted, "{prompts:?}");
            // The next turn is judged by its own prompts.
            worker.prompt(3, boss());
            worker.says(3, "Done.");
            worker.turn_ends(3);
            assert!(agents_only(&worker, 3), "{prompts:?}");
        }
    }

    /// What the user prompted stays theirs in the turn its background work
    /// starts, and in the one a wake-up carries it on to.
    #[test]
    fn a_finish_the_user_shares_stays_theirs_in_the_turns_that_go_on_with_it() {
        let mut worker = Worker::left_working();
        assert!(agents_only(&worker, 0));
        worker.prompt(20, None);
        worker.says(20, "Still building.");
        worker.turn_ends(21);
        assert!(!agents_only(&worker, 21));
        worker.ends(30, "a", "completed");
        worker.says(30, "Built.");
        worker.turn_ends(31);
        assert!(!agents_only(&worker, 31));

        let wakes = |shared: bool| {
            let mut worker = Worker::new();
            worker.prompt(1, boss());
            if shared {
                worker.prompt(1, None);
            }
            worker.says(2, "Waiting.");
            worker.turn_ends(2);
            let carried = worker.p.report().owes(me());
            // Another turn comes between.
            worker.prompt(3, boss());
            worker.says(3, "Yes.");
            worker.turn_ends(3);
            worker.prompt(4, wake(carried));
            worker.says(4, "Done.");
            worker.turn_ends(4);
            agents_only(&worker, 4)
        };
        assert!(wakes(false));
        assert!(!wakes(true));
    }

    /// Who prompted a turn that an earlier release was following isn't
    /// known, so its finish alerts.
    #[test]
    fn a_turn_of_an_earlier_release_s_checkpoint_may_be_the_user_s() {
        let mut worker = Worker::new();
        worker.prompt(1, boss());
        let mut json: serde_json::Value = serde_json::from_str(&worker.p.checkpoint()).unwrap();
        let report = json["report"].as_object_mut().unwrap();
        assert!(report.remove("user").is_some() && report.remove("shared").is_some());
        let driver = crate::harness::driver(chasm_model::Harness::Claude);
        let restore = crate::projector::Projector::restore;
        worker.p = restore(driver, &json.to_string(), |_| Ok(Vec::new())).unwrap();
        // Restored alone: replaying its lines would show who prompted it.
        assert!(!worker.p.report().agents_only(me()));
        assert_eq!(worker.p.report().prompt_count(), 1);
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
                    unanswered: Vec::new(),
                },
                prompts: vec![(action(1), BOSS.parse().unwrap())],
                wake,
                agents_only: true,
            }],
        }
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

    /// Each turn end is its own report, so the end of a turn a task woke
    /// is reported even if the one before it was.
    #[test]
    fn each_ended_turn_reports_under_a_key_of_its_own() {
        let boss: SessionId = BOSS.parse().unwrap();
        let end = |n| What::Ended {
            turn: turn(n),
            outcome: TurnOutcome::Completed {},
            reply: None,
            unanswered: Vec::new(),
        };
        assert_ne!(
            key(me(), &end(1), action(1), boss),
            key(me(), &end(2), action(1), boss)
        );
    }

    #[test]
    fn a_report_carries_the_reply_cut_short_and_none_for_an_interrupt() {
        let done = |reply: &str| What::Ended {
            turn: turn(1),
            outcome: TurnOutcome::Completed {},
            reply: Some(reply.into()),
            unanswered: Vec::new(),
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
            unanswered: Vec::new(),
        };
        assert_eq!(text(&interrupted, "scene", "01M9"), None);
    }

    fn wake(reports: Vec<(ActionId, SessionId)>) -> Option<PromptSource> {
        Some(PromptSource::Chasm {
            reason: ChasmSource::Wakeup {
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
    /// none, a wake-up's or one armed in the user's turn, reports to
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
                unanswered: Vec::new(),
            }
        );
        let mut group = Turn::default();
        group.start(turn(2));
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(0),
            item: items[0].clone(),
        });
        assert_eq!(group.owes(me()), carried);
        assert!(
            reports(&live, 2, &[prompt(2, 2, NOW - 3000, wake(Vec::new()))])[0]
                .prompts
                .is_empty()
        );
    }

    /// A report waits on a wake-up its turn armed that carries its prompts
    /// and is due soon, until a grace after it is due or, overdue, after
    /// now; the turn the wake starts takes it over. One due later, one
    /// that carries less than the report is on, or a failed turn's, goes
    /// out at once.
    #[test]
    fn a_report_waits_for_a_near_wake_up_its_turn_armed() {
        use crate::schedule::ArmedWakeup;
        let live = ended(1, NOW, TurnOutcome::Completed {});
        let owed = reports(&live, 1, &[prompt(1, 1, NOW - 1000, boss())]);
        let carried = vec![(action(1), BOSS.parse().unwrap())];
        let wake_up = |due_ms, reports: &Vec<_>| ArmedWakeup {
            due_ms,
            reports: reports.clone(),
        };
        let held = |live: &LiveState, owed: &[Owed], wake_ups: &[ArmedWakeup], now: i64| {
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
    #[test]
    fn turn_obligations_enroll_only_remote_and_bypass_recent_window() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let remote_root_id: SessionId = "01ARZ3NDEKTSV4RRFFQ69G5FB0".parse().unwrap();
        let worker: SessionId = "01ARZ3NDEKTSV4RRFFQ69G5FB1".parse().unwrap();
        let local: SessionId = "01ARZ3NDEKTSV4RRFFQ69G5FB2".parse().unwrap();
        let local_worker: SessionId = "01ARZ3NDEKTSV4RRFFQ69G5FB3".parse().unwrap();
        for s in [remote_root_id, worker, local, local_worker] {
            crate::command::insert_session(
                &db,
                s,
                "default",
                "/tmp",
                chasm_model::Harness::Claude,
                false,
                1,
            )
            .unwrap();
        }
        crate::command::set_parent(&db, worker, Some(remote_root_id)).unwrap();
        crate::command::set_parent(&db, local_worker, Some(local)).unwrap();
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, worktree_path, \
              session_id, prompt_action_id, created_at, updated_at) \
             VALUES (?1, 'd', 'accepted', 'p1', '/wt/r', ?2, ?3, 1, 1)",
            params![
                action(9).to_string(),
                remote_root_id.to_string(),
                action(10).to_string()
            ],
        )
        .unwrap();

        // Local prompt enrolls nothing.
        enroll_turn_obligation(&db, local_worker, local, action(1), 100).unwrap();
        assert!(open_turn_prompts(&db, local_worker).is_empty());

        // Remote prompt enrolls once.
        enroll_turn_obligation(&db, worker, remote_root_id, action(2), 100).unwrap();
        enroll_turn_obligation(&db, worker, remote_root_id, action(2), 101).unwrap();
        let open = open_turn_prompts(&db, worker);
        assert_eq!(open, vec![(action(2), remote_root_id)]);

        // Old turn (>10 min) is suppressed for local sessions, delivered for enrolled remote.
        let old = NOW - 2 * RECENT.as_millis() as i64;
        let live = ended(1, old, TurnOutcome::Completed {});
        let mut group = Turn::default();
        group.start(turn(1));
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(0),
            item: prompt(
                2,
                1,
                old - 10,
                Some(PromptSource::Agent {
                    session: remote_root_id,
                    no_report: false,
                }),
            ),
        });
        assert!(
            owed_with_obligations(
                worker,
                &live,
                &[],
                &group,
                Recorded::default(),
                NOW,
                old,
                false,
                &[]
            )
            .is_empty()
        );
        let due = owed_with_obligations(
            worker,
            &live,
            &[],
            &group,
            Recorded::default(),
            NOW,
            old,
            false,
            &open,
        );
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].prompts, open);

        // Pruning never removes unsettled obligations, only old settled ones.
        assert_eq!(prune_obligations(&db, 9999).unwrap(), 0);
        db.execute(
            "UPDATE report_obligations SET settled_at = 200 WHERE worker_session_id = ?1",
            [worker.to_string()],
        )
        .unwrap();
        assert_eq!(prune_obligations(&db, 150).unwrap(), 0);
        assert_eq!(prune_obligations(&db, 250).unwrap(), 1);

        // enroll_merge records obligation + activity atomically for remote trees,
        // skips local pairs, and surfaces SQL errors instead of swallowing them.
        let payload = MergeObligation {
            name: "w".into(),
            merged: "w merged into main at abc1234 (1 commit)".into(),
            subjects: vec!["feat".into()],
        };
        enroll_merge(
            &db,
            "merge:local",
            local_worker,
            local,
            action(3),
            &payload,
            false,
            "/wt/l",
            300,
        )
        .unwrap();
        let local_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM report_obligations WHERE obligation_id = 'merge:local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(local_count, 0);

        enroll_merge(
            &db,
            "merge:remote",
            worker,
            remote_root_id,
            action(4),
            &payload,
            false,
            "/wt/w",
            300,
        )
        .unwrap();
        // One that removes the worktree is activity alone.
        enroll_merge(
            &db,
            "merge:removes",
            worker,
            remote_root_id,
            action(5),
            &payload,
            true,
            "/wt/w",
            300,
        )
        .unwrap();
        let ob_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM report_obligations WHERE kind = 'merge'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let act_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM remote_activity WHERE kind = 'worker_merged'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((ob_count, act_count), (1, 2));

        let empty_db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(
            enroll_merge(
                &empty_db,
                "merge:err",
                worker,
                remote_root_id,
                action(5),
                &payload,
                false,
                "/wt/w",
                300,
            )
            .is_err()
        );
    }

    #[test]
    fn inline_questions_report_while_working_at_turn_end_and_respect_user_answers() {
        let boss_id: SessionId = BOSS.parse().unwrap();
        let q1 = PendingQuestion {
            id: r#"["request_user_input_async","call_1",0]"#.into(),
            asked_ms: NOW - 500,
            title: "Include Cargo.lock?".into(),
            options: vec!["Yes".into(), "No".into()],
        };
        let q2 = PendingQuestion {
            id: r#"["request_user_input_async","call_2",0]"#.into(),
            asked_ms: NOW - 100,
            title: "Any notes?".into(),
            options: Vec::new(),
        };
        let mut live = LiveState {
            turn: TurnState::Running {
                turn: turn(1),
                cause: chasm_model::TurnCause::Prompt {
                    action: Some(action(1)),
                    message: None,
                },
                since_ms: NOW - 1000,
                work: chasm_model::WorkClock::start(0),
            },
            pending_questions: vec![q1.clone()],
            ..LiveState::default()
        };
        let items = [prompt(1, 1, NOW - 1000, boss())];
        let mut group = Turn::default();
        group.start(turn(1));
        for (n, item) in items.iter().enumerate() {
            group.record(&ItemChange::Upsert {
                seq: ItemSeq(n as u64),
                item: item.clone(),
            });
        }
        let asks = owed(me(), &live, &group, Recorded::default(), NOW, 0, false);
        assert_eq!(asks.len(), 1);
        assert_eq!(
            asks[0].what,
            What::Asks {
                question: q1.clone()
            }
        );
        let body = text(&asks[0].what, "worker", "01M9JANFQK").unwrap();
        assert!(
            body.contains("[Agent worker asked a question, sent through chasm.]"),
            "{body}"
        );
        assert!(body.contains("It keeps working meanwhile:"), "{body}");
        assert!(body.contains("Include Cargo.lock?"), "{body}");
        assert!(body.contains("1) Yes") && body.contains("2) No"), "{body}");
        assert!(body.contains("chasm agent answer 01M9JANFQK"), "{body}");
        // Key is independent of the prompt action so a steer doesn't re-report.
        assert_eq!(
            key(me(), &asks[0].what, action(1), boss_id),
            key(me(), &asks[0].what, action(2), boss_id)
        );

        // An agent answering inline leaves user_answered false; the user
        // answering inline flips user_answered true and suppresses later ones.
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let reply_envelope = chasm_model::async_questions::reply(&q1.as_question(), "Yes");
        let agent_reply = Item {
            id: ItemId::for_action(action(2)),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(2)),
            status: ItemStatus::Complete,
            at_ms: NOW - 300,
            body: ItemBody::UserMessage {
                text: reply_envelope.clone(),
                action: Some(action(2)),
                attachments: Vec::new(),
                source: boss(),
                steers: None,
            },
        };
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(1),
            item: agent_reply,
        });
        assert!(!group.user_answered(&db));

        let user_reply = Item {
            id: ItemId::for_action(action(3)),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(3)),
            status: ItemStatus::Complete,
            at_ms: NOW - 200,
            body: ItemBody::UserMessage {
                text: reply_envelope,
                action: Some(action(3)),
                attachments: Vec::new(),
                source: None,
                steers: None,
            },
        };
        group.record(&ItemChange::Upsert {
            seq: ItemSeq(2),
            item: user_reply,
        });
        assert!(group.user_answered(&db));
        live.pending_questions = vec![q2.clone()];
        let recorded = group.recorded(me(), &db);
        assert!(owed(me(), &live, &group, recorded, NOW, 0, false).is_empty());

        // Turn end with unanswered questions mentions them and omits "It said nothing."
        let mut ended_live = ended(1, NOW, TurnOutcome::Completed {});
        ended_live.pending_questions = vec![q1.clone()];
        let due = reports(&ended_live, 1, &items);
        assert_eq!(due.len(), 1);
        let ended_body = text(&due[0].what, "worker", "01M9JANFQK").unwrap();
        assert!(!ended_body.contains("It said nothing"), "{ended_body}");
        assert!(ended_body.contains("unanswered question"), "{ended_body}");
        assert!(ended_body.contains("Include Cargo.lock?"), "{ended_body}");
        assert!(ended_body.contains("1) Yes"), "{ended_body}");
        assert!(
            ended_body.contains("chasm agent answer 01M9JANFQK"),
            "{ended_body}"
        );
    }
}
