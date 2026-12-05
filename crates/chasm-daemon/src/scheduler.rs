//! The scheduler: moves queued prompts to the outbox.
//!
//! A session's prompts wait in `prompts` until their turn: a steer prompt
//! goes out while a turn runs, to land in it; any prompt goes out once no
//! turn runs and no prompt written since the last turn ended is still on
//! its way to start one. A prompt becomes an outbox row, with the intent
//! `dispatch:<session>:<run>:<action>`, in the transaction that marks it
//! dispatched, so it is written at most once whatever chasmd crashes.
//!
//! A session with no run yet gets run 1 when its first prompt is queued;
//! the prompt goes out once chasmd attaches to it. A session whose current
//! run has ended is resumed in a new run when a prompt is sent to it
//! ([`Poke::Wake`]), once, from that run; otherwise, as after a restart,
//! it keeps its prompts until a run is resumed. One blocked on a request
//! chasm doesn't understand sends nothing.
//!
//! The scheduler is told to look at a session (`poke`) when a prompt is
//! queued, a run is attached, a write is settled, and a session actor sees
//! its run, turn or open requests change. It is one thread, so two looks
//! at a session never race.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Weak};
use std::thread;

use chasm_model::{ActionId, LiveState, Request, RunSeq, RunState, TurnState};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::command::{Writable, turn_key, user_line, writable};
use crate::outbox::{self, EnqueueError, IntentId};
use crate::{Shared, now_ms};
use crate::{launch, resume};

pub enum Poke {
    Session(String),
    /// A prompt was sent to the session: if its run has ended, resume it.
    Wake(String),
    /// Every session with queued prompts.
    All,
}

pub fn spawn(shared: Weak<Shared>) -> Sender<Poke> {
    let (tx, rx) = channel();
    thread::Builder::new()
        .name("chasmd-scheduler".into())
        .spawn(move || run(&shared, &rx))
        .expect("the scheduler thread starts");
    tx
}

fn run(shared: &Weak<Shared>, rx: &Receiver<Poke>) {
    // Sessions sent a prompt since this chasmd started, until their queue
    // empties or a resume is tried for them.
    let mut wake = HashSet::new();
    while let Ok(first) = rx.recv() {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let mut sessions = BTreeSet::new();
        let mut all = false;
        for poke in std::iter::once(first).chain(rx.try_iter()) {
            match poke {
                Poke::Session(s) => {
                    sessions.insert(s);
                }
                Poke::Wake(s) => {
                    wake.insert(s.clone());
                    sessions.insert(s);
                }
                Poke::All => all = true,
            }
        }
        if all {
            match queued_sessions(&shared.db()) {
                Ok(s) => sessions.extend(s),
                Err(e) => eprintln!("chasmd: cannot list queued prompts: {e}"),
            }
        }
        for session in sessions {
            if let Err(e) = schedule(&shared, &session, &mut wake) {
                eprintln!("chasmd: session {session}: {e}");
            }
        }
    }
}

fn queued_sessions(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT DISTINCT session_id FROM prompts WHERE status = 'queued'")?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

struct Queued {
    seq: i64,
    action: ActionId,
    text: String,
    steer: bool,
}

fn queued(db: &Connection, session: &str) -> rusqlite::Result<Vec<Queued>> {
    let mut stmt = db.prepare_cached(
        "SELECT seq, action_id, text, mode FROM prompts \
         WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
    )?;
    let rows = stmt.query_map([session], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, action, text, mode) = row?;
        if let Ok(action) = action.parse() {
            out.push(Queued {
                seq,
                action,
                text,
                steer: mode == "steer",
            });
        }
    }
    Ok(out)
}

/// Whether the latest prompt written to `run` while no turn ran hasn't
/// started a turn yet: it went out, or is going out, and the session's
/// latest turn is still the one it waited behind.
fn in_flight(
    db: &Connection,
    session: &str,
    run: &str,
    live: &LiveState,
) -> rusqlite::Result<bool> {
    let latest: Option<(String, String)> = db
        .query_row(
            "SELECT p.wait_turn, o.status FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
             WHERE p.session_id = ?1 AND p.run = ?2 AND p.status = 'dispatched' \
             AND p.wait_turn IS NOT NULL ORDER BY p.seq DESC LIMIT 1",
            [session, run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(latest.is_some_and(|(wait, status)| {
        matches!(status.as_str(), "pending" | "written") && wait == turn_key(live.last_turn)
    }))
}

/// Sends what the session's prompts are waiting for: run 1, a resumed run,
/// or the next prompts.
fn schedule(shared: &Arc<Shared>, session: &str, wake: &mut HashSet<String>) -> Result<(), String> {
    loop {
        if !shared.state().session_blockers(session).is_empty() {
            return Ok(());
        }
        let (queue, row) = {
            let db = shared.db();
            let queue = queued(&db, session).map_err(|e| e.to_string())?;
            let row: Option<(String, Option<String>)> = db
                .query_row(
                    "SELECT cwd, current_run FROM sessions WHERE session_id = ?1",
                    [session],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            (queue, row)
        };
        let Some((cwd, current)) = row else {
            return Ok(());
        };
        if queue.is_empty() {
            wake.remove(session);
            return Ok(());
        }
        let Some(run) = current else {
            return launch_first(shared, session, cwd);
        };
        let live = shared.engine().live(session)?;
        let current = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
        // A run shows in the evidence from its first line on.
        let running = match live.run {
            RunState::Running { run } => run == current,
            RunState::NotStarted {} => true,
            RunState::Ended { run, .. } => run < current,
        };
        if let RunState::Ended { run: ended, .. } = live.run
            && ended == current
            && wake.contains(session)
        {
            return resume_ended(shared, session, &run, wake);
        }
        if !running
            || live
                .open_requests
                .iter()
                .any(|r| matches!(r.req, Request::Unsupported { .. }))
        {
            return Ok(());
        }
        let (prompt, wait_turn) = match live.turn {
            TurnState::Running { .. } => match queue.iter().find(|p| p.steer) {
                Some(p) => (p, None),
                None => return Ok(()),
            },
            TurnState::Idle {} => {
                if in_flight(&shared.db(), session, &run, &live).map_err(|e| e.to_string())? {
                    return Ok(());
                }
                (&queue[0], Some(turn_key(live.last_turn)))
            }
        };
        if !dispatch(shared, session, &run, prompt, wait_turn)? {
            return Ok(());
        }
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.to_owned(), run));
    }
}

/// Resumes `session` from its ended current run `run` for the prompts sent
/// to it, once its end is recorded; the new run's attach pokes the
/// scheduler again. Tried once: a blocked or failed resume leaves the
/// prompts queued until the next prompt, or a manual resume.
fn resume_ended(
    shared: &Arc<Shared>,
    session: &str,
    run: &str,
    wake: &mut HashSet<String>,
) -> Result<(), String> {
    // Recorded before the session hears of the end, which pokes again.
    if crate::seal::ended(&shared.db(), session, run)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(());
    }
    wake.remove(session);
    match resume::resume_for_prompt(shared, session, run)? {
        resume::Resumed::Started { run_id, .. } => {
            eprintln!("chasmd: session {session}: resumed in run {run_id} for a sent prompt");
        }
        resume::Resumed::Blocked { check, detail } => {
            eprintln!(
                "chasmd: session {session}: cannot resume for a sent prompt ({check:?}): {detail}"
            );
        }
    }
    Ok(())
}

/// Moves `prompt` to the outbox for `run`; `false` if the run can't be
/// written to.
fn dispatch(
    shared: &Shared,
    session: &str,
    run: &str,
    prompt: &Queued,
    wait_turn: Option<String>,
) -> Result<bool, String> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    let seq = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
    // Gone, it keeps its prompts until a run is resumed; not attached now,
    // its attach looks again.
    if !matches!(
        writable(&tx, &st, session, seq).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(false);
    }
    let intent = IntentId::dispatch(session, run, &prompt.action.to_string());
    let payload = user_line(prompt.action, &prompt.text);
    match outbox::enqueue_action(
        &tx,
        &intent,
        session,
        run,
        "user",
        &payload,
        Some(prompt.action),
        now_ms(),
    ) {
        Ok(_) | Err(EnqueueError::Conflict(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    let moved = tx
        .execute(
            "UPDATE prompts SET status = 'dispatched', run = ?1, intent_id = ?2, wait_turn = ?3 \
             WHERE seq = ?4 AND status = 'queued'",
            params![run, intent, wait_turn, prompt.seq],
        )
        .map_err(|e| e.to_string())?;
    if moved != 1 {
        return Ok(false);
    }
    // Committed with the state lock held, so the run checked writable
    // still is.
    tx.commit().map_err(|e| e.to_string())?;
    Ok(true)
}

/// Starts the first run of a session allocated with no run: run 1, or
/// the run after any an interrupted launch left. Its attach pokes the
/// scheduler again.
fn launch_first(shared: &Arc<Shared>, session: &str, cwd: String) -> Result<(), String> {
    let last = shared
        .engine()
        .source()
        .runs(session)
        .map_err(|e| format!("cannot list runs: {e}"))?
        .last()
        .copied();
    let run = RunSeq(last.map_or(1, |r| r.0 + 1));
    launch::launch_run(shared, session, run, PathBuf::from(cwd), &[], |tx| {
        let moved = tx
            .execute(
                "UPDATE sessions SET current_run = ?1 WHERE session_id = ?2 \
                 AND current_run IS NULL",
                params![run.to_string(), session],
            )
            .map_err(|e| e.to_string())?;
        match moved {
            1 => Ok(()),
            _ => Err(format!("session {session} has a run already")),
        }
    })
    .map(drop)
}
