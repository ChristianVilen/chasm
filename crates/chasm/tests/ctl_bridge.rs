#![cfg(unix)]
//! `chasm ctl bridge` against a live chasmd whose agents are fake-claude.

mod support;

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Chasm;

const TIMEOUT: Duration = Duration::from_secs(60);

/// A running `chasm ctl bridge` and every line it printed so far.
struct Bridge {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<Value>,
}

impl Bridge {
    fn start(chasm: &Chasm) -> Self {
        let mut child = chasm
            .command(&["ctl", "bridge"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            seen: Vec::new(),
        }
    }

    fn write(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
    }

    fn send(&mut self, line: Value) {
        self.write(&line.to_string());
    }

    /// The index of the first line from `from` on that `wanted` accepts,
    /// waiting for it.
    fn wait(&mut self, from: usize, what: &str, wanted: impl Fn(&Value) -> bool) -> usize {
        let deadline = Instant::now() + TIMEOUT;
        let mut at = from;
        loop {
            while at < self.seen.len() {
                if wanted(&self.seen[at]) {
                    return at;
                }
                at += 1;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.seen.push(
                    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: not JSON: {line}")),
                ),
                Err(e) => {
                    let seen: Vec<_> = self.seen.iter().map(Value::to_string).collect();
                    panic!("no {what} ({e}) from line {from} on:\n{}", seen.join("\n"));
                }
            }
        }
    }

    /// Waits for subscription `id`'s next snapshot of kind `kind`.
    fn snapshot(&mut self, from: usize, id: u32, kind: &str) -> usize {
        self.wait(from, &format!("{kind} snapshot of {id}"), |l| {
            l["Topic"]["id"] == id && l["Topic"]["msg"]["Snapshot"]["body"][kind].is_object()
        })
    }

    /// Sends `action` under `action_id` and returns the index of its ack.
    fn act(&mut self, action_id: &str, action: Value) -> usize {
        let from = self.seen.len();
        self.send(json!({"Act": {"action_id": action_id, "action": action}}));
        self.wait(from, "ack", |l| l["Ack"]["action_id"] == action_id)
    }

    /// Starts a session and returns its ID.
    fn new_session(&mut self, chasm: &Chasm) -> String {
        let ack = self.act(
            &new_id(),
            json!({"NewSession": {"cwd": chasm.repo, "harness": "Claude"}}),
        );
        self.seen[ack]["Ack"]["result"]["Done"]["created"]["Session"]["session"]
            .as_str()
            .unwrap_or_else(|| panic!("{}", self.seen[ack]))
            .to_owned()
    }

    /// Prompts `session`, whose timeline is subscribed as `id`, and waits
    /// for the reply. Returns the index of the ack.
    fn prompt(&mut self, id: u32, session: &str, action_id: &str, text: &str) -> usize {
        let from = self.seen.len();
        let ack = self.act(action_id, prompt(session, text));
        assert!(
            self.seen[ack]["Ack"]["result"]["Done"].is_object(),
            "{}",
            self.seen[ack]
        );
        self.wait(from, &format!("reply to {text:?}"), |l| {
            upserts(l, id).any(|item| {
                item["status"] == "Complete" && item["body"]["AssistantText"].is_object()
            })
        });
        ack
    }

    /// Closes stdin and waits for the process to end.
    fn close(mut self) -> ExitStatus {
        drop(self.stdin.take());
        self.exited()
    }

    fn exited(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the bridge still runs");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn new_id() -> String {
    chasm_client::new_action_id().to_string()
}

fn prompt(session: &str, text: &str) -> Value {
    json!({"Send": {"session": session, "text": text, "mode": "Queue"}})
}

fn timeline(session: &str, tail: u32) -> Value {
    json!({"Timeline": {"session": session, "scope": {"Main": {}}, "tail": tail}})
}

/// The items a line's delta of subscription `id` inserts or replaces.
fn upserts(line: &Value, id: u32) -> impl Iterator<Item = &Value> {
    let ops = (line["Topic"]["id"] == id)
        .then(|| line["Topic"]["msg"]["Delta"]["ops"].as_array())
        .flatten();
    ops.into_iter()
        .flatten()
        .map(|op| &op["Upsert"]["Item"]["item"])
        .filter(|item| item.is_object())
}

fn is_error(line: &Value) -> bool {
    line["Error"]["message"]
        .as_str()
        .is_some_and(|m| !m.is_empty())
}

#[test]
fn follows_two_topics_and_acts_over_one_process() {
    let chasm = Chasm::start("bridge-act", 1);
    let mut bridge = Bridge::start(&chasm);
    let welcome = bridge.wait(0, "welcome", |l| l["Welcome"].is_object());
    let welcome = bridge.seen[welcome]["Welcome"].clone();
    assert_eq!(welcome["protocol"], chasm_protocol::PROTOCOL, "{welcome}");
    for field in [
        "instance",
        "build_id",
        "build_seq",
        "projection_epoch",
        "phase",
    ] {
        assert!(!welcome[field].is_null(), "{field}: {welcome}");
    }

    bridge.send(json!({"Subscribe": {"id": 1, "topic": {"Index": {}}}}));
    bridge.snapshot(0, 1, "Index");
    let session = bridge.new_session(&chasm);
    bridge.send(json!({"Subscribe": {"id": 2, "topic": timeline(&session, 50)}}));
    bridge.snapshot(0, 2, "Timeline");

    let from = bridge.seen.len();
    let id = new_id();
    let ack = bridge.prompt(2, &session, &id, "done once");
    bridge.wait(from, "index change", |l| {
        l["Topic"]["id"] == 1 && l["Topic"]["msg"]["Delta"].is_object()
    });
    bridge.wait(from, "attention", |l| {
        l["AttentionRaised"]["session"] == session.as_str()
    });

    // The same ID and payload again: chasmd answers with the stored result
    // and the prompt isn't sent twice.
    let result = bridge.seen[ack]["Ack"]["result"].clone();
    let again = bridge.act(&id, prompt(&session, "done once"));
    assert_eq!(bridge.seen[again]["Ack"]["result"], result);
    bridge.prompt(2, &session, &new_id(), "done after");

    let from = bridge.seen.len();
    bridge.send(json!({"Fetch": {
        "id": 7,
        "what": {"Peek": {"session": session, "tail": 50}},
    }}));
    let fetched = bridge.wait(from, "fetch answer", |l| l["Fetched"]["id"] == 7);
    let rows = bridge.seen[fetched]["Fetched"]["body"]["Ok"]["Peek"]["rows"].clone();
    let prompts: Vec<_> = (rows.as_array().unwrap().iter())
        .filter_map(|r| r["item"]["body"]["UserMessage"]["text"].as_str())
        .collect();
    assert_eq!(prompts, ["done once", "done after"], "{rows}");

    // The ID of an answered fetch is free again.
    let from = bridge.seen.len();
    bridge.send(json!({"Fetch": {
        "id": 7,
        "what": {"SessionInfo": {"session": "01M000000000000000000N0PE0"}},
    }}));
    let fetched = bridge.wait(from, "failed fetch", |l| l["Fetched"]["id"] == 7);
    let body = &bridge.seen[fetched]["Fetched"]["body"];
    assert!(body["Err"]["NotFound"].is_object(), "{body}");
}

#[test]
fn load_older_pages_back_to_the_start() {
    let chasm = Chasm::start("bridge-older", 1);
    let mut bridge = Bridge::start(&chasm);
    let session = bridge.new_session(&chasm);
    bridge.send(json!({"Subscribe": {"id": 1, "topic": timeline(&session, 50)}}));
    for text in ["done one", "done two", "done three"] {
        bridge.prompt(1, &session, &new_id(), text);
    }

    bridge.send(json!({"Subscribe": {"id": 2, "topic": timeline(&session, 1)}}));
    let mut at = bridge.snapshot(0, 2, "Timeline");
    let body = bridge.seen[at]["Topic"]["msg"]["Snapshot"]["body"]["Timeline"].clone();
    let len = body["len"].as_u64().unwrap();
    let mut rows = body["rows"].as_array().unwrap().clone();
    let mut older = body["older"].clone();
    assert!(older.is_object(), "nothing older: {body}");
    while older.is_object() {
        bridge.send(json!({"LoadOlder": {"id": 2}}));
        at = bridge.wait(at + 1, "page", |l| {
            l["Topic"]["id"] == 2 && l["Topic"]["msg"]["PageAdded"].is_object()
        });
        let page = bridge.seen[at]["Topic"]["msg"]["PageAdded"].clone();
        let mut page_rows = page["rows"].as_array().unwrap().clone();
        assert!(!page_rows.is_empty(), "{page}");
        page_rows.append(&mut rows);
        rows = page_rows;
        older = page["older"].clone();
    }
    assert_eq!(rows.len() as u64, len);
    assert!(
        rows.iter()
            .any(|r| r["item"]["body"]["UserMessage"]["text"] == "done one"),
        "{rows:#?}"
    );
}

#[test]
fn unsubscribe_ends_a_topic_and_frees_its_id() {
    let chasm = Chasm::start("bridge-unsub", 0);
    let mut bridge = Bridge::start(&chasm);
    for id in [1, 2] {
        bridge.send(json!({"Subscribe": {"id": id, "topic": {"Index": {}}}}));
        bridge.snapshot(0, id, "Index");
    }
    bridge.send(json!({"Unsubscribe": {"id": 1}}));
    // Answered after the unsubscribe was handled.
    bridge.send(json!({"Unsubscribe": {"id": 99}}));
    let gone = bridge.wait(0, "error", |l| l["Error"]["id"] == 99);
    let session = bridge.new_session(&chasm);
    bridge.wait(gone, "change of the other", |l| {
        l["Topic"]["id"] == 2 && l.to_string().contains(&session)
    });
    let late: Vec<_> = (bridge.seen[gone..].iter())
        .filter(|l| l["Topic"]["id"] == 1)
        .collect();
    assert!(late.is_empty(), "{late:#?}");

    let from = bridge.seen.len();
    bridge.send(json!({"Subscribe": {"id": 1, "topic": timeline(&session, 5)}}));
    bridge.snapshot(from, 1, "Timeline");
}

#[test]
fn a_line_it_cannot_do_is_an_error_and_the_next_one_runs() {
    let chasm = Chasm::start("bridge-errors", 0);
    let mut bridge = Bridge::start(&chasm);
    bridge.send(json!({"Subscribe": {"id": 1, "topic": {"Index": {}}}}));
    bridge.snapshot(0, 1, "Index");

    let action = new_id();
    let cases = [
        ("not json".to_owned(), json!(null), json!(null)),
        (
            json!({"Nope": {"id": 5}}).to_string(),
            json!(5),
            json!(null),
        ),
        (
            json!({"Subscribe": {"id": 6, "topic": {"Nope": {}}}}).to_string(),
            json!(6),
            json!(null),
        ),
        (
            json!({"Act": {"action_id": action, "action": {"Nope": {}}}}).to_string(),
            json!(null),
            json!(action),
        ),
        // In use, by a subscription or for a fetch.
        (
            json!({"Subscribe": {"id": 1, "topic": {"Jobs": {}}}}).to_string(),
            json!(1),
            json!(null),
        ),
        (
            json!({"Unsubscribe": {"id": 8}}).to_string(),
            json!(8),
            json!(null),
        ),
        (
            json!({"LoadOlder": {"id": 9}}).to_string(),
            json!(9),
            json!(null),
        ),
        // Only a timeline has pages.
        (
            json!({"LoadOlder": {"id": 1}}).to_string(),
            json!(1),
            json!(null),
        ),
    ];
    for (line, id, action_id) in cases {
        let from = bridge.seen.len();
        bridge.write(&line);
        let at = bridge.wait(from, &format!("error for {line}"), is_error);
        let error = &bridge.seen[at]["Error"];
        assert_eq!(error["id"], id, "{line}: {error}");
        assert_eq!(error["action_id"], action_id, "{line}: {error}");
    }

    bridge.send(json!({"Subscribe": {"id": 6, "topic": {"Workspace": {}}}}));
    bridge.snapshot(0, 6, "Workspace");
}

#[test]
fn reconnects_after_chasmd_restarts_with_fresh_snapshots() {
    let chasm = Chasm::start("bridge-restart", 0);
    let mut bridge = Bridge::start(&chasm);
    bridge.send(json!({"Subscribe": {"id": 1, "topic": {"Index": {}}}}));
    bridge.send(json!({"Subscribe": {"id": 2, "topic": {"Workspace": {}}}}));
    bridge.snapshot(0, 1, "Index");
    bridge.snapshot(0, 2, "Workspace");

    chasm.ok(&["ctl", "restart"]);
    let lost = bridge.wait(0, "disconnect", |l| l["Disconnected"].is_object());
    let welcome = bridge.wait(lost, "welcome", |l| l["Welcome"].is_object());
    bridge.snapshot(welcome, 1, "Index");
    bridge.snapshot(welcome, 2, "Workspace");
    let between = &bridge.seen[lost + 1..welcome];
    assert!(between.iter().all(|l| l["Topic"].is_null()), "{between:#?}");

    // Actions go to the new chasmd.
    bridge.new_session(&chasm);
}

#[test]
fn a_message_that_does_not_fit_is_replaced_by_a_fresh_snapshot() {
    use chasm_protocol::{ClientMsg, DaemonPhase, ServerMsg, SubId, TopicSnapshot, wire};
    let chasm = Chasm::prepare("bridge-desync", 0);
    let listener = std::os::unix::net::UnixListener::bind(&chasm.socket).unwrap();
    // A chasmd that skips a delta of the first subscription.
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        while let Ok(Some(msg)) = wire::read::<ClientMsg>(&mut reader) {
            let snapshot = |sub| ServerMsg::Snapshot {
                sub,
                seq: 0,
                body: TopicSnapshot::Index { rows: Vec::new() },
            };
            let answers = match msg {
                ClientMsg::Hello { .. } => vec![ServerMsg::Welcome {
                    protocol: chasm_protocol::PROTOCOL,
                    instance: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
                    build_id: "fake".into(),
                    build_seq: 0,
                    projection_epoch: 1,
                    phase: DaemonPhase::Ready {},
                    store_id: String::new(),
                }],
                ClientMsg::Subscribe { sub: SubId(0), .. } => vec![
                    snapshot(SubId(0)),
                    ServerMsg::Delta {
                        sub: SubId(0),
                        seq: 2,
                        ops: Vec::new(),
                    },
                ],
                ClientMsg::Subscribe { sub, .. } => vec![snapshot(sub)],
                _ => Vec::new(),
            };
            for answer in answers {
                wire::write(&mut stream, &answer).unwrap();
            }
        }
    });
    let mut bridge = Bridge::start(&chasm);
    bridge.send(json!({"Subscribe": {"id": 1, "topic": {"Index": {}}}}));
    let first = bridge.snapshot(0, 1, "Index");
    let second = bridge.snapshot(first + 1, 1, "Index");
    assert_eq!(second, first + 1, "{:#?}", bridge.seen);
}

#[test]
fn the_end_of_stdin_ends_it_with_success() {
    let chasm = Chasm::start("bridge-eof", 0);
    let mut bridge = Bridge::start(&chasm);
    bridge.wait(0, "welcome", |l| l["Welcome"].is_object());
    assert_eq!(bridge.close().code(), Some(0));

    // Without a chasmd, so the action is never acknowledged.
    chasm.ok(&["ctl", "stop"]);
    let mut bridge = Bridge::start(&chasm);
    bridge.send(json!({"Act": {
        "action_id": new_id(),
        "action": {"NewSession": {"cwd": chasm.repo, "harness": "Claude"}},
    }}));
    assert_eq!(bridge.close().code(), Some(0));
    let status = chasm.run(&["ctl", "status"]);
    assert!(!status.status.success(), "the bridge started a chasmd");
}
