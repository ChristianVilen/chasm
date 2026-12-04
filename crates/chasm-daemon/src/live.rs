//! Driving attached agent runs: writing outbox rows to their shims as they
//! are enqueued, retrying writes a shim couldn't take, and feeding their
//! output to the [`RunSink`](crate::sink::RunSink).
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

use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_run::session_dir::{self, INTENT, Intent, OUT};
use chasm_shim_protocol::{Request, ShimKind, write_msg};

use crate::ctl::{RunState, TailSnapshot};
use crate::outbox::{self, EnqueueError, IntentId};
use crate::seal::End;
use crate::sink::{LineFeed, RunKey};
use crate::{Shared, now_ms, spool};

/// First wait before writing a row again after the shim refused it as
/// `Unavailable`; it doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_millis(50);
const MAX_RETRY: Duration = Duration::from_secs(2);
/// Lines returned by one `Tail` request.
const TAIL_LINES: usize = 1000;

/// chasmd's controller connection to a shim.
pub(crate) struct Link {
    pub kind: ShimKind,
    /// For shutting the connection down; never written.
    stream: UnixStream,
    /// Every request goes through this, so frames never interleave and rows
    /// go out in order.
    pub writer: Mutex<UnixStream>,
}

impl Link {
    fn is(self: &Arc<Self>, other: Option<&Arc<Self>>) -> bool {
        other.is_some_and(|o| Arc::ptr_eq(self, o))
    }
}

impl Link {
    pub fn new(kind: ShimKind, writer: UnixStream) -> io::Result<Self> {
        Ok(Self {
            kind,
            stream: writer.try_clone()?,
            writer: Mutex::new(writer),
        })
    }

    /// Closes the connection; the run's follower then recovers it.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// When a row refused as `Unavailable` may be written again.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Retry {
    pub attempts: u32,
    pub due: Instant,
}

/// Writes the first pending row of run `key` the shim hasn't accepted, on
/// `link`, the run's current link, whose `writer` the caller holds. Writes
/// nothing while an earlier write awaits acceptance or a retry. Closes the
/// connection if a frame can't be written whole.
pub(crate) fn dispatch(shared: &Shared, key: &RunKey, link: &Arc<Link>, writer: &mut UnixStream) {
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
    if st.closing || st.unaccepted.contains_key(key) || !link.is(st.conns.get(key)) {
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
    if write_msg(writer, &write).is_err() {
        let _ = writer.shutdown(Shutdown::Both);
    }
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
        dispatch(shared, key, &link, &mut link.writer.lock().unwrap());
    }
}

/// The shim couldn't log the write `req_id` and it may be retried: it is
/// written again, with the same `req_id`, after a backoff.
pub(crate) fn retry_later(shared: &Arc<Shared>, key: &RunKey, req_id: u128) {
    let delay = {
        let mut st = shared.state();
        if st.unaccepted.get(key) == Some(&req_id) {
            st.unaccepted.remove(key);
        }
        st.awaiting.remove(&req_id);
        let attempts = st.retry.get(&req_id).map_or(0, |r| r.attempts);
        let delay = RETRY.saturating_mul(1 << attempts.min(16)).min(MAX_RETRY);
        st.retry.insert(
            req_id,
            Retry {
                attempts: attempts + 1,
                due: Instant::now() + delay,
            },
        );
        delay
    };
    let (shared, key) = (shared.clone(), key.clone());
    thread::spawn(move || {
        thread::sleep(delay);
        kick(&shared, &key);
    });
}

/// Feeds the run's `out.bin` from where its feed stands up to `to`, or the
/// end of the file, into the sink. Returns the offset reached.
pub(crate) fn replay(
    shared: &Shared,
    key: &RunKey,
    dir: &Path,
    feed: &mut LineFeed,
    to: Option<u64>,
) -> Result<u64, String> {
    let from = feed.next();
    spool::read_out(&dir.join(OUT), from, to, |offset, chunk| {
        feed.push(offset, chunk, |at, line| shared.sink.line(key, at, line))
            .map_err(io::Error::other)
    })
    .map_err(|e| format!("cannot replay {OUT} from {from}: {e}"))
}

/// Feeds the rest of an ended agent run's output to the sink and tells it
/// how the run ended, unless it was told already in this process. An agent
/// run that never started has no `out.bin` and ends with no output. A
/// terminal's output is not for the sink.
pub(crate) fn finish(
    shared: &Shared,
    key: &RunKey,
    dir: &Path,
    end: End,
    final_offset: Option<u64>,
) -> Result<(), String> {
    let intent: Option<Intent> =
        session_dir::read_json(dir, INTENT).map_err(|e| format!("cannot read {INTENT}: {e}"))?;
    if intent.is_some_and(|i| i.kind != ShimKind::Agent) {
        return Ok(());
    }
    let feed = shared.feed(key);
    let mut feed = feed.lock().unwrap();
    if feed.ended {
        return Ok(());
    }
    let reached = replay(shared, key, dir, &mut feed, final_offset)?;
    shared.sink.ended(key, end, reached, feed.unterminated());
    feed.ended = true;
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
            |r| r.get::<_, String>(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e.to_string()),
        })?;
    if let Some(run) = recorded {
        return Ok(run);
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
        outbox::enqueue(&db, &intent_id, session, &run, "raw", &payload, now_ms()).map_err(
            |e| match e {
                EnqueueError::Conflict(_) => format!("{e}: pick another nonce"),
                e => e.to_string(),
            },
        )?;
    }
    kick(shared, &(session.to_owned(), run.clone()));
    Ok((intent_id, run))
}

/// `chasm ctl tail`: the lines of the session's current run the sink has.
pub(crate) fn tail(
    shared: &Shared,
    session: &str,
    from_offset: u64,
) -> Result<TailSnapshot, String> {
    let run = current_run(shared, session)?;
    Ok(shared
        .tails
        .tail(&(session.to_owned(), run), from_offset, TAIL_LINES))
}
