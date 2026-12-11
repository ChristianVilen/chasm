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
//! It isn't continued if the user sent anything since the rejection or a
//! prompt waits, a turn runs or a request is open, the session is archived
//! or snoozed, its run is being stopped, or the reset is more than
//! [`MAX_LATE`] past, as for a machine that slept through it. Sessions are
//! continued at most one per [`STAGGER`], so many limits resetting at once
//! don't all ask the provider in the same moment.

use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::{
    ActionId, ChasmSource, LiveState, PromptSource, RateLimitEpisode, RunSeq, RunState, TurnOutcome,
    TurnState,
};
use chasm_protocol::SendMode;
use rusqlite::{OptionalExtension, TransactionBehavior};

use crate::command::{Writable, writable};
use crate::source::parse_run;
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

/// When the latest session was continued, in ms. Held through a pass, so
/// passes take turns.
#[derive(Default)]
pub struct Pace(Mutex<Option<i64>>);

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
                if let Err(e) = pass(&shared, crate::now_ms()) {
                    eprintln!("chasmd: cannot continue rate-limited agents: {e}");
                }
            }
        });
}

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// The rejection episode of run `run` that failed its latest turn, with a
/// known reset, if one did; `run` still running and waiting for a prompt.
fn failed(live: &LiveState, run: RunSeq) -> Option<(&RateLimitEpisode, i64)> {
    let ep = live.rate_limit_rejection.as_ref()?;
    let reset = ep.resets_at_ms?;
    if ep.run != run
        || live.run != (RunState::Running { run })
        || !matches!(live.turn, TurnState::Idle {})
        || !live.open_requests.is_empty()
    {
        return None;
    }
    let end = live.last_turn_end.as_ref()?;
    let failed = end.turn.run == run
        && Some(end.turn) <= live.last_turn
        && end.at_ms >= ep.since_ms
        && matches!(end.outcome, TurnOutcome::Error { .. });
    failed.then_some((ep, reset))
}

/// The rejection episode of run `run` whose failed turn is due to be
/// continued at `now`, if one is.
fn due(live: &LiveState, run: RunSeq, now: i64) -> Option<&RateLimitEpisode> {
    let (ep, reset) = failed(live, run)?;
    let window = reset.saturating_add(ms(SLACK))..reset.saturating_add(ms(MAX_LATE));
    window.contains(&now).then_some(ep)
}

/// Whether run `run` waits at `now` for chasm to continue the turn its
/// rate limit failed, before or once that is due.
pub(crate) fn pending(live: &LiveState, run: RunSeq, now: i64) -> bool {
    failed(live, run).is_some_and(|(_, reset)| now < reset.saturating_add(ms(MAX_LATE)))
}

/// One pass at `now`: continues the first session due, unless one was
/// continued less than [`STAGGER`] before, and returns it.
pub fn pass(shared: &Arc<Shared>, now: i64) -> Result<Option<String>, String> {
    if !shared.settings.config().agents.auto_continue {
        return Ok(None);
    }
    let mut pace = shared
        .continue_pace
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A pass as of another time than the last's isn't held back by it.
    if pace.is_some_and(|last| (last..last.saturating_add(ms(STAGGER))).contains(&now)) {
        return Ok(None);
    }
    let candidates = crate::idle_stop::candidates(&shared.db()).map_err(|e| e.to_string())?;
    for (session, run) in candidates {
        let Some(seq) = parse_run(&run) else {
            continue;
        };
        // One session's trouble doesn't hold back the others.
        let live = match shared.engine().live(&session) {
            Ok(live) => live,
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot check it to continue: {e}");
                continue;
            }
        };
        if due(&live, seq, now).is_none() {
            continue;
        }
        match continue_turn(shared, &session, &run, seq, now) {
            Ok(true) => {
                *pace = Some(now);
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
fn continue_turn(
    shared: &Arc<Shared>,
    session: &str,
    run_id: &str,
    run: RunSeq,
    now: i64,
) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    if !shared.state().session_blockers(session).is_empty() || shared.resuming(session) {
        return Ok(false);
    }
    // Read again, just before deciding: a prompt may have been sent, or
    // the limit reported again, since the pass looked. A write queued
    // after the mark is one this read may not show yet.
    let mark = crate::idle_stop::writes_mark(&shared.db(), session).map_err(sql)?;
    let live = shared.engine().live(session)?;
    let Some(ep) = due(&live, run, now) else {
        return Ok(false);
    };
    // The attention cause the episode raises, so one row per episode.
    let cause = format!("limit:{session}:{}:{}", ep.run, ep.offset);
    {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let continued = tx
            .query_row(
                "SELECT 1 FROM auto_continues WHERE cause_id = ?1",
                [&cause],
                |_| Ok(()),
            )
            .optional()
            .map_err(sql)?
            .is_some();
        let sent_since: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
                 AND (status = 'queued' OR queued_at >= ?2)) \
                 OR EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 \
                 AND status = 'pending' AND kind IN ('user', 'raw')) \
                 OR EXISTS (SELECT 1 FROM stop_intents WHERE session_id = ?1 AND run_id = ?3)",
                rusqlite::params![session, ep.since_ms, run_id],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let st = shared.state();
        if continued
            || sent_since
            || crate::idle_stop::writes_mark(&tx, session).map_err(sql)? != mark
            || crate::scheduler::in_flight(&tx, session, run_id, live.last_turn).map_err(sql)?
            || disposition::read(&tx, session).map_err(sql)?.set_aside()
            || crate::worktree::holds(&tx, session).map_err(sql)?
            || crate::removal::holds_session(&tx, session).map_err(sql)?
            || crate::rewind::stepping(&tx, session).map_err(sql)?
            || !matches!(
                writable(&tx, &st, session, run).map_err(sql)?,
                Writable::Yes(_)
            )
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
            rusqlite::params![cause, session, action.to_string(), crate::now_ms()],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
    }
    eprintln!("chasmd: session {session}: continuing the turn its rate limit failed");
    shared.poke(session);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use chasm_model::{TurnEnd, TurnId};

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
        assert!(due(&live, run, RESET).is_none());
        let from = RESET + ms(SLACK);
        assert!(due(&live, run, from - 1).is_none());
        assert_eq!(due(&live, run, from).map(|ep| ep.offset), Some(7));
        assert!(due(&live, run, RESET + ms(MAX_LATE)).is_none());
        assert!(due(&live, RunSeq(3), from).is_none(), "another run");
    }

    /// Only a turn that failed after the rejection, and is the latest, is
    /// continued; nor while a turn runs, or with no reset time.
    #[test]
    fn only_the_latest_turn_failed_by_the_limit_is_due() {
        let run = RunSeq(2);
        let now = RESET + ms(SLACK);

        let mut live = limited(run);
        live.last_turn_end.as_mut().unwrap().outcome = TurnOutcome::Completed {};
        assert!(due(&live, run, now).is_none(), "it completed");

        let mut live = limited(run);
        live.last_turn_end.as_mut().unwrap().at_ms = 19;
        assert!(due(&live, run, now).is_none(), "it ended before");

        // A turn a refused steer superseded ends before the steer's turn.
        let mut live = limited(run);
        live.last_turn = Some(TurnId { run, n: 2 });
        assert!(due(&live, run, now).is_some(), "a refused steer came later");

        let mut live = limited(run);
        live.turn = TurnState::Running {
            turn: TurnId { run, n: 2 },
            cause: chasm_model::TurnCause::Resume {},
            since_ms: now,
            work: chasm_model::WorkClock::start(now),
        };
        assert!(due(&live, run, now).is_none(), "a turn runs");

        let mut live = limited(run);
        live.rate_limit_rejection.as_mut().unwrap().resets_at_ms = None;
        assert!(due(&live, run, now).is_none(), "no reset time");
    }
}
