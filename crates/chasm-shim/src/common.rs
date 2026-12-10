//! Startup, socket and connection handling shared by both shim modes.
//!
//! Each mode supplies a [`Service`]: how it admits a connection, handles a
//! request and streams events back. Everything else about a connection,
//! the `Hello` checks and controller fencing ([`Roles`]) included, lives
//! here so the two modes can't drift apart.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_shim_protocol::{
    Event, Features, Gated, PROTOCOL, Refusal, Request, Role, ShimKind, read_msg, write_msg,
};

use chasm_run::procs;
use chasm_run::sample;
use chasm_run::session_dir::{
    self, ABANDONED, CHILD, ChildInfo, EXIT, INTENT, Intent, SHIM_LOG, SessionLock,
};

/// Writes a line to the shim's stderr, which is `shim.log` once the session
/// lock is held. Unlike `eprintln!`, never panics.
macro_rules! log {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "chasm-shim: {}", format_args!($($arg)*));
    }};
}

pub(crate) use chasm_build::BUILD_ID;
/// How long, after the child exits, to wait for output it may still have
/// in flight, which a leftover descendant may hold open.
pub(crate) const DRAIN_GRACE: Duration = Duration::from_secs(5);
/// How long to let attached clients receive the last output and `Exited`.
pub(crate) const CLIENT_GRACE: Duration = Duration::from_secs(2);
/// How long leftovers of an agent get to end after SIGTERM, within
/// [`DRAIN_GRACE`].
const LEFTOVER_GRACE: Duration = Duration::from_secs(1);
const LEFTOVER_POLL: Duration = Duration::from_millis(50);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most events a connection may have waiting; a client that falls this far
/// behind is disconnected rather than buffered for.
pub(crate) const MAX_EVENTS: usize = 4096;

/// A shim that holds its run's lock, knows what to run and serves its
/// socket. Fields drop in order, so the socket is removed before the lock is
/// released.
pub(crate) struct Startup {
    pub socket: BoundSocket,
    pub lock: SessionLock,
    pub intent: Intent,
    pub boot_uuid: String,
}

impl Startup {
    /// Detaches, takes the run's lock, moves stdio to `shim.log`, reads
    /// `intent.json` and binds the run's socket, all before anything is
    /// spawned: a run that fails here leaves no `child.json`, so recovery
    /// reads it as a failed spawn. A directory whose child already ran, or
    /// that recovery abandoned, belongs to recovery, not to a new shim. The
    /// check runs under the lock, so recovery's decision and the shim's are
    /// never both acted on.
    pub fn begin(dir: &Path, kind: ShimKind) -> Result<Self, String> {
        detach()?;
        let lock = SessionLock::try_acquire(dir)
            .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?
            .ok_or_else(|| format!("another shim holds the lock in {}", dir.display()))?;
        redirect_stdio(dir)?;
        for name in [CHILD, EXIT, ABANDONED] {
            if dir.join(name).exists() {
                return Err(format!(
                    "{} already has {name}; a session directory runs once",
                    dir.display()
                ));
            }
        }
        let intent: Intent = session_dir::read_json(dir, INTENT)
            .map_err(|e| format!("cannot read {INTENT}: {e}"))?
            .ok_or_else(|| format!("{} has no {INTENT}", dir.display()))?;
        if intent.kind != kind {
            return Err(format!("{INTENT} is for a {:?} shim", intent.kind));
        }
        if intent.run_token.is_empty() {
            return Err(format!("{INTENT} has no run_token"));
        }
        let channel = Channel::parse(&intent.channel).map_err(|e| e.to_string())?;
        // Only the runtime directory is used, which doesn't depend on the home.
        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        // SAFETY: no preconditions.
        let paths = ChannelPaths::new(channel, &home, unsafe { libc::geteuid() });
        let socket_path = paths
            .shim_socket_path(&intent.session_id, &intent.run_id)
            .map_err(|e| e.to_string())?;
        let boot_uuid =
            procs::boot_session_uuid().map_err(|e| format!("cannot read the boot UUID: {e}"))?;
        let socket = bind(&paths, &socket_path)?;
        Ok(Self {
            socket,
            lock,
            intent,
            boot_uuid,
        })
    }
}

/// The byte that lets a held child exec.
const RELEASE: u8 = b'G';
/// Test builds only: a path the shim writes the held child's pid to before
/// recording it, then waits until the file is removed.
#[cfg(debug_assertions)]
const TEST_HOLD_ENV: &str = "CHASM_SHIM_TEST_HOLD_CHILD";

/// Spawns `command` and writes `child.json` for it before the child runs
/// any of its program: the child is held after `fork`, its own setup
/// done, until `child.json` is in place. A child whose shim dies or fails
/// before then never execs, so no running child lacks a record recovery
/// can find. If the child can't start, `child.json` is removed again, so
/// recovery reads the run as a failed spawn; a shim that dies before
/// removing it leaves a record of a child that never ran its program.
///
/// The gate runs after the command's other `pre_exec` hooks, so the child's
/// process group and session are set up when its pid is recorded; the pid
/// and start time don't change across exec.
pub(crate) fn spawn_recorded(
    dir: &Path,
    mut command: Command,
    intent: &Intent,
    boot_uuid: String,
) -> Result<(Child, ChildInfo), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let ((mut ready_rx, ready_tx), (gate_rx, mut gate_tx)) = io::pipe()
        .and_then(|ready| Ok((ready, io::pipe()?)))
        .map_err(|e| format!("cannot create the spawn gate: {e}"))?;
    let fds = [
        ready_rx.as_raw_fd(),
        ready_tx.as_raw_fd(),
        gate_rx.as_raw_fd(),
        gate_tx.as_raw_fd(),
    ];
    // SAFETY: the gate calls only close, getpid, write, read and _exit,
    // which are async-signal-safe, and allocates nothing.
    unsafe { command.pre_exec(move || hold_before_exec(fds)) };
    #[cfg(debug_assertions)]
    command.env_remove(TEST_HOLD_ENV);
    // `spawn` returns only once the child has exec'd or failed, so it runs
    // on its own thread while this one records the held child.
    let spawner = thread::spawn(move || {
        let spawned = command.spawn();
        // Closes the command's descriptors (a PTY's slave) and this side's
        // copy of the ready pipe, so a child that fails before reaching
        // the gate reads as EOF below.
        drop((command, ready_tx, gate_rx));
        spawned
    });
    let mut pid = [0; 4];
    let recorded = match ready_rx.read_exact(&mut pid) {
        Ok(()) => record(dir, i32::from_ne_bytes(pid), intent, boot_uuid).map_err(Some),
        // The spawn error says why.
        Err(_) => Err(None),
    };
    drop(ready_rx);
    if recorded.is_ok() {
        // A failure means the child is gone; `spawn` reports how.
        let _ = gate_tx.write_all(&[RELEASE]);
    }
    // Without the release byte, EOF on the gate makes the child fail.
    drop(gate_tx);
    let spawned = spawner.join().expect("spawning doesn't panic");
    let error = match (recorded, spawned) {
        (Ok(info), Ok(child)) => return Ok((child, info)),
        (_, Err(e)) => format!("cannot start {program}: {e}"),
        // A child killed before exec, or turned back at the gate, reads to
        // `spawn` as spawned.
        (Err(e), Ok(mut child)) => {
            let status = child.wait();
            e.unwrap_or_else(|| format!("{program} ended before exec: {status:?}"))
        }
    };
    unrecord(dir);
    Err(error)
}

/// Writes `child.json` for the held child `pid`.
fn record(dir: &Path, pid: i32, intent: &Intent, boot_uuid: String) -> Result<ChildInfo, String> {
    let proc = sample::proc(pid).ok_or_else(|| format!("cannot inspect the child {pid}"))?;
    let info = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid,
        start_us: proc.start_us,
        run_id: intent.run_id.clone(),
        run_token: intent.run_token.clone(),
    };
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(TEST_HOLD_ENV).map(PathBuf::from) {
        let tmp = path.with_extension("tmp");
        let _ = fs::write(&tmp, pid.to_string()).and_then(|()| fs::rename(&tmp, &path));
        while path.exists() {
            thread::sleep(Duration::from_millis(10));
        }
    }
    // A terminal's record names the boot it ran in, so it is no use after
    // a restart, whatever was synced.
    match intent.kind {
        ShimKind::Pty => session_dir::write_json_ephemeral(dir, CHILD, &info),
        ShimKind::Agent => session_dir::write_json_atomic(dir, CHILD, &info),
    }
    .map_err(|e| format!("cannot write {CHILD}: {e}"))?;
    Ok(info)
}

/// Removes a `child.json` whose child never ran. The shim holds the session
/// lock, so any `child.json` is its own.
fn unrecord(dir: &Path) {
    match fs::remove_file(dir.join(CHILD)) {
        Ok(()) => {
            if let Err(e) = File::open(dir).and_then(|d| d.sync_all()) {
                log!("cannot sync the removal of {CHILD}: {e}");
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => log!("cannot remove {CHILD} of a child that never ran: {e}"),
    }
}

/// The child's side of the spawn gate, run in the child between `fork` and
/// `exec`: reports its pid, then waits for [`RELEASE`]. EOF, which is what
/// the child reads if the shim dies or gives up, makes the child exit
/// instead, so the program never runs. It exits rather than failing the
/// spawn: a failed spawn reports to the shim through a pipe, and a child
/// that can't (its shim is gone) aborts. A shim that is still there reads
/// the child as spawned and reports from its side why it never ran.
fn hold_before_exec([ready_rx, ready_tx, gate_rx, gate_tx]: [RawFd; 4]) -> io::Result<()> {
    // SAFETY: the descriptors are the child's copies of the gate pipes,
    // which nothing else in the child uses; `pid` and `byte` are valid for
    // the lengths given.
    unsafe {
        libc::close(ready_rx);
        // The child's copy of the shim's end would keep the gate from ever
        // reading EOF.
        libc::close(gate_tx);
        let pid = libc::getpid().to_ne_bytes();
        if libc::write(ready_tx, pid.as_ptr().cast(), pid.len()) != pid.len() as isize {
            libc::_exit(1);
        }
        libc::close(ready_tx);
        let mut byte = 0u8;
        loop {
            match libc::read(gate_rx, (&raw mut byte).cast(), 1) {
                1 if byte == RELEASE => break,
                -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
                _ => libc::_exit(1),
            }
        }
        libc::close(gate_rx);
    }
    Ok(())
}

/// The shim's listening socket, removed when dropped if it is still the one
/// this shim bound.
pub(crate) struct BoundSocket {
    pub listener: UnixListener,
    path: PathBuf,
    /// The socket file's identity, so a path taken over by another shim is
    /// left alone.
    id: Option<(u64, u64)>,
}

impl Drop for BoundSocket {
    fn drop(&mut self) {
        if self.id.is_some()
            && fs::symlink_metadata(&self.path).is_ok_and(|m| Some((m.dev(), m.ino())) == self.id)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Gives a child about to exec the default disposition of the signals a
/// launcher or the shim may ignore, and an empty signal mask: both survive
/// exec, and `Command` passes the mask on. Async-signal-safe, for
/// `pre_exec`.
pub(crate) fn reset_child_signals() {
    // SAFETY: signal, sigemptyset and sigprocmask are async-signal-safe and
    // `none` is initialized by sigemptyset before use.
    unsafe {
        for sig in [
            libc::SIGHUP,
            libc::SIGPIPE,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGTSTP,
            libc::SIGTTIN,
            libc::SIGTTOU,
            libc::SIGCHLD,
            libc::SIGXFSZ,
        ] {
            libc::signal(sig, libc::SIG_DFL);
        }
        let mut none = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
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
    close_inherited_fds();
    Ok(())
}

/// Closes every descriptor above 2. Nothing in this process has opened one
/// yet, so each is inherited.
///
/// The open ones are listed in `/dev/fd`: trying every number up to the
/// table's size, which can be tens of thousands, takes milliseconds that
/// every start waits for.
fn close_inherited_fds() {
    let open: Option<Vec<libc::c_int>> = fs::read_dir("/dev/fd").ok().map(|entries| {
        entries
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    });
    if let Some(open) = open {
        for fd in open.into_iter().filter(|fd| *fd > 2) {
            // SAFETY: closing a descriptor that is already closed, as the
            // listing's own is by now, fails with EBADF.
            unsafe { libc::close(fd) };
        }
        return;
    }
    // SAFETY: no preconditions.
    let max = unsafe { libc::getdtablesize() }.clamp(3, 65536);
    for fd in 3..max {
        // SAFETY: as above.
        unsafe { libc::close(fd) };
    }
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

/// Binds the run's socket. Only the holder of the run's lock binds it, so
/// a socket file left there is a dead shim's and is replaced. One that still
/// answers belongs to another run whose IDs hash the same; that is refused.
fn bind(paths: &ChannelPaths, path: &Path) -> Result<BoundSocket, String> {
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
    let listener =
        UnixListener::bind(path).map_err(|e| format!("cannot bind {}: {e}", path.display()))?;
    Ok(BoundSocket {
        listener,
        path: path.to_owned(),
        id: fs::symlink_metadata(path).map(|m| (m.dev(), m.ino())).ok(),
    })
}

/// Blocks until `pid` has exited, leaving it unreaped.
pub(crate) fn wait_exited(pid: i32) -> io::Result<()> {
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

/// SIGTERMs what is left of the run after the child is gone: processes
/// carrying its run token, and the rest of `session` while its leader lives.
pub(crate) fn terminate_leftovers(info: &ChildInfo, session: i32) {
    match procs::terminate_leftovers(
        &info.run_token,
        Some(session),
        info.start_us,
        &info.boot_uuid,
    ) {
        Ok(pids) if !pids.is_empty() => log!("sent SIGTERM to leftovers {pids:?}"),
        Ok(_) => {}
        Err(e) => log!("cannot look for leftover processes: {e}"),
    }
}

/// [`terminate_leftovers`], and the `strays` the child left outside its
/// session, then SIGKILLs what is still left after [`LEFTOVER_GRACE`]: an
/// agent's background tasks end with it, even ones that ignore SIGTERM.
pub(crate) fn end_leftovers(info: &ChildInfo, session: i32, strays: &[sample::Proc]) {
    let left = |sig| {
        procs::signal_leftovers(
            &info.run_token,
            Some(session),
            info.start_us,
            &info.boot_uuid,
            sig,
        )
        .map(|mut pids| {
            pids.extend(
                strays
                    .iter()
                    .filter(|s| procs::signal_stray(s, sig))
                    .map(|s| s.pid),
            );
            pids
        })
    };
    match left(libc::SIGTERM) {
        Ok(pids) if pids.is_empty() => return,
        Ok(pids) => log!("sent SIGTERM to leftovers {pids:?}"),
        Err(e) => return log!("cannot look for leftover processes: {e}"),
    }
    let deadline = Instant::now() + LEFTOVER_GRACE;
    while Instant::now() < deadline {
        thread::sleep(LEFTOVER_POLL);
        if left(0).is_ok_and(|pids| pids.is_empty()) {
            return;
        }
    }
    match left(libc::SIGKILL) {
        Ok(pids) if !pids.is_empty() => log!("sent SIGKILL to leftovers {pids:?}"),
        Ok(_) => {}
        Err(e) => log!("cannot look for leftover processes: {e}"),
    }
}

pub(crate) fn refused(reason: Refusal, req_id: Option<u128>, detail: impl Into<String>) -> Event {
    Event::Refused {
        reason,
        req_id,
        detail: detail.into(),
    }
}

pub(crate) fn now_us() -> u64 {
    if chasm_core::clock::frozen() {
        return chasm_core::clock::now_ms().max(0) as u64 * 1000;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

/// A `Hello` that passed the checks every shim makes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hello {
    pub epoch: u64,
    pub role: Role,
    pub frames: bool,
    /// The features the connection uses: those the client offered that
    /// the shim supports.
    pub features: Features,
}

/// Checks a connection's first message against the run: protocol, channel
/// and, when given, session and run IDs. A mismatch is refused here, before
/// [`Roles::admit`], so a client meant for another run never fences this
/// run's controller.
fn check_hello(
    intent: &Intent,
    first: Result<Option<Request>, chasm_shim_protocol::Error>,
) -> Result<Hello, Event> {
    let Ok(Some(Request::Hello {
        protocol,
        channel,
        epoch,
        role,
        frames,
        session_id,
        run_id,
        features,
    })) = first
    else {
        return Err(refused(Refusal::BadRequest, None, "expected Hello"));
    };
    if !chasm_shim_protocol::speaks(protocol) {
        return Err(refused(
            Refusal::UnsupportedProtocol,
            None,
            format!("shim speaks protocol {PROTOCOL}"),
        ));
    }
    if channel != intent.channel {
        return Err(refused(
            Refusal::WrongChannel,
            None,
            format!("shim channel is {}", intent.channel),
        ));
    }
    if session_id.is_some_and(|s| s != intent.session_id) {
        return Err(refused(
            Refusal::WrongSession,
            None,
            format!("shim session is {}", intent.session_id),
        ));
    }
    // `WrongSession` covers the run too: a new refusal variant would not
    // decode on older clients.
    if run_id.is_some_and(|r| r != intent.run_id) {
        return Err(refused(
            Refusal::WrongSession,
            None,
            format!(
                "shim run is {} of session {}",
                intent.run_id, intent.session_id
            ),
        ));
    }
    Ok(Hello {
        epoch,
        role,
        frames,
        features,
    })
}

/// Connection IDs and the controller fencing rule.
#[derive(Default)]
pub(crate) struct Roles {
    /// Highest controller epoch accepted.
    pub epoch: u64,
    pub controller: Option<u64>,
    next_conn: u64,
}

impl Roles {
    /// Assigns an ID to a new connection. A controller with an epoch at
    /// least the highest seen takes over; the ID of the controller it fences
    /// is returned with the new ID, and the caller sends it `Fenced` and
    /// closes it. An equal epoch is accepted so the same chasmd can
    /// reconnect; chasmd raises its epoch on every start. A shim serves one
    /// run and refuses a `Hello` for another, so an equal epoch can't come
    /// from chasmd attaching to a different run.
    pub fn admit(&mut self, role: Role, epoch: u64) -> Result<(u64, Option<u64>), Event> {
        let mut fenced = None;
        if role == Role::Controller {
            if epoch < self.epoch {
                return Err(refused(
                    Refusal::StaleEpoch,
                    None,
                    format!("epoch {epoch} is below {}", self.epoch),
                ));
            }
            fenced = self.controller.take();
            self.epoch = epoch;
        }
        self.next_conn += 1;
        let id = self.next_conn;
        if role == Role::Controller {
            self.controller = Some(id);
        }
        Ok((id, fenced))
    }

    /// Forgets `id` as the controller, if it is.
    pub fn release(&mut self, id: u64) {
        if self.controller == Some(id) {
            self.controller = None;
        }
    }
}

/// Cuts off a connection that has [`MAX_EVENTS`] waiting and has stopped
/// reading: it is logged, marked closing, its queue dropped and its socket
/// shut down, so a writer blocked on it returns. The caller releases the
/// connection's role.
pub(crate) fn close_behind(
    id: u64,
    closing: &mut bool,
    events: &mut VecDeque<Event>,
    socket: Option<&UnixStream>,
) {
    log!("connection {id} fell behind; closing it");
    *closing = true;
    events.clear();
    if let Some(socket) = socket {
        let _ = socket.shutdown(Shutdown::Both);
    }
}

/// Signals the child's process group for a `Signal` request, or returns the
/// refusal to reply with. Only the controller may signal, and not once the
/// child has exited. `before` runs once the signal is allowed, just ahead of
/// it, with the caller's state still held.
pub(crate) fn signal_group(
    may_signal: bool,
    child_exited: bool,
    pgid: i32,
    sig: i32,
    before: impl FnOnce(),
) -> Option<Event> {
    let reason = if !may_signal {
        Refusal::NotController
    } else if child_exited {
        Refusal::ChildExited
    } else {
        before();
        // SAFETY: no preconditions. `child_exited` is set before the child
        // is reaped, so its group still exists.
        unsafe { libc::kill(-pgid, sig) };
        return None;
    };
    Some(refused(reason, None, format!("signal {sig} not sent")))
}

/// `Fenced`, for a controller another one took over from.
pub(crate) fn fenced(epoch: u64) -> Event {
    refused(Refusal::Fenced, None, format!("epoch {epoch} took over"))
}

/// One shim mode's side of its connections.
pub(crate) trait Service: Send + Sync + 'static {
    /// The features this shim supports for a connection with `hello`; it
    /// acknowledges those of them the client offered.
    fn features(&self, hello: &Hello) -> Features;
    fn intent(&self) -> &Intent;
    /// Registers a connection whose `Hello` passed [`check_hello`] and
    /// queues its `HelloAck`, or refuses it.
    fn admit(&self, hello: Hello) -> Result<u64, Event>;
    fn handle(&self, id: u64, role: Role, request: Request);
    /// Queues `event` for connection `id`.
    fn reply(&self, id: u64, event: Event);
    /// Sends connection `id`'s events until it closes, then forgets it.
    fn send_events(self: Arc<Self>, id: u64, stream: UnixStream);
    /// The client stopped sending: let the writer finish and close.
    fn reader_closed(&self, id: u64);
}

/// Accepts connections forever, serving each on its own threads.
pub(crate) fn accept<S: Service>(service: Arc<S>, listener: UnixListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let service = service.clone();
                thread::spawn(move || serve(service, stream));
            }
            Err(e) => {
                log!("accept failed: {e}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Reads one connection's requests until it closes or is fenced.
fn serve<S: Service>(service: Arc<S>, stream: UnixStream) {
    let Ok(write_half) = stream.try_clone() else {
        return;
    };
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
    let mut reader = BufReader::new(stream);
    let first = read_msg(&mut reader);
    let _ = reader.get_ref().set_read_timeout(None);
    let admitted = check_hello(service.intent(), first).and_then(|mut hello| {
        hello.features = hello.features.intersection(service.features(&hello));
        Ok((service.admit(hello)?, hello.role, hello.features))
    });
    let (id, role, features) = match admitted {
        Ok(admitted) => admitted,
        Err(refusal) => {
            let mut stream = write_half;
            let _ = stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT));
            let _ = write_msg(&mut stream, &refusal);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    thread::spawn({
        let service = service.clone();
        move || service.send_events(id, write_half)
    });
    loop {
        let request = match read_msg::<Request>(&mut reader) {
            Ok(Some(request)) => request,
            Ok(None) => break,
            Err(e) if !e.is_fatal() => {
                service.reply(id, refused(Refusal::BadRequest, None, e.to_string()));
                continue;
            }
            Err(_) => break,
        };
        let required = request.required_features();
        if let Request::Hello { .. } = request {
            service.reply(id, refused(Refusal::BadRequest, None, "already said Hello"));
        } else if !features.contains(required) {
            let detail = format!("needs features {:#x}, not negotiated", required.0);
            service.reply(id, refused(Refusal::Unsupported, None, detail));
        } else {
            service.handle(id, role, request);
        }
    }
    service.reader_closed(id);
}
