use std::io::Write;
use std::path::PathBuf;

use chasm_model::{ItemBody, TaskStatus, ToolKind, ToolOutcome};
use serde_json::{Value, json};

use super::*;

const PARENT: &str = "0d6f2c1e-3b4a-4c5d-8e9f-a0b1c2d3e4f5";
const CHILD: &str = "7a8b9c0d-1e2f-4a3b-9c4d-5e6f7a8b9c0d";
const TWIN: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";

/// The launch, the child's first steps, and its report, as the recorded
/// session spaced them: 2m 35s from launch to report.
const LAUNCHED: &str = "2026-03-02T10:00:00.477Z";
const REPORTED: &str = "2026-03-02T10:02:35.880Z";
const REPORT: &str = "### Findings\n\n1. **Bug:** `src/harness.rs:580` drops the \
    last line. See [harness.rs](/w/src/harness.rs#L580).\n\nNo other issues.";

fn ms(at: &str) -> i64 {
    chasm_history::adapters::parse_time(at).unwrap()
}

/// An agy store with a parent conversation, written step by step.
struct Store(tempfile::TempDir);

impl Store {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: PathBuf, value: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    /// The parent lists `child` as a subagent it started, in `state`.
    fn list(&self, child: &str, role: &str, state: &str) {
        let record = json!({"conversationId": child,
            "subagentDescriptor": {"typeName": "self", "role": role}, "state": state});
        self.write(
            agy::subagents_dir(self.root(), PARENT).join(format!("{child}.json")),
            &record,
        );
    }

    /// A message from `sender` in `to`'s inbox, sent by `tool`'s call.
    fn message(
        &self,
        to: &str,
        id: &str,
        sender: &str,
        at: &str,
        text: &str,
        tool: Option<(&str, &str)>,
    ) {
        let mut message = json!({"id": id, "recipient": to, "sender": sender,
            "priority": "MESSAGE_PRIORITY_HIGH", "timestamp": at, "content": text,
            "sourceMetadata": {"conversationId": sender, "rootConversationId": PARENT}});
        if let Some((name, call)) = tool {
            message["sourceMetadata"]["tool"] = json!({"conversationId": sender,
                "toolCall": {"id": call, "name": name, "argumentsJson": "{}"}});
        }
        self.write(
            agy::inbox_dir(self.root(), to).join(format!("{id}.json")),
            &message,
        );
    }

    /// The parent starts `child` with call `call`.
    fn launch(&self, child: &str, call: &str, at: &str) {
        let id = format!("launch-{call}");
        self.message(
            child,
            &id,
            PARENT,
            at,
            "Review the change.",
            Some(("invoke_subagent", call)),
        );
    }

    /// `child` sends the parent `text`.
    fn report(&self, child: &str, id: &str, at: &str, text: &str) {
        self.message(
            PARENT,
            id,
            child,
            at,
            text,
            Some(("send_message", &format!("send-{id}"))),
        );
    }

    fn step(&self, child: &str, step: Value) {
        let logs = agy::brain(self.root(), child).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join(Transcript::Full.file_name()))
            .unwrap();
        writeln!(file, "{step}").unwrap();
    }
}

fn assigned(n: u32, at: &str) -> Value {
    json!({"step_index": n, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
        "created_at": at, "content": "<SYSTEM_MESSAGE>[Message] content=Review the change."})
}

fn calls(n: u32, at: &str, calls: Value) -> Value {
    json!({"step_index": n, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
        "created_at": at, "model": "gemini-4-neon-medium", "tool_calls": calls})
}

fn result(n: u32, at: &str, status: &str) -> Value {
    json!({"step_index": n, "source": "MODEL", "type": "GENERIC", "status": status,
        "created_at": at, "content": "Created At: x\nShowing lines 570 to 604"})
}

fn reply(n: u32, at: &str, text: &str) -> Value {
    json!({"step_index": n, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
        "created_at": at, "model": "gemini-4-neon-medium", "content": text})
}

fn read(path: &str) -> Value {
    json!([{"name": "read_file", "args": {"Path": path, "StartLine": 570, "EndLine": 604}}])
}

fn work(children: &mut Children, store: &Store) -> Vec<ChildWork> {
    children.refresh(store.root(), PARENT);
    children.work().to_vec()
}

/// The items of the scope of the child `call` started, as served.
fn items(children: &Children, call: &str) -> Vec<Item> {
    let scope = ScopeId::Agent {
        task: TaskId::detached(call),
    };
    children.scope(&scope).unwrap_or_default().to_vec()
}

/// The tool calls among `items`: their family, name, input and outcome.
fn tools(items: &[Item]) -> Vec<(ToolKind, String, Value, Option<ToolOutcome>)> {
    (items.iter())
        .filter_map(|i| match &i.body {
            ItemBody::ToolCall {
                tool,
                name,
                input,
                result,
                ..
            } => Some((
                *tool,
                name.clone(),
                input.clone(),
                result.as_ref().map(|r| r.outcome),
            )),
            _ => None,
        })
        .collect()
}

fn one(children: &mut Children, store: &Store) -> ChildWork {
    let mut work = work(children, store);
    assert_eq!(work.len(), 1, "{work:#?}");
    work.remove(0)
}

/// Launch, the child's first read, its report and its turn's end, with
/// the report delivered before the child's last step or after it: the
/// child works until both are in, then is idle since the later of them.
#[test]
fn a_child_works_until_its_report_is_in_and_its_turn_has_ended() {
    for report_first in [true, false] {
        let store = Store::new();
        let mut children = Children::default();
        // The launch is acknowledged before agy records the child.
        assert!(work(&mut children, &store).is_empty());
        store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
        store.launch(CHILD, "call_1", LAUNCHED);
        let w = one(&mut children, &store);
        assert_eq!(
            (w.call.as_str(), &w.status),
            ("call_1", &ChildStatus::Working)
        );
        assert_eq!(w.started_ms, Some(ms(LAUNCHED)));
        assert!(items(&children, "call_1").is_empty() && w.messages.is_empty());
        assert_eq!(children.roles()["call_1"], "Reviewer");
        assert!(children.scope(&ScopeId::Main {}).is_none());

        store.step(CHILD, assigned(0, "2026-03-02T10:00:00Z"));
        store.step(
            CHILD,
            calls(1, "2026-03-02T10:00:03Z", read("/w/src/harness.rs")),
        );
        let w = one(&mut children, &store);
        assert_eq!(w.status, ChildStatus::Working);
        assert_eq!(w.model.as_deref(), Some("gemini-4-neon-medium"));
        // Its call is an item of its scope, read as the parent's are.
        let read_call = (
            ToolKind::Read,
            "Read".to_owned(),
            json!({"file_path": "/w/src/harness.rs", "offset": 570, "limit": 35}),
        );
        let [(tool, name, input, outcome)] = &tools(&items(&children, "call_1"))[..] else {
            panic!("{:?}", items(&children, "call_1"))
        };
        assert_eq!((*tool, name.clone(), input.clone()), read_call);
        assert_eq!(*outcome, None);
        store.step(CHILD, result(2, "2026-03-02T10:00:04Z", "DONE"));
        assert!(children.refresh(store.root(), PARENT));
        assert_eq!(
            tools(&items(&children, "call_1"))[0].3,
            Some(ToolOutcome::Success)
        );

        let deliver = || store.report(CHILD, "m1", REPORTED, REPORT);
        let end = || {
            store.step(
                CHILD,
                reply(3, "2026-03-02T10:02:35Z", "Sent the findings."),
            )
        };
        if report_first {
            deliver();
        } else {
            end();
        }
        let w = one(&mut children, &store);
        assert_eq!(
            w.status,
            ChildStatus::Working,
            "report first: {report_first}"
        );
        assert_eq!(w.messages.len(), usize::from(report_first));
        if report_first {
            end();
        } else {
            deliver();
        }
        let w = one(&mut children, &store);
        assert_eq!(w.status, ChildStatus::Idle);
        assert_eq!(w.ended_ms.unwrap() - w.started_ms.unwrap(), 155_403);
        assert_eq!(w.messages.len(), 1);
        assert_eq!(w.messages[0].text, REPORT);
        assert_eq!(w.step_count, 1);
        // Read again, nothing changes; read afresh, as after chasmd
        // restarts, the same.
        assert!(!children.refresh(store.root(), PARENT));
        let mut again = Children::default();
        assert_eq!(one(&mut again, &store), w);
        assert_eq!(items(&again, "call_1"), items(&children, "call_1"));
        // Each item can be read on its own, by its ID.
        let last = items(&children, "call_1").pop().unwrap();
        assert_eq!(children.item(&last.id), Some(&last));
    }
}

/// Two children of the same role are told apart by the calls that
/// started them, and each report goes to its own child. A call two
/// children claim is left unmatched.
#[test]
fn children_are_matched_by_their_launching_call() {
    let store = Store::new();
    let mut children = Children::default();
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.list(TWIN, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", "2026-03-02T10:00:00Z");
    store.launch(TWIN, "call_2", "2026-03-02T10:00:01Z");
    store.report(TWIN, "m2", "2026-03-02T10:01:00Z", "Twin's report.");
    // The user's message and a background command's don't count.
    store.message(PARENT, "u1", "user", "2026-03-02T10:01:01Z", "hi", None);
    store.message(
        PARENT,
        "t1",
        &format!("{PARENT}/task-7"),
        "2026-03-02T10:01:02Z",
        "Task finished.",
        Some(("run_command", "call_9")),
    );
    let w = work(&mut children, &store);
    let calls: Vec<_> = w.iter().map(|w| w.call.as_str()).collect();
    assert_eq!(calls, ["call_1", "call_2"]);
    assert!(w[0].messages.is_empty());
    assert_eq!(w[1].messages[0].text, "Twin's report.");

    // A child of another parent, or a call claimed twice, isn't matched.
    store.message(
        TWIN,
        "launch-other",
        "9f9f9f9f-0000-4000-8000-000000000000",
        "2026-03-02T09:00:00Z",
        "x",
        Some(("invoke_subagent", "call_x")),
    );
    store.launch(TWIN, "call_1", "2026-03-02T09:59:59Z");
    let calls: Vec<_> = (work(&mut children, &store).iter())
        .map(|w| w.call.clone())
        .collect();
    assert!(calls.is_empty(), "{calls:?}");
}

/// A progress message leaves the child at work; a follow-up from the
/// parent after its report puts it back to work, keeping what it sent.
#[test]
fn a_child_goes_on_after_a_progress_message_and_a_follow_up() {
    let store = Store::new();
    let mut children = Children::default();
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", "2026-03-02T10:00:00Z");
    store.step(CHILD, assigned(0, "2026-03-02T10:00:00Z"));
    store.step(CHILD, calls(1, "2026-03-02T10:00:01Z", read("/w/a.rs")));
    store.report(
        CHILD,
        "m1",
        "2026-03-02T10:00:30Z",
        "Halfway: one bug so far.",
    );
    store.step(CHILD, result(2, "2026-03-02T10:00:31Z", "DONE"));
    store.step(CHILD, calls(3, "2026-03-02T10:00:32Z", read("/w/b.rs")));
    let w = one(&mut children, &store);
    assert_eq!((w.status, w.messages.len()), (ChildStatus::Working, 1));

    store.step(CHILD, result(4, "2026-03-02T10:00:40Z", "ERROR"));
    store.report(CHILD, "m2", "2026-03-02T10:01:00Z", "Done: one bug.");
    store.step(CHILD, reply(5, "2026-03-02T10:01:00Z", "Reported."));
    let w = one(&mut children, &store);
    assert_eq!((w.status.clone(), w.messages.len()), (ChildStatus::Idle, 2));
    assert_eq!(
        tools(&items(&children, "call_1"))[1].3,
        Some(ToolOutcome::Error)
    );

    // The parent asks for more.
    store.message(
        CHILD,
        "f1",
        PARENT,
        "2026-03-02T10:05:00Z",
        "Check c.rs too.",
        Some(("send_message", "call_5")),
    );
    let w = one(&mut children, &store);
    assert_eq!((w.status, w.ended_ms), (ChildStatus::Working, None));
    store.step(CHILD, assigned(6, "2026-03-02T10:05:00Z"));
    store.step(CHILD, calls(7, "2026-03-02T10:05:01Z", read("/w/c.rs")));
    store.step(CHILD, result(8, "2026-03-02T10:05:02Z", "DONE"));
    store.report(CHILD, "m3", "2026-03-02T10:05:10Z", "c.rs is fine.");
    store.step(CHILD, reply(9, "2026-03-02T10:05:10Z", "Reported."));
    let w = one(&mut children, &store);
    assert_eq!(w.status, ChildStatus::Idle);
    let texts: Vec<_> = w.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Halfway: one bug so far.",
            "Done: one bug.",
            "c.rs is fine."
        ]
    );
    assert_eq!(w.step_count, 3);
}

/// The runtime's notice of a child gone idle settles a child that ended
/// its turn without a message; a child its parent stopped, or whose turn
/// failed, ends so.
#[test]
fn a_child_settles_on_an_idle_notice_a_stop_or_a_failure() {
    let store = Store::new();
    let mut children = Children::default();
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", "2026-03-02T10:00:00Z");
    store.step(CHILD, assigned(0, "2026-03-02T10:00:00Z"));
    store.step(CHILD, reply(1, "2026-03-02T10:00:05Z", "Nothing to do."));
    assert_eq!(one(&mut children, &store).status, ChildStatus::Working);
    let mut notice = json!({"id": "n1", "recipient": PARENT, "sender": "system",
        "timestamp": "2026-03-02T10:00:06Z", "content": "Subagent has gone idle.",
        "sourceMetadata": {"conversationId": CHILD}});
    store.write(
        agy::inbox_dir(store.root(), PARENT).join("n1.json"),
        &notice,
    );
    let w = one(&mut children, &store);
    assert_eq!(w.status, ChildStatus::Idle);
    assert!(w.messages.is_empty(), "a notice isn't the child's message");
    assert_eq!(w.ended_ms, Some(ms("2026-03-02T10:00:06Z")));

    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_KILLED");
    assert_eq!(one(&mut children, &store).status, ChildStatus::Stopped);

    let store = Store::new();
    let mut children = Children::default();
    store.list(TWIN, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(TWIN, "call_2", "2026-03-02T10:00:00Z");
    store.step(TWIN, assigned(0, "2026-03-02T10:00:00Z"));
    notice["sourceMetadata"]["conversationId"] = json!(TWIN);
    store.step(
        TWIN,
        json!({"step_index": 1, "source": "SYSTEM", "type": "ERROR_MESSAGE",
            "status": "DONE", "created_at": "2026-03-02T10:00:02Z", "error": "quota exhausted"}),
    );
    assert_eq!(
        one(&mut children, &store).status,
        ChildStatus::Failed {
            message: Some("quota exhausted".into())
        }
    );
}

/// A message agy is still writing is read once it reads; records gone
/// from disk leave what was read of them.
#[test]
fn partial_and_missing_files_leave_what_was_read() {
    let store = Store::new();
    let mut children = Children::default();
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", "2026-03-02T10:00:00Z");
    let inbox = agy::inbox_dir(store.root(), PARENT);
    fs::create_dir_all(&inbox).unwrap();
    fs::write(inbox.join("m1.json"), br#"{"id": "m1", "sender": ""#).unwrap();
    fs::write(inbox.join(READ_RECEIPTS), br#"{"m1": true}"#).unwrap();
    assert!(one(&mut children, &store).messages.is_empty());
    store.report(CHILD, "m1", "2026-03-02T10:01:00Z", "Whole now.");
    let w = one(&mut children, &store);
    assert_eq!(w.messages[0].text, "Whole now.");

    fs::remove_dir_all(agy::brain(store.root(), CHILD)).unwrap();
    fs::remove_dir_all(&inbox).unwrap();
    assert_eq!(one(&mut children, &store), w);
}

/// A child at work runs as a task of its launch while its parent's run
/// does, and was stopped with that run once it ended.
#[test]
fn a_working_child_runs_as_a_task_while_its_run_does() {
    let store = Store::new();
    let mut children = Children::default();
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", "2026-03-02T10:00:00Z");
    store.step(CHILD, assigned(0, "2026-03-02T10:00:00Z"));
    store.step(CHILD, calls(1, "2026-03-02T10:00:01Z", read("/w/a.rs")));
    let work = one(&mut children, &store);
    let run = chasm_model::RunSeq(3);
    let mut live = LiveState {
        run: RunState::Running { run },
        ..LiveState::default()
    };
    children.apply(&mut live);
    // Its tape is its task's while it works.
    let read_step = chasm_model::Step {
        kind: chasm_model::StepKind::Read,
        state: chasm_model::StepState::Running,
    };
    assert_eq!(work.tape.steps, [read_step]);
    let untaped = ChildWork {
        tape: chasm_model::StepTape::default(),
        ..work.clone()
    };
    assert_eq!(live.children, std::slice::from_ref(&untaped));
    let [task] = &live.tasks[..] else {
        panic!("{:?}", live.tasks)
    };
    assert_eq!(
        (task.kind, task.status, task.description.as_str()),
        (TaskKind::Subagent, TaskStatus::Running, "Reviewer")
    );
    assert_eq!(task.id, TaskId::detached("call_1"));
    assert_eq!(task.item, Some(ItemId::tool(run, "call_1")));
    assert_eq!(
        (task.progress.tool.as_deref(), task.progress.steps),
        (Some("Read"), Some(1))
    );
    assert_eq!(task.tape, work.tape);
    assert_eq!(task.step_count(), Some(1));

    // Its result settles its step.
    store.step(CHILD, result(2, "2026-03-02T10:00:02Z", "ERROR"));
    let work = one(&mut children, &store);
    let failed = chasm_model::StepState::Failed;
    assert_eq!(work.tape.steps[0].state, failed);

    // Ended with its run, it keeps its tape itself.
    let mut ended = LiveState::default();
    children.apply(&mut ended);
    assert_eq!(ended.children[0].status, ChildStatus::Stopped);
    assert_eq!(ended.children[0].tape, work.tape);
    assert!(ended.tasks.is_empty());
}

/// The conversation a rewind's next run opens.
const NEXT: &str = "5c4b3a29-1807-4f6e-9d5c-4b3a29180716";

/// A child of `PARENT` that reported and ended its turn, and one still at
/// work.
fn finished_and_working(store: &Store) {
    store.list(CHILD, "Reviewer", "SUBAGENT_STATE_ALIVE");
    store.launch(CHILD, "call_1", LAUNCHED);
    store.step(CHILD, assigned(0, LAUNCHED));
    store.step(CHILD, calls(1, LAUNCHED, read("/w/a.rs")));
    store.step(CHILD, result(2, LAUNCHED, "DONE"));
    store.step(CHILD, reply(3, REPORTED, "Sent the findings."));
    store.report(CHILD, "m1", REPORTED, REPORT);
    store.list(TWIN, "Tester", "SUBAGENT_STATE_ALIVE");
    store.launch(TWIN, "call_2", LAUNCHED);
    store.step(TWIN, assigned(0, LAUNCHED));
}

fn running() -> LiveState {
    LiveState {
        run: RunState::Running {
            run: chasm_model::RunSeq(2),
        },
        ..LiveState::default()
    }
}

/// After a rewind agy goes on in a new conversation, and its children
/// are the new one's. Those of the conversation the session held before
/// keep how they ended and the model they ran, and one at work there was
/// stopped with its run: none runs as a task of the new run.
#[test]
fn an_earlier_conversations_children_stay_ended_in_the_next() {
    let store = Store::new();
    finished_and_working(&store);
    let check = |conversations: &Conversations| {
        let mut live = running();
        conversations.apply(&mut live);
        let ended: Vec<_> = (live.children.iter())
            .map(|w| (w.call.as_str(), w.status.clone(), w.model.as_deref()))
            .collect();
        assert_eq!(
            ended,
            [
                ("call_1", ChildStatus::Idle, Some("gemini-4-neon-medium")),
                ("call_2", ChildStatus::Stopped, None),
            ]
        );
        assert!(live.tasks.is_empty(), "{:?}", live.tasks);
        // Its transcript is still served.
        let scope = ScopeId::Agent {
            task: TaskId::detached("call_1"),
        };
        assert!(!conversations.scope(&scope).unwrap_or_default().is_empty());
    };

    // Read afresh, as once the next run starts or chasmd restarts: the
    // session's earlier conversations are named.
    let mut fresh = Conversations::new(vec![PARENT.into(), NEXT.into()]);
    assert!(fresh.refresh(store.root(), NEXT));
    check(&fresh);
    assert!(!fresh.refresh(store.root(), NEXT));

    // Read on as the conversation changes under it.
    let mut on = Conversations::default();
    on.refresh(store.root(), PARENT);
    let mut live = running();
    on.apply(&mut live);
    assert_eq!(live.tasks.len(), 1, "the working child runs as a task");
    assert!(on.refresh(store.root(), NEXT));
    check(&on);
}
