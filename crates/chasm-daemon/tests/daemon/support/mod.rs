//! Helpers shared by the chasmd integration tests: an isolated channel and
//! data home, real `chasm-shim` processes running `fake-claude`, and the
//! chasmd binary.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chasm_client::ctl::{self, Phase, RunStatus, Status};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_daemon::Daemon;
use chasm_daemon::db;
use chasm_daemon::outbox::{self, IntentId};
use chasm_fake::claude;
use chasm_run::procs::ChannelGuard;
use chasm_run::run_dir;
use chasm_run::sample;
use chasm_run::session_dir::{self, CHILD, ChildInfo, EXIT, IN_LOG, INTENT, InRecord, Intent};
use chasm_shim_protocol::{
    Event, Features, PROTOCOL, Request, Role, ShimKind, read_msg, write_msg,
};
use rusqlite::Connection;

pub mod app;
pub mod live;
pub mod viewer;

/// A generous bound on waits for what a loaded machine can make slow.
pub const TIMEOUT: Duration = Duration::from_secs(60);

pub fn shim_bin() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        chasm_fake::locate::cargo_bin("chasm-shim", "chasm-shim", "CHASM_TEST_SHIM_BIN")
    })
}

fn chasmd_bin() -> PathBuf {
    chasm_fake::locate::own_bin("CHASM_TEST_CHASMD_BIN", env!("CARGO_BIN_EXE_chasmd"))
}

pub fn uid() -> u32 {
    // SAFETY: no preconditions.
    unsafe { libc::geteuid() }
}

pub fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `pid` is a live, non-zombie process.
pub fn alive(pid: i32) -> bool {
    sample::proc(pid).is_some_and(|p| !p.zombie)
}

/// Whether the shim at `socket` answers a viewer's `Hello`. A shim serves
/// only once its child has exec'd; `child.json` is written before that.
pub fn serving(socket: &Path, channel: &str, session: &str, run: &str) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let hello = Request::Hello {
        protocol: PROTOCOL,
        channel: channel.into(),
        epoch: 0,
        role: Role::Viewer,
        frames: false,
        session_id: Some(session.into()),
        run_id: Some(run.into()),
        features: Features::EMPTY,
    };
    write_msg(&mut stream, &hello).is_ok()
        && matches!(
            read_msg(&mut BufReader::new(&stream)),
            Ok(Some(Event::HelloAck { .. }))
        )
}

/// A user message line as chasm would send it.
pub fn user_line(text: &str) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","message":{{"role":"user","content":"{text}"}}}}"#
    ) + "\n"
}

/// A data home and channel of its own, removed with the test along with
/// every process on the channel.
pub struct Env {
    /// First, to drop before the home its runs' records are in.
    _end: ChannelGuard,
    pub home: tempfile::TempDir,
    pub paths: ChannelPaths,
}

impl Env {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let channel = format!(
            "test-gd-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        // Suggested project roots are canonical paths. Give HOME the same
        // spelling even when the temporary directory is a symlink.
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let home = tempfile::tempdir_in(parent).unwrap();
        let paths = ChannelPaths::new(Channel::parse(&channel).unwrap(), home.path(), uid());
        Self {
            _end: ChannelGuard::new(paths.clone()),
            home,
            paths,
        }
    }

    /// A run ID unique to this test, as real run IDs are: recovery finds a
    /// run's leftover processes by it.
    pub fn run(&self, name: &str) -> String {
        format!("{name}-{}", self.paths.channel)
    }

    pub fn run_dir(&self, session: &str, run: &str) -> PathBuf {
        let dir = run_dir(&self.paths, session, run);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn db(&self) -> Connection {
        fs::create_dir_all(&self.paths.data_dir).unwrap();
        db::open(&self.paths.data_dir.join(db::DB_FILE)).unwrap()
    }

    pub fn enqueue(&self, session: &str, run: &str, prompt: &str, payload: &str) -> outbox::Row {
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
    pub fn outbox_status(&self, prompt: &str) -> outbox::Status {
        let suffix = format!(":{prompt}");
        outbox::summaries(&self.db())
            .unwrap()
            .into_iter()
            .find(|row| row.intent_id.ends_with(&suffix))
            .unwrap_or_else(|| panic!("no row for {prompt}"))
            .status
    }

    /// Starts, recovers and returns an in-process daemon.
    pub fn daemon(&self) -> Daemon {
        let daemon = self.daemon_unrecovered();
        daemon.recover();
        daemon
    }

    /// Starts an in-process daemon without recovering. A dropped daemon's
    /// threads hold its lock until they end, so this waits for them first.
    pub fn daemon_unrecovered(&self) -> Daemon {
        self.wait_lock_free();
        Daemon::start(self.paths.clone()).unwrap()
    }

    /// Writes `intent.json` for a run that runs fake-claude with `script`.
    pub fn intent(&self, session: &str, run: &str, script: &str) -> (PathBuf, tempfile::TempDir) {
        let fake = tempfile::tempdir().unwrap();
        fs::write(fake.path().join("script-0"), script).unwrap();
        let dir = self.run_dir(session, run);
        let intent = Intent {
            session_id: session.into(),
            run_id: run.into(),
            kind: ShimKind::Agent,
            run_token: session_dir::new_run_token().unwrap(),
            channel: self.paths.channel.to_string(),
            argv: vec![claude::fake_claude().to_str().unwrap().into()],
            cwd: Some(fake.path().to_owned()),
            env: BTreeMap::from([(
                "FAKE_CLAUDE_DIR".to_owned(),
                fake.path().to_str().unwrap().to_owned(),
            )]),
            size: None,
            sync_markers: vec![r#""type":"result""#.to_owned()],
            redact: Vec::new(),
            scrollback: None,
            direnv_keys: Vec::new(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        (dir, fake)
    }

    /// Starts a real shim for a run of fake-claude playing `script`.
    pub fn shim(&self, session: &str, run: &str, script: &str) -> Shim {
        let (dir, fake) = self.intent(session, run, script);
        self.launch("--agent", dir, fake, session, run, None)
    }

    /// Like [`Env::shim`], with the shim's files limited to `max_file`
    /// bytes: writes past it fail with EFBIG.
    pub fn shim_limited(&self, session: &str, run: &str, script: &str, max_file: u64) -> Shim {
        let (dir, fake) = self.intent(session, run, script);
        self.launch("--agent", dir, fake, session, run, Some(max_file))
    }

    /// Starts a real PTY shim running `argv` on an 80x24 terminal.
    pub fn pty(&self, session: &str, run: &str, argv: &[&str]) -> Shim {
        let (dir, cwd) = self.pty_intent(session, run, argv);
        self.launch("--pty", dir, cwd, session, run, None)
    }

    /// Writes `intent.json` for a PTY run of `argv` on an 80x24 terminal.
    pub fn pty_intent(
        &self,
        session: &str,
        run: &str,
        argv: &[&str],
    ) -> (PathBuf, tempfile::TempDir) {
        let cwd = tempfile::tempdir().unwrap();
        let dir = self.run_dir(session, run);
        let intent = Intent {
            session_id: session.into(),
            run_id: run.into(),
            kind: ShimKind::Pty,
            run_token: session_dir::new_run_token().unwrap(),
            channel: self.paths.channel.to_string(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            cwd: Some(cwd.path().to_owned()),
            env: BTreeMap::new(),
            size: Some((80, 24)),
            sync_markers: Vec::new(),
            redact: Vec::new(),
            scrollback: None,
            direnv_keys: Vec::new(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        (dir, cwd)
    }

    fn launch(
        &self,
        mode: &str,
        dir: PathBuf,
        fake: tempfile::TempDir,
        session: &str,
        run: &str,
        max_file: Option<u64>,
    ) -> Shim {
        let mut command = self.shim_command();
        command
            .arg(mode)
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(max) = max_file {
            let limit = libc::rlimit {
                rlim_cur: max,
                rlim_max: max,
            };
            // SAFETY: signal and setrlimit are async-signal-safe.
            unsafe {
                command.pre_exec(move || {
                    libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                    if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let process = command.spawn().unwrap();
        let socket = self.paths.shim_socket_path(session, run).unwrap();
        let shim = Shim {
            dir,
            fake,
            process,
            socket,
            channel: self.paths.channel.to_string(),
            session: session.into(),
            run: run.into(),
        };
        let mut shim = shim;
        // A child that exits at once may take its shim with it before a
        // connection gets through.
        wait_until("the shim to serve its child", || {
            if serving(&shim.socket, &shim.channel, session, run) || shim.dir.join(EXIT).exists() {
                return true;
            }
            if let Some(status) = shim.process.try_wait().unwrap() {
                let log = fs::read_to_string(shim.dir.join("shim.log")).unwrap_or_default();
                panic!("the shim exited with {status}:\n{log}");
            }
            false
        });
        shim
    }

    fn server_bin(&self) -> PathBuf {
        self.home.path().join("server/chasmd")
    }

    /// Has the next chasmd be a server's: one of a headless installation.
    pub fn install_headless(&self) {
        let bin = self.server_bin();
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(bin.with_file_name(".chasm-headless"), "1\n").unwrap();
        if fs::hard_link(chasmd_bin(), &bin).is_err() {
            fs::copy(chasmd_bin(), &bin).unwrap();
        }
    }

    /// A shim on this channel and home, where its crash reports go too.
    pub fn shim_command(&self) -> std::process::Command {
        let mut command = chasm_fake::locate::channel_command(shim_bin());
        command
            .env("HOME", self.home.path())
            .env("CHASM_CHANNEL", self.paths.channel.as_str());
        command
    }

    /// Runs the chasmd binary on this channel.
    /// Its stderr is appended to [`Env::chasmd_log`].
    pub fn chasmd(&self) -> Child {
        self.chasmd_with(&[])
    }

    /// [`Env::chasmd`] with more environment variables.
    pub fn chasmd_with(&self, vars: &[(&str, &std::ffi::OsStr)]) -> Child {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.chasmd_log())
            .unwrap();
        let server = self.server_bin();
        let bin = if server.exists() {
            server
        } else {
            chasmd_bin()
        };
        chasm_fake::locate::channel_command(bin)
            .env("HOME", self.home.path())
            // History must index only the test's transcripts. Explicit harness
            // directories in `vars` still override the temporary home.
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CHASM_AGY_STORE")
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .env(chasm_config::CONFIG_ENV, self.config_path())
            .env("CHASM_CHANNEL", self.paths.channel.as_str())
            // No test asks a model for a title unless it says so.
            .env(chasm_daemon::titles::TITLE_BIN_ENV, "")
            // No fetch leaves the machine, whatever a fixture's remote is.
            .env("GIT_ALLOW_PROTOCOL", "file")
            .envs(vars.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    /// Waits until no chasmd holds the channel's lock. A killed chasmd can
    /// hold it a moment after it is reaped, and one started meanwhile exits
    /// as already running.
    pub fn wait_lock_free(&self) {
        wait_until("the chasmd lock to be released", || {
            chasm_core::daemon::lock_free(&self.paths).unwrap()
        });
    }

    /// The config file chasmd reads: none until a test writes it.
    pub fn config_path(&self) -> PathBuf {
        self.home.path().join("config.yaml")
    }

    /// Replaces the config file.
    pub fn write_config(&self, yaml: &str) {
        let path = self.config_path();
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, yaml).unwrap();
        fs::rename(&tmp, &path).unwrap();
    }

    pub fn chasmd_log(&self) -> PathBuf {
        self.home.path().join("chasmd.log")
    }

    pub fn status(&self) -> Option<Status> {
        match ctl::request(&self.paths, &ctl::Request::Status) {
            Ok(ctl::Response::Status(status)) => Some(status),
            _ => None,
        }
    }

    /// Every outbox row, read a page at a time.
    pub fn outbox(&self) -> Vec<ctl::OutboxEntry> {
        let mut entries = Vec::new();
        let mut after = 0;
        loop {
            let request = ctl::Request::Outbox { after, limit: 2 };
            let Ok(ctl::Response::Outbox(page)) = ctl::request(&self.paths, &request) else {
                panic!("no outbox page");
            };
            entries.extend(page.entries);
            match page.next {
                Some(next) => after = next,
                None => return entries,
            }
        }
    }

    /// Waits for the chasmd with `pid` to finish recovery.
    pub fn ready(&self, pid: u32) -> Status {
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

pub fn run_state(status: &Status, run: &str) -> RunStatus {
    status
        .runs
        .iter()
        .find(|r| r.run_id == run)
        .unwrap_or_else(|| panic!("no run {run} in {status:?}"))
        .clone()
}

pub struct Shim {
    pub dir: PathBuf,
    pub fake: tempfile::TempDir,
    pub process: Child,
    pub socket: PathBuf,
    pub channel: String,
    pub session: String,
    pub run: String,
}

impl Shim {
    pub fn child(&self) -> ChildInfo {
        session_dir::read_json(&self.dir, CHILD).unwrap().unwrap()
    }

    /// Connects as a controller with `epoch`, as an earlier chasmd would.
    pub fn controller(&self, epoch: u64) -> (UnixStream, BufReader<UnixStream>) {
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
            run_id: Some(self.run.clone()),
            features: Features::EMPTY,
        };
        write_msg(&mut stream, &hello).unwrap();
        let mut conn = (stream, reader);
        assert!(matches!(next(&mut conn), Event::HelloAck { .. }));
        conn
    }

    pub fn in_log(&self) -> Vec<InRecord> {
        session_dir::scan_log(&self.dir.join(IN_LOG))
            .unwrap()
            .records
    }

    pub fn wait_exit(&mut self) {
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

pub fn next(conn: &mut (UnixStream, BufReader<UnixStream>)) -> Event {
    read_msg(&mut conn.1).unwrap().expect("connection open")
}

/// `Accepted` records per `req_id`.
pub fn accepted_counts(records: &[InRecord]) -> HashMap<u128, usize> {
    let mut counts = HashMap::new();
    for record in records {
        if let InRecord::Accepted { req_id, .. } = record {
            *counts.entry(*req_id).or_default() += 1;
        }
    }
    counts
}
