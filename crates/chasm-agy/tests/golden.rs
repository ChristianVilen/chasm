//! Decodes every recording of the real agy and every fake-agy scenario
//! into committed snapshots, folds the events through the reducer, and
//! checks what each scenario is there to show.
//!
//! See `chasm_fake::golden` for the snapshots' format and `CHASM_BLESS`.

use std::fs;
use std::path::Path;

use chasm_fake::agy::{self as scenario, SCENARIOS};
use chasm_fake::golden::{self, Decoded, Played, Run, at_label, check_recordings, check_scenarios};
use chasm_model::{
    AlwaysOffer, CanonicalEvent, ItemBody, Request, Resolution, RunOutcome, RunSeq, ToolKind,
    ToolOutcome, TurnCause, TurnOutcome,
};
use serde_json::{Value, json};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn decode(seq: RunSeq, run: &Run) -> Decoded {
    golden::decode(chasm_agy::mapper(seq), run)
}

#[test]
fn real_agy_recordings() {
    let recordings = check_recordings(manifest(), chasm_agy::mapper);
    assert_eq!(recordings.len(), 21, "twenty-one recorded sessions");
    // Every recorded line is a known one.
    for (name, decoded) in recordings {
        for (at, event) in &decoded {
            assert!(
                !matches!(event, CanonicalEvent::Raw { .. }),
                "{name}: kept raw at {}: {event:?}",
                at_label(*at)
            );
        }
    }
}

/// Each scenario script made of a single recording is that recording's
/// snapshot; the others have their own.
#[test]
fn fake_agy_scenarios() {
    check_scenarios(manifest(), SCENARIOS, chasm_agy::mapper);
}

fn play(name: &str) -> Played {
    golden::play(&scenario::scripts(name).unwrap(), decode)
}

fn completed() -> TurnOutcome {
    TurnOutcome::Completed {}
}

fn error(message: &str) -> TurnOutcome {
    TurnOutcome::Error {
        message: message.into(),
    }
}

/// The point of each scenario, on top of its snapshot.
#[test]
fn each_scenario_shows_what_it_is_for() {
    let p = play("simple-turn");
    assert_eq!(p.texts(), ["2+2 = 4"]);
    assert!(
        p.items.iter().any(
            |i| matches!(&i.body, ItemBody::Reasoning { text } if text == "Adding two numbers.")
        )
    );
    assert_eq!(p.live.todos.len(), 2);
    // By its model option's ID, its thinking level the effort.
    assert_eq!(p.live.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(p.live.effort.as_deref(), Some("high"));
    let neon = p.live.model_option("gemini-4-neon").unwrap();
    assert_eq!(
        (neon.name.as_str(), &neon.efforts[..]),
        ("Gemini 4 Neon", &["low", "high"].map(String::from)[..])
    );
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("tool-run");
    let [(ToolKind::Bash, "Bash", input, Some(ToolOutcome::Success))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert!(input["command"].is_string());
    assert!(p.requests().is_empty());

    let p = play("approval-allow");
    assert!(matches!(
        p.requests()[..],
        [Request::Approval { always: None, .. }]
    ));
    assert_eq!(
        p.resolutions(),
        [&Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
            mode: None,
        }]
    );

    let p = play("approval-deny");
    assert!(matches!(p.resolutions()[..], [Resolution::Denied { .. }]));
    assert!(matches!(
        p.tools()[..],
        [(_, _, _, Some(ToolOutcome::Error))]
    ));
    // agy ends the turn with no reply.
    assert_eq!(p.texts(), Vec::<&str>::new());
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("approval-always");
    let [
        Request::Approval {
            always:
                Some(AlwaysOffer::Option {
                    option_id,
                    warning: Some(_),
                    ..
                }),
            input,
            ..
        },
    ] = &p.requests()[..]
    else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(option_id, "allow_always");
    assert_eq!(input["command"], "git status");
    assert_eq!(
        p.resolutions(),
        [&Resolution::Approved {
            action: None,
            always: true,
            rules: Vec::new(),
            mode: None,
        }]
    );

    let p = play("question");
    let [Request::Question { questions }] = &p.requests()[..] else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(questions.len(), 2);
    assert!(questions[1].multi_select);
    assert_eq!(
        p.resolutions(),
        [&Resolution::Answered {
            action: None,
            answers: vec!["Red".into(), "Cats".into()],
        }]
    );

    let p = play("cancel-mid-tool");
    assert!(
        p.tools()
            .iter()
            .any(|t| t.3 == Some(ToolOutcome::Interrupted))
    );
    assert_eq!(p.turn_ends()[0], TurnOutcome::Interrupted {});
    assert_eq!(p.turn_ends()[1..], [completed()]);

    let p = play("steer");
    let causes: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::TurnStarted { cause, .. } => Some(cause),
            _ => None,
        })
        .collect();
    assert!(matches!(
        causes[..],
        [TurnCause::Prompt { .. }, TurnCause::Steer { .. }]
    ));
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    let users = p
        .items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }));
    assert_eq!(users.count(), 2);
    assert!(p.texts().concat().contains("STEERED"));

    let p = play("resume");
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    assert!(p.texts().concat().contains("PELICAN"));

    // A second session/new in the same process, carrying the /clear's
    // action, forgets the first session's conversation.
    let p = play("clear");
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_ne!(sessions[0], sessions[1]);
    assert_eq!(p.turn_ends(), [completed(), completed(), completed()]);
    assert!(
        p.events
            .iter()
            .any(|e| matches!(e, CanonicalEvent::ContextReset { .. }))
    );
    assert_eq!(p.texts(), ["OK", "UNKNOWN"]);

    let p = play("resume-not-found");
    let ends = p.turn_ends();
    assert!(
        matches!(&ends[0], TurnOutcome::Error { message } if message.starts_with("agy can't resume this session: Failed to read session"))
    );
    assert!(
        matches!(&ends[1], TurnOutcome::Error { message } if message.starts_with("Session not found"))
    );
    assert!(p.sessions().is_empty());

    let p = play("crash-mid-turn");
    // The crash leaves the command without a result; the resumed run
    // carries on in the same session.
    assert!(
        p.tools()
            .iter()
            .any(|t| t.3 == Some(ToolOutcome::Interrupted))
    );
    let ends: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::RunEnded { outcome } => Some(outcome),
            _ => None,
        })
        .collect();
    assert!(matches!(
        ends[0],
        RunOutcome::Exited {
            signal: Some(9),
            ..
        }
    ));
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);

    let p = play("unknown-update");
    let raws = p
        .events
        .iter()
        .filter(|e| matches!(e, CanonicalEvent::Raw { .. }));
    assert_eq!(raws.count(), 3);
    assert_eq!(p.live.model.as_deref(), Some("gemini-4-carbon"));
    assert_eq!(p.live.effort.as_deref(), Some("medium"));

    let p = play("unsupported-request");
    assert!(
        matches!(&p.requests()[..], [Request::Unsupported { subtype, .. }] if subtype == "fs/read_text_file")
    );
    assert!(matches!(p.resolutions()[..], [Resolution::Refused {}]));
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("signed-out");
    assert_eq!(p.turn_ends(), [TurnOutcome::SignedOut {}]);

    let p = play("old-version");
    assert_eq!(
        p.turn_ends(),
        [error("agy 1.4.0 is too old; chasm needs 1.5.5 or later")]
    );
}

/// The recorded runs of one session fold into one transcript, each prompt
/// in its own run.
#[test]
fn resumed_runs_share_a_session() {
    for pair in [
        ["resume-1", "resume-2"],
        ["crash-resume-1", "crash-resume-2"],
    ] {
        let scripts = pair.map(|name| {
            fs::read_to_string(manifest().join(format!("fixtures/{name}.ndjson"))).unwrap()
        });
        let prompts: Vec<_> = golden::play(&scripts, decode)
            .items
            .iter()
            .filter(|item| item.id.as_str().starts_with("user:"))
            .map(|item| item.turn.map(|turn| turn.run))
            .collect();
        assert_eq!(prompts, [Some(RunSeq(1)), Some(RunSeq(2))], "{pair:?}");
    }
}

/// A script of `out` lines after the simple turn's handshake and prompt,
/// with the prompt answered `end_turn` at the end.
fn after_prompt(updates: &[Value]) -> Played {
    let head = scenario::scripts("simple-turn").unwrap().remove(0);
    let head: Vec<&str> = head.lines().take(5).collect();
    let mut script = head.join("\n") + "\n";
    let session = "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07";
    for update in updates {
        let line = json!({"dir": "out", "msg": {"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}}});
        script.push_str(&format!("{line}\n"));
    }
    script.push_str(r#"{"dir": "out", "msg": {"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}}"#);
    golden::play(&[script], decode)
}

#[test]
fn agys_failure_text_ends_the_turn_with_an_error_unless_work_went_on() {
    let chunk = |text: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}});
    let failed = "⚠ Model produced invalid output.";
    let p = after_prompt(&[chunk(failed)]);
    assert_eq!(p.turn_ends(), [error(failed)]);
    assert_eq!(p.live.last_turn_error.as_deref(), Some(failed));
    // The text stays in the transcript.
    assert_eq!(p.texts(), [failed]);

    let retried = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "name": "list_dir",
        "kind": "read", "status": "in_progress", "rawInput": {"DirectoryPath": "/w"}});
    let p = after_prompt(&[chunk(failed), retried, chunk("Done.")]);
    assert_eq!(p.turn_ends(), [completed()]);
}

#[test]
fn a_subagent_call_is_a_subagent_item() {
    let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "name": "invoke_subagent",
        "kind": "other", "title": "Research the bug", "status": "in_progress",
        "rawInput": {"Prompt": "find the race"}});
    let p = after_prompt(&[call]);
    let subagents: Vec<_> = p
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Subagent {
                description,
                prompt,
                ..
            } => Some((description.as_str(), prompt.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(subagents, [("Research the bug", "find the race")]);
}

/// agy 1.5 completes `invoke_subagent` at once, with nothing to say: the
/// launch is acknowledged and the subagent works on, so its item records
/// no end and its parent's turn ending doesn't end it. A launch that fails,
/// or a call that returns the subagent's report, ends as calls do.
#[test]
fn a_detached_launch_records_no_end() {
    let args = json!({"Model": "inherit", "Prompt": "Review the change.", "Role": "Reviewer",
        "TypeName": "self"});
    let launch = |id: &str, end: Value| {
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": id,
            "name": "invoke_subagent", "status": "in_progress", "kind": "other",
            "title": "Run invoke_subagent", "rawInput": args});
        let mut done = call.clone();
        done["sessionUpdate"] = json!("tool_call_update");
        for (k, v) in end.as_object().unwrap() {
            done[k] = v.clone();
        }
        [call, done]
    };
    let p = after_prompt(
        &[
            launch("call_ok", json!({"status": "completed"})),
            launch("call_failed", json!({"status": "failed",
                "content": [{"type": "content", "content": {"type": "text", "text": "no such role"}}]})),
            launch("call_sync", json!({"status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "Found two bugs."}}]})),
        ]
        .concat(),
    );
    let subagent = |call: &str| {
        p.items
            .iter()
            .find(|i| {
                matches!(&i.body, ItemBody::Subagent { agent, .. }
                    if agent.call.as_deref() == Some(call))
            })
            .unwrap_or_else(|| panic!("no subagent {call}"))
    };
    let ok = subagent("call_ok");
    assert!(ok.subagent_launched() && !ok.subagent_runs());
    let ItemBody::Subagent {
        description,
        result,
        ended_ms,
        agent,
        ..
    } = &ok.body
    else {
        unreachable!()
    };
    assert_eq!(description, "Reviewer");
    assert_eq!(ended_ms, &None);
    assert_eq!(
        result.as_ref().map(|r| r.outcome),
        Some(ToolOutcome::Success)
    );
    assert!(agent.detached && agent.model.is_none());

    for (call, outcome, preview) in [
        ("call_failed", ToolOutcome::Error, "no such role"),
        ("call_sync", ToolOutcome::Success, "Found two bugs."),
    ] {
        let item = subagent(call);
        assert!(!item.subagent_launched(), "{call}");
        assert!(
            matches!(&item.body, ItemBody::Subagent { result: Some(r), ended_ms: Some(_), agent, .. }
                if r.outcome == outcome && r.preview == preview && !agent.detached),
            "{call}: {item:?}"
        );
    }
}
