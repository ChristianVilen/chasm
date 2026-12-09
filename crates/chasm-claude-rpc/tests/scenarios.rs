//! Runs each checked-in scenario through `fake-claude` and reads its stdout
//! with the crate's framing and protocol code.

use std::io::{Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use chasm_claude_rpc::protocol::{result_error, user_message};
use chasm_claude_rpc::scenario;
use chasm_model::PromptContent;
use serde_json::{Value, json};

mod support;
use support::framing::{Closed, Malformed, read_records};
use support::{Init, control_request, control_success, permission_allow};

const MAX_RECORD: usize = 1 << 20;
const TIMEOUT: Duration = Duration::from_secs(10);
const SESSION: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

type Record = Result<Value, Malformed>;

/// Counts reads that start partway through a UTF-8 character, that is,
/// reads whose previous one ended inside it.
struct Tap<R> {
    inner: R,
    mid_char: Arc<AtomicUsize>,
}

impl<R: Read> Read for Tap<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 && (0x80..0xC0).contains(&buf[0]) {
            self.mid_char.fetch_add(1, Ordering::SeqCst);
        }
        Ok(n)
    }
}

/// A running fake-claude whose stdout records arrive on a channel.
struct Fake {
    child: Child,
    stdin: Option<ChildStdin>,
    records: Receiver<Result<Record, Closed>>,
    mid_char: Arc<AtomicUsize>,
}

impl Fake {
    fn start(dir: &Path, args: &[&str]) -> Self {
        Self::start_with(dir, args, None)
    }

    /// Starts the fake with `config` as its `CLAUDE_CONFIG_DIR`, where
    /// respond mode writes the transcript; none without.
    fn start_with(dir: &Path, args: &[&str], config: Option<&Path>) -> Self {
        let mut command = Command::new(chasm_claude_rpc::scenario::own_bin(
            chasm_claude_rpc::scenario::FAKE_CLAUDE_ENV,
            env!("CARGO_BIN_EXE_fake-claude"),
        ));
        command.args(args).env("FAKE_CLAUDE_DIR", dir);
        match config {
            Some(config) => command.env("CLAUDE_CONFIG_DIR", config),
            None => command.env_remove("CLAUDE_CONFIG_DIR"),
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mid_char = Arc::new(AtomicUsize::new(0));
        let stdout = Tap {
            inner: child.stdout.take().unwrap(),
            mid_char: mid_char.clone(),
        };
        let (tx, records) = channel();
        std::thread::spawn(move || {
            let closed = read_records(stdout, MAX_RECORD, |record| {
                let _ = tx.send(Ok(record));
            });
            let _ = tx.send(Err(closed));
        });
        Self {
            stdin: child.stdin.take(),
            child,
            records,
            mid_char,
        }
    }

    /// Starts the fake and completes the `initialize` exchange every
    /// scenario opens with.
    fn initialized(dir: &Path, args: &[&str]) -> (Self, Init) {
        let mut fake = Self::start(dir, args);
        fake.send(&control_request("req-7", json!({"subtype": "initialize"})));
        let response = fake.next();
        assert_eq!(response["response"]["subtype"], "success");
        assert_eq!(response["response"]["request_id"], "req-7");
        let init = Init::parse(&response["response"]["response"]);
        (fake, init)
    }

    fn send(&mut self, line: &str) {
        self.stdin
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    /// The next record, failing if stdout ends first.
    fn next(&self) -> Value {
        match self.records.recv_timeout(TIMEOUT).unwrap() {
            Ok(record) => record.unwrap(),
            Err(closed) => panic!("stdout closed early: {closed:?}"),
        }
    }

    /// Closes stdin and returns the remaining records and the exit status.
    fn finish(mut self) -> (Vec<Record>, ExitStatus) {
        self.stdin = None;
        let mut rest = Vec::new();
        loop {
            match self.records.recv_timeout(TIMEOUT).unwrap() {
                Ok(record) => rest.push(record),
                Err(closed) => {
                    assert_eq!(closed, Closed::Eof);
                    break;
                }
            }
        }
        let status = self.child.wait().unwrap();
        (rest, status)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn installed(name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    scenario::install(name, dir.path()).unwrap();
    dir
}

fn prompt(text: &str, uuid: &str) -> String {
    user_message(&[PromptContent::Text(text.into())], Some(uuid))
}

fn all_json(records: Vec<Record>) -> Vec<Value> {
    records.into_iter().map(Result::unwrap).collect()
}

fn position(frames: &[Value], pred: impl Fn(&Value) -> bool) -> usize {
    frames.iter().position(pred).expect("a matching frame")
}

fn kind(frame: &Value) -> (&str, &str) {
    (
        frame["type"].as_str().unwrap_or(""),
        frame["subtype"].as_str().unwrap_or(""),
    )
}

#[test]
fn every_scenario_is_listed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios");
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    found.sort();
    let mut listed = scenario::NAMES.to_vec();
    listed.sort();
    assert_eq!(found, listed);
}

#[test]
fn streaming_reassembles_records_split_across_writes() {
    let dir = installed("streaming");
    let (mut fake, init) = Fake::initialized(dir.path(), &[]);
    assert_eq!(init.models[0].value, "haiku");
    assert_eq!(init.models[0].effort_levels, ["low", "high"]);

    let uuid = "8b1e3c52-6d4f-4a19-b7e0-2c5f9a3d1e68";
    fake.send(&prompt("say hello", uuid));
    let mid_char = fake.mid_char.clone();
    let (records, status) = fake.finish();
    assert!(status.success());
    assert!(
        mid_char.load(Ordering::SeqCst) > 0,
        "no write ended inside a character"
    );
    let frames = all_json(records);
    let kinds: Vec<_> = frames.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            ("system", "init"),
            ("user", ""),
            ("stream_event", ""),
            ("stream_event", ""),
            ("stream_event", ""),
            ("stream_event", ""),
            ("stream_event", ""),
            ("assistant", ""),
            ("stream_event", ""),
            ("result", "success"),
        ]
    );
    assert_eq!(frames[1]["uuid"], uuid);
    assert_eq!(frames[1]["isReplay"], true);
    let streamed: String = frames
        .iter()
        .filter(|frame| frame["event"]["index"] == 0)
        .filter_map(|frame| frame["event"]["delta"]["text"].as_str())
        .collect();
    assert_eq!(streamed, "héllo wörld ✓\u{2028}");
    assert_eq!(frames[7]["message"]["content"][0]["text"], streamed);
    assert_eq!(result_error(&frames[9]), None);
}

#[test]
fn approval_stays_pending_until_answered() {
    let dir = installed("approval-pending");
    let (mut fake, _) = Fake::initialized(dir.path(), &[]);
    fake.send(&prompt(
        "list the files",
        "c4a7e915-0f3b-4d68-a2c1-7e9b5d03f4a2",
    ));
    let request = loop {
        let frame = fake.next();
        assert_ne!(frame["type"], "result", "the turn ended unanswered");
        if frame["type"] == "control_request" {
            break frame;
        }
    };
    assert_eq!(request["request"]["subtype"], "can_use_tool");
    assert_eq!(request["request"]["tool_use_id"], "toolu_a1");

    // Nothing more comes and claude stays up while the request is open.
    assert!(matches!(
        fake.records.recv_timeout(Duration::from_millis(200)),
        Err(RecvTimeoutError::Timeout)
    ));
    assert!(fake.child.try_wait().unwrap().is_none());

    let id = request["request_id"].as_str().unwrap();
    let input = request["request"]["input"].clone();
    fake.send(&control_success(id, permission_allow(input)));
    let (records, status) = fake.finish();
    assert!(status.success());
    let frames = all_json(records);
    // Claude echoes the answer, then runs the tool.
    assert_eq!(kind(&frames[0]), ("control_response", ""));
    assert_eq!(frames[0]["response"]["request_id"], id);
    assert_eq!(frames[0]["response"]["response"]["behavior"], "allow");
    assert_eq!(
        frames[1]["message"]["content"][0]["tool_use_id"],
        "toolu_a1"
    );
    let result = frames.last().unwrap();
    assert_eq!(kind(result), ("result", "success"));
    assert_eq!(result_error(result), None);
}

#[test]
fn background_task_outlives_the_turn() {
    let dir = installed("background-task");
    let (mut fake, _) = Fake::initialized(dir.path(), &[]);
    let first = "Use the Bash tool with run_in_background set to true to run exactly: \
                 sleep 4; echo finished. Then reply with only the word started.";
    let second = "Use the Bash tool with run_in_background set to true to run exactly: \
                  sleep 300. Then reply with only the word started.";
    fake.send(&prompt(first, "5d92b0e7-71c4-4f3a-9e86-b3a1c0d8e254"));
    fake.send(&prompt(second, "0b1c2d3e-4f50-4617-8293-a4b5c6d7e8f9"));
    fake.send(&control_request(
        "stop-9",
        json!({"subtype": "stop_task", "task_id": "bsc2c2wxb"}),
    ));
    let (records, status) = fake.finish();
    assert!(status.success());
    let frames = all_json(records);
    let find = |from: usize, pred: &dyn Fn(&Value) -> bool| from + position(&frames[from..], pred);

    // The first task finishes after its turn's result, and claude starts a
    // turn of its own to report it, with no user message.
    let started = find(0, &|f| kind(f) == ("system", "task_started"));
    let result = find(started, &|f| f["type"] == "result");
    let notified = find(result, &|f| kind(f) == ("system", "task_notification"));
    assert_eq!(frames[started]["is_backgrounded"], true);
    assert_eq!(frames[started]["task_id"], frames[notified]["task_id"]);
    assert_eq!(
        frames[started]["tool_use_id"],
        frames[notified]["tool_use_id"]
    );
    assert_eq!(frames[notified]["status"], "completed");
    assert_eq!(result_error(&frames[result]), None);
    let woken = find(notified, &|f| f["type"] == "result");
    let between = &frames[notified..woken];
    assert!(between.iter().any(|f| kind(f) == ("system", "init")));
    assert!(between.iter().any(|f| f["type"] == "assistant"));
    assert!(between.iter().all(|f| f["type"] != "user"));

    // The second is stopped after its turn ended.
    let started = find(woken, &|f| kind(f) == ("system", "task_started"));
    let result = find(started, &|f| f["type"] == "result");
    let updated = find(result, &|f| kind(f) == ("system", "task_updated"));
    let notified = find(updated, &|f| kind(f) == ("system", "task_notification"));
    let stopped = find(notified, &|f| f["type"] == "control_response");
    assert_eq!(frames[updated]["task_id"], "bsc2c2wxb");
    assert_eq!(frames[updated]["patch"]["status"], "killed");
    assert_eq!(frames[notified]["status"], "stopped");
    assert_eq!(frames[stopped]["response"]["request_id"], "stop-9");
}

#[test]
fn crash_mid_turn_leaves_a_torn_record_and_no_result() {
    let dir = installed("crash-mid-turn");
    let (mut fake, _) = Fake::initialized(dir.path(), &[]);
    fake.send(&prompt(
        "run the tests",
        "e1f0a3c6-2b8d-4c57-8a9e-4d6b2f1c0a73",
    ));
    let (mut records, status) = fake.finish();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let torn = records.pop().unwrap().unwrap_err();
    assert!(torn.bytes.starts_with(br#"{"type":"assistant""#));
    let frames = all_json(records);
    assert!(frames.iter().all(|f| f["type"] != "result"));
    let call = frames.last().unwrap();
    assert_eq!(call["message"]["content"][0]["type"], "tool_use");
}

#[test]
fn resume_keeps_the_session_id() {
    let dir = installed("resume");
    let (mut first, _) = Fake::initialized(dir.path(), &[]);
    first.send(&prompt(
        "run sleep 60 && echo done",
        "6a3f9d21-8c0e-4b75-b1d4-9e2c7a5f3b80",
    ));
    let (records, status) = first.finish();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let first = all_json(records);
    assert!(first.iter().all(|f| f["type"] != "result"));
    assert_eq!(kind(&first[0]), ("system", "init"));
    let session = first[0]["session_id"].as_str().unwrap().to_owned();
    assert_eq!(session, SESSION);
    let assistant = first.last().unwrap();
    let call = &assistant["message"]["content"][0];
    assert_eq!(call["type"], "tool_use");

    // Not the script's uuid: the fake maps it to the one sent.
    let uuid = "0f9e8d7c-6b5a-4938-a271-605f4e3d2c1b";
    let (mut second, _) = Fake::initialized(dir.path(), &["--resume", &session]);
    second.send(&prompt("what happened to the command?", uuid));
    let (records, status) = second.finish();
    assert!(status.success());
    let second = all_json(records);
    assert_eq!(kind(&second[0]), ("system", "init"));
    assert_eq!(second[0]["session_id"], session);
    assert_eq!(second[1]["uuid"], uuid);
    let result = second.last().unwrap();
    assert_eq!(kind(result), ("result", "success"));
    assert_eq!(result["session_id"], session);
    assert_eq!(result_error(result), None);
    // The synthetic lines go to the session JSONL only.
    let stdout = serde_json::to_string(&second).unwrap();
    assert!(!stdout.contains("<synthetic>") && !stdout.contains("interrupted"));

    let path = dir
        .path()
        .join("projects/-tmp-project")
        .join(format!("{session}.jsonl"));
    let mut lines = Vec::new();
    let closed = read_records(std::fs::File::open(path).unwrap(), MAX_RECORD, |line| {
        lines.push(line.unwrap())
    });
    assert_eq!(closed, Closed::Eof);
    let prompt = position(&lines, |line| line["uuid"] == uuid);
    let [interrupted, synthetic] = [&lines[prompt - 2], &lines[prompt - 1]];
    assert_eq!(interrupted["toolDenialKind"], "interrupted");
    assert_eq!(interrupted["parentUuid"], assistant["uuid"]);
    let block = &interrupted["message"]["content"][0];
    assert_eq!(block["tool_use_id"], call["id"]);
    assert_eq!(block["is_error"], true);
    assert_eq!(synthetic["message"]["model"], "<synthetic>");
    assert_eq!(lines[prompt]["parentUuid"], synthetic["uuid"]);
}

#[test]
fn resume_requires_the_session_id() {
    let dir = installed("resume");
    std::fs::rename(dir.path().join("script-1"), dir.path().join("script-0")).unwrap();
    let fake = Fake::start(dir.path(), &["--resume", "another-session"]);
    let (records, status) = fake.finish();
    assert!(records.is_empty());
    assert_eq!(status.code(), Some(99));
}

/// The frames up to and including the next one matching `pred`.
fn until(fake: &Fake, pred: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut frames = Vec::new();
    loop {
        let frame = fake.next();
        let done = pred(&frame);
        frames.push(frame);
        if done {
            return frames;
        }
    }
}

fn is_result(frame: &Value) -> bool {
    frame["type"] == "result"
}

#[test]
fn respond_raises_each_cause_on_demand_and_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script-default"), "### respond\n").unwrap();
    let (mut fake, _) = Fake::initialized(dir.path(), &[]);

    // An approval waits for its answer, then completes; a second one is
    // a new request.
    let mut ids = Vec::new();
    for n in 0..2 {
        let uuid = format!("0000000{n}-0000-4000-8000-000000000000");
        fake.send(&prompt("approval please", &uuid));
        let frames = until(&fake, |f| f["type"] == "control_request");
        assert_eq!(kind(&frames[0]), ("system", "init"));
        assert_eq!(frames[1]["uuid"], uuid.as_str());
        assert_eq!(frames[1]["isReplay"], true);
        let request = frames.last().unwrap();
        assert_eq!(request["request"]["tool_name"], "Bash");
        let id = request["request_id"].as_str().unwrap().to_owned();
        let input = request["request"]["input"].clone();
        fake.send(&control_success(&id, permission_allow(input)));
        let end = until(&fake, is_result);
        assert_eq!(end[0]["response"]["request_id"], id.as_str());
        assert_eq!(result_error(end.last().unwrap()), None);
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);

    fake.send(&prompt("question", "q"));
    let request = until(&fake, |f| f["type"] == "control_request")
        .pop()
        .unwrap();
    assert_eq!(request["request"]["tool_name"], "AskUserQuestion");
    let id = request["request_id"].as_str().unwrap();
    fake.send(&control_success(
        id,
        json!({"behavior": "deny", "message": "no"}),
    ));
    assert_eq!(result_error(until(&fake, is_result).last().unwrap()), None);

    fake.send(&prompt("rate-limit", "r"));
    let frames = until(&fake, is_result);
    let limit = frames
        .iter()
        .find(|f| f["type"] == "rate_limit_event")
        .unwrap();
    assert_eq!(limit["rate_limit_info"]["status"], "rejected");
    assert!(result_error(frames.last().unwrap()).is_some());

    // The next turn reports the limit lifted.
    fake.send(&prompt("fail", "f"));
    let frames = until(&fake, is_result);
    let limit = frames
        .iter()
        .find(|f| f["type"] == "rate_limit_event")
        .unwrap();
    assert_eq!(limit["rate_limit_info"]["status"], "allowed");
    assert!(result_error(frames.last().unwrap()).is_some());

    fake.send(&prompt("interrupt", "i"));
    let end = until(&fake, is_result).pop().unwrap();
    assert_eq!(end["terminal_reason"], "aborted_streaming");

    // `work` runs until an interrupt ends it.
    fake.send(&prompt("work", "w"));
    until(&fake, |f| f["type"] == "assistant");
    // One aimed at another prompt's turn is only acknowledged.
    let stale = json!({"subtype": "interrupt", "for_user_message_uuids": ["f"]});
    fake.send(&control_request("int-0", stale));
    assert_eq!(fake.next()["response"]["request_id"], "int-0");
    let mine = json!({"subtype": "interrupt", "for_user_message_uuids": ["w"]});
    fake.send(&control_request("int-1", mine));
    let frames = until(&fake, is_result);
    assert_eq!(frames[0]["response"]["request_id"], "int-1");
    assert_eq!(
        frames[1]["tool_result_meta"][0]["non_execution_kind"],
        "user-rejected"
    );
    assert_eq!(frames.last().unwrap()["terminal_reason"], "aborted_tools");

    // An interrupt withdraws an open request.
    fake.send(&prompt("approval", "a"));
    let request = until(&fake, |f| f["type"] == "control_request")
        .pop()
        .unwrap();
    fake.send(&control_request("int-2", json!({"subtype": "interrupt"})));
    let frames = until(&fake, is_result);
    assert_eq!(frames[1]["type"], "control_cancel_request");
    assert_eq!(frames[1]["request_id"], request["request_id"]);

    fake.send(&prompt("long", "l"));
    let frames = until(&fake, is_result);
    let tools = frames
        .iter()
        .filter(|f| f["message"]["content"][0]["type"] == "tool_use")
        .count();
    assert!(tools >= 30, "{tools} tool calls");

    fake.send(&prompt("anything else", "d"));
    assert_eq!(result_error(until(&fake, is_result).last().unwrap()), None);

    let (rest, status) = fake.finish();
    assert!(rest.is_empty());
    assert!(status.success());
}

/// Respond mode chains its transcript by `parentUuid`, a fork continues a
/// new session from a copy of it through the entry named, and every prompt
/// read is logged.
#[test]
fn respond_forks_its_transcript_and_logs_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script-default"), "### respond\n").unwrap();
    let mut fake = Fake::start_with(dir.path(), &[], Some(config.path()));
    let (a, b) = (
        "00000000-0000-4000-8000-00000000000a",
        "00000000-0000-4000-8000-00000000000b",
    );
    fake.send(&prompt("done one", a));
    let first = until(&fake, is_result);
    fake.send(&prompt("done two", b));
    until(&fake, is_result);
    let (_, status) = fake.finish();
    assert!(status.success());
    let sid = first[0]["session_id"].as_str().unwrap().to_owned();
    let reply = first.iter().find(|f| f["type"] == "assistant").unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    let cwd = std::env::current_dir().unwrap();
    let project = config
        .path()
        .join("projects")
        .join(cwd.to_str().unwrap().replace(['/', '.'], "-"));
    let entries = |sid: &str| -> Vec<(Value, Value)> {
        std::fs::read_to_string(project.join(format!("{sid}.jsonl")))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .map(|e| (e["uuid"].clone(), e["parentUuid"].clone()))
            .collect()
    };
    let source = entries(&sid);
    assert_eq!(source.len(), 4);
    assert_eq!(source[0], (json!(a), Value::Null));
    assert_eq!(source[1], (json!(reply), json!(a)));
    assert_eq!(source[2], (json!(b), json!(reply)));
    assert_eq!(source[3].1, json!(b));
    let received = std::fs::read_to_string(dir.path().join("received-0")).unwrap();
    let uuids: Vec<Value> = received
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["uuid"].clone())
        .collect();
    assert_eq!(uuids, [json!(a), json!(b)]);

    let c = "00000000-0000-4000-8000-00000000000c";
    let args = [
        "--resume",
        &sid,
        "--fork-session",
        "--resume-session-at",
        &reply,
    ];
    let mut fork = Fake::start_with(dir.path(), &args, Some(config.path()));
    fork.send(&prompt("done three", c));
    let frames = until(&fork, is_result);
    fork.finish();
    let child = frames[0]["session_id"].as_str().unwrap().to_owned();
    assert_ne!(child, sid);
    let forked = entries(&child);
    assert_eq!(forked[..2], source[..2]);
    assert_eq!(forked[2], (json!(c), json!(reply)));
    assert_eq!(forked.len(), 4);
    // The source is left as it was.
    assert_eq!(entries(&sid), source);

    // A fork at a message the source lacks, or of a source it can't
    // read, fails to start.
    let unknown = "00000000-0000-4000-8000-0000000000ff";
    for args in [
        [
            "--resume",
            &sid,
            "--fork-session",
            "--resume-session-at",
            unknown,
        ],
        [
            "--resume",
            unknown,
            "--fork-session",
            "--resume-session-at",
            &reply,
        ],
    ] {
        let (_, status) = Fake::start_with(dir.path(), &args, Some(config.path())).finish();
        assert!(!status.success(), "{args:?}");
    }
}
