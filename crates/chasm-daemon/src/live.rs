//! Driving attached agent runs: writing outbox rows to their shims as they
//! are enqueued, retrying writes a shim couldn't take, and feeding their
//! output to the [`Engine`](crate::session::Engine).
//!
//! # Gates
//!
//! The scheduler, which turns requests into new intents, is gated twice:
//! globally, until recovery has finished without a scan or database error;
//! and per session, while one of the session's runs is blocked. Rows already
//! in the outbox are durable intents, not new work: they are written to an
//! attached run whatever the gates say, in the order they were enqueued.
//!
//! # Order
//!
//! A run has at most one write the shim hasn't accepted yet. The shim may
//! refuse a write as `Unavailable` and accept the next one, so writing a
//! row before the one ahead of it is accepted could reach the child out of
//! order. Once accepted, a write is logged and queued for the child in
//! order, and the next row goes out.

use chasm_core::ipc::IpcStream;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::net::Shutdown;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chasm_run::lines::Record;
use chasm_run::session_dir::{self, INTENT, Intent, OUT};
use chasm_shim_protocol::{Features, Request, ShimKind, write_gated};

use crate::ctl::{RunState, TailLine, TailSkipped, TailSnapshot};
use crate::outbox::{self, EnqueueError, IntentId};
use crate::sink::{LineFeed, RunKey};
use crate::{Shared, now_ms, seal, spool};

/// First wait before writing a row again after the shim refused it as
/// `Unavailable`; it doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_millis(50);
const MAX_RETRY: Duration = Duration::from_secs(2);
/// Lines returned by one `Tail` request.
const TAIL_LINES: usize = 1000;

/// chasmd's controller connection to a shim.
pub(crate) struct Link {
    pub kind: ShimKind,
    /// What the shim's `HelloAck` agreed to.
    pub(crate) features: Features,
    /// Reads and shutdown must still work while a write is blocked.
    stream: IpcStream,
    write_lock: Mutex<()>,
    pub mcp: crate::mcp::Controls,
}

impl Link {
    pub fn new(kind: ShimKind, features: Features, stream: IpcStream) -> Self {
        Self {
            kind,
            features,
            stream,
            write_lock: Mutex::new(()),
            mcp: Default::default(),
        }
    }

    pub fn reader(&self) -> io::BufReader<&IpcStream> {
        io::BufReader::new(&self.stream)
    }

    pub fn writer(self: &Arc<Self>) -> Writer<'_> {
        Writer {
            link: self,
            _guard: self.write_lock.lock().unwrap(),
        }
    }

    /// Closes the connection; the run's follower then recovers it.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Serializes whole frames and keeps new writes behind replay on attach.
pub(crate) struct Writer<'a> {
    link: &'a Arc<Link>,
    _guard: MutexGuard<'a, ()>,
}

impl Writer<'_> {
    fn is_current(&self, current: Option<&Arc<Link>>) -> bool {
        current.is_some_and(|link| Arc::ptr_eq(link, self.link))
    }

    /// A partial frame ends the connection. An unnegotiated request
    /// leaves it untouched.
    pub fn send(&self, request: &Request) -> bool {
        match write_gated(&mut &self.link.stream, self.link.features, request) {
            Ok(()) => true,
            Err(chasm_shim_protocol::Error::NotNegotiated(_)) => false,
            Err(_) => {
                self.link.shutdown();
                false
            }
        }
    }

    pub(crate) fn signal(&self, sig: i32) -> bool {
        if self.link.features.contains(Features::SIGNALS)
            && let Some(signal) = chasm_core::os::Signal::from_raw(sig)
        {
            return self.send(&Request::SendSignal {
                signal,
                foreground: None,
            });
        }
        self.send(&Request::Signal { sig })
    }
}

/// When a row refused as `Unavailable` may be written again.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Retry {
    pub attempts: u32,
    pub due: Instant,
}

/// Writes the first pending row of run `key` the shim hasn't accepted.
/// Writes nothing while an earlier write awaits acceptance or a retry.
pub(crate) fn dispatch(shared: &Shared, key: &RunKey, writer: &Writer<'_>) {
    let rows = match outbox::pending_for_run(&shared.db(), &key.0, &key.1) {
        Ok(rows) => rows,
        Err(e) => {
            shared.error(format!("cannot list the pending intents of {key:?}: {e}"));
            return;
        }
    };
    let now = Instant::now();
    let mut st = shared.state();
    // A link replaced since the caller took it has had its rows taken over
    // by the new one.
    if st.closing || st.unaccepted.contains_key(key) || !writer.is_current(st.conns.get(key)) {
        return;
    }
    // Rows in `awaiting` were accepted, by this connection or an earlier one.
    let Some(row) = rows.into_iter().find(|r| !st.awaiting.contains(&r.req_id)) else {
        return;
    };
    if st.retry.get(&row.req_id).is_some_and(|r| r.due > now) {
        return;
    }
    st.awaiting.insert(row.req_id);
    st.unaccepted.insert(key.clone(), row.req_id);
    drop(st);
    let write = Request::Write {
        req_id: row.req_id,
        bytes: row.payload,
    };
    writer.send(&write);
}

/// The shim answered the write `req_id` of run `key`: the next row may go.
pub(crate) fn answered(shared: &Shared, key: &RunKey, req_id: u128) {
    {
        let mut st = shared.state();
        if st.unaccepted.get(key) != Some(&req_id) {
            return;
        }
        st.unaccepted.remove(key);
    }
    kick(shared, key);
}

/// Writes what is pending for run `key`, if chasmd is attached to it.
pub(crate) fn kick(shared: &Shared, key: &RunKey) {
    let link = shared.state().conns.get(key).cloned();
    if let Some(link) = link.filter(|l| l.kind == ShimKind::Agent) {
        dispatch(shared, key, &link.writer());
    }
}

/// Backoff delay for the `attempts`-th retry (0-based), doubling from [`RETRY`]
/// up to [`MAX_RETRY`].
fn retry_delay(attempts: u32) -> Duration {
    RETRY.saturating_mul(1 << attempts.min(16)).min(MAX_RETRY)
}

/// One scheduled retry entry on the [`RetryTimer`].
#[derive(Clone, Debug)]
struct RetryEntry {
    /// Authoritative backoff deadline recorded in `State::retry`.
    retry_due: Instant,
    /// Monotonic refusal attempt count from `State::retry`; prevents out-of-order
    /// `schedule` calls from overwriting a newer retry with an older one.
    attempts: u32,
    key: RunKey,
}

/// Single deadline timer thread for refused shim writes.
///
/// The timer thread holds only `Arc<RetryTimer>` and `Weak<Shared>` while
/// parked, so it never keeps `Shared` alive past [`crate::Daemon::drop`].
/// Due retries are dispatched onto [`crate::pool::Pools::retries`] so a
/// blocked shim never delays retries for unrelated runs.
#[derive(Default)]
pub(crate) struct RetryTimer {
    state: Mutex<RetryTimerState>,
    wake: Condvar,
}

#[derive(Default)]
struct RetryTimerState {
    /// Pending retries ordered by earliest wake time; `req_id` breaks ties.
    by_wake: BTreeMap<(Instant, u128), RetryEntry>,
    /// Current `(attempts, wake_at)` for each `req_id`, so re-scheduling
    /// replaces an older entry in O(log N) and ignores stale generations.
    by_req: HashMap<u128, (u32, Instant)>,
    /// The single timer thread once started.
    worker: Option<JoinHandle<()>>,
    closed: bool,
}

impl RetryTimer {
    /// Starts the single `"chasmd-retry"` deadline timer thread. Propagates OS
    /// thread creation errors during [`crate::Daemon::start`] so retry wakeups
    /// can never silently go unserviced.
    pub(crate) fn start(self: &Arc<Self>, shared: Weak<Shared>) -> io::Result<()> {
        let timer = self.clone();
        self.start_with(move |batch| {
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            dispatch_due(&shared, &timer, batch);
            true
        })
    }

    fn start_with<F>(self: &Arc<Self>, on_due: F) -> io::Result<()>
    where
        F: Fn(Vec<(u128, RetryEntry)>) -> bool + Send + 'static,
    {
        let timer = self.clone();
        let handle = thread::Builder::new()
            .name("chasmd-retry".into())
            .spawn(move || timer.run(on_due))?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            drop(state);
            let _ = handle.join();
            return Ok(());
        }
        state.worker = Some(handle);
        self.wake.notify_one();
        Ok(())
    }

    /// Schedules `req_id` for `key` to wake at `wake_at` with authoritative
    /// `retry_due` and `attempts`. Out-of-order calls with a lower `attempts`
    /// count than already recorded for `req_id` are ignored.
    fn schedule(
        &self,
        key: RunKey,
        req_id: u128,
        attempts: u32,
        retry_due: Instant,
        wake_at: Instant,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        if let Some(&(prev_attempts, prev_wake)) = state.by_req.get(&req_id) {
            if attempts < prev_attempts {
                return;
            }
            state.by_wake.remove(&(prev_wake, req_id));
        }
        state.by_req.insert(req_id, (attempts, wake_at));
        state.by_wake.insert(
            (wake_at, req_id),
            RetryEntry {
                retry_due,
                attempts,
                key,
            },
        );
        self.wake.notify_one();
    }

    fn run<F>(&self, on_due: F)
    where
        F: Fn(Vec<(u128, RetryEntry)>) -> bool,
    {
        loop {
            let batch = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.closed {
                        return;
                    }
                    let Some((&(wake_at, _), _)) = state.by_wake.first_key_value() else {
                        state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                        continue;
                    };
                    let now = Instant::now();
                    if wake_at > now {
                        state = self
                            .wake
                            .wait_timeout(state, wake_at - now)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                        continue;
                    }
                    let mut ready = Vec::new();
                    while let Some((&(entry_wake, req_id), _)) = state.by_wake.first_key_value() {
                        if entry_wake > now {
                            break;
                        }
                        let (_, entry) = state.by_wake.pop_first().expect("peeked");
                        state.by_req.remove(&req_id);
                        ready.push((req_id, entry));
                    }
                    break ready;
                }
            };
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_due(batch))) {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => eprintln!("chasmd: retry timer batch panicked"),
            }
        }
    }

    /// Stops the timer thread, drops any pending deadlines, and joins it if it
    /// was started.
    pub(crate) fn shutdown(&self) {
        let handle = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.by_wake.clear();
            state.by_req.clear();
            self.wake.notify_all();
            state.worker.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// Keeps only entries whose `req_id` is still present in `State::retry` with
/// the same authoritative `retry_due`, deduplicating by `RunKey`.
fn live_due_entries(shared: &Shared, batch: Vec<(u128, RetryEntry)>) -> Vec<(u128, RetryEntry)> {
    let mut ready = Vec::new();
    let mut seen = HashSet::new();
    let st = shared.state();
    if st.closing {
        return ready;
    }
    for (req_id, entry) in batch {
        // Skip entries removed on settlement/reconciliation or superseded by a
        // newer retry deadline.
        if st
            .retry
            .get(&req_id)
            .is_some_and(|r| r.due == entry.retry_due)
            && seen.insert(entry.key.clone())
        {
            ready.push((req_id, entry));
        }
    }
    ready
}

/// Dispatches each live due retry onto [`crate::pool::Pools::retries`] so a
/// blocked shim never delays unrelated runs. If the dispatch pool is
/// temporarily full, reschedules the wakeup without altering backoff state.
fn dispatch_due(shared: &Arc<Shared>, timer: &RetryTimer, batch: Vec<(u128, RetryEntry)>) {
    for (req_id, entry) in live_due_entries(shared, batch) {
        let kick_shared = shared.clone();
        let key = entry.key.clone();
        match shared.pools.retries.try_submit(Box::new(move || {
            kick(&kick_shared, &key);
        })) {
            Ok(()) => {}
            Err(crate::pool::SubmitError::Closed) => return,
            Err(crate::pool::SubmitError::Full | crate::pool::SubmitError::SpawnFailed) => {
                timer.schedule(
                    entry.key,
                    req_id,
                    entry.attempts,
                    entry.retry_due,
                    Instant::now() + RETRY,
                );
            }
        }
    }
}

/// The shim couldn't log the write `req_id` and it may be retried: it is
/// written again, with the same `req_id`, after a backoff.
pub(crate) fn retry_later(shared: &Arc<Shared>, key: &RunKey, req_id: u128) {
    let (attempts, due) = {
        let mut st = shared.state();
        if st.closing {
            return;
        }
        if st.unaccepted.get(key) == Some(&req_id) {
            st.unaccepted.remove(key);
        }
        st.awaiting.remove(&req_id);
        let prev = st.retry.get(&req_id).map_or(0, |r| r.attempts);
        let attempts = prev.saturating_add(1);
        let delay = retry_delay(prev);
        let due = Instant::now() + delay;
        st.retry.insert(req_id, Retry { attempts, due });
        (attempts, due)
    };
    shared
        .retries
        .schedule(key.clone(), req_id, attempts, due, due);
}

/// Feeds the run's `out.bin` from where its feed stands up to `to`, or the
/// end of the file, into the engine. Returns the offset reached.
pub(crate) fn replay(
    shared: &Shared,
    key: &RunKey,
    dir: &Path,
    feed: &mut LineFeed,
    to: Option<u64>,
) -> Result<u64, String> {
    let from = feed.next();
    if feed.off {
        return Ok(from);
    }
    spool::read_out(&dir.join(OUT), from, to, |offset, chunk| {
        feed.push(offset, chunk, |at, record| {
            shared.engine.line(key, at, record)
        })
        .map_err(io::Error::other)
    })
    .map_err(|e| format!("cannot replay {OUT} from {from}: {e}"))
}

/// Feeds the rest of an ended agent run's output to the engine and tells it
/// how the run ended, unless it was told already in this process. An agent
/// run that never started has no `out.bin` and ends with no output. A
/// terminal's output is not for the engine.
pub(crate) fn finish(
    shared: &Shared,
    key: &RunKey,
    dir: &Path,
    final_offset: Option<u64>,
) -> Result<(), String> {
    let intent: Option<Intent> =
        session_dir::read_json(dir, INTENT).map_err(|e| format!("cannot read {INTENT}: {e}"))?;
    // A terminal's run whose intent wasn't written is no agent's either.
    let terminal = match &intent {
        Some(intent) => intent.kind != ShimKind::Agent,
        None => shared
            .with_db(|db| crate::terminal::is_terminal(db, &key.0))
            .map_err(|e| format!("cannot read the terminals: {e}"))?,
    };
    if terminal {
        return Ok(());
    }
    let feed = shared.feed(key);
    let mut feed = feed.lock().unwrap();
    if feed.ended() {
        return Ok(());
    }
    replay(shared, key, dir, &mut feed, final_offset)?;
    feed.end();
    // Told with the feed locked, so no line of the run follows it.
    shared.engine.ended(key);
    Ok(())
}

/// The run of `session` that ctl requests address: the one chasmd started
/// last, or for a session it didn't start, its attached agent run, or else
/// its last agent run chasmd knows.
fn current_run(shared: &Shared, session: &str) -> Result<String, String> {
    let recorded = shared
        .db()
        .query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get::<_, Option<String>>(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e.to_string()),
        })?;
    match recorded {
        Some(Some(run)) => return Ok(run),
        Some(None) => return Err(format!("session {session} has no run yet")),
        None => {}
    }
    let st = shared.state();
    st.runs
        .values()
        .filter(|r| r.session_id == session && r.kind == Some(ShimKind::Agent))
        .max_by_key(|r| {
            let attached = matches!(r.state, RunState::Attached { .. });
            // Runs are numbered within their session.
            (attached, r.run_id.parse::<u64>().ok(), r.run_id.clone())
        })
        .map(|r| r.run_id.clone())
        .ok_or_else(|| format!("no session {session}"))
}

/// `chasm ctl send-raw`: commits `json` as an intent for the session's
/// current run, which must be attached, and writes it. The check and the
/// commit are one step under the database and state locks, so no row is
/// committed after its run was reconciled as ended.
pub(crate) fn send_raw(
    shared: &Shared,
    session: &str,
    json: &str,
    nonce: &str,
) -> Result<(String, String), String> {
    if json.contains('\n') {
        return Err("the JSON must be on one line".into());
    }
    serde_json::from_str::<serde_json::Value>(json).map_err(|e| format!("invalid JSON: {e}"))?;
    if nonce.is_empty() {
        return Err("no nonce".into());
    }
    let run = current_run(shared, session)?;
    let intent_id = IntentId::raw(session, &run, nonce);
    let mut payload = json.as_bytes().to_vec();
    payload.push(b'\n');
    {
        let db = shared.db();
        let st = shared.state();
        let blockers = st.session_blockers(session);
        if !blockers.is_empty() {
            return Err(format!("not taking work: {}", blockers.join("; ")));
        }
        match st.runs.get(&(session.to_owned(), run.clone())) {
            Some(status) if matches!(status.state, RunState::Attached { .. }) => {}
            Some(status) => {
                return Err(format!(
                    "run {run} of session {session} is {:?}",
                    status.state
                ));
            }
            None => return Err(format!("run {run} of session {session} is not known")),
        }
        // Its end may be recorded before its state is.
        if crate::seal::ended(&db, session, &run)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!("run {run} of session {session} has ended"));
        }
        let stopped = match crate::source::parse_run(&run) {
            Some(seq) => crate::stop::is_stopped(&db, session, seq).map_err(|e| e.to_string())?,
            None => false,
        };
        if stopped {
            return Err(format!("run {run} of session {session} is being stopped"));
        }
        if crate::disposition::is_archived(&db, session).map_err(|e| e.to_string())? {
            return Err(format!("session {session} is archived"));
        }
        outbox::enqueue(&db, &intent_id, session, &run, "raw", &payload, now_ms()).map_err(
            |e| match e {
                EnqueueError::Conflict(_) => format!("{e}: pick another nonce"),
                e => e.to_string(),
            },
        )?;
    }
    shared.engine.control_changed(session);
    kick(shared, &(session.to_owned(), run.clone()));
    Ok((intent_id, run))
}

/// Bytes of lines returned by one [`tail`], well under a ctl frame's
/// limit. A longer line is returned alone.
const TAIL_BYTES: usize = 2 << 20;

/// `chasm ctl tail`: up to [`TAIL_LINES`] complete lines of the session's
/// run `run`, or its current one, from `from_offset`, a line boundary of
/// that run, read from its `out.bin`.
pub(crate) fn tail(
    shared: &Shared,
    session: &str,
    run: Option<String>,
    from_offset: u64,
) -> Result<TailSnapshot, String> {
    let run = match run {
        Some(run) if crate::source::parse_run(&run).is_none() => {
            return Err(format!("bad run {run:?}"));
        }
        Some(run) => run,
        None => current_run(shared, session)?,
    };
    let dir = chasm_run::run_dir(&shared.paths, session, &run);
    if !dir.is_dir() {
        return Err(format!("session {session} has no run {run}"));
    }
    let path = dir.join(OUT);
    // Read before the file, so an end recorded after the read is reported
    // with the next request.
    let end = seal::ended(&shared.db(), session, &run).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    let mut skipped = Vec::new();
    let mut bytes = 0;
    let mut full = false;
    let mut next_offset = from_offset;
    let mut feed = LineFeed::at(from_offset);
    let read = spool::read_out(&path, from_offset, None, |offset, chunk| {
        feed.push(offset, chunk, |at, record| {
            if full {
                return;
            }
            let kept = match record {
                Record::Line(line) => line.len(),
                Record::Oversized { .. } => 0,
            };
            if lines.len() + skipped.len() == TAIL_LINES
                || (bytes + kept > TAIL_BYTES && !lines.is_empty())
            {
                full = true;
                return;
            }
            bytes += kept;
            next_offset = at + record.len();
            match record {
                Record::Line(line) => lines.push(TailLine {
                    offset: at,
                    bytes: line.to_vec(),
                }),
                Record::Oversized { len, .. } => skipped.push(TailSkipped { offset: at, len }),
            }
        })
        .map_err(io::Error::other)?;
        if full {
            return Err(io::Error::other(Full));
        }
        Ok(())
    });
    let final_offset = match read {
        Ok(reached) => Some(reached),
        Err(e) if e.get_ref().is_some_and(|e| e.is::<Full>()) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(from_offset),
        Err(e) => return Err(format!("cannot read {OUT} of run {run}: {e}")),
    };
    // Reported once every line is out, so a follower stops after the last.
    let ended = end.zip(final_offset);
    // An ended run's unterminated last line is left out, unless it is too
    // long to return: then it is skipped like any other.
    if ended.is_some()
        && let Some((at, Record::Oversized { len, .. })) = feed.unterminated()
    {
        skipped.push(TailSkipped { offset: at, len });
        next_offset = at + len;
    }
    Ok(TailSnapshot {
        run_id: run,
        next_offset,
        lines,
        skipped,
        ended: ended.map(|(end, _)| RunState::from(end)),
        final_offset: ended.map(|(_, offset)| offset),
    })
}

/// Stops a [`tail`] read once its page is full.
#[derive(Debug)]
struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("page full")
    }
}

impl std::error::Error for Full {}

/// Sends `sig` to the child's process group of run `key`, a `kind` shim
/// chasmd is attached to, through its controller connection. Returns
/// whether it was sent. A frame not written whole ends the connection, so
/// the run is attached again.
pub(crate) fn signal(shared: &Shared, key: &RunKey, kind: ShimKind, sig: i32) -> bool {
    signal_link(shared, key, kind).is_some_and(|link| link.writer().signal(sig))
}

pub(crate) fn signal_link(shared: &Shared, key: &RunKey, kind: ShimKind) -> Option<Arc<Link>> {
    let st = shared.state();
    let attached = matches!(
        st.runs.get(key).map(|r| &r.state),
        Some(RunState::Attached { .. })
    );
    match st.conns.get(key) {
        Some(link) if attached && !st.closing && link.kind == kind => Some(link.clone()),
        _ => None,
    }
}

/// Sends `sig` to terminal run `key`'s foreground process group, which
/// its PTY shim does only while that is `pgid` and not the shell's own.
/// Returns whether the request was sent: `false` if chasmd isn't attached
/// or the shim predates the request.
pub(crate) fn signal_foreground(shared: &Shared, key: &RunKey, sig: i32, pgid: i32) -> bool {
    let link = {
        let st = shared.state();
        let attached = matches!(
            st.runs.get(key).map(|r| &r.state),
            Some(RunState::Attached { .. })
        );
        match st.conns.get(key) {
            Some(link) if attached && !st.closing && link.kind == ShimKind::Pty => link.clone(),
            _ => return false,
        }
    };
    if link.features.contains(Features(
        Features::SIGNALS.0 | Features::SIGNAL_FOREGROUND.0,
    )) && let Some(signal) = chasm_core::os::Signal::from_raw(sig)
    {
        return link.writer().send(&Request::SendSignal {
            signal,
            foreground: Some(pgid),
        });
    }
    link.features.contains(Features::SIGNAL_FOREGROUND)
        && link.writer().send(&Request::SignalForeground { sig, pgid })
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use chasm_core::channel::{Channel, ChannelPaths};

    use super::{MAX_RETRY, RETRY, Retry, RetryEntry, RetryTimer, live_due_entries, retry_delay};
    use crate::Daemon;

    #[test]
    fn retry_delay_doubles_and_caps_without_overflow() {
        assert_eq!(retry_delay(0), RETRY);
        assert_eq!(retry_delay(1), RETRY * 2);
        assert_eq!(retry_delay(2), RETRY * 4);
        assert_eq!(retry_delay(10), MAX_RETRY);
        assert_eq!(retry_delay(u32::MAX), MAX_RETRY);
    }

    #[test]
    fn timer_wakes_for_earlier_deadline_and_ignores_stale_generations() {
        let timer = Arc::new(RetryTimer::default());
        let (tx, rx) = mpsc::channel();
        timer
            .start_with(move |batch| {
                for (req_id, entry) in batch {
                    let _ = tx.send((req_id, entry.attempts, entry.key));
                }
                true
            })
            .unwrap();

        let now = Instant::now();
        // Schedule a far-future deadline first.
        let far = now + Duration::from_secs(30);
        timer.schedule(("s1".into(), "1".into()), 100, 1, far, far);
        // An earlier deadline preempts the long wait immediately.
        let soon = now + Duration::from_millis(20);
        timer.schedule(("s2".into(), "1".into()), 200, 1, soon, soon);
        let (first_id, _, first_key) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first_id, 200);
        assert_eq!(first_key, ("s2".into(), "1".into()));

        // Re-scheduling req_id 100 with a newer attempt (2) replaces the 30s
        // deadline, and a late out-of-order schedule with attempt (1) is ignored.
        let newer = Instant::now() + Duration::from_millis(20);
        timer.schedule(("s1".into(), "1".into()), 100, 2, newer, newer);
        let stale = Instant::now() + Duration::from_millis(5);
        timer.schedule(("s1".into(), "1".into()), 100, 1, stale, stale);
        let (second_id, second_attempts, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!((second_id, second_attempts), (100, 2));
        // No duplicate fire for the replaced entry.
        assert!(rx.recv_timeout(Duration::from_millis(60)).is_err());

        timer.shutdown();
    }

    #[test]
    fn timer_survives_batch_panic_and_shuts_down_promptly() {
        let timer = Arc::new(RetryTimer::default());
        let (tx, rx) = mpsc::channel();
        timer
            .start_with(move |batch| {
                for (req_id, _) in batch {
                    let _ = tx.send(req_id);
                    if req_id == 1 {
                        panic!("simulated dispatch panic");
                    }
                }
                true
            })
            .unwrap();

        let t1 = Instant::now() + Duration::from_millis(10);
        timer.schedule(("s1".into(), "1".into()), 1, 1, t1, t1);
        // A delayed timer may batch all due entries. Only schedule the
        // second request once the first batch is in the callback.
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        let t2 = Instant::now();
        timer.schedule(("s2".into(), "1".into()), 2, 1, t2, t2);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 2);

        // Waiting on a far-future deadline still exits promptly on shutdown.
        let far = Instant::now() + Duration::from_secs(60);
        timer.schedule(("s3".into(), "1".into()), 3, 1, far, far);
        let start = Instant::now();
        timer.shutdown();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn live_due_entries_filters_stale_settled_and_duplicate_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-live-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, tmp.path(), uid);
        let _end = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = Daemon::start(paths).unwrap();
        let shared = daemon.shared();
        let due_old = Instant::now();
        let due_new = due_old + Duration::from_secs(10);
        let due_live = due_old + Duration::from_millis(5);
        {
            let mut st = shared.state();
            // req 1 was superseded by a newer deadline; req 2 was removed (settled);
            // req 3 and req 4 are both live on the same run ("s3", "1");
            // req 5 is live on another run ("s4", "1").
            st.retry.insert(
                1,
                Retry {
                    attempts: 2,
                    due: due_new,
                },
            );
            st.retry.insert(
                3,
                Retry {
                    attempts: 1,
                    due: due_live,
                },
            );
            st.retry.insert(
                4,
                Retry {
                    attempts: 1,
                    due: due_live,
                },
            );
            st.retry.insert(
                5,
                Retry {
                    attempts: 1,
                    due: due_live,
                },
            );
        }
        let entry = |retry_due, session: &str| RetryEntry {
            retry_due,
            attempts: 1,
            key: (session.into(), "1".into()),
        };
        let ready = live_due_entries(
            shared,
            vec![
                (1, entry(due_old, "s1")),
                (2, entry(due_old, "s2")),
                (3, entry(due_live, "s3")),
                (4, entry(due_live, "s3")),
                (5, entry(due_live, "s4")),
            ],
        );
        let keys: Vec<_> = ready.into_iter().map(|(_, e)| e.key).collect();
        assert_eq!(
            keys,
            vec![("s3".into(), "1".into()), ("s4".into(), "1".into())]
        );
    }
}
