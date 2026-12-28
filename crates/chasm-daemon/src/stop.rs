//! Stopping runs the user asked to stop, durable in the `stop_intents`
//! table.
//!
//! A stop names an exact run of an agent session, so it never reaches a
//! later run. [`request`] records it in the caller's transaction; once
//! that commits, [`requested`] has the worker act on it and the session's
//! row show it. The worker sends SIGTERM to the run's agent through
//! chasmd's controller connection ([`crate::live::signal`]), SIGKILL after
//! [`GRACE`], and keeps sending SIGKILL with a growing pause until the
//! run's end is recorded. The agent shim ends the run's background tasks
//! when its child exits; once the end is recorded the worker kills what is
//! still left of the run on this boot, by its recorded process group and
//! its run token, and completes the stop when nothing is. A run chasmd
//! isn't attached to is signaled once recovery attaches it or recorded as
//! ended once it finds it gone. A stop that hasn't completed
//! [`FAIL_AFTER`] after the worker first saw it shows as failed while the
//! worker goes on trying.
//!
//! The worker starts acting once the startup scan has finished, so after a
//! restart it picks up where the stored stop is: SIGTERM again if none was
//! recorded as sent, SIGKILL once [`GRACE`] from the recorded one has
//! passed.
//!
//! A completed stop stays recorded: the end of a run the user asked to
//! stop draws no "run lost" attention ([`crate::command::Control`]).
//!
//! What a crashed run left is stopped the same way ([`request_cleanup`]):
//! recovery records the run's end and sends its processes SIGTERM, and the
//! worker kills what is still left once [`GRACE`] has passed. A resume from
//! a run waits until its stop has completed ([`unfinished`]).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::{RunSeq, SessionId};
use chasm_protocol::{RunStop, StopState};
use chasm_run::session_dir::{self, CHILD, ChildInfo};
use chasm_run::{procs, run_dir};
use chasm_shim_protocol::ShimKind;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::publish::global::GlobalMsg;
use crate::sink::RunKey;
use crate::source::parse_run;
use crate::{Shared, live, now_ms, seal};

/// How long the agent gets to exit after SIGTERM before SIGKILL.
pub const GRACE: Duration = Duration::from_secs(2);
/// How long a stop may go on before it shows as failed.
pub const FAIL_AFTER: Duration = Duration::from_secs(30);
/// First pause before trying a stop again; it doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(10);

/// What [`request`] did.
pub use chasm_protocol::ctl::StopRequested as Requested;

/// Records a stop of run `run` of agent session `session` in `tx`. Only
/// the session's current run can be stopped; asking again for a stop
/// already recorded changes nothing but that it is no longer a restart or
/// an idle stop. Call [`requested`] once `tx` commits.
pub fn request(tx: &Connection, session: &str, run: &str, now: i64) -> Result<Requested, String> {
    request_as(tx, session, run, Why::User, now)
}

/// [`request`], after which the prompts still queued resume the session.
pub fn request_kept(
    tx: &Connection,
    session: &str,
    run: &str,
    now: i64,
) -> Result<Requested, String> {
    crate::scheduler::resume_queued_from(tx, session, run).map_err(|e| e.to_string())?;
    request(tx, session, run, now)
}

/// Why a stop is made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    User,
    Restart,
    Idle,
    /// The run's handshake failed.
    Handshake,
}

/// [`request`] for a stop chasm makes of a run that waited too long for a
/// prompt ([`crate::idle_stop`]). Like a restart's, it shows in no Index row
/// and fences no prompt: one sent meanwhile asks to resume from the run
/// ([`crate::command::queue`]). A stop already recorded stays as it is.
pub fn request_idle(
    tx: &Connection,
    session: &str,
    run: &str,
    now: i64,
) -> Result<Requested, String> {
    request_as(tx, session, run, Why::Idle, now)
}

/// Whether run `run` of `session` is being stopped, or was stopped, for
/// waiting too long for a prompt.
pub fn is_idle_stop(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT idle FROM stop_intents WHERE session_id = ?1 AND run_id = ?2",
        [session, run],
        |r| r.get(0),
    )
    .optional()
    .map(|r| r.unwrap_or(false))
}

/// [`request`] for a stop chasm makes to resume the session in a new run
/// once it completes ([`restart_of`]). A stop already recorded stays as
/// it is.
pub fn request_restart(
    tx: &Connection,
    session: &str,
    run: &str,
    now: i64,
) -> Result<Requested, String> {
    request_as(tx, session, run, Why::Restart, now)
}

fn request_as(
    tx: &Connection,
    session: &str,
    run: &str,
    why: Why,
    now: i64,
) -> Result<Requested, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let row: Option<(Option<i64>, bool)> = tx
        .query_row(
            "SELECT completed_ms, cleanup FROM stop_intents WHERE session_id = ?1 AND run_id = ?2",
            [session, run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sql)?;
    // A cleanup is recorded only for a run whose end is being recorded.
    if let Some((_, true)) = row {
        return Ok(Requested::Ended);
    }
    if let Some((completed, _)) = row {
        if why == Why::User {
            tx.execute(
                "UPDATE stop_intents SET restart = 0, idle = 0, handshake = 0 \
                 WHERE session_id = ?1 AND run_id = ?2",
                [session, run],
            )
            .map_err(sql)?;
        }
        return Ok(Requested::Again {
            completed: completed.is_some(),
        });
    }
    let current: Option<Option<String>> = crate::session_row::current_run(tx, session)
        .optional()
        .map_err(sql)?;
    match current {
        None => return Err(format!("{session} is not an agent session chasmd started")),
        Some(None) => return Err(format!("session {session} has no run yet")),
        Some(Some(current)) if current != run => {
            return Err(format!(
                "run {run} is not the current run of session {session}, {current} is"
            ));
        }
        Some(Some(_)) => {}
    }
    if seal::ended(tx, session, run).map_err(sql)?.is_some() {
        return Ok(Requested::Ended);
    }
    tx.execute(
        "INSERT INTO stop_intents (session_id, run_id, requested_ms, restart, idle, handshake) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session,
            run,
            now,
            why == Why::Restart,
            why == Why::Idle,
            why == Why::Handshake
        ],
    )
    .map_err(sql)?;
    Ok(Requested::Accepted)
}

/// Records that what is left of crashed run `run` of `session`, sent
/// SIGTERM at `term_ms` by the system clock, is to be killed once
/// [`GRACE`] has passed. Recorded before the run's end, so whoever sees the
/// end sees this too; a stop recorded before already does it. Wake the
/// worker once it commits.
pub fn request_cleanup(
    db: &Connection,
    session: &str,
    run: &str,
    term_ms: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO stop_intents (session_id, run_id, requested_ms, term_ms, cleanup) \
         VALUES (?1, ?2, ?3, ?4, 1)",
        params![session, run, now_ms(), term_ms],
    )
    .map(drop)
}

/// Whether a stop of run `run` of `session`, or the cleanup of what it
/// left ([`request_cleanup`]), hasn't completed: processes of the run may
/// still be working in its worktree.
pub fn unfinished(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM stop_intents WHERE session_id = ?1 AND run_id = ?2 \
         AND completed_ms IS NULL)",
        [session, run],
        |r| r.get(0),
    )
}

/// Whether run `run` of `session` is being stopped to be restarted:
/// `Some(completed)` while the restart is owed, until a resume from it
/// takes it ([`take_restart`]) or a plain stop overrides it.
pub fn restart_of(db: &Connection, session: &str, run: &str) -> rusqlite::Result<Option<bool>> {
    db.query_row(
        "SELECT completed_ms IS NOT NULL FROM stop_intents \
         WHERE session_id = ?1 AND run_id = ?2 AND restart = 1",
        [session, run],
        |r| r.get(0),
    )
    .optional()
}

/// Marks the restart of run `run` of `session` done: whether it was owed.
pub fn take_restart(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    db.execute(
        "UPDATE stop_intents SET restart = 0 WHERE session_id = ?1 AND run_id = ?2 \
         AND restart = 1",
        [session, run],
    )
    .map(|n| n == 1)
}

/// [`request`] in a transaction of its own, committed.
pub fn commit_request(
    db: &mut Connection,
    session: &str,
    run: &str,
    now: i64,
) -> Result<Requested, String> {
    commit_as(db, session, run, Why::User, now)
}

/// [`commit_request`] for a stop chasm makes of a run whose handshake
/// failed. Nobody asked for it, so the run's end draws attention
/// ([`draws_no_attention`]). A stop already recorded stays as it is.
pub fn commit_handshake_failed(
    db: &mut Connection,
    session: &str,
    run: &str,
    now: i64,
) -> Result<Requested, String> {
    commit_as(db, session, run, Why::Handshake, now)
}

fn commit_as(
    db: &mut Connection,
    session: &str,
    run: &str,
    why: Why,
    now: i64,
) -> Result<Requested, String> {
    // Immediate: a deferred transaction that reads before it writes fails
    // at once, without waiting, when another connection commits meanwhile.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let requested = request_as(&tx, session, run, why, now)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(requested)
}

/// After the stop of run `run` of `session` is committed: its facts and
/// row follow, and the worker acts on it.
pub fn requested(shared: &Shared, session: &str, run: &str) {
    shared.engine().control_changed(session);
    publish(shared, session);
    shared.wake_stop(Wake::Run((session.to_owned(), run.to_owned())));
}

/// Has the worker make the stop of run `run` of `session` that couldn't be
/// recorded for `error`, if that is as the disk is full and chasmd is attached to the
/// run. Returns whether it does.
///
/// The worker records it once there is room. If chasmd ends before that, the
/// agent has at least been sent what it was until then.
pub(crate) fn unrecorded(shared: &Shared, session: &str, run: &str, error: &str) -> bool {
    let key = (session.to_owned(), run.to_owned());
    if live::signal_link(shared, &key, ShimKind::Agent).is_none()
        || !crate::disk::is_why(shared, error)
    {
        return false;
    }
    shared.wake_stop(Wake::Unrecorded(key));
    true
}

/// Whether a stop of any origin (the user's, an idle one, a restart's or a
/// failed handshake's) is recorded for run `run` of `session`.
pub fn is_stopped(db: &Connection, session: &str, run: RunSeq) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM stop_intents WHERE session_id = ?1 AND run_id = ?2 AND cleanup = 0",
        [session, &run.to_string()],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// Which `stop_intents` rows are stops whose run's end draws no "run lost"
/// attention: the user's, idle ones and restarts'.
pub const QUIET: &str = "cleanup = 0 AND handshake = 0";

/// Whether the end of run `run` of `session` draws no attention, as its
/// stop was asked for ([`QUIET`]).
pub fn draws_no_attention(db: &Connection, session: &str, run: RunSeq) -> rusqlite::Result<bool> {
    db.prepare_cached(&format!(
        "SELECT 1 FROM stop_intents WHERE session_id = ?1 AND run_id = ?2 AND {QUIET}"
    ))?
    .exists([session, &run.to_string()])
}

/// Every run of `session` whose end draws no attention ([`QUIET`]).
pub fn stopped_runs(db: &Connection, session: &str) -> rusqlite::Result<Vec<RunSeq>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT run_id FROM stop_intents WHERE session_id = ?1 AND {QUIET}"
    ))?;
    stmt.query_map([session], |r| r.get::<_, String>(0))?
        .filter_map(|run| run.map(|run| parse_run(&run)).transpose())
        .collect()
}

/// The latest stop of a run of `session` that hasn't completed, as the
/// Index shows it. A restart, an idle stop or a crashed run's cleanup
/// shows only once it has failed: until then the session goes on, taking
/// prompts for the run it resumes in.
pub fn pending(db: &Connection, session: &str) -> rusqlite::Result<Option<RunStop>> {
    db.query_row(
        "SELECT run_id, requested_ms, failed FROM stop_intents \
         WHERE session_id = ?1 AND completed_ms IS NULL \
         AND ((restart = 0 AND idle = 0 AND cleanup = 0) OR failed IS NOT NULL) \
         ORDER BY requested_ms DESC, CAST(run_id AS INTEGER) DESC LIMIT 1",
        [session],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        },
    )
    .optional()
    .map(|row| {
        row.and_then(|(run, since_ms, failed)| {
            Some(RunStop {
                run: parse_run(&run)?,
                since_ms,
                state: match failed {
                    Some(detail) => StopState::Failed { detail },
                    None => StopState::Stopping {},
                },
            })
        })
    })
}

/// A stop that hasn't completed, as stored.
struct Pending {
    key: RunKey,
    term_ms: Option<i64>,
    failed: Option<String>,
    /// A crashed run's cleanup ([`request_cleanup`]).
    cleanup: bool,
}

fn pending_all(db: &Connection) -> rusqlite::Result<Vec<Pending>> {
    let mut stmt = db.prepare_cached(
        "SELECT session_id, run_id, term_ms, failed, cleanup FROM stop_intents \
         WHERE completed_ms IS NULL",
    )?;
    stmt.query_map([], |r| {
        Ok(Pending {
            key: (r.get(0)?, r.get(1)?),
            term_ms: r.get(2)?,
            failed: r.get(3)?,
            cleanup: r.get(4)?,
        })
    })?
    .collect()
}

/// What has the worker look at stops before they are due.
pub enum Wake {
    /// Every stop that hasn't completed.
    All,
    /// The stop of a run, if it has one: the run was attached or ended.
    Run(RunKey),
    /// A stop the user asked for that the full disk had no room to record.
    Unrecorded(RunKey),
}

/// Starts the worker, woken by what is sent on the returned channel.
pub fn spawn(shared: Weak<Shared>, rx: Receiver<Wake>) {
    thread::Builder::new()
        .name("chasmd-stop".into())
        .spawn(move || work(&shared, &rx))
        .expect("the stop worker starts");
}

/// When each stop is next looked at unwoken, and its current pause.
#[derive(Default)]
struct Schedule {
    due: HashMap<RunKey, (Instant, Duration)>,
    /// When the worker first saw each stop, which [`FAIL_AFTER`] counts
    /// from. A stop's stored request time comes from the clock a demo may
    /// hold, and the system clock may be set back, so neither counts it.
    seen: HashMap<RunKey, Instant>,
    /// When each stop's grace ends. Its stored SIGTERM time counts only
    /// for the first look in this process, so the clock moving meanwhile
    /// can't move it.
    grace: HashMap<RunKey, Instant>,
    /// When each stop's SIGTERM was sent, by the system clock, if a full disk
    /// may have had no room to record it.
    sent: HashMap<RunKey, i64>,
    /// Stops the full disk had no room to record ([`unrecorded`]).
    unrecorded: HashSet<RunKey>,
    /// When to read the stops again after failing to.
    reread: Option<Instant>,
}

impl Schedule {
    /// When the next stop is due, if one is waiting; after failing to read
    /// them, when to read them again.
    fn next(&self) -> Option<Instant> {
        // Recorded soon after there is room, as the run's end is too, and
        // that asks whether its stop was asked for.
        let record = (!self.unrecorded.is_empty()).then(|| Instant::now() + RETRY);
        self.reread
            .or_else(|| self.due.values().map(|(at, _)| *at).chain(record).min())
    }

    /// The pause before trying `key` again, doubled each time.
    fn backoff(&mut self, key: &RunKey) -> Duration {
        let pause = self
            .due
            .get(key)
            .map_or(RETRY, |(_, pause)| (*pause * 2).min(MAX_RETRY));
        self.due
            .insert(key.clone(), (Instant::now() + pause, pause));
        pause
    }

    /// What is left of `key`'s grace, from its SIGTERM at `term_ms` as the
    /// system clock read `now`.
    fn grace_left(&mut self, key: &RunKey, now: i64, term_ms: i64) -> Duration {
        let end = *self
            .grace
            .entry(key.clone())
            .or_insert_with(|| Instant::now() + grace_left(now, term_ms));
        end.saturating_duration_since(Instant::now())
    }

    fn at(&mut self, key: &RunKey, after: Duration) {
        let pause = self.due.get(key).map_or(RETRY, |(_, pause)| *pause);
        self.due
            .insert(key.clone(), (Instant::now() + after, pause));
    }
}

fn work(shared: &Weak<Shared>, rx: &Receiver<Wake>) {
    let mut schedule = Schedule::default();
    let (mut all, mut woken) = (false, HashSet::new());
    loop {
        let first = match schedule.next() {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(wake) => Some(wake),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(wake) => Some(wake),
                Err(_) => return,
            },
        };
        for wake in first.into_iter().chain(rx.try_iter()) {
            match wake {
                Wake::All => all = true,
                Wake::Run(key) => {
                    woken.insert(key);
                }
                Wake::Unrecorded(key) => {
                    schedule.unrecorded.insert(key.clone());
                    woken.insert(key);
                }
            }
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        {
            let st = shared.state();
            if st.closing {
                return;
            }
            // Recovery's wake comes once it has finished.
            if !st.recovered {
                continue;
            }
        }
        let rows = pending_all(&shared.db());
        schedule.reread = None;
        let rows = match rows {
            Ok(mut rows) => {
                rows.extend(record(&shared, &mut schedule));
                rows
            }
            Err(e) => {
                eprintln!("chasmd: cannot read the stops to make: {e}");
                schedule.reread = Some(Instant::now() + MAX_RETRY);
                continue;
            }
        };
        schedule
            .due
            .retain(|key, _| rows.iter().any(|r| &r.key == key));
        schedule
            .seen
            .retain(|key, _| rows.iter().any(|r| &r.key == key));
        schedule
            .grace
            .retain(|key, _| rows.iter().any(|r| &r.key == key));
        schedule
            .sent
            .retain(|key, _| rows.iter().any(|r| &r.key == key));
        let now = Instant::now();
        for row in rows {
            let due = schedule.due.get(&row.key).is_none_or(|(at, _)| *at <= now);
            if all || due || woken.contains(&row.key) {
                step(&shared, &mut schedule, &row);
            }
        }
        (all, woken) = (false, HashSet::new());
    }
}

/// Records the stops that wait for room, and returns them all, to be made
/// whether recorded or not. The run may have ended meanwhile, with its end
/// recorded first: that its stop was asked for still counts.
fn record(shared: &Shared, schedule: &mut Schedule) -> Vec<Pending> {
    let mut rows = Vec::new();
    for key in schedule.unrecorded.clone() {
        let term_ms = schedule.sent.get(&key).copied();
        let recorded = shared.db().execute(
            "INSERT INTO stop_intents (session_id, run_id, requested_ms, term_ms) \
             SELECT session_id, ?2, ?3, ?4 FROM sessions WHERE session_id = ?1 \
             ON CONFLICT (session_id, run_id) DO UPDATE \
             SET restart = 0, idle = 0, handshake = 0, cleanup = 0",
            params![key.0, key.1, now_ms(), term_ms],
        );
        match recorded {
            Ok(_) => {
                schedule.unrecorded.remove(&key);
                shared.engine().control_changed(&key.0);
                publish(shared, &key.0);
            }
            // Told once, though it is tried again and again.
            Err(e) if !schedule.seen.contains_key(&key) => {
                eprintln!("chasmd: cannot record the stop of run {} yet: {e}", key.1);
            }
            Err(_) => {}
        }
        rows.push(Pending {
            key,
            term_ms,
            failed: None,
            cleanup: false,
        });
    }
    rows
}

/// Takes stop `row` one step and schedules the next.
fn step(shared: &Arc<Shared>, schedule: &mut Schedule, row: &Pending) {
    let (session, run) = (&row.key.0, &row.key.1);
    // The grace is a deadline, so a demo's held clock doesn't hold it.
    let now = chasm_core::clock::system_ms();
    let seen = *schedule
        .seen
        .entry(row.key.clone())
        .or_insert_with(Instant::now);
    let ended = seal::ended(&shared.db(), session, run);
    let sent = schedule.sent.get(&row.key).copied();
    if let (None, Some(sent)) = (row.term_ms, sent)
        && let Err(e) = record_term(&shared.db(), &row.key, sent)
    {
        eprintln!("chasmd: cannot record the SIGTERM of run {run}: {e}");
    }
    let detail = match ended {
        // What a crashed run left was sent SIGTERM by recovery: it gets
        // the grace, unless nothing is left.
        Ok(Some(_))
            if row.cleanup
                && let Some(left) = row.term_ms.map(|t| schedule.grace_left(&row.key, now, t))
                && !left.is_zero() =>
        {
            match left_after(shared, session, run, 0) {
                Ok(true) => return complete(shared, schedule, row),
                Ok(false) => schedule.at(&row.key, left.min(RETRY)),
                Err(_) => schedule.at(&row.key, left),
            }
            format!("processes of run {run} are left after SIGTERM")
        }
        Ok(Some(_)) => match leftovers(shared, session, run) {
            Ok(true) => return complete(shared, schedule, row),
            Ok(false) => {
                schedule.backoff(&row.key);
                format!("processes of run {run} are left after SIGKILL")
            }
            Err(e) => {
                schedule.backoff(&row.key);
                e
            }
        },
        Ok(None) => match row.term_ms.or(sent) {
            None => {
                if signal_term(shared, &row.key, now) {
                    schedule
                        .grace
                        .insert(row.key.clone(), Instant::now() + GRACE);
                    schedule.sent.insert(row.key.clone(), now);
                    schedule.at(&row.key, GRACE);
                } else {
                    schedule.backoff(&row.key);
                }
                running(shared, &row.key, "SIGTERM")
            }
            Some(term_ms) => {
                let left = schedule.grace_left(&row.key, now, term_ms);
                if !left.is_zero() {
                    schedule.at(&row.key, left);
                    running(shared, &row.key, "SIGTERM")
                } else {
                    live::signal(
                        shared,
                        &row.key,
                        ShimKind::Agent,
                        chasm_core::os::Signal::Kill.raw(),
                    );
                    schedule.backoff(&row.key);
                    running(shared, &row.key, "SIGKILL")
                }
            }
        },
        Err(e) => {
            schedule.backoff(&row.key);
            format!("cannot read the end of run {run}: {e}")
        }
    };
    if row.failed.is_none() && seen.elapsed() >= FAIL_AFTER {
        fail(shared, &row.key, &detail);
    }
}

/// What is left of the grace of a run sent SIGTERM at `term_ms`, by the
/// system clock at `now`. It is never more than [`GRACE`]: a clock set back
/// before `term_ms` counts the grace as over, so it can't stretch it.
fn grace_left(now: i64, term_ms: i64) -> Duration {
    if now < term_ms {
        return Duration::ZERO;
    }
    GRACE.saturating_sub(Duration::from_millis((now - term_ms) as u64))
}

/// Why the run hasn't ended yet, `sent` the last signal sent to it while
/// attached, as far as chasmd can tell.
fn running(shared: &Shared, key: &RunKey, sent: &str) -> String {
    let st = shared.state();
    match st.runs.get(key) {
        Some(_) if shared.disk_full.load(std::sync::atomic::Ordering::Relaxed) => format!(
            "the disk is full: run {} ends once there is room for what its agent printed",
            key.1
        ),
        Some(status) if matches!(status.state, crate::ctl::RunState::Attached { .. }) => {
            format!("run {} has not ended after {sent}", key.1)
        }
        Some(status) => format!(
            "chasmd is not attached to run {}: {:?} {}",
            key.1, status.state, status.detail
        ),
        None => format!("chasmd has not found run {}", key.1),
    }
}

/// Kills what is left of ended run `run` on this boot: its recorded
/// process group while its leader lives, and processes carrying its run
/// token. Whether nothing was.
pub(crate) fn leftovers(shared: &Shared, session: &str, run: &str) -> Result<bool, String> {
    left_after(shared, session, run, chasm_core::os::Signal::Kill.raw())
}

/// [`leftovers`] with signal `sig`; signal 0 signals nothing and tells
/// whether nothing is left.
fn left_after(shared: &Shared, session: &str, run: &str, sig: i32) -> Result<bool, String> {
    let dir = run_dir(&shared.paths, session, run);
    let child: Option<ChildInfo> = session_dir::read_json(&dir, CHILD)
        .map_err(|e| format!("cannot read {CHILD} of run {run}: {e}"))?;
    // The shim died before recording its child, if it started one: what
    // carries the run's token is killed.
    let Some(child) = child else {
        return Ok(crate::recovery::signal_unrecorded(&dir, sig).is_empty());
    };
    let boot = procs::boot_session_uuid().map_err(|e| format!("cannot read the boot UUID: {e}"))?;
    if child.boot_uuid != boot {
        return Ok(true);
    }
    let group = procs::signal_group_with(&child, sig);
    let left = if child.run_token.is_empty() {
        Vec::new()
    } else {
        procs::signal_leftovers(
            &child.run_token,
            None,
            child.coalition,
            child.start_us,
            &boot,
            sig,
        )
        .map_err(|e| format!("cannot look for processes of run {run}: {e}"))?
    };
    if sig != 0 && (group || !left.is_empty()) {
        eprintln!("chasmd: killed what was left of stopped run {run} of session {session}");
    }
    Ok(!group && left.is_empty())
}

fn signal_term(shared: &Shared, key: &RunKey, now: i64) -> bool {
    let Some(link) = live::signal_link(shared, key, ShimKind::Agent) else {
        return false;
    };
    let writer = link.writer();
    // Take the locks in dispatch order. Sealing uses the same database
    // lock, so it cannot race the record of a successfully sent SIGTERM.
    let db = shared.db();
    match seal::ended(&db, &key.0, &key.1) {
        Ok(None) => {}
        Ok(Some(_)) => return false,
        Err(e) => {
            eprintln!("chasmd: cannot read the end of run {}: {e}", key.1);
            return false;
        }
    }
    if !writer.signal(chasm_core::os::Signal::Terminate.raw()) {
        return false;
    }
    // Unrecorded, the next look tries again.
    if let Err(e) = record_term(&db, key, now) {
        eprintln!("chasmd: cannot record the SIGTERM of run {}: {e}", key.1);
    }
    true
}

fn record_term(db: &Connection, key: &RunKey, term_ms: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE stop_intents SET term_ms = ?3 WHERE session_id = ?1 AND run_id = ?2",
        params![key.0, key.1, term_ms],
    )
    .map(drop)
}

fn complete(shared: &Shared, schedule: &mut Schedule, row: &Pending) {
    let key = &row.key;
    let done = shared.db().execute(
        "UPDATE stop_intents SET completed_ms = ?3, failed = NULL \
         WHERE session_id = ?1 AND run_id = ?2",
        params![key.0, key.1, now_ms()],
    );
    match done {
        Ok(_) => {
            schedule.due.remove(key);
            publish(shared, &key.0);
            // A restart, or a prompt sent while the run was being
            // stopped, resumes now.
            shared.poke(&key.0);
        }
        Err(e) => {
            eprintln!("chasmd: cannot record the stop of run {}: {e}", key.1);
            schedule.backoff(key);
        }
    }
}

fn fail(shared: &Shared, key: &RunKey, detail: &str) {
    eprintln!(
        "chasmd: the stop of run {} of session {} has not completed: {detail}",
        key.1, key.0
    );
    let failed = shared.db().execute(
        "UPDATE stop_intents SET failed = ?3 WHERE session_id = ?1 AND run_id = ?2",
        params![key.0, key.1, detail],
    );
    match failed {
        Ok(_) => publish(shared, &key.0),
        Err(e) => eprintln!(
            "chasmd: cannot record the failed stop of run {}: {e}",
            key.1
        ),
    }
}

fn publish(shared: &Shared, session: &str) {
    if let Ok(id) = session.parse::<SessionId>() {
        shared.publish(GlobalMsg::Stop(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'default', '/', '2', 0)",
            [],
        )
        .unwrap();
        (dir, db)
    }

    #[test]
    fn a_stop_names_the_current_run_once() {
        let (_dir, db) = db();
        assert!(request(&db, "t", "1", 0).is_err(), "not a session");
        assert!(request(&db, "s", "1", 0).is_err(), "not the current run");
        assert_eq!(request(&db, "s", "2", 10).unwrap(), Requested::Accepted);
        assert_eq!(
            request(&db, "s", "2", 20).unwrap(),
            Requested::Again { completed: false }
        );
        assert_eq!(stopped_runs(&db, "s").unwrap(), vec![RunSeq(2)]);
        assert_eq!(
            pending(&db, "s").unwrap(),
            Some(RunStop {
                run: RunSeq(2),
                since_ms: 10,
                state: StopState::Stopping {},
            })
        );
        db.execute("UPDATE stop_intents SET failed = 'stuck'", [])
            .unwrap();
        assert_eq!(
            pending(&db, "s").unwrap().unwrap().state,
            StopState::Failed {
                detail: "stuck".into()
            }
        );
        db.execute("UPDATE stop_intents SET completed_ms = 30", [])
            .unwrap();
        assert_eq!(pending(&db, "s").unwrap(), None);
        assert_eq!(
            request(&db, "s", "2", 40).unwrap(),
            Requested::Again { completed: true }
        );
        // Still exempt once complete.
        assert_eq!(stopped_runs(&db, "s").unwrap(), vec![RunSeq(2)]);
    }

    /// An idle stop shows in no row and fences no prompt: one sent while
    /// it goes asks to resume from the run, and its end reads as an idle
    /// stop. A stop the user asks for meanwhile makes it theirs.
    #[test]
    fn an_idle_stop_marks_prompts_sent_meanwhile_to_resume() {
        let (_dir, db) = db();
        assert_eq!(
            request_idle(&db, "s", "2", 10).unwrap(),
            Requested::Accepted
        );
        assert!(is_idle_stop(&db, "s", "2").unwrap());
        assert_eq!(pending(&db, "s").unwrap(), None);
        let action = chasm_model::ActionId(ulid::Ulid(1));
        crate::command::queue(
            &db,
            20,
            crate::command::Prompt {
                action_id: action,
                session: "s",
                text: "hi",
                attachments: &[],
                mode: chasm_protocol::SendMode::Queue,
                from: None,
            },
        )
        .unwrap();
        let mark: Option<String> = db
            .query_row("SELECT resume_from FROM prompts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mark.as_deref(), Some("2"));
        seal::record_end(
            &db,
            "s",
            "2",
            seal::End::Exited {
                status: None,
                signal: Some(chasm_core::os::Signal::Terminate.raw()),
            },
            None,
            30,
        )
        .unwrap();
        assert_eq!(
            seal::stopped_by_chasm(&db, "s", "2").unwrap(),
            Some(seal::ChasmStop::Idle)
        );

        db.execute("DELETE FROM runs", []).unwrap();
        assert_eq!(
            request(&db, "s", "2", 40).unwrap(),
            Requested::Again { completed: false }
        );
        assert!(!is_idle_stop(&db, "s", "2").unwrap());
        assert!(pending(&db, "s").unwrap().is_some());
    }

    #[test]
    fn a_stop_waits_for_another_connections_write() {
        let (dir, mut db) = db();
        // Committed after the request has read the session, a write from
        // another connection would leave it a stale snapshot to write from.
        let writer =
            crate::db::commit_after(&dir.path().join("chasm.sqlite"), Duration::from_millis(300));
        assert_eq!(
            commit_request(&mut db, "s", "2", 10),
            Ok(Requested::Accepted)
        );
        writer.join().unwrap();
        assert_eq!(stopped_runs(&db, "s").unwrap(), vec![RunSeq(2)]);
    }

    /// Nobody asked for the stop of a run whose handshake failed, so its end
    /// draws attention, unless the user asks to stop it too.
    #[test]
    fn a_failed_handshakes_stop_is_not_the_users() {
        let (_dir, mut db) = db();
        assert_eq!(
            commit_handshake_failed(&mut db, "s", "2", 10).unwrap(),
            Requested::Accepted
        );
        assert!(is_stopped(&db, "s", RunSeq(2)).unwrap());
        assert!(!draws_no_attention(&db, "s", RunSeq(2)).unwrap());
        assert!(stopped_runs(&db, "s").unwrap().is_empty());
        assert!(pending(&db, "s").unwrap().is_some());
        assert_eq!(
            request(&db, "s", "2", 20).unwrap(),
            Requested::Again { completed: false }
        );
        assert!(draws_no_attention(&db, "s", RunSeq(2)).unwrap());
        assert_eq!(stopped_runs(&db, "s").unwrap(), vec![RunSeq(2)]);
    }

    /// Once a stop's grace end is known, the clock moving back or forward
    /// doesn't move it.
    #[test]
    fn a_grace_end_once_known_stays() {
        let mut schedule = Schedule::default();
        let key = ("s".to_owned(), "2".to_owned());
        let first = schedule.grace_left(&key, 10_000, 9_000);
        assert!(first <= Duration::from_secs(1), "{first:?}");
        for now in [9_500, 0, 50_000] {
            let left = schedule.grace_left(&key, now, 9_000);
            assert!(left <= first, "{now}: {left:?}");
            assert!(!left.is_zero(), "{now}: {left:?}");
        }
    }

    #[test]
    fn the_grace_never_outlasts_its_length() {
        assert_eq!(grace_left(1_000, 1_000), GRACE);
        assert_eq!(grace_left(1_500, 1_000), GRACE - Duration::from_millis(500));
        assert_eq!(grace_left(10_000, 1_000), Duration::ZERO);
        // The clock was set back after SIGTERM went out.
        assert_eq!(grace_left(1_000, 60_000), Duration::ZERO);
    }

    #[test]
    fn a_run_that_already_ended_is_not_stopped() {
        let (_dir, db) = db();
        seal::record_end(
            &db,
            "s",
            "2",
            seal::End::Exited {
                status: Some(1),
                signal: None,
            },
            None,
            5,
        )
        .unwrap();
        assert_eq!(request(&db, "s", "2", 10).unwrap(), Requested::Ended);
        assert!(stopped_runs(&db, "s").unwrap().is_empty());
    }

    /// A crashed run's cleanup is no stop of the run: its end still draws
    /// attention, and it shows only once it has failed. It holds a resume
    /// until it completes.
    #[test]
    fn a_crashed_runs_cleanup_is_no_stop() {
        let (_dir, db) = db();
        request_cleanup(&db, "s", "2", 5).unwrap();
        seal::record_end(
            &db,
            "s",
            "2",
            seal::End::Interrupted(crate::recovery::InterruptReason::ShimCrash),
            None,
            5,
        )
        .unwrap();
        assert!(unfinished(&db, "s", "2").unwrap());
        assert!(!is_stopped(&db, "s", RunSeq(2)).unwrap());
        assert!(stopped_runs(&db, "s").unwrap().is_empty());
        assert_eq!(restart_of(&db, "s", "2").unwrap(), None);
        assert_eq!(pending(&db, "s").unwrap(), None);
        assert_eq!(request(&db, "s", "2", 10).unwrap(), Requested::Ended);
        db.execute("UPDATE stop_intents SET failed = 'stuck'", [])
            .unwrap();
        assert!(pending(&db, "s").unwrap().is_some(), "a failure shows");
        db.execute("UPDATE stop_intents SET completed_ms = 30", [])
            .unwrap();
        assert!(!unfinished(&db, "s", "2").unwrap());
    }
}
