//! chasmd starting, driving and following agent runs: real chasmd, shim and
//! fake-claude processes, driven over the ctl socket as `chasm ctl` does.

use crate::support;

use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use chasm_client::ctl::{self, Phase, Request as Ctl, Response, RunState, TailSnapshot};
use chasm_daemon::outbox;
use chasm_daemon::seal;
use chasm_fake::claude;
use chasm_model::{Item, ItemBody, SessionId};
use chasm_run::procs;
use chasm_run::sample;
use chasm_run::session_dir::{self, CHILD, ChildInfo, IN_LOG, INTENT, InRecord, Intent};
use chasm_shim_protocol::{
    Event, Features, PROTOCOL, Refusal, Request, Role, ShimKind, WriteState, read_msg, write_msg,
};
use support::live::{API_KEY, Live, SENTINEL};
use support::{Env, TIMEOUT, accepted_counts, run_state, user_line, wait_until};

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
    let script = fs::read_to_string(claude::dir("streaming").join("script-0"))
        .unwrap()
        .replace("### eof", "### exit 0");
    let script = format!(
        "### args -p --input-format stream-json --output-format stream-json --verbose \
         --include-partial-messages --include-hook-events --replay-user-messages \
         --permission-prompt-tool stdio \
         --allow-dangerously-skip-permissions\n{script}"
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
    // chasmd's, but chasmd's own channel.
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(live.fake.path().join("record-0")).unwrap()).unwrap();
    let env = &record["env"];
    assert_eq!(env["CHASM_RUN_ID"], intent.run_token.as_str());
    assert_eq!(env["WORKMUX_DISABLE_SET_WINDOW_STATUS"], "1");
    assert_eq!(env[API_KEY.0], API_KEY.1);
    assert!(env.get(SENTINEL).is_none(), "{env}");
    assert_eq!(env["CHASM_CHANNEL"], live.env.paths.channel.as_str());
    // It loads chasm's plugin, which chasmd wrote, and ran what the intent says.
    let plugin = live
        .env
        .paths
        .data_dir
        .join(chasm_daemon::plugin::CLAUDE.dir);
    let args: Vec<&str> = record["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(
        args.windows(2)
            .any(|w| w == ["--plugin-dir", plugin.to_str().unwrap()]),
        "{args:?}"
    );
    assert!(plugin.join("skills/chasm/SKILL.md").is_file());
    // The system prompt tells it where it runs, from a file.
    let hint = live
        .env
        .paths
        .data_dir
        .join(chasm_daemon::plugin::HINT_FILE);
    assert!(
        args.windows(2)
            .any(|w| w == ["--append-system-prompt-file", hint.to_str().unwrap()]),
        "{args:?}"
    );
    assert_eq!(
        fs::read_to_string(&hint).unwrap(),
        chasm_daemon::skill::HINT
    );
    support::live::assert_no_hint(&args);
    assert_eq!(args, intent.argv[1..]);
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
         ### raw \"{{\\\"n\\\":2}}}}\\n\"\n\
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
        fs::read(dir.join("out.bin")).is_ok_and(|out| out.ends_with(b"\n"))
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
    let want = out_lines(&dir);
    assert_eq!(lines(&tail), want);
    assert_eq!(want.len(), 3);
    assert_eq!(
        want[1].1,
        b"{\"type\":\"assistant\",\"cut\":{\"n\":2}}\n".to_vec()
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
fn a_line_too_long_to_keep_is_skipped_with_a_note_and_the_next_one_read() {
    let long = format!(
        "{{\"type\":\"assistant\",\"pad\":\"{}\"}}",
        "x".repeat(chasm_run::lines::MAX_LINE)
    );
    let script = format!(
        ">>> {one}\
         {{\"type\":\"system\",\"subtype\":\"status\"}}\n\
         {long}\n\
         {{\"type\":\"assistant\",\"message\":{{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"after-the-long-line\"}}]}}}}\n\
         ### exit 0\n",
        one = user_line("one"),
    );
    let live = Live::new(&[&script]);
    let (session, run) = live.new_session();
    let dir = live.dir(&session, &run);
    live.sent(&session, &user_line("one"));
    let tail = wait_ended(&live, &session);
    let out = out_lines(&dir);
    assert_eq!(out.len(), 3);
    let note: serde_json::Value = serde_json::from_slice(&out[1].1).unwrap();
    assert_eq!(note["chasm_withheld"]["bytes"], long.len() + 1);
    assert_eq!(lines(&tail), out);
    assert!(tail.skipped.is_empty());
    assert_eq!(tail.next_offset, out[2].0 + out[2].1.len() as u64);
    // The transcript notes it once and decodes the line after it.
    let mut notes = 0;
    wait_until("the line after it to be decoded", || {
        let json = serde_json::to_string(&live.timeline(&session)).unwrap();
        notes = json.matches("-byte line of the agent's output").count();
        json.contains("after-the-long-line")
    });
    assert_eq!(notes, 1, "{}", live.log());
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
        features: Features::EMPTY,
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
    assert_eq!(status.phase, Phase::Ready);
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
        start_us: sample::proc(pid).unwrap().start_us,
        run_id: run.clone(),
        run_token: String::new(),
        coalition: None,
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
                features: Features::EMPTY,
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
    assert_eq!(daemon.status().outbox.awaiting_ack, 0);
    let rows = daemon.outbox(0, ctl::OUTBOX_PAGE).unwrap();
    assert!(rows.entries.iter().all(|e| !e.awaiting_ack));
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
    let script = fs::read_to_string(claude::dir("approval-pending").join("script-0")).unwrap();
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
    assert_eq!(live.live_state(&session), state);

    // The answer resolves it, live.
    live.sent(&session, input[2]);
    wait_until("the request to be answered", || {
        live.live_state(&session).open_requests.is_empty()
    });
    wait_until("the turn to finish", || {
        live.timeline(&session).iter().any(|(_, i)| {
            matches!(&i.body, ItemBody::AssistantText { text, .. } if text.contains("README.md"))
        })
    });
}

#[test]
fn a_session_resumes_in_a_new_run_unless_its_transcript_diverged() {
    let first = fs::read_to_string(claude::dir("resume").join("script-0")).unwrap();
    let second = fs::read_to_string(claude::dir("resume").join("script-1"))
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

/// The agent's task list, model and context are live state: a restart
/// restores them from the cache, a lost cache rebuilds them from the runs,
/// and a resumed run goes on with the list by its IDs.
#[test]
fn the_task_list_and_context_survive_restarts_and_resumes() {
    let script = |n: usize| {
        fs::read_to_string(claude::dir("task-list").join(format!("script-{n}")))
            .unwrap()
            .replace("### eof", "### exit 0")
    };
    let (first, second) = (script(0), script(1));
    let mut live = Live::new(&[&first, &second]);
    let (session, _) = live.new_session();
    for line in inputs(&first) {
        live.sent(&session, line);
    }
    wait_ended(&live, &session);
    let facts = |live: &Live| {
        let state = live.live_state(&session);
        let steps: Vec<_> = state
            .todos
            .iter()
            .map(|t| {
                let timed = (t.started_ms.is_some(), t.ended_ms.is_some());
                (t.id.clone(), t.content.clone(), t.status, timed)
            })
            .collect();
        let context = state.context.map(|c| (c.tokens, c.window));
        (steps, state.model, context)
    };
    use chasm_model::TodoStatus::{Completed, InProgress, Pending};
    let step = |id: &str, content: &str, status, timed| {
        (Some(id.to_owned()), content.to_owned(), status, timed)
    };
    let planned = (
        vec![
            step("1", "write tests", InProgress, (true, false)),
            step("2", "ship it", Pending, (false, false)),
        ],
        Some("claude-opus-5-5".to_owned()),
        Some((Some(24903), Some(200000))),
    );
    assert_eq!(facts(&live), planned);

    live.kill9();
    live.start();
    assert_eq!(facts(&live), planned, "after a restart");
    live.kill9();
    let dir = &live.env.paths.data_dir;
    fs::remove_file(dir.join("cache.sqlite")).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(dir.join(format!("cache.sqlite{suffix}")));
    }
    live.start();
    assert_eq!(facts(&live), planned, "rebuilt without a cache");

    match live.ctl(Ctl::Resume {
        session_id: session.clone(),
    }) {
        Response::Resumed { .. } => {}
        other => panic!("{other:?}\n{}", live.log()),
    }
    for line in inputs(&second) {
        live.sent(&session, line);
    }
    let tail = wait_ended(&live, &session);
    assert_eq!(tail.run_id, "2");
    assert_eq!(
        facts(&live),
        (
            vec![
                step("1", "write tests", Completed, (true, true)),
                step("2", "ship it", InProgress, (true, false)),
            ],
            Some("claude-opus-5-5".to_owned()),
            Some((Some(26453), Some(200000))),
        )
    );
}

/// A tool output too long for its preview is read whole, in chunks, from
/// the line that carried it.
#[test]
fn a_long_tool_output_is_read_whole_in_chunks() {
    const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a916";
    let output: String = (0..200_000).map(|i| format!("line {i}\\n")).collect();
    let whole = output.replace("\\n", "\n");
    let line = |s: String| s + "\n";
    let script = [
        format!(">>> {}", user_line("Run it.")),
        line(format!(
            r#"{{"type":"system","subtype":"init","cwd":"/tmp","session_id":"{SID}","tools":[],"model":"m","permissionMode":"default","uuid":"init-u"}}"#
        )),
        line(format!(
            r#"{{"type":"assistant","message":{{"model":"m","id":"msg_1","type":"message","role":"assistant","content":[{{"type":"tool_use","id":"tu_1","name":"Bash","input":{{"command":"seq"}}}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"msg_1-u"}}"#
        )),
        line(format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"tu_1","content":"{output}","is_error":false}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"tr-u"}}"#
        )),
        line(format!(
            r#"{{"type":"result","subtype":"success","is_error":false,"result":"ok","stop_reason":"end_turn","num_turns":1,"session_id":"{SID}"}}"#
        )),
        "### eof\n".to_owned(),
    ]
    .concat();
    let live = Live::new(&[&script]);
    let (session, _) = live.new_session();
    live.sent(&session, &user_line("Run it."));
    let mut item = None;
    wait_until("the tool's result", || {
        item = live
            .timeline(&session)
            .into_iter()
            .find_map(|(_, i)| match &i.body {
                ItemBody::ToolCall {
                    result: Some(r), ..
                } if r.full.is_some() => Some(i.id.clone()),
                _ => None,
            });
        item.is_some()
    });
    let mut app = support::app::App::new(&live);
    // A fetch needs a connection that has been welcomed.
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |app| {
        (app.store.get(index)).is_some_and(|t| t.is_current())
    });
    let session_id: SessionId = session.parse().unwrap();
    let mut read = String::new();
    loop {
        let got = app.fetch(chasm_protocol::FetchReq::ItemContent {
            session: session_id,
            item: item.clone().unwrap(),
            offset: read.len() as u64,
            max: 256 << 10,
        });
        let Ok(chasm_protocol::FetchBody::ItemContent {
            text,
            offset,
            total,
        }) = got
        else {
            panic!("{got:?}\n{}", live.log());
        };
        assert_eq!(offset, read.len() as u64);
        assert_eq!(total, whole.len() as u64);
        read += &text;
        if read.len() as u64 >= total {
            break;
        }
    }
    assert_eq!(read, whole);
}

/// An image in a tool's result is read back from the run's evidence into a
/// file of the session's.
#[test]
fn an_image_a_tool_returned_is_read_back() {
    use base64::Engine as _;
    const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a917";
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x20\0\0\0\x10".to_vec();
    png.extend([7; 5000]);
    let image = serde_json::json!({"type": "image", "source": {
        "type": "base64", "media_type": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(&png)}});
    let records = [
        serde_json::json!({"type": "system", "subtype": "init", "cwd": "/tmp", "session_id": SID,
            "tools": [], "model": "m", "permissionMode": "default", "uuid": "init-u"}),
        serde_json::json!({"type": "assistant", "message": {"model": "m", "id": "msg_1",
            "type": "message", "role": "assistant", "content": [{"type": "tool_use", "id": "tu_1",
            "name": "Read", "input": {"file_path": "/tmp/a/shot.png"}}]},
            "parent_tool_use_id": null, "session_id": SID, "uuid": "msg_1-u"}),
        serde_json::json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "tu_1", "content": [image]}]},
            "parent_tool_use_id": null, "session_id": SID, "uuid": "tr-u"}),
        serde_json::json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "ok", "stop_reason": "end_turn", "num_turns": 1, "session_id": SID}),
    ];
    let script: String = std::iter::once(format!(">>> {}\n", user_line("Look.")))
        .chain(records.iter().map(|r| format!("{r}\n")))
        .chain(["### eof\n".to_owned()])
        .collect();
    let live = Live::new(&[&script]);
    let (session, _) = live.new_session();
    live.sent(&session, &user_line("Look."));
    let mut item = None;
    wait_until("the tool's result", || {
        item = (live.timeline(&session).into_iter()).find_map(|(_, i)| match &i.body {
            ItemBody::ToolCall {
                result: Some(r), ..
            } => Some((i.id.clone(), r.images.clone())),
            _ => None,
        });
        item.is_some()
    });
    let (item, images) = item.unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].size, Some((32, 16)));
    let mut app = support::app::App::new(&live);
    let got = app.fetch(chasm_protocol::FetchReq::ToolImage {
        session: session.parse().unwrap(),
        item,
        index: 0,
    });
    let Ok(chasm_protocol::FetchBody::ToolImage { path }) = got else {
        panic!("{got:?}\n{}", live.log());
    };
    assert_eq!(std::fs::read(&path).unwrap(), png);
    assert_eq!(path.file_name().unwrap(), "shot.png");
    let dir = live.env.paths.data_dir.join("sessions").join(&session);
    assert!(path.starts_with(dir), "{path:?}");
}

/// The output of a run is compressed once the run has ended, not before,
/// and is read as it was: raw lines, the timeline built anew, a tool's whole
/// output and its image. The session then goes on in a new run.
#[test]
fn an_ended_runs_output_is_compressed_and_reads_as_before() {
    use base64::Engine as _;
    use chasm_protocol::{FetchBody, FetchReq};
    use session_dir::{OUT, OUT_PACKED};
    // Nothing is compressed on a battery.
    if chasm_core::os::on_battery() {
        return;
    }
    const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a918";
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x20\0\0\0\x10".to_vec();
    png.extend((0..200_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8));
    let image = serde_json::json!({"type": "image", "source": {
        "type": "base64", "media_type": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(&png)}});
    let long: String = (0..60_000).map(|i| format!("line {i}\n")).collect();
    let call = |n: u32, name: &str, input: serde_json::Value| {
        serde_json::json!({"type": "assistant", "message": {"model": "m", "id": format!("msg_{n}"),
            "type": "message", "role": "assistant", "content": [{"type": "tool_use",
            "id": format!("tu_{n}"), "name": name, "input": input}]},
            "parent_tool_use_id": null, "session_id": SID, "uuid": format!("msg_{n}-u")})
    };
    let returned = |n: u32, content: serde_json::Value| {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("tu_{n}"), "content": content}]},
            "parent_tool_use_id": null, "session_id": SID, "uuid": format!("tr_{n}-u")})
    };
    let init = serde_json::json!({"type": "system", "subtype": "init", "cwd": "/tmp",
        "session_id": SID, "tools": [], "model": "m", "permissionMode": "default",
        "uuid": "init-u"});
    let result = serde_json::json!({"type": "result", "subtype": "success", "is_error": false,
        "result": "ok", "stop_reason": "end_turn", "num_turns": 1, "session_id": SID});
    let first = [
        format!(">>> {}", user_line("Look.")),
        init.to_string(),
        call(
            1,
            "Read",
            serde_json::json!({"file_path": "/tmp/a/shot.png"}),
        )
        .to_string(),
        returned(1, serde_json::json!([image])).to_string(),
        call(2, "Bash", serde_json::json!({"command": "seq"})).to_string(),
        returned(2, serde_json::json!(long)).to_string(),
        result.to_string(),
        format!(">>> {}", user_line("Stop.")),
        format!(
            "### append $FAKE_CLAUDE_DIR/projects/-tmp/{SID}.jsonl \
             {{\"type\":\"user\",\"sessionId\":\"{SID}\",\"uuid\":\"u\",\"parentUuid\":null}}"
        ),
        "### exit 0\n".to_owned(),
    ]
    .join("\n");
    let second = [
        format!(">>> {}", user_line("Again.")),
        init.to_string(),
        result.to_string(),
        "### exit 0\n".to_owned(),
    ]
    .join("\n");
    let mut live = Live::with_config(&[&first, &second], &[], "retention:\n  prune_every: 1s\n");
    let (session, run) = live.new_session();
    let dir = live.dir(&session, &run);
    live.sent(&session, &user_line("Look."));
    wait_until("the turn to end", || {
        let state = live.live_state(&session);
        state.last_turn_end.is_some()
    });
    // Some passes go by.
    std::thread::sleep(Duration::from_millis(2500));
    assert!(dir.join(OUT).exists() && !dir.join(OUT_PACKED).exists());
    let raw = fs::read(dir.join(OUT)).unwrap();

    live.sent(&session, &user_line("Stop."));
    let before = wait_ended(&live, &session);
    wait_until("the output to be compressed", || !dir.join(OUT).exists());
    let packed = fs::metadata(dir.join(OUT_PACKED)).unwrap().len();
    assert!(packed < raw.len() as u64 / 2, "{packed}");
    let mut out = Vec::new();
    chasm_daemon::spool::read_out(&dir, 0, None, |_, bytes| {
        out.extend_from_slice(bytes);
        Ok(())
    })
    .unwrap();
    assert!(out.starts_with(&raw));
    let timeline = live.timeline(&session);

    // With what was built of the output before gone.
    live.kill9();
    for name in ["cache.sqlite", "cache.sqlite-wal", "cache.sqlite-shm"] {
        let _ = fs::remove_file(live.env.paths.data_dir.join(name));
    }
    live.start();
    assert_eq!(lines(&live.tail(&session)), lines(&before));
    wait_until("the timeline", || {
        live.timeline(&session).len() >= timeline.len()
    });
    assert_eq!(live.timeline(&session), timeline);
    let mut app = support::app::App::new(&live);
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |app| {
        (app.store.get(index)).is_some_and(|t| t.is_current())
    });
    let id: SessionId = session.parse().unwrap();
    let called = |n: usize| {
        let calls = timeline
            .iter()
            .filter(|(_, i)| matches!(i.body, ItemBody::ToolCall { .. }));
        calls.map(|(_, i)| i.id.clone()).nth(n).unwrap()
    };
    let mut read = String::new();
    while read.len() < long.len() {
        let got = app.fetch(FetchReq::ItemContent {
            session: id,
            item: called(1),
            offset: read.len() as u64,
            max: 1 << 20,
        });
        let Ok(FetchBody::ItemContent { text, .. }) = got else {
            panic!("{got:?}\n{}", live.log());
        };
        read += &text;
    }
    assert!(read == long);
    let got = app.fetch(FetchReq::ToolImage {
        session: id,
        item: called(0),
        index: 0,
    });
    let Ok(FetchBody::ToolImage { path }) = got else {
        panic!("{got:?}\n{}", live.log());
    };
    assert!(fs::read(&path).unwrap() == png);

    match live.ctl(Ctl::Resume {
        session_id: session.clone(),
    }) {
        Response::Resumed { .. } => {}
        other => panic!("{other:?}\n{}", live.log()),
    }
    live.sent(&session, &user_line("Again."));
    assert_eq!(wait_ended(&live, &session).run_id, "2");
    let after = live.timeline(&session);
    assert_eq!(after[..timeline.len()], timeline[..]);
    assert!(after.len() > timeline.len());
}
