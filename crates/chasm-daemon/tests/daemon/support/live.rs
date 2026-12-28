//! A real chasmd whose agent runs are fake-claude playing scripts, driven
//! over the ctl socket as `chasm ctl` does.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use chasm_client::ctl::{self, Request as Ctl, Response, RunState, TailSnapshot};
use chasm_fake::claude;
use chasm_model::{Item, LiveState};
use chasm_run::run_dir;

use super::{Env, TIMEOUT, shim_bin, wait_until};

/// A chasmd that starts claude as fake-claude playing the scripts in
/// `fake`, and kills what it started when dropped.
pub struct Live {
    pub env: Env,
    pub fake: tempfile::TempDir,
    pub claude: PathBuf,
    pub chasmd: Option<Child>,
    /// Set in chasmd's environment besides the harness's own.
    pub vars: Vec<(&'static str, &'static str)>,
    /// Variables whose values aren't UTF-8.
    pub os_vars: Vec<(&'static str, std::ffi::OsString)>,
    /// The wrapper chasmd starts as agy, running fake-agy on the scripts in
    /// `fake/agy`, if [`Live::agy`] made one.
    pub agy: Option<PathBuf>,
    /// The wrapper chasmd starts as pi, running fake-pi on the scripts in
    /// `fake/pi`, if [`Live::pi`] made one.
    pub pi: Option<PathBuf>,
    /// The wrapper chasmd starts as codex, running fake-codex on the
    /// scripts in `fake/codex`, if [`Live::codex`] made one.
    pub codex: Option<PathBuf>,
}

pub use chasm_fake::agy::fake_agy;
pub use chasm_fake::codex::fake_codex;
pub use chasm_fake::pi::fake_pi;

/// Set in chasmd's environment, so a test can tell the child didn't get it.
pub const SENTINEL: &str = "CHASM_TEST_SENTINEL";
/// A credential the child gets that isn't written to `intent.json`.
pub const API_KEY: (&str, &str) = ("ANTHROPIC_API_KEY", "sk-test-not-persisted");
/// Discover transcript directories created after chasmd starts.
pub const HISTORY_TICK: (&str, &str) = ("CHASM_TEST_HISTORY_TICK_MS", "250");

impl Live {
    pub fn new(scripts: &[&str]) -> Self {
        Self::with_vars(scripts, &[])
    }

    pub fn with_vars(scripts: &[&str], vars: &[(&'static str, &'static str)]) -> Self {
        Self::with_config(scripts, vars, "")
    }

    /// A chasmd started with `config` as its config file.
    pub fn with_config(
        scripts: &[&str],
        vars: &[(&'static str, &'static str)],
        config: &str,
    ) -> Self {
        let mut live = Self::unstarted(scripts, vars);
        live.env.write_config(config);
        live.start();
        live
    }

    pub fn unstarted(scripts: &[&str], vars: &[(&'static str, &'static str)]) -> Self {
        let env = Env::new();
        let fake = tempfile::tempdir().unwrap();
        for (n, script) in scripts.iter().enumerate() {
            fs::write(fake.path().join(format!("script-{n}")), script).unwrap();
        }
        // child_env passes no FAKE_CLAUDE_DIR, so a wrapper sets it.
        let claude = env.home.path().join("claude");
        link_fake(
            &claude,
            "FAKE_CLAUDE_DIR",
            fake.path(),
            claude::fake_claude(),
        );
        Self {
            env,
            fake,
            claude,
            chasmd: None,
            vars: vars.to_vec(),
            os_vars: Vec::new(),
            agy: None,
            pi: None,
            codex: None,
        }
    }

    /// Replay recorded OpenCode traffic through the scripted ACP peer.
    pub fn opencode(scripts: &[String]) -> Self {
        let mut live = Self::unstarted(&[], &[]);
        let bin = live.fake_harness(
            "opencode",
            &live.agy_dir(),
            "FAKE_AGY_DIR",
            fake_agy(),
            scripts,
        );
        live.os_vars
            .push(("CHASM_OPENCODE_BIN", bin.into_os_string()));
        live.os_vars.push((
            "OPENCODE_DB",
            live.env.home.path().join("opencode.db").into_os_string(),
        ));
        live.start();
        live
    }

    /// A chasmd whose agy runs are fake-agy playing `scripts`, one per
    /// process started, in order (see `chasm_fake::agy`).
    pub fn agy(scripts: &[String]) -> Self {
        Self::agy_with_vars(scripts, &[])
    }

    /// [`Live::agy`] with extra environment variables for chasmd.
    pub fn agy_with_vars(scripts: &[String], vars: &[(&'static str, &'static str)]) -> Self {
        let mut live = Self::unstarted(&[], vars);
        let dir = live.agy_dir();
        live.agy = Some(live.fake_harness("agy", &dir, "FAKE_AGY_DIR", fake_agy(), scripts));
        live.start();
        live
    }

    /// A chasmd whose Pi runs are fake-pi playing `scripts`, one per
    /// process started, in order (see `chasm_fake::pi`).
    pub fn pi(scripts: &[String]) -> Self {
        Self::claude_and_pi(&[], scripts)
    }

    /// A chasmd whose Claude runs play `claude` (as [`Self::new`]) and whose
    /// Pi runs play `pi` (as [`Self::pi`]).
    pub fn claude_and_pi(claude: &[&str], scripts: &[String]) -> Self {
        Self::claude_and_pi_with_vars(claude, scripts, &[])
    }

    /// [`Live::pi`] with extra environment variables for chasmd.
    pub fn pi_with_vars(scripts: &[String], vars: &[(&'static str, &'static str)]) -> Self {
        Self::claude_and_pi_with_vars(&[], scripts, vars)
    }

    fn claude_and_pi_with_vars(
        claude: &[&str],
        scripts: &[String],
        vars: &[(&'static str, &'static str)],
    ) -> Self {
        let mut live = Self::unstarted(claude, vars);
        let dir = live.pi_dir();
        live.pi = Some(live.fake_harness("pi", &dir, "FAKE_PI_DIR", fake_pi(), scripts));
        // chasmd reads Pi's settings and sessions where the test's own Pi
        // would keep them, whatever the environment running the tests says.
        let agent = live.pi_agent_dir().display().to_string();
        live.vars
            .push(("PI_CODING_AGENT_DIR", Box::leak(agent.into_boxed_str())));
        live.vars.push(("PI_CODING_AGENT_SESSION_DIR", ""));
        live.start();
        live
    }

    /// A chasmd whose Codex runs are fake-codex playing `scripts`, one per
    /// process started, in order (see `chasm_fake::codex`).
    pub fn codex(scripts: &[String]) -> Self {
        Self::pi_and_codex(&[], scripts)
    }

    /// A chasmd whose Pi runs play `pi` (as [`Self::pi`]) and whose Codex
    /// runs play `codex` (as [`Self::codex`]).
    pub fn pi_and_codex(pi: &[String], codex: &[String]) -> Self {
        let mut live = Self::unstarted_codex(codex);
        if !pi.is_empty() {
            let dir = live.pi_dir();
            live.pi = Some(live.fake_harness("pi", &dir, "FAKE_PI_DIR", fake_pi(), pi));
            let agent = live.pi_agent_dir().display().to_string();
            live.vars
                .push(("PI_CODING_AGENT_DIR", Box::leak(agent.into_boxed_str())));
            live.vars.push(("PI_CODING_AGENT_SESSION_DIR", ""));
        }
        live.start();
        live
    }

    /// Like [`Self::codex`], with the environment still open to changes.
    pub fn unstarted_codex(scripts: &[String]) -> Self {
        let mut live = Self::unstarted(&[], &[]);
        let dir = live.codex_dir();
        live.codex =
            Some(live.fake_harness("codex", &dir, "FAKE_CODEX_DIR", fake_codex(), scripts));
        // chasmd reads Codex's rollouts and thread names where the test's
        // own Codex would keep them.
        let home = live.codex_home().display().to_string();
        live.vars
            .push(("CODEX_HOME", Box::leak(home.into_boxed_str())));
        live
    }

    /// Writes `scripts` to `dir` and a wrapper named `name` that runs
    /// `fake` on them: child_env passes no `dir_var`, so the wrapper sets
    /// it.
    fn fake_harness(
        &self,
        name: &str,
        dir: &std::path::Path,
        dir_var: &str,
        fake: &std::path::Path,
        scripts: &[String],
    ) -> PathBuf {
        fs::create_dir(dir).unwrap();
        for (n, script) in scripts.iter().enumerate() {
            fs::write(dir.join(format!("script-{n}")), script).unwrap();
        }
        let wrapper = self.env.home.path().join(name);
        link_fake(&wrapper, dir_var, dir, fake);
        wrapper
    }

    /// Makes `claude` run `script`, a shell script of the test's own.
    pub fn replace_claude(&self, script: &str) {
        // A link to the wrapper other tests share: replaced, not written.
        fs::remove_file(&self.claude).unwrap();
        fs::write(&self.claude, script).unwrap();
        fs::set_permissions(&self.claude, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Where fake-agy finds its scripts and leaves its records.
    pub fn agy_dir(&self) -> PathBuf {
        self.fake.path().join("agy")
    }

    /// What the `n`th agy process started with: its `args`, `env`, `pid`.
    pub fn agy_record(&self, n: usize) -> serde_json::Value {
        let record = fs::read(self.agy_dir().join(format!("record-{n}"))).unwrap();
        serde_json::from_slice(&record).unwrap()
    }

    /// Where fake-pi finds its scripts and leaves its records.
    pub fn pi_dir(&self) -> PathBuf {
        self.fake.path().join("pi")
    }

    /// Pi's agent directory, as chasmd reads it.
    pub fn pi_agent_dir(&self) -> PathBuf {
        self.env.home.path().join(".pi/agent")
    }

    /// What the `n`th pi process started with: its `args`, `env`, `pid`.
    pub fn pi_record(&self, n: usize) -> serde_json::Value {
        let record = fs::read(self.pi_dir().join(format!("record-{n}"))).unwrap();
        serde_json::from_slice(&record).unwrap()
    }

    /// Where fake-codex finds its scripts and leaves its records.
    pub fn codex_dir(&self) -> PathBuf {
        self.fake.path().join("codex")
    }

    /// Codex's home, as chasmd reads it.
    pub fn codex_home(&self) -> PathBuf {
        self.env.home.path().join(".codex")
    }

    /// What the `n`th codex process started with: its `args`, `env`, `pid`.
    pub fn codex_record(&self, n: usize) -> serde_json::Value {
        let record = fs::read(self.codex_dir().join(format!("record-{n}"))).unwrap();
        serde_json::from_slice(&record).unwrap()
    }

    pub fn start(&mut self) {
        self.spawn();
        self.wait_serving();
    }

    /// Starts chasmd without waiting for it to serve, as one that dies on
    /// the way may never do.
    pub fn spawn(&mut self) {
        let mut vars = vec![
            ("CHASM_SHIM_BIN", shim_bin().as_os_str()),
            ("CHASM_CLAUDE_BIN", self.claude.as_os_str()),
            (SENTINEL, OsStr::new("1")),
            (API_KEY.0, OsStr::new(API_KEY.1)),
            // Where fake-claude keeps its session transcripts.
            ("CLAUDE_CONFIG_DIR", self.fake.path().as_os_str()),
        ];
        vars.extend(self.vars.iter().map(|(k, v)| (*k, OsStr::new(v))));
        vars.extend(self.os_vars.iter().map(|(k, v)| (*k, v.as_os_str())));
        if let Some(agy) = &self.agy {
            vars.push((chasm_agy::launch::BIN_ENV, agy.as_os_str()));
        }
        if let Some(pi) = &self.pi {
            vars.push((chasm_pi::launch::BIN_ENV, pi.as_os_str()));
        }
        if let Some(codex) = &self.codex {
            vars.push((chasm_codex::launch::BIN_ENV, codex.as_os_str()));
        }
        self.chasmd = Some(self.env.chasmd_with(&vars));
    }

    fn wait_serving(&mut self) {
        let pid = self.chasmd.as_ref().unwrap().id();
        // Fails as soon as chasmd exits, and otherwise with what it last
        // answered.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let exited = self.chasmd.as_mut().unwrap().try_wait().unwrap();
            if let Some(exit) = exited {
                panic!("chasmd exited with {exit} before serving\n{}", self.log());
            }
            let last = match ctl::request(&self.env.paths, &Ctl::Status) {
                Ok(Response::Status(s)) if s.pid == pid && s.scheduler_enabled => break,
                Ok(Response::Status(s)) if s.pid == pid => {
                    format!("phase={:?} blockers={:?}", s.phase, s.blockers)
                }
                Ok(other) => format!("{other:?}"),
                Err(e) => e.to_string(),
            };
            assert!(
                Instant::now() < deadline,
                "timed out waiting for chasmd to serve: {last}\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for chasmd to end by itself, as at a kill point
    /// (`CHASM_TEST_KILL_AT`).
    pub fn wait_exit(&mut self) {
        let mut chasmd = self.chasmd.take().unwrap();
        let ended = |chasmd: &mut std::process::Child| chasmd.try_wait().unwrap().is_some();
        let deadline = std::time::Instant::now() + super::TIMEOUT;
        while !ended(&mut chasmd) {
            if std::time::Instant::now() > deadline {
                self.chasmd = Some(chasmd);
                panic!("chasmd didn't end\n{}", self.log());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.env.wait_lock_free();
    }

    pub fn kill9(&mut self) {
        let mut chasmd = self.chasmd.take().unwrap();
        chasmd.kill().unwrap();
        chasmd.wait().unwrap();
        self.env.wait_lock_free();
    }

    pub fn ctl(&self, request: Ctl) -> Response {
        ctl::request(&self.env.paths, &request).unwrap()
    }

    pub fn new_session_response(&self) -> Response {
        let cwd = self.env.home.path().join(format!("proj-{}", now_ns()));
        fs::create_dir(&cwd).unwrap();
        self.ctl(Ctl::SessionNew {
            cwd,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
        })
    }

    /// A new session of a fake-claude that has taken its script. The scripts
    /// go to the processes in the order they ask, so one started later
    /// can't get this one's.
    pub fn new_session(&self) -> (String, String) {
        let (session_id, run_id, pid) = match self.new_session_response() {
            Response::SessionStarted {
                session_id,
                run_id,
                state: RunState::Attached { child_pid },
            } => (session_id, run_id, child_pid),
            other => panic!("{other:?}\n{}", self.log()),
        };
        let recorded = |n: usize| -> Option<i64> {
            let record = fs::read(self.fake.path().join(format!("record-{n}"))).ok()?;
            serde_json::from_slice::<serde_json::Value>(&record).unwrap()["pid"].as_i64()
        };
        wait_until("the session's fake-claude to take its script", || {
            (0..)
                .map_while(|n| {
                    let claimed = self.fake.path().join(format!("claimed-{n}")).exists();
                    claimed.then(|| recorded(n))
                })
                .any(|recorded| recorded == Some(pid.into()))
        });
        (session_id, run_id)
    }

    pub fn send(&self, session: &str, json: &str) -> Response {
        self.ctl(Ctl::SendRaw {
            session_id: session.into(),
            json: json.trim_end().into(),
            nonce: format!("n{}", now_ns()),
        })
    }

    pub fn sent(&self, session: &str, json: &str) -> String {
        match self.send(session, json) {
            Response::Sent { intent_id, .. } => intent_id,
            other => panic!("{other:?}"),
        }
    }

    /// Every line the sink has of the session's current run.
    pub fn tail(&self, session: &str) -> TailSnapshot {
        let mut all = TailSnapshot::default();
        loop {
            let Response::Tail(tail) = self.ctl(Ctl::Tail {
                session_id: session.into(),
                from_offset: all.next_offset,
                run_id: (!all.run_id.is_empty()).then(|| all.run_id.clone()),
            }) else {
                panic!("not a tail");
            };
            let done = tail.lines.is_empty() && tail.skipped.is_empty();
            all.lines.extend(tail.lines);
            all.skipped.extend(tail.skipped);
            all = TailSnapshot {
                lines: all.lines,
                skipped: all.skipped,
                ..tail
            };
            if done {
                return all;
            }
        }
    }

    /// The session's whole timeline, as items with their ordinals.
    pub fn timeline(&self, session: &str) -> Vec<(u64, Item)> {
        let mut items: Vec<(u64, Item)> = Vec::new();
        loop {
            let after_seq = items.last().map(|(seq, _)| *seq);
            match self.ctl(Ctl::Timeline {
                session_id: session.into(),
                after_seq,
            }) {
                Response::Timeline(page) if page.items.is_empty() => return items,
                Response::Timeline(page) => items.extend(page.items),
                other => panic!("{other:?}\n{}", self.log()),
            }
        }
    }

    /// Puts up a removal's fence around the session's directory, as a
    /// running `RemoveWorktree` holds it; returns the removal's row ID.
    pub fn fence(&self, session: &str) -> String {
        let db = self.env.db();
        let cwd: String = db
            .query_row(
                "SELECT cwd FROM sessions WHERE session_id = ?1",
                [session],
                |r| r.get(0),
            )
            .unwrap();
        let id = format!("fence-{}", now_ns());
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at, path) VALUES (?1, 'remove', 'p', 'running', '{}', '{}', 0, \
             0, 0, ?2)",
            [&id, &cwd],
        )
        .unwrap();
        id
    }

    /// Takes the fence [`Live::fence`] put up down, as a removal that
    /// ends; nothing is poked.
    pub fn unfence(&self, id: &str) {
        self.env
            .db()
            .execute("DELETE FROM worktree_ops WHERE op_id = ?1", [id])
            .unwrap();
    }

    pub fn live_state(&self, session: &str) -> LiveState {
        match self.ctl(Ctl::Live {
            session_id: session.into(),
        }) {
            Response::Live(live) => *live,
            other => panic!("{other:?}\n{}", self.log()),
        }
    }

    pub fn dir(&self, session: &str, run: &str) -> PathBuf {
        run_dir(&self.env.paths, session, run)
    }

    /// The title the history index keeps of `harness`'s session
    /// `native_id`, once it read one the harness gave it.
    pub fn indexed_title(&self, harness: &str, native_id: &str) -> Option<String> {
        let path = (self.env.paths.data_dir).join(chasm_history::index::INDEX_FILE);
        let db =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()?;
        db.query_row(
            "SELECT title FROM sessions WHERE harness = ?1 AND native_id = ?2 AND named = 1",
            [harness, native_id],
            |r| r.get(0),
        )
        .ok()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.env.chasmd_log()).unwrap_or_default()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // What chasmd said is gone with the test's home.
        if std::thread::panicking() {
            eprintln!("--- chasmd's log ---\n{}", self.log());
        }
        if let Some(mut chasmd) = self.chasmd.take() {
            let _ = chasmd.kill();
            let _ = chasmd.wait();
        }
        let _ = &self.fake;
    }
}

pub fn now_ns() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// Makes `link` run `fake` with `dir_var` set to `dir`, through a wrapper
/// every test shares; see [`link_script`]. The wrapper finds `dir` in
/// `<link>.dir`, beside the path it was started as.
fn link_fake(link: &Path, dir_var: &str, dir: &Path, fake: &Path) {
    let script = format!(
        "#!/bin/sh\nIFS= read -r dir < \"$0.dir\"\n{dir_var}=\"$dir\" exec '{}' \"$@\"\n",
        fake.display()
    );
    let mut record = link.as_os_str().to_owned();
    record.push(".dir");
    fs::write(record, format!("{}\n", dir.display())).unwrap();
    link_script(link, &script);
}

/// Makes `link` an executable running `script`, a hard link to one copy
/// every test with the same script shares. macOS assesses each executable
/// file the first time it runs, which takes seconds on a busy machine and
/// queues behind every other assessment; a script written for each test
/// would be assessed in each. A hard link keeps `$0` the test's own path
/// even if the path is resolved, so the script can find files beside it.
/// Where the two are on different filesystems, as a Linux tmpfs `/tmp` is,
/// it is a copy, which no system assesses.
pub fn link_script(link: &Path, script: &str) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut hasher);
    let shared = claude::fake_claude().with_file_name(format!("script-{:016x}", hasher.finish()));
    // Written once: a new file is assessed again.
    if !shared.exists() {
        // Named for this call alone: tests can be threads of one process.
        let tmp = tempfile::Builder::new()
            .prefix("script-")
            .suffix(".tmp")
            .tempfile_in(shared.parent().unwrap())
            .unwrap()
            .into_temp_path();
        fs::write(&tmp, script).unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).unwrap();
        // The first copy stays: tests racing to write it don't replace it.
        match fs::hard_link(&tmp, &shared) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            linked => linked.unwrap(),
        }
        tmp.close().unwrap();
    }
    match fs::hard_link(&shared, link) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            fs::copy(&shared, link).unwrap();
        }
        linked => linked.unwrap(),
    }
}

/// Asserts that no argument has any two words of chasm's hint in a row, so
/// that a `pkill -f` for what the hint says doesn't match the agent.
pub fn assert_no_hint(args: &[impl AsRef<str>]) {
    let words: Vec<_> = chasm_daemon::skill::HINT.split_whitespace().collect();
    for pair in words.windows(2) {
        let pair = pair.join(" ");
        for arg in args.iter().map(AsRef::as_ref) {
            assert!(!arg.contains(&pair), "{pair:?} is in {arg:?}");
        }
    }
}
