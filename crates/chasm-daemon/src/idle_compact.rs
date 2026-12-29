//! Compacting large idle chats shortly before their prompt cache expires
//! (`agents.idle_compact`).
//!
//! Runs on the schedule deadline thread ([`crate::schedule`]), so sleep holds
//! (`AFTER_SLEEP`) and wall-clock jumps apply automatically. Only harnesses
//! whose driver supplies a compaction window and write (currently Claude Code
//! with a 1-hour prompt cache) are considered, and only while the agent's
//! process is still running.
//!
//! The compaction is sent as an outbox intent under
//! [`IntentId::idle_compact`](crate::outbox::IntentId::idle_compact) rather
//! than as a `prompts` row: it takes no checkpoint, carries no findings or
//! notes, and is tagged with a deterministic idle-compaction UUID so the
//! mapper and reducer keep it quiet (no unread/done/notification/sidebar
//! movement/coordinator report/last-active change/end-of-turn snapshot).
//! Sharing `compact:` with manual compactions ensures
//! [`crate::scheduler::in_flight`] holds any concurrent user prompt until the
//! compaction settles, so no prompt is lost or reordered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chasm_model::{ChildStatus, LiveState, RunSeq, RunState, TaskStatus, TurnEnd, TurnState};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::command::{self, Writable, turn_key, writable};
use crate::harness::{HarnessDriver, IdleCompactWindow};
use crate::outbox::{self, EnqueueError, Intent, IntentId};
use crate::schedule::TICK;
use crate::source::parse_run;
use crate::{Shared, disposition, idle_stop};

/// Worktrees recently merged in this daemon lifetime, keyed by canonical path.
/// Lets `--keep` merges (which leave no row in `merged_worktrees`) skip idle
/// compaction for the worker turn that merged them while remaining eligible if
/// the user starts a later turn in the same worktree.
#[derive(Default)]
pub struct Merged(Mutex<HashMap<PathBuf, i64>>);

impl Merged {
    pub(crate) fn note(&self, path: &Path, at_ms: i64) {
        let key = chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, at_ms);
    }

    fn merged_at(&self, cwd: &Path) -> Option<i64> {
        let key = chasm_core::os::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(merged, _)| key.starts_with(merged))
            .map(|(_, at)| *at)
            .max()
    }
}

/// One pass at `now` (Unix ms): compacts any eligible idle run whose cache is
/// in its warm compaction window, and returns how long until the next run
/// could fall due (capped at [`TICK`]).
pub fn pass(shared: &Arc<Shared>, now: i64) -> Result<Duration, String> {
    let config = shared.settings.config();
    if !config.agents.idle_compact {
        return Ok(TICK);
    }
    let continuing = config.agents.auto_continue;
    let candidates = idle_stop::candidates(&shared.db()).map_err(|e| e.to_string())?;
    let mut next_wait = TICK;
    for (session, run) in candidates {
        let Some(seq) = parse_run(&run) else {
            continue;
        };
        let driver = match crate::harness::session_driver(&shared.db(), &session) {
            Ok(driver) => driver,
            Err(_) => continue,
        };
        // Skip harnesses without idle compaction before touching session actors.
        if driver.idle_compact("probe").is_none() {
            continue;
        }
        if !shared.state().session_blockers(&session).is_empty()
            || shared.resuming(&session)
            || shared.engine().secrets.active(&session)
        {
            continue;
        }
        let snapshot = match shared.engine().snapshot(&session) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot check it for idle compaction: {e}");
                continue;
            }
        };
        let Some((end, tokens)) = eligible_live(&snapshot.live, seq, now, continuing) else {
            continue;
        };
        let Some(window) = driver.idle_compact_window(end.at_ms, tokens, snapshot.prompt_cache)
        else {
            continue;
        };
        if now >= window.latest_ms {
            // The warm window was missed (sleep, downtime, or enabled late).
            continue;
        }
        if now < window.start_ms {
            let until = Duration::from_millis(u64::try_from(window.start_ms - now).unwrap_or(0));
            next_wait = next_wait.min(until);
            continue;
        }
        match compact_idle(shared, driver, &session, &run, seq, now, continuing) {
            Ok(true) => {}
            Ok(false) => {}
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot compact while idle: {e}");
            }
        }
    }
    Ok(next_wait)
}

/// Checks live-state rules for idle compaction, returning the ended turn and
/// measured context size when nothing in `live` vetoes compaction.
fn eligible_live(
    live: &LiveState,
    run: RunSeq,
    now: i64,
    continuing: bool,
) -> Option<(&TurnEnd, u64)> {
    if live.run != (RunState::Running { run }) {
        return None;
    }
    if !matches!(live.turn, TurnState::Idle {}) {
        return None;
    }
    if !live.open_requests.is_empty()
        || !live.sending_back.is_empty()
        || !live.pending_questions.is_empty()
    {
        return None;
    }
    if live.tasks.iter().any(|t| t.status == TaskStatus::Running)
        || live
            .children
            .iter()
            .any(|c| matches!(c.status, ChildStatus::Working))
    {
        return None;
    }
    if live
        .rate_limit_rejection
        .as_ref()
        .is_some_and(|ep| ep.active_at(now))
    {
        return None;
    }
    if continuing && crate::auto_continue::soon(live, now) {
        return None;
    }
    let end = live.last_turn_end.as_ref()?;
    if end.turn.run != run || Some(end.turn) != live.last_turn {
        return None;
    }
    let tokens = live.context.as_ref()?.tokens?;
    Some((end, tokens))
}

/// Whether `session` has a non-blank draft in its composer (text, attachments,
/// or attached browser/device notes).
fn has_composer_draft(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    Ok(command::draft(tx, session)?.is_some_and(|d| !d.is_blank()))
}

/// Whether `session` has a live wake-up pending or due before `before_ms`,
/// whose turn will renew the prompt cache.
fn has_wakeup_before(tx: &Connection, session: &str, before_ms: i64) -> rusqlite::Result<bool> {
    tx.prepare_cached(
        "SELECT EXISTS ( \
           SELECT 1 FROM schedules \
           WHERE kind = 'heartbeat' AND session_id = ?1 AND ended IS NULL \
             AND (pending_ms IS NOT NULL \
               OR (next_ms IS NOT NULL AND next_ms < ?2 \
                 AND (expires_ms IS NULL OR next_ms < expires_ms))) \
         )",
    )?
    .query_row(rusqlite::params![session, before_ms], |r| r.get(0))
}

/// Whether `session` is a worker whose work is already merged, whose worktree
/// is being removed, or whose automation run has already ended.
fn is_finished_worker(
    tx: &Connection,
    shared: &Shared,
    session: &str,
    turn_since_ms: i64,
) -> rusqlite::Result<bool> {
    let merged_pending: bool = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM merged_worktrees WHERE session_id = ?1)")?
        .query_row([session], |r| r.get(0))?;
    if merged_pending {
        return Ok(true);
    }
    let automation_ended: bool = tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM automation_runs \
             WHERE session_id = ?1 AND ended_ms IS NOT NULL)",
        )?
        .query_row([session], |r| r.get(0))?;
    if automation_ended {
        return Ok(true);
    }
    let Some(cwd) = crate::session_row::cwd(tx, session).optional()? else {
        return Ok(false);
    };
    let cwd_path = Path::new(&cwd);
    if crate::worktree::landing_in(shared, cwd_path) {
        return Ok(true);
    }
    if shared
        .idle_compacts
        .merged_at(cwd_path)
        .is_some_and(|at| at >= turn_since_ms)
    {
        return Ok(true);
    }
    let mut stmt = tx.prepare_cached(
        "SELECT path FROM worktree_ops \
         WHERE kind = 'remove' AND state IN ('waiting', 'running') AND path IS NOT NULL \
         UNION ALL \
         SELECT worktree_path FROM merge_removals \
         WHERE state IN ('waiting', 'removing', 'removed')",
    )?;
    let paths: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(paths.iter().any(|p| cwd_path.starts_with(p)))
}

/// Re-verifies all live and durable conditions atomically and enqueues the
/// idle-compaction write if eligible. Returns whether a write was enqueued.
fn compact_idle(
    shared: &Arc<Shared>,
    driver: &'static dyn HarnessDriver,
    session: &str,
    run: &str,
    seq: RunSeq,
    now: i64,
    continuing: bool,
) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    if !shared.state().session_blockers(session).is_empty()
        || shared.resuming(session)
        || shared.engine().secrets.active(session)
    {
        return Ok(false);
    }
    let config = shared.settings.config();
    if !config.agents.idle_compact {
        return Ok(false);
    }
    // Read the writes mark before the snapshot: any prompt or write arriving
    // afterwards is caught inside the transaction below.
    let mark = idle_stop::writes_mark(&shared.db(), session).map_err(sql)?;
    let snapshot = shared.engine().snapshot(session)?;
    let live = &snapshot.live;
    let Some((end, tokens)) = eligible_live(live, seq, now, continuing) else {
        return Ok(false);
    };
    let Some(IdleCompactWindow {
        start_ms,
        latest_ms,
        expires_ms,
    }) = driver.idle_compact_window(end.at_ms, tokens, snapshot.prompt_cache)
    else {
        return Ok(false);
    };
    if now < start_ms || now >= latest_ms {
        return Ok(false);
    }
    let intent = IntentId::idle_compact(session, run, &turn_key(live.last_turn));
    let Some(payload) = driver.idle_compact(&intent) else {
        return Ok(false);
    };
    {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        if outbox::get(&tx, &intent).map_err(sql)?.is_some() {
            return Ok(false);
        }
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
            || idle_stop::writes_mark(&tx, session).map_err(sql)? != mark
            || crate::scheduler::in_flight(&tx, session, run, live.last_turn).map_err(sql)?
            || disposition::is_archived(&tx, session).map_err(sql)?
            || has_composer_draft(&tx, session).map_err(sql)?
            || has_wakeup_before(&tx, session, expires_ms).map_err(sql)?
            || (continuing
                && crate::auto_continue::pending(&tx, &config, session, live, now).map_err(sql)?)
            || crate::worktree::holds(&tx, session).map_err(sql)?
            || crate::worktree::waits_to_move(&tx, session).map_err(sql)?
            || crate::removal::holds_session(&tx, session).map_err(sql)?
            || crate::rewind::stepping(&tx, session).map_err(sql)?
            || crate::handover::waiting(&tx, session, live).map_err(sql)?
            || crate::automation::tree::lost(&tx, session).map_err(sql)?
            || crate::stop::is_stopped(&tx, session, seq).map_err(sql)?
            || is_finished_worker(&tx, shared, session, end.since_ms).map_err(sql)?
        {
            return Ok(false);
        }
        let st = shared.state();
        if !matches!(
            writable(&tx, &st, session, seq).map_err(sql)?,
            Writable::Yes(_)
        ) {
            return Ok(false);
        }
        match outbox::enqueue_action(
            &tx,
            Intent {
                id: &intent,
                session,
                run,
                kind: "control",
                payload: &payload,
                action: None,
            },
            now,
        ) {
            Ok(_) => {}
            Err(EnqueueError::Conflict(_)) => return Ok(false),
            Err(e) => return Err(e.to_string()),
        }
        tx.commit().map_err(sql)?;
        drop(st);
    }
    eprintln!("chasmd: session {session}: compacting idle run {run} before prompt cache expires");
    crate::live::kick(shared, &(session.to_owned(), run.to_owned()));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use chasm_model::{
        ContextUsage, PromptCache, RateLimitEpisode, TaskId, TaskKind, TaskState, TurnId,
        TurnOutcome,
    };

    use super::*;
    use crate::harness::claude::{CACHE_1H_MS, IDLE_COMPACT_MIN_TOKENS, idle_compact_window};

    fn idle_large(run: RunSeq, end_ms: i64) -> LiveState {
        let turn = TurnId { run, n: 1 };
        LiveState {
            run: RunState::Running { run },
            last_turn: Some(turn),
            last_turn_end: Some(TurnEnd {
                turn,
                outcome: TurnOutcome::Completed {},
                since_ms: end_ms - 1_000,
                at_ms: end_ms,
            }),
            context: Some(ContextUsage {
                tokens: Some(IDLE_COMPACT_MIN_TOKENS + 1),
                ..Default::default()
            }),
            ..LiveState::default()
        }
    }

    #[test]
    fn claude_window_requires_large_context_and_one_hour_cache() {
        let t0 = 1_000_000;
        let one_hour = Some(PromptCache {
            at_ms: t0,
            ttl_ms: Some(CACHE_1H_MS),
        });
        let five_min = Some(PromptCache {
            at_ms: t0,
            ttl_ms: Some(5 * 60 * 1_000),
        });
        let unknown = Some(PromptCache {
            at_ms: t0,
            ttl_ms: None,
        });
        // At or below 200,000 tokens is skipped.
        assert!(idle_compact_window(t0, IDLE_COMPACT_MIN_TOKENS, one_hour).is_none());
        // 5-minute API-key cache and unknown TTL are skipped.
        assert!(idle_compact_window(t0, IDLE_COMPACT_MIN_TOKENS + 1, five_min).is_none());
        assert!(idle_compact_window(t0, IDLE_COMPACT_MIN_TOKENS + 1, unknown).is_none());
        assert!(idle_compact_window(t0, IDLE_COMPACT_MIN_TOKENS + 1, None).is_none());
        // 1-hour cache over 200,000 tokens opens at 55m and closes 1m before 60m.
        let win = idle_compact_window(t0 + 10_000, IDLE_COMPACT_MIN_TOKENS + 1, one_hour).unwrap();
        assert_eq!(win.start_ms, t0 + 10_000 + 55 * 60 * 1_000);
        assert_eq!(win.expires_ms, t0 + 60 * 60 * 1_000);
        assert_eq!(win.latest_ms, t0 + 59 * 60 * 1_000);
        // If the turn ended so long after the last model request that 55m idle
        // would fall past the warm margin, there is no window.
        assert!(
            idle_compact_window(t0 + 5 * 60 * 1_000, IDLE_COMPACT_MIN_TOKENS + 1, one_hour)
                .is_none()
        );
    }

    #[test]
    fn live_vetoes_block_running_work_requests_and_limits() {
        let run = RunSeq(1);
        let t0 = 10_000;
        let now = t0 + 55 * 60 * 1_000;
        assert!(eligible_live(&idle_large(run, t0), run, now, true).is_some());

        // Active background task or subagent vetoes.
        let mut live = idle_large(run, t0);
        live.tasks = vec![TaskState {
            status: TaskStatus::Running,
            ..TaskState::started(TaskId("t".into()), TaskKind::Subagent, "")
        }];
        assert!(eligible_live(&live, run, now, true).is_none());

        // Active rate limit vetoes.
        let mut live = idle_large(run, t0);
        live.rate_limit_rejection = Some(RateLimitEpisode {
            run,
            offset: 0,
            since_ms: t0,
            resets_at_ms: Some(now + 10_000),
        });
        assert!(eligible_live(&live, run, now, false).is_none());
    }
}
