use serde_json::json;

use super::*;

const SESSION: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

/// Decodes `frames` as consecutive lines of run 1, each at its offset in
/// milliseconds.
fn decode(frames: &[Value]) -> Vec<CanonicalEvent> {
    let mut mapper = Mapper::new(RunSeq(1));
    let mut offset = 0;
    let mut out = Vec::new();
    for frame in frames {
        let line = format!("{frame}\n");
        out.extend(mapper.line(offset, line.as_bytes(), offset as i64));
        offset += line.len() as u64;
    }
    out
}

fn init(model: &str) -> Value {
    json!({"type": "system", "subtype": "init", "session_id": SESSION, "model": model})
}

fn prompt(uuid: &str, text: &str) -> Value {
    json!({"type": "user", "isReplay": true, "uuid": uuid, "session_id": SESSION,
        "parent_tool_use_id": null, "message": {"role": "user", "content": text}})
}

fn tool_use(message: &str, tool: &str, name: &str, parent: Option<&str>) -> Value {
    json!({"type": "assistant", "uuid": format!("{message}-{tool}"),
        "parent_tool_use_id": parent,
        "message": {"id": message, "content": [
            {"type": "tool_use", "id": tool, "name": name, "input": {}}]}})
}

fn tool_result(tool: &str, content: Value, parent: Option<&str>) -> Value {
    json!({"type": "user", "parent_tool_use_id": parent, "message": {"role": "user",
        "content": [{"type": "tool_result", "tool_use_id": tool, "content": content}]}})
}

fn result(cost: f64, input_tokens: u64) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false,
        "terminal_reason": "completed", "total_cost_usd": cost,
        "usage": {"input_tokens": input_tokens, "output_tokens": input_tokens.min(1)},
        "modelUsage": {"claude-haiku-5-5": {"contextWindow": 200000},
            "claude-opus-5-5": {"contextWindow": 1000000}}})
}

#[test]
fn unknown_frames_are_kept_raw_and_a_late_session_is_reported() {
    let future = json!({"type": "future_frame", "x": [1, 2]});
    let events = decode(&[future.clone(), init("claude-haiku-5-5")]);
    let line = format!("{future}\n");
    assert_eq!(
        events,
        [
            CanonicalEvent::RunStarted {
                run: RunSeq(1),
                provider_session: None,
                resumed_from: None,
            },
            CanonicalEvent::Raw {
                at: SpoolPos {
                    run: RunSeq(1),
                    file: SpoolFile::Out,
                    offset: 0,
                    len: line.len() as u64,
                },
                json: raw_json(line.as_bytes()),
            },
            CanonicalEvent::RunStarted {
                run: RunSeq(1),
                provider_session: Some(SESSION.into()),
                resumed_from: None,
            },
        ]
    );
}

#[test]
fn requests_open_and_resolve() {
    let request = |id: &str, request: Value| json!({"type": "control_request", "request_id": id, "request": request});
    let elicit = request("e1", json!({"subtype": "elicitation", "message": "token?"}));
    let events = decode(&[
        init("claude-haiku-5-5"),
        elicit.clone(),
        request(
            "p1",
            json!({"subtype": "can_use_tool", "tool_name": "Bash",
            "input": {"command": "ls"}, "tool_use_id": "toolu_1"}),
        ),
        request(
            "p2",
            json!({"subtype": "can_use_tool", "tool_name": "Write", "input": {}}),
        ),
        json!({"type": "control_cancel_request", "request_id": "e1"}),
        json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": "p1", "error": "no"}}),
        json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "p2", "response": {"behavior": "deny", "message": "not now"}}}),
        // Answers chasm's own request.
        json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "init", "response": {}}}),
    ]);
    let id = |provider: &str| RequestId {
        run: RunSeq(1),
        provider: provider.into(),
    };
    assert_eq!(
        &events[1..],
        [
            CanonicalEvent::RequestOpened {
                id: id("e1"),
                req: Request::Unsupported {
                    subtype: "elicitation".into(),
                    raw: raw_json(elicit.to_string().as_bytes()),
                },
            },
            CanonicalEvent::RequestOpened {
                id: id("p1"),
                req: Request::Approval {
                    tool: "Bash".into(),
                    input: json!({"command": "ls"}),
                    item: Some(ItemId::tool("toolu_1")),
                },
            },
            CanonicalEvent::RequestOpened {
                id: id("p2"),
                req: Request::Approval {
                    tool: "Write".into(),
                    input: json!({}),
                    item: None,
                },
            },
            CanonicalEvent::RequestResolved {
                id: id("e1"),
                how: Resolution::Cancelled {},
            },
            CanonicalEvent::RequestResolved {
                id: id("p1"),
                how: Resolution::Denied {
                    action: None,
                    message: Some("no".into()),
                },
            },
            CanonicalEvent::RequestResolved {
                id: id("p2"),
                how: Resolution::Denied {
                    action: None,
                    message: Some("not now".into()),
                },
            },
        ]
    );
}

#[test]
fn a_run_that_fails_before_a_turn_reports_it_in_one() {
    let events = decode(&[
        json!({"type": "result", "subtype": "error_during_execution",
        "is_error": true, "errors": ["No conversation found"], "session_id": SESSION}),
    ]);
    let turn = TurnId {
        run: RunSeq(1),
        n: 1,
    };
    assert_eq!(
        &events[1..],
        [
            CanonicalEvent::TurnStarted {
                turn,
                cause: TurnCause::Resume {},
            },
            CanonicalEvent::TurnEnded {
                turn,
                outcome: TurnOutcome::Error {
                    message: "No conversation found".into(),
                },
            },
        ]
    );
}

#[test]
fn usage_follows_the_model_and_costs_the_turn() {
    let events = decode(&[
        init("claude-haiku-5-5"),
        prompt("u1", "hi"),
        result(0.25, 10),
        init("claude-opus-5-5"),
        prompt("u2", "hi again"),
        result(1.0, 20),
        // A turn with no model call keeps the last usage.
        prompt("u3", "/compact"),
        result(1.0, 0),
    ]);
    let usage: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            CanonicalEvent::Usage { usage } => Some((usage.context_window, usage.cost_usd)),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage,
        [(Some(200000), Some(0.25)), (Some(1000000), Some(0.75))]
    );
}

#[test]
fn background_work_after_a_turn_starts_no_turn_until_claude_does() {
    let events = decode(&[
        init("claude-haiku-5-5"),
        prompt("u1", "go"),
        tool_use("m1", "toolu_agent", "Agent", None),
        json!({"type": "system", "subtype": "task_started", "task_id": "a1",
            "tool_use_id": "toolu_agent", "task_type": "local_agent",
            "description": "look", "is_backgrounded": true}),
        tool_result("toolu_agent", json!("started in the background"), None),
        result(0.1, 1),
        // The subagent works on while no turn is open.
        tool_use("m2", "toolu_child", "Bash", Some("toolu_agent")),
        tool_result("toolu_child", json!("ok"), Some("toolu_agent")),
        json!({"type": "system", "subtype": "task_notification", "task_id": "a1",
            "status": "completed"}),
        init("claude-haiku-5-5"),
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m3",
            "content": [{"type": "text", "text": "it finished"}]}}),
        result(0.2, 1),
    ]);
    let turns: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            CanonicalEvent::TurnStarted { cause, .. } => Some(cause.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        turns,
        [
            TurnCause::Prompt {
                action: None,
                message: Some("u1".into()),
            },
            TurnCause::Task {
                task: TaskId("a1".into())
            },
        ]
    );
    let child = events.iter().find_map(|event| match event {
        CanonicalEvent::ItemCompleted { item } if item.id == ItemId::tool("toolu_child") => {
            Some(item)
        }
        _ => None,
    });
    let child = child.expect("the subagent's tool call");
    assert_eq!(
        (&child.scope, &child.parent, child.turn),
        (
            &ScopeId::Agent {
                task: TaskId("a1".into())
            },
            &Some(ItemId::tool("toolu_agent")),
            None
        )
    );
}

#[test]
fn results_point_at_output_the_preview_leaves_out() {
    let long = "x".repeat(tools::PREVIEW_MAX + 1);
    let mut mapper = Mapper::new(RunSeq(1));
    let mut offset = 0;
    let mut results = Vec::new();
    for frame in [
        init("claude-haiku-5-5"),
        prompt("u1", "go"),
        tool_use("m1", "toolu_1", "Bash", None),
        tool_result("toolu_1", json!(long), None),
        tool_use("m2", "toolu_2", "ToolSearch", None),
        tool_result(
            "toolu_2",
            json!([{"type": "tool_reference", "tool_name": "TodoWrite"}]),
            None,
        ),
        tool_use("m3", "toolu_3", "Read", None),
        tool_result("toolu_3", json!([{"type": "document", "source": {}}]), None),
    ] {
        let line = format!("{frame}\n");
        for event in mapper.line(offset, line.as_bytes(), 0) {
            if let CanonicalEvent::ItemResult { result, .. } = event {
                results.push((offset, line.len() as u64, result));
            }
        }
        offset += line.len() as u64;
    }
    let full = |i: usize| SpoolPos {
        run: RunSeq(1),
        file: SpoolFile::Out,
        offset: results[i].0,
        len: results[i].1,
    };
    assert_eq!(results[0].2.full, Some(full(0)));
    assert_eq!(results[0].2.preview.len(), tools::PREVIEW_MAX);
    assert_eq!(
        (results[1].2.preview.as_str(), results[1].2.full.clone()),
        ("TodoWrite", None)
    );
    assert_eq!(results[2].2.full, Some(full(2)));
}

#[test]
fn a_result_before_its_calls_final_frame_is_kept() {
    let events = decode(&[
        init("claude-haiku-5-5"),
        prompt("u1", "go"),
        json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "message_start", "message": {"id": "m1"}}}),
        json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "content_block_start", "index": 0,
                "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Bash"}}}),
        tool_result("toolu_1", json!("done"), None),
        tool_use("m1", "toolu_1", "Bash", None),
    ]);
    assert!(events.iter().any(|event| matches!(event,
        CanonicalEvent::ItemResult { id, .. } if *id == ItemId::tool("toolu_1"))));
}

#[test]
fn an_aborted_message_is_interrupted_and_echoes_are_shown_once() {
    let events = decode(&[
        init("claude-haiku-5-5"),
        prompt("u1", "write a story"),
        prompt("u1", "write a story"),
        json!({"type": "assistant", "aborted": true, "parent_tool_use_id": null,
            "message": {"id": "m1", "content": [{"type": "text", "text": "Once upon"}]}}),
    ]);
    let items: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            CanonicalEvent::ItemCompleted { item } => Some((item.id.to_string(), item.status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        items,
        [
            ("user:u1".to_owned(), ItemStatus::Complete),
            ("msg:m1:0".to_owned(), ItemStatus::Interrupted),
        ]
    );
}

#[test]
fn command_prompts_are_shown_as_typed() {
    let echo = "<command-name>/compact</command-name>\n  <command-message>compact</command-message>\n  <command-args></command-args>";
    assert_eq!(command_prompt(echo).as_deref(), Some("/compact"));
    let echo = "<command-name>/model</command-name><command-args>haiku</command-args>";
    assert_eq!(command_prompt(echo).as_deref(), Some("/model haiku"));
    assert_eq!(command_prompt("hello"), None);
    let quoted = "explain <command-name>/compact</command-name> markup";
    assert_eq!(command_prompt(quoted), None);
}
