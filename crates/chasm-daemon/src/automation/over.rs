//! When a run is over, and what came of it.
//!
//! Work moves both ways: a wake-up, a worker's report or a prompt goes from
//! the database to the agent, and a turn leaves wake-ups, workers and moves
//! in the database, or ends at a usage limit. So [`decide`] asks each agent
//! once what it does, then reads the database in one transaction, the one
//! that ends the run. What an agent left behind before it was asked is
//! there by then, and one that was written to since is asked again. Whatever
//! can't be read counts as not over.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chasm_model::{
    ActionId, ChasmSource, ItemId, LiveState, PromptSource, RunOutcome, RunState, SessionId,
    TaskKind, TaskStatus, TurnId, TurnOutcome, TurnState,
};
use chasm_protocol::{AutomationOutcome, AutomationRunId, HeartbeatEnd, Rejection, ReportKind};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{bad, internal, store};
use crate::finish::unreachable;
use crate::session::Snapshot;
use crate::{Shared, now_ms, report};

/// The database in one transaction, and what the agents did when they were
/// asked, just before it began.
struct Look<'a> {
    shared: &'a Shared,
    db: &'a Connection,
    agents: &'a HashMap<SessionId, Agent>,
}

struct Agent {
    /// The latest write to it, and the time, before it was asked.
    mark: i64,
    asked_ms: i64,
    now: Snapshot,
    /// The turns that prompts sent to it show in, of those looked up.
    shown: HashMap<ActionId, Option<TurnId>>,
}

/// Why a [`Look`] tells nothing.
enum Unread {
    /// An agent wasn't asked what it does, or was written to since.
    Agent(SessionId),
    /// An agent wasn't asked for the turn of this prompt.
    Prompt(SessionId, ActionId),
    Failed(String),
}

impl From<rusqlite::Error> for Unread {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

impl From<String> for Unread {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

/// Carries out `f` in one transaction, once the agents it needs to know of
/// were asked. They answer only while no transaction is open, so `f` starts
/// again after each.
fn decide<T>(shared: &Shared, f: impl Fn(&Look<'_>) -> Result<T, Unread>) -> Result<T, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let mut agents = HashMap::new();
    loop {
        let unread = {
            let mut db = shared.db();
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql)?;
            let look = Look {
                shared,
                db: &tx,
                agents: &agents,
            };
            match f(&look) {
                Ok(done) => {
                    tx.commit().map_err(sql)?;
                    return Ok(done);
                }
                Err(unread) => unread,
            }
        };
        match unread {
            Unread::Agent(id) => {
                let chat = id.to_string();
                let agent = Agent {
                    mark: shared
                        .with_db(|db| crate::idle_stop::writes_mark(db, &chat))
                        .map_err(sql)?,
                    asked_ms: now_ms(),
                    now: shared.engine().snapshot(&chat)?,
                    shown: HashMap::new(),
                };
                agents.insert(id, agent);
            }
            Unread::Prompt(id, action) => {
                let item = (shared.engine()).item(&id.to_string(), ItemId::for_action(action))?;
                if let Some(agent) = agents.get_mut(&id) {
                    agent.shown.insert(action, item.and_then(|item| item.turn));
                }
            }
            Unread::Failed(e) => return Err(e),
        }
    }
}

/// Takes what the agent of `session` says came of its run.
pub(super) fn report(
    shared: &Shared,
    session: SessionId,
    kind: ReportKind,
    text: &str,
) -> Result<(), Rejection> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(bad("say in one line what came of the run"));
    }
    let db = shared.db();
    let session = session.to_string();
    let deleted: Option<bool> = db
        .query_row(
            "SELECT a.deleted_ms IS NOT NULL FROM automation_runs r \
             JOIN automations a ON a.automation_id = r.automation_id WHERE r.session_id = ?1",
            [&session],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let taken = db
        .execute(
            "UPDATE automation_runs SET report = ?2, report_text = ?3, report_ms = ?4 \
             WHERE session_id = ?1 AND ended_ms IS NULL",
            params![session, kind.as_str(), text, now_ms()],
        )
        .map_err(internal)?;
    Err(bad(match deleted {
        None => "this chat isn't an automation's run, so it has no result to report",
        // A run still going keeps it, for a delete that is undone.
        Some(true) => {
            "the automation was deleted, so the user isn't told this report; answer them here \
             instead"
        }
        Some(false) if taken > 0 => return Ok(()),
        Some(false) => {
            "this run is over and its result stays as it is; answer the user here instead"
        }
    }))
}

/// Whether `session` is a deleted chat of a run or of a side chat of one, or
/// the chat of a run that goes with its deleted automation.
pub(crate) fn chat_deleted(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM deleted_sessions \
           WHERE session_id = ?1 AND automation_run = 1) \
         OR EXISTS (SELECT 1 FROM automation_runs r \
           JOIN automations a ON a.automation_id = r.automation_id \
           WHERE r.session_id = ?1 AND a.deleted_ms IS NOT NULL)",
        [session],
        |r| r.get(0),
    )
}

/// Why the chat of a run that [`chat_deleted`] names isn't restored.
pub(crate) fn deleted_chat() -> Rejection {
    bad(
        "that chat of an automation's run was deleted, as they are after 30 days or with their \
         automation, and can't be restored",
    )
}

/// The runs going on, with their chats.
fn going(db: &Connection) -> rusqlite::Result<Vec<(AutomationRunId, String)>> {
    db.prepare_cached(
        "SELECT run_id, session_id FROM automation_runs \
         WHERE ended_ms IS NULL AND session_id IS NOT NULL",
    )?
    .query_map([], |r| Ok((AutomationRunId(r.get(0)?), r.get(1)?)))?
    .collect()
}

/// Ends every run that is over.
pub(super) fn look(shared: &Arc<Shared>) {
    settle_some(shared, |_, _| Ok(true));
}

/// Ends the run of `session`, and those whose agents prompted it, if they
/// are over: called once nothing more is held of its reports.
pub(crate) fn agent_done(shared: &Arc<Shared>, session: SessionId) {
    super::tree::left(shared);
    super::tree::agent_done(shared, &session.to_string());
    settle_some(shared, |db, run| {
        if run == session.to_string() {
            return Ok(true);
        }
        db.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
             AND source LIKE '%' || ?2 || '%')",
        )?
        .query_row([&session.to_string(), run], |r| r.get(0))
    });
}

fn settle_some(
    shared: &Arc<Shared>,
    concerns: impl Fn(&Connection, &str) -> rusqlite::Result<bool>,
) {
    let runs = shared.with_db(|db| -> rusqlite::Result<_> {
        let mut some = Vec::new();
        for (run, session) in going(db)? {
            if concerns(db, &session)? {
                some.push((run, session));
            }
        }
        Ok(some)
    });
    match runs {
        Ok(runs) => {
            for (run, session) in runs {
                if let Err(e) = settle(shared, &run, &session) {
                    eprintln!("chasmd: session {session}: cannot tell if its run is over: {e}");
                }
            }
        }
        Err(e) => eprintln!("chasmd: cannot list the automations' runs: {e}"),
    }
}

/// Ends `run`, whose chat is `session`, if it is over, and has its agent's
/// process stopped.
fn settle(shared: &Arc<Shared>, run: &AutomationRunId, session: &str) -> Result<(), String> {
    let id: SessionId = session.parse()?;
    // An archived chat's agent is stopped, and nothing wakes it.
    let over = |look: &Look<'_>| Ok(unreachable(look.db, id)? || look.open(id)?.is_none());
    if !decide(shared, over)? {
        return Ok(());
    }
    // Runs git, so not in the transaction.
    super::tree::note(shared, &run.0);
    let ended = decide(shared, |look| {
        if !over(look)? {
            return Ok(None);
        }
        let tx = look.db;
        let reported: Option<(String, String)> = tx
            .query_row(
                "SELECT report, report_text FROM automation_runs \
                 WHERE run_id = ?1 AND report IS NOT NULL",
                [&run.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let outcome = match reported {
            Some((kind, text)) => AutomationOutcome::Reported {
                kind: ReportKind::parse(&kind).ok_or_else(|| "an unknown report".to_owned())?,
                text,
            },
            None if unreachable(look.db, id)? => AutomationOutcome::Stopped {},
            None => without_report(&look.agent(id)?.now.live),
        };
        let now = now_ms();
        if !store::end_run(tx, run, &outcome, now)? {
            return Ok(None);
        }
        // It watches on after a result; a later one would wake the agent.
        let watched = crate::ci::stop(tx, session, None)?;
        let current = crate::session_row::current_run(tx, session).optional()?;
        let stopping = match current.flatten() {
            Some(current) => matches!(
                crate::stop::request_idle(tx, session, &current, now)?,
                crate::stop::Requested::Accepted
            )
            .then_some(current),
            None => None,
        };
        Ok(Some((stopping, watched)))
    })?;
    let Some((stopping, watched)) = ended else {
        return Ok(());
    };
    crate::kill_point("automation-ended");
    if watched {
        shared.engine().control_changed(session);
    }
    if let Some(run) = stopping {
        crate::stop::requested(shared, session, &run);
    }
    super::tree::soon(shared, &run.0);
    super::changed(shared);
    Ok(())
}

/// Ends `run`, wherever it is, as stopped, with what would wake its agent.
pub(super) fn stop(shared: &Shared, run: &AutomationRunId) -> Result<(), Rejection> {
    let now = now_ms();
    let ended = super::in_tx(shared, |tx| {
        let session: Option<String> = tx
            .query_row(
                "SELECT session_id FROM automation_runs WHERE run_id = ?1",
                [&run.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?
            .ok_or(Rejection::NotFound {})?;
        if !store::end_run(tx, run, &AutomationOutcome::Stopped {}, now).map_err(internal)? {
            return Ok(None);
        }
        let stopping = match &session {
            Some(session) => {
                let why = HeartbeatEnd::Removed {};
                crate::schedule::end_all(tx, session, why, now).map_err(internal)?;
                crate::watches::store::stop_all(tx, session, now).map_err(internal)?;
                crate::ci::stop(tx, session, None).map_err(internal)?;
                crate::side_chat::stop_run(tx, session, now).map_err(internal)?
            }
            // Not started yet, which it now won't be.
            None => None,
        };
        Ok(Some((session, stopping)))
    })?;
    let Some((session, stopping)) = ended else {
        return Ok(());
    };
    if let Some(session) = session {
        shared.engine().control_changed(&session);
    }
    if let Some((session, run)) = stopping {
        crate::stop::requested(shared, &session, &run);
    }
    super::tree::soon(shared, &run.0);
    Ok(())
}

/// The chats of the runs that aren't over.
pub(crate) fn underway(shared: &Shared) -> rusqlite::Result<HashSet<SessionId>> {
    Ok((shared.with_db(going)?.into_iter())
        .filter_map(|(_, session)| session.parse().ok())
        .filter(|session| !matches!(open(shared, *session), Ok(None)))
        .collect())
}

/// Ends the run of `session` as stopped: the user removed the worktree its
/// agent is at work in.
pub(crate) fn removed(tx: &Connection, session: SessionId, now: i64) -> rusqlite::Result<()> {
    for (run, of) in going(tx)? {
        if of == session.to_string() {
            store::end_run(tx, &run, &AutomationOutcome::Stopped {}, now)?;
        }
    }
    Ok(())
}

/// Whether a queued prompt of `session` will reach an agent: its first,
/// the one that runs, one resumed for it or one that takes over from it.
/// Others wait for a later message to resume the agent.
fn takes_queued(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    let goes: bool = db
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM prompts p \
               JOIN sessions s ON s.session_id = p.session_id \
               WHERE p.session_id = ?1 AND p.status = 'queued' \
               AND (s.current_run IS NULL OR p.resume_from = s.current_run \
                 OR NOT EXISTS (SELECT 1 FROM runs r \
                   WHERE r.session_id = s.session_id AND r.run_id = s.current_run) \
                 OR EXISTS (SELECT 1 FROM stop_intents i WHERE i.restart = 1 \
                   AND i.session_id = s.session_id AND i.run_id = s.current_run)))",
        )?
        .query_row([session], |r| r.get(0))?;
    Ok(goes || super::start::cut_off(db, session)?)
}

/// How a run ended whose agent, last seen as `live`, reported nothing.
fn without_report(live: &LiveState) -> AutomationOutcome {
    let failed = |code: &str, message: String| AutomationOutcome::Failed {
        code: code.to_owned(),
        message,
    };
    if let RunState::Ended {
        outcome, cut_turn, ..
    } = &live.run
    {
        match outcome {
            RunOutcome::SpawnFailed { message } => {
                return failed("spawn_failed", format!("the agent didn't start: {message}"));
            }
            RunOutcome::Stopped {} => return AutomationOutcome::Stopped {},
            _ if cut_turn.is_some() => {
                return failed(
                    "agent_died",
                    "the agent's process ended in the middle of its work".into(),
                );
            }
            _ => {}
        }
    }
    match live.last_turn_end.as_ref().map(|end| &end.outcome) {
        Some(TurnOutcome::Interrupted {}) => AutomationOutcome::Stopped {},
        Some(TurnOutcome::SignedOut {}) => failed(
            "signed_out",
            "the agent is signed out; sign in again".into(),
        ),
        Some(TurnOutcome::Error { message }) if live.limited_turn().is_some() => {
            failed("usage_limit", message.clone())
        }
        Some(TurnOutcome::Error { message }) => failed("agent_error", message.clone()),
        Some(TurnOutcome::Completed {}) | None => {
            failed(store::NO_RESULT, "the agent didn't say how it went".into())
        }
    }
}

/// Why the run of `session` isn't over; `None` once it is.
pub(super) fn open(shared: &Shared, session: SessionId) -> Result<Option<&'static str>, String> {
    decide(shared, |look| look.open(session))
}

type Why = Result<Option<&'static str>, Unread>;

impl<'a> Look<'a> {
    fn agent(&self, session: SessionId) -> Result<&'a Agent, Unread> {
        let mark = crate::idle_stop::writes_mark(self.db, &session.to_string())?;
        (self.agents.get(&session).filter(|agent| agent.mark == mark)).ok_or(Unread::Agent(session))
    }

    /// Whether chasmd is bringing `id`'s agent back.
    fn comes_back(&self, id: &str) -> bool {
        !self.shared.state().session_blockers(id).is_empty() || self.shared.resuming(id)
    }

    fn open(&self, session: SessionId) -> Why {
        let id = session.to_string();
        if self.comes_back(&id) {
            return Ok(Some("it comes back"));
        }
        if let Some(why) = self.armed(&id)? {
            return Ok(Some(why));
        }
        if takes_queued(self.db, &id)? {
            return Ok(Some("a prompt is queued"));
        }
        if let Some(why) = self.works(session)? {
            return Ok(Some(why));
        }
        if self.sent(session)? {
            return Ok(Some("a prompt is on its way"));
        }
        if self.continues(session)? {
            return Ok(Some("it goes on once its usage limit resets"));
        }
        self.workers(session)
    }

    /// What chasm will wake the agent of `id` for.
    fn armed(&self, id: &str) -> Why {
        let waits: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM schedules WHERE session_id = ?1 \
               AND kind = 'heartbeat' AND ended IS NULL) \
             OR EXISTS (SELECT 1 FROM watches WHERE session = ?1 AND state = 'active')",
            [id],
            |r| r.get(0),
        )?;
        Ok(if waits {
            Some("a wake-up is armed")
        } else if self.moves(id)? {
            Some("it goes on in another worktree")
        } else if crate::ci::will_wake(self.db, id)? {
            Some("CI is undecided")
        } else if crate::devices::awaits_control(self.db, id)? {
            Some("it waits for control of its device")
        } else {
            None
        })
    }

    /// Whether `id`'s agent goes on once it was moved to another worktree.
    fn moves(&self, id: &str) -> rusqlite::Result<bool> {
        (self.db)
            .prepare_cached(
                "SELECT 1 FROM worktree_ops WHERE session_id = ?1 \
                 AND state IN ('waiting', 'running') \
                 AND json_extract(request, '$.moving.go_on')",
            )?
            .exists([id])
    }

    /// Whether chasm will continue the turn a usage limit failed.
    fn continues(&self, session: SessionId) -> Result<bool, Unread> {
        let config = self.shared.settings.config();
        let live = &self.agent(session)?.now.live;
        let id = session.to_string();
        Ok(config.agents.auto_continue
            && crate::auto_continue::pending(self.db, &config, &id, live, now_ms())?
            && !crate::auto_continue::stopped(live, &crate::stop::stopped_runs(self.db, &id)?))
    }

    /// Whether a prompt written to `session`'s agent isn't in a turn yet:
    /// one that starts a turn, or one steered into a turn that ended before
    /// the agent took it, which starts the next.
    fn sent(&self, session: SessionId) -> Result<bool, Unread> {
        let id = session.to_string();
        let Some(run) = crate::session_row::current_run(self.db, &id)? else {
            return Ok(false);
        };
        let agent = self.agent(session)?;
        let live = &agent.now.live;
        // Its process ended, and takes nothing any more.
        if matches!(live.run, RunState::Ended { run: ended, .. } if ended.to_string() == run) {
            return Ok(false);
        }
        if crate::scheduler::in_flight(self.db, &id, &run, live.last_turn)? {
            return Ok(true);
        }
        // An agent takes them in order.
        let steered: Option<(String, String)> = (self.db)
            .prepare_cached(
                "SELECT p.action_id, p.text FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
                 WHERE p.session_id = ?1 AND p.run = ?2 AND p.status = 'dispatched' \
                 AND p.wait_turn IS NULL AND o.status IN ('pending', 'written') \
                 ORDER BY o.seq DESC LIMIT 1",
            )?
            .query_row([&id, &run], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((steered, text)) = steered else {
            return Ok(false);
        };
        // A command like `/compact` shows in no turn.
        let harness = crate::harness::session_harness(self.db, &id)?;
        if harness.context_command(&text).is_some() {
            return Ok(false);
        }
        let action: ActionId = steered
            .parse()
            .map_err(|_| format!("bad action {steered}"))?;
        let shown = (agent.shown.get(&action)).ok_or(Unread::Prompt(session, action))?;
        // One in a later turn than the last told of was taken since.
        let taken = shown.is_some() && *shown <= live.last_turn;
        Ok(!taken || agent.now.missed_steers.contains(&action))
    }

    /// The agents that `me`'s prompted and that still owe it a report.
    fn workers(&self, me: SessionId) -> Why {
        // None of them is older than its own first prompt.
        let prompted: Vec<(String, String, String)> = (self.db)
            .prepare_cached(
                "SELECT session_id, source, status FROM prompts \
                 WHERE seq > (SELECT min(seq) FROM prompts WHERE session_id = ?1) \
                 AND source LIKE '%' || ?1 || '%' AND session_id <> ?1",
            )?
            .query_map([me.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // Each one, and whether a prompt it owes us a report on is queued.
        let mut of: BTreeMap<SessionId, bool> = BTreeMap::new();
        for (worker, source, status) in prompted {
            let source =
                serde_json::from_str::<PromptSource>(&source).map_err(|e| e.to_string())?;
            let owes = match &source {
                PromptSource::Agent {
                    session, no_report, ..
                } => *session == me && !no_report,
                PromptSource::Chasm {
                    reason: ChasmSource::Heartbeat { reports, .. } | ChasmSource::Moved { reports },
                } => reports.iter().any(|(_, to)| *to == me),
                _ => false,
            };
            if owes {
                *of.entry(worker.parse()?).or_default() |= status == "queued";
            }
        }
        for (worker, queued) in of {
            if let Some(why) = self.worker(worker, queued, me)? {
                return Ok(Some(why));
            }
        }
        Ok(None)
    }

    /// Why `worker`, which `me`'s agent prompted, still owes it a report;
    /// `queued` if one of those prompts is.
    fn worker(&self, worker: SessionId, queued: bool, me: SessionId) -> Why {
        let id = worker.to_string();
        // An archived agent is stopped, and reports nothing.
        if unreachable(self.db, worker)? {
            return Ok(None);
        }
        if self.comes_back(&id) {
            return Ok(Some("a worker comes back"));
        }
        // The turn of a single wake-up it armed in a turn of ours reports to
        // us too.
        let carried = (self.db)
            .prepare_cached(
                "SELECT 1 FROM schedules WHERE session_id = ?1 AND ended IS NULL \
                 AND reports LIKE '%' || ?2 || '%'",
            )?
            .exists([&id, &me.to_string()])?;
        if carried || queued && takes_queued(self.db, &id)? || self.sent(worker)? {
            return Ok(Some("a worker has work to take up"));
        }
        let now = &self.agent(worker)?.now;
        let mut owed = (now.owes.iter()).filter(|(_, from)| *from == me).peekable();
        if owed.peek().is_none() {
            return Ok(None);
        }
        if self.works(worker)?.is_some() || self.moves(&id)? {
            return Ok(Some("a worker works"));
        }
        let Some(end) = &now.live.last_turn_end else {
            return Ok(None);
        };
        let recent = now_ms().saturating_sub(end.at_ms.max(now.active_ms))
            < report::RECENT.as_millis() as i64;
        if end.outcome == (TurnOutcome::Interrupted {}) || !recent {
            return Ok(None);
        }
        for (action, _) in owed {
            let told = (self.db)
                .prepare_cached("SELECT 1 FROM reports WHERE key = ?1")?
                .exists([report::end_key(end.turn, *action)])?;
            if !told {
                return Ok(Some("a worker's report is held"));
            }
        }
        Ok(None)
    }

    /// What the process of `session`'s agent does or will do.
    fn works(&self, session: SessionId) -> Why {
        let Agent { now, asked_ms, .. } = self.agent(session)?;
        let live = &now.live;
        if matches!(live.turn, TurnState::Running { .. }) {
            return Ok(Some("a turn runs"));
        }
        if !live.open_requests.is_empty() {
            return Ok(Some("it asks"));
        }
        if !matches!(live.run, RunState::Running { .. }) {
            return Ok(None);
        }
        if (live.goal.as_ref()).is_some_and(|g| g.status == chasm_model::GoalStatus::Active) {
            return Ok(Some("it works towards a goal"));
        }
        let harness = crate::harness::session_harness(self.db, &session.to_string())?;
        if !crate::harness::driver(harness).wakes_for_tasks() {
            return Ok(None);
        }
        if report::wakers(live).next().is_some() {
            return Ok(Some("background work runs"));
        }
        // Work that ended after the turn did starts another, a moment later.
        let ended = live.tasks.iter().any(|t| {
            t.status != TaskStatus::Running
                && t.parent.is_none()
                && (t.backgrounded || t.kind != TaskKind::Subagent)
        });
        let since = live.last_turn_end.as_ref().map(|end| end.at_ms);
        let due = ended
            && since.is_some_and(|at| now.active_ms > at)
            && asked_ms - now.active_ms < report::wake_grace();
        Ok(due.then_some("background work just ended"))
    }
}
