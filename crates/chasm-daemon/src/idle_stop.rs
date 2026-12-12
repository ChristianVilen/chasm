//! Stopping agents that wait too long for a prompt (`agents.idle_stop`),
//! to free their memory.
//!
//! A sweep looks at every session whose current run is live. A run idles
//! from the end of its latest turn, or, before its first, from when a
//! sweep first saw it waiting (a restarted chasmd gives such a run a whole
//! period again); a rate limit it waited for idles it from the reset
//! instead, if later. Once it has idled for the period, it is stopped
//! unless anything could still need its process: a turn running, an open
//! request, a background task or subagent still running, a prompt queued
//! or on its way, a rate limit waiting for its reset, a provider session
//! not yet named (a resume couldn't continue it), a resume, rewind,
//! worktree setup or removal under way, or the session archived or already
//! being stopped.
//! The agent's state is read again just before the stop is recorded, and
//! the stored state is checked in the transaction that records it, so a
//! prompt sent meanwhile either keeps the run or is marked to resume it.
//!
//! The stop is a [`crate::stop`] like the user's, recorded as an idle one:
//! it shows in no Index row and fences no prompt, and the run's end reads
//! as [`RunOutcome::IdleStopped`](chasm_model::RunOutcome::IdleStopped),
//! which the session's row shows as idle and its timeline doesn't show at
//! all. The session's next prompt resumes it in a new run
//! ([`crate::scheduler`]), which takes the session's model, mode and
//! effort as any run does.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::{LiveState, RunSeq, RunState, TaskStatus, TurnState};
use rusqlite::{Connection, TransactionBehavior};

use crate::command::{Writable, writable};
use crate::source::parse_run;
use crate::{Shared, disposition, stop};

/// When sweeps first saw each live run waiting with no turn of its own
/// ended, by `(session, run)`.
#[derive(Default)]
pub struct Seen(Mutex<HashMap<(String, RunSeq), i64>>);

/// How often the sweep runs.
const EVERY: Duration = Duration::from_secs(60);

/// Sweeps every [`EVERY`] while chasmd runs, once recovery has finished.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-idle-stop".into())
        .spawn(move || {
            loop {
                thread::sleep(EVERY);
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if !shared.state().global_blockers().is_empty() {
                    continue;
                }
                if let Err(e) = sweep(&shared, crate::now_ms()) {
                    eprintln!("chasmd: cannot stop idle agents: {e}");
                }
            }
        });
}

/// Why a live run is not stopped however long it idles, if it isn't;
/// `continuing` if `agents.auto_continue` is on.
fn veto(live: &LiveState, run: RunSeq, now: i64, continuing: bool) -> Option<&'static str> {
    if live.run != (RunState::Running { run }) {
        return Some("its run isn't the one running");
    }
    if !matches!(live.turn, TurnState::Idle {}) {
        return Some("a turn runs");
    }
    if !live.open_requests.is_empty() {
        return Some("a request is open");
    }
    if live.tasks.iter().any(|t| t.status == TaskStatus::Running) {
        return Some("a background task runs");
    }
    if live.provider_session.is_none() {
        return Some("it named no provider session to resume");
    }
    if live
        .rate_limit_rejection
        .as_ref()
        .is_some_and(|ep| ep.run == run && ep.active_at(now))
    {
        return Some("it waits for a rate limit to reset");
    }
    if continuing && crate::auto_continue::pending(live, run, now) {
        return Some("chasm is to continue the turn its rate limit failed");
    }
    None
}

/// When run `run` started idling: its latest turn's end if that was in
/// this run, else when a sweep first saw it waiting; or the reset of a
/// rate limit it waited for, if later, which leaves
/// [`crate::auto_continue`] time to continue it.
fn idle_since(live: &LiveState, session: &str, run: RunSeq, seen: &Seen, now: i64) -> i64 {
    let reset = (live.rate_limit_rejection.as_ref())
        .filter(|ep| ep.run == run)
        .and_then(|ep| ep.resets_at_ms)
        .unwrap_or(i64::MIN);
    turn_idle_since(live, session, run, seen, now).max(reset)
}

fn turn_idle_since(live: &LiveState, session: &str, run: RunSeq, seen: &Seen, now: i64) -> i64 {
    let mut seen = seen.0.lock().unwrap_or_else(|e| e.into_inner());
    match &live.last_turn_end {
        Some(end) if end.turn.run == run && Some(end.turn) <= live.last_turn => {
            seen.remove(&(session.to_owned(), run));
            end.at_ms
        }
        _ => *seen.entry((session.to_owned(), run)).or_insert(now),
    }
}

/// The latest prompt or raw write to `session` chasm has queued for its
/// agent: one queued after this was read is something the agent may yet
/// need its process for.
pub(crate) fn writes_mark(db: &Connection, session: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM outbox \
         WHERE session_id = ?1 AND kind IN ('user', 'raw')",
        [session],
        |r| r.get(0),
    )
}

/// The sessions whose current run is live and not being stopped.
pub(crate) fn candidates(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = db.prepare(
        "SELECT s.session_id, s.current_run FROM sessions s \
         WHERE s.current_run IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM runs r \
             WHERE r.session_id = s.session_id AND r.run_id = s.current_run) \
         AND NOT EXISTS (SELECT 1 FROM stop_intents i \
             WHERE i.session_id = s.session_id AND i.run_id = s.current_run)",
    )?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// One sweep at `now`: stops the runs idle for `agents.idle_stop`, and
/// returns their sessions.
pub fn sweep(shared: &Arc<Shared>, now: i64) -> Result<Vec<String>, String> {
    let Some(period) = shared.settings.config().agents.idle_stop else {
        return Ok(Vec::new());
    };
    let period = i64::try_from(period.as_millis()).unwrap_or(i64::MAX);
    let continuing = shared.settings.config().agents.auto_continue;
    let candidates = candidates(&shared.db()).map_err(|e| e.to_string())?;
    let mut live_runs = HashSet::new();
    let mut stopped = Vec::new();
    for (session, run) in candidates {
        let Some(seq) = parse_run(&run) else {
            continue;
        };
        live_runs.insert((session.clone(), seq));
        // One session's trouble doesn't keep the others running.
        let live = match shared.engine().live(&session) {
            Ok(live) => live,
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot check it for idling: {e}");
                continue;
            }
        };
        if veto(&live, seq, now, continuing).is_some() {
            shared
                .idle_seen
                .0
                .lock()
                .unwrap()
                .remove(&(session.clone(), seq));
            continue;
        }
        if now.saturating_sub(idle_since(&live, &session, seq, &shared.idle_seen, now)) < period {
            continue;
        }
        match stop_idle(shared, &session, &run, seq, now, period, continuing) {
            Ok(true) => stopped.push(session),
            Ok(false) => {}
            Err(e) => eprintln!("chasmd: session {session}: cannot stop it for idling: {e}"),
        }
    }
    // Forget runs that ended or were stopped.
    (shared.idle_seen.0.lock().unwrap()).retain(|k, _| live_runs.contains(k));
    Ok(stopped)
}

/// Stops run `run` of `session`, idle long enough, if nothing that could
/// need it has turned up: whether it did.
fn stop_idle(
    shared: &Arc<Shared>,
    session: &str,
    run: &str,
    seq: RunSeq,
    now: i64,
    period: i64,
    continuing: bool,
) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    if !shared.state().session_blockers(session).is_empty() || shared.resuming(session) {
        return Ok(false);
    }
    // Read again, just before deciding: a turn or request may have
    // started since the sweep looked. A write queued after the mark is
    // one this read may not show yet.
    let mark = writes_mark(&shared.db(), session).map_err(sql)?;
    let live = shared.engine().live(session)?;
    if veto(&live, seq, now, continuing).is_some()
        || now.saturating_sub(idle_since(&live, session, seq, &shared.idle_seen, now)) < period
    {
        return Ok(false);
    }
    let requested = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let st = shared.state();
        let busy: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 AND run_id = ?2 \
                 AND status = 'pending' AND kind IN ('user', 'raw')) \
                 OR EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
                [session, run],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if busy
            || writes_mark(&tx, session).map_err(sql)? != mark
            || crate::scheduler::in_flight(&tx, session, run, live.last_turn).map_err(sql)?
            || disposition::is_archived(&tx, session).map_err(sql)?
            || crate::worktree::holds(&tx, session).map_err(sql)?
            || crate::removal::holds_session(&tx, session).map_err(sql)?
            || crate::rewind::stepping(&tx, session).map_err(sql)?
            || !matches!(
                writable(&tx, &st, session, seq).map_err(sql)?,
                Writable::Yes(_)
            )
        {
            return Ok(false);
        }
        let requested = stop::request_idle(&tx, session, run, now)?;
        drop(st);
        tx.commit().map_err(sql)?;
        requested
    };
    if !matches!(requested, stop::Requested::Accepted) {
        return Ok(false);
    }
    eprintln!("chasmd: session {session}: stopping run {run}, idle since the period ran out");
    stop::requested(shared, session, run);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use chasm_model::{RateLimitEpisode, TaskId, TaskKind, TaskState, TurnEnd, TurnId, TurnOutcome};

    use super::*;

    fn idle(run: RunSeq) -> LiveState {
        LiveState {
            run: RunState::Running { run },
            provider_session: Some("p".into()),
            ..LiveState::default()
        }
    }

    /// An idle run is stopped unless something could still need it.
    #[test]
    fn a_run_is_vetoed_while_anything_could_need_it() {
        let run = RunSeq(2);
        assert_eq!(veto(&idle(run), run, 0, false), None);
        assert!(veto(&idle(run), RunSeq(3), 0, false).is_some());

        let mut live = idle(run);
        live.provider_session = None;
        assert!(veto(&live, run, 0, false).is_some());

        let mut live = idle(run);
        live.turn = TurnState::Running {
            turn: TurnId { run, n: 1 },
            cause: chasm_model::TurnCause::Resume {},
            since_ms: 0,
            work: chasm_model::WorkClock::start(0),
        };
        assert_eq!(veto(&live, run, 0, false), Some("a turn runs"));

        let mut live = idle(run);
        let task = |status| TaskState {
            started_ms: None,
            backgrounded: false,
            id: TaskId("t".into()),
            kind: TaskKind::Bash,
            description: String::new(),
            status,
            item: None,
            parent: None,
            model: None,
            agent_type: None,
            progress: Default::default(),
            tape: Default::default(),
        };
        live.tasks = vec![task(TaskStatus::Completed), task(TaskStatus::Running)];
        assert_eq!(veto(&live, run, 0, false), Some("a background task runs"));
        live.tasks.pop();
        assert_eq!(veto(&live, run, 0, false), None);

        let mut live = idle(run);
        live.rate_limit_rejection = Some(RateLimitEpisode {
            run,
            offset: 0,
            since_ms: 0,
            resets_at_ms: Some(100),
        });
        assert!(veto(&live, run, 99, false).is_some());
        assert_eq!(veto(&live, run, 100, false), None);
        // Past the reset, while chasm may still continue the turn the
        // limit failed.
        let turn = TurnId { run, n: 1 };
        live.last_turn = Some(turn);
        live.last_turn_end = Some(TurnEnd {
            turn,
            outcome: TurnOutcome::Error {
                message: "limit".into(),
            },
            since_ms: 0,
            at_ms: 1,
        });
        let late = 100 + crate::auto_continue::MAX_LATE.as_millis() as i64;
        assert!(veto(&live, run, 100, true).is_some());
        assert!(veto(&live, run, late - 1, true).is_some());
        assert_eq!(veto(&live, run, late, true), None);
        assert_eq!(veto(&live, run, 100, false), None);
    }

    /// A run idles from its latest turn's end, or from when it was first
    /// seen waiting if no turn of it ended.
    #[test]
    fn a_run_idles_from_its_latest_turn_or_from_first_seen() {
        let run = RunSeq(2);
        let seen = Seen::default();
        let mut live = idle(run);
        assert_eq!(idle_since(&live, "s", run, &seen, 10), 10);
        assert_eq!(idle_since(&live, "s", run, &seen, 50), 10);
        let turn = TurnId { run, n: 1 };
        live.last_turn = Some(turn);
        live.last_turn_end = Some(TurnEnd {
            turn,
            outcome: TurnOutcome::Completed {},
            since_ms: 20,
            at_ms: 30,
        });
        assert_eq!(idle_since(&live, "s", run, &seen, 60), 30);
        // A turn of an earlier run doesn't count.
        assert_eq!(idle_since(&live, "s", RunSeq(3), &seen, 70), 70);
        // A rate limit's reset counts as the start, if later.
        live.rate_limit_rejection = Some(RateLimitEpisode {
            run,
            offset: 0,
            since_ms: 25,
            resets_at_ms: Some(40),
        });
        assert_eq!(idle_since(&live, "s", run, &seen, 80), 40);
    }
}
