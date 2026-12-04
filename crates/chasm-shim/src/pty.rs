//! `chasm-shim --pty <session-dir>`: runs a program on a PTY, keeps its
//! terminal in a headless emulator, and serves rendered frames and input
//! over a Unix socket.
//!
//! The terminal lives in the shim, so a client that attaches later gets
//! the screen as it is, and the program keeps running and gets answers to
//! its terminal queries with no client attached.
//!
//! # Threads
//!
//! - main: startup, then waits for the child and shuts down;
//! - reader: feeds PTY output to the terminal and fans out its effects;
//! - writer: the only writer to the PTY, for query replies and input;
//! - acceptor, plus a reader and a writer per connection.
//!
//! A connection's writer renders the frame it sends from the terminal as
//! it is at that moment, against what that client was last sent. A slow
//! client gets fewer, larger frames; frames are never queued.
//!
//! Locks are taken in the order `term`, `state`.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chasm_shim_protocol::{
    Effect, Event, InputEvent, Meta, PROTOCOL, Refusal, Request, Role, ShimKind, write_msg,
};

use crate::common::{
    self, BUILD_ID, CLIENT_GRACE, DRAIN_GRACE, Hello, Roles, SOCKET_WRITE_TIMEOUT, Service,
    Startup, now_us, refused, wait_exited,
};
use crate::encode::encode;
use crate::frames::{ClientFrames, MAX_CELLS, Snapshot, get_rows};
use crate::vt::{Core, Output, Theme};
use chasm_run::procs;
use chasm_run::session_dir::{self, ChildInfo, EXIT, ExitInfo, INTENT, Intent, RUN_ID_ENV};

/// Shortest time between two frames to one client.
const FRAME_INTERVAL: Duration = Duration::from_millis(4);
/// How often `Meta::Activity` and `Meta::Fg` are checked.
const META_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_SIZE: (u16, u16) = (80, 24);
const MAX_COLS: u16 = 1000;
const MAX_ROWS: u16 = 1000;
/// Most events a connection may have waiting; a client that falls this far
/// behind is disconnected.
const MAX_EVENTS: usize = 4096;

/// Runs the shim for the session in `dir` until its child has exited and
/// `exit.json` is written.
pub fn run(dir: &Path) -> Result<(), String> {
    let startup = Startup::begin(dir, ShimKind::Pty)?;
    let listener = startup
        .socket
        .listener
        .try_clone()
        .map_err(|e| e.to_string())?;
    let (cols, rows) = startup.intent.size.unwrap_or(DEFAULT_SIZE);
    let cols = cols.clamp(2, MAX_COLS);
    let rows = rows
        .clamp(1, MAX_ROWS)
        .min((MAX_CELLS / usize::from(cols)) as u16);
    let (master, slave) = open_pty(cols, rows).map_err(|e| format!("cannot open a PTY: {e}"))?;
    let clone = |fd: &OwnedFd| fd.try_clone().map(File::from).map_err(|e| e.to_string());
    let (reader, writer) = (clone(&master)?, clone(&master)?);
    let (mut child, info) = spawn(&startup.intent, startup.boot_uuid.clone(), slave)?;
    Startup::record_child(dir, &mut child, &info)?;
    let child_pid = info.pid;

    let (pty_tx, pty_rx) = mpsc::channel();
    let shim = Arc::new(Shim {
        dir: dir.to_owned(),
        intent: startup.intent,
        info,
        master,
        term: Mutex::new(Terminal {
            core: Core::new(cols, rows),
            snapshot: None,
        }),
        state: Mutex::new(State::default()),
        changed: Condvar::new(),
        pty_tx: Mutex::new(Some(pty_tx)),
        next_gen: AtomicU64::new(0),
        stop_reading: AtomicBool::new(false),
    });

    let (read_done_tx, read_done) = mpsc::channel();
    thread::spawn({
        let shim = shim.clone();
        move || {
            shim.read_pty(reader);
            let _ = read_done_tx.send(());
        }
    });
    thread::spawn(move || write_pty(writer, pty_rx));
    thread::spawn({
        let shim = shim.clone();
        move || common::accept(shim, listener)
    });

    wait_exited(child_pid).map_err(|e| format!("cannot wait for the child: {e}"))?;
    shim.state().child_exited = true;
    shim.pty_tx.lock().unwrap().take();
    // The unreaped child keeps its session ID from being reused.
    common::terminate_leftovers(&shim.info, child_pid);
    let status = child
        .wait()
        .map_err(|e| format!("cannot reap the child: {e}"))?;
    shim.finish(status, read_done)?;
    drop(startup.socket);
    drop(startup.lock);
    Ok(())
}

/// Opens a PTY pair of the given size. Neither end is inherited by
/// children: the child gets the slave as its stdio explicitly.
fn open_pty(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the out-pointers are valid; name and termios may be null.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty returned two open descriptors this process owns.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [&master, &slave] {
        // SAFETY: the descriptor is open.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((master, slave))
}

/// Starts the child on the PTY slave as the leader of a new session, with
/// the slave as its controlling terminal. The shim's copies of the slave
/// are closed before this returns, so the PTY ends when the child's side
/// does.
fn spawn(intent: &Intent, boot_uuid: String, slave: OwnedFd) -> Result<(Child, ChildInfo), String> {
    let (program, args) = intent
        .argv
        .split_first()
        .ok_or_else(|| format!("{INTENT} has an empty argv"))?;
    let stdio = |fd: &OwnedFd| fd.try_clone().map(Stdio::from).map_err(|e| e.to_string());
    let mut command = Command::new(program);
    command
        .args(args)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .envs(&intent.env)
        .env(RUN_ID_ENV, &intent.run_token)
        .stdin(stdio(&slave)?)
        .stdout(stdio(&slave)?)
        .stderr(Stdio::from(slave));
    if let Some(cwd) = &intent.cwd {
        command.current_dir(cwd);
    }
    // SAFETY: setsid, ioctl, signal and sigprocmask are async-signal-safe.
    // The child must not already lead a process group, or setsid fails, so
    // no `process_group` here.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            // Ignored signals stay ignored across exec; a shell and its
            // jobs need the defaults back.
            for sig in [
                libc::SIGHUP,
                libc::SIGPIPE,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTSTP,
                libc::SIGTTIN,
                libc::SIGTTOU,
                libc::SIGCHLD,
            ] {
                libc::signal(sig, libc::SIG_DFL);
            }
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    let spawned_after = now_us();
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    // The command holds the slave's descriptors until it is dropped.
    drop(command);
    let pid = child.id() as i32;
    let start_us = procs::proc_info(pid).map_or(spawned_after, |p| p.start_us);
    let info = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid,
        start_us,
        run_id: intent.run_id.clone(),
        run_token: intent.run_token.clone(),
    };
    Ok((child, info))
}

/// Writes query replies and input to the PTY in order. Bytes sent after
/// the PTY stops taking them are dropped.
fn write_pty(mut pty: File, rx: mpsc::Receiver<Vec<u8>>) {
    let mut open = true;
    for bytes in rx {
        if open && let Err(e) = pty.write_all(&bytes) {
            log!("cannot write to the PTY: {e}");
            open = false;
        }
    }
}

struct Shim {
    dir: PathBuf,
    intent: Intent,
    info: ChildInfo,
    master: OwnedFd,
    term: Mutex<Terminal>,
    state: Mutex<State>,
    /// Signaled on every change to `state` a connection writer or `finish`
    /// may wait on.
    changed: Condvar,
    /// `None` once the child has exited.
    pty_tx: Mutex<Option<Sender<Vec<u8>>>>,
    next_gen: AtomicU64,
    stop_reading: AtomicBool,
}

struct Terminal {
    core: Core,
    /// The rendering of the current revision, once a writer needed it.
    snapshot: Option<Arc<Snapshot>>,
}

#[derive(Default)]
struct State {
    roles: Roles,
    conns: HashMap<u64, Conn>,
    /// The terminal's revision as of the last change published to writers.
    rev: u64,
    /// Bytes read from the PTY.
    out_end: u64,
    child_exited: bool,
    exit: Option<ExitInfo>,
    /// The latest of each kind of metadata, for clients that attach later.
    title: Option<String>,
    cwd: Option<String>,
    fg: Option<String>,
}

struct Conn {
    events: VecDeque<Event>,
    /// The client takes frames.
    frames: bool,
    /// Send a full frame next.
    resync: bool,
    /// The terminal revision the last frame was rendered from.
    seen_rev: Option<u64>,
    last_frame: Option<Instant>,
    /// Send what is queued, then close. Nothing more is queued.
    closing: bool,
    exit_sent: bool,
}

/// Queues `event` for connection `id`, unless it is closing. An event
/// that states something current replaces a waiting one of its kind, so a
/// burst of bells or titles costs one event. A connection too far behind
/// to keep up is closed instead.
fn queue(st: &mut State, id: u64, event: Event) {
    if let Some(conn) = st.conns.get_mut(&id)
        && !conn.closing
    {
        if let Some(kind) = latest_only(&event)
            && let Some(waiting) = conn
                .events
                .iter_mut()
                .find(|e| latest_only(e) == Some(kind))
        {
            *waiting = event;
        } else if conn.events.len() >= MAX_EVENTS {
            log!("connection {id} fell behind; closing it");
            conn.closing = true;
            conn.events.clear();
        } else {
            conn.events.push_back(event);
        }
    }
}

/// For an event only the latest of which matters, its kind.
fn latest_only(event: &Event) -> Option<u8> {
    match event {
        Event::Meta(Meta::Title(_)) => Some(0),
        Event::Meta(Meta::Cwd(_)) => Some(1),
        Event::Meta(Meta::Fg { .. }) => Some(2),
        Event::Meta(Meta::Activity { .. }) => Some(3),
        Event::Meta(Meta::Bell { .. }) => Some(4),
        Event::Effect(Effect::Bell) => Some(5),
        Event::Effect(Effect::Clipboard(_)) => Some(6),
        _ => None,
    }
}

impl Shim {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn term(&self) -> MutexGuard<'_, Terminal> {
        self.term.lock().unwrap()
    }

    fn send_to_pty(&self, bytes: Vec<u8>) -> bool {
        match &*self.pty_tx.lock().unwrap() {
            Some(tx) => tx.send(bytes).is_ok(),
            None => false,
        }
    }

    /// Feeds PTY output to the terminal until the PTY ends, or until
    /// `stop_reading` once the child is gone.
    fn read_pty(&self, pty: File) {
        self.read_until_end(pty);
        // A synchronized update the program never ended shows as it is.
        let mut term = self.term();
        term.core.stop_sync();
        self.publish(Some(&term), 0, Vec::new());
    }

    fn read_until_end(&self, mut pty: File) {
        let mut buf = vec![0; 64 * 1024];
        let mut next_meta = Instant::now() + META_INTERVAL;
        let mut reported = (0, None::<String>);
        loop {
            if self.stop_reading.load(Ordering::Relaxed) {
                return;
            }
            let now = Instant::now();
            let deadline = self
                .term()
                .core
                .sync_deadline()
                .map_or(next_meta, |d| d.min(next_meta));
            // Wake at least every 100 ms to notice `stop_reading`.
            let wait = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(100));
            let mut poll = libc::pollfd {
                fd: pty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let timeout = wait.as_millis().max(1) as libc::c_int;
            // SAFETY: `poll` points to one valid pollfd.
            let ready = unsafe { libc::poll(&mut poll, 1, timeout) };
            if ready > 0 {
                match pty.read(&mut buf) {
                    // EIO is how macOS reports a PTY whose slave side is
                    // closed.
                    Ok(0) => return,
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => return,
                    Ok(n) => self.feed(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        log!("cannot read the PTY: {e}");
                        return;
                    }
                }
            }
            let now = Instant::now();
            let mut term = self.term();
            if term.core.sync_deadline().is_some_and(|d| d <= now) {
                term.core.stop_sync();
                self.publish(Some(&term), 0, Vec::new());
            }
            drop(term);
            if now >= next_meta {
                next_meta = now + META_INTERVAL;
                self.report_meta(&mut reported);
            }
        }
    }

    fn feed(&self, bytes: &[u8]) {
        let mut out = Vec::new();
        let mut term = self.term();
        term.core.feed(bytes, &mut out);
        self.publish(Some(&term), bytes.len() as u64, out);
    }

    /// Hands what the terminal produced to the PTY and the clients, and,
    /// given the terminal, publishes its revision. Called with the terminal
    /// locked, so what clients see follows the terminal's order: a client
    /// admitted after an effect never gets it.
    fn publish(&self, term: Option<&Terminal>, read: u64, out: Vec<Output>) {
        let mut events = Vec::new();
        for output in out {
            match output {
                Output::Reply(bytes) => {
                    self.send_to_pty(bytes);
                }
                Output::Effect(effect) => events.push(Event::Effect(effect)),
                Output::Meta(meta) => events.push(Event::Meta(meta)),
            }
        }
        let mut st = self.state();
        if let Some(term) = term {
            st.rev = term.core.rev();
        }
        st.out_end += read;
        for event in events {
            if let Event::Meta(meta) = &event {
                st.remember(meta);
            }
            // Effects are for displays; metadata is for every client.
            let effect = matches!(event, Event::Effect(_));
            let ids: Vec<u64> = (st.conns.iter())
                .filter(|(_, c)| c.frames || !effect)
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                queue(&mut st, id, event.clone());
            }
        }
        drop(st);
        self.changed.notify_all();
    }

    /// Sends `Meta::Activity` if output arrived since the last report, and
    /// `Meta::Fg` if the foreground process changed.
    fn report_meta(&self, reported: &mut (u64, Option<String>)) {
        let out_end = self.state().out_end;
        let mut out = Vec::new();
        if out_end != reported.0 {
            reported.0 = out_end;
            out.push(Output::Meta(Meta::Activity {
                out_offset: out_end,
            }));
        }
        // SAFETY: the master is open.
        let pgid = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        let name = (pgid > 0).then(|| proc_name(pgid)).flatten();
        if name.is_some() && name != reported.1 {
            reported.1.clone_from(&name);
            out.push(Output::Meta(Meta::Fg {
                name: name.unwrap_or_default(),
            }));
        }
        if !out.is_empty() {
            self.publish(None, 0, out);
        }
    }

    /// The current rendering, made at most once per terminal revision.
    fn snapshot(&self) -> Arc<Snapshot> {
        let mut term = self.term();
        let rev = term.core.rev();
        if let Some(snap) = &term.snapshot
            && snap.rev == rev
        {
            return snap.clone();
        }
        let snap = Arc::new(Snapshot::of(&term.core));
        term.snapshot = Some(snap.clone());
        snap
    }

    /// Sends a connection's queued events and frames, then `Exited`, until
    /// it closes.
    fn stream_events(&self, id: u64, mut stream: UnixStream) {
        enum Next {
            Event(Event),
            Frame { resync: bool },
            Exited(Event),
            Close,
        }
        let _ = stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT));
        let mut frames = ClientFrames::default();
        loop {
            let next = {
                let mut st = self.state();
                loop {
                    let (rev, exit) = (st.rev, st.exit.clone());
                    let Some(conn) = st.conns.get_mut(&id) else {
                        break Next::Close;
                    };
                    if let Some(event) = conn.events.pop_front() {
                        break Next::Event(event);
                    }
                    if conn.closing {
                        break Next::Close;
                    }
                    let dirty = conn.frames && (conn.resync || conn.seen_rev != Some(rev));
                    if dirty {
                        let now = Instant::now();
                        let due = conn.last_frame.map_or(now, |t| t + FRAME_INTERVAL);
                        if now >= due {
                            conn.seen_rev = Some(rev);
                            break Next::Frame {
                                resync: std::mem::take(&mut conn.resync),
                            };
                        }
                        st = self.changed.wait_timeout(st, due - now).unwrap().0;
                        continue;
                    }
                    if let Some(exit) = exit
                        && !conn.exit_sent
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
                Next::Frame { resync } => {
                    if resync {
                        frames.resync();
                    }
                    let snap = self.snapshot();
                    let next_gen = || self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    match frames.frame(&snap, next_gen) {
                        Some(frame) => {
                            let sent =
                                write_msg(&mut stream, &Event::Frame(Box::new(frame))).is_ok();
                            if let Some(conn) = self.state().conns.get_mut(&id) {
                                conn.last_frame = Some(Instant::now());
                            }
                            sent
                        }
                        None => true,
                    }
                }
                Next::Exited(event) => {
                    let sent = write_msg(&mut stream, &event).is_ok();
                    if sent && let Some(conn) = self.state().conns.get_mut(&id) {
                        conn.exit_sent = true;
                    }
                    self.changed.notify_all();
                    sent
                }
            };
            if !sent {
                break;
            }
        }
        let mut st = self.state();
        st.conns.remove(&id);
        st.roles.release(id);
        drop(st);
        self.changed.notify_all();
        let _ = stream.shutdown(Shutdown::Both);
    }

    /// Whether connection `id` may still act: it exists and isn't closing,
    /// as a fenced controller is.
    fn live(&self, id: u64) -> bool {
        self.state().conns.get(&id).is_some_and(|c| !c.closing)
    }

    fn input(&self, id: u64, event: InputEvent) {
        if let InputEvent::Theme { fg, bg, cursor } = event {
            self.term().core.set_theme(Theme { fg, bg, cursor });
            return;
        }
        let bytes = encode(&event, self.term().core.mode());
        if !bytes.is_empty() && !self.send_to_pty(bytes) {
            self.reply(id, refused(Refusal::ChildExited, None, "input not sent"));
        }
    }

    fn resize(&self, id: u64, cols: u16, rows: u16) {
        if !(2..=MAX_COLS).contains(&cols)
            || !(1..=MAX_ROWS).contains(&rows)
            || usize::from(cols) * usize::from(rows) > MAX_CELLS
        {
            let detail = format!(
                "{cols}x{rows} is outside 2x1 to {MAX_COLS}x{MAX_ROWS}, or over {MAX_CELLS} cells"
            );
            self.reply(id, refused(Refusal::BadRequest, None, detail));
            return;
        }
        let mut term = self.term();
        // The program redraws on SIGWINCH, onto the resized grid.
        term.core.resize(cols, rows);
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the master is open and `size` is a valid winsize.
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) } == -1 {
            log!("cannot resize the PTY: {}", io::Error::last_os_error());
        }
        self.publish(Some(&term), 0, Vec::new());
    }

    /// After the child is reaped: lets the reader finish the output, writes
    /// `exit.json` and lets clients see the last frame and `Exited`.
    fn finish(&self, status: ExitStatus, read_done: mpsc::Receiver<()>) -> Result<(), String> {
        if read_done.recv_timeout(DRAIN_GRACE).is_err() {
            log!("the PTY is still open after the child exited; closing it");
            self.stop_reading.store(true, Ordering::Relaxed);
            let _ = read_done.recv();
        }
        let exit = ExitInfo {
            status: status.code(),
            signal: status.signal(),
            final_offset: self.state().out_end,
            spool_broken_at: None,
        };
        session_dir::write_json_atomic(&self.dir, EXIT, &exit)
            .map_err(|e| format!("cannot write {EXIT}: {e}"))?;
        let mut st = self.state();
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

impl State {
    fn remember(&mut self, meta: &Meta) {
        match meta {
            Meta::Title(title) => self.title = Some(title.clone()),
            Meta::Cwd(cwd) => self.cwd = Some(cwd.clone()),
            Meta::Fg { name } => self.fg = Some(name.clone()),
            _ => {}
        }
    }

    /// The metadata a client attaching now should start from. Bells,
    /// activity and command ends are moments, not state, and aren't
    /// repeated.
    fn current_meta(&self) -> Vec<Event> {
        let title = self.title.clone().map(Meta::Title);
        let cwd = self.cwd.clone().map(Meta::Cwd);
        let fg = self.fg.clone().map(|name| Meta::Fg { name });
        [title, cwd, fg]
            .into_iter()
            .flatten()
            .map(Event::Meta)
            .collect()
    }
}

impl Service for Shim {
    fn intent(&self) -> &Intent {
        &self.intent
    }

    fn admit(&self, hello: Hello) -> Result<u64, Event> {
        let mut st = self.state();
        let (id, fenced) = st.roles.admit(hello.role, hello.epoch)?;
        if let Some(old) = fenced {
            // Sent even past the event limit: it says why the connection
            // closes.
            if let Some(conn) = st.conns.get_mut(&old)
                && !conn.closing
            {
                conn.events.push_back(common::fenced(hello.epoch));
                conn.closing = true;
            }
        }
        let mut events = VecDeque::from([Event::HelloAck {
            protocol: PROTOCOL,
            kind: ShimKind::Pty,
            build_id: BUILD_ID.into(),
            child_pid: self.info.pid,
            pgid: self.info.pgid,
            out_start: 0,
            out_end: st.out_end,
            session_id: Some(self.intent.session_id.clone()),
            run_id: Some(self.intent.run_id.clone()),
        }]);
        events.extend(st.current_meta());
        st.conns.insert(
            id,
            Conn {
                events,
                frames: hello.frames,
                resync: true,
                seen_rev: None,
                last_frame: None,
                closing: false,
                exit_sent: false,
            },
        );
        self.changed.notify_all();
        Ok(id)
    }

    fn handle(&self, id: u64, role: Role, request: Request) {
        if !self.live(id) {
            return;
        }
        match request {
            Request::Hello { .. } => unreachable!("common::serve handles a repeated Hello"),
            Request::Attach { .. } => {
                if let Some(conn) = self.state().conns.get_mut(&id) {
                    conn.resync = true;
                }
                self.changed.notify_all();
            }
            Request::Input(event) => self.input(id, event),
            Request::Resize { cols, rows } => self.resize(id, cols, rows),
            Request::GetRows {
                from_abs_line,
                count,
            } => {
                let rows = get_rows(&self.term().core, from_abs_line, count);
                self.reply(id, rows);
            }
            Request::Signal { sig } => {
                let st = self.state();
                let refusal = if role != Role::Controller || st.roles.controller != Some(id) {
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
            Request::Write { req_id, .. } => {
                let detail = "a PTY takes Input, not Write";
                self.reply(id, refused(Refusal::Unsupported, Some(req_id), detail));
            }
            Request::Ack { .. } => {}
        }
    }

    fn reply(&self, id: u64, event: Event) {
        queue(&mut self.state(), id, event);
        self.changed.notify_all();
    }

    fn send_events(self: Arc<Self>, id: u64, stream: UnixStream) {
        self.stream_events(id, stream);
    }

    fn reader_closed(&self, id: u64) {
        let mut st = self.state();
        st.roles.release(id);
        if let Some(conn) = st.conns.get_mut(&id) {
            conn.closing = true;
        }
        self.changed.notify_all();
    }
}

/// The name of process `pid`, if it can be read.
fn proc_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for its length.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}
