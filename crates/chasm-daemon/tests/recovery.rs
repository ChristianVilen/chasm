//! Recovery against real `chasm-shim` processes running `fake-claude`, and
//! fabricated run directories for states a live shim can't be put in on
//! demand. Covers every row of the run table and the outbox table, the
//! singleton, and `kill -9` of chasmd.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chasm_claude_rpc::scenario;
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_daemon::ctl::{self, Phase, RunState, RunStatus, Status};
use chasm_daemon::outbox::{self, IntentId};
use chasm_daemon::recovery::{InterruptReason, LIFE_LOG, LifeRecord, run_dir};
use chasm_daemon::{Daemon, db, seal};
use chasm_shim::procs;
use chasm_shim::session_dir::{
    self, ABANDONED, CHILD, ChildInfo, EXIT, ExitInfo, IN_LOG, INTENT, InRecord, Intent,
};
use chasm_shim_protocol::{
    Event, PROTOCOL, Request, Role, WriteState, encode_msg, read_msg, write_msg,
};
use rusqlite::Connection;

const TIMEOUT: Duration = Duration::from_secs(20);

fn shim_bin() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| scenario::cargo_bin("chasm-shim", "chasm-shim", "CHASM_SHIM_BIN"))
}

fn uid() -> u32 {
    // SAFETY: no preconditions.
    unsafe { libc::geteuid() }
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `pid` is a live, non-zombie process.
fn alive(pid: i32) -> bool {
    procs::proc_info(pid).is_some_and(|p| !p.zombie)
}

/// A user message line as chasm would send it.
fn user_line(text: &str) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","message":{{"role":"user","content":"{text}"}}}}"#
    ) + "\n"
}

/// A data home and channel of its own, removed with the test.
struct Env {
    home: tempfile::TempDir,
    paths: ChannelPaths,
}

impl Env {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let channel = format!(
            "test-gd-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse(&channel).unwrap(), home.path(), uid());
        Self { home, paths }
    }

    /// A run ID unique to this test, as real run IDs are: recovery finds a
    /// run's leftover processes by it.
    fn run(&self, name: &str) -> String {
        format!("{name}-{}", self.paths.channel)
    }

    fn run_dir(&self, session: &str, run: &str) -> PathBuf {
        let dir = run_dir(&self.paths, session, run);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn db(&self) -> Connection {
        fs::create_dir_all(&self.paths.data_dir).unwrap();
        db::open(&self.paths.data_dir.join(db::DB_FILE)).unwrap()
    }

    fn enqueue(&self, session: &str, run: &str, prompt: &str, payload: &str) -> outbox::Row {
        outbox::enqueue(
            &self.db(),
            &IntentId::dispatch(session, run, prompt),
            session,
            run,
            "user",
            payload.as_bytes(),
            0,
        )
        .unwrap()
    }

    /// The status of the row of `prompt`; prompts are unique within a test.
    fn outbox_status(&self, prompt: &str) -> outbox::Status {
        let suffix = format!(":{prompt}");
        outbox::summaries(&self.db())
            .unwrap()
            .into_iter()
            .find(|row| row.intent_id.ends_with(&suffix))
            .unwrap_or_else(|| panic!("no row for {prompt}"))
            .status
    }

    /// Starts, recovers and returns an in-process daemon.
    fn daemon(&self) -> Daemon {
        let daemon = Daemon::start(self.paths.clone()).unwrap();
        daemon.recover();
        daemon
    }

    /// Writes `intent.json` for a run that runs fake-claude with `script`.
    fn intent(&self, session: &str, run: &str, script: &str) -> (PathBuf, tempfile::TempDir) {
        let fake = tempfile::tempdir().unwrap();
        fs::write(fake.path().join("script-0"), script).unwrap();
        let dir = self.run_dir(session, run);
        let intent = Intent {
            session_id: session.into(),
            run_id: run.into(),
            channel: self.paths.channel.to_string(),
            argv: vec![scenario::fake_claude().to_str().unwrap().into()],
            cwd: Some(fake.path().to_owned()),
            env: BTreeMap::from([(
                "FAKE_CLAUDE_DIR".to_owned(),
                fake.path().to_str().unwrap().to_owned(),
            )]),
            size: None,
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        (dir, fake)
    }

    /// Starts a real shim for a run of fake-claude playing `script`.
    fn shim(&self, session: &str, run: &str, script: &str) -> Shim {
        let (dir, fake) = self.intent(session, run, script);
        let process = Command::new(shim_bin())
            .arg("--agent")
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let socket = self.paths.shim_socket_path(session).unwrap();
        let shim = Shim {
            dir,
            _fake: fake,
            process,
            socket,
            channel: self.paths.channel.to_string(),
            session: session.into(),
        };
        wait_until("the shim's socket", || {
            UnixStream::connect(&shim.socket).is_ok()
        });
        shim
    }

    /// Runs the chasmd binary on this channel.
    fn chasmd(&self) -> Child {
        Command::new(env!("CARGO_BIN_EXE_chasmd"))
            .env("HOME", self.home.path())
            .env("CHASM_CHANNEL", self.paths.channel.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn status(&self) -> Option<Status> {
        match ctl::request(&self.paths, &ctl::Request::Status) {
            Ok(ctl::Response::Status(status)) => Some(status),
            _ => None,
        }
    }

    /// Waits for the chasmd with `pid` to finish recovery.
    fn ready(&self, pid: u32) -> Status {
        let mut ready = None;
        wait_until("chasmd to recover", || {
            ready = self
                .status()
                .filter(|s| s.pid == pid && s.phase == Phase::Ready);
            ready.is_some()
        });
        ready.unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.paths.runtime_dir);
    }
}

fn run_state(status: &Status, run: &str) -> RunStatus {
    status
        .runs
        .iter()
        .find(|r| r.run_id == run)
        .unwrap_or_else(|| panic!("no run {run} in {status:?}"))
        .clone()
}

struct Shim {
    dir: PathBuf,
    _fake: tempfile::TempDir,
    process: Child,
    socket: PathBuf,
    channel: String,
    session: String,
}

impl Shim {
    fn child(&self) -> ChildInfo {
        session_dir::read_json(&self.dir, CHILD).unwrap().unwrap()
    }

    /// Connects as a controller with `epoch`, as an earlier chasmd would.
    fn controller(&self, epoch: u64) -> (UnixStream, BufReader<UnixStream>) {
        let mut stream = UnixStream::connect(&self.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        let hello = Request::Hello {
            protocol: PROTOCOL,
            channel: self.channel.clone(),
            epoch,
            role: Role::Controller,
            frames: false,
            session_id: Some(self.session.clone()),
        };
        write_msg(&mut stream, &hello).unwrap();
        let mut conn = (stream, reader);
        assert!(matches!(next(&mut conn), Event::HelloAck { .. }));
        conn
    }

    fn in_log(&self) -> Vec<InRecord> {
        session_dir::scan_log(&self.dir.join(IN_LOG))
            .unwrap()
            .records
    }

    fn wait_exit(&mut self) {
        wait_until("the shim to exit", || {
            self.process.try_wait().unwrap().is_some()
        });
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        if let Ok(Some(child)) = session_dir::read_json::<ChildInfo>(&self.dir, CHILD)
            && !self.dir.join(EXIT).exists()
        {
            // SAFETY: no preconditions.
            unsafe { libc::kill(-child.pgid, libc::SIGKILL) };
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn next(conn: &mut (UnixStream, BufReader<UnixStream>)) -> Event {
    read_msg(&mut conn.1).unwrap().expect("connection open")
}

fn write(conn: &mut (UnixStream, BufReader<UnixStream>), row: &outbox::Row) {
    let request = Request::Write {
        req_id: row.req_id,
        bytes: row.payload.clone(),
    };
    write_msg(&mut conn.0, &request).unwrap();
}

/// Waits for a `WriteAck` of `req_id` with `state`.
fn ack(conn: &mut (UnixStream, BufReader<UnixStream>), req_id: u128, state: WriteState) {
    loop {
        if let Event::WriteAck {
            req_id: id,
            state: s,
        } = next(conn)
            && id == req_id
            && s == state
        {
            return;
        }
    }
}

/// `Accepted` records per `req_id`.
fn accepted_counts(records: &[InRecord]) -> HashMap<u128, usize> {
    let mut counts = HashMap::new();
    for record in records {
        if let InRecord::Accepted { req_id, .. } = record {
            *counts.entry(*req_id).or_default() += 1;
        }
    }
    counts
}

fn life(dir: &Path) -> Vec<LifeRecord> {
    session_dir::scan_log(&dir.join(LIFE_LOG)).unwrap().records
}

/// A process in a group of its own, standing in for a child.
fn sleeper(env: &[(&str, &str)]) -> Child {
    Command::new("/bin/sleep")
        .arg("60")
        .envs(env.iter().copied())
        .process_group(0)
        .spawn()
        .unwrap()
}

// Run table, row 1: lock held.
#[test]
fn held_lock_attaches_with_a_new_epoch() {
    let env = Env::new();
    let shim = env.shim("s1", &env.run("r1"), "### hang\n");
    let daemon = env.daemon();
    assert_eq!(daemon.epoch(), 1);
    let status = daemon.status();
    assert_eq!(status.phase, Phase::Ready);
    assert!(status.scheduler_enabled);
    assert_eq!(
        run_state(&status, &env.run("r1")).state,
        RunState::Attached {
            child_pid: shim.child().pid
        }
    );
    drop(daemon);
    let daemon = env.daemon();
    assert_eq!(daemon.epoch(), 2);
    assert!(matches!(
        run_state(&daemon.status(), &env.run("r1")).state,
        RunState::Attached { .. }
    ));
    assert!(alive(shim.child().pid));

    // Fenced while the shim lives on, as by an attach to the session's
    // socket for another of its runs: chasmd attaches again.
    let mut other = shim.controller(daemon.epoch());
    loop {
        if let Event::Refused {
            reason: chasm_shim_protocol::Refusal::Fenced,
            ..
        } = next(&mut other)
        {
            break;
        }
    }
    assert!(matches!(
        run_state(&daemon.status(), &env.run("r1")).state,
        RunState::Attached { .. }
    ));
}

// Run table, row 2: lock free, no child.json. Also the orphan a shim leaves
// if it dies between spawning its child and writing child.json.
#[test]
fn spawn_failed_pauses_and_ends_an_unrecorded_child() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, fake) = env.intent("s1", &run, "### hang\n");
    let mut orphan = Command::new(scenario::fake_claude())
        .env("FAKE_CLAUDE_DIR", fake.path())
        .env(session_dir::RUN_ID_ENV, &run)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("fake-claude to start", || {
        fake.path().join("record-0").exists()
    });
    env.enqueue("s1", &run, "p1", &user_line("hi"));

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &run);
    assert_eq!(status.state, RunState::SpawnFailed);
    assert_eq!(status.signaled, [orphan.id() as i32]);
    let exit = orphan.wait().unwrap();
    assert_eq!(exit.signal(), Some(libc::SIGTERM));
    // No shim recorded a child, so none was written to.
    assert_eq!(env.outbox_status("p1"), outbox::Status::Unsent);
    assert!(dir.join(INTENT).exists(), "the run is kept");
    assert_eq!(
        daemon
            .shared()
            .with_db(|db| seal::ended(db, "s1", &run).unwrap()),
        Some(seal::End::SpawnFailed)
    );
    drop(daemon);
    let status = run_state(&env.daemon().status(), &run);
    assert_eq!(status.state, RunState::SpawnFailed);
    assert!(status.signaled.is_empty(), "handled once");

    // A shim that reaches the run only now, as one started just before its
    // chasmd died would, refuses it instead of starting a child.
    assert!(dir.join(ABANDONED).exists());
    let late = Command::new(shim_bin())
        .arg("--agent")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!late.success());
    assert!(!dir.join(CHILD).exists());
}

// Run table, row 3: the shim crashed on this boot.
#[test]
fn crashed_shim_ends_its_child_and_records_the_interruption() {
    let env = Env::new();
    let mut shim = env.shim("s1", &env.run("r1"), "### hang\n");
    let child = shim.child();
    shim.process.kill().unwrap();
    shim.wait_exit();
    assert!(alive(child.pid), "the child outlives its shim");

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert!(status.signaled.contains(&child.pid), "{status:?}");
    wait_until("the child to end", || !alive(child.pid));
    let records = life(&shim.dir);
    assert!(
        matches!(
            records.as_slice(),
            [LifeRecord::Interrupted {
                reason: InterruptReason::ShimCrash,
                epoch: 1,
                ..
            }]
        ),
        "{records:?}"
    );
    assert!(shim.dir.join(CHILD).exists(), "files are kept");
    drop(daemon);
    let daemon = env.daemon();
    assert_eq!(
        run_state(&daemon.status(), &env.run("r1")).state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert_eq!(life(&shim.dir).len(), 1, "recorded once");
}

/// A run directory whose shim died, with `child.json` describing `child`.
fn fabricated(env: &Env, run: &str, child: ChildInfo) -> PathBuf {
    let dir = env.run_dir("s1", run);
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    dir
}

// Run table, row 3: a run from an earlier boot is never signaled.
#[test]
fn run_from_another_boot_is_not_signaled() {
    let env = Env::new();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let start_us = procs::proc_info(pid).unwrap().start_us;
    let dir = fabricated(
        &env,
        &env.run("r1"),
        ChildInfo {
            pid,
            pgid: pid,
            boot_uuid: "00000000-0000-0000-0000-000000000000".into(),
            start_us,
            run_id: env.run("r1"),
        },
    );
    let status = run_state(&env.daemon().status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::HostRestart
        }
    );
    assert!(status.signaled.is_empty());
    assert!(sleeper.try_wait().unwrap().is_none(), "not signaled");
    assert_eq!(life(&dir).len(), 1);
    sleeper.kill().unwrap();
}

// Run table, row 3: a group whose leader isn't the recorded process is
// never signaled.
#[test]
fn reused_pid_is_not_signaled() {
    let env = Env::new();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let start_us = procs::proc_info(pid).unwrap().start_us;
    fabricated(
        &env,
        &env.run("r1"),
        ChildInfo {
            pid,
            pgid: pid,
            boot_uuid: procs::boot_session_uuid().unwrap(),
            start_us: start_us - 1,
            run_id: env.run("r1"),
        },
    );
    let status = run_state(&env.daemon().status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert!(status.signaled.is_empty(), "{status:?}");
    assert!(sleeper.try_wait().unwrap().is_none(), "not signaled");
    sleeper.kill().unwrap();
}

// Run table, row 4: the child exited.
#[test]
fn exited_run_is_sealed_and_kept() {
    let env = Env::new();
    let mut shim = env.shim("s1", &env.run("r1"), "### exit 7\n");
    shim.wait_exit();
    let daemon = env.daemon();
    let exited = RunState::Exited {
        status: Some(7),
        signal: None,
    };
    assert_eq!(run_state(&daemon.status(), &env.run("r1")).state, exited);
    assert!(shim.dir.join(EXIT).exists());
    assert!(life(&shim.dir).is_empty());
    drop(daemon);
    assert_eq!(
        run_state(&env.daemon().status(), &env.run("r1")).state,
        exited
    );
}

// Outbox table, every row whose shim is dead, including a run with no
// directory at all.
#[test]
fn dead_run_rows_are_settled_from_in_log() {
    let env = Env::new();
    let dir = env.run_dir("s1", &env.run("r1"));
    let child = ChildInfo {
        pid: 1,
        pgid: 1,
        boot_uuid: String::new(),
        start_us: 0,
        run_id: env.run("r1"),
    };
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    let exit = ExitInfo {
        status: Some(0),
        signal: None,
        final_offset: 0,
    };
    session_dir::write_json_atomic(&dir, EXIT, &exit).unwrap();
    let row = |p: &str| env.enqueue("s1", &env.run("r1"), p, &user_line(p));
    let (written, failed, accepted) = (row("w"), row("f"), row("a"));
    row("m");
    env.enqueue("s2", &env.run("r-gone"), "gone", "x");
    let accept = |req_id, obs_seq| InRecord::Accepted {
        req_id,
        epoch: 1,
        out_offset: 0,
        obs_seq,
        wall_ms: 0,
        payload: Vec::new(),
    };
    let mut log = Vec::new();
    for record in [
        accept(written.req_id, 1),
        InRecord::Written {
            req_id: written.req_id,
            obs_seq: 2,
        },
        accept(failed.req_id, 3),
        InRecord::Failed {
            req_id: failed.req_id,
            obs_seq: 4,
        },
        accept(accepted.req_id, 5),
    ] {
        log.extend(encode_msg(&record).unwrap());
    }
    // A torn final record is truncated, not mistaken for evidence.
    let torn = encode_msg(&InRecord::Written {
        req_id: accepted.req_id,
        obs_seq: 6,
    })
    .unwrap();
    log.extend(&torn[..torn.len() - 1]);
    fs::write(dir.join(IN_LOG), &log).unwrap();

    let daemon = env.daemon();
    assert_eq!(env.outbox_status("w"), outbox::Status::Written);
    assert_eq!(env.outbox_status("f"), outbox::Status::Failed);
    assert_eq!(env.outbox_status("a"), outbox::Status::Uncertain);
    assert_eq!(env.outbox_status("m"), outbox::Status::Uncertain);
    // No directory: the run never started, so nothing was sent.
    assert_eq!(env.outbox_status("gone"), outbox::Status::Unsent);
    assert_eq!(
        run_state(&daemon.status(), &env.run("r-gone")).state,
        RunState::Missing
    );
}

// Outbox table, every row whose shim is alive.
#[test]
fn live_run_rows_are_settled_resent_or_awaited() {
    let env = Env::new();
    // Written and failed before chasmd starts: the child reads one line,
    // then closes stdin.
    let a = env.shim(
        "sa",
        &env.run("ra"),
        &format!(
            ">>> {}### close-stdin\n### write $FAKE_CLAUDE_DIR/closed \"\"\n### hang\n",
            user_line("w")
        ),
    );
    let w = env.enqueue("sa", &env.run("ra"), "w", &user_line("w"));
    let f = env.enqueue("sa", &env.run("ra"), "f", &user_line("f"));
    let mut conn = a.controller(0);
    write(&mut conn, &w);
    ack(&mut conn, w.req_id, WriteState::Written);
    wait_until("stdin to close", || a._fake.path().join("closed").exists());
    write(&mut conn, &f);
    ack(&mut conn, f.req_id, WriteState::Failed);
    drop(conn);

    // Missing: chasmd sends it.
    let b = env.shim(
        "sb",
        &env.run("rb"),
        &format!(">>> {}### hang\n", user_line("m")),
    );
    let m = env.enqueue("sb", &env.run("rb"), "m", &user_line("m"));

    // Accepted only: the child never reads, so the write blocks on a full
    // pipe after it is logged.
    let c = env.shim("sc", &env.run("rc"), "### hang\n");
    let big = format!("{}\n", "x".repeat(1 << 20));
    let pending = env.enqueue("sc", &env.run("rc"), "a", &big);
    let mut conn = c.controller(0);
    write(&mut conn, &pending);
    ack(&mut conn, pending.req_id, WriteState::Accepted);
    drop(conn);

    let daemon = env.daemon();
    assert_eq!(env.outbox_status("w"), outbox::Status::Written);
    assert_eq!(env.outbox_status("f"), outbox::Status::Failed);
    wait_until("the resent write", || {
        env.outbox_status("m") == outbox::Status::Written
    });
    assert_eq!(accepted_counts(&b.in_log())[&m.req_id], 1);
    let entry = |id: &str| {
        daemon
            .status()
            .outbox
            .into_iter()
            .find(|e| e.intent_id.ends_with(&format!(":{id}")))
            .unwrap()
    };
    let awaited = entry("a");
    assert_eq!(awaited.status, outbox::Status::Pending);
    assert!(awaited.awaiting_ack, "{awaited:?}");
    assert_eq!(accepted_counts(&c.in_log())[&pending.req_id], 1);

    // The child dies with the write unfinished: the shim acknowledges the
    // failure to chasmd, then exits, and chasmd records the run's end.
    // SAFETY: no preconditions.
    unsafe { libc::kill(c.child().pid, libc::SIGKILL) };
    wait_until("the awaited ack", || {
        env.outbox_status("a") == outbox::Status::Failed
    });
    wait_until("the run's end", || {
        matches!(
            run_state(&daemon.status(), &env.run("rc")).state,
            RunState::Exited {
                signal: Some(libc::SIGKILL),
                ..
            }
        )
    });
}

// Acceptance: one chasmd per channel; another channel is independent.
#[test]
fn second_chasmd_on_a_channel_refuses_and_another_channel_starts() {
    let env = Env::new();
    let mut first = env.chasmd();
    env.ready(first.id());
    let mut second = env.chasmd();
    let exit = second.wait().unwrap();
    assert_eq!(exit.code(), Some(3));
    assert_eq!(env.status().unwrap().pid, first.id());
    assert_eq!(
        db::epoch(&env.db()).unwrap(),
        1,
        "the refused chasmd changed nothing"
    );

    let other = Env::new();
    let mut third = other.chasmd();
    other.ready(third.id());

    for (env, child) in [(&env, &mut first), (&other, &mut third)] {
        ctl::request(&env.paths, &ctl::Request::Shutdown).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(
            !env.paths.runtime_dir.join("chasmd.sock").exists(),
            "socket unlinked on exit"
        );
    }
}

// Acceptance: kill -9 of chasmd while a write is accepted by the shim but
// not yet settled in the outbox, then a restart, reattaches to the running
// shim with a higher epoch, settles that write and writes nothing twice.
#[test]
fn kill_9_restart_reattaches_without_duplicate_writes() {
    let env = Env::new();
    let run = env.run("r1");
    // The child reads nothing for a while, so the first write stays
    // accepted, blocked on a full pipe, across chasmd's death.
    let one = user_line(&"x".repeat(1 << 20));
    let shim = env.shim(
        "s1",
        &run,
        &format!(
            "### sleep 4000\n>>> {one}>>> {}### no-input 500\n\
             ### write $FAKE_CLAUDE_DIR/done \"\"\n### hang\n",
            user_line("two")
        ),
    );
    let child = shim.child();
    let first_row = env.enqueue("s1", &run, "one", &one);

    let mut first = env.chasmd();
    let before = env.ready(first.id());
    wait_until("the shim to log the first write", || {
        accepted_counts(&shim.in_log()).contains_key(&first_row.req_id)
    });
    assert_eq!(env.outbox_status("one"), outbox::Status::Pending);
    first.kill().unwrap();
    first.wait().unwrap();

    // The same trigger again is the same intent; a new one is added.
    env.enqueue("s1", &run, "one", &one);
    env.enqueue("s1", &run, "two", &user_line("two"));
    let mut second = env.chasmd();
    let after = env.ready(second.id());
    assert!(
        after.epoch > before.epoch,
        "{} > {}",
        after.epoch,
        before.epoch
    );
    assert_eq!(
        run_state(&after, &run).state,
        RunState::Attached {
            child_pid: child.pid
        }
    );
    wait_until("both writes", || {
        env.outbox_status("one") == outbox::Status::Written
            && env.outbox_status("two") == outbox::Status::Written
    });
    // fake-claude exits 99 on a line it doesn't expect, and checks that
    // nothing follows the two lines.
    wait_until("the child to read both lines", || {
        shim._fake.path().join("done").exists()
    });
    let counts = accepted_counts(&shim.in_log());
    assert_eq!(counts.len(), 2, "{counts:?}");
    assert!(counts.values().all(|&n| n == 1), "{counts:?}");
    assert!(alive(child.pid));
    assert!(!shim.dir.join(EXIT).exists());
    second.kill().unwrap();
    second.wait().unwrap();
}

// Run IDs are only unique per session: rows go to their own session's run.
#[test]
fn same_run_id_in_two_sessions_is_two_runs() {
    let env = Env::new();
    let run = env.run("r1");
    let a = env.shim("sa", &run, &format!(">>> {}### hang\n", user_line("a")));
    let b = env.shim("sb", &run, &format!(">>> {}### hang\n", user_line("b")));
    let ra = env.enqueue("sa", &run, "a", &user_line("a"));
    let rb = env.enqueue("sb", &run, "b", &user_line("b"));
    let daemon = env.daemon();
    wait_until("both writes", || {
        env.outbox_status("a") == outbox::Status::Written
            && env.outbox_status("b") == outbox::Status::Written
    });
    assert_eq!(
        accepted_counts(&a.in_log()),
        HashMap::from([(ra.req_id, 1)])
    );
    assert_eq!(
        accepted_counts(&b.in_log()),
        HashMap::from([(rb.req_id, 1)])
    );
    let attached = daemon
        .status()
        .runs
        .iter()
        .filter(|r| matches!(r.state, RunState::Attached { .. }))
        .count();
    assert_eq!(attached, 2);
}
