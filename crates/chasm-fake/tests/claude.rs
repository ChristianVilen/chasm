//! Drives `fake-claude` over stdio and reads its stdout with the crate's
//! framing and protocol code.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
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

/// A running fake-claude whose stdout records arrive on a channel.
struct Fake {
    child: Child,
    stdin: Option<ChildStdin>,
    records: Receiver<Result<Record, Closed>>,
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
        let stdout = child.stdout.take().unwrap();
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
