//! Recovery: what chasmd does with every run on every start.
//!
//! A run lives in `<data>/sessions/<session_id>/runs/<run_id>/` (see
//! [`chasm_shim::session_dir`] for its files). Its state is decided by its
//! lock and files, never by a pid check or a timeout:
//!
//! | Lock | `child.json` | `exit.json` | Action |
//! | --- | --- | --- | --- |
//! | Held | — | — | Attach as controller with the new epoch |
//! | Free | Absent | — | Spawn failed: write `abandoned` so no shim starts it later, end leftovers by run ID, pause the session |
//! | Free | Present | Absent | Shim crashed or host rebooted: on this boot, SIGTERM the identity-checked group; append `Interrupted` to `life.log` |
//! | Free | Present | Present | The child exited |
//!
//! A run whose lock is free is sealed ([`crate::seal`]) once handled, and
//! recorded so the next start doesn't handle it again. Its files are never
//! deleted. A run is identified by `(session_id, run_id)`.
//!
//! Each run is then folded ([`crate::fold`]) and its pending outbox rows
//! reconciled ([`outbox::reconcile`]). For a live shim the fold reads
//! `in.log` only after the shim's `HelloAck`: the shim takes its `in.log`
//! lock to switch controllers, so no write sent by an earlier chasmd can
//! still be on its way into `in.log`, and every later outcome is
//! acknowledged to this connection. If that connection closes while the
//! shim lives on, chasmd attaches again.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chasm_core::channel::ChannelPaths;
use chasm_shim::procs;
use chasm_shim::session_dir::{
    self, ABANDONED, CHILD, ChildInfo, EXIT, ExitInfo, IN_LOG, INTENT, IdxRecord, InRecord, Intent,
    OUT, OUT_IDX, SessionLock,
};
use chasm_shim_protocol::{
    Event, PROTOCOL, Refusal, Request, Role, ShimKind, WriteState, encode_msg, read_msg, write_msg,
};
use serde::{Deserialize, Serialize};

use crate::ctl::{RunState, RunStatus};
use crate::fold::{ControlState, fold};
use crate::outbox::{self, Action, Run};
use crate::seal::{self, End};
use crate::{Shared, now_ms};

pub const SESSIONS_DIR: &str = "sessions";
pub const RUNS_DIR: &str = "runs";
/// Framed [`LifeRecord`]s: facts about the run that chasmd observed.
pub const LIFE_LOG: &str = "life.log";

/// How long a live shim may take to answer: it holds its lock before it
/// binds its socket.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a shim may take to release its lock after closing its
/// controller connection: it gives clients time to read `Exited`.
const EXIT_TIMEOUT: Duration = Duration::from_secs(15);
const RETRY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterruptReason {
    /// The shim died on this boot.
    ShimCrash,
    /// The run is from an earlier boot.
    HostRestart,
}

impl fmt::Display for InterruptReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ShimCrash => "shim_crash",
            Self::HostRestart => "host_restart",
        })
    }
}

/// A record in `life.log`. Fields are only added, as optional fields with
/// defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifeRecord {
    /// The run ended without the shim recording its exit.
    Interrupted {
        reason: InterruptReason,
        /// Epoch of the chasmd that found it.
        epoch: u64,
        /// Continues the order of `out.idx` and `in.log`.
        obs_seq: u64,
        wall_ms: u64,
        /// Pids sent SIGTERM.
        #[serde(default)]
        signaled: Vec<i32>,
    },
}

impl LifeRecord {
    fn obs_seq(&self) -> u64 {
        match self {
            Self::Interrupted { obs_seq, .. } => *obs_seq,
        }
    }
}

/// The directory of run `run_id` of session `session_id`.
pub fn run_dir(paths: &ChannelPaths, session_id: &str, run_id: &str) -> PathBuf {
    paths
        .data_dir
        .join(SESSIONS_DIR)
        .join(session_id)
        .join(RUNS_DIR)
        .join(run_id)
}

/// The run directories found on disk.
struct Scan {
    /// `(session_id, run_id, dir)` of every live run directory.
    runs: Vec<(String, String, PathBuf)>,
    /// Why `sessions/` couldn't be listed.
    sessions_error: Option<String>,
    /// Sessions whose `runs/` couldn't be listed, and why.
    session_errors: HashMap<String, String>,
}

impl Scan {
    /// Why runs of `session` may exist without being listed.
    fn unlisted(&self, session: &str) -> Option<&str> {
        self.sessions_error
            .as_deref()
            .or_else(|| self.session_errors.get(session).map(String::as_str))
    }
}

/// Lists every live run directory. Hidden entries and sealed archives
/// (`<run>.sealed`, `<run>.sealed.tmp`) are skipped.
fn scan(paths: &ChannelPaths) -> Scan {
    fn dirs(path: &Path) -> io::Result<Vec<(String, PathBuf)>> {
        let entries = match fs::read_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut dirs = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with('.') {
                dirs.push((name, entry.path()));
            }
        }
        dirs.sort();
        Ok(dirs)
    }
    let mut scan = Scan {
        runs: Vec::new(),
        sessions_error: None,
        session_errors: HashMap::new(),
    };
    let sessions = match dirs(&paths.data_dir.join(SESSIONS_DIR)) {
        Ok(sessions) => sessions,
        Err(e) => {
            scan.sessions_error = Some(format!("cannot list {SESSIONS_DIR}: {e}"));
            return scan;
        }
    };
    for (session, session_dir) in sessions {
        match dirs(&session_dir.join(RUNS_DIR)) {
            Ok(runs) => scan.runs.extend(
                runs.into_iter()
                    .filter(|(run, _)| !run.ends_with(".sealed") && !run.ends_with(".sealed.tmp"))
                    .map(|(run, dir)| (session.clone(), run, dir)),
            ),
            Err(e) => {
                let why = format!("cannot list the runs of session {session}: {e}");
                scan.session_errors.insert(session, why);
            }
        }
    }
    scan
}

/// Recovers every run, then settles pending rows whose run has no
/// directory: it never started, so they are `unsent`. Rows of runs that
/// may exist but couldn't be listed stay pending.
pub(crate) fn recover_all(shared: &Arc<Shared>) {
    let scan = scan(&shared.paths);
    for why in scan
        .sessions_error
        .iter()
        .chain(scan.session_errors.values())
    {
        eprintln!("chasmd: {why}");
    }
    let mut seen = HashSet::new();
    for (session, run, dir) in &scan.runs {
        recover_run(shared, session, run, dir, ATTACH_TIMEOUT);
        seen.insert((session.clone(), run.clone()));
    }
    let pending = outbox::pending_runs(&shared.db()).unwrap_or_default();
    for (session, run) in pending.into_iter().filter(|key| !seen.contains(key)) {
        if let Some(why) = scan.unlisted(&session) {
            shared.set_run(blocked(&session, &run, why));
            continue;
        }
        match reconcile_dead(
            shared,
            &session,
            &run,
            &ControlState::default(),
            Run::NeverStarted,
        ) {
            Ok(()) => shared.set_run(status(&session, &run, RunState::Missing)),
            Err(e) => shared.set_run(blocked(&session, &run, e)),
        }
    }
}

fn status(session: &str, run: &str, state: RunState) -> RunStatus {
    RunStatus {
        session_id: session.to_owned(),
        run_id: run.to_owned(),
        state,
        signaled: Vec::new(),
        detail: String::new(),
    }
}

fn blocked(session: &str, run: &str, detail: impl Into<String>) -> RunStatus {
    RunStatus {
        detail: detail.into(),
        ..status(session, run, RunState::Blocked)
    }
}

enum AttachError {
    /// The shim may still be starting or finishing; look at the lock again.
    Retry(String),
    Fatal(String),
}

/// Attaches to the run's shim if it holds the run's lock, or handles the
/// run as ended once the lock is free. A shim that holds its lock but
/// can't be attached to within `timeout` leaves the run blocked.
fn recover_run(shared: &Arc<Shared>, session: &str, run: &str, dir: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if shared.state().closing {
            return;
        }
        let last = match SessionLock::try_acquire(dir) {
            Err(e) => return shared.set_run(blocked(session, run, format!("cannot lock: {e}"))),
            Ok(Some(lock)) => return recover_dead(shared, session, run, dir, &lock),
            Ok(None) => match attach(shared, session, run, dir) {
                Ok(()) => return,
                Err(AttachError::Fatal(e)) => return shared.set_run(blocked(session, run, e)),
                Err(AttachError::Retry(e)) => e,
            },
        };
        if Instant::now() >= deadline {
            return shared.set_run(blocked(session, run, last));
        }
        thread::sleep(RETRY);
    }
}

/// Becomes the controller of the live shim of `run`, folds its spool and
/// reconciles its pending rows, then follows its acknowledgements in the
/// background.
fn attach(shared: &Arc<Shared>, session: &str, run: &str, dir: &Path) -> Result<(), AttachError> {
    use AttachError::{Fatal, Retry};
    // The shim writes child.json before it binds its socket; until then the
    // session's socket, if any, belongs to another of its runs.
    let child: Option<ChildInfo> =
        session_dir::read_json(dir, CHILD).map_err(|e| Fatal(e.to_string()))?;
    let Some(child) = child else {
        return Err(Retry("the shim hasn't recorded its child yet".into()));
    };
    let socket = shared
        .paths
        .shim_socket_path(session)
        .map_err(|e| Fatal(e.to_string()))?;
    let stream = UnixStream::connect(&socket).map_err(|e| Retry(format!("cannot connect: {e}")))?;
    let io_err = |e: io::Error| Retry(e.to_string());
    stream
        .set_read_timeout(Some(HELLO_TIMEOUT))
        .map_err(io_err)?;
    stream
        .set_write_timeout(Some(HELLO_TIMEOUT))
        .map_err(io_err)?;
    let mut writer = stream.try_clone().map_err(io_err)?;
    let mut reader = BufReader::new(stream);
    let hello = Request::Hello {
        protocol: PROTOCOL,
        channel: shared.paths.channel.to_string(),
        epoch: shared.epoch,
        role: Role::Controller,
        frames: false,
        session_id: Some(session.to_owned()),
    };
    write_msg(&mut writer, &hello).map_err(|e| Retry(format!("cannot send Hello: {e}")))?;
    let child_pid = match read_msg::<Event>(&mut reader) {
        Ok(Some(Event::HelloAck {
            kind: ShimKind::Agent,
            child_pid,
            ..
        })) => child_pid,
        Ok(Some(Event::HelloAck { kind, .. })) => {
            return Err(Fatal(format!("expected an agent shim, got {kind:?}")));
        }
        Ok(Some(Event::Refused { reason, detail, .. })) => {
            return Err(Fatal(format!("shim refused Hello: {reason:?} {detail}")));
        }
        Ok(Some(event)) => return Err(Fatal(format!("expected HelloAck, got {event:?}"))),
        Ok(None) => return Err(Retry("shim closed the connection".into())),
        Err(e) => return Err(Retry(format!("no HelloAck: {e}"))),
    };
    // Shim sockets are per session: this may be another run's shim, still
    // finishing.
    if child.pid != child_pid {
        return Err(Retry(format!(
            "the session's shim runs child {child_pid}, this run's is {}",
            child.pid
        )));
    }
    reader.get_ref().set_read_timeout(None).map_err(io_err)?;

    let in_log = session_dir::scan_log::<InRecord>(&dir.join(IN_LOG))
        .map_err(|e| Fatal(format!("cannot read {IN_LOG}: {e}")))?;
    let out =
        read_or_empty(&dir.join(OUT)).map_err(|e| Fatal(format!("cannot read {OUT}: {e}")))?;
    let state = fold(&out, &in_log.records);

    let key = (session.to_owned(), run.to_owned());
    let mut send = Vec::new();
    {
        let db = shared.db();
        let rows = outbox::pending_for_run(&db, session, run).map_err(|e| Fatal(e.to_string()))?;
        let mut st = shared.state();
        for row in rows {
            match outbox::reconcile(state.evidence(row.req_id), Run::Alive) {
                Action::Mark(status) => {
                    outbox::resolve(&db, row.req_id, status).map_err(|e| Fatal(e.to_string()))?;
                }
                // The shim answers a `req_id` it has seen with its current
                // state, so an outcome acknowledged to an earlier chasmd is
                // reported again.
                Action::AwaitAck | Action::Resend => {
                    st.awaiting.insert(row.req_id);
                    send.push(row);
                }
            }
        }
        let conn = writer.try_clone().map_err(io_err)?;
        st.conns.insert(key.clone(), conn);
        st.runs
            .insert(key, status(session, run, RunState::Attached { child_pid }));
    }

    thread::spawn({
        let (shared, session, run, dir) = (
            shared.clone(),
            session.to_owned(),
            run.to_owned(),
            dir.to_owned(),
        );
        move || follow(&shared, &session, &run, &dir, reader)
    });
    for row in send {
        let write = Request::Write {
            req_id: row.req_id,
            bytes: row.payload,
        };
        // A frame may be cut off mid-way, so the connection is closed and
        // `follow` attaches again.
        if write_msg(&mut writer, &write).is_err() {
            let _ = writer.shutdown(std::net::Shutdown::Both);
            break;
        }
    }
    Ok(())
}

/// Applies a controller connection's acknowledgements until it closes,
/// then recovers the run again: as ended once the shim lets go of its
/// lock, or by attaching again if the shim lives on.
fn follow(shared: &Arc<Shared>, session: &str, run: &str, dir: &Path, mut reader: impl io::Read) {
    let key = (session.to_owned(), run.to_owned());
    let fenced = loop {
        match read_msg::<Event>(&mut reader) {
            Ok(Some(Event::WriteAck { req_id, state })) => match state {
                WriteState::Accepted => {}
                WriteState::Written => shared.settle(req_id, outbox::Status::Written),
                WriteState::Failed => shared.settle(req_id, outbox::Status::Failed),
            },
            // Another attach to the session's socket, possibly by this
            // chasmd for another of its runs.
            Ok(Some(Event::Refused {
                reason: Refusal::Fenced,
                ..
            })) => break true,
            // Not logged, and the child is gone: it can't be written now.
            Ok(Some(Event::Refused {
                reason: Refusal::ChildExited,
                req_id: Some(req_id),
                ..
            })) => shared.settle(req_id, outbox::Status::Uncertain),
            // Not logged, and never will be: `enqueue` keeps payloads within
            // the shim's limits, so this is a row no shim accepts.
            Ok(Some(Event::Refused {
                reason: Refusal::BadRequest,
                req_id: Some(req_id),
                ..
            })) => shared.settle(req_id, outbox::Status::Failed),
            Ok(Some(Event::Refused {
                reason,
                req_id,
                detail,
            })) => {
                let mut st = shared.state();
                if let Some(req_id) = req_id {
                    st.awaiting.remove(&req_id);
                }
                if let Some(status) = st.runs.get_mut(&key) {
                    status.detail = format!("shim refused {req_id:?}: {reason:?} {detail}");
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break false,
            Err(e) if !e.is_fatal() => {}
            Err(_) => break false,
        }
    };
    {
        let mut st = shared.state();
        if st.closing {
            return;
        }
        st.conns.remove(&key);
    }
    if !fenced {
        // A shim closes its controller connection when it exits, then keeps
        // its lock while clients read `Exited`.
        let deadline = Instant::now() + EXIT_TIMEOUT;
        while Instant::now() < deadline {
            match SessionLock::try_acquire(dir) {
                Ok(Some(lock)) => {
                    if shared.state().closing {
                        return;
                    }
                    return recover_dead(shared, session, run, dir, &lock);
                }
                Ok(None) => thread::sleep(RETRY * 2),
                Err(e) => {
                    return shared.set_run(blocked(session, run, format!("cannot lock: {e}")));
                }
            }
        }
    }
    recover_run(shared, session, run, dir, ATTACH_TIMEOUT);
}

/// Handles a run whose lock is free: decides how it ended, settles its
/// pending rows as dead and seals it. A run already recorded with nothing
/// pending is not read again.
fn recover_dead(shared: &Shared, session: &str, run: &str, dir: &Path, lock: &SessionLock) {
    let result = (|| -> Result<RunStatus, String> {
        fn err(name: &str) -> impl Fn(io::Error) -> String + '_ {
            move |e| format!("cannot read {name}: {e}")
        }
        let (ended, pending) = {
            let db = shared.db();
            let ended = seal::ended(&db, session, run).map_err(|e| e.to_string())?;
            let pending = outbox::pending_for_run(&db, session, run).map_err(|e| e.to_string())?;
            (ended, pending)
        };
        if let (Some(end), true) = (ended, pending.is_empty()) {
            return Ok(status(session, run, end.into()));
        }
        let in_log =
            session_dir::recover_log::<InRecord>(&dir.join(IN_LOG), lock).map_err(err(IN_LOG))?;
        let mut signaled = Vec::new();
        let end = match ended {
            Some(end) => end,
            None => {
                let child: Option<ChildInfo> =
                    session_dir::read_json(dir, CHILD).map_err(err(CHILD))?;
                let exit: Option<ExitInfo> =
                    session_dir::read_json(dir, EXIT).map_err(err(EXIT))?;
                match (child, exit) {
                    (None, _) => {
                        abandon(dir)?;
                        signaled = terminate_unrecorded(dir);
                        End::SpawnFailed
                    }
                    (Some(child), None) => {
                        let reason;
                        (reason, signaled) =
                            interrupt_once(shared.epoch, dir, lock, &child, &in_log.records)?;
                        End::Interrupted(reason)
                    }
                    (Some(_), Some(exit)) => End::Exited {
                        status: exit.status,
                        signal: exit.signal,
                    },
                }
            }
        };
        let liveness = match end {
            End::SpawnFailed => Run::NeverStarted,
            _ => Run::Dead,
        };
        let out = read_or_empty(&dir.join(OUT)).map_err(err(OUT))?;
        reconcile_dead(shared, session, run, &fold(&out, &in_log.records), liveness)?;
        if ended.is_none() {
            seal::record_end(&shared.db(), session, run, end, now_ms())
                .map_err(|e| format!("cannot record the run's end: {e}"))?;
        }
        Ok(RunStatus {
            signaled,
            ..status(session, run, end.into())
        })
    })();
    shared.set_run(result.unwrap_or_else(|e| blocked(session, run, e)));
}

impl From<End> for RunState {
    fn from(end: End) -> Self {
        match end {
            End::Exited { status, signal } => Self::Exited { status, signal },
            End::Interrupted(reason) => Self::Interrupted { reason },
            End::SpawnFailed => Self::SpawnFailed,
        }
    }
}

/// Settles every pending row of a run whose process is gone.
fn reconcile_dead(
    shared: &Shared,
    session: &str,
    run: &str,
    state: &ControlState,
    liveness: Run,
) -> Result<(), String> {
    let db = shared.db();
    let rows = outbox::pending_for_run(&db, session, run).map_err(|e| e.to_string())?;
    let mut st = shared.state();
    for row in rows {
        if let Action::Mark(status) = outbox::reconcile(state.evidence(row.req_id), liveness) {
            outbox::resolve(&db, row.req_id, status).map_err(|e| e.to_string())?;
            st.awaiting.remove(&row.req_id);
        }
    }
    Ok(())
}

/// Marks a run that never recorded a child so that no shim starts it
/// later: a shim checks for [`ABANDONED`] under the run's lock, which the
/// caller holds.
fn abandon(dir: &Path) -> Result<(), String> {
    fs::File::create(dir.join(ABANDONED))
        .and_then(|f| f.sync_all())
        .and_then(|()| fs::File::open(dir)?.sync_all())
        .map_err(|e| format!("cannot write {ABANDONED}: {e}"))
}

/// Ends what is left of a run whose shim died. Nothing is signaled unless
/// the run is from this boot. The child's group is signaled only if its
/// leader is still the process the shim started; other descendants are
/// found by their `CHASM_RUN_ID`.
fn interrupt(child: &ChildInfo) -> Result<(InterruptReason, Vec<i32>), String> {
    let boot = procs::boot_session_uuid().map_err(|e| format!("cannot read the boot UUID: {e}"))?;
    if child.boot_uuid != boot {
        return Ok((InterruptReason::HostRestart, Vec::new()));
    }
    let mut signaled = Vec::new();
    if signal_group(child) {
        signaled.push(child.pid);
    }
    if !child.run_id.is_empty() {
        let leftovers = procs::terminate_leftovers(&child.run_id, None, child.start_us, &boot)
            .map_err(|e| format!("cannot look for leftover processes: {e}"))?;
        signaled.extend(leftovers.into_iter().filter(|p| *p != child.pid));
    }
    Ok((InterruptReason::ShimCrash, signaled))
}

/// SIGTERMs the child's process group if its leader is alive with the pid,
/// group, owner and start time the shim recorded, so a reused pid or
/// group is never signaled.
fn signal_group(child: &ChildInfo) -> bool {
    if child.pid <= 1 || child.pgid != child.pid || child.start_us == 0 {
        return false;
    }
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    procs::proc_info(child.pid).is_some_and(|p| {
        p.uid == uid && !p.zombie && p.pgid == child.pgid && p.start_us == child.start_us
    })
        // SAFETY: no preconditions.
        && unsafe { libc::kill(-child.pgid, libc::SIGTERM) } == 0
}

/// A shim that died between spawning its child and writing `child.json`
/// leaves the child unrecorded. It still carries the run's `CHASM_RUN_ID`,
/// so processes with it that started after `intent.json` was written are
/// SIGTERMed, if that was on this boot. Processes whose environment macOS
/// withholds, such as platform binaries, can't be found this way.
fn terminate_unrecorded(dir: &Path) -> Vec<i32> {
    let Ok(Some(intent)) = session_dir::read_json::<Intent>(dir, INTENT) else {
        return Vec::new();
    };
    if intent.run_id.is_empty() {
        return Vec::new();
    }
    let written_us = fs::metadata(dir.join(INTENT))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_micros() as u64);
    let Ok(boot) = procs::boot_session_uuid() else {
        return Vec::new();
    };
    // A run from an earlier boot has no processes left; ones carrying its
    // ID now are another run's.
    if boot_time_us().is_none_or(|booted| written_us < booted) {
        return Vec::new();
    }
    // Allow for a coarse file timestamp.
    let not_before = written_us.saturating_sub(1_000_000);
    procs::terminate_leftovers(&intent.run_id, None, not_before, &boot).unwrap_or_default()
}

/// Ends what is left of a run whose shim died and appends `Interrupted`
/// to `life.log`, unless an earlier recovery already did: then its record
/// stands, even if the host has restarted since.
fn interrupt_once(
    epoch: u64,
    dir: &Path,
    lock: &SessionLock,
    child: &ChildInfo,
    in_log: &[InRecord],
) -> Result<(InterruptReason, Vec<i32>), String> {
    let path = dir.join(LIFE_LOG);
    let life = session_dir::recover_log::<LifeRecord>(&path, lock)
        .map_err(|e| format!("cannot read {LIFE_LOG}: {e}"))?;
    if let Some(LifeRecord::Interrupted {
        reason, signaled, ..
    }) = life.records.first()
    {
        return Ok((*reason, signaled.clone()));
    }
    let (reason, signaled) = interrupt(child)?;
    let idx = session_dir::recover_log::<IdxRecord>(&dir.join(OUT_IDX), lock)
        .map_err(|e| format!("cannot read {OUT_IDX}: {e}"))?;
    let obs_seq = in_log
        .iter()
        .map(|r| match r {
            InRecord::Accepted { obs_seq, .. }
            | InRecord::Written { obs_seq, .. }
            | InRecord::Failed { obs_seq, .. } => *obs_seq,
        })
        .chain(idx.records.iter().map(|r| r.obs_seq))
        .chain(life.records.iter().map(LifeRecord::obs_seq))
        .max()
        .unwrap_or(0)
        + 1;
    let record = LifeRecord::Interrupted {
        reason,
        epoch,
        obs_seq,
        wall_ms: now_ms() as u64,
        signaled: signaled.clone(),
    };
    let frame = encode_msg(&record).map_err(|e| e.to_string())?;
    let mut file = session_dir::open_append(&path).map_err(|e| e.to_string())?;
    file.write_all(&frame)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot append to {LIFE_LOG}: {e}"))?;
    Ok((reason, signaled))
}

/// When this boot started, in microseconds since the epoch.
fn boot_time_us() -> Option<u64> {
    let mut tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut len = std::mem::size_of::<libc::timeval>();
    // SAFETY: `tv` and `len` describe a writable buffer of `len` bytes.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&raw mut tv).cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && tv.tv_sec > 0).then(|| tv.tv_sec as u64 * 1_000_000 + tv.tv_usec as u64)
}

fn read_or_empty(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        result => result,
    }
}

impl Shared {
    fn set_run(&self, status: RunStatus) {
        let key = (status.session_id.clone(), status.run_id.clone());
        self.state().runs.insert(key, status);
    }

    /// Records a `WriteAck`'s outcome for a pending row.
    fn settle(&self, req_id: u128, status: outbox::Status) {
        let db = self.db();
        let _ = outbox::resolve(&db, req_id, status);
        self.state().awaiting.remove(&req_id);
    }
}
