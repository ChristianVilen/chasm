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
//! Before a run takes prompts it may have a handshake to write, such as
//! agy's `initialize` and `session/new`: the scheduler writes each step
//! once the run's evidence shows the one before it answered, each as an
//! outbox intent of the run, and stops a run whose handshake failed. It
//! also refuses, for a harness that wants it, the agent's requests chasm
//! doesn't serve, so they don't hold the run up. Commands Claude flags as
//! possibly dangerous while it bypasses permissions go back to it the same
//! way, a few in a row at most
//! ([`MAX_SENT_BACK`](chasm_model::reducer::MAX_SENT_BACK)).
//!
//! Codex takes approvals on each turn/start. The launch snapshot is for
//! its handshake only. A steer leaves the running turn's policy alone.
//!
//! A harness that takes the approvals mode only at launch (agy) gets a
//! switch of it by a restart: once the current run launched with the old
//! mode is idle, the scheduler stops it, durably marked as a restart
//! (`stop_intents.restart`), and resumes the session in a new run with the
//! new mode once the stop completes, prompts or not. Until then prompts
//! queue for the new run; a turn running when the mode is switched
//! finishes first, taking steers.
//!
//! A Claude process that ended its last turn signed out while Claude's
//! status command says it is signed in is restarted the same way before
//! the next prompt goes out ([`restart_for_login`]).
//!
//! A prompt, steer or not, goes out with the agent's notes ahead of it:
//! each command of the agent's that the user stopped since a prompt last
//! told it so ([`crate::stop_job`]). The notes are marked carried in the
//! transaction that dispatches the prompt, and owed again if its write
//! fails. A message the user sent carries, the same way, the findings of
//! the session's watches up to when it was sent
//! ([`crate::watches::carry`]), as chasm's prompt about new findings
//! ([`crate::watches::wake`]) carries those up to the newest it is for.
//!
//! Once a turn ends, the scheduler also asks the run for its context
//! breakdown (`get_context_usage`), once per turn, before the next prompt
//! goes out; the answer comes back on the run's stdout like any other.
//!
//! A model, mode, speed or effort the user chose
//! ([`SetModel`](chasm_protocol::Action::SetModel),
//! [`SetMode`](chasm_protocol::Action::SetMode),
//! [`SetSpeed`](chasm_protocol::Action::SetSpeed),
//! [`SetEffort`](chasm_protocol::Action::SetEffort)) goes to the session's
//! run once, between turns: when no turn runs and no prompt is on its way
//! to start one, ahead of the next prompt, so the turn running when it
//! was chosen keeps it and the next one starts with the new one. A mode
//! for a harness that applies one mid-turn
//! ([`Harness::mode_mid_turn`](chasm_model::Harness::mode_mid_turn)) goes
//! at once, during the turn too. Each run
//! of the session takes them as it starts, before its first prompt, the
//! model first, as the efforts are the model's. Each write is an outbox
//! intent of the run and the choosing action,
//! `<setting>:<session>:<run>:<action>` (`model:…`, `effort:…`, `mode:…`),
//! so a run is asked once per choice.
//!
//! A session whose new worktree is still being set up, or whose setup
//! failed and waits for a retry ([`crate::worktree::holds`]), takes no
//! prompt: no run starts for it, so its first prompt and any added meanwhile
//! wait in the queue until setup ends.
//!
//! A prompt the user is editing ([`crate::queue_edit`]) waits, and those
//! after it with it, until the edit ends or is abandoned.
//!
//! The scheduler is told to look at a session (`poke`) when a prompt is
//! queued, a run is attached, a write is settled, a session actor sees its
//! run, turn or open requests change, and a resume of it finishes. It is
//! one thread, so two looks at a session never race. What may take seconds
//! on one session's worktree, starting its first run (git, direnv, the
//! shim) and sending a prompt that starts a turn (its checkpoint), goes on
//! a thread of its own, so other sessions' prompts don't wait. The session
//! is busy meanwhile ([`Busy`]): a poke for it is kept, and it is looked at
//! again once that thread is done.
//!
//! A reply to an agent's request goes to the outbox in its own action, not
//! through here. One given after a message sent to steer the running turn
//! first waits for a look at the session ([`settle_steers`]), so the
//! message reaches the agent while the request is open.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;

use chasm_model::PromptContent;
use chasm_model::{ActionId, AgentMode, LiveState, Request, RunSeq, RunState, TurnState};
use chasm_shim_protocol::MAX_WRITE;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::command::{Writable, turn_key, writable};
use crate::harness::Choice;
use crate::outbox::{self, EnqueueError, IntentId};
use crate::{Shared, now_ms};
use crate::{launch, resume};

pub enum Poke {
    Session(String),
    /// A session, dropping the sender once it was looked at.
    Settle(String, Sender<()>),
    /// Every session with queued prompts, every session whose current run
    /// hasn't ended, which may wait for a write ([`prepare_run`]) or a
    /// restart, and every session owed a restart.
    All,
}

/// The longest wait for a stored time, which passes while the machine
/// sleeps and a wait may not.
const CLOCK_CHECK: std::time::Duration = std::time::Duration::from_secs(30);

pub fn spawn(shared: Weak<Shared>, rx: Receiver<Poke>) {
    thread::Builder::new()
        .name("chasmd-scheduler".into())
        .spawn(move || run(&shared, &rx))
        .expect("the scheduler thread starts");
}

fn run(shared: &Weak<Shared>, rx: &Receiver<Poke>) {
    loop {
        // Until an edit of a queued prompt is taken as abandoned.
        let wait = match shared.upgrade() {
            Some(shared) => crate::queue_edit::next_release(&shared.db(), now_ms()),
            None => return,
        };
        let first = match wait {
            Ok(Some(wait)) => match rx.recv_timeout(wait.min(CLOCK_CHECK)) {
                Ok(poke) => Some(poke),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            Ok(None) => match rx.recv() {
                Ok(poke) => Some(poke),
                Err(_) => return,
            },
            Err(e) => {
                eprintln!("chasmd: cannot read the queued prompts being edited: {e}");
                match rx.recv() {
                    Ok(poke) => Some(poke),
                    Err(_) => return,
                }
            }
        };
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let mut sessions = BTreeSet::new();
        match crate::queue_edit::release_abandoned(&shared.db(), now_ms()) {
            Ok(released) => {
                for session in released {
                    shared.engine().control_changed(&session);
                    sessions.insert(session);
                }
            }
            Err(e) => eprintln!("chasmd: cannot release the queued prompts edited: {e}"),
        }
        let mut all = false;
        let mut settling: HashMap<String, Vec<Sender<()>>> = HashMap::new();
        for poke in first.into_iter().chain(rx.try_iter()) {
            match poke {
                Poke::Session(s) => {
                    sessions.insert(s);
                }
                Poke::Settle(s, done) => {
                    settling.entry(s.clone()).or_default().push(done);
                    sessions.insert(s);
                }
                Poke::All => all = true,
            }
        }
        if all {
            match swept_sessions(&shared.db()) {
                Ok(s) => sessions.extend(s),
                Err(e) => eprintln!("chasmd: cannot list queued prompts: {e}"),
            }
        }
        for session in sessions {
            // Dropped once it was looked at.
            let mut settling = settling.remove(&session).unwrap_or_default();
            if shared.scheduling.poke_busy(&session, &mut settling) {
                continue;
            }
            if let Err(e) = schedule(&shared, &session) {
                eprintln!("chasmd: session {session}: {e}");
            }
        }
    }
}

/// Has the scheduler send the messages queued to steer `session`'s running
/// turn, and waits until it has looked. One the run can't take now stays
/// queued. Returns at once with none queued or no turn running.
pub(crate) fn settle_steers(shared: &Shared, session: &str) -> Result<(), String> {
    let steers = next_prompt(&shared.db(), session, true)?.is_some();
    if !steers
        || !matches!(
            shared.engine().live(session)?.turn,
            TurnState::Running { .. }
        )
    {
        return Ok(());
    }
    let (done, looked) = mpsc::channel();
    shared.engine().settle(session, done);
    // Nothing is sent: it ends as the sender is dropped.
    let _ = looked.recv();
    Ok(())
}

/// Sessions the scheduler is looking at on a thread of their own, each
/// with what came for it meanwhile.
#[derive(Default)]
pub(crate) struct Busy(Mutex<HashMap<String, Kept>>);

/// What a busy session is owed once it is done.
#[derive(Default)]
struct Kept {
    poked: bool,
    /// Those waiting for a look at it ([`Poke::Settle`]).
    settling: Vec<Sender<()>>,
}

impl Busy {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Kept>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `session` is busy, keeping the poke, and taking those
    /// `settling`, for when it is done.
    fn poke_busy(&self, session: &str, settling: &mut Vec<Sender<()>>) -> bool {
        self.map()
            .get_mut(session)
            .map(|kept| {
                kept.poked = true;
                kept.settling.append(settling);
            })
            .is_some()
    }

    /// Whether no session is.
    pub(crate) fn is_empty(&self) -> bool {
        self.map().is_empty()
    }
}

/// A session made busy until this is dropped, which pokes it again if it
/// was poked meanwhile or `again` is set.
struct Slot {
    shared: Arc<Shared>,
    session: String,
    again: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Free before the poke, so the scheduler looks at it.
        let kept = self.shared.scheduling.map().remove(&self.session);
        let kept = kept.unwrap_or_default();
        if kept.poked || self.again {
            self.shared.poke(&self.session);
        }
        for done in kept.settling {
            self.shared.engine().settle(&self.session, done);
        }
    }
}

/// Runs `work` for `session` on a thread named `name`, the session busy
/// until it is done. Only the scheduler thread calls it, for a session
/// that isn't busy.
fn offload(
    shared: &Arc<Shared>,
    session: &str,
    name: &str,
    work: impl FnOnce(&Arc<Shared>, &str, &mut Slot) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    shared
        .scheduling
        .map()
        .insert(session.to_owned(), Kept::default());
    let mut slot = Slot {
        shared: shared.clone(),
        session: session.to_owned(),
        again: false,
    };
    thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let (shared, session) = (slot.shared.clone(), slot.session.clone());
            if let Err(e) = work(&shared, &session, &mut slot) {
                eprintln!("chasmd: session {session}: {e}");
            }
        })
        .map(drop)
        .map_err(|e| format!("cannot start {name}: {e}"))
}

/// The sessions [`Poke::All`] visits. A run's output may be read, and its
/// session poked, while recovery still keeps the scheduler off, with nothing
/// more to poke it later: so each run that hasn't ended is visited, whatever
/// its harness.
fn swept_sessions(db: &Connection) -> rusqlite::Result<Vec<String>> {
    // Sessions whose current run hasn't been given the chosen `setting`.
    let ungiven = |setting: &str| {
        let intent = IntentId::setting_sql(
            setting,
            "s.session_id",
            "s.current_run",
            &format!("s.{setting}_action"),
        );
        format!(
            "UNION SELECT s.session_id FROM sessions s WHERE s.{setting} IS NOT NULL \
             AND s.current_run IS NOT NULL AND NOT EXISTS (SELECT 1 FROM outbox o \
             WHERE o.intent_id = {intent}) "
        )
    };
    let choices = CHOICES.map(ungiven).concat();
    let mut stmt = db.prepare(&format!(
        "SELECT session_id FROM prompts WHERE status = 'queued' \
         UNION SELECT s.session_id FROM sessions s WHERE s.current_run IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM runs r \
         WHERE r.session_id = s.session_id AND r.run_id = s.current_run) \
         UNION SELECT session_id FROM worktree_ops WHERE state = 'waiting' \
         {choices}\
         UNION SELECT s.session_id FROM sessions s JOIN stop_intents st \
         ON st.session_id = s.session_id AND st.run_id = s.current_run WHERE st.restart = 1"
    ))?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

struct Queued {
    /// The user is editing it ([`crate::queue_edit`]): it waits, and so
    /// does what comes after it.
    held: bool,
    goal: bool,
    /// The user's own, not chasm's or another agent's.
    user: bool,
    seq: i64,
    action: ActionId,
    text: String,
    attachments: String,
    steer: bool,
    /// chasm's prompt about new watch findings ([`crate::watches::wake`]).
    wake: bool,
    /// The newest watch finding when the user sent it, or when chasm last
    /// moved its prompt about them, for a prompt that carries findings
    /// ([`crate::watches::carry`]).
    finding_cutoff: Option<i64>,
}

fn queued(db: &Connection, session: &str) -> rusqlite::Result<Vec<Queued>> {
    let mut stmt = db.prepare_cached(
        "SELECT seq, action_id, text, mode, attachments, goal, source IS NULL, finding_cutoff, \
         source IS ?2 FROM prompts \
         WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![session, crate::watches::wake::source()], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, bool>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, bool>(8)?,
        ))
    })?;
    let held = crate::queue_edit::holds(db, session)?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, action, text, mode, attachments, goal, user, finding_cutoff, wake) = row?;
        if let Ok(action) = action.parse() {
            out.push(Queued {
                held: held == Some(action),
                goal,
                user,
                seq,
                action,
                text,
                attachments,
                // chasm's prompt about findings never steers a turn, even
                // sent ahead of the queue.
                steer: !goal && !wake && mode == "steer",
                wake,
                finding_cutoff: finding_cutoff.filter(|_| (user || wake) && !goal),
            });
        }
    }
    Ok(out)
}

/// Whether a prompt or manual compaction sent to `run` while idle hasn't
/// started a turn yet. A prompt records the preceding turn in `wait_turn`
/// and a compaction records it in the intent ID.
pub(crate) fn in_flight(
    db: &Connection,
    session: &str,
    run: &str,
    last_turn: Option<chasm_model::TurnId>,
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
    let key = turn_key(last_turn);
    if latest.is_some_and(|(wait, status)| {
        matches!(status.as_str(), "pending" | "written") && wait == key
    }) {
        return Ok(true);
    }
    let prefix = IntentId::compact_prefix(session, run, &key);
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE intent_id GLOB ?1 \
         AND status IN ('pending','written') AND retired_by IS NULL)",
        [format!("{prefix}*")],
        |r| r.get(0),
    )
}

/// Sends what the session's prompts are waiting for: run 1, a resumed run,
/// or the next prompts.
fn schedule(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    stop_started(shared, session)?;
    prepare_run(shared, session)?;
    if restart_for_approvals(shared, session)? {
        return Ok(());
    }
    probe_context(shared, session)?;
    list_commands(shared, session)?;
    restore_default(shared, session)?;
    give_choices(shared, session)?;
    // Whether its queued prompts wait on chasmd rather than go out, which
    // its index row shows ([`crate::publish::SessionFacts::with_control`]).
    let hold = |held: bool| shared.engine().hold_prompts(session, held);
    loop {
        if !shared.state().session_blockers(session).is_empty() {
            hold(true);
            return Ok(());
        }
        // It moves to another worktree once its turn ends: until then only
        // that turn takes prompts.
        if crate::worktree::waits_to_move(&shared.db(), session).map_err(|e| e.to_string())? {
            hold(true);
            if steer(shared, session)? {
                continue;
            }
            let live = shared.engine().live(session)?;
            if matches!(live.turn, TurnState::Running { .. }) || !live.open_requests.is_empty() {
                return Ok(());
            }
            return offload(shared, session, "chasmd-move", |shared, session, _| {
                crate::worktree::start_waiting(shared, session)
            });
        }
        // Its worktree is still being set up, or being removed: its
        // prompts wait. The removal's end pokes it.
        if crate::worktree::holds(&shared.db(), session).map_err(|e| e.to_string())?
            || crate::removal::holds_session(&shared.db(), session).map_err(|e| e.to_string())?
        {
            hold(true);
            return Ok(());
        }
        let (queue, row) = {
            let db = shared.db();
            if crate::watches::wake::drop_stale(&db, session).map_err(|e| e.to_string())? {
                shared.engine().control_changed(session);
            }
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
        let Some(first) = queue.first() else {
            hold(false);
            return Ok(());
        };
        // The user edits it: no run starts for it, and only a steer goes,
        // into a running turn. The edit's end pokes the session.
        let edited = first.held;
        // A merge holds it at its commit ([`commit`]).
        hold(edited || crate::worktree::landing_in(shared, Path::new(&cwd)));
        let Some(run) = current else {
            if edited {
                return Ok(());
            }
            // Its attach pokes the session.
            return offload(shared, session, "chasmd-launch", |shared, session, slot| {
                launch_first(shared, session, cwd, slot)
            });
        };
        if crate::automation::start::relaunch(&shared.db(), session).map_err(|e| e.to_string())? {
            continue;
        }
        if start_afresh(&shared.db(), session, &run).map_err(|e| e.to_string())? {
            continue;
        }
        crate::side_chat::retry_first(shared, session, &run)?;
        if !edited
            && let Some(marked) =
                resume_wanted(&shared.db(), session, &run).map_err(|e| e.to_string())?
        {
            return resume_ended(shared, session, &run, marked);
        }
        let Some(turn) = next_turn(shared, session, &run)? else {
            return Ok(());
        };
        if turn.steer_only {
            crate::delay_env("CHASM_TEST_STEER_DELAY_MS");
            match dispatch(shared, session, &run, &turn)? {
                Committed::No => return Ok(()),
                Committed::Yes | Committed::Again => continue,
            }
        }
        if edited {
            return Ok(());
        }
        // The turn the prompt waits behind may have ended since the probe
        // above: its probe goes out first.
        probe_context(shared, session)?;
        // Its checkpoint may take seconds. If the run moves on meanwhile,
        // the session is looked at again.
        return offload(
            shared,
            session,
            "chasmd-dispatch",
            move |shared, session, slot| {
                if restart_for_login(shared, session, &run)? {
                    return Ok(());
                }
                let committed = dispatch(shared, session, &run, &turn)?;
                slot.again = !matches!(committed, Committed::No);
                Ok(())
            },
        );
    }
}

/// Sends the running turn of `session` the next prompt meant to join it:
/// whether it did, or things changed meanwhile, so that there may be more.
fn steer(shared: &Shared, session: &str) -> Result<bool, String> {
    let run: Option<String> =
        crate::session_row::current_run(&shared.db(), session).map_err(|e| e.to_string())?;
    let Some(run) = run else {
        return Ok(false);
    };
    match next_turn(shared, session, &run)? {
        Some(turn) if turn.steer_only => Ok(!matches!(
            dispatch(shared, session, &run, &turn)?,
            Committed::No
        )),
        _ => Ok(false),
    }
}

/// Interrupts the turn of a prompt the user stopped before its turn
/// started, once it has, as the `StopPrompt` action that stopped it. A stop
/// whose turn came and went first, or whose run is no longer current, is
/// dropped; one whose run can't be written to now waits.
fn stop_started(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let stops: Vec<(String, String, String, String)> = {
        let db = shared.db();
        let mut stmt = db
            .prepare_cached(
                "SELECT action_id, stop_action, run, wait_turn FROM prompts \
                 WHERE session_id = ?1 AND stop_action IS NOT NULL",
            )
            .map_err(sql)?;
        stmt.query_map([session], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .and_then(Iterator::collect)
        .map_err(sql)?
    };
    if stops.is_empty() {
        return Ok(());
    }
    let live = shared.engine().live(session)?;
    for (prompt, stop, run, wait_turn) in stops {
        let seq = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
        // A run shows in the evidence from its first line on.
        let current = match live.run {
            RunState::Running { run } => run == seq,
            RunState::NotStarted {} => true,
            RunState::Ended { run, .. } => run < seq,
        };
        // The turn it waits behind is still the latest: its own is to come.
        if current && turn_key(live.last_turn) == wait_turn {
            continue;
        }
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let st = shared.state();
        let mut interrupted = None;
        let mut stopped = None;
        if let TurnState::Running { turn, cause, .. } = &live.turn
            && current
            && turn.run == seq
        {
            let target = match writable(&tx, &st, session, seq).map_err(sql)? {
                Writable::Yes(run_id) => Some(run_id),
                Writable::NotNow => continue,
                Writable::Gone => None,
            };
            let driver = crate::harness::session_harness(&tx, session)
                .map(crate::harness::driver)
                .map_err(sql)?;
            if let Some(run_id) = &target
                && crate::automation::tree::lost(&tx, session).map_err(sql)?
            {
                crate::stop::request_kept(&tx, session, run_id, now_ms())?;
                stopped = Some(run_id.clone());
            } else if let Some(run_id) = target
                && let intent = format!("interrupt:{session}:{run_id}:{}:{stop}", turn.n)
                && let Some(payload) =
                    crate::command::interrupt_payload(driver, &intent, *turn, cause, &live)
            {
                let action = stop.parse::<ActionId>().ok();
                match outbox::enqueue_action(
                    &tx,
                    outbox::Intent {
                        id: &intent,
                        session,
                        run: &run_id,
                        kind: "control",
                        payload: &payload,
                        action,
                    },
                    now_ms(),
                ) {
                    Ok(_) | Err(EnqueueError::Conflict(_)) => {
                        interrupted = Some((run_id, *turn));
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        tx.execute(
            "UPDATE prompts SET stop_action = NULL WHERE session_id = ?1 AND action_id = ?2",
            [session, &prompt],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        drop(st);
        drop(db);
        if let Some(run_id) = stopped {
            crate::stop::requested(shared, session, &run_id);
        }
        if let Some((run_id, turn)) = interrupted {
            eprintln!(
                "chasmd: session {session}: interrupting turn {} of run {run_id}, stopped before it started",
                turn.n
            );
            shared.engine().secrets.interrupt(session, turn)();
            crate::live::kick(shared, &(session.to_owned(), run_id));
        }
    }
    Ok(())
}

/// Prepares the next prompt for `run` as `turn` takes it and moves it to
/// the outbox. `Again` if the run moved on meanwhile.
fn dispatch(shared: &Shared, session: &str, run: &str, turn: &Turn) -> Result<Committed, String> {
    // What waits for the turn to end doesn't end it.
    if turn.steer_only && next_prompt(&shared.db(), session, true)?.is_none() {
        return Ok(Committed::No);
    }
    if leave_lost_worktree(shared, session, run)? {
        return Ok(Committed::No);
    }
    let Some(prepared) = prepare(shared, session, run, turn)? else {
        return Ok(Committed::No);
    };
    // The write was made with no lock held; the run may have moved on
    // meanwhile.
    if next_turn(shared, session, run)?.as_ref() != Some(turn) {
        return Ok(Committed::Again);
    }
    let committed = commit(shared, session, run, turn, prepared)?;
    if matches!(committed, Committed::Yes) {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.to_owned(), run.to_owned()));
    }
    Ok(committed)
}

/// How the next prompt goes into a run, decided from its live state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Turn {
    has_goal: bool,
    /// The Claude mode write confirmed before preparing this prompt.
    mode_request: Option<String>,
    /// A turn runs: only a steer prompt goes, into it.
    steer_only: bool,
    /// The turn a prompt written while none runs waits behind.
    wait_turn: Option<String>,
    /// The provider session of the run's finished handshake.
    ready: Option<String>,
    /// The agent's own ID of the running turn, once it named it.
    native: Option<String>,
    reported_speed: Option<String>,
}

/// How the next prompt goes into `run`, or `None` while none can.
fn next_turn(shared: &Shared, session: &str, run: &str) -> Result<Option<Turn>, String> {
    let live = shared.engine().live(session)?;
    let current = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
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
        return Ok(None);
    }
    // An agent that refuses a prompt while it asks gets it once answered.
    if !live.open_requests.is_empty()
        && !crate::harness::session_harness(&shared.db(), session)
            .map_err(|e| e.to_string())?
            .prompts_while_asking()
    {
        return Ok(None);
    }
    if choice_unanswered(&shared.db(), session, run, &live).map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let (steer_only, wait_turn) = match live.turn {
        // Codex refuses a steer into a manual compaction, and idle compaction
        // finishes before any queued prompt runs.
        TurnState::Running {
            cause: chasm_model::TurnCause::Compact { .. },
            ..
        } => return Ok(None),
        TurnState::Running { .. } => (true, None),
        TurnState::Idle {} => {
            // OpenCode can refuse a setting while keeping its previous
            // model or Build agent. In particular a rejected Plan choice
            // must never let a queued prompt run in Build.
            if live.ready_session(current).is_some() && shared.db().query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=?1 AND harness='opencode' \
                 AND ((model IS NOT NULL AND model IS NOT ?2) OR (mode IS NOT NULL AND mode IS NOT ?3)))",
                params![session, live.model, live.mode],
                |row| row.get::<_, bool>(0),
            ).map_err(|e| e.to_string())? {
                return Ok(None);
            }
            if in_flight(&shared.db(), session, run, live.last_turn).map_err(|e| e.to_string())? {
                return Ok(None);
            }
            (false, Some(turn_key(live.last_turn)))
        }
    };
    let mode_request = claude_mode_request(&shared.db(), session, run)?;
    if let Some(id) = &mode_request
        && !live
            .mode_answer
            .as_ref()
            .is_some_and(|answer| &answer.id == id && answer.accepted)
    {
        return Ok(None);
    }
    Ok(Some(Turn {
        has_goal: live.goal.is_some(),
        mode_request,
        steer_only,
        wait_turn,
        ready: live.ready_session(current).map(str::to_owned),
        native: live.native_turn.clone(),
        reported_speed: if matches!(live.run, RunState::Running { .. }) {
            live.speed.map(|r| r.tier)
        } else {
            None
        },
    }))
}

struct Approvals {
    harness: chasm_model::Harness,
    restart: bool,
    /// The mode a turn is given: bypassing permissions unless it asks,
    /// else the session's mode if the harness has it, else the default.
    mode: AgentMode,
}

fn approvals(db: &Connection, session: &str) -> rusqlite::Result<Option<Approvals>> {
    db.query_row(
        "SELECT harness, ask_approvals, run_ask_approvals, mode FROM sessions WHERE session_id = ?1",
        [session],
        |r| {
            let harness: chasm_model::Harness = crate::harness::column(r, 0)?;
            let ask: bool = r.get(1)?;
            let ran: Option<bool> = r.get(2)?;
            let chosen = r
                .get::<_, Option<String>>(3)?
                .and_then(|m| AgentMode::parse(&m))
                .filter(|m| *m != AgentMode::Bypass && harness.modes().contains(m));
            Ok(Approvals {
                harness,
                restart: harness.approvals_require_restart() && ran.is_some_and(|ran| ran != ask),
                mode: match ask {
                    false => AgentMode::Bypass,
                    true => chosen.unwrap_or(AgentMode::Default),
                },
            })
        },
    )
    .optional()
}

/// Restarts the session's current run in a new one if the approvals mode
/// it was launched with is no longer the session's, as the harness takes
/// the mode only at launch: stops the run once it is ready and idle, with
/// no request open and no prompt on its way, and resumes the session once
/// that stop completes. `true` while the run is being restarted, when
/// nothing more goes to it. A run that ended takes the mode when it is
/// resumed.
fn restart_for_approvals(shared: &Arc<Shared>, session: &str) -> Result<bool, String> {
    if !shared.state().session_blockers(session).is_empty() {
        return Ok(false);
    }
    let sql = |e: rusqlite::Error| e.to_string();
    let run = {
        let db = shared.db();
        let run: Option<Option<String>> = crate::session_row::current_run(&db, session)
            .optional()
            .map_err(sql)?;
        let Some(Some(run)) = run else {
            return Ok(false);
        };
        match crate::stop::restart_of(&db, session, &run).map_err(sql)? {
            Some(true) => {
                drop(db);
                resume_restarted(shared, session, &run)?;
                return Ok(true);
            }
            Some(false) => return Ok(true),
            None => {}
        }
        if !approvals(&db, session)
            .map_err(sql)?
            .is_some_and(|a| a.restart)
            || crate::seal::ended(&db, session, &run)
                .map_err(sql)?
                .is_some()
        {
            return Ok(false);
        }
        run
    };
    let seq = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
    let live = shared.engine().live(session)?;
    // Its handshake names the provider session the new run resumes.
    if live.run != (RunState::Running { run: seq })
        || live.ready_session(seq).is_none()
        || !matches!(live.turn, TurnState::Idle {})
        || !live.open_requests.is_empty()
        || in_flight(&shared.db(), session, &run, live.last_turn).map_err(sql)?
    {
        return Ok(false);
    }
    stop_to_restart(
        shared,
        session,
        (&run, seq),
        "for its approvals mode",
        |tx| Ok(approvals(tx, session)?.is_some_and(|a| a.restart)),
    )
}

/// Stops the session's current run `run`, found idle, to resume the
/// session in a new one ([`resume_restarted`]), if `wanted` still holds in
/// the transaction that records the stop and nothing is on its way to the
/// run. Whether the run is being stopped.
fn stop_to_restart(
    shared: &Shared,
    session: &str,
    (run, seq): (&str, RunSeq),
    why: &str,
    wanted: impl FnOnce(&Connection) -> rusqlite::Result<bool>,
) -> Result<bool, String> {
    stop_as(shared, session, (run, seq), why, |tx| {
        match wanted(tx).map_err(|e| e.to_string())? {
            true => crate::stop::request_restart(tx, session, run, now_ms()).map(Some),
            false => Ok(None),
        }
    })
}

/// Stops the session's current run `run`, as `request` records it, if it does and nothing is on its way to the run. Whether the run is
/// being stopped.
fn stop_as(
    shared: &Shared,
    session: &str,
    (run, seq): (&str, RunSeq),
    why: &str,
    request: impl FnOnce(&Connection) -> Result<Option<crate::stop::Requested>, String>,
) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let requested = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let st = shared.state();
        let on_its_way: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 AND run_id = ?2 \
                 AND status = 'pending' AND kind IN ('user', 'raw'))",
                [session, run],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if on_its_way
            || crate::disposition::is_archived(&tx, session).map_err(sql)?
            || !matches!(
                writable(&tx, &st, session, seq).map_err(sql)?,
                Writable::Yes(_)
            )
        {
            return Ok(false);
        }
        let Some(requested) = request(&tx)? else {
            return Ok(false);
        };
        tx.commit().map_err(sql)?;
        requested
    };
    if matches!(requested, crate::stop::Requested::Accepted) {
        eprintln!("chasmd: session {session}: stopping run {run} {why}");
        crate::stop::requested(shared, session, run);
    }
    Ok(true)
}

/// Has the queued prompts of `session` resume it from `run`, once that
/// ended: how many there are.
pub(crate) fn resume_queued_from(
    tx: &Connection,
    session: &str,
    run: &str,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE prompts SET resume_from = ?2 WHERE session_id = ?1 AND status = 'queued'",
        [session, run],
    )
}

/// Stops the run `run` of an automation's chat whose worktree is gone,
/// and has the queued prompts resume it, which brings the worktree back
/// first ([`crate::automation::tree::ensure`]). Whether it is being stopped.
fn leave_lost_worktree(shared: &Shared, session: &str, run: &str) -> Result<bool, String> {
    if !(shared.with_db(|db| crate::automation::tree::lost(db, session)))
        .map_err(|e| e.to_string())?
    {
        return Ok(false);
    }
    let seq = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
    let why = "whose worktree is gone";
    stop_as(
        shared,
        session,
        (run, seq),
        why,
        |tx| match resume_queued_from(tx, session, run).map_err(|e| e.to_string())? {
            0 => Ok(None),
            _ => crate::stop::request_idle(tx, session, run, now_ms()).map(Some),
        },
    )
}

/// Whether `live`'s run `run` is idle after a turn it ended signed out,
/// with nothing open that a new process would lose the answer to; its
/// provider session, which a new run would resume.
fn refused_signed_out(live: &LiveState, run: RunSeq) -> Option<&str> {
    let end = live.last_turn_end.as_ref()?;
    let refused = live.run == (RunState::Running { run })
        && matches!(live.turn, TurnState::Idle {})
        && live.open_requests.is_empty()
        && end.turn.run == run
        && Some(end.turn) == live.last_turn
        && matches!(end.outcome, chasm_model::TurnOutcome::SignedOut {});
    live.provider_session.as_deref().filter(|_| refused)
}

/// Restarts Claude's run `run` in a new one, for the queued prompts to go
/// to, if its last turn ended signed out while Claude's status command says
/// the profile is signed in: a Claude process can go on refusing prompts
/// for want of a login that a new process finds. `true` while the run is
/// being restarted, when nothing more goes to it.
///
/// Only a prompt queued after the refused one brings this about, and the
/// new run has no refused turn of its own, so each prompt restarts Claude
/// at most once; the refused prompt itself isn't sent again. Signed out for
/// real, or when that can't be told, the prompt goes to the run as it is.
/// The status command may take seconds, so this isn't for the scheduler's
/// own thread.
fn restart_for_login(shared: &Shared, session: &str, run: &str) -> Result<bool, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    if crate::harness::session_harness(&shared.db(), session).map_err(sql)?
        != chasm_model::Harness::Claude
    {
        return Ok(false);
    }
    let seq = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
    let live = shared.engine().live(session)?;
    let Some(native) = refused_signed_out(&live, seq) else {
        return Ok(false);
    };
    if !crate::harness::claude_can_restart(shared, session, native)? {
        return Ok(false);
    }
    // The run may have moved on while the status command ran.
    if !shared.state().session_blockers(session).is_empty()
        || refused_signed_out(&shared.engine().live(session)?, seq).is_none()
    {
        return Ok(false);
    }
    stop_to_restart(shared, session, (run, seq), "to pick up its login", |tx| {
        tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
            [session],
            |r| r.get(0),
        )
    })
}

/// Resumes `session` from run `run`, which chasm stopped to restart it, on
/// a thread of its own. The new run's attach pokes the scheduler again.
/// One that can't resume gives the restart up, leaving the session ended;
/// one that fails is tried again the next time the scheduler looks. One
/// in a worktree being removed waits for the removal: archiving the
/// session takes the restart, and a removal that ends without pokes it.
fn resume_restarted(shared: &Arc<Shared>, session: &str, run: &str) -> Result<(), String> {
    // Archived once the stop completed: nothing restarts it.
    if crate::disposition::is_archived(&shared.db(), session).map_err(|e| e.to_string())? {
        crate::stop::take_restart(&shared.db(), session, run).map_err(|e| e.to_string())?;
        return Ok(());
    }
    if crate::removal::holds_session(&shared.db(), session).map_err(|e| e.to_string())? {
        eprintln!("chasmd: session {session}: restart waits for its worktree's removal");
        return Ok(());
    }
    let Some(permit) = resume::Permit::try_begin(shared, session) else {
        return Ok(());
    };
    let (shared, session, run) = (shared.clone(), session.to_owned(), run.to_owned());
    thread::Builder::new()
        .name("chasmd-resume".into())
        .spawn(move || {
            let why = match resume::resume_for_restart(&shared, &session, &run, &permit) {
                Ok(resume::Resumed::Started { run_id, .. }) => {
                    eprintln!("chasmd: session {session}: restarted in run {run_id}");
                    return;
                }
                Ok(resume::Resumed::Blocked { check, detail }) => {
                    format!("cannot restart ({check:?}): {detail}")
                }
                Ok(resume::Resumed::Fenced) => {
                    eprintln!(
                        "chasmd: session {session}: restart waits for its worktree's removal"
                    );
                    drop(permit);
                    // A removal that ended meanwhile found the permit taken.
                    match crate::removal::holds_session(&shared.db(), &session) {
                        Ok(true) => {}
                        Ok(false) => shared.poke(&session),
                        Err(e) => eprintln!("chasmd: session {session}: {e}"),
                    }
                    return;
                }
                Err(e) => format!("restarting failed: {e}"),
            };
            eprintln!("chasmd: session {session}: {why}");
            // The session stays ended, as a run that exited does.
            if let Err(e) = crate::stop::take_restart(&shared.db(), &session, &run) {
                eprintln!("chasmd: session {session}: {e}");
            }
            drop(permit);
            // Its prompts wait for a resume of their own.
            shared.poke(&session);
        })
        .map(drop)
        .map_err(|e| format!("cannot start a resume: {e}"))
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
    let driver = crate::harness::session_driver(&shared.db(), session)?;
    let Some(payload) = driver.probe_context(&intent) else {
        return Ok(());
    };
    enqueue_control(shared, session, *run, &intent, &payload)
}

/// Asks the session's running run, once, for the commands its prompts can
/// name, for a harness that reports them only when asked.
fn list_commands(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    if !shared.state().session_blockers(session).is_empty() {
        return Ok(());
    }
    let RunState::Running { run } = shared.engine().live(session)?.run else {
        return Ok(());
    };
    let intent = IntentId::commands(session, &run.to_string());
    let driver = crate::harness::session_driver(&shared.db(), session)?;
    let interactions = shared
        .state()
        .conns
        .get(&(session.to_owned(), run.to_string()))
        .is_some_and(|link| {
            link.features
                .contains(chasm_shim_protocol::Features::INTERACTIONS)
        });
    let Some(payload) = driver.list_commands(&intent, interactions) else {
        return Ok(());
    };
    enqueue_control(shared, session, run, &intent, &payload)
}

/// Writes control request `payload` to `run` as `intent`, unless it was
/// written already or the run can't take writes now.
fn enqueue_control(
    shared: &Arc<Shared>,
    session: &str,
    run: RunSeq,
    intent: &str,
    payload: &[u8],
) -> Result<(), String> {
    let mut db = shared.db();
    if outbox::get(&db, intent)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    let run_id = run.to_string();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    if !matches!(
        writable(&tx, &st, session, run).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(());
    }
    match outbox::enqueue_action(
        &tx,
        outbox::Intent {
            id: intent,
            session,
            run: &run_id,
            kind: "control",
            payload,
            action: None,
        },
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
    given(shared, session);
    Ok(())
}

/// Tells the Index the session's choices were given to its run, so it
/// shows them no longer as to come.
fn given(shared: &Shared, session: &str) {
    if let Ok(id) = session.parse() {
        shared.publish(crate::publish::global::GlobalMsg::Session(id));
    }
}

/// A queued prompt waits for Claude to confirm this exact choice, including
/// when it replaces a refused switch away from Bypass.
fn claude_mode_request(
    db: &Connection,
    session: &str,
    run: &str,
) -> Result<Option<String>, String> {
    let action: Option<String> = db.query_row(
        "SELECT mode_action FROM sessions WHERE session_id = ?1 AND harness = 'claude' AND mode_action IS NOT NULL",
        [session], |r| r.get(0)
    ).optional().map_err(|e|e.to_string())?;
    let Some(action) = action else {
        return Ok(None);
    };
    let intent = IntentId::setting("mode", session, run, &action);
    Ok(Some(crate::harness::claude::request_id(&intent)))
}

/// A refused restoration spends the Auto choice. Give Default its own
/// intent so a refusal of that switch also holds the queue.
fn restore_default(shared: &Shared, session: &str) -> Result<(), String> {
    let live = shared.engine().live(session)?;
    let Some(answer) = live
        .mode_answer
        .as_ref()
        .filter(|a| a.restoring && !a.accepted)
    else {
        return Ok(());
    };
    let run = answer.run;
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if claude_mode_request(&tx, session, &run.to_string())?.as_ref() == Some(&answer.id) {
        tx.execute(
            "UPDATE sessions SET mode = 'default', mode_action = ?1 WHERE session_id = ?2 AND mode = 'auto'",
            params![ulid::Ulid::generate().to_string(), session],
        ).map_err(|e|e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A session's choice for its turns, by its column of `sessions`, which
/// also names its intents: in the order a run takes them.
const CHOICES: [&str; 4] = ["model", "effort", "mode", "speed"];

/// Writes the choices the user made for the session to its current run,
/// those the run wasn't given yet, if it is between turns.
fn give_choices(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    if !shared.state().session_blockers(session).is_empty() {
        return Ok(());
    }
    let run_id: Option<String> = crate::session_row::current_run(&shared.db(), session)
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let Some(run_id) = run_id else {
        return Ok(());
    };
    let run = crate::source::parse_run(&run_id).ok_or_else(|| format!("bad run {run_id}"))?;
    let live = shared.engine().live(session)?;
    let paid = matches!(live.run, RunState::Running{run:r} if r == run)
        && live
            .speed
            .as_ref()
            .is_some_and(|s| s.tier != chasm_model::STANDARD);
    let own = settings_choices(shared, session, run, &live)?;
    let mut db = shared.db();
    // The settings' model is given where none is chosen.
    let on = (own.iter().find(|(setting, ..)| *setting == "model"))
        .map(|(_, model, _)| model.as_str())
        .or(live.model.as_deref());
    if drop_refused_effort(&db, session, &live.models, on).map_err(|e| e.to_string())? {
        given(shared, session);
    }
    if pending_choices(&db, session, &run_id, &own)?.is_empty()
        && (!paid
            || db
                .query_row(
                    "SELECT speed IS NOT NULL FROM sessions WHERE session_id = ?1",
                    [session],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|e| e.to_string())?)
    {
        return Ok(());
    }
    // Between turns of this run, or before its first: a run shows in the
    // evidence from its first line on.
    let current = match live.run {
        RunState::Running { run: r } => r == run,
        RunState::NotStarted {} => true,
        RunState::Ended { run: r, .. } => r < run,
    };
    // During a turn, only a mode its harness applies there goes.
    let mid_turn = !matches!(live.turn, TurnState::Idle {});
    if mid_turn
        && !crate::harness::session_harness(&db, session)
            .map_err(|e| e.to_string())?
            .mode_mid_turn()
    {
        return Ok(());
    }
    if !current
        || live
            .open_requests
            .iter()
            .any(|r| matches!(r.req, Request::Unsupported { .. }))
        || (!mid_turn
            && in_flight(&db, session, &run_id, live.last_turn).map_err(|e| e.to_string())?)
        || choice_unanswered(&db, session, &run_id, &live).map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    let ready = live.ready_session(run);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    if !matches!(
        writable(&tx, &st, session, run).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(());
    }
    // A provider default never grants permission to use a paid tier.
    if paid && !mid_turn {
        tx.execute("UPDATE sessions SET speed = ?1, speed_action = 'restore' WHERE session_id = ?2 AND speed IS NULL",
            params![chasm_model::STANDARD, session]).map_err(|e| e.to_string())?;
    }
    if !enqueue_choices(&tx, session, &run_id, ready, mid_turn, &live, &own)? {
        return Ok(());
    }
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);
    drop(db);
    shared.engine().control_changed(session);
    crate::live::kick(shared, &(session.to_owned(), run_id));
    given(shared, session);
    Ok(())
}

/// A model or effort of a harness's settings: its name in [`CHOICES`], its
/// value, and what names its intent in place of the action that chose it.
type SettingsChoice = (&'static str, String, String);

/// The model and effort the harness's settings name, for a run whose agent
/// doesn't follow them itself ([`HarnessDriver::ignores_settings`]): they
/// are given to it where the user chose none. Empty until the run lists its
/// models, and during a turn. The effort is named for its model and the
/// action that chose it, as each switch can change it, and only where that
/// model takes it.
///
/// [`HarnessDriver::ignores_settings`]: crate::harness::HarnessDriver::ignores_settings
fn settings_choices(
    shared: &Shared,
    session: &str,
    run: chasm_model::RunSeq,
    live: &LiveState,
) -> Result<Vec<SettingsChoice>, String> {
    if live.ready_session(run).is_none() || !matches!(live.turn, TurnState::Idle {}) {
        return Ok(Vec::new());
    }
    let (harness, cwd, chosen, action) = shared
        .db()
        .query_row(
            "SELECT harness, cwd, model, model_action FROM sessions WHERE session_id = ?1",
            [session],
            |r| {
                Ok((
                    crate::harness::column(r, 0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    if !crate::harness::driver(harness).ignores_settings() {
        return Ok(Vec::new());
    }
    let engine = shared.engine();
    let profile = engine.profile_of(session)?;
    let set = engine.start_settings(harness, Path::new(&cwd), &profile, chosen.as_deref());
    let model = (set.model.as_ref()).and_then(|m| live.model_option(m.value()));
    let on = match chosen.as_deref() {
        Some(chosen) => live.model_option(chosen),
        None => model.or_else(|| live.model_option(live.model.as_deref()?)),
    };
    let mut own = Vec::new();
    if let Some(model) = model {
        own.push(("model", model.id.clone(), "settings".to_owned()));
    }
    if let (Some(effort), Some(on)) = (&set.effort, on)
        && on.efforts.iter().any(|e| e == effort.value())
    {
        let named = match action {
            Some(action) => format!("settings:{}:{action}", on.id),
            None => format!("settings:{}", on.id),
        };
        own.push(("effort", effort.value().to_owned(), named));
    }
    Ok(own)
}

/// Drops the effort chosen for `session` if the model its next turn runs
/// on, the one chosen or else `on`, is known by `models` not to take it;
/// whether it did. An effort chosen before its agent listed its models, or
/// for another model, would be refused, and isn't the session's.
pub(crate) fn drop_refused_effort(
    db: &Connection,
    session: &str,
    models: &[chasm_model::ModelOption],
    on: Option<&str>,
) -> rusqlite::Result<bool> {
    let row = db
        .query_row(
            "SELECT harness, model, effort FROM sessions \
             WHERE session_id = ?1 AND effort IS NOT NULL",
            [session],
            |r| {
                Ok((
                    crate::harness::column(r, 0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((harness, chosen, effort)) = row else {
        return Ok(false);
    };
    let refused = (chosen.as_deref().or(on))
        .and_then(|on| chasm_model::ModelOption::find(models, on))
        .is_some_and(|on| on.refuses_effort(harness, &effort));
    if refused {
        db.execute(
            "UPDATE sessions SET effort = NULL, effort_action = NULL WHERE session_id = ?1",
            [session],
        )?;
    }
    Ok(refused)
}

/// The last `/clear` given to `run` of an agent that opens a new session
/// for it with none of the choices the run was given before, and when.
fn choices_cleared(
    db: &Connection,
    harness: chasm_model::Harness,
    session: &str,
    run: &str,
) -> rusqlite::Result<Option<(String, i64)>> {
    if !crate::harness::driver(harness).ignores_settings() {
        return Ok(None);
    }
    let mut stmt = db.prepare_cached(
        "SELECT p.text, p.action_id, o.created_at FROM prompts p \
         JOIN outbox o ON o.intent_id = p.intent_id \
         WHERE p.session_id = ?1 AND p.run = ?2 AND length(p.text) < 100 \
         ORDER BY p.seq DESC",
    )?;
    let mut rows = stmt.query([session, run])?;
    while let Some(r) = rows.next()? {
        let text: String = r.get(0)?;
        if harness.context_command(&text) == Some(chasm_model::ContextCommand::Clear) {
            return Ok(Some((r.get(1)?, r.get(2)?)));
        }
    }
    Ok(None)
}

/// The session's choices `run` wasn't given yet, as `(setting, value,
/// intent)`, in [`CHOICES`] order: the user's, else those of `own`
/// ([`settings_choices`]). A harness that takes its mode with each turn
/// (Codex) has no mode to be given.
fn pending_choices(
    db: &Connection,
    session: &str,
    run: &str,
    own: &[SettingsChoice],
) -> Result<Vec<(&'static str, String, String)>, String> {
    let row: Option<(chasm_model::Harness, [Option<String>; 8])> = db
        .query_row(
            "SELECT model, model_action, effort, effort_action, mode, mode_action, speed, speed_action, harness \
             FROM sessions WHERE session_id = ?1",
            [session],
            |r| {
                Ok((
                    crate::harness::column(r, 8)?,
                    [
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ],
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((harness, row)) = row else {
        return Ok(Vec::new());
    };
    let cleared = choices_cleared(db, harness, session, run).map_err(|e| e.to_string())?;
    let given = |intent: &str| {
        outbox::get(db, intent)
            .map(|row| row.map(|row| row.created_at))
            .map_err(|e| e.to_string())
    };
    let mut pending = Vec::new();
    for (ix, setting) in CHOICES.into_iter().enumerate() {
        if setting == "mode" && !harness.agent_modes() {
            continue;
        }
        let (value, action) = match (&row[2 * ix], &row[2 * ix + 1]) {
            (Some(value), Some(action)) => (value, action),
            (Some(_), None) => continue,
            (None, _) => match own.iter().find(|(s, ..)| *s == setting) {
                Some((_, value, named)) => (value, named),
                None => continue,
            },
        };
        let mut intent = IntentId::setting(setting, session, run, action);
        if let (Some(at), Some((clear, cleared_at))) = (given(&intent)?, &cleared)
            && at <= *cleared_at
        {
            intent = format!("{intent}@{clear}");
        }
        if given(&intent)?.is_none() {
            pending.push((setting, value.clone(), intent));
        }
    }
    Ok(pending)
}

/// Writes the session's choices `run` wasn't given yet to it in `tx`,
/// those its driver can give now, in the agent's session `ready`; only
/// the mode `mid_turn`. Whether it wrote any.
fn enqueue_choices(
    tx: &Connection,
    session: &str,
    run: &str,
    ready: Option<&str>,
    mid_turn: bool,
    live: &LiveState,
    own: &[SettingsChoice],
) -> Result<bool, String> {
    let mut pending = pending_choices(tx, session, run, own)?;
    if mid_turn {
        pending.retain(|(setting, ..)| *setting == "mode");
    }
    if pending.is_empty() {
        return Ok(false);
    }
    let harness = crate::harness::session_harness(tx, session).map_err(|e| e.to_string())?;
    let driver = crate::harness::driver(harness);
    let mut wrote = false;
    for (setting, value, mut intent) in pending {
        let choice = match setting {
            "model" => Choice::Model(&value),
            "effort" => Choice::Effort(&value),
            "speed" => Choice::Speed(&value),
            _ => match chasm_model::AgentMode::parse(&value) {
                Some(mode) => Choice::Mode(mode),
                None => continue,
            },
        };
        // A mode reported by the provider alone grants no permission to
        // restore Auto. Only an answer to this session's same choice counts.
        let mut payload = if setting == "mode"
            && value == "auto"
            && let Some(answer) = &live.mode_answer
            && claude_mode_request(tx, session, &answer.run.to_string())?.as_ref()
                == Some(&answer.id)
        {
            if !answer.accepted {
                continue;
            }
            crate::harness::claude::restore_auto(&intent)
        } else if let Some(payload) = driver.choose(&intent, choice, ready) {
            payload
        } else {
            continue;
        };
        if setting == "speed" && value != chasm_model::STANDARD {
            // A saved choice can outlive the model or the offer. Codex
            // lists models in its handshake. Ask Claude before replay.
            if harness == chasm_model::Harness::Claude
                && outbox::get(tx, &format!("{intent}:check"))
                    .map_err(|e| e.to_string())?
                    .is_none()
            {
                intent.push_str(":check");
                payload = crate::harness::claude::check_speed(&intent);
            } else if !speed_available(live, &value)
                || (harness == chasm_model::Harness::Claude && live.speed.is_none())
            {
                let clear = live
                    .speed
                    .as_ref()
                    .is_some_and(|r| r.tier != chasm_model::STANDARD);
                tx.execute(
                    "UPDATE sessions SET speed = ?1 WHERE session_id = ?2",
                    params![clear.then_some(chasm_model::STANDARD), session],
                )
                .map_err(|e| e.to_string())?;
                wrote = true;
                if !clear {
                    continue;
                }
                payload = driver
                    .choose(&intent, Choice::Speed(chasm_model::STANDARD), ready)
                    .unwrap();
            }
        }
        match outbox::enqueue_action(
            tx,
            outbox::Intent {
                id: &intent,
                session,
                run,
                kind: "control",
                payload: &payload,
                action: None,
            },
            now_ms(),
        ) {
            Ok(_) | Err(EnqueueError::Conflict(_)) => wrote = true,
            Err(e) => return Err(e.to_string()),
        }
        if driver.answers_choices() {
            break;
        }
    }
    Ok(wrote)
}

fn speed_available(live: &LiveState, tier: &str) -> bool {
    chasm_model::ModelOption::speed_model(&live.models, live.model.as_deref())
        .is_some_and(|m| m.supports_speed(tier))
        && live
            .speed
            .as_ref()
            .and_then(chasm_model::SpeedReport::blocked)
            .is_none()
}

/// Whether run `run` of `session` has yet to answer a choice chasm gave
/// it, for a harness that answers them: one written, or to be, that
/// can reach it, beyond those `live` shows it answered.
pub(crate) fn choice_unanswered(
    db: &Connection,
    session: &str,
    run: &str,
    live: &LiveState,
) -> rusqlite::Result<bool> {
    let all =
        crate::harness::driver(crate::harness::session_harness(db, session)?).answers_choices();
    let mut given = 0;
    for setting in CHOICES {
        if !all && setting != "speed" {
            continue;
        }
        let n: u32 = db.query_row(
            "SELECT COUNT(*) FROM outbox WHERE session_id = ?1 AND run_id = ?2 \
                 AND intent_id LIKE ?3 AND status IN ('pending', 'written')",
            params![session, run, format!("{setting}:%")],
            |r| r.get(0),
        )?;
        given += n;
    }
    let answered = if matches!(live.run, RunState::Running { .. }) {
        live.choices_answered
    } else {
        0
    };
    Ok(given > answered)
}

/// Moves the session's current run on towards taking prompts: refuses
/// the agent's requests chasm doesn't serve if its driver wants that,
/// sends back the calls its safety check flagged while it bypasses
/// permissions ([`LiveState::sending_back`]), writes the next step of its
/// handshake, or stops it if its handshake failed.
fn prepare_run(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    if !shared.state().session_blockers(session).is_empty() {
        return Ok(());
    }
    let (driver, cwd, run, ask_approvals) = {
        let db = shared.db();
        let row: Option<(String, Option<String>, bool)> = db
            .query_row(
                "SELECT cwd, current_run, COALESCE(run_ask_approvals, ask_approvals) \
                 FROM sessions WHERE session_id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((cwd, Some(run), ask_approvals)) = row else {
            return Ok(());
        };
        (
            crate::harness::session_driver(&db, session)?,
            cwd,
            run,
            ask_approvals,
        )
    };
    let seq = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
    let crate::session::Snapshot {
        live,
        control,
        missed_steers,
        ..
    } = shared.engine().snapshot(session)?;
    if matches!(live.run, RunState::Ended { run: ended, .. } if ended >= seq) {
        return Ok(());
    }
    // Only the original steer intent can be returned to the queue. A
    // restart may replay the refusal after the prompt has gone out again.
    if !missed_steers.is_empty() {
        let mut db = shared.db();
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let mut returned = false;
        for action in missed_steers {
            let action = action.to_string();
            let intent = format!("{}:steer", IntentId::dispatch(session, &run, &action));
            let changed = tx.execute(
                "UPDATE prompts SET status='queued', mode='queue', run=NULL, intent_id=NULL, notes=0 \
                 WHERE session_id=?1 AND action_id=?2 AND intent_id=?3 AND status='dispatched'",
                params![session, action, intent],
            ).map_err(|e| e.to_string())?;
            if changed > 0 {
                returned = true;
                tx.execute(
                    "UPDATE stopped_jobs SET carried_by=NULL WHERE session_id=?1 AND carried_by=?2",
                    params![session, action],
                )
                .map_err(|e| e.to_string())?;
                crate::watches::carry::restore(&tx, session, &action).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        // They can wait there for a turn to end.
        if returned {
            shared.engine().control_changed(session);
        }
    }
    let mut writes = Vec::new();
    if let Some((key, payload)) = control
        && matches!(live.run, RunState::Running { run } if run == seq)
    {
        writes.push((format!("control:{session}:{run}:{key}"), payload));
    }
    if driver.refuses_unsupported() {
        for open in &live.open_requests {
            if open.id.run == seq && matches!(open.req, Request::Unsupported { .. }) {
                let refusal =
                    driver.reply(&open.id.provider, &open.req, crate::harness::Reply::Refuse);
                if let Some(payload) = refusal {
                    let intent = IntentId::approve(session, &run, &open.id.provider);
                    writes.push((intent, payload));
                }
            }
        }
    }
    for open in live.sending_back.iter().filter(|r| r.id.run == seq) {
        let Request::Approval {
            flagged: Some(reason),
            ..
        } = &open.req
        else {
            continue;
        };
        // The intent any answer to the request takes, so it gets one.
        if let Some(payload) = driver.send_back(&open.id.provider, reason) {
            let intent = IntentId::approve(session, &run, &open.id.provider);
            writes.push((intent, payload));
        }
    }
    let resume = resume_target(&shared.db(), session, &run).map_err(|e| e.to_string())?;
    let fork_at = fork_at(&shared.db(), session, &live)?;
    let harness_env = crate::profile::run_harness_env(
        &shared.db(),
        shared.engine().source().as_ref(),
        &shared.settings.config(),
        session,
        seq,
    )?;
    let ctx = crate::harness::RunCtx {
        session,
        run: seq,
        cwd: &cwd,
        resume: resume.as_deref(),
        fork_at: fork_at.as_deref().map(crate::harness::ForkAt::stored),
        plugins: shared.engine().plugins(),
        ask_approvals,
        harness_env: &harness_env,
    };
    match driver.handshake(&ctx, &live) {
        crate::harness::Next::Ready => {}
        crate::harness::Next::Write { intent, payload } => {
            // A step that couldn't reach the agent gets no answer.
            let status = outbox::get(&shared.db(), &intent)
                .map_err(|e| e.to_string())?
                .map(|row| row.status);
            if matches!(
                status,
                Some(outbox::Status::Failed | outbox::Status::Unsent)
            ) {
                return stop_failed(shared, session, &run, seq);
            }
            writes.push((intent, payload));
        }
        crate::harness::Next::Failed => return stop_failed(shared, session, &run, seq),
    }
    let mut db = shared.db();
    let mut fresh = Vec::new();
    for write in writes {
        if outbox::get(&db, &write.0)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            fresh.push(write);
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    if !matches!(
        writable(&tx, &st, session, seq).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(());
    }
    for (intent, payload) in &fresh {
        match outbox::enqueue(&tx, intent, session, &run, "control", payload, now_ms()) {
            Ok(_) | Err(EnqueueError::Conflict(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);
    drop(db);
    shared.engine().control_changed(session);
    crate::live::kick(shared, &(session.to_owned(), run));
    Ok(())
}

/// The harness's session run `run` of `session` continues: the one its
/// resume named, or the one the session was made to continue.
fn resume_target(db: &Connection, session: &str, run: &str) -> rusqlite::Result<Option<String>> {
    let resumed: Option<Option<String>> = db
        .query_row(
            "SELECT provider_session_id FROM resume_attempts \
             WHERE session_id = ?1 AND new_run = ?2 ORDER BY attempt_id DESC LIMIT 1",
            [session, run],
            |r| r.get(0),
        )
        .optional()?;
    match resumed {
        Some(target) => Ok(target),
        None => db
            .query_row(
                "SELECT resume_from FROM sessions WHERE session_id = ?1",
                [session],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten),
    }
}

/// Where a run of `session` forks the agent's session it resumes, as
/// `session_forks.resume_at` holds it: a rewind's point until a run names
/// a session of its own, else a fork's until its agent named one.
fn fork_at(db: &Connection, session: &str, live: &LiveState) -> Result<Option<String>, String> {
    use crate::rewind::Continue;
    Ok(match crate::rewind::pending(db, session)? {
        Some(Continue::Fork { at, .. }) => Some(at),
        Some(Continue::Afresh) => None,
        None if live.provider_session.is_none() => {
            crate::fork::pending(db, session)?.map(|f| f.resume_at)
        }
        None => None,
    })
}

/// Stops run `run` of `session`, whose handshake failed, unless it ended
/// or is being stopped already.
fn stop_failed(shared: &Arc<Shared>, session: &str, run: &str, seq: RunSeq) -> Result<(), String> {
    let live = shared.engine().live(session)?;
    if matches!(live.run, RunState::Ended { run: ended, .. } if ended >= seq) {
        return Ok(());
    }
    let requested = {
        let mut db = shared.db();
        if crate::stop::is_stopped(&db, session, seq).map_err(|e| e.to_string())? {
            return Ok(());
        }
        crate::stop::commit_handshake_failed(&mut db, session, run, now_ms())?
    };
    if matches!(requested, crate::stop::Requested::Accepted) {
        eprintln!("chasmd: session {session}: run {run}'s handshake failed; stopping it");
        crate::stop::requested(shared, session, run);
    }
    Ok(())
}

/// The queued prompts asking to resume `session` from `run`, if `run`
/// has ended, its stop if it has one has completed, and there are any.
fn resume_wanted(
    db: &Connection,
    session: &str,
    run: &str,
) -> rusqlite::Result<Option<Vec<String>>> {
    let marked = marked(db, session, run)?;
    // Recorded before the session hears of the end, which pokes again; a
    // stop of the run pokes once it completes.
    Ok(
        if !marked.is_empty()
            && crate::seal::ended(db, session, run)?.is_some()
            && !crate::stop::unfinished(db, session, run)?
        {
            Some(marked)
        } else {
            None
        },
    )
}

/// Has `session` started again as if for the first time, for the prompts that
/// ask to resume from `run`, if no run of it ever got an agent: there is
/// nothing to resume then. Whether it was. A side chat's resume does that
/// itself.
fn start_afresh(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    if resume_wanted(db, session, run)?.is_none() {
        return Ok(false);
    }
    let tx = db.unchecked_transaction()?;
    let afresh = tx.execute(
        "UPDATE sessions SET current_run = NULL WHERE session_id = ?1 AND current_run = ?2 \
         AND side_chat_of IS NULL AND NOT EXISTS (SELECT 1 FROM runs r \
           WHERE r.session_id = ?1 AND r.end_detail IS NOT ?3)",
        [session, run, crate::recovery::NEVER_STARTED],
    )?;
    if afresh == 0 {
        return Ok(false);
    }
    eprintln!("chasmd: session {session}: its launch was cut off; launching it again");
    tx.execute(
        "UPDATE prompts SET resume_from = NULL WHERE session_id = ?1 AND resume_from = ?2",
        [session, run],
    )?;
    tx.commit()?;
    Ok(true)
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
            crate::kill_point("resume-for-prompt");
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
                Ok(resume::Resumed::Fenced) => {
                    eprintln!(
                        "chasmd: session {session}: resuming for a sent prompt waits for its \
                         worktree's removal"
                    );
                    false
                }
                Err(e) => {
                    eprintln!("chasmd: session {session}: resuming for a sent prompt failed: {e}");
                    false
                }
            };
            if tried && let Err(e) = unmark(&shared, &session, &run, &marked) {
                eprintln!("chasmd: session {session}: {e}");
            }
            // The session's `Live` says why the resume couldn't start.
            if matches!(resumed, Ok(resume::Resumed::Blocked { .. })) {
                shared.engine().control_changed(&session);
            }
            // A send's poke while the permit was held found it taken, so
            // its mark is looked for only once the permit is free, as is
            // the end of a removal that fenced the resume.
            drop(permit);
            let poke = match resumed {
                Ok(resume::Resumed::Fenced) => {
                    crate::removal::holds_session(&shared.db(), &session)
                        .map(|held| !held)
                        .map_err(|e| e.to_string())
                }
                _ => marked_since(&shared, &session, &run, &marked),
            };
            match poke {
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

/// The next prompt for a run and its write.
struct Prepared {
    prompt: Queued,
    intent: String,
    payload: Vec<u8>,
    /// The mode it was written for.
    mode: AgentMode,
    /// The rewind or handover whose conversation it carries to the agent.
    catch_up: Option<ActionId>,
    /// The rewind or handover owed when it was prepared, carried or not.
    owed: Option<ActionId>,
    /// The notes of stopped commands it carries.
    notes: Vec<i64>,
    /// The watch findings owed when it was prepared, carried or not.
    findings: Vec<i64>,
    /// Whether it carries them, shown or counted.
    carries_findings: bool,
    /// A manual compaction: no prompt, so it carries nothing and its turn
    /// takes no checkpoint.
    compact: bool,
}

/// Whether [`commit`] moved the prompt.
enum Committed {
    Yes,
    /// Nothing to move, or the run can't be written to.
    No,
    /// Another prompt went ahead of it, or it is gone.
    Again,
}

/// The next prompt for `run`, the oldest steer prompt if only steers go,
/// else the oldest, with its write: its attachments are read from the store
/// and encoded with no lock held, so a large image doesn't stall other
/// actions. `None` if there is none, or the harness can't write it.
fn prepare(
    shared: &Shared,
    session: &str,
    run: &str,
    turn: &Turn,
) -> Result<Option<Prepared>, String> {
    let seq = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
    let (prompt, harness, mode) = {
        let db = shared.db();
        // As [`commit`] will find it, so nothing is read for a run that
        // can't take it.
        let writable = writable(&db, &shared.state(), session, seq).map_err(|e| e.to_string())?;
        if !matches!(writable, Writable::Yes(_)) {
            return Ok(None);
        }
        let Some(Approvals {
            harness,
            restart,
            mode,
            ..
        }) = approvals(&db, session).map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        if !turn.steer_only && restart {
            return Ok(None);
        }
        let Some(prompt) = next_prompt(&db, session, turn.steer_only)? else {
            return Ok(None);
        };
        (prompt, harness, mode)
    };
    let driver = crate::harness::driver(harness);
    // `/clear` has Codex start a new thread, and agy open a new session,
    // once the run's is open, and between turns only.
    let clear = matches!(
        harness,
        chasm_model::Harness::Codex | chasm_model::Harness::Agy
    ) && harness.context_command(&prompt.text)
        == Some(chasm_model::ContextCommand::Clear);
    if clear && (turn.steer_only || turn.ready.is_none()) {
        return Ok(None);
    }
    // The user's `/compact` has Codex compact the open thread, between
    // turns; it has no input of its own.
    if compacts(harness, &prompt) {
        let Some(thread) = turn.ready.as_deref().filter(|_| !turn.steer_only) else {
            return Ok(None);
        };
        let intent = IntentId::dispatch(session, run, &prompt.action.to_string());
        let request = chasm_codex::wire::compact(&crate::harness::rpc_id(&intent), thread);
        return Ok(Some(Prepared {
            prompt,
            intent,
            payload: chasm_codex::wire::line(&request),
            mode,
            catch_up: None,
            owed: None,
            notes: vec![],
            findings: vec![],
            carries_findings: false,
            compact: true,
        }));
    }
    // The files as the turn finds them, for a rewind to before it. A side
    // chat shares its parent's worktree, so its baseline would hold the
    // parent's edits; it can't rewind, and takes none.
    if !turn.steer_only {
        let cwd: Option<String> = shared
            .db()
            .query_row(
                "SELECT cwd FROM sessions WHERE session_id = ?1 AND side_chat_of IS NULL",
                [session],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(cwd) = cwd {
            let action = prompt.action.to_string();
            crate::checkpoints::before_turn(shared, session, &action, Path::new(&cwd));
        }
    }
    let mut intent = IntentId::dispatch(session, run, &prompt.action.to_string());
    if turn.steer_only && harness == chasm_model::Harness::OpenCode {
        intent.push_str(":steer");
    }
    // Codex starts the turn itself. Leave conversation and command notes
    // for the next text prompt.
    if prompt.goal {
        let Some(thread) = turn.ready.as_deref() else {
            return Ok(None);
        };
        let objective = prompt
            .text
            .strip_prefix("/goal ")
            .ok_or("invalid queued goal")?;
        if harness != chasm_model::Harness::Codex {
            return Err("queued goal requires Codex".into());
        }
        let payload =
            chasm_codex::wire::initial_goal(prompt.action, thread, objective, turn.has_goal, mode);
        return Ok(Some(Prepared {
            prompt,
            intent,
            payload,
            mode,
            catch_up: None,
            owed: None,
            notes: vec![],
            findings: vec![],
            carries_findings: false,
            compact: false,
        }));
    }
    let attachments = crate::attach::from_json(&prompt.attachments);
    let mut content = crate::attach::content(&shared.paths, &prompt.text, &attachments);
    let mut budget = carry_budget(attachment_bytes(&prompt.text, &attachments), &prompt.text);
    // The user's message carries the watch findings up to when it was
    // sent, steer or not. A slash command, which must come first to be
    // one, or a prompt with no room for them leaves them to the next.
    let owed_findings = match prompt.finding_cutoff {
        Some(cutoff) => {
            crate::watches::carry::owed(&shared.db(), session, cutoff).map_err(|e| e.to_string())?
        }
        None => crate::watches::carry::Owed::default(),
    };
    let block = match prompt.text.trim_start().starts_with('/') {
        true => None,
        false => {
            crate::watches::carry::render(&owed_findings.findings, &owed_findings.rest, budget)
        }
    };
    let findings = owed_findings.ids;
    let carries_findings = block.is_some();
    if let Some(text) = block {
        budget = budget.saturating_sub(text.len());
        // chasm's prompt about new findings is the block alone.
        if prompt.wake {
            content.clear();
        }
        content.insert(0, PromptContent::Text(text));
    }
    // Commands the user stopped go ahead of the prompt, steer or not.
    let owed_notes = crate::stop_job::owed(&shared.db(), session).map_err(|e| e.to_string())?;
    if let Some(text) = crate::stop_job::note(&owed_notes) {
        content.insert(0, PromptContent::Text(text));
    }
    let notes: Vec<i64> = owed_notes.iter().map(|n| n.id).collect();
    // An agent a rewind or handover started afresh gets the conversation
    // first, and a side chat the text made for its first prompt.
    let owed = match turn.steer_only {
        true => None,
        false => crate::carry::owed(&shared.db(), session).map_err(|e| e.to_string())?,
    };
    // A prompt too large to leave room for it goes without, and the next
    // one carries it.
    let mut catch_up = None;
    if let Some(owed) = owed
        && let Some(text) = crate::carry::render(shared, session, owed, budget)?
    {
        content.insert(0, PromptContent::Text(text));
        catch_up = Some(owed.action);
    }
    if clear {
        // The notes go with it, as the conversation they are for does; an
        // owed conversation goes to the new one with the next prompt.
        let source = shared.engine().source();
        let payload = match harness {
            chasm_model::Harness::Agy => {
                crate::harness::agy::clear(source, session, seq, &intent, prompt.action)
            }
            _ => crate::harness::codex::clear(source, session, seq, prompt.action),
        };
        let Some(payload) = payload else {
            return Err(format!(
                "{session}: run {run} has no thread request to clear from"
            ));
        };
        return Ok(Some(Prepared {
            prompt,
            intent,
            payload,
            mode,
            catch_up: None,
            owed: owed.map(|o| o.action),
            notes,
            findings,
            carries_findings,
            compact: false,
        }));
    }
    let ready = turn.ready.as_deref();
    let env = crate::profile::run_harness_env(
        &shared.db(),
        shared.engine().source().as_ref(),
        &shared.settings.config(),
        session,
        seq,
    )?;
    let payload = match turn.steer_only {
        true => driver.steer(
            &intent,
            prompt.action,
            &content,
            ready,
            turn.native.as_deref(),
            &env,
        ),
        false => driver.prompt(&intent, prompt.action, &content, ready, &env, mode),
    };
    let Some(payload) = payload else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        prompt,
        intent,
        payload,
        mode,
        catch_up,
        owed: owed.map(|o| o.action),
        notes,
        findings,
        carries_findings,
        compact: false,
    }))
}

/// Whether the queued `prompt` is the user's `/compact` to Codex, which
/// goes as a manual compaction rather than a prompt.
fn compacts(harness: chasm_model::Harness, prompt: &Queued) -> bool {
    harness == chasm_model::Harness::Codex
        && prompt.user
        && !prompt.goal
        && harness.context_command(&prompt.text) == Some(chasm_model::ContextCommand::Compact)
}

/// The bytes `attachments` add to a prompt of `text`: those of the ones
/// that go in it rather than by file.
pub(crate) fn attachment_bytes(text: &str, attachments: &[chasm_model::Attachment]) -> usize {
    let by_file = chasm_model::by_file(text, attachments);
    let bytes: u64 = attachments
        .iter()
        .enumerate()
        .filter(|(i, _)| !by_file.pasted.contains(i))
        .filter_map(|(_, a)| {
            a.sent()
                .map(|(_, bytes)| bytes + crate::attach::note_bytes(a))
        })
        .sum();
    bytes as usize
}

/// The bytes of owed conversation a prompt of `text` with
/// `attachment_bytes` of attachments can carry ahead of it in one write.
pub(crate) fn carry_budget(attachment_bytes: usize, text: &str) -> usize {
    let text_len = crate::skill::prompt_prefix(text).len() + text.len();
    (MAX_WRITE / 2).saturating_sub(attachment_bytes * 2 + text_len)
}

/// The prompt that goes next, only a steer into a running turn; none while
/// the user edits it.
fn next_prompt(db: &Connection, session: &str, steer_only: bool) -> Result<Option<Queued>, String> {
    let queue = queued(db, session).map_err(|e| e.to_string())?;
    let next = match steer_only {
        true => queue.into_iter().find(|p| p.steer),
        false => queue.into_iter().next(),
    };
    Ok(next.filter(|p| !p.held))
}

/// Moves the prepared prompt to the outbox for `run`, if it is still the
/// next one and the run can be written to.
fn commit(
    shared: &Shared,
    session: &str,
    run: &str,
    turn: &Turn,
    prepared: Prepared,
) -> Result<Committed, String> {
    let seq = crate::source::parse_run(run).ok_or_else(|| format!("bad run {run}"))?;
    let Prepared {
        prompt,
        intent,
        payload,
        mode,
        catch_up,
        owed,
        notes,
        findings,
        carries_findings,
        compact,
    } = prepared;
    let own = settings_choices(shared, session, seq, &shared.engine().live(session)?)?;
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let st = shared.state();
    // Gone, it keeps its prompts until a run is resumed; not attached
    // now, its attach looks again.
    if !matches!(
        writable(&tx, &st, session, seq).map_err(|e| e.to_string())?,
        Writable::Yes(_)
    ) {
        return Ok(Committed::No);
    }
    // Nothing starts in a worktree being removed; its end pokes the
    // session.
    if crate::removal::holds_session(&tx, session).map_err(|e| e.to_string())? {
        shared.engine().hold_prompts(session, true);
        return Ok(Committed::No);
    }
    // Nor while a rebase, merge or unlock may rewrite its checkout's
    // branch: a merge that found no turn running rebases without asking.
    // A turn that runs already goes on, and what is sent to it waits too.
    // Releasing the hold pokes the session. A merge into its checkout doesn't wait for its turns.
    if let Some(cwd) = crate::session_row::cwd(&tx, session)
        .optional()
        .map_err(|e| e.to_string())?
        && crate::worktree::landing_in(shared, Path::new(&cwd))
    {
        shared.engine().hold_prompts(session, true);
        return Ok(Committed::No);
    }
    let Some(next) = next_prompt(&tx, session, turn.steer_only)? else {
        return Ok(Committed::No);
    };
    // Another may have gone ahead of it, or it may be gone or edited. A
    // later finding moves the cutoff of chasm's prompt about them.
    if (
        next.action,
        &next.text,
        &next.attachments,
        next.finding_cutoff,
    ) != (
        prompt.action,
        &prompt.text,
        &prompt.attachments,
        prompt.finding_cutoff,
    ) {
        return Ok(Committed::Again);
    }
    if claude_mode_request(&tx, session, run)? != turn.mode_request {
        return Ok(Committed::Again);
    }
    if !turn.steer_only {
        // The selection can change while checkpointing or encoding attachments.
        let Some(Approvals {
            restart, mode: now, ..
        }) = approvals(&tx, session).map_err(|e| e.to_string())?
        else {
            return Ok(Committed::No);
        };
        if restart {
            return Ok(Committed::No);
        }
        if now != mode {
            return Ok(Committed::Again);
        }
        if !pending_choices(&tx, session, run, &own)?.is_empty() {
            return Ok(Committed::Again);
        }
        // An answer can be a refusal. Hold until the user retries or
        // selects the tier the provider is actually using.
        let selected: Option<String> = tx
            .query_row(
                "SELECT speed FROM sessions WHERE session_id = ?1",
                [session],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if turn
            .reported_speed
            .as_deref()
            .unwrap_or(chasm_model::STANDARD)
            != selected.as_deref().unwrap_or(chasm_model::STANDARD)
        {
            return Ok(Committed::No);
        }
    }
    match outbox::enqueue_action(
        &tx,
        outbox::Intent {
            id: &intent,
            session,
            run,
            kind: "user",
            payload: &payload,
            action: Some(next.action),
        },
        now_ms(),
    ) {
        Ok(_) | Err(EnqueueError::Conflict(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    let moved = tx
        .execute(
            "UPDATE prompts SET status = 'dispatched', run = ?1, intent_id = ?2, \
             wait_turn = ?3 WHERE seq = ?4 AND status = 'queued'",
            params![run, intent, turn.wait_turn, next.seq],
        )
        .map_err(|e| e.to_string())?;
    if moved != 1 {
        return Ok(Committed::No);
    }
    // Owed as it was, or the rewind was undone or another prompt carried
    // it.
    if !turn.steer_only && !prompt.goal && !compact {
        let now = crate::carry::owed(&tx, session).map_err(|e| e.to_string())?;
        if now.map(|o| o.action) != owed {
            return Ok(Committed::Again);
        }
    }
    if catch_up.is_some() {
        tx.execute(
            "UPDATE prompts SET catch_up = ?1 WHERE seq = ?2",
            params![catch_up.map(|a| a.to_string()), next.seq],
        )
        .map_err(|e| e.to_string())?;
    }
    // The notes owed as they were, so none is told twice nor missed.
    let owed_notes = crate::stop_job::owed(&tx, session).map_err(|e| e.to_string())?;
    if !prompt.goal && !compact && owed_notes.iter().map(|n| n.id).ne(notes.iter().copied()) {
        return Ok(Committed::Again);
    }
    if !notes.is_empty() {
        crate::stop_job::carried(&tx, &notes, next.action, next.seq).map_err(|e| e.to_string())?;
    }
    // The findings owed as they were, so none is carried twice nor missed.
    let owed_findings = crate::watches::carry::owed_ids(&tx, session, next.finding_cutoff)
        .map_err(|e| e.to_string())?;
    if owed_findings != findings {
        return Ok(Committed::Again);
    }
    // chasm's prompt about findings that were carried meanwhile is dropped
    // before the next look.
    if next.wake && findings.is_empty() {
        return Ok(Committed::Again);
    }
    if carries_findings {
        crate::watches::carry::carried(&tx, &findings, next.action, next.seq)
            .map_err(|e| e.to_string())?;
    }
    // It starts a turn: the turn before it ends here.
    let started_turn = if !turn.steer_only && !compact {
        let action = next.action.to_string();
        crate::checkpoints::started(&tx, session, &action).map_err(|e| e.to_string())?;
        let checkout = crate::checkpoints::checkout_of(&tx, session).ok().flatten();
        Some((action, checkout))
    } else {
        None
    };
    // Committed with the state lock held, so the run checked writable still
    // is.
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);
    drop(db);
    if let Some((action, checkout)) = started_turn {
        shared.checkpoints.cancel_ends(session, Some(&action));
        if let Some(checkout) = checkout {
            shared.checkpoints.turn_started(session, &checkout);
        }
    }
    Ok(Committed::Yes)
}

/// Starts the first run of a session allocated with no run: run 1, or
/// the run after any an interrupted launch left, resuming the provider
/// session the session was made to continue. Its attach pokes the
/// scheduler again.
fn launch_first(
    shared: &Arc<Shared>,
    session: &str,
    cwd: String,
    slot: &mut Slot,
) -> Result<(), String> {
    // An automation's run whose worktree went gets it back first.
    let elsewhere = match crate::automation::tree::ensure(shared, session) {
        Ok(crate::automation::tree::Back::There) => None,
        // A removal's end pokes the session.
        Ok(crate::automation::tree::Back::Going) => {
            let held = crate::removal::holds_session(&shared.db(), session);
            slot.again = !held.map_err(|e| e.to_string())?;
            return Ok(());
        }
        // Something else may be at its path.
        Err(e) => Some(e),
    };
    // Before the run is given them.
    shared.engine().settle_start(session, true);
    let last = shared
        .engine()
        .source()
        .runs(session)
        .map_err(|e| format!("cannot list runs: {e}"))?
        .last()
        .copied();
    let run = RunSeq(last.map_or(1, |r| r.0 + 1));
    let record = |tx: &rusqlite::Transaction| -> Result<(), String> {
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
        if crate::worktree::holds(tx, session).map_err(|e| e.to_string())? {
            return Err(format!("session {session}'s worktree is being set up"));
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
    };
    let (resume, fork_at, launcher) = {
        let db = shared.db();
        let (resume, fork_at): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT s.resume_from, f.resume_at FROM sessions s \
                 LEFT JOIN session_forks f ON f.session_id = s.session_id \
                   AND s.resume_from IS NOT NULL \
                 WHERE s.session_id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| format!("cannot read the session: {e}"))?;
        (
            resume,
            fork_at,
            match elsewhere {
                Some(why) => Err(why),
                None => crate::harness::session_launcher(&db, &shared.settings.config(), session),
            },
        )
    };
    // An agent that can't be launched fails its run, which the session
    // shows with the reason.
    let (driver, profile) = match launcher {
        Ok(launcher) => launcher,
        Err(e) => {
            launch::fail_run(
                shared,
                session,
                &run.to_string(),
                Path::new(&cwd),
                record,
                &e,
            )
            .map_err(String::from)?;
            return Err(e);
        }
    };
    // The source's transcript may have been cleaned up since the fork was
    // made; this puts it back. One that can't be is the agent's to report.
    let pending = crate::fork::pending(&shared.db(), session)?;
    if let (Some(sid), Some(fork)) = (&resume, pending)
        && let Err(reason) = driver.fork_check(
            shared,
            &profile,
            &fork.source,
            sid,
            crate::harness::ForkAt::stored(&fork.resume_at),
        )
    {
        eprintln!("chasmd: fork {session}: {reason}");
    }
    let cwd = PathBuf::from(cwd);
    let owner = launch::worktree_of(shared, &cwd, &profile.id);
    let ask_approvals = launch::asks_approvals(&shared.db(), session)?;
    let agent = launch::Agent {
        driver,
        profile: &profile,
        resume: resume.as_deref(),
        fork_at: fork_at.as_deref().map(crate::harness::ForkAt::stored),
        ask_approvals,
    };
    let fence = cwd.clone();
    match launch::launch_run(shared, session, run, cwd, owner.as_ref(), agent, record) {
        Ok(_) => Ok(()),
        Err(launch::NotStarted::Unlaunchable(e)) => {
            launch::fail_run(shared, session, &run.to_string(), &fence, record, &e)
                .map_err(String::from)?;
            Err(e)
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;

    use chasm_model::{Harness, SessionId};

    use super::*;

    /// A session whose look went to a thread of its own keeps its pokes
    /// until it is done, without holding up another session.
    #[test]
    fn a_busy_session_keeps_its_pokes_for_later() {
        let (_home, _end, daemon) = crate::test_daemon::start("busy");
        let shared = daemon.shared();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        offload(shared, "a", "test-slow", move |_, _, _| {
            let _ = wait.recv();
            Ok(())
        })
        .unwrap();
        let (done, looked) = mpsc::channel();
        let mut settling = vec![done];
        assert!(
            !shared.scheduling.poke_busy("b", &mut settling),
            "b isn't held up"
        );
        assert!(shared.scheduling.poke_busy("a", &mut settling));
        assert!(settling.is_empty(), "taken");
        assert!(shared.scheduling.map()["a"].poked, "kept");
        assert_eq!(looked.try_recv(), Err(mpsc::TryRecvError::Empty), "waits");
        go.send(()).unwrap();
        wait_until(|| looked.try_recv() == Err(mpsc::TryRecvError::Disconnected));
        assert!(
            !shared.scheduling.poke_busy("a", &mut settling),
            "free once done"
        );
    }

    fn wait_until(done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// After recovery the scheduler visits each session with queued
    /// prompts, each whose run hasn't ended, as it may have a request to
    /// answer or a handshake step with none queued, and each owed a restart.
    #[test]
    fn the_sweep_visits_queued_prompts_unended_runs_and_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let mut sessions = HashMap::new();
        for (name, harness) in [
            ("claude-running", Harness::Claude),
            ("claude-ended", Harness::Claude),
            ("agy-running", Harness::Agy),
            ("agy-ended", Harness::Agy),
            ("agy-unstarted", Harness::Agy),
        ] {
            let id = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(&db, id, "default", "/", harness, false, 0).unwrap();
            sessions.insert(name, id.to_string());
        }
        for name in ["claude-running", "claude-ended", "agy-running", "agy-ended"] {
            db.execute(
                "UPDATE sessions SET current_run = '1' WHERE session_id = ?1",
                [&sessions[name]],
            )
            .unwrap();
        }
        for name in ["claude-ended", "agy-ended"] {
            db.execute(
                "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
                 VALUES (?1, '1', 'exited', 0)",
                [&sessions[name]],
            )
            .unwrap();
        }
        let swept = |db: &Connection| {
            let mut swept: Vec<&str> = swept_sessions(db)
                .unwrap()
                .iter()
                .map(|s| *sessions.iter().find(|(_, id)| *id == s).unwrap().0)
                .collect();
            swept.sort();
            swept
        };
        assert_eq!(swept(&db), ["agy-running", "claude-running"]);
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at) \
             VALUES ('a', ?1, 'hi', 'queue', 'queued', 0)",
            [&sessions["claude-ended"]],
        )
        .unwrap();
        assert_eq!(
            swept(&db),
            ["agy-running", "claude-ended", "claude-running"]
        );
        // Owed a restart, an ended run is looked at too.
        db.execute(
            "INSERT INTO stop_intents (session_id, run_id, requested_ms, completed_ms, restart) \
             VALUES (?1, '1', 0, 0, 1)",
            [&sessions["agy-ended"]],
        )
        .unwrap();
        assert_eq!(
            swept(&db),
            ["agy-ended", "agy-running", "claude-ended", "claude-running"]
        );
    }

    /// Only the user's own messages and chasm's prompt about findings carry
    /// findings: never an agent's or chasm's other prompts, nor a goal,
    /// nor one queued before prompts recorded a cutoff. The prompt about
    /// findings never steers.
    #[test]
    fn only_the_user_s_queued_messages_carry_findings() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let session = "01JEB6Q8Z3M4N5P6Q7R8S9T001";
        let queue = |text: &str, source: Option<&str>, goal: bool, cutoff: Option<i64>| {
            db.execute(
                "INSERT INTO prompts (action_id, session_id, text, attachments, mode, status, \
                 queued_at, source, goal, finding_cutoff) \
                 VALUES (?1, ?2, ?3, '[]', 'queue', 'queued', 0, ?4, ?5, ?6)",
                params![
                    ActionId(ulid::Ulid::generate()).to_string(),
                    session,
                    text,
                    source,
                    goal,
                    cutoff
                ],
            )
            .unwrap();
        };
        queue("user", None, false, Some(3));
        queue("legacy", None, false, None);
        queue("agent", Some(r#"{"Chasm":{}}"#), false, Some(3));
        queue("/goal ship", None, true, Some(3));
        queue("wake", Some(crate::watches::wake::source()), false, Some(4));
        db.execute("UPDATE prompts SET mode = 'steer' WHERE text = 'wake'", [])
            .unwrap();
        let cutoffs: Vec<(String, Option<i64>)> = (queued(&db, session).unwrap().into_iter())
            .map(|p| (p.text, p.finding_cutoff))
            .collect();
        assert!(queued(&db, session).unwrap().iter().all(|p| !p.steer));
        assert_eq!(
            cutoffs,
            [
                ("user".to_owned(), Some(3)),
                ("legacy".to_owned(), None),
                ("agent".to_owned(), None),
                ("/goal ship".to_owned(), None),
                ("wake".to_owned(), Some(4)),
            ]
        );
    }
}
