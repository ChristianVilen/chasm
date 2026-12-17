//! Runs each checked-in scenario through `fake-claude` and reads its stdout
//! with the crate's framing and protocol code.

use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use chasm_claude::protocol::{result_error, user_message};
use chasm_fake::claude;
use chasm_model::PromptContent;
use serde_json::{Value, json};

mod support;
use chasm_run::lines::{LineSplitter, Record as LineRecord};
use support::{Init, control_request, control_success, permission_allow};

const MAX_RECORD: usize = 1 << 20;
const TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(unix)]
const SESSION: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Closed {
    Eof,
    Error(String),
    Oversized(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Malformed {
    bytes: Vec<u8>,
    error: String,
}

type Record = Result<Value, Malformed>;

fn parse_record(raw: &[u8], on_record: &mut impl FnMut(Record)) {
    let trimmed = raw.strip_suffix(b"\n").unwrap_or(raw);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return;
    }
    match serde_json::from_slice(trimmed) {
        Ok(value) => on_record(Ok(value)),
        Err(err) => on_record(Err(Malformed {
            bytes: trimmed.to_vec(),
            error: err.to_string(),
        })),
    }
}

fn read_records(mut stdout: impl Read, max: usize, mut on_record: impl FnMut(Record)) -> Closed {
    let mut splitter = LineSplitter::with_max(0, max);
    let mut buf = [0u8; 8192];
    let mut oversized = false;
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => {
                if let Some((_, rec)) = splitter.tail() {
                    match rec {
                        LineRecord::Line(bytes) => parse_record(bytes, &mut on_record),
                        LineRecord::Oversized { .. } => return Closed::Oversized(max),
                    }
                }
                return Closed::Eof;
            }
            Ok(n) => {
                splitter.push(&buf[..n], |_, rec| match rec {
                    LineRecord::Line(bytes) => parse_record(bytes, &mut on_record),
                    LineRecord::Oversized { .. } => oversized = true,
                });
                if oversized {
                    return Closed::Oversized(max);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Closed::Error(err.to_string()),
        }
    }
}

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
        let mut command = Command::new(chasm_fake::locate::own_bin(
            chasm_fake::claude::FAKE_CLAUDE_ENV,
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

    /// Allows the permission `request` as asked.
    fn allow(&mut self, request: &Value) {
        let id = request["request_id"].as_str().unwrap();
        let input = request["request"]["input"].clone();
        self.send(&control_success(id, permission_allow(input)));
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
    claude::install(name, dir.path()).unwrap();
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
    let dir = chasm_fake::claude::dir("");
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    found.sort();
    let mut listed = claude::NAMES.to_vec();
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
    fake.allow(&request);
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
#[cfg(unix)]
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
#[cfg(unix)]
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

/// A step expecting one of chasmd's own requests reads that one and still
/// skips requests of the other kinds.
#[test]
fn a_step_expecting_a_probe_skips_the_other_probes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("script-default"),
        concat!(
            r#">>> {"type":"control_request","request_id":"poll","request":{"subtype":"mcp_status"}}"#,
            "\n",
            r#"{"type":"control_response","response":{"request_id":"poll","subtype":"success","response":{}}}"#,
            "\n### eof\n",
        ),
    )
    .unwrap();
    let mut fake = Fake::start(dir.path(), &[]);
    for (id, subtype) in [
        ("a", "initialize"),
        ("b", "get_settings"),
        ("c", "get_context_usage"),
        ("d", "mcp_status"),
    ] {
        fake.send(&control_request(id, json!({"subtype": subtype})));
    }
    assert_eq!(fake.next()["response"]["request_id"], "d");
    let (records, status) = fake.finish();
    assert!(records.is_empty());
    assert!(status.success());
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
        fake.allow(request);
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
        .join(chasm_fake::claude::project_name(cwd.to_str().unwrap()));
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

    // Nor does one at a message the source compacted away since.
    let mut compacting = Fake::start_with(dir.path(), &["--resume", &sid], Some(config.path()));
    compacting.send(&prompt("done four", "00000000-0000-4000-8000-00000000000d"));
    until(&compacting, is_result);
    compacting.send(&prompt("/compact", "00000000-0000-4000-8000-00000000000e"));
    until(&compacting, is_result);
    compacting.finish();
    let args = [
        "--resume",
        &sid,
        "--fork-session",
        "--resume-session-at",
        &reply,
    ];
    let (_, status) = Fake::start_with(dir.path(), &args, Some(config.path())).finish();
    assert!(!status.success());
}

/// A respond-mode fake after `text` started its background subagents, and
/// the frames of that turn.
fn subagents(text: &str) -> (tempfile::TempDir, Fake, Vec<Value>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script-default"), "### respond\n").unwrap();
    let (mut fake, _) = Fake::initialized(dir.path(), &[]);
    fake.send(&prompt(text, "a"));
    let turn = until(&fake, is_result);
    (dir, fake, turn)
}

fn of_kind<'a>(frames: &'a [Value], want: (&str, &str)) -> Vec<&'a Value> {
    frames.iter().filter(|f| kind(f) == want).collect()
}

/// Whether `frame` ends a turn claude started itself for a task that ended.
fn is_relay(frame: &Value) -> bool {
    is_result(frame) && frame["origin"]["kind"] == "task-notification"
}

#[test]
fn respond_subagent_outlives_its_turn_and_asks_from_inside() {
    let (_dir, mut fake, turn) = subagents("agents 0 Explore:haiku:ask");

    // The launch: the call, the task, and the call's only result.
    let call = &turn[position(&turn, |f| f["type"] == "assistant")]["message"]["content"][0];
    assert_eq!(call["name"], "Agent");
    assert_eq!(
        call["input"],
        json!({"description": "Survey the parser's callers",
            "prompt": "List every caller of parse and say which of them pass user input.",
            "subagent_type": "Explore", "model": "haiku", "run_in_background": true})
    );
    let started = of_kind(&turn, ("system", "task_started"))[0];
    assert_eq!(started["tool_use_id"], call["id"]);
    assert_eq!(started["task_type"], "local_agent");
    assert_eq!(started["subagent_type"], "Explore");
    assert_eq!(started["is_backgrounded"], true);
    let (task, run) = (&started["task_id"], &started["run_id"]);
    let launched = &turn[position(&turn, |f| f["tool_use_result"].is_object())];
    assert_eq!(launched["message"]["content"][0]["tool_use_id"], call["id"]);
    let text = launched["message"]["content"][0]["content"][0]["text"].as_str();
    assert!(
        text.unwrap()
            .starts_with("Async agent launched successfully.")
    );
    let ack = &launched["tool_use_result"];
    assert_eq!(ack["status"], "async_launched");
    assert_eq!(ack["agentId"], *task);
    assert_eq!(ack["resolvedModel"], "claude-haiku-5-5");
    assert_eq!(turn.last().unwrap()["origin"], Value::Null);

    // It works after the turn, each frame marked as its own, until it
    // needs an approval, which names it.
    let work = until(&fake, |f| f["type"] == "control_request");
    let (request, nested) = work.split_last().unwrap();
    let kinds: Vec<_> = nested.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            ("assistant", ""),
            ("system", "task_progress"),
            ("user", ""),
            ("assistant", ""),
            ("system", "task_progress"),
        ]
    );
    for frame in nested.iter().filter(|f| f["type"] != "system") {
        assert_eq!(frame["parent_tool_use_id"], call["id"]);
        assert_eq!(frame["agent_id"], *task);
        assert_eq!(frame["subagent_type"], "Explore");
        assert_eq!(frame["task_description"], "Survey the parser's callers");
    }
    assert_eq!(nested[0]["message"]["model"], "claude-haiku-5-5");
    assert_eq!(nested[1]["task_id"], *task);
    assert_eq!(nested[1]["tool_use_id"], call["id"]);
    assert_eq!(nested[1]["description"], "Reading parser.rs");
    assert_eq!(nested[1]["last_tool_name"], "Read");
    assert_eq!(nested[1]["usage"]["tool_uses"], 1);
    assert_eq!(nested[4]["usage"]["tool_uses"], 2);
    let asked = &nested[3]["message"]["content"][0];
    assert_eq!(request["request"]["agent_id"], *task);
    assert_eq!(request["request"]["tool_use_id"], asked["id"]);
    assert_eq!(request["request"]["tool_name"], "Bash");

    // The lead answers a prompt meanwhile.
    fake.send(&prompt("done", "b"));
    let reply = until(&fake, is_result);
    assert!(reply.iter().all(|f| f["agent_id"].is_null()));
    assert_eq!(reply.last().unwrap()["origin"], Value::Null);

    // Allowed, it finishes: its report is its last message and the
    // notification's summary, and a turn starts by itself to relay it.
    let id = request["request_id"].as_str().unwrap();
    fake.allow(request);
    let end = until(&fake, is_relay);
    assert_eq!(end[0]["response"]["request_id"], id);
    assert_eq!(end[1]["message"]["content"][0]["tool_use_id"], asked["id"]);
    assert_eq!(end[1]["agent_id"], *task);
    let report = &end[2]["message"]["content"][0]["text"];
    assert_eq!(end[2]["agent_id"], *task);
    assert_eq!(kind(&end[3]), ("system", "task_updated"));
    assert_eq!(end[3]["patch"]["status"], "completed");
    assert_eq!(kind(&end[4]), ("system", "task_notification"));
    assert_eq!(end[4]["status"], "completed");
    assert_eq!(end[4]["tool_use_id"], call["id"]);
    assert_eq!(end[4]["summary"], *report);
    assert_eq!(end[4]["output_file"], ack["outputFile"]);
    assert_eq!(end[4]["usage"]["tool_uses"], 2);
    assert_eq!(kind(&end[5]), ("system", "background_tasks_changed"));
    assert_eq!(end[5]["tasks"], json!([]));
    assert_eq!(kind(&end[6]), ("system", "init"));
    assert_eq!(end[7]["parent_tool_use_id"], Value::Null);
    assert_eq!(end[8]["origin"]["runId"], *run);
    assert_eq!(end.len(), 9);

    let (rest, status) = fake.finish();
    assert!(rest.is_empty());
    assert!(status.success());
}

#[test]
fn respond_subagent_fails_within_the_turn_that_launched_it() {
    let (_dir, fake, turn) = subagents("agents 0 general-purpose:sonnet:fail");
    let at = position(&turn, |f| f["tool_use_result"].is_object());
    assert_eq!(
        turn[at]["tool_use_result"]["resolvedModel"],
        "claude-sonnet-5-5"
    );
    let task = &turn[at]["tool_use_result"]["agentId"];

    // The API's refusal, as a message of the subagent's, and its end,
    // while the lead's turn carries on to its own result.
    let end = &turn[at + 1..];
    let kinds: Vec<_> = end.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            ("assistant", ""),
            ("system", "task_updated"),
            ("system", "task_notification"),
            ("system", "background_tasks_changed"),
            ("assistant", ""),
            ("result", "success"),
        ]
    );
    assert_eq!(end[0]["agent_id"], *task);
    assert_eq!(end[0]["message"]["model"], "<synthetic>");
    assert_eq!(end[0]["error"], "model_not_found");
    assert_eq!(end[0]["is_api_error_message"], true);
    assert_eq!(end[1]["patch"]["status"], "failed");
    let error = end[1]["patch"]["error"].as_str().unwrap();
    assert!(error.starts_with("Agent terminated early due to an API error:"));
    assert_eq!(end[2]["status"], "failed");
    assert_eq!(end[2]["summary"], error);
    assert_eq!(end[2]["usage"], Value::Null);
    assert_eq!(end[2]["task_id"], *task);
    assert_eq!(end[4]["agent_id"], Value::Null);
    assert_eq!(result_error(&end[5]), None);
    assert_eq!(end[5]["origin"], Value::Null);

    // The relay waits for that result.
    let relay = until(&fake, is_relay);
    assert_eq!(kind(&relay[0]), ("system", "init"));
    assert_eq!(relay.last().unwrap()["origin"]["runId"], end[2]["run_id"]);
    assert_eq!(relay.len(), 3);
}

#[test]
fn respond_runs_subagents_of_several_types_and_models_at_once() {
    let (_dir, mut fake, turn) =
        subagents("agents 0 Explore:haiku general-purpose:sonnet:ask Plan:opus:hold");
    let calls: Vec<&Value> = (of_kind(&turn, ("assistant", "")).into_iter())
        .map(|f| &f["message"]["content"][0])
        .filter(|block| block["name"] == "Agent")
        .collect();
    let started = of_kind(&turn, ("system", "task_started"));
    let tasks: Vec<&Value> = started.iter().map(|f| &f["task_id"]).collect();
    let types = ["Explore", "general-purpose", "Plan"];
    let models = ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"];
    assert_eq!(calls.len(), 3);
    assert!(tasks[0] != tasks[1] && tasks[1] != tasks[2] && tasks[0] != tasks[2]);
    for i in 0..3 {
        assert_eq!(calls[i]["input"]["subagent_type"], types[i]);
        assert_eq!(started[i]["subagent_type"], types[i]);
        assert_eq!(started[i]["tool_use_id"], calls[i]["id"]);
    }
    let descriptions: Vec<&Value> = started.iter().map(|f| &f["description"]).collect();
    assert!(descriptions[0] != descriptions[1] && descriptions[1] != descriptions[2]);
    let resolved: Vec<&Value> = (turn.iter())
        .filter(|f| f["tool_use_result"].is_object())
        .map(|f| &f["tool_use_result"]["resolvedModel"])
        .collect();
    assert_eq!(resolved, models);
    // Each launch reports every subagent at work.
    let listed = |frame: &Value| -> Vec<Value> {
        let tasks = frame["tasks"].as_array().unwrap();
        tasks.iter().map(|task| task["task_id"].clone()).collect()
    };
    let changed = of_kind(&turn, ("system", "background_tasks_changed"));
    assert_eq!(changed.len(), 3);
    assert_eq!(
        listed(changed[2]),
        [tasks[0], tasks[1], tasks[2]].map(Value::clone)
    );

    // They work side by side: the first to its end and its relay, the
    // second to its request, the third into its second call.
    let work = until(&fake, is_relay);
    for i in 0..3 {
        let own: Vec<&Value> = (work.iter())
            .filter(|f| f["agent_id"] == *tasks[i] && f["type"] == "assistant")
            .collect();
        assert_eq!(own.len(), [3, 2, 2][i]);
        for frame in own {
            assert_eq!(frame["message"]["model"], models[i]);
            assert_eq!(frame["parent_tool_use_id"], calls[i]["id"]);
        }
    }
    let request = &work[position(&work, |f| f["type"] == "control_request")];
    assert_eq!(request["request"]["agent_id"], *tasks[1]);
    let ended = of_kind(&work, ("system", "task_notification"));
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["task_id"], *tasks[0]);
    let left = of_kind(&work, ("system", "background_tasks_changed"));
    assert_eq!(listed(left[0]), [tasks[1], tasks[2]].map(Value::clone));
    assert_eq!(
        work.last().unwrap()["origin"]["runId"],
        started[0]["run_id"]
    );

    // Stopping the third: killed, reported stopped with no usage, then
    // interrupted, and relayed like the rest.
    let stop = json!({"subtype": "stop_task", "task_id": tasks[2]});
    fake.send(&control_request("stop-1", stop));
    let stopped = until(&fake, is_relay);
    assert_eq!(kind(&stopped[0]), ("system", "task_updated"));
    assert_eq!(stopped[0]["task_id"], *tasks[2]);
    assert_eq!(stopped[0]["patch"]["status"], "killed");
    assert_eq!(stopped[1]["status"], "stopped");
    assert_eq!(stopped[1]["summary"], *descriptions[2]);
    assert_eq!(stopped[1]["usage"], Value::Null);
    assert_eq!(listed(&stopped[2]), [tasks[1].clone()]);
    assert_eq!(stopped[3]["response"]["request_id"], "stop-1");
    assert_eq!(stopped[4]["agent_id"], *tasks[2]);
    assert_eq!(
        stopped[4]["message"]["content"][0]["text"],
        "[Request interrupted by user]"
    );
    assert_eq!(
        stopped.last().unwrap()["origin"]["runId"],
        started[2]["run_id"]
    );

    // Denied, the second reports that rather than its work.
    let id = request["request_id"].as_str().unwrap();
    let deny = json!({"behavior": "deny", "message": "no"});
    fake.send(&control_success(id, deny));
    let end = until(&fake, is_relay);
    assert_eq!(end[1]["message"]["content"][0]["is_error"], true);
    assert_eq!(end[1]["message"]["content"][0]["content"], "no");
    let report = end[2]["message"]["content"][0]["text"].as_str().unwrap();
    assert!(report.starts_with("I wasn't allowed"));
    let notification = of_kind(&end, ("system", "task_notification"))[0];
    assert_eq!(notification["status"], "completed");
    assert_eq!(notification["summary"], report);
    assert_eq!(end.last().unwrap()["origin"]["runId"], started[1]["run_id"]);
}

#[test]
fn respond_relays_a_subagent_once_the_open_turn_ends() {
    // With no model asked for, the call names none and the subagent runs
    // on the lead's.
    let (_dir, mut fake, turn) = subagents("agents 0 Explore::ask");
    let call = &turn[position(&turn, |f| f["type"] == "assistant")]["message"]["content"][0];
    assert_eq!(call["input"]["model"], Value::Null);
    let launched = &turn[position(&turn, |f| f["tool_use_result"].is_object())];
    assert_eq!(
        launched["tool_use_result"]["resolvedModel"],
        "claude-haiku-5-5"
    );

    // The subagent's request and one of the lead's are open together,
    // and each answer goes to its own.
    let is_request = |f: &Value| f["type"] == "control_request";
    let inner = until(&fake, is_request).pop().unwrap();
    fake.send(&prompt("approval", "w"));
    let outer = until(&fake, is_request).pop().unwrap();
    assert_eq!(outer["request"]["agent_id"], Value::Null);
    fake.allow(&inner);
    let end = until(&fake, |f| kind(f) == ("system", "background_tasks_changed"));
    assert!(
        end[1..]
            .iter()
            .all(|f| f["type"] == "system" || f["agent_id"].is_string())
    );

    // The subagent has ended, but the lead's turn is open: the relay
    // waits for its end.
    fake.allow(&outer);
    let frames = until(&fake, is_relay);
    let own = position(&frames, is_result);
    assert_eq!(result_error(&frames[own]), None);
    assert_eq!(frames[own]["origin"], Value::Null);
    assert_eq!(kind(&frames[own + 1]), ("system", "init"));
    assert_eq!(frames.len(), own + 4);
}

#[test]
fn respond_stopping_a_subagent_withdraws_its_request() {
    let (_dir, mut fake, _) = subagents("agents 0 Explore:haiku:ask");
    let request = until(&fake, |f| f["type"] == "control_request")
        .pop()
        .unwrap();
    let id = request["request_id"].as_str().unwrap();
    let stop = json!({"subtype": "stop_task", "task_id": request["request"]["agent_id"]});
    fake.send(&control_request("stop-1", stop));
    let stopped = until(&fake, is_relay);
    assert_eq!(kind(&stopped[0]), ("control_cancel_request", ""));
    assert_eq!(stopped[0]["request_id"], id);
    assert_eq!(stopped[2]["status"], "stopped");

    // An answer that crossed the stop changes nothing.
    fake.allow(&request);
    fake.send(&prompt("done", "b"));
    let reply = until(&fake, is_result);
    assert_eq!(kind(&reply[0]), ("system", "init"));
    assert!(reply.iter().all(|f| f["agent_id"].is_null()));
    let (rest, status) = fake.finish();
    assert!(rest.is_empty());
    assert!(status.success());
}

#[test]
fn respond_clear_ends_the_subagents_at_work() {
    let (_dir, mut fake, _) = subagents("agents 0 Explore:haiku:ask Plan:opus:hold");
    let request = until(&fake, |f| f["type"] == "control_request")
        .pop()
        .unwrap();
    fake.send(&prompt("/clear", "c"));
    let cleared = until(&fake, is_result);
    let cancel = position(&cleared, |f| f["type"] == "control_cancel_request");
    assert_eq!(cleared[cancel]["request_id"], request["request_id"]);
    assert!(cancel < position(&cleared, |f| f["type"] == "conversation_reset"));
    until(&fake, |f| f["type"] == "command_lifecycle");

    let (rest, status) = fake.finish();
    assert!(rest.is_empty());
    assert!(status.success());
}

#[test]
fn respond_stays_for_a_subagent_when_stdin_closes() {
    let (_dir, fake, _) = subagents("agents 20 Plan:opus");
    let (rest, status) = fake.finish();
    let rest = all_json(rest);
    assert!(status.success());
    assert_eq!(
        of_kind(&rest, ("system", "task_notification"))[0]["status"],
        "completed"
    );
    assert!(is_relay(rest.last().unwrap()));
}

/// A read error on stdin fails the process, and a write error on stdout
/// ends it though stdin stays open.
#[test]
fn respond_fails_when_its_pipes_do() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script-default"), "### respond\n").unwrap();

    let mut fake = Fake::start(dir.path(), &[]);
    fake.stdin.as_mut().unwrap().write_all(b"\xff\n").unwrap();
    let (_, status) = fake.finish();
    assert!(!status.success());

    let mut child = Command::new(chasm_fake::locate::own_bin(
        chasm_fake::claude::FAKE_CLAUDE_ENV,
        env!("CARGO_BIN_EXE_fake-claude"),
    ))
    .env("FAKE_CLAUDE_DIR", dir.path())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(prompt("done", "a").as_bytes()).unwrap();
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            child.kill().unwrap();
            panic!("still running with its stdout closed");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(!status.success());
}
