//! The scheduler: moves queued prompts to the outbox.
//!
//! A session's prompts wait in `prompts` until their turn: a steer prompt
//! goes out while a turn runs, to land in it; any prompt goes out once no
//! turn runs and no prompt written since the last turn ended is still on
//! its way to start one, oldest first. The prompt is picked in the
//! transaction that dispatches it, so a prompt removed or sent now
//! meanwhile is seen. A prompt becomes an outbox row, with the intent
//! `dispatch:<session>:<run>:<action>`, in the transaction that marks it
//! dispatched, so it is written at most once whatever chasmd crashes.
//!
//! A session with no run yet gets run 1 when its first prompt is queued;
//! the prompt goes out once chasmd attaches to it. A prompt sent while the
//! session's current run had ended carries that run (`resume_from`), and
//! the session is resumed from it in a new run, on a thread of its own so
//! other sessions' prompts don't wait. The mark is durable: a chasmd that
//! dies before the resume resumes on its next start. It is cleared once a
//! resume from that run is tried and blocked, so a blocked resume waits
//! for the next prompt or a manual resume; one that fails is tried again
//! the next time the scheduler looks at the session. Prompts queued while
//! the run still ran carry no mark: they wait for a run to be resumed.
//! One blocked on a request chasm doesn't understand sends nothing.
//!
//! Once a turn ends, the scheduler also asks the run for its context
//! breakdown (`get_context_usage`), once per turn, before the next prompt
//! goes out; the answer comes back on the run's stdout like any other.
//!
//! The scheduler is told to look at a session (`poke`) when a prompt is
//! queued, a run is attached, a write is settled, a session actor sees its
//! run, turn or open requests change, and a resume of it finishes. It is
//! one thread, so two looks at a session never race.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Weak};
use std::thread;

use chasm_model::{ActionId, LiveState, Request, RunSeq, RunState, TurnState};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::command::{Writable, turn_key, writable};
use crate::outbox::{self, EnqueueError, IntentId};
use crate::{Shared, now_ms};
use crate::{launch, resume};

pub enum Poke {
    Session(String),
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
            if let Err(e) = schedule(&shared, &session) {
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
pub(crate) fn in_flight(
    db: &Connection,
    session: &str,
    run: &str,
    live: &LiveState,
) -> rusqlite::Result<bool> {
    let latest: Option<(String, String)> = db
        .query_row(
            "SELECT p.wait_turn, o.status FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
             WHERE p.session_id = ?1 AND p.run = ?2 AND p.status = 'dispatched' \
             AND p.wait_turn IS NOT NULL ORDER BY o.seq DESC LIMIT 1",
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
fn schedule(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    probe_context(shared, session)?;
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
            return Ok(());
        }
        let Some(run) = current else {
            return launch_first(shared, session, cwd);
        };
        if let Some(marked) =
            resume_wanted(&shared.db(), session, &run).map_err(|e| e.to_string())?
        {
            return resume_ended(shared, session, &run, marked);
        }
        let live = shared.engine().live(session)?;
        let current = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
        // A run shows in the evidence from its first line on.
        let running = match live.run {
            RunState::Running { run } => run == current,
            RunState::NotStarted {} => true,
            RunState::Ended { run, .. } => run < current,
        };
        if !running
            || live
                .open_requests
                .iter()
                .any(|r| matches!(r.req, Request::Unsupported { .. }))
        {
            return Ok(());
        }
        let (steer_only, wait_turn) = match live.turn {
            TurnState::Running { .. } => (true, None),
            TurnState::Idle {} => {
                if in_flight(&shared.db(), session, &run, &live).map_err(|e| e.to_string())? {
                    return Ok(());
                }
                (false, Some(turn_key(live.last_turn)))
            }
        };
        if !dispatch(shared, session, &run, steer_only, wait_turn)? {
            return Ok(());
        }
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.to_owned(), run));
    }
}

/// Asks the session's current run for its context breakdown if its latest
/// turn ended and it wasn't asked since.
fn probe_context(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    if !shared.state().session_blockers(session).is_empty() {
        return Ok(());
    }
    let live = shared.engine().live(session)?;
    let (RunState::Running { run }, TurnState::Idle {}, Some(turn)) =
        (&live.run, &live.turn, live.last_turn)
    else {
        return Ok(());
    };
    if turn.run != *run
        || live
            .open_requests
            .iter()
            .any(|r| matches!(r.req, Request::Unsupported { .. }))
    {
        return Ok(());
    }
    let run_id = run.to_string();
    let intent = IntentId::context(session, &run_id, turn.n);
    let mut db = shared.db();
    let driver = crate::harness::session_driver(&db, session)?;
    let Some(payload) = driver.probe_context(&intent) else {
        return Ok(());
    };
    if outbox::get(&db, &intent)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    if !matches!(
        writable(&tx, &st, session, *run).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(());
    }
    match outbox::enqueue_action(
        &tx,
        &intent,
        session,
        &run_id,
        "control",
        &payload,
        None,
        now_ms(),
    ) {
        Ok(_) | Err(EnqueueError::Conflict(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);
    drop(db);
    shared.engine().control_changed(session);
    crate::live::kick(shared, &(session.to_owned(), run_id));
    Ok(())
}

/// The queued prompts asking to resume `session` from `run`, if `run`
/// has ended and there are any.
fn resume_wanted(
    db: &Connection,
    session: &str,
    run: &str,
) -> rusqlite::Result<Option<Vec<String>>> {
    let marked = marked(db, session, run)?;
    // Recorded before the session hears of the end, which pokes again.
    Ok(
        if !marked.is_empty() && crate::seal::ended(db, session, run)?.is_some() {
            Some(marked)
        } else {
            None
        },
    )
}

/// The action ids of the queued prompts asking to resume from `run`.
fn marked(db: &Connection, session: &str, run: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT action_id FROM prompts WHERE session_id = ?1 AND status = 'queued' \
         AND resume_from = ?2",
    )?;
    stmt.query_map([session, run], |r| r.get(0))?.collect()
}

/// Resumes `session` from its ended current run `run` for the `marked`
/// prompts that asked for it, on a thread of its own. The new run's
/// attach pokes the scheduler again. A session already being resumed is
/// left to that resume, whose end pokes it.
fn resume_ended(
    shared: &Arc<Shared>,
    session: &str,
    run: &str,
    marked: Vec<String>,
) -> Result<(), String> {
    let Some(permit) = resume::Permit::try_begin(shared, session) else {
        return Ok(());
    };
    let (shared, session, run) = (shared.clone(), session.to_owned(), run.to_owned());
    thread::Builder::new()
        .name("chasmd-resume".into())
        .spawn(move || {
            let resumed = resume::resume_for_prompt(&shared, &session, &run, &permit);
            let tried = match &resumed {
                Ok(resume::Resumed::Started { run_id, .. }) => {
                    eprintln!(
                        "chasmd: session {session}: resumed in run {run_id} for a sent prompt"
                    );
                    true
                }
                Ok(resume::Resumed::Blocked { check, detail }) => {
                    eprintln!(
                        "chasmd: session {session}: cannot resume for a sent prompt \
                         ({check:?}): {detail}"
                    );
                    true
                }
                Err(e) => {
                    eprintln!("chasmd: session {session}: resuming for a sent prompt failed: {e}");
                    false
                }
            };
            if tried && let Err(e) = unmark(&shared, &session, &run, &marked) {
                eprintln!("chasmd: session {session}: {e}");
            }
            // A send's poke while the permit was held found it taken, so
            // its mark is looked for only once the permit is free.
            drop(permit);
            match marked_since(&shared, &session, &run, &marked) {
                Ok(true) => shared.poke(&session),
                Ok(false) => {}
                Err(e) => eprintln!("chasmd: session {session}: {e}"),
            }
        })
        .map(drop)
        .map_err(|e| format!("cannot start a resume: {e}"))
}

/// Clears the `marked` prompts' marks asking to resume from `run`.
fn unmark(shared: &Shared, session: &str, run: &str, marked: &[String]) -> Result<(), String> {
    let db = shared.db();
    for action in marked {
        db.execute(
            "UPDATE prompts SET resume_from = NULL WHERE session_id = ?1 AND resume_from = ?2 \
             AND action_id = ?3",
            params![session, run, action],
        )
        .map_err(|e| format!("cannot clear its resume marks: {e}"))?;
    }
    Ok(())
}

/// Whether a queued prompt other than the `marked` ones asks to resume
/// from `run`.
fn marked_since(
    shared: &Shared,
    session: &str,
    run: &str,
    marked: &[String],
) -> Result<bool, String> {
    let now = self::marked(&shared.db(), session, run).map_err(|e| e.to_string())?;
    Ok(now.iter().any(|a| !marked.contains(a)))
}

/// Moves the next prompt to the outbox for `run`: the oldest steer prompt
/// if `steer_only`, else the oldest prompt. `false` if there is none or
/// the run can't be written to.
fn dispatch(
    shared: &Shared,
    session: &str,
    run: &str,
    steer_only: bool,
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
    let queue = queued(&tx, session).map_err(|e| e.to_string())?;
    let next = if steer_only {
        queue.iter().find(|p| p.steer)
    } else {
        queue.first()
    };
    let Some(prompt) = next else {
        return Ok(false);
    };
    let driver = crate::harness::session_driver(&tx, session)?;
    let intent = IntentId::dispatch(session, run, &prompt.action.to_string());
    let payload = driver.prompt(prompt.action, &prompt.text);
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
/// the run after any an interrupted launch left, resuming the provider
/// session the session was made to continue. Its attach pokes the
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
    let (resume, driver) = {
        let db = shared.db();
        let resume: Option<String> = db
            .query_row(
                "SELECT resume_from FROM sessions WHERE session_id = ?1",
                [session],
                |r| r.get(0),
            )
            .map_err(|e| format!("cannot read the session: {e}"))?;
        (resume, crate::harness::session_driver(&db, session)?)
    };
    let cwd = PathBuf::from(cwd);
    let owner = launch::worktree_of(shared, &cwd);
    let agent = launch::Agent {
        driver,
        resume: resume.as_deref(),
    };
    launch::launch_run(shared, session, run, cwd, owner.as_ref(), agent, |tx| {
        // A prompt edited or removed since the queue was read leaves
        // nothing to start it for.
        let queued: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
                 AND status = 'queued')",
                [session],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !queued {
            return Err(format!("session {session} has no prompt to start for"));
        }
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
