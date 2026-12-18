//! Reads each detached subagent's transcript in `golden/children` into
//! the items of its scope ([`chasm_agy::child`]), checks them against the
//! committed snapshot beside it, and checks what each is there to show.
//!
//! `CHASM_BLESS=1` rewrites the snapshots.

use std::fs;
use std::path::{Path, PathBuf};

use chasm_agy::child::Child;
use chasm_agy::transcript::Transcript;
use chasm_model::{ItemBody, ScopeId, Step, StepKind, StepState, TaskId, ToolKind, ToolOutcome};

const CONVERSATION: &str = "00000000-0000-4000-8000-0000000000c1";

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/children")
}

fn scope() -> ScopeId {
    ScopeId::Agent {
        task: TaskId::detached("call_7"),
    }
}

/// The transcript `name`, read line by line.
fn read(name: &str) -> Child {
    let path = dir().join(format!("{name}.transcript.jsonl"));
    let text = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut child = Child::new(CONVERSATION, scope());
    for line in text.split_inclusive(|b| *b == b'\n') {
        child.line(line, Transcript::Full);
    }
    child
}

#[test]
fn child_transcripts_become_their_snapshots() {
    let mut names: Vec<String> = fs::read_dir(dir())
        .unwrap()
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            Some(name.strip_suffix(".transcript.jsonl")?.to_owned())
        })
        .collect();
    names.sort();
    assert_eq!(names, ["failed", "report", "working"]);
    for name in names {
        let child = read(&name);
        let lines = (child.items().iter()).map(|i| serde_json::to_value(i).unwrap());
        chasm_fake::golden::snapshot(&dir().join(format!("{name}.items.jsonl")), lines);
    }
}

fn tools(child: &Child) -> Vec<(ToolKind, &str, Option<ToolOutcome>)> {
    (child.items().iter())
        .filter_map(|i| match &i.body {
            ItemBody::ToolCall {
                tool, name, result, ..
            } => Some((*tool, name.as_str(), result.as_ref().map(|r| r.outcome))),
            _ => None,
        })
        .collect()
}

#[test]
fn a_reporting_subagent_s_calls_read_as_the_agent_s_own() {
    let child = read("report");
    assert!(child.settled());
    assert_eq!(child.model(), Some("gemini-4-neon-high"));
    assert_eq!(child.calls(), 4);
    use ToolKind::*;
    use ToolOutcome::Success;
    assert_eq!(
        tools(&child),
        [
            (Bash, "Bash", Some(Success)),
            (Bash, "Bash", Some(Success)),
            (Read, "Read", Some(Success)),
            (Other, "send_message", Some(Success)),
        ]
    );
    let items = child.items();
    assert!(items.iter().all(|i| i.scope == scope()));
    // The brief is its launch's to show; thinking and replies are items.
    assert!(
        !(items.iter()).any(|i| matches!(i.body, ItemBody::UserMessage { .. })),
        "{items:#?}"
    );
    assert!(matches!(&items[0].body, ItemBody::Reasoning { text } if text.starts_with("Listing")));
    let ItemBody::ToolCall {
        input,
        result: Some(result),
        ..
    } = &items[2].body
    else {
        panic!("{:?}", items[2]);
    };
    assert_eq!(input["command"], "find crates -name '*.rs' | wc -l");
    // Its output as the agent's own reads, without when it ran.
    assert_eq!(
        result.preview,
        "Command exited with code 0.\n\nCommand output:\n     412\r\n"
    );
    assert_eq!(result.exit_code, Some(0));
    let ItemBody::ToolCall { input, .. } = &items[3].body else {
        panic!()
    };
    assert_eq!(
        *input,
        serde_json::json!({"file_path": "/work/crates/chasm-agy/src/lib.rs", "offset": 1, "limit": 20})
    );
    assert!(matches!(
        &items.last().unwrap().body,
        ItemBody::AssistantText { text, .. } if text == "Reported the count to the parent agent."
    ));
    // The same transcript read again gives the same items.
    assert_eq!(read("report").items(), items);
}

#[test]
fn a_working_subagent_s_last_call_runs_and_later_messages_show() {
    let child = read("working");
    assert!(!child.settled());
    assert_eq!(child.tool(), Some("Bash"));
    assert_eq!(
        tools(&child),
        [
            (ToolKind::Grep, "Grep", Some(ToolOutcome::Error)),
            (ToolKind::Bash, "Bash", None),
        ]
    );
    let ItemBody::ToolCall {
        result: Some(failed),
        ..
    } = &child.items()[0].body
    else {
        panic!()
    };
    assert_eq!(failed.preview, "ripgrep: no such directory /work/src");
    let said: Vec<&str> = (child.items().iter())
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(said, ["Try `/work/crates` instead."]);
}

#[test]
fn a_failed_turn_cuts_its_calls_and_a_cancelled_one_says_so() {
    let mut child = Child::new(CONVERSATION, scope());
    let text = fs::read_to_string(dir().join("failed.transcript.jsonl")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    for line in &lines[..3] {
        child.line(line.as_bytes(), Transcript::Full);
    }
    assert!(child.settled());
    assert_eq!(child.failure(), Some(Some("API error: quota exceeded")));
    assert_eq!(
        tools(&child),
        [(ToolKind::Read, "Read", Some(ToolOutcome::Interrupted))]
    );
    for line in &lines[3..] {
        child.line(line.as_bytes(), Transcript::Full);
    }
    assert_eq!(child.failure(), None);
    assert!(child.cancelled() && child.settled());
}

/// Each step on `child`'s tape, oldest first.
fn steps(child: &Child) -> Vec<(StepKind, StepState)> {
    (child.tape().steps.iter())
        .map(|Step { kind, state }| (*kind, *state))
        .collect()
}

#[test]
fn each_call_is_a_step_on_the_tape_settled_as_its_result_says() {
    use StepKind::*;
    use StepState::*;
    let report = read("report");
    assert_eq!(
        steps(&report),
        [
            (Command, Done),
            (Command, Done),
            (Read, Done),
            (Other, Done)
        ]
    );
    assert_eq!(report.tape().total(), report.calls());
    assert_eq!(report.tape().counts.command, 2);
    // A failed call fails its step; one whose result is to come runs.
    assert_eq!(
        steps(&read("working")),
        [(Search, Failed), (Command, Running)]
    );
    // A turn that failed cuts the call it left running.
    assert_eq!(steps(&read("failed")), [(Read, Failed)]);
}

#[test]
fn moving_a_child_s_scope_moves_its_items() {
    let mut child = read("report");
    let other = ScopeId::Agent {
        task: TaskId::detached("call_9"),
    };
    child.set_scope(&other);
    assert!(child.items().iter().all(|i| i.scope == other));
}
