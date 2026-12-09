//! The survival chaos test: chasmd is killed with SIGKILL over and over,
//! at seeded points that include the middle of an outbox dispatch, while
//! its shims keep running.
//!
//! - An agent shim runs fake-claude's `approval-pending` scenario up to its
//!   `can_use_tool` request, which stays unanswered through the loop, with
//!   a partial JSONL line printed after it.
//! - Another agent shim runs a script generated from the seed: it reads one
//!   numbered prompt per outbox row, in order, and answers each with a
//!   JSONL line printed in pieces. Some prompts are gated: the child stops
//!   reading until the test releases it, so the shim holds the write
//!   accepted but unwritten while chasmd dies.
//! - Two PTY shims run [`vt_program`] in chasmd's run tree, so every chasmd
//!   attaches to them as their controller. Clients reach terminals
//!   directly: while chasmd is down the test types into one of them through
//!   a viewer, and the same keys and resizes into the other, which serves
//!   as the uninterrupted reference.
//!
//! After every kill: the children are the ones first started, every
//! recovered chasmd is attached to all four shims, no `req_id`
//! is logged twice in an `in.log`, the dispatch child's stdout is a prefix
//! of what its script prints, and the terminals match. After the loop a
//! last chasmd settles every row and the approval is still pending; then
//! answering it once, across one more kill, completes the turn.
//!
//! chasmd keeps no approval state of its own, so "pending" is read from the
//! run's spool: a `can_use_tool` request no written `control_response`
//! answers.
//!
//! `CHASM_SURVIVAL_SEED` fixes the seed, which is otherwise random and
//! printed on failure. The seed fixes the plan: rows, gates, kill points,
//! stdout cuts and terminal ops. Where a kill lands within a timed window
//! still depends on scheduling. `CHASM_SURVIVAL_ITERS` sets the number of
//! kills.

use crate::support;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chasm_claude_rpc::scenario;
use chasm_daemon::ctl::{RunState, Status};
use chasm_daemon::fold::fold;
use chasm_daemon::outbox::{self, IntentId};
use chasm_run::sample;
use chasm_run::session_dir::{self, CHILD, ChildInfo, EXIT, IN_LOG, INTENT, InRecord, Intent, OUT};
use chasm_shim_protocol::{
    Event, Features, InputEvent, Key, Mods, PROTOCOL, Request, Role, Screen, ShimKind, read_msg,
    write_msg,
};
use support::*;

const SEED_ENV: &str = "CHASM_SURVIVAL_SEED";
const ITERS_ENV: &str = "CHASM_SURVIVAL_ITERS";
const DEFAULT_ITERS: usize = 6;
/// Set in the environment of [`vt_program`] when it runs on a PTY.
const VT_ENV: &str = "CHASM_SURVIVAL_VT";
/// Padding of a gated prompt: more than a macOS pipe holds (64 KiB), so the
/// shim's write blocks until the child reads.
const GATED_PAD: usize = 128 << 10;
const APPROVAL: &str = "perm-1";

/// SplitMix64: the whole run derives from one `u64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

/// When an iteration's chasmd dies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kill {
    /// Right after spawning: before the lock, the epoch or the socket.
    Immediately,
    /// After a delay that lands anywhere in startup and recovery.
    AfterMicros(u64),
    /// Once the dispatch shim has logged this many more writes.
    MidDispatch(usize),
    AfterReady,
    /// Once the iteration's last row, which is gated, is accepted but not
    /// written. The child is released while chasmd is down, or after the
    /// next chasmd has found the write awaiting its acknowledgement.
    AcceptedOnly {
        release_while_down: bool,
    },
}

/// One step of the terminal script; each sends one key to the program.
#[derive(Clone, Copy, Debug)]
enum Op {
    Key(u8),
    /// Resize, then `r`, so the program reports the size it sees.
    Resize(u16, u16),
}

#[derive(Debug)]
struct Iteration {
    /// Dispatch rows enqueued before this iteration's chasmd starts.
    rows: Vec<usize>,
    /// An earlier row enqueued again, which must stay one row.
    again: Option<usize>,
    kill: Kill,
    /// Reconnect the subject's viewer before typing.
    reattach: bool,
    /// Terminal ops while chasmd is down.
    ops: Vec<Op>,
}

#[derive(Debug)]
struct Plan {
    iterations: Vec<Iteration>,
    rows: usize,
    gated: BTreeSet<usize>,
    /// The dispatch child's script.
    script: String,
    /// What the dispatch child prints, in full.
    stdout: String,
    final_ops: Vec<Op>,
}

fn prompt(row: usize) -> String {
    format!("d{row}")
}

fn gate(gates: &Path, row: usize) -> PathBuf {
    gates.join(format!("gate-{row}"))
}

fn op(rng: &mut Rng) -> Op {
    if rng.chance(1, 5) {
        Op::Resize(rng.range(30, 120) as u16, rng.range(8, 40) as u16)
    } else {
        const KEYS: &[u8] = b"aamllsxyz0123";
        Op::Key(KEYS[rng.below(KEYS.len() as u64) as usize])
    }
}

impl Plan {
    fn new(seed: u64, iters: usize, gates: &Path) -> Self {
        let mut rng = Rng(seed);
        // Every run covers an accepted-only cut whose write the next chasmd
        // sends again, which a shim that didn't deduplicate would repeat.
        let forced = rng.below(iters as u64) as usize;
        // And one terminal round trip through the alternate screen, with a
        // resize on each screen.
        let forced_ops = rng.below(iters as u64) as usize;
        let mut iterations = Vec::new();
        let mut gated = BTreeSet::new();
        let mut next = 0;
        for i in 0..iters {
            let n = rng.range(1, 3) as usize;
            let rows: Vec<usize> = (next..next + n).collect();
            next += n;
            let kill = if i == forced || rng.chance(1, 6) {
                gated.insert(next - 1);
                Kill::AcceptedOnly {
                    release_while_down: i != forced && rng.chance(1, 2),
                }
            } else {
                match rng.below(4) {
                    0 => Kill::Immediately,
                    1 => Kill::AfterMicros(rng.below(40_000)),
                    2 => Kill::MidDispatch(rng.range(1, n as u64) as usize),
                    _ => Kill::AfterReady,
                }
            };
            let again =
                (rows[0] > 0 && rng.chance(1, 3)).then(|| rng.below(rows[0] as u64) as usize);
            let reattach = rng.chance(1, 4);
            let mut ops: Vec<Op> = (0..rng.range(1, 4)).map(|_| op(&mut rng)).collect();
            if i == forced_ops {
                let mut size = || (rng.range(30, 120) as u16, rng.range(8, 40) as u16);
                let (alt, main) = (size(), size());
                ops.splice(
                    0..0,
                    [
                        Op::Key(b'a'),
                        Op::Resize(alt.0, alt.1),
                        Op::Key(b'm'),
                        Op::Resize(main.0, main.1),
                    ],
                );
            }
            iterations.push(Iteration {
                rows,
                again,
                kill,
                reattach,
                ops,
            });
        }
        let final_ops = (0..3).map(|_| op(&mut rng)).collect();

        let mut stdout =
            String::from(r#"{"type":"system","subtype":"init","session_id":"chaos","uuid":"i0"}"#);
        stdout.push('\n');
        let mut script = stdout.clone();
        for row in 0..next {
            if gated.contains(&row) {
                script += &format!("### append {} go\n", gate(gates, row).display());
            }
            script += &format!(">>> {}", user_line(&prompt(row)));
            let json = format!(
                r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"ack {} héllo wörld ✓"}}}},"session_id":"chaos","uuid":"e{row}"}}"#,
                prompt(row)
            );
            let mut cuts: Vec<u64> = (0..rng.range(1, 3))
                .map(|_| rng.range(1, json.len() as u64))
                .collect();
            cuts.sort_unstable();
            cuts.dedup();
            let cuts: Vec<String> = cuts.iter().map(u64::to_string).collect();
            script += &format!("### split {} {json}\n", cuts.join(","));
            stdout += &json;
            stdout.push('\n');
        }
        // fake-claude exits 99 on a line it doesn't expect, so a duplicate
        // or reordered write kills the child.
        script += "### no-input 300\n### write $FAKE_CLAUDE_DIR/done \"\"\n### hang\n";
        Self {
            iterations,
            rows: next,
            gated,
            script,
            stdout,
            final_ops,
        }
    }

    /// Row `row`'s payload: its prompt line, padded past a pipe's capacity
    /// if gated. fake-claude compares parsed JSON, so padding is invisible.
    fn payload(&self, row: usize) -> String {
        let line = user_line(&prompt(row));
        if self.gated.contains(&row) {
            format!("{}{}\n", line.trim_end(), " ".repeat(GATED_PAD))
        } else {
            line
        }
    }
}

/// Prints how to reproduce a failure.
struct Context {
    seed: u64,
    iters: usize,
    iteration: Option<usize>,
    chasmd_log: PathBuf,
    /// The agents' stderr and shim logs, whose tails are printed too.
    logs: Vec<PathBuf>,
}

fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let tail: Vec<&str> = text.lines().rev().take(lines).collect();
    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
}

impl Drop for Context {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        eprintln!(
            "survival failed: {SEED_ENV}={} {ITERS_ENV}={} at iteration {:?}\n\
             chasmd stderr (last lines):\n{}",
            self.seed,
            self.iters,
            self.iteration,
            tail(&self.chasmd_log, 40)
        );
        for log in &self.logs {
            eprintln!("{}:\n{}", log.display(), tail(log, 10));
        }
    }
}

/// A process killed and reaped if the test fails while it runs.
struct Reaped(Child);

impl Reaped {
    fn pid(&self) -> u32 {
        self.0.id()
    }

    /// `kill -9`, then requires that it died of it rather than exiting.
    /// Returns once `env`'s lock is free, so a chasmd started next takes it.
    fn kill9(mut self, env: &Env) {
        self.0.kill().unwrap();
        let status = self.0.wait().unwrap();
        assert_eq!(
            status.signal(),
            Some(libc::SIGKILL),
            "chasmd exited: {status}"
        );
        env.wait_lock_free();
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A PTY shim running [`vt_program`] in chasmd's run tree.
struct Pty {
    dir: PathBuf,
    process: Reaped,
    socket: PathBuf,
    channel: String,
    session: String,
    run: String,
    child: ChildInfo,
}

impl Pty {
    fn start(env: &Env, session: &str) -> Self {
        let run = env.run(session);
        let dir = env.run_dir(session, &run);
        // `vt_program`'s name in this binary: its module path without the
        // crate's name.
        let (_, module) = module_path!().split_once("::").unwrap();
        let vt_program = format!("{module}::vt_program");
        let intent = Intent {
            session_id: session.into(),
            run_id: run.clone(),
            kind: ShimKind::Pty,
            run_token: session_dir::new_run_token().unwrap(),
            channel: env.paths.channel.to_string(),
            argv: [
                std::env::current_exe().unwrap().to_str().unwrap(),
                "--exact",
                vt_program.as_str(),
                "--ignored",
                "--nocapture",
            ]
            .map(String::from)
            .to_vec(),
            cwd: Some(dir.clone()),
            env: BTreeMap::from([(VT_ENV.to_owned(), "1".to_owned())]),
            size: Some((80, 24)),
            sync_markers: Vec::new(),
            redact: Vec::new(),
            scrollback: None,
            direnv_keys: Vec::new(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        let process = Reaped(
            Command::new(shim_bin())
                .arg("--pty")
                .arg(&dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let socket = env.paths.shim_socket_path(session, &run).unwrap();
        let channel = env.paths.channel.to_string();
        wait_until("the PTY shim to serve its child", || {
            serving(&socket, &channel, session, &run)
        });
        let child = session_dir::read_json(&dir, CHILD).unwrap().unwrap();
        Self {
            dir,
            process,
            socket,
            channel: env.paths.channel.to_string(),
            session: session.into(),
            run,
            child,
        }
    }

    fn viewer(&self) -> Viewer {
        Viewer::connect(&self.socket, &self.channel, &self.session, &self.run)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if !self.dir.join(EXIT).exists() {
            // SAFETY: no preconditions.
            unsafe { libc::kill(-self.child.pgid, libc::SIGKILL) };
        }
    }
}

#[derive(Default)]
struct View {
    screen: Option<Screen>,
    /// Why the connection ended.
    closed: Option<String>,
}

/// A direct viewer connection, as the UI makes. A thread applies frames as
/// they arrive, so the shim never finds it slow.
struct Viewer {
    stream: UnixStream,
    view: Arc<(Mutex<View>, Condvar)>,
}

impl Viewer {
    fn connect(socket: &Path, channel: &str, session: &str, run: &str) -> Self {
        let mut stream = UnixStream::connect(socket).unwrap();
        let hello = Request::Hello {
            protocol: PROTOCOL,
            channel: channel.into(),
            epoch: 0,
            role: Role::Viewer,
            frames: true,
            session_id: Some(session.into()),
            run_id: Some(run.into()),
            features: Features::EMPTY,
        };
        write_msg(&mut stream, &hello).unwrap();
        let view = Arc::new((Mutex::new(View::default()), Condvar::new()));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        std::thread::spawn({
            let view = view.clone();
            move || {
                let why = loop {
                    let frame = match read_msg::<Event>(&mut reader) {
                        Ok(Some(Event::Frame(frame))) => frame,
                        Ok(Some(Event::Refused { reason, detail, .. })) => {
                            break format!("refused: {reason:?} {detail}");
                        }
                        Ok(Some(Event::HelloAck { kind, .. })) if kind != ShimKind::Pty => {
                            break format!("not a PTY shim: {kind:?}");
                        }
                        Ok(Some(_)) => continue,
                        Ok(None) => break "closed".into(),
                        Err(e) => break e.to_string(),
                    };
                    let mut v = view.0.lock().unwrap();
                    let applied = match &mut v.screen {
                        Some(screen) => screen.apply(&frame).is_ok(),
                        None => {
                            v.screen = Screen::from_full(&frame);
                            v.screen.is_some()
                        }
                    };
                    if !applied {
                        v.closed = Some("a frame didn't follow the last one".into());
                        view.1.notify_all();
                        return;
                    }
                    view.1.notify_all();
                };
                view.0.lock().unwrap().closed = Some(why);
                view.1.notify_all();
            }
        });
        Self { stream, view }
    }

    fn send(&mut self, request: &Request) {
        write_msg(&mut self.stream, request).unwrap();
    }

    /// Waits until the screen satisfies `cond`, and returns it.
    fn wait(&self, what: &str, cond: impl Fn(&Screen) -> bool) -> Screen {
        let deadline = Instant::now() + TIMEOUT;
        let mut v = self.view.0.lock().unwrap();
        loop {
            if let Some(screen) = v.screen.as_ref().filter(|s| cond(s)) {
                return screen.clone();
            }
            if let Some(why) = &v.closed {
                panic!("viewer ended before {what}: {why}");
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {what}: {:#?}",
                v.screen.as_ref().map(Screen::text)
            );
            v = self.view.1.wait_timeout(v, left).unwrap().0;
        }
    }

    /// The screen so far. Panics if the connection ended.
    fn screen(&self) -> Option<Screen> {
        let v = self.view.0.lock().unwrap();
        if let Some(why) = &v.closed {
            panic!("viewer ended: {why}");
        }
        v.screen.clone()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A terminal under test and its uninterrupted reference, driven in step.
struct Terminals {
    subject: Pty,
    reference: Pty,
    subject_view: Viewer,
    reference_view: Viewer,
    /// Keys sent so far and the terminal size, which the program's marker
    /// shows.
    keys: u64,
    size: (u16, u16),
}

impl Terminals {
    fn start(env: &Env) -> Self {
        let subject = Pty::start(env, "tty-subject");
        let reference = Pty::start(env, "tty-reference");
        let (subject_view, reference_view) = (subject.viewer(), reference.viewer());
        let terminals = Self {
            subject,
            reference,
            subject_view,
            reference_view,
            keys: 0,
            size: (80, 24),
        };
        terminals.settle();
        terminals
    }

    /// Row 0 once the program has handled every key sent.
    fn marker(&self) -> String {
        format!("#{} {}x{}", self.keys, self.size.0, self.size.1)
    }

    fn apply(&mut self, op: Op) {
        let key = match op {
            Op::Key(key) => key,
            Op::Resize(cols, rows) => {
                for view in [&mut self.subject_view, &mut self.reference_view] {
                    view.send(&Request::Resize {
                        cols,
                        rows,
                        cell_width: 0,
                        cell_height: 0,
                    });
                }
                self.size = (cols, rows);
                b'r'
            }
        };
        for view in [&mut self.subject_view, &mut self.reference_view] {
            view.send(&Request::Input(InputEvent::key(
                Key::Char((key as char).to_string()),
                Mods::default(),
                None,
            )));
        }
        self.keys += 1;
        let screen = self.settle();
        assert_eq!(screen.size, self.size);
        match op {
            Op::Key(b'a') => assert!(screen.alt_screen, "{:?}", screen.text()),
            Op::Key(b'm') => assert!(!screen.alt_screen, "{:?}", screen.text()),
            _ => {}
        }
    }

    /// Waits for both programs to finish the last key and for both
    /// terminals to look the same, and returns the subject's screen.
    fn settle(&self) -> Screen {
        let marker = self.marker();
        let shows = |s: &Screen| s.row_text(0) == marker;
        self.subject_view.wait(&marker, shows);
        self.reference_view.wait(&marker, shows);
        // A frame may be rendered partway through the program's write.
        same_screens(&self.subject_view, &self.reference_view)
    }

    fn reattach(&mut self) {
        self.subject_view = self.subject.viewer();
        self.settle();
    }
}

/// A screen without what differs between connections.
fn content(screen: &Screen) -> Screen {
    Screen {
        stream_gen: 0,
        rev: 0,
        ..screen.clone()
    }
}

/// Waits until two viewers show the same terminal content.
fn same_screens(a: &Viewer, b: &Viewer) -> Screen {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (sa, sb) = (
            a.screen().map(|s| content(&s)),
            b.screen().map(|s| content(&s)),
        );
        if let (Some(sa), Some(sb)) = (&sa, &sb)
            && sa == sb
        {
            return sa.clone();
        }
        if Instant::now() >= deadline {
            panic!(
                "the terminal differs from the reference:\nsubject {:#?}\nreference {:#?}",
                sa, sb
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Every `req_id` is accepted at most once, then settled at most once, and
/// no payload is accepted under two `req_id`s: every prompt in this test is
/// unique.
fn check_in_log(records: &[InRecord]) -> Result<(), String> {
    let (mut accepted, mut settled, mut payloads) =
        (HashSet::new(), HashSet::new(), HashSet::new());
    for record in records {
        match record {
            InRecord::Accepted {
                req_id, payload, ..
            } => {
                if !accepted.insert(*req_id) {
                    return Err(format!("req_id {req_id:032x} accepted twice"));
                }
                if !payloads.insert(payload.clone()) {
                    let text = String::from_utf8_lossy(&payload[..payload.len().min(120)]);
                    return Err(format!("payload accepted twice: {text}"));
                }
            }
            InRecord::Written { req_id, .. } | InRecord::Failed { req_id, .. } => {
                if !accepted.contains(req_id) {
                    return Err(format!("req_id {req_id:032x} settled before accepted"));
                }
                if !settled.insert(*req_id) {
                    return Err(format!("req_id {req_id:032x} settled twice"));
                }
            }
        }
    }
    Ok(())
}

fn in_log(dir: &Path) -> Vec<InRecord> {
    session_dir::scan_log(&dir.join(IN_LOG)).unwrap().records
}

fn accepted(records: &[InRecord], req_id: u128) -> bool {
    records
        .iter()
        .any(|r| matches!(r, InRecord::Accepted { req_id: id, .. } if *id == req_id))
}

fn written(records: &[InRecord], req_id: u128) -> bool {
    records
        .iter()
        .any(|r| matches!(r, InRecord::Written { req_id: id, .. } if *id == req_id))
}

/// `can_use_tool` requests on the run's complete stdout lines that no
/// `control_response` written to its stdin answers.
fn pending_approvals(dir: &Path) -> BTreeSet<String> {
    let out = fs::read(dir.join(OUT)).unwrap_or_default();
    let log = in_log(dir);
    let state = fold(&out, &log);
    let complete = state.out_complete as usize;
    let json = |line: &[u8]| -> serde_json::Value {
        serde_json::from_slice(line)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(line)))
    };
    let mut pending = BTreeSet::new();
    for line in out[..complete]
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
    {
        let v = json(line);
        if v["type"] == "control_request" && v["request"]["subtype"] == "can_use_tool" {
            pending.insert(v["request_id"].as_str().unwrap().to_owned());
        }
    }
    for record in &log {
        if let InRecord::Accepted {
            req_id, payload, ..
        } = record
            && state.evidence(*req_id) == outbox::Evidence::Written
        {
            for line in payload.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
                let v = json(line);
                if v["type"] == "control_response" {
                    pending.remove(v["response"]["request_id"].as_str().unwrap());
                }
            }
        }
    }
    pending
}

/// Opens gate `path` for the child blocked on it, and waits for its line.
fn release(path: &Path) {
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // Non-blocking, so opening doesn't wait for the writer; the writer's
    // open returns once this reader exists.
    // SAFETY: `cpath` is a valid C string.
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK) };
    assert!(
        fd >= 0,
        "open {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    // SAFETY: `fd` is open and owned here.
    let mut file = unsafe { <fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) };
    let mut got = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while !got.ends_with(b"\n") {
        let mut buf = [0; 16];
        match file.read(&mut buf) {
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("read {}: {e}", path.display()),
        }
        assert!(
            Instant::now() < deadline,
            "the child never reached {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The original processes of the run, checked after every chasmd death.
struct Survivors<'a> {
    agents: [&'a mut Shim; 2],
    children: Vec<(String, ChildInfo)>,
    /// What the dispatch child prints in full.
    dispatch_stdout: &'a str,
}

impl Survivors<'_> {
    /// The children are alive and the same processes, their shims run,
    /// neither agent's `in.log` repeats a write, and the dispatch child's
    /// stdout is spooled as printed, so far.
    fn check(&mut self, terminals: &mut Terminals) {
        for shim in &self.agents {
            if let Err(e) = check_in_log(&in_log(&shim.dir)) {
                panic!("{}: {e}", shim.session);
            }
        }
        let out = fs::read(self.agents[1].dir.join(OUT)).unwrap_or_default();
        assert!(
            self.dispatch_stdout.as_bytes().starts_with(&out),
            "the dispatch stdout diverged: {}",
            String::from_utf8_lossy(&out)
        );
        for (what, child) in &self.children {
            let info = sample::proc(child.pid)
                .unwrap_or_else(|| panic!("{what} child {} is gone", child.pid));
            assert!(!info.zombie, "{what} child {} exited", child.pid);
            assert_eq!(info.start_us, child.start_us, "{what} child was replaced");
        }
        for shim in &mut self.agents {
            assert!(
                shim.process.try_wait().unwrap().is_none(),
                "agent shim exited"
            );
            assert!(!shim.dir.join(EXIT).exists());
        }
        for pty in [&mut terminals.subject, &mut terminals.reference] {
            assert!(
                pty.process.0.try_wait().unwrap().is_none(),
                "PTY shim exited"
            );
        }
    }
}

/// Polls `dir`'s `in.log` fast, for the kill points that race chasmd, until
/// its intact records satisfy `cond`. It is parsed again only when it has
/// grown.
fn spin_in_log(dir: &Path, what: &str, cond: impl Fn(&[InRecord]) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    let mut valid = None;
    loop {
        let len = fs::metadata(dir.join(IN_LOG)).map_or(0, |m| m.len());
        if valid != Some(len) {
            let scan = session_dir::scan_log::<InRecord>(&dir.join(IN_LOG)).unwrap();
            if cond(&scan.records) {
                return;
            }
            valid = Some(scan.valid_len);
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_micros(500));
    }
}

fn accepted_count(records: &[InRecord]) -> usize {
    records
        .iter()
        .filter(|r| matches!(r, InRecord::Accepted { .. }))
        .count()
}

/// The status of every dispatch row, by prompt.
fn statuses(env: &Env) -> BTreeMap<String, outbox::Status> {
    outbox::summaries(&env.db())
        .unwrap()
        .into_iter()
        .map(|row| {
            (
                row.intent_id.rsplit(':').next().unwrap().to_owned(),
                row.status,
            )
        })
        .collect()
}

#[test]
fn chasmd_kill_9_loop() {
    let seed = std::env::var(SEED_ENV).map_or_else(
        |_| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
        },
        |s| s.parse().expect("CHASM_SURVIVAL_SEED is a u64"),
    );
    let iters = std::env::var(ITERS_ENV).map_or(DEFAULT_ITERS, |s| {
        s.parse().expect("CHASM_SURVIVAL_ITERS is a count")
    });
    assert!(iters > 0);
    let env = Env::new();
    let mut ctx = Context {
        seed,
        iters,
        iteration: None,
        chasmd_log: env.chasmd_log(),
        logs: Vec::new(),
    };
    eprintln!("survival: {SEED_ENV}={seed} {ITERS_ENV}={iters}");
    let gates = env.home.path().join("gates");
    fs::create_dir(&gates).unwrap();
    let plan = Plan::new(seed, iters, &gates);
    for &row in &plan.gated {
        let path = std::ffi::CString::new(gate(&gates, row).as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is a valid C string.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }

    // The approval agent: its first two lines bootstrap the turn, the third
    // answers the approval. A partial line follows the request until then.
    let stock = fs::read_to_string(scenario::dir("approval-pending").join("script-0")).unwrap();
    let mut approval_script = String::new();
    for line in stock.lines() {
        approval_script += line;
        approval_script.push('\n');
        if line.contains(r#""subtype":"can_use_tool""#) {
            approval_script += r#"### raw "{\"type\":\"stream_event\",\"uuid\":\"partial\",""#;
            approval_script.push('\n');
        } else if line.starts_with(r#">>> {"type":"control_response""#) {
            approval_script += r#"### raw "\"event\":{\"type\":\"ping\"}}\n""#;
            approval_script.push('\n');
        }
    }
    let inputs: Vec<String> = stock
        .lines()
        .filter_map(|l| l.strip_prefix(">>> "))
        .map(|l| format!("{l}\n"))
        .collect();
    let [init, list, approve] = inputs.as_slice() else {
        panic!("the approval-pending scenario changed: {inputs:?}");
    };
    let (sa, sd) = ("sa", "sd");
    let (run_a, run_d) = (env.run("approval"), env.run("dispatch"));
    let mut approval = env.shim(sa, &run_a, &approval_script);
    let mut dispatch = env.shim(sd, &run_d, &plan.script);
    for shim in [&approval, &dispatch] {
        ctx.logs
            .extend(["err.bin", "shim.log"].map(|f| shim.dir.join(f)));
    }
    let mut terminals = Terminals::start(&env);
    let children = vec![
        ("approval".to_owned(), approval.child()),
        ("dispatch".to_owned(), dispatch.child()),
        (
            "subject terminal".to_owned(),
            terminals.subject.child.clone(),
        ),
        (
            "reference terminal".to_owned(),
            terminals.reference.child.clone(),
        ),
    ];
    let (pid_a, pid_d) = (children[0].1.pid, children[1].1.pid);
    let ttys = [&terminals.subject, &terminals.reference].map(|t| (t.run.clone(), t.child.pid));

    let mut last_epoch = 0;
    // A chasmd that reached recovery's end: both agents and both terminals
    // are attached, to their original children, under a higher epoch, and
    // the approval is still pending.
    let mut check_ready = |status: &Status, approval_dir: &Path| {
        assert!(
            status.epoch > last_epoch,
            "epoch {} after {last_epoch}",
            status.epoch
        );
        last_epoch = status.epoch;
        for (run, pid) in [(&run_a, pid_a), (&run_d, pid_d)] {
            assert_eq!(
                run_state(status, run).state,
                RunState::Attached { child_pid: pid },
                "{status:#?}"
            );
        }
        for (run, pid) in &ttys {
            let tty = run_state(status, run);
            assert_eq!(
                (tty.state, tty.kind),
                (RunState::Attached { child_pid: *pid }, Some(ShimKind::Pty)),
                "{status:#?}"
            );
        }
        assert_eq!(
            pending_approvals(approval_dir),
            BTreeSet::from([APPROVAL.to_owned()])
        );
        let out = fs::read(approval_dir.join(OUT)).unwrap();
        assert!(!out.ends_with(b"\n"), "the partial line is gone");
    };

    // Start the approval turn under a first chasmd.
    env.enqueue(sa, &run_a, "init", init);
    env.enqueue(sa, &run_a, "list", list);
    let chasmd = Reaped(env.chasmd());
    let status = env.ready(chasmd.pid());
    wait_until("the approval request", || {
        fs::read(approval.dir.join(OUT)).is_ok_and(|o| o.ends_with(b"\"partial\","))
    });
    check_ready(&status, &approval.dir);
    chasmd.kill9(&env);

    let dispatch_req = |row: usize| outbox::req_id(&IntentId::dispatch(sd, &run_d, &prompt(row)));
    let mut survivors = Survivors {
        agents: [&mut approval, &mut dispatch],
        children,
        dispatch_stdout: &plan.stdout,
    };
    let mut counts = BTreeMap::<&str, usize>::new();
    for (i, it) in plan.iterations.iter().enumerate() {
        ctx.iteration = Some(i);
        let dir = survivors.agents[1].dir.clone();
        for &row in &it.rows {
            env.enqueue(sd, &run_d, &prompt(row), &plan.payload(row));
        }
        if let Some(row) = it.again {
            let before = statuses(&env);
            env.enqueue(sd, &run_d, &prompt(row), &plan.payload(row));
            assert_eq!(
                statuses(&env),
                before,
                "the same trigger changed the outbox"
            );
        }
        let base = accepted_count(&in_log(&dir));
        let chasmd = Reaped(env.chasmd());
        let label = match it.kill {
            Kill::Immediately => "immediately",
            Kill::AfterMicros(us) => {
                std::thread::sleep(Duration::from_micros(us));
                "after a delay"
            }
            Kill::MidDispatch(k) => {
                // The iteration's new rows are sent by every chasmd that
                // gets far enough, so `k` more writes always arrive.
                spin_in_log(&dir, "a dispatch", |log| accepted_count(log) >= base + k);
                "mid-dispatch"
            }
            Kill::AfterReady => {
                let status = env.ready(chasmd.pid());
                check_ready(&status, &survivors.agents[0].dir);
                "after ready"
            }
            Kill::AcceptedOnly { .. } => {
                let req = dispatch_req(*it.rows.last().unwrap());
                spin_in_log(&dir, "the gated write to be accepted", |log| {
                    accepted(log, req)
                });
                assert!(!written(&in_log(&dir), req), "the gated write was written");
                "accepted only"
            }
        };
        *counts.entry(label).or_default() += 1;
        chasmd.kill9(&env);
        survivors.check(&mut terminals);

        if let Kill::AcceptedOnly { release_while_down } = it.kill {
            let row = *it.rows.last().unwrap();
            assert_eq!(env.outbox_status(&prompt(row)), outbox::Status::Pending);
            if release_while_down {
                release(&gate(&gates, row));
                wait_until("the gated write", || {
                    written(&in_log(&dir), dispatch_req(row))
                });
            }
        }

        // Terminals stay interactive with chasmd down.
        if it.reattach {
            terminals.reattach();
        }
        for &op in &it.ops {
            terminals.apply(op);
        }

        if let Kill::AcceptedOnly {
            release_while_down: false,
        } = it.kill
        {
            // The next chasmd finds the write accepted and waits for the shim
            // to report it, without writing it again.
            let row = *it.rows.last().unwrap();
            let chasmd = Reaped(env.chasmd());
            let status = env.ready(chasmd.pid());
            check_ready(&status, &survivors.agents[0].dir);
            let entry = status
                .outbox
                .iter()
                .find(|e| e.intent_id.ends_with(&format!(":{}", prompt(row))))
                .unwrap();
            assert!(
                entry.status == outbox::Status::Pending && entry.awaiting_ack,
                "{entry:?}"
            );
            release(&gate(&gates, row));
            wait_until("the awaited write", || {
                env.outbox_status(&prompt(row)) == outbox::Status::Written
            });
            chasmd.kill9(&env);
            survivors.check(&mut terminals);
        }
    }
    ctx.iteration = None;

    // A last chasmd settles every row; the approval is still pending.
    let chasmd = Reaped(env.chasmd());
    let status = env.ready(chasmd.pid());
    check_ready(&status, &survivors.agents[0].dir);
    wait_until("every dispatch row", || {
        let statuses = statuses(&env);
        (0..plan.rows).all(|row| statuses.get(&prompt(row)) == Some(&outbox::Status::Written))
    });
    let dispatch_dir = survivors.agents[1].dir.clone();
    wait_until("the dispatch child to read every prompt", || {
        survivors.agents[1].fake.path().join("done").exists()
    });
    let records = in_log(&dispatch_dir);
    let expected: BTreeSet<u128> = (0..plan.rows).map(dispatch_req).collect();
    let logged: BTreeSet<u128> = records.iter().map(InRecord::req_id).collect();
    assert_eq!(logged, expected);
    assert!(
        expected
            .iter()
            .all(|&r| accepted(&records, r) && written(&records, r))
    );
    let out = fs::read(dispatch_dir.join(OUT)).unwrap();
    assert_eq!(String::from_utf8_lossy(&out), plan.stdout);
    let approval_dir = survivors.agents[0].dir.clone();
    assert_eq!(
        pending_approvals(&approval_dir),
        BTreeSet::from([APPROVAL.to_owned()])
    );
    let out = fs::read_to_string(approval_dir.join(OUT)).unwrap();
    assert!(
        !out.contains(r#""type":"result""#),
        "the turn finished: {out}"
    );
    chasmd.kill9(&env);
    survivors.check(&mut terminals);

    // Answering it once, across one more kill, completes the turn.
    let approve_intent = IntentId::approve(sa, &run_a, APPROVAL);
    for _ in 0..2 {
        outbox::enqueue(
            &env.db(),
            &approve_intent,
            sa,
            &run_a,
            "control",
            approve.as_bytes(),
            0,
        )
        .unwrap();
    }
    let chasmd = Reaped(env.chasmd());
    let answer = outbox::req_id(&approve_intent);
    spin_in_log(&approval_dir, "the answer to be accepted", |log| {
        accepted(log, answer)
    });
    chasmd.kill9(&env);
    survivors.check(&mut terminals);
    let chasmd = Reaped(env.chasmd());
    let status = env.ready(chasmd.pid());
    assert_eq!(
        run_state(&status, &run_a).state,
        RunState::Attached { child_pid: pid_a }
    );
    wait_until("the end of the turn", || {
        fs::read_to_string(approval_dir.join(OUT)).is_ok_and(|o| o.contains(r#""type":"result""#))
    });
    assert_eq!(statuses(&env).get(APPROVAL), Some(&outbox::Status::Written));
    assert!(pending_approvals(&approval_dir).is_empty());
    survivors.check(&mut terminals);

    // Further output, then a fresh attach, match the reference.
    for &op in &plan.final_ops {
        terminals.apply(op);
    }
    let (fresh_subject, fresh_reference) =
        (terminals.subject.viewer(), terminals.reference.viewer());
    let marker = terminals.marker();
    fresh_subject.wait("a full frame", |s| s.row_text(0).starts_with(&marker));
    same_screens(&fresh_subject, &fresh_reference);
    same_screens(&fresh_subject, &terminals.reference_view);
    survivors.check(&mut terminals);
    drop(chasmd);
    eprintln!("survival: {iters} kills: {counts:?}");
}

/// The terminal program both PTY shims run. Its output depends only on the
/// keys it reads and the terminal size: each key draws something, possibly
/// switching screens, and then a marker `#<keys> <cols>x<rows>` on row 0.
#[test]
#[ignore = "a terminal program the survival test runs on its PTY shims"]
fn vt_program() {
    if std::env::var_os(VT_ENV).is_none() {
        return;
    }
    // SAFETY: fd 0 is the PTY; `raw` is a valid termios.
    unsafe {
        let mut raw = std::mem::zeroed::<libc::termios>();
        assert_eq!(libc::tcgetattr(0, &mut raw), 0);
        libc::cfmakeraw(&mut raw);
        assert_eq!(libc::tcsetattr(0, libc::TCSANOW, &raw), 0);
    }
    let mut out = std::io::stdout().lock();
    let mut input = std::io::stdin().lock();
    let size = || {
        // SAFETY: `ws` is a valid winsize for TIOCGWINSZ to fill.
        unsafe {
            let mut ws = std::mem::zeroed::<libc::winsize>();
            libc::ioctl(0, libc::TIOCGWINSZ, &mut ws);
            (ws.ws_col, ws.ws_row)
        }
    };
    let marker = |n: u64| {
        let (cols, rows) = size();
        format!("\x1b7\x1b[1;1H\x1b[2K#{n} {cols}x{rows}\x1b8")
    };
    // Clears what the test harness printed.
    let mut first =
        String::from("\x1b[2J\x1b[3J\x1b[H\x1b]0;vt-chaos\x07\r\n\x1b[1;32mMAIN\x1b[0m\r\n");
    first += &marker(0);
    out.write_all(first.as_bytes()).unwrap();
    out.flush().unwrap();
    for n in 1.. {
        let mut key = [0; 1];
        if input.read(&mut key).unwrap() == 0 {
            return;
        }
        let mut draw = match key[0] {
            b'a' => format!("\x1b[?1049h\x1b[H\x1b[2J\r\n\x1b[44mALT {n}\x1b[0m\r\n"),
            b'm' => "\x1b[?1049l".into(),
            b'l' => (0..3)
                .map(|j| format!("\x1b[3{}mline {n}.{j}\x1b[0m\r\n", (n + j) % 8))
                .collect(),
            b's' => format!(
                "\x1b7\x1b[{};{}H\x1b[1;4mSAVED{n}\x1b[0m\x1b8",
                2 + n % 5,
                1 + n % 17
            ),
            b'r' => String::new(),
            c => format!("\x1b[3{}m{}\x1b[0m", n % 8, c as char),
        };
        draw += &marker(n);
        out.write_all(draw.as_bytes()).unwrap();
        out.flush().unwrap();
    }
}

#[test]
fn in_log_check_finds_duplicates() {
    let accept = |req_id, payload: &[u8]| InRecord::Accepted {
        req_id,
        epoch: 1,
        out_offset: 0,
        obs_seq: 0,
        wall_ms: 0,
        payload: payload.to_vec(),
    };
    let written = |req_id| InRecord::Written { req_id, obs_seq: 0 };
    assert!(check_in_log(&[accept(1, b"a"), written(1), accept(2, b"b")]).is_ok());
    assert!(check_in_log(&[accept(1, b"a"), accept(1, b"a")]).is_err());
    assert!(check_in_log(&[accept(1, b"a"), accept(2, b"a")]).is_err());
    assert!(check_in_log(&[written(1), written(1)]).is_err());
}
