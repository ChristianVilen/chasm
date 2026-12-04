//! chasmd starting, driving and following agent runs: real chasmd, shim and
//! fake-claude processes, driven over the ctl socket as `chasm ctl` does.

mod support;

use std::ffi::OsStr;
use std::fs;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use chasm_claude_rpc::scenario;
use chasm_daemon::ctl::{self, Phase, Request as Ctl, Response, RunState, TailSnapshot};
use chasm_daemon::outbox;
use chasm_daemon::seal;
use chasm_model::{Item, ItemBody, LiveState, SessionId};
use chasm_run::session_dir::{self, CHILD, ChildInfo, EXIT, IN_LOG, INTENT, InRecord, Intent};
use chasm_run::{procs, run_dir};
use chasm_shim_protocol::{
    Event, PROTOCOL, Refusal, Request, Role, ShimKind, WriteState, read_msg, write_msg,
};
use support::{Env, TIMEOUT, accepted_counts, run_state, shim_bin, user_line, wait_until};

/// A chasmd that starts claude as fake-claude playing the scripts in
/// `fake`, and kills what it started when dropped.
struct Live {
    env: Env,
    fake: tempfile::TempDir,
    claude: PathBuf,
    chasmd: Option<Child>,
}

/// Set in chasmd's environment, so a test can tell the child didn't get it.
const SENTINEL: &str = "CHASM_TEST_SENTINEL";
/// A credential the child gets that isn't written to `intent.json`.
const API_KEY: (&str, &str) = ("ANTHROPIC_API_KEY", "sk-test-not-persisted");

impl Live {
    fn new(scripts: &[&str]) -> Self {
        let env = Env::new();
        let fake = tempfile::tempdir().unwrap();
        for (n, script) in scripts.iter().enumerate() {
            fs::write(fake.path().join(format!("script-{n}")), script).unwrap();
        }
        // child_env passes no FAKE_CLAUDE_DIR, so a wrapper sets it.
        let claude = env.home.path().join("claude");
        fs::write(
            &claude,
            format!(
                "#!/bin/sh\nFAKE_CLAUDE_DIR='{}' exec '{}' \"$@\"\n",
                fake.path().display(),
                scenario::fake_claude().display()
            ),
        )
        .unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let mut live = Self {
            env,
            fake,
            claude,
            chasmd: None,
        };
        live.start();
        live
    }

    fn start(&mut self) {
        let chasmd = self.env.chasmd_with(&[
            ("CHASM_SHIM_BIN", shim_bin().as_os_str()),
            ("CHASM_CLAUDE_BIN", self.claude.as_os_str()),
            (SENTINEL, OsStr::new("1")),
            (API_KEY.0, OsStr::new(API_KEY.1)),
            // Where fake-claude keeps its session transcripts.
            ("CLAUDE_CONFIG_DIR", self.fake.path().as_os_str()),
        ]);
        let pid = chasmd.id();
        self.chasmd = Some(chasmd);
        wait_until("chasmd to serve", || {
            self.env
                .status()
                .is_some_and(|s| s.pid == pid && s.scheduler_enabled)
        });
    }

    fn kill9(&mut self) {
        let mut chasmd = self.chasmd.take().unwrap();
        chasmd.kill().unwrap();
        chasmd.wait().unwrap();
    }

    fn ctl(&self, request: Ctl) -> Response {
        ctl::request(&self.env.paths, &request).unwrap()
    }

    fn new_session(&self) -> (String, String) {
        let cwd = self.env.home.path().join(format!("proj-{}", now_ns()));
        fs::create_dir(&cwd).unwrap();
        match self.ctl(Ctl::SessionNew { cwd }) {
            Response::SessionStarted {
                session_id,
                run_id,
                state: RunState::Attached { .. },
            } => (session_id, run_id),
            other => panic!("{other:?}\n{}", self.log()),
        }
    }

    fn send(&self, session: &str, json: &str) -> Response {
        self.ctl(Ctl::SendRaw {
            session_id: session.into(),
            json: json.trim_end().into(),
            nonce: format!("n{}", now_ns()),
        })
    }

    fn sent(&self, session: &str, json: &str) -> String {
        match self.send(session, json) {
            Response::Sent { intent_id, .. } => intent_id,
            other => panic!("{other:?}"),
        }
    }

    /// Every line the sink has of the session's run.
    fn tail(&self, session: &str) -> TailSnapshot {
        let mut all = TailSnapshot::default();
        loop {
            let Response::Tail(tail) = self.ctl(Ctl::Tail {
                session_id: session.into(),
                from_offset: all.next_offset,
            }) else {
                panic!("not a tail");
            };
            let done = tail.lines.is_empty();
            all.lines.extend(tail.lines);
            all = TailSnapshot {
                lines: all.lines,
                ..tail
            };
            if done {
                return all;
            }
        }
    }

    /// The session's whole timeline, as items with their ordinals.
    fn timeline(&self, session: &str) -> Vec<(u64, Item)> {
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

    fn live_state(&self, session: &str) -> LiveState {
        match self.ctl(Ctl::Live {
            session_id: session.into(),
        }) {
            Response::Live(live) => live,
            other => panic!("{other:?}\n{}", self.log()),
        }
    }

    fn dir(&self, session: &str, run: &str) -> PathBuf {
        run_dir(&self.env.paths, session, run)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.env.chasmd_log()).unwrap_or_default()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(mut chasmd) = self.chasmd.take() {
            let _ = chasmd.kill();
            let _ = chasmd.wait();
        }
        // End the agents of runs that haven't exited.
        let sessions = self.env.paths.data_dir.join("sessions");
        for session in fs::read_dir(&sessions).into_iter().flatten().flatten() {
            for run in fs::read_dir(session.path().join("runs"))
                .into_iter()
                .flatten()
                .flatten()
            {
                let dir = run.path();
                if let Ok(Some(child)) = session_dir::read_json::<ChildInfo>(&dir, CHILD)
                    && !dir.join(EXIT).exists()
                {
                    // SAFETY: no preconditions.
                    unsafe { libc::kill(-child.pgid, libc::SIGKILL) };
                }
            }
        }
        let _ = &self.fake;
    }
}

fn now_ns() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// The complete lines of `out.bin`, with their offsets.
fn out_lines(dir: &Path) -> Vec<(u64, Vec<u8>)> {
    let out = fs::read(dir.join("out.bin")).unwrap();
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, &b) in out.iter().enumerate() {
        if b == b'\n' {
            lines.push((start as u64, out[start..=i].to_vec()));
            start = i + 1;
        }
    }
    lines
}

fn lines(tail: &TailSnapshot) -> Vec<(u64, Vec<u8>)> {
    tail.lines
        .iter()
        .map(|l| (l.offset, l.bytes.clone()))
        .collect()
}

fn wait_ended(live: &Live, session: &str) -> TailSnapshot {
    let mut tail = None;
    wait_until("the run to end", || {
        let t = live.tail(session);
        let ended = t.ended.is_some();
        tail = Some(t);
        ended
    });
    tail.unwrap()
}

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;

#[test]
fn session_new_send_raw_streams_to_the_sink_and_records_the_exit() {
    let script = fs::read_to_string(scenario::dir("streaming").join("script-0"))
        .unwrap()
        .replace("### eof", "### exit 0");
    let script = format!(
        "### args -p --input-format stream-json --output-format stream-json --verbose \
         --include-partial-messages --replay-user-messages --permission-prompt-tool stdio\n{script}"
    );
    let live = Live::new(&[&script]);
    let (session, run) = live.new_session();
    // The contract's IDs: a ULID session, whose first run is 1.
    let parsed: SessionId = session.parse().unwrap();
    assert_eq!(parsed.to_string(), session);
    assert_eq!(run, "1");
    let dir = live.dir(&session, &run);
    let intent: Intent = session_dir::read_json(&dir, INTENT).unwrap().unwrap();
    assert_eq!(intent.argv[0], live.claude.to_str().unwrap());
    assert!(!intent.env.contains_key(API_KEY.0));
    assert!(
        !fs::read_to_string(dir.join(INTENT))
            .unwrap()
            .contains(API_KEY.1)
    );

    let init = live.sent(&session, INIT);
    let user = live.sent(&session, &user_line("say hello"));
    let tail = wait_ended(&live, &session);
    assert_eq!(
        tail.ended,
        Some(RunState::Exited {
            status: Some(0),
            signal: None
        }),
        "{}",
        live.log()
    );
    assert_eq!(lines(&tail), out_lines(&dir));
    assert_eq!((tail.duplicates, tail.gaps), (0, 0));
    assert!(tail.lines.len() >= 10, "{tail:?}");
    assert!(
        String::from_utf8_lossy(&tail.lines.last().unwrap().bytes).contains(r#""type":"result""#)
    );

    let db = live.env.db();
    for intent in [&init, &user] {
        let row = outbox::get(&db, intent).unwrap().unwrap();
        assert_eq!(row.status, outbox::Status::Written);
    }
    assert_eq!(
        seal::ended(&db, &session, &run).unwrap(),
        Some(seal::End::Exited {
            status: Some(0),
            signal: None
        })
    );
    let status = live.env.status().unwrap();
    assert_eq!(
        run_state(&status, &run).state,
        RunState::Exited {
            status: Some(0),
            signal: None
        }
    );

    // The child got the environment chasmd built, and nothing else of
    // chasmd's.
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(live.fake.path().join("record-0")).unwrap()).unwrap();
    let env = &record["env"];
    assert_eq!(env["CHASM_RUN_ID"], intent.run_token.as_str());
    assert_eq!(env["WORKMUX_DISABLE_SET_WINDOW_STATUS"], "1");
    assert_eq!(env[API_KEY.0], API_KEY.1);
    assert!(env.get(SENTINEL).is_none(), "{env}");
    assert!(env.get("CHASM_CHANNEL").is_none(), "{env}");
    assert_eq!(
        Path::new(record["cwd"].as_str().unwrap()),
        intent.cwd.as_deref().unwrap()
    );

    // A run that has ended takes no more writes.
    assert!(matches!(live.send(&session, INIT), Response::Error(_)));
}

#[test]
fn kill_9_mid_line_and_restart_feeds_every_line_once() {
    let script = format!(
        ">>> {one}\
         {{\"type\":\"assistant\",\"n\":1}}\n\
         ### raw \"{{\\\"type\\\":\\\"assistant\\\",\\\"cut\\\":\"\n\
         >>> {two}\
         {{\"n\":2}}\n\
         {{\"type\":\"result\",\"n\":3}}\n\
         ### exit 0\n",
        one = user_line("one"),
        two = user_line("two"),
    );
    let mut live = Live::new(&[&script]);
    let (session, run) = live.new_session();
    let dir = live.dir(&session, &run);
    let pid = match run_state(&live.env.status().unwrap(), &run).state {
        RunState::Attached { child_pid } => child_pid,
        other => panic!("{other:?}"),
    };
    let one = live.sent(&session, &user_line("one"));
    // The first line reaches the sink live, and the turn stops inside the
    // next one.
    wait_until("output cut mid-line", || {
        fs::read(dir.join("out.bin")).is_ok_and(|out| out.ends_with(b"\"cut\":"))
            && live.tail(&session).lines.len() == 1
    });

    live.kill9();
    live.start();
    let status = live.env.status().unwrap();
    assert_eq!(
        run_state(&status, &run).state,
        RunState::Attached { child_pid: pid },
        "{status:#?}"
    );
    let two = live.sent(&session, &user_line("two"));
    let tail = wait_ended(&live, &session);
    assert_eq!((tail.duplicates, tail.gaps), (0, 0), "{tail:#?}");
    let want = out_lines(&dir);
    assert_eq!(lines(&tail), want);
    assert_eq!(want.len(), 3);
    assert_eq!(
        want[1].1,
        b"{\"type\":\"assistant\",\"cut\":{\"n\":2}\n".to_vec()
    );

    let counts = accepted_counts(
        &session_dir::scan_log::<InRecord>(&dir.join(IN_LOG))
            .unwrap()
            .records,
    );
    let db = live.env.db();
    for intent in [&one, &two] {
        let row = outbox::get(&db, intent).unwrap().unwrap();
        assert_eq!(row.status, outbox::Status::Written);
        assert_eq!(counts[&row.req_id], 1);
    }
}

#[test]
fn a_blocked_run_holds_up_only_its_own_session() {
    let hang = "### hang\n";
    let echo = format!(
        ">>> {}{{\"type\":\"result\"}}\n### exit 0\n",
        user_line("hi")
    );
    let live = Live::new(&[hang, &echo]);
    let (blocked, blocked_run) = live.new_session();
    // fake-claude takes scripts in start order: the first run's claude must
    // have taken its script before the second one starts.
    wait_until("the first claude to start", || {
        live.fake.path().join("record-0").exists()
    });
    let (open, _) = live.new_session();

    // Another controller with a higher epoch takes the first run over, as
    // a newer chasmd would: this chasmd leaves it to that one.
    let socket = live
        .env
        .paths
        .shim_socket_path(&blocked, &blocked_run)
        .unwrap();
    let mut other = UnixStream::connect(socket).unwrap();
    other.set_read_timeout(Some(TIMEOUT)).unwrap();
    let hello = Request::Hello {
        protocol: PROTOCOL,
        channel: live.env.paths.channel.to_string(),
        epoch: u64::MAX,
        role: Role::Controller,
        frames: false,
        session_id: Some(blocked.clone()),
        run_id: Some(blocked_run.clone()),
    };
    write_msg(&mut other, &hello).unwrap();
    let mut reader = BufReader::new(other.try_clone().unwrap());
    assert!(matches!(
        read_msg::<Event>(&mut reader).unwrap(),
        Some(Event::HelloAck { .. })
    ));
    wait_until("the run to be blocked", || {
        run_state(&live.env.status().unwrap(), &blocked_run).state == RunState::Blocked
    });

    let status = live.env.status().unwrap();
    assert!(status.scheduler_enabled, "{status:#?}");
    assert_eq!(status.phase, Phase::Recovering);
    assert_eq!(status.blocked_sessions, std::slice::from_ref(&blocked));
    match live.send(&blocked, INIT) {
        Response::Error(e) => assert!(e.contains("blocked"), "{e}"),
        other => panic!("{other:?}"),
    }

    let hi = live.sent(&open, &user_line("hi"));
    let tail = wait_ended(&live, &open);
    assert_eq!(tail.lines.len(), 1, "{tail:#?}");
    let row = outbox::get(&live.env.db(), &hi).unwrap().unwrap();
    assert_eq!(row.status, outbox::Status::Written);
    drop((other, reader));
}

/// A shim stand-in that refuses a write as `Unavailable` twice before
/// taking it: chasmd writes the same `req_id` again, later, and the row
/// after it only once it is taken.
#[test]
fn unavailable_writes_are_retried_with_the_same_req_id_in_order() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, _fake) = env.intent("s1", &run, "### hang\n");
    let _lock = session_dir::SessionLock::try_acquire(&dir)
        .unwrap()
        .unwrap();
    let mut sleeper = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = sleeper.id() as i32;
    let child = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid: procs::boot_session_uuid().unwrap(),
        start_us: procs::proc_info(pid).unwrap().start_us,
        run_id: run.clone(),
        run_token: String::new(),
    };
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    let row = env.enqueue("s1", &run, "p1", &user_line("x"));
    let next = env.enqueue("s1", &run, "p2", &user_line("y"));

    env.paths.ensure_shim_socket_dir().unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(env.paths.shim_socket_path("s1", &run).unwrap())
            .unwrap();
    let shim = std::thread::spawn({
        let run = run.clone();
        move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let hello: Request = read_msg(&mut reader).unwrap().unwrap();
            assert!(matches!(hello, Request::Hello { .. }));
            let ack = Event::HelloAck {
                protocol: PROTOCOL,
                kind: ShimKind::Agent,
                build_id: "test".into(),
                child_pid: pid,
                pgid: pid,
                out_start: 0,
                out_end: 0,
                session_id: Some("s1".into()),
                run_id: Some(run),
            };
            write_msg(&mut conn, &ack).unwrap();
            let attach: Request = read_msg(&mut reader).unwrap().unwrap();
            assert_eq!(attach, Request::Attach { from_offset: 0 });
            let mut writes = Vec::new();
            for (n, refuse) in [true, true, false, false].into_iter().enumerate() {
                let Request::Write { req_id, bytes } = read_msg(&mut reader).unwrap().unwrap()
                else {
                    panic!("expected a write");
                };
                writes.push((req_id, bytes, Instant::now()));
                if n == 0 {
                    // Nothing more comes until this write is answered.
                    conn.set_read_timeout(Some(Duration::from_millis(200)))
                        .unwrap();
                    assert!(read_msg::<Request>(&mut reader).is_err());
                    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
                }
                let event = if refuse {
                    Event::Refused {
                        reason: Refusal::Unavailable,
                        req_id: Some(req_id),
                        detail: "cannot log the write".into(),
                    }
                } else {
                    Event::WriteAck {
                        req_id,
                        state: WriteState::Written,
                    }
                };
                write_msg(&mut conn, &event).unwrap();
            }
            (writes, conn)
        }
    });

    let daemon = env.daemon();
    let (writes, _conn) = shim.join().unwrap();
    let ids: Vec<u128> = writes.iter().map(|w| w.0).collect();
    assert_eq!(ids, [row.req_id, row.req_id, row.req_id, next.req_id]);
    for pair in writes[..3].windows(2) {
        assert_eq!(pair[0].1, pair[1].1);
        assert!(pair[1].2 - pair[0].2 >= Duration::from_millis(40));
    }
    wait_until("the writes to be settled", || {
        env.outbox_status("p1") == outbox::Status::Written
            && env.outbox_status("p2") == outbox::Status::Written
    });
    assert!(daemon.status().outbox.iter().all(|e| !e.awaiting_ack));
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

/// The stdin lines a fake-claude script expects, in order.
fn inputs(script: &str) -> Vec<&str> {
    script
        .lines()
        .filter_map(|l| l.strip_prefix(">>> "))
        .collect()
}

fn text(items: &[(u64, Item)]) -> String {
    items
        .iter()
        .map(|(seq, item)| ctl::item_text(*seq, item) + "\n")
        .collect()
}

#[test]
fn an_open_request_and_the_timeline_survive_kill9_and_a_lost_cache() {
    let script = fs::read_to_string(scenario::dir("approval-pending").join("script-0")).unwrap();
    let mut live = Live::new(&[&script]);
    let (session, _) = live.new_session();
    let input = inputs(&script);
    live.sent(&session, input[0]);
    live.sent(&session, input[1]);
    wait_until("the request to be open", || {
        !live.live_state(&session).open_requests.is_empty()
    });
    let before = live.timeline(&session);
    let state = live.live_state(&session);
    assert_eq!(state.open_requests.len(), 1, "{state:?}");
    assert!(
        before
            .iter()
            .any(|(_, i)| matches!(i.body, ItemBody::Request { .. })),
        "{}",
        text(&before)
    );

    live.kill9();
    live.start();
    assert_eq!(live.live_state(&session).open_requests, state.open_requests);
    assert_eq!(text(&live.timeline(&session)), text(&before));
    assert_eq!(live.timeline(&session), before);

    live.kill9();
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(
            live.env
                .paths
                .data_dir
                .join(format!("cache.sqlite{suffix}")),
        );
    }
    live.start();
    assert_eq!(live.timeline(&session), before, "rebuilt from the runs");
    assert_eq!(live.live_state(&session).open_requests, state.open_requests);

    // The answer resolves it, live.
    live.sent(&session, input[2]);
    wait_until("the request to be answered", || {
        live.live_state(&session).open_requests.is_empty()
    });
    wait_until("the turn to finish", || {
        live.timeline(&session).iter().any(|(_, i)| {
            matches!(&i.body, ItemBody::AssistantText { text } if text.contains("README.md"))
        })
    });
}

#[test]
fn a_session_resumes_in_a_new_run_unless_its_transcript_diverged() {
    let first = fs::read_to_string(scenario::dir("resume").join("script-0")).unwrap();
    let second = fs::read_to_string(scenario::dir("resume").join("script-1"))
        .unwrap()
        .replace("### eof", "### exit 0");
    let live = Live::new(&[&first, &second]);
    let (session, run) = live.new_session();
    for line in inputs(&first) {
        live.sent(&session, line);
    }
    wait_ended(&live, &session);
    assert!(matches!(
        live.ctl(Ctl::SendRaw {
            session_id: session.clone(),
            json: "{}".into(),
            nonce: "late".into(),
        }),
        Response::Error(_)
    ));

    // Changed outside chasm since the run ended: blocked.
    let jsonl = live
        .fake
        .path()
        .join("projects/-tmp-project/3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915.jsonl");
    let left = fs::read(&jsonl).unwrap();
    // Answered once the session's ended runs are projected and recorded.
    live.live_state(&session);
    let copy = live
        .dir(&session, &run)
        .join("claude/3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915.jsonl");
    assert_eq!(fs::read(&copy).unwrap(), left, "copied when the run ended");
    fs::write(&jsonl, [&left[..], b"{}\n"].concat()).unwrap();
    let resume = || {
        live.ctl(Ctl::Resume {
            session_id: session.clone(),
        })
    };
    match resume() {
        Response::ResumeBlocked {
            check: ctl::Check::Diverged,
            ..
        } => {}
        other => panic!("{other:?}"),
    }

    // Gone, as Claude's cleanup leaves it: restored from the copy.
    fs::remove_file(&jsonl).unwrap();
    let new_run = match resume() {
        Response::Resumed {
            run_id,
            state: RunState::Attached { .. },
            check: ctl::Check::Restored,
        } => run_id,
        other => panic!("{other:?}\n{}", live.log()),
    };
    assert_eq!(new_run, "2");
    assert_eq!(fs::read(&jsonl).unwrap()[..left.len()], left[..]);
    let db = rusqlite::Connection::open(live.env.paths.data_dir.join("chasm.sqlite")).unwrap();
    let checks: Vec<(String, Option<String>)> = db
        .prepare("SELECT check_result, new_run FROM resume_attempts ORDER BY attempt_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        checks,
        [
            ("diverged".to_owned(), None),
            ("restored".to_owned(), Some("2".to_owned()))
        ]
    );

    for line in inputs(&second) {
        live.sent(&session, line);
    }
    let tail = wait_ended(&live, &session);
    assert_eq!(tail.run_id, "2");
    let items = live.timeline(&session);
    let users: Vec<&str> = items
        .iter()
        .filter_map(|(_, i)| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        users,
        ["run sleep 60 && echo done", "what happened to the command?"],
        "{}",
        text(&items)
    );
    assert!(text(&items).contains("its outcome is unknown"));
    let state = live.live_state(&session);
    assert_eq!(
        state.provider_session.as_deref(),
        Some("3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915")
    );
}
