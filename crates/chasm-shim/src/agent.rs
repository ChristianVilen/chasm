//! `chasm-shim --agent <session-dir>`: runs an agent CLI on pipes, spools its
//! output, and serves the spool and the child's stdin over a Unix socket.
//!
//! The shim outlives chasmd and the UI. It never stops reading the child's
//! output, attached or not, and it logs every `Write` to `in.log` before
//! the child sees it, so a restarted chasmd can tell what reached the child
//! (see [`crate::session_dir`] for the files).
//!
//! # Threads
//!
//! - main: startup, then waits for the child and shuts down;
//! - stdout and stderr drains: append to `out.bin` and `err.bin`;
//! - flusher: syncs the spool at most once a second;
//! - stdin writer: writes accepted `Write`s to the child in order;
//! - acceptor, plus a reader and a writer per connection.
//!
//! Connection writers read `Data` back from `out.bin` at their own cursor,
//! so a slow client never holds up the drain and replay from an offset runs
//! straight into live output.
//!
//! Locks are taken in the order `in_log`, `spool`, `state`. Holding
//! `in_log` serializes the write path with controller takeover and with the
//! child's exit: once a new controller has its `HelloAck`, or `exit.json` is
//! being written, no earlier `Write` can still be on its way into `in.log`.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_shim_protocol::{
    Event, MAX_FRAME_LEN, PROTOCOL, Refusal, Request, Role, ShimKind, WriteState, encode_msg,
    read_msg, write_msg,
};

use crate::procs;
use crate::session_dir::{
    self, CHILD, ChildInfo, ERR, EXIT, ExitInfo, IN_LOG, INTENT, IdxRecord, InRecord, Intent, OUT,
    OUT_IDX, RUN_ID_ENV, SHIM_LOG, SessionLock,
};

const BUILD_ID: &str = env!("CARGO_PKG_VERSION");
const CHUNK: usize = 64 * 1024;
/// Largest `Write` payload, leaving room in its `in.log` frame for the
/// record's other fields.
const MAX_WRITE: usize = MAX_FRAME_LEN as usize - 4096;
/// Stdout lines starting with this are `result` frames, which end a turn.
/// Claude writes `type` first in every frame.
const RESULT_PREFIX: &[u8] = br#"{"type":"result""#;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
/// How long, after the child exits, to wait for output still in the pipes,
/// which a leftover descendant may hold open.
const DRAIN_GRACE: Duration = Duration::from_secs(5);
/// How long to let attached clients receive the last output and `Exited`.
const CLIENT_GRACE: Duration = Duration::from_secs(2);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Writes a line to the shim's stderr, which is `shim.log` once the session
/// lock is held. Unlike `eprintln!`, never panics.
macro_rules! log {
    ($($arg:tt)*) => {{
        let _ = writeln!(io::stderr(), "chasm-shim: {}", format_args!($($arg)*));
    }};
}

/// Runs the shim for the session in `dir` until its child has exited and
/// `exit.json` is written.
pub fn run(dir: &Path) -> Result<(), String> {
    detach()?;
    let lock = SessionLock::try_acquire(dir)
        .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?
        .ok_or_else(|| format!("another shim holds the lock in {}", dir.display()))?;
    redirect_stdio(dir)?;
    let intent: Intent = session_dir::read_json(dir, INTENT)
        .map_err(|e| format!("cannot read {INTENT}: {e}"))?
        .ok_or_else(|| format!("{} has no {INTENT}", dir.display()))?;
    let files = SpoolFiles::open(dir)?;
    let channel = Channel::parse(&intent.channel).map_err(|e| e.to_string())?;
    // Only the runtime directory is used, which doesn't depend on the home.
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    // SAFETY: no preconditions.
    let paths = ChannelPaths::new(channel, &home, unsafe { libc::geteuid() });
    let socket_path = paths
        .shim_socket_path(&intent.session_id)
        .map_err(|e| e.to_string())?;
    let boot_uuid =
        procs::boot_session_uuid().map_err(|e| format!("cannot read the boot UUID: {e}"))?;

    let (mut child, info) = spawn(&intent, boot_uuid)?;
    let listener = match session_dir::write_json_atomic(dir, CHILD, &info)
        .map_err(|e| format!("cannot write {CHILD}: {e}"))
        .and_then(|()| bind(&paths, &socket_path))
    {
        Ok(listener) => listener,
        Err(e) => {
            // SAFETY: no preconditions; the group is the child's own.
            unsafe { libc::kill(-info.pgid, libc::SIGKILL) };
            let _ = child.wait();
            return Err(e);
        }
    };
    let socket_id = fs::metadata(&socket_path).map(|m| (m.dev(), m.ino())).ok();
    let child_pid = info.pid;

    let (stdin_tx, stdin_rx) = mpsc::channel();
    let shim = Arc::new(Shim {
        dir: dir.to_owned(),
        intent,
        info,
        out_file: files.out_read,
        idx_file: files.idx_sync,
        err_file: files.err_sync,
        spool: Mutex::new(files.spool),
        in_log: Mutex::new(files.in_log),
        state: Mutex::new(State::default()),
        changed: Condvar::new(),
        stdin_tx: Mutex::new(Some(stdin_tx)),
    });

    let (done_tx, done_rx) = mpsc::channel();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    for task in [
        Box::new({
            let shim = shim.clone();
            move || shim.drain(stdout, Stream::Out)
        }) as Box<dyn FnOnce() + Send>,
        Box::new({
            let shim = shim.clone();
            move || shim.drain(stderr, Stream::Err)
        }),
        Box::new({
            let shim = shim.clone();
            move || shim.write_stdin(stdin, stdin_rx)
        }),
    ] {
        let done_tx = done_tx.clone();
        thread::spawn(move || {
            task();
            let _ = done_tx.send(());
        });
    }
    thread::spawn({
        let shim = shim.clone();
        move || shim.flush_periodically()
    });
    thread::spawn({
        let shim = shim.clone();
        move || shim.accept(listener)
    });

    // Wait without reaping, so `Signal` can't reach a reused group: it
    // checks `child_exited`, which is set before the child is reaped.
    wait_exited(child_pid).map_err(|e| format!("cannot wait for the child: {e}"))?;
    shim.child_exited();
    let status = child
        .wait()
        .map_err(|e| format!("cannot reap the child: {e}"))?;
    shim.finish(status, done_rx)?;
    if socket_id.is_some()
        && fs::metadata(&socket_path).is_ok_and(|m| Some((m.dev(), m.ino())) == socket_id)
    {
        let _ = fs::remove_file(&socket_path);
    }
    drop(lock);
    Ok(())
}

/// Leaves the launcher's session and process group, so the shim survives
/// its parent's group being signaled. Ignores SIGHUP and SIGPIPE and closes
/// inherited descriptors, so neither the shim nor the child keeps the
/// launcher's pipes or sockets open.
fn detach() -> Result<(), String> {
    // SAFETY: setting dispositions to SIG_IGN has no preconditions.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    // SAFETY: no preconditions.
    if unsafe { libc::setsid() } == -1 {
        let err = io::Error::last_os_error();
        // SAFETY: no preconditions.
        let leader = unsafe { libc::getsid(0) == libc::getpid() };
        if !leader {
            return Err(format!("setsid failed: {err}"));
        }
    }
    // SAFETY: no preconditions.
    let max = unsafe { libc::getdtablesize() }.clamp(3, 65536);
    for fd in 3..max {
        // SAFETY: nothing in this process has opened a descriptor above 2
        // yet; closing a closed one fails with EBADF.
        unsafe { libc::close(fd) };
    }
    Ok(())
}

/// Points stdin and stdout at `/dev/null` and stderr at `shim.log`, so the
/// shim doesn't depend on descriptors its launcher may close.
fn redirect_stdio(dir: &Path) -> Result<(), String> {
    let log = session_dir::open_append(&dir.join(SHIM_LOG))
        .map_err(|e| format!("cannot open {SHIM_LOG}: {e}"))?;
    let null = File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
        .map_err(|e| format!("cannot open /dev/null: {e}"))?;
    for (from, to) in [(&null, 0), (&null, 1), (&log, 2)] {
        // SAFETY: both descriptors are open.
        if unsafe { libc::dup2(from.as_raw_fd(), to) } == -1 {
            return Err(format!("dup2: {}", io::Error::last_os_error()));
        }
    }
    Ok(())
}

fn spawn(intent: &Intent, boot_uuid: String) -> Result<(Child, ChildInfo), String> {
    let (program, args) = intent
        .argv
        .split_first()
        .ok_or_else(|| format!("{INTENT} has an empty argv"))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(&intent.env)
        .env(RUN_ID_ENV, &intent.run_id)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &intent.cwd {
        command.current_dir(cwd);
    }
    // SAFETY: `signal` is async-signal-safe. Ignored signals stay ignored
    // across exec; the child and its descendants get the defaults back.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            Ok(())
        });
    }
    let spawned_after = now_us();
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    let pid = child.id() as i32;
    let start_us = procs::proc_info(pid).map_or(spawned_after, |p| p.start_us);
    let info = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid,
        start_us,
        run_id: intent.run_id.clone(),
    };
    Ok((child, info))
}

/// Binds the shim's socket, replacing a stale socket file but refusing to
/// take the path from a shim that still answers on it.
fn bind(paths: &ChannelPaths, path: &Path) -> Result<UnixListener, String> {
    paths
        .ensure_shim_socket_dir()
        .map_err(|e| format!("cannot create the socket directory: {e}"))?;
    if UnixStream::connect(path).is_ok() {
        return Err(format!("another shim is serving {}", path.display()));
    }
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove stale {}: {e}", path.display())),
    }
    UnixListener::bind(path).map_err(|e| format!("cannot bind {}: {e}", path.display()))
}

/// Blocks until `pid` has exited, leaving it unreaped.
fn wait_exited(pid: i32) -> io::Result<()> {
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: `info` is valid for writes.
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// The session's files, opened before the child starts so nothing fallible
/// is left between spawning it and serving it.
struct SpoolFiles {
    spool: Spool,
    in_log: InLog,
    /// Handles for reading `out.bin` and syncing the spool without the
    /// spool lock.
    out_read: File,
    idx_sync: File,
    err_sync: File,
}

impl SpoolFiles {
    /// Opens the files of a fresh session. A directory whose child already
    /// ran belongs to recovery, not to a new shim.
    fn open(dir: &Path) -> Result<Self, String> {
        for name in [CHILD, EXIT] {
            if dir.join(name).exists() {
                return Err(format!(
                    "{} already has {name}; a session directory runs once",
                    dir.display()
                ));
            }
        }
        let open = |name: &str| -> Result<File, String> {
            let file = session_dir::open_append(&dir.join(name))
                .map_err(|e| format!("cannot open {name}: {e}"))?;
            match file.metadata() {
                Ok(m) if m.len() == 0 => Ok(file),
                Ok(_) => Err(format!("{name} is not empty in a session that never ran")),
                Err(e) => Err(format!("cannot stat {name}: {e}")),
            }
        };
        let clone = |file: &File| file.try_clone().map_err(|e| e.to_string());
        let (out, err, idx, in_log) = (open(OUT)?, open(ERR)?, open(OUT_IDX)?, open(IN_LOG)?);
        Ok(Self {
            out_read: clone(&out)?,
            idx_sync: clone(&idx)?,
            err_sync: clone(&err)?,
            spool: Spool {
                out,
                err,
                idx,
                out_end: 0,
                idx_len: 0,
                line_head: Vec::with_capacity(RESULT_PREFIX.len()),
                obs_seq: 0,
                dirty: false,
                broken: false,
                closed: false,
            },
            in_log: InLog {
                file: in_log,
                len: 0,
                states: HashMap::new(),
            },
        })
    }
}

struct Shim {
    dir: PathBuf,
    intent: Intent,
    info: ChildInfo,
    out_file: File,
    idx_file: File,
    err_file: File,
    spool: Mutex<Spool>,
    in_log: Mutex<InLog>,
    state: Mutex<State>,
    /// Signaled on every change to `state` a connection writer or `finish`
    /// may wait on.
    changed: Condvar,
    /// `None` once the child has exited.
    stdin_tx: Mutex<Option<Sender<StdinWrite>>>,
}

/// An accepted write for the stdin writer: its `req_id` and payload.
type StdinWrite = (u128, Vec<u8>);

/// The output files. `out_end` here leads `State::out_end`: bytes are
/// written here first, then published.
struct Spool {
    out: File,
    err: File,
    idx: File,
    out_end: u64,
    idx_len: u64,
    /// The first bytes of the stdout line in progress, to spot `result`.
    line_head: Vec<u8>,
    /// Last observation number handed out, shared by `out.idx` and `in.log`.
    obs_seq: u64,
    dirty: bool,
    /// `out.bin` or `out.idx` failed to take a write. Later stdout is read
    /// and dropped, so the child never blocks on a full pipe.
    broken: bool,
    /// Set at shutdown; output read after it is dropped.
    closed: bool,
}

impl Spool {
    fn next_obs(&mut self) -> u64 {
        self.obs_seq += 1;
        self.obs_seq
    }

    /// Appends stdout bytes and an index record per completed line. Returns
    /// whether a `result` line completed, which calls for a sync. On a
    /// failed write, cuts both files back to their last complete state.
    fn append_out(&mut self, bytes: &[u8]) -> bool {
        if self.broken {
            return false;
        }
        let (wall_ms, mono_ns) = (now_us() / 1000, mono_ns());
        let mut idx = Vec::new();
        let mut result = false;
        let mut line_head = std::mem::take(&mut self.line_head);
        let mut obs_seq = self.obs_seq;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                result |= line_head == RESULT_PREFIX;
                line_head.clear();
                obs_seq += 1;
                let record = IdxRecord {
                    out_offset: self.out_end + i as u64 + 1,
                    wall_ms,
                    mono_ns,
                    obs_seq,
                };
                idx.extend(encode_msg(&record).expect("index records encode"));
            } else if line_head.len() < RESULT_PREFIX.len() {
                line_head.push(b);
            }
        }
        let written = self
            .out
            .write_all(bytes)
            .and_then(|()| self.idx.write_all(&idx));
        if let Err(e) = written {
            log!("cannot append stdout, dropping further output: {e}");
            let _ = self.out.set_len(self.out_end);
            let _ = self.idx.set_len(self.idx_len);
            self.broken = true;
            return false;
        }
        self.line_head = line_head;
        self.obs_seq = obs_seq;
        self.out_end += bytes.len() as u64;
        self.idx_len += idx.len() as u64;
        self.dirty = true;
        result
    }

    fn append_err(&mut self, bytes: &[u8]) {
        if let Err(e) = self.err.write_all(bytes) {
            log!("cannot append to {ERR}: {e}");
        }
        self.dirty = true;
    }
}

struct InLog {
    file: File,
    len: u64,
    /// The latest known state of every `req_id`, including outcomes whose
    /// record couldn't be written.
    states: HashMap<u128, WriteState>,
}

impl InLog {
    /// Appends and syncs one record. On failure, cuts the file back so a
    /// partial record can't be followed by later ones.
    fn append(&mut self, record: &InRecord) -> io::Result<()> {
        let frame = encode_msg(record).map_err(io::Error::other)?;
        let result = self
            .file
            .write_all(&frame)
            .and_then(|()| self.file.sync_data());
        match result {
            Ok(()) => {
                self.len += frame.len() as u64;
                Ok(())
            }
            Err(e) => {
                let _ = self.file.set_len(self.len);
                Err(e)
            }
        }
    }
}

#[derive(Default)]
struct State {
    /// Published length of `out.bin`.
    out_end: u64,
    child_exited: bool,
    exit: Option<ExitInfo>,
    /// Highest controller epoch accepted.
    epoch: u64,
    controller: Option<u64>,
    conns: HashMap<u64, Conn>,
    next_conn: u64,
}

struct Conn {
    /// Events for the connection's writer, sent before any `Data`.
    events: VecDeque<Event>,
    /// Next `out.bin` offset to send, once the client has attached.
    cursor: Option<u64>,
    /// Bumped by every `Attach`, so a chunk read for an earlier one doesn't
    /// move the new cursor.
    attach_gen: u64,
    /// Send what is queued, then close. Nothing more is queued.
    closing: bool,
    exit_sent: bool,
}

#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

fn refused(reason: Refusal, req_id: Option<u128>, detail: impl Into<String>) -> Event {
    Event::Refused {
        reason,
        req_id,
        detail: detail.into(),
    }
}

impl Shim {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Syncs `out.bin` before `out.idx`, outside the spool lock.
    fn sync_spool(&self) {
        for (name, file) in [
            (OUT, &self.out_file),
            (OUT_IDX, &self.idx_file),
            (ERR, &self.err_file),
        ] {
            if let Err(e) = file.sync_data() {
                log!("cannot sync {name}: {e}");
            }
        }
    }

    fn drain(&self, mut pipe: impl Read, stream: Stream) {
        let mut buf = vec![0; CHUNK];
        loop {
            let n = match pipe.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    log!("cannot read the child's output: {e}");
                    return;
                }
            };
            let mut spool = self.spool.lock().unwrap();
            if spool.closed {
                return;
            }
            match stream {
                Stream::Err => spool.append_err(&buf[..n]),
                Stream::Out => {
                    let result = spool.append_out(&buf[..n]);
                    let end = spool.out_end;
                    if result {
                        spool.dirty = false;
                    }
                    drop(spool);
                    if result {
                        self.sync_spool();
                    }
                    self.state().out_end = end;
                    self.changed.notify_all();
                }
            }
        }
    }

    fn flush_periodically(&self) {
        loop {
            thread::sleep(FLUSH_INTERVAL);
            let mut spool = self.spool.lock().unwrap();
            if spool.closed {
                return;
            }
            let dirty = std::mem::take(&mut spool.dirty);
            drop(spool);
            if dirty {
                self.sync_spool();
            }
        }
    }

    /// Writes accepted payloads to the child in order and logs the outcome.
    fn write_stdin(&self, mut stdin: ChildStdin, rx: mpsc::Receiver<StdinWrite>) {
        for (req_id, bytes) in rx {
            let written = stdin.write_all(&bytes).is_ok();
            let mut log = self.in_log.lock().unwrap();
            let obs_seq = self.spool.lock().unwrap().next_obs();
            let (record, state) = if written {
                (InRecord::Written { req_id, obs_seq }, WriteState::Written)
            } else {
                (InRecord::Failed { req_id, obs_seq }, WriteState::Failed)
            };
            if let Err(e) = log.append(&record) {
                log!("cannot log write {req_id:#x} as {state:?}: {e}");
            }
            log.states.insert(req_id, state);
            let mut st = self.state();
            if let Some(id) = st.controller {
                queue(&mut st, id, Event::WriteAck { req_id, state });
                self.changed.notify_all();
            }
        }
    }

    fn accept(self: Arc<Self>, listener: UnixListener) {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let shim = self.clone();
                    thread::spawn(move || shim.serve(stream));
                }
                Err(e) => {
                    log!("accept failed: {e}");
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    /// Reads one connection's requests until it closes or is fenced.
    fn serve(self: Arc<Self>, stream: UnixStream) {
        let Ok(write_half) = stream.try_clone() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
        let mut reader = BufReader::new(stream);
        let first = read_msg(&mut reader);
        let _ = reader.get_ref().set_read_timeout(None);
        let (id, role) = match self.hello(first) {
            Ok(accepted) => accepted,
            Err(refusal) => {
                let mut stream = write_half;
                let _ = stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT));
                let _ = write_msg(&mut stream, &refusal);
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
        };
        thread::spawn({
            let shim = self.clone();
            move || shim.send_events(id, write_half)
        });
        loop {
            let request = match read_msg::<Request>(&mut reader) {
                Ok(Some(request)) => request,
                Ok(None) => break,
                Err(e) if !e.is_fatal() => {
                    self.reply(id, refused(Refusal::BadRequest, None, e.to_string()));
                    continue;
                }
                Err(_) => break,
            };
            self.handle(id, role, request);
        }
        let mut st = self.state();
        if st.controller == Some(id) {
            st.controller = None;
        }
        if let Some(conn) = st.conns.get_mut(&id) {
            conn.closing = true;
        }
        self.changed.notify_all();
    }

    /// Checks a connection's first message and registers it. A controller
    /// with an epoch at least the highest seen takes over from the current
    /// one, which is sent `Fenced` and closed. An equal epoch is accepted so
    /// the same chasmd can reconnect; chasmd raises its epoch on every start.
    fn hello(
        &self,
        first: Result<Option<Request>, chasm_shim_protocol::Error>,
    ) -> Result<(u64, Role), Event> {
        let Ok(Some(Request::Hello {
            protocol,
            channel,
            epoch,
            role,
            session_id,
            ..
        })) = first
        else {
            return Err(refused(Refusal::BadRequest, None, "expected Hello"));
        };
        if protocol < 1 {
            return Err(refused(
                Refusal::UnsupportedProtocol,
                None,
                format!("shim speaks protocol {PROTOCOL}"),
            ));
        }
        if channel != self.intent.channel {
            return Err(refused(
                Refusal::WrongChannel,
                None,
                format!("shim channel is {}", self.intent.channel),
            ));
        }
        if session_id.is_some_and(|s| s != self.intent.session_id) {
            return Err(refused(
                Refusal::WrongSession,
                None,
                format!("shim session is {}", self.intent.session_id),
            ));
        }
        // Wait out any write the previous controller has in progress.
        let _log = (role == Role::Controller).then(|| self.in_log.lock().unwrap());
        let mut st = self.state();
        if role == Role::Controller {
            if epoch < st.epoch {
                return Err(refused(
                    Refusal::StaleEpoch,
                    None,
                    format!("epoch {epoch} is below {}", st.epoch),
                ));
            }
            if let Some(old) = st.controller.take() {
                let fenced = refused(Refusal::Fenced, None, format!("epoch {epoch} took over"));
                queue(&mut st, old, fenced);
                if let Some(conn) = st.conns.get_mut(&old) {
                    conn.closing = true;
                }
            }
            st.epoch = epoch;
        }
        st.next_conn += 1;
        let id = st.next_conn;
        if role == Role::Controller {
            st.controller = Some(id);
        }
        let ack = Event::HelloAck {
            protocol: PROTOCOL,
            kind: ShimKind::Agent,
            build_id: BUILD_ID.into(),
            child_pid: self.info.pid,
            pgid: self.info.pgid,
            out_start: 0,
            out_end: st.out_end,
            session_id: Some(self.intent.session_id.clone()),
        };
        st.conns.insert(
            id,
            Conn {
                events: VecDeque::from([ack]),
                cursor: None,
                attach_gen: 0,
                closing: false,
                exit_sent: false,
            },
        );
        self.changed.notify_all();
        Ok((id, role))
    }

    fn reply(&self, id: u64, event: Event) {
        queue(&mut self.state(), id, event);
        self.changed.notify_all();
    }

    fn handle(&self, id: u64, role: Role, request: Request) {
        match request {
            Request::Hello { .. } => {
                self.reply(id, refused(Refusal::BadRequest, None, "already said Hello"));
            }
            Request::Attach { from_offset } => {
                let mut st = self.state();
                let out_end = st.out_end;
                if from_offset > out_end {
                    let detail = format!("offset {from_offset} is past the end, {out_end}");
                    queue(&mut st, id, refused(Refusal::BadRequest, None, detail));
                } else if let Some(conn) = st.conns.get_mut(&id)
                    && !conn.closing
                {
                    conn.cursor = Some(from_offset);
                    conn.attach_gen += 1;
                }
                drop(st);
                self.changed.notify_all();
            }
            Request::Write { req_id, bytes } => {
                if role != Role::Controller {
                    let event =
                        refused(Refusal::NotController, Some(req_id), "viewers can't write");
                    self.reply(id, event);
                } else {
                    self.write(id, req_id, bytes);
                }
            }
            Request::Signal { sig } => {
                let st = self.state();
                let refusal = if st.controller != Some(id) {
                    Some(Refusal::NotController)
                } else if st.child_exited {
                    Some(Refusal::ChildExited)
                } else {
                    // SAFETY: no preconditions. `child_exited` is set before
                    // the child is reaped, so its group still exists.
                    unsafe { libc::kill(-self.info.pgid, sig) };
                    None
                };
                drop(st);
                if let Some(reason) = refusal {
                    self.reply(id, refused(reason, None, format!("signal {sig} not sent")));
                }
            }
            Request::Ack { .. } => {}
            Request::Input(_) | Request::Resize { .. } | Request::GetRows { .. } => {
                let event = refused(Refusal::Unsupported, None, "agent shims have no terminal");
                self.reply(id, event);
            }
        }
    }

    /// The `Write` path: deduplicate by `req_id`, log `Accepted` durably,
    /// then hand the bytes to the stdin writer. Acknowledgements are queued
    /// under the `in.log` lock so `Accepted` precedes `Written`.
    fn write(&self, id: u64, req_id: u128, bytes: Vec<u8>) {
        let mut log = self.in_log.lock().unwrap();
        let mut st = self.state();
        let refusal = if st.controller != Some(id) {
            refused(
                Refusal::NotController,
                Some(req_id),
                "fenced by a newer controller",
            )
        } else if let Some(&state) = log.states.get(&req_id) {
            Event::WriteAck { req_id, state }
        } else if st.child_exited {
            refused(Refusal::ChildExited, Some(req_id), "")
        } else if bytes.len() > MAX_WRITE {
            refused(
                Refusal::BadRequest,
                Some(req_id),
                format!("{} bytes is over the {MAX_WRITE}-byte limit", bytes.len()),
            )
        } else {
            let epoch = st.epoch;
            drop(st);
            let event = self.accept_write(&mut log, epoch, req_id, bytes);
            self.reply(id, event);
            return;
        };
        queue(&mut st, id, refusal);
        drop(st);
        self.changed.notify_all();
    }

    /// Logs a write as accepted and queues it for the child. The caller
    /// holds the `in.log` lock and has checked that the child is running,
    /// which `child_exited` can't change without that lock.
    fn accept_write(&self, log: &mut InLog, epoch: u64, req_id: u128, bytes: Vec<u8>) -> Event {
        let (out_offset, obs_seq) = {
            let mut spool = self.spool.lock().unwrap();
            (spool.out_end, spool.next_obs())
        };
        let record = InRecord::Accepted {
            req_id,
            epoch,
            out_offset,
            obs_seq,
            wall_ms: now_us() / 1000,
            payload: bytes,
        };
        // The output the sender could have seen must outlive the record.
        if let Err(e) = self.out_file.sync_data().and_then(|()| log.append(&record)) {
            let detail = format!("cannot log the write: {e}");
            return refused(Refusal::Unavailable, Some(req_id), detail);
        }
        log.states.insert(req_id, WriteState::Accepted);
        let InRecord::Accepted { payload, .. } = record else {
            unreachable!()
        };
        let tx = self.stdin_tx.lock().unwrap();
        let tx = tx.as_ref().expect("stdin is open while the child runs");
        tx.send((req_id, payload))
            .expect("the stdin writer runs until stdin_tx is dropped");
        Event::WriteAck {
            req_id,
            state: WriteState::Accepted,
        }
    }

    /// Sends a connection's queued events, then `out.bin` from its cursor,
    /// then `Exited`, until it closes.
    fn send_events(&self, id: u64, mut stream: UnixStream) {
        enum Next {
            Event(Event),
            Exited(Event),
            Data {
                offset: u64,
                len: usize,
                generation: u64,
            },
            Close,
        }
        let _ = stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT));
        let mut buf = vec![0; CHUNK];
        loop {
            let next = {
                let mut st = self.state();
                loop {
                    let (out_end, exit) = (st.out_end, st.exit.clone());
                    let Some(conn) = st.conns.get_mut(&id) else {
                        break Next::Close;
                    };
                    if let Some(event) = conn.events.pop_front() {
                        break Next::Event(event);
                    }
                    if conn.closing {
                        break Next::Close;
                    }
                    if let Some(offset) = conn.cursor
                        && offset < out_end
                    {
                        break Next::Data {
                            offset,
                            len: (out_end - offset).min(CHUNK as u64) as usize,
                            generation: conn.attach_gen,
                        };
                    }
                    if let Some(exit) = exit
                        && !conn.exit_sent
                        && conn.cursor.is_none_or(|c| c >= exit.final_offset)
                    {
                        break Next::Exited(Event::Exited {
                            status: exit.status,
                            signal: exit.signal,
                            final_offset: exit.final_offset,
                        });
                    }
                    st = self.changed.wait(st).unwrap();
                }
            };
            let sent = match next {
                Next::Close => break,
                Next::Event(event) => write_msg(&mut stream, &event).is_ok(),
                Next::Exited(event) => {
                    let sent = write_msg(&mut stream, &event).is_ok();
                    if sent && let Some(conn) = self.state().conns.get_mut(&id) {
                        conn.exit_sent = true;
                    }
                    self.changed.notify_all();
                    sent
                }
                Next::Data {
                    offset,
                    len,
                    generation,
                } => {
                    let bytes = &mut buf[..len];
                    let sent = self.out_file.read_exact_at(bytes, offset).is_ok()
                        && write_msg(
                            &mut stream,
                            &Event::Data {
                                offset,
                                bytes: bytes.to_vec(),
                            },
                        )
                        .is_ok();
                    if sent
                        && let Some(conn) = self.state().conns.get_mut(&id)
                        && conn.attach_gen == generation
                    {
                        conn.cursor = Some(offset + len as u64);
                    }
                    sent
                }
            };
            if !sent {
                break;
            }
        }
        let mut st = self.state();
        st.conns.remove(&id);
        if st.controller == Some(id) {
            st.controller = None;
        }
        drop(st);
        self.changed.notify_all();
        let _ = stream.shutdown(Shutdown::Both);
    }

    /// Stops new writes and signals once the child has exited. Taking the
    /// `in.log` lock waits out a write in progress, so every accepted write
    /// is queued before the stdin writer is told to finish.
    fn child_exited(&self) {
        let _log = self.in_log.lock().unwrap();
        self.state().child_exited = true;
        self.stdin_tx.lock().unwrap().take();
    }

    /// After the child is reaped: ends leftover descendants, collects the
    /// rest of its output, writes `exit.json` and lets clients see `Exited`.
    fn finish(
        &self,
        status: std::process::ExitStatus,
        done: mpsc::Receiver<()>,
    ) -> Result<(), String> {
        // Leftovers may hold the output pipes open, so end them before
        // waiting for the drains.
        let info = &self.info;
        // SAFETY: no preconditions. The shim leads its session.
        let session = unsafe { libc::getsid(0) };
        match procs::terminate_leftovers(
            &info.run_id,
            Some(session),
            info.start_us,
            &info.boot_uuid,
        ) {
            Ok(pids) if !pids.is_empty() => log!("sent SIGTERM to leftovers {pids:?}"),
            Ok(_) => {}
            Err(e) => log!("cannot look for leftover processes: {e}"),
        }
        let deadline = Instant::now() + DRAIN_GRACE;
        for _ in 0..3 {
            let left = deadline.saturating_duration_since(Instant::now());
            if done.recv_timeout(left).is_err() {
                log!("output or input still open after the child exited; closing the spool");
                break;
            }
        }
        let final_offset = {
            let mut spool = self.spool.lock().unwrap();
            spool.closed = true;
            spool.out_end
        };
        self.sync_spool();
        let exit = ExitInfo {
            status: status.code(),
            signal: status.signal(),
            final_offset,
        };
        session_dir::write_json_atomic(&self.dir, EXIT, &exit)
            .map_err(|e| format!("cannot write {EXIT}: {e}"))?;
        let mut st = self.state();
        st.out_end = final_offset;
        st.exit = Some(exit);
        self.changed.notify_all();
        let deadline = Instant::now() + CLIENT_GRACE;
        while st.conns.values().any(|c| !c.exit_sent && !c.closing) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
        Ok(())
    }
}

/// Queues `event` for connection `id`, unless it is closing: a fenced
/// connection gets nothing after `Fenced`.
fn queue(st: &mut State, id: u64, event: Event) {
    if let Some(conn) = st.conns.get_mut(&id)
        && !conn.closing
    {
        conn.events.push_back(event);
    }
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

fn mono_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}
