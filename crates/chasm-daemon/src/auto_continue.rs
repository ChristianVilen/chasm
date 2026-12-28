//! Continuing turns a rate limit failed once it resets
//! (`agents.auto_continue`).
//!
//! A session's turn that ended in an error while its run's rate limit
//! rejected it, with the provider's reset time known, gets one prompt from
//! chasm, [`TEXT`], once the reset is [`SLACK`] past. The prompt queues as
//! the user's would and shows in the timeline as sent by chasm
//! ([`PromptSource::Chasm`]). Each rejection episode is continued at
//! most once, as `auto_continues` records in the transaction that queues
//! the prompt.
//!
//! The run may have ended meanwhile, as when the machine restarted: the
//! prompt then resumes the session in a new run, as the user's would.
//!
//! It isn't continued if the user sent anything since the rejection or a
//! prompt waits, a turn runs or a request is open, the session is archived
//! or snoozed, its run was stopped by the user, or the reset is more than
//! [`MAX_LATE`] past, as for a machine that slept through it: the user may
//! have moved on. Nobody has in an automation's run that isn't over, which is
//! continued however late it is ([`any_time`]). Sessions are
//! continued at most one per [`STAGGER`], so many limits resetting at once
//! don't all ask the provider in the same moment.

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::{
    ActionId, ChasmSource, LiveState, PromptSource, RateLimitEpisode, RunOutcome, RunSeq, RunState,
    SessionId,
};
use chasm_protocol::SendMode;
use rusqlite::{Connection, TransactionBehavior};

use crate::command::{Writable, writable};
use crate::{Shared, disposition};

/// What chasm sends.
pub const TEXT: &str = "Continue where you left off.";

/// How long after the reset a session is continued: providers' clocks
/// and resets aren't exact.
pub const SLACK: Duration = Duration::from_secs(10);

/// The least time between two sessions continued.
pub const STAGGER: Duration = Duration::from_secs(5);

/// How long after the reset a session is still continued.
pub const MAX_LATE: Duration = Duration::from_secs(60 * 60);

/// How often a pass runs.
const EVERY: Duration = Duration::from_secs(5);

/// When the latest session was continued, in ms. Passes take turns through
/// `in_flight` + `done`, without holding the mutex across DB or actor I/O.
#[derive(Default)]
pub struct Pace {
    state: Mutex<PaceState>,
    done: Condvar,
}

#[derive(Default)]
struct PaceState {
    last: Option<i64>,
    in_flight: bool,
}

/// Reservation held for the duration of one pass; releases `in_flight` on
/// drop (including errors and panics) and wakes all waiting passes so the
/// mutex is never held across I/O and no waiter can be stranded.
struct PaceGuard<'a> {
    pace: &'a Pace,
    continued_at: Option<i64>,
}

impl Pace {
    /// Waits for any in-flight pass, reads `now` after acquiring the turn,
    /// checks [`STAGGER`], and marks this pass in flight without holding the
    /// mutex after returning.
    fn begin(&self, mut now: impl FnMut() -> i64) -> Option<(PaceGuard<'_>, i64)> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.in_flight {
            state = self.done.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        let current = now();
        // A pass as of another time than the last's isn't held back by it.
        if state
            .last
            .is_some_and(|last| (last..last.saturating_add(ms(STAGGER))).contains(&current))
        {
            return None;
        }
        state.in_flight = true;
        Some((
            PaceGuard {
                pace: self,
                continued_at: None,
            },
            current,
        ))
    }
}

impl PaceGuard<'_> {
    fn record(mut self, now: i64) {
        self.continued_at = Some(now);
    }
}

impl Drop for PaceGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.pace.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(now) = self.continued_at {
            state.last = Some(now);
        }
        state.in_flight = false;
        self.pace.done.notify_all();
    }
}

/// Passes every [`EVERY`] while chasmd runs, once recovery has finished.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-auto-continue".into())
        .spawn(move || {
            loop {
                thread::sleep(EVERY);
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if !shared.state().global_blockers().is_empty() {
                    continue;
                }
                if let Err(e) = pass(&shared, None) {
                    eprintln!("chasmd: cannot continue rate-limited agents: {e}");
                }
            }
        });
}

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// The rejection episode whose failed turn is due to be continued at
/// `now`, if one is.
fn due(live: &LiveState, now: i64, any_time: bool) -> Option<&RateLimitEpisode> {
    let (ep, reset) = live.limited_turn()?;
    let from = reset.saturating_add(ms(SLACK));
    (from <= now && (any_time || now < latest(reset))).then_some(ep)
}

/// Whether the session waits at `now` for chasm to continue the turn its
/// rate limit failed, before or once that is due.
pub(crate) fn soon(live: &LiveState, now: i64) -> bool {
    (live.limited_turn()).is_some_and(|(_, reset)| now < latest(reset))
}

/// [`soon`], or later than that for one that is continued at [`any_time`].
pub(crate) fn pending(
    db: &Connection,
    config: &chasm_config::Config,
    session: &str,
    live: &LiveState,
    now: i64,
) -> rusqlite::Result<bool> {
    let Some((ep, _)) = live.limited_turn() else {
        return Ok(false);
    };
    Ok(soon(live, now)
        || any_time(db, session)?
            && !continued(db, session, ep)?
            && !sent_since(db, session, ep)?
            && crate::command::startable_now(db, config, session)?.is_ok())
}

/// Whether `session` is the chat of an automation's run that isn't over.
pub(crate) fn any_time(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT 1 FROM automation_runs WHERE session_id = ?1 AND ended_ms IS NULL")?
        .exists([session])
}

/// The attention cause `ep` raises, so one row per episode.
fn cause(session: &str, ep: &RateLimitEpisode) -> String {
    format!("limit:{session}:{}:{}", ep.run, ep.offset)
}

/// Whether the turn `ep` failed was continued already.
fn continued(db: &Connection, session: &str, ep: &RateLimitEpisode) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT 1 FROM auto_continues WHERE cause_id = ?1")?
        .exists([cause(session, ep)])
}

/// Whether anything was sent to `session` since `ep`, or waits to be.
fn sent_since(db: &Connection, session: &str, ep: &RateLimitEpisode) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
         AND (status = 'queued' OR queued_at >= ?2)) \
         OR EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 \
         AND status = 'pending' AND kind IN ('user', 'raw'))",
        rusqlite::params![session, ep.since_ms],
        |r| r.get(0),
    )
}

/// Whether the latest run was stopped, or is being stopped, for anything
/// but chasm's own idling, restart or rewind of it; `stopped` are the runs
/// a stop was asked for ([`crate::stop::stopped_runs`]).
pub(crate) fn stopped(live: &LiveState, stopped: &[RunSeq]) -> bool {
    match &live.run {
        RunState::NotStarted {} => false,
        RunState::Running { run } => stopped.contains(run),
        RunState::Ended { run, outcome, .. } => {
            stopped.contains(run)
                && !matches!(
                    outcome,
                    RunOutcome::IdleStopped {}
                        | RunOutcome::Restarted {}
                        | RunOutcome::Rewound { .. }
                )
        }
    }
}

/// The sessions whose failed turn waits to be continued, as their rows were
/// last built: where a pass looks for those whose run has ended, without
/// reading every session there ever was.
#[derive(Default)]
pub struct Waiting(Mutex<BTreeSet<String>>);

impl Waiting {
    pub(crate) fn set(&self, session: SessionId, waits: bool) {
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match waits {
            true => sessions.insert(session.to_string()),
            false => sessions.remove(&session.to_string()),
        };
    }

    fn sessions(&self) -> BTreeSet<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Until when a turn its rate limit failed, resetting at `reset`, may
/// still be continued.
pub(crate) fn latest(reset: i64) -> i64 {
    reset.saturating_add(ms(MAX_LATE))
}

/// One pass: continues the first session due, unless one was continued less
/// than [`STAGGER`] before, and returns it. When `now_ms` is `None`, reads
/// the wall clock after acquiring the turn and again when recording the
/// continuation so slow passes and queued callers respect [`STAGGER`].
pub fn pass(shared: &Arc<Shared>, now_ms: Option<i64>) -> Result<Option<String>, String> {
    if !shared.settings.config().agents.auto_continue {
        return Ok(None);
    }
    let Some((pace, now)) = shared
        .continue_pace
        .begin(|| now_ms.unwrap_or_else(crate::now_ms))
    else {
        return Ok(None);
    };
    let running = crate::idle_stop::candidates(&shared.db()).map_err(|e| e.to_string())?;
    let mut candidates = shared.limited.sessions();
    candidates.extend(running.into_iter().map(|(session, _)| session));
    for session in candidates {
        // One session's trouble doesn't hold back the others.
        let live = match shared.engine().live(&session) {
            Ok(live) => live,
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot check it to continue: {e}");
                continue;
            }
        };
        if live.limited_turn().is_none() {
            continue;
        }
        let any_time = shared.with_db(|db| any_time(db, &session));
        if due(&live, now, any_time.unwrap_or(false)).is_none() {
            continue;
        }
        match continue_turn(shared, &session, now) {
            Ok(true) => {
                pace.record(now_ms.unwrap_or_else(crate::now_ms));
                return Ok(Some(session));
            }
            Ok(false) => {}
            Err(e) => eprintln!("chasmd: session {session}: cannot continue it: {e}"),
        }
    }
    Ok(None)
}

/// Queues [`TEXT`] to `session`, whose turn a rate limit failed, unless
/// it was continued already or anything says it shouldn't be: whether it
/// was.
fn continue_turn(shared: &Arc<Shared>, session: &str, now: i64) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    if !shared.state().session_blockers(session).is_empty() || shared.resuming(session) {
        return Ok(false);
    }
    // Read again, just before deciding: a prompt may have been sent, or
    // the limit reported again, since the pass looked. A write queued
    // after the mark is one this read may not show yet.
    let mark = crate::idle_stop::writes_mark(&shared.db(), session).map_err(sql)?;
    let live = shared.engine().live(session)?;
    let any_time = shared.with_db(|db| any_time(db, session)).map_err(sql)?;
    let Some(ep) = due(&live, now, any_time) else {
        return Ok(false);
    };
    let (RunState::Running { run } | RunState::Ended { run, .. }) = live.run else {
        return Ok(false);
    };
    let run_id = &run.to_string();
    {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let st = shared.state();
        if continued(&tx, session, ep).map_err(sql)?
            || sent_since(&tx, session, ep).map_err(sql)?
            || crate::idle_stop::writes_mark(&tx, session).map_err(sql)? != mark
            || crate::scheduler::in_flight(&tx, session, run_id, live.last_turn).map_err(sql)?
            || disposition::read(&tx, session).map_err(sql)?.set_aside()
            || crate::automation::stopped(&tx, session).map_err(sql)?
            || crate::worktree::holds(&tx, session).map_err(sql)?
            || crate::removal::holds_session(&tx, session).map_err(sql)?
            || crate::rewind::stepping(&tx, session).map_err(sql)?
            || stopped(
                &live,
                &crate::stop::stopped_runs(&tx, session).map_err(sql)?,
            )
            || !takes_prompt(shared, &tx, &st, session, &live.run).map_err(sql)?
        {
            return Ok(false);
        }
        drop(st);
        let action = ActionId(ulid::Ulid::generate());
        crate::command::queue(
            &tx,
            crate::now_ms(),
            crate::command::Prompt {
                action_id: action,
                session,
                text: TEXT,
                attachments: &[],
                mode: SendMode::Queue,
                from: Some(PromptSource::Chasm {
                    reason: ChasmSource::RateLimit {},
                }),
            },
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO auto_continues (cause_id, session_id, action_id, at_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                cause(session, ep),
                session,
                action.to_string(),
                crate::now_ms()
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
    }
    eprintln!("chasmd: session {session}: continuing the turn its rate limit failed");
    shared.poke(session);
    Ok(true)
}

/// Whether a prompt queued now goes to `run`, the latest `session` showed,
/// or, once that has ended, resumes the session from it.
fn takes_prompt(
    shared: &Shared,
    tx: &Connection,
    st: &crate::State,
    session: &str,
    run: &RunState,
) -> rusqlite::Result<bool> {
    match run {
        RunState::NotStarted {} => Ok(false),
        RunState::Running { run } => {
            Ok(matches!(writable(tx, st, session, *run)?, Writable::Yes(_)))
        }
        RunState::Ended { run, .. } => {
            let run = run.to_string();
            let current: Option<String> = crate::session_row::current_run(tx, session)?;
            Ok(current.as_ref() == Some(&run)
                && crate::seal::ended(tx, session, &run)?.is_some()
                && !crate::stop::unfinished(tx, session, &run)?
                && crate::command::startable_now(tx, &shared.settings.config(), session)?.is_ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{TurnEnd, TurnId, TurnOutcome, TurnState};

    use super::*;

    const RESET: i64 = 1_000_000;

    fn limited(run: RunSeq) -> LiveState {
        let turn = TurnId { run, n: 1 };
        LiveState {
            run: RunState::Running { run },
            provider_session: Some("p".into()),
            last_turn: Some(turn),
            last_turn_end: Some(TurnEnd {
                turn,
                outcome: TurnOutcome::Error {
                    message: "limit".into(),
                },
                since_ms: 10,
                at_ms: 30,
            }),
            rate_limit_rejection: Some(RateLimitEpisode {
                run,
                offset: 7,
                since_ms: 20,
                resets_at_ms: Some(RESET),
            }),
            ..LiveState::default()
        }
    }

    /// A turn the limit failed is due once the reset is `SLACK` past, and
    /// until it is `MAX_LATE` past.
    #[test]
    fn a_failed_turn_is_due_from_just_after_the_reset() {
        let run = RunSeq(2);
        let live = limited(run);
        assert!(due(&live, RESET, false).is_none());
        let from = RESET + ms(SLACK);
        assert!(due(&live, from - 1, false).is_none());
        assert_eq!(due(&live, from, false).map(|ep| ep.offset), Some(7));
        assert!(due(&live, RESET + ms(MAX_LATE), false).is_none());
        assert!(due(&live, RESET + 9 * ms(MAX_LATE), true).is_some());
        assert!(due(&live, from - 1, true).is_none());

        // Whether its run still runs, or another took its place without a
        // turn, makes no difference.
        let mut live = limited(run);
        live.run = RunState::Running { run: RunSeq(3) };
        assert!(due(&live, from, false).is_some(), "restarted");
        live.run = RunState::Ended {
            run,
            outcome: RunOutcome::Exited {
                status: Some(0),
                signal: None,
            },
            at_ms: 40,
            cut_turn: None,
            cut_tasks: false,
        };
        assert!(due(&live, from, false).is_some(), "ended");
        assert!(due(&live, RESET + ms(MAX_LATE), false).is_none());
    }

    /// Only a turn that failed after the rejection, and is the latest, is
    /// continued; nor while a turn runs, or with no reset time.
    #[test]
    fn only_the_latest_turn_failed_by_the_limit_is_due() {
        let run = RunSeq(2);
        let now = RESET + ms(SLACK);

        let mut live = limited(run);
        live.last_turn_end.as_mut().unwrap().outcome = TurnOutcome::Completed {};
        assert!(due(&live, now, false).is_none(), "it completed");

        let mut live = limited(run);
        live.last_turn_end.as_mut().unwrap().at_ms = 19;
        assert!(due(&live, now, false).is_none(), "it ended before");

        // A turn a refused steer superseded ends before the steer's turn.
        let mut live = limited(run);
        live.last_turn = Some(TurnId { run, n: 2 });
        assert!(
            due(&live, now, false).is_some(),
            "a refused steer came later"
        );

        let mut live = limited(run);
        live.turn = TurnState::Running {
            turn: TurnId { run, n: 2 },
            cause: chasm_model::TurnCause::Resume {},
            since_ms: now,
            work: chasm_model::WorkClock::start(now),
        };
        assert!(due(&live, now, false).is_none(), "a turn runs");

        let mut live = limited(run);
        live.rate_limit_rejection.as_mut().unwrap().resets_at_ms = None;
        assert!(due(&live, now, false).is_none(), "no reset time");
    }

    #[test]
    fn pace_enforces_stagger_and_releases_mutex_during_pass() {
        use std::sync::mpsc;

        let pace = Arc::new(Pace::default());
        let now = 10_000;
        let (guard, _) = pace.begin(|| now).expect("first pass begins");

        // Mutex is not held while the pass is in flight.
        assert!(pace.state.try_lock().is_ok());

        // A concurrent pass waits for the first pass, then observes its
        // recorded timestamp and is held back by STAGGER.
        let (started_tx, started_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let pace_bg = pace.clone();
        let waiter = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let got = pace_bg.begin(|| now + ms(STAGGER) - 1).is_some();
            result_tx.send(got).unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Waiter blocks on `in_flight` while `guard` is alive.
        assert!(result_rx.recv_timeout(Duration::from_millis(30)).is_err());

        guard.record(now);
        assert!(!result_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        waiter.join().unwrap();

        // Exactly `last + STAGGER` and earlier synthetic times are eligible.
        assert!(pace.begin(|| now).is_none());
        assert!(pace.begin(|| now + ms(STAGGER) - 1).is_none());
        let (g, _) = pace
            .begin(|| now - 1)
            .expect("earlier synthetic time allowed");
        drop(g); // Unsuccessful pass must not overwrite `last` or block STAGGER.
        assert!(pace.begin(|| now + 1).is_none());

        let (g, _) = pace
            .begin(|| now + ms(STAGGER))
            .expect("at STAGGER boundary");
        drop(g);
    }

    #[test]
    fn pace_rereads_clock_after_waiting_and_on_slow_pass() {
        use std::sync::atomic::{AtomicI64, Ordering};
        use std::sync::mpsc;

        let clock = Arc::new(AtomicI64::new(10_000));
        let pace = Arc::new(Pace::default());
        let (guard, started_at) = pace
            .begin(|| clock.load(Ordering::SeqCst))
            .expect("pass A begins");
        assert_eq!(started_at, 10_000);

        // Pass B arrives while A is still running.
        let (waiting_tx, waiting_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let pace_b = pace.clone();
        let clock_b = clock.clone();
        let tb = thread::spawn(move || {
            waiting_tx.send(()).unwrap();
            let got = pace_b.begin(|| clock_b.load(Ordering::SeqCst)).is_some();
            result_tx.send(got).unwrap();
        });
        waiting_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(result_rx.recv_timeout(Duration::from_millis(25)).is_err());

        // Pass A takes longer than STAGGER (6s) and records its completion time.
        clock.store(16_000, Ordering::SeqCst);
        guard.record(clock.load(Ordering::SeqCst));

        // Pass B re-reads the clock (16_000) after acquiring the turn and is
        // staggered rather than running back-to-back.
        assert!(!result_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        tb.join().unwrap();

        // Still staggered at 20_999, eligible at 21_000.
        clock.store(20_999, Ordering::SeqCst);
        assert!(pace.begin(|| clock.load(Ordering::SeqCst)).is_none());
        clock.store(21_000, Ordering::SeqCst);
        let (g, ts) = pace
            .begin(|| clock.load(Ordering::SeqCst))
            .expect("eligible after STAGGER from completion");
        assert_eq!(ts, 21_000);
        drop(g);
    }

    #[test]
    fn pace_wakes_all_waiters_when_first_waiter_is_staggered() {
        use std::sync::{Barrier, mpsc};

        let pace = Arc::new(Pace::default());
        let now = 20_000;
        let (first, _) = pace.begin(|| now).expect("pass A begins");

        // Two concurrent waiters: B falls inside STAGGER after A records `now`,
        // while C is outside STAGGER and must still wake and proceed even if B
        // wakes first and returns `None`.
        let ready = Arc::new(Barrier::new(3));
        let (b_tx, b_rx) = mpsc::channel();
        let (c_tx, c_rx) = mpsc::channel();
        let pace_b = pace.clone();
        let ready_b = ready.clone();
        let tb = thread::spawn(move || {
            ready_b.wait();
            b_tx.send(pace_b.begin(|| now + 1_000).is_some()).unwrap();
        });
        let pace_c = pace.clone();
        let ready_c = ready.clone();
        let tc = thread::spawn(move || {
            ready_c.wait();
            let got = pace_c.begin(|| now + ms(STAGGER)).is_some();
            c_tx.send(got).unwrap();
        });

        ready.wait();
        // Give both waiters a moment to park in `done.wait`.
        assert!(b_rx.recv_timeout(Duration::from_millis(25)).is_err());
        assert!(c_rx.recv_timeout(Duration::from_millis(25)).is_err());

        first.record(now);

        assert!(!b_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(c_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        tb.join().unwrap();
        tc.join().unwrap();
    }

    #[test]
    fn pace_recovers_if_in_flight_pass_panics() {
        let pace = Arc::new(Pace::default());
        let pace_panic = pace.clone();
        let handle = thread::spawn(move || {
            let (_guard, _) = pace_panic.begin(|| 5000).unwrap();
            panic!("simulated pass failure");
        });
        assert!(handle.join().is_err());

        // Subsequent passes still begin and no stagger window was consumed.
        let (guard, _) = pace.begin(|| 5000).expect("panic cleared in_flight");
        guard.record(5000);
        assert!(pace.begin(|| 5000).is_none());
    }
}
