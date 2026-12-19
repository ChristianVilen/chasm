use super::*;
use chasm_model::{
    CanonicalEvent as Event, Resolution, RunEvidence, RunMapper, RunSeq, ToolOutcome, TurnOutcome,
};
use serde_json::json;

const TURNS: &str = include_str!("../fixtures/turns.jsonl");
const EVENTS: &str = include_str!("../fixtures/events.jsonl");

#[test]
fn stock_cards_keep_paths_and_distinguish_rejection_from_execution() {
    let capture = include_str!("../fixtures/cards.jsonl");
    let events = replay(capture);
    assert_eq!(events, replay(capture));
    for (name, raw_key, kind) in [
        ("apply_patch", "patchText", ToolKind::Edit),
        ("read", "path", ToolKind::Read),
    ] {
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::ItemCompleted { item }
            if matches!(&item.body, ItemBody::ToolCall { tool, name: actual, input, .. }
                if *tool == kind && actual == name && input["file_path"] == "chasm-smoke.txt"
                    && input[raw_key].is_string())))
        );
    }
    let result = |call: &str| {
        let target = ItemId::tool(RunSeq(1), call);
        let results: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::ItemResult { id, result } if *id == target => Some(result),
                _ => None,
            })
            .collect();
        let [result] = results.as_slice() else {
            panic!("{call}: {results:?}")
        };
        *result
    };
    let denied = result("call_deny");
    assert_eq!(denied.outcome, ToolOutcome::Error);
    assert_eq!(denied.exit_code, None);
    assert_eq!(denied.preview, "The user declined this tool call");
    let failed = result("call_fail");
    assert_eq!(failed.outcome, ToolOutcome::Error);
    assert_eq!(failed.exit_code, Some(7));
    assert_eq!(failed.preview, "failing\n\nExit code: 7");
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::TurnEnded {
            outcome: TurnOutcome::Interrupted {},
            ..
        }
    )));
}

#[test]
fn an_explicit_stop_after_a_denial_still_interrupts_the_turn() {
    let mut frames = Vec::new();
    for line in include_str!("../fixtures/cards.jsonl").lines() {
        frames.push(line.to_owned());
        let frame: Value = serde_json::from_str(line).unwrap();
        let update = &frame["msg"]["params"]["update"];
        if update["toolCallId"] == "call_deny" && update["status"] == "failed" {
            frames.push(
                json!({
                    "t_ms": frame["t_ms"],
                    "dir": "in",
                    "msg": {"jsonrpc": "2.0", "method": "session/cancel",
                        "params": {"sessionId": frame["msg"]["params"]["sessionId"]}},
                })
                .to_string(),
            );
        }
    }
    assert_eq!(
        replay(&frames.join("\n"))
            .iter()
            .filter(|e| matches!(
                e,
                Event::TurnEnded {
                    outcome: TurnOutcome::Interrupted {},
                    ..
                }
            ))
            .count(),
        1,
    );
}

fn reduce(events: &[Event]) -> chasm_model::reducer::State {
    use chasm_model::{
        SpoolFile, SpoolPos,
        reducer::{Evidence, State},
    };
    let mut state = State::default();
    for (i, event) in events.iter().enumerate() {
        let pos = SpoolPos {
            run: RunSeq(1),
            file: SpoolFile::Out,
            offset: i as u64,
            len: 1,
        };
        state.apply(
            &Evidence {
                pos,
                at_ms: i as i64 + 1,
            },
            event.clone(),
        );
    }
    state
}

#[test]
fn retry_quota_compaction_and_shell_wake() {
    let events = replay(EVENTS);
    assert_eq!(events, replay(EVENTS));
    let count = |f: fn(&Event) -> bool| events.iter().filter(|e| f(e)).count();
    assert_eq!(
        count(
            |e| matches!(e,Event::ProviderRetry{retry:Some(r)} if r.attempt==Some(2) && r.reason.as_deref()==Some("Fixture rate limit"))
        ),
        1
    );
    assert_eq!(
        count(|e| matches!(e, Event::ProviderRetry { retry: None })),
        1
    );
    assert_eq!(
        count(
            |e| matches!(e,Event::RateLimit{limit} if limit.status=="rejected" && limit.windows.is_empty())
        ),
        1
    );
    assert_eq!(
        count(
            |e| matches!(e,Event::TurnEnded{outcome:TurnOutcome::Error{message},..} if message.contains("Fixture invalid input"))
        ),
        1
    );
    assert_eq!(count(|e| matches!(e, Event::Compacting {})), 2);
    assert_eq!(
        count(|e| matches!(e,Event::CompactFailed{message:Some(m)} if m.contains("template"))),
        1
    );
    assert_eq!(count(|e| matches!(e, Event::Compacted { .. })), 1);
    assert_eq!(count(|e| matches!(e, Event::Usage { .. })), 2);
    assert_eq!(
        count(
            |e| matches!(e,Event::Usage{usage} if usage.input_tokens==40 && usage.output_tokens==6 && usage.context_window==Some(100000))
        ),
        1
    );
    assert_eq!(count(|e| matches!(e, Event::TurnStarted { .. })), 6);
    assert_eq!(
        count(
            |e| matches!(e,Event::ItemResult{result,..} if result.preview.contains("moved to the background") && result.exit_code.is_none())
        ),
        1
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::TaskUpdated { .. }))
    );
    assert_eq!(replies(&events, "Done.").len(), 3);
    let state = reduce(&events[..events.len() - 1]);
    assert!(matches!(state.live().turn, chasm_model::TurnState::Idle {}));
    assert!(state.live().provider_retry.is_none());
    assert_eq!(
        state.live().context.as_ref().and_then(|c| c.tokens),
        Some(23)
    );
}

#[test]
fn child_shell_approval_after_parent_turn_is_one_scoped_step() {
    let events = replay(include_str!("../fixtures/child.jsonl"));
    let state = reduce(&events[..events.len() - 1]);
    let [task] = state.live().tasks.as_slice() else {
        panic!("expected a single child")
    };
    assert_eq!(task.step_count(), Some(1));
    assert_eq!(task.status, chasm_model::TaskStatus::Completed);
    assert!(matches!(state.live().turn, chasm_model::TurnState::Idle {}));
    assert!(state.live().open_requests.is_empty());
    let mut approvals = 0;
    let mut results = 0;
    for event in events {
        match event {
            Event::RequestOpened {
                req: chasm_model::Request::Approval { subagent, .. },
                ..
            } => {
                assert_eq!(subagent.as_ref(), Some(&task.id));
                approvals += 1;
            }
            Event::ItemResult { result, .. } => {
                assert_eq!(result.preview, "allowed\n");
                results += 1;
            }
            _ => {}
        }
    }
    assert_eq!((approvals, results), (1, 1));
}

#[test]
fn child_outlives_prompt_and_keeps_its_own_text() {
    use chasm_model::{ScopeId, TaskKind, TaskStatus};
    let events = replay(TURNS);
    let state = reduce(&events);
    let [task] = state.live().tasks.as_slice() else {
        panic!("{:?}", state.live().tasks)
    };
    assert_eq!(task.kind, TaskKind::Subagent);
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(task.description, "Check color");
    assert_eq!(
        task.item,
        Some(chasm_model::ItemId::tool(RunSeq(1), "call_delegate"))
    );
    let blue = replies(&events, "Blue.");
    assert_eq!(blue.len(), 1);
    assert_eq!(
        blue[0].scope,
        ScopeId::Agent {
            task: task.id.clone()
        }
    );
    assert_eq!(blue[0].parent, task.item);
    assert!(state.live().provider_retry.is_none());
    assert!(state.live().rate_limit_rejection.is_none());
}

fn replies<'a>(events: &'a [Event], expected: &str) -> Vec<&'a chasm_model::Item> {
    events
        .iter()
        .filter_map(|event| {
            let Event::ItemCompleted { item } = event else {
                return None;
            };
            let ItemBody::AssistantText { text, .. } = &item.body else {
                return None;
            };
            (text == expected).then_some(item)
        })
        .collect()
}

fn replay(record: &str) -> Vec<Event> {
    let mut mapper = chasm_acp::AcpMapper::new(RunSeq(1), OpenCode::default());
    let mut events: Vec<_> = record
        .lines()
        .enumerate()
        .flat_map(|(i, line)| {
            let frame: Value = serde_json::from_str(line).unwrap();
            let bytes = serde_json::to_vec(&frame["msg"]).unwrap();
            let at_ms = frame["t_ms"].as_i64().unwrap();
            mapper.evidence(if frame["dir"] == "in" {
                RunEvidence::In {
                    req_id: i as u128,
                    bytes: &bytes,
                    at_ms,
                }
            } else {
                RunEvidence::Out {
                    offset: i as u64,
                    line: &bytes,
                    at_ms,
                }
            })
        })
        .collect();
    events.extend(mapper.end(chasm_model::RunOutcome::Exited {
        status: Some(0),
        signal: None,
    }));
    events
}

#[test]
fn live_choices_permissions_forms_and_steering() {
    let events = replay(TURNS);
    assert_eq!(events, replay(TURNS));
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::ModelSwitched{model} if model=="test/second"))
    );
    assert!(events.iter().any(|e| matches!(e,Event::Models{models} if models[1].efforts==["low","high","default"] && models[0].efforts.is_empty())));
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Effort{effort:Some(level)} if level=="high"))
    );
    let modes: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Mode { mode } => Some(mode.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(modes, ["default", "plan", "default"]);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::RequestResolved {
            how: Resolution::Denied { .. },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(e,Event::ItemResult{result,..} if result.outcome==ToolOutcome::Error && result.preview.contains("declined"))));
    assert!(events.iter().any(|e| matches!(e,Event::RequestResolved{how:Resolution::Answered{answers,..},..} if answers==&["Blue"])));
    assert!(events.iter().any(|e| matches!(e,Event::ItemCompleted{item} if matches!(&item.body,ItemBody::UserMessage{text,..} if text=="Change to blue"))));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                Event::TurnEnded {
                    outcome: TurnOutcome::Interrupted {},
                    ..
                }
            ))
            .count(),
        2
    );
}

fn play(frames: &[Value]) -> Vec<Event> {
    replay(
        &frames
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn child_frames() -> Vec<Value> {
    include_str!("../fixtures/child.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn launch_receipt_before_creation_or_after_completion() {
    for index in [10, 29] {
        let mut frames = child_frames();
        let launch = frames.remove(12);
        frames.insert(index, launch);
        let events = play(&frames);
        let state = reduce(&events);
        assert!(state.live().tasks[0].item.is_some(), "receipt at {index}");
        assert_eq!(
            state.live().tasks[0].status,
            chasm_model::TaskStatus::Completed
        );
    }
}

#[test]
fn foreign_child_request_is_unsupported() {
    let mut frames = child_frames();
    frames[22]["msg"]["params"]["sessionId"] = json!("foreign");
    assert!(play(&frames).iter().any(|e| matches!(
        e,
        Event::RequestOpened {
            req: chasm_model::Request::Unsupported { .. },
            ..
        }
    )));
}

#[test]
fn another_sessions_load_keeps_live_child_completion() {
    let mut frames = child_frames();
    let load = json!({
        "jsonrpc": "2.0", "method": "session/load", "id": 999,
        "params": {"sessionId": "foreign"}
    });
    frames.insert(30, json!({"dir": "in", "t_ms": 2000, "msg": load}));
    let state = reduce(&play(&frames));
    assert_eq!(
        state.live().tasks[0].status,
        chasm_model::TaskStatus::Completed
    );
}

#[test]
fn consecutive_wake_messages_have_distinct_items() {
    let mut frames = child_frames();
    let mut wake = frames[32].clone();
    wake["msg"]["params"]["update"]["messageId"] = json!("next");
    frames.push(wake);
    let events = play(&frames);
    assert!(replies(&events, "Done.Done.").is_empty());
    assert_eq!(replies(&events, "Done.").len(), 4);
    let live = reduce(&events[..events.len() - 2]);
    assert!(matches!(live.live().turn, chasm_model::TurnState::Idle {}));
}

#[test]
fn repeated_status_and_telemetry_do_not_duplicate_events() {
    let repeat = |record: &str| {
        let mut frames = Vec::new();
        for line in record.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            let params = &frame["msg"]["params"];
            let update = &params["update"];
            if params["type"] == "status"
                || update["sessionUpdate"] == "compaction_update"
                || update["_meta"].get("opencode/retry").is_some()
                || update["sessionUpdate"] == "usage_update"
            {
                frames.push(line);
            }
            frames.push(line);
        }
        let counts = |events: Vec<Event>| {
            events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::TaskUpdated { .. }
                            | Event::ProviderRetry { .. }
                            | Event::Context { .. }
                            | Event::Compacting {}
                            | Event::Compacted { .. }
                            | Event::CompactFailed { .. }
                    )
                })
                .count()
        };
        assert_eq!(counts(replay(record)), counts(replay(&frames.join("\n"))));
    };
    repeat(EVENTS);
    repeat(TURNS);
}

#[test]
fn scoped_replay_and_optional_capabilities() {
    let mut client = json!({"elicitation":{"form":{}}});
    capabilities(&mut client);
    assert_eq!(client["session"]["compaction"], json!({}));
    assert_eq!(client["elicitation"]["form"], json!({}));
    assert_eq!(client["_meta"][live::CHILDREN], true);
    let mut frames: Vec<Value> = TURNS
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    let original = play(&frames);
    let child = frames
        .iter()
        .position(|f| f["msg"]["params"]["update"]["content"]["text"] == "Blue.")
        .unwrap();
    let mut foreign = frames[child].clone();
    foreign["msg"]["params"]["rootSessionId"] = json!("foreign");
    let mut repeated = frames[child].clone();
    repeated["msg"]["params"]["_meta"] = json!({"isReplay":true});
    let mut projected = frames[child].clone();
    projected["msg"]["method"] = json!("session/update");
    projected["msg"]["params"]["sessionId"] = frames[3]["msg"]["result"]["sessionId"].clone();
    frames.splice(child..child, [foreign, repeated, projected]);
    let count = |events: &[Event]| replies(events, "Blue.").len();
    assert_eq!(count(&original), 1);
    assert_eq!(count(&play(&frames)), 1);
    frames[1]["msg"]["result"]["agentCapabilities"]["_meta"] = json!({});
    let unsupported = play(&frames);
    assert_eq!(count(&unsupported), 0);
    assert!(
        !unsupported
            .iter()
            .any(|e| matches!(e, Event::TaskUpdated { .. }))
    );
}

#[test]
fn resume_and_fork_have_their_own_ready_sessions() {
    let events = replay(include_str!("../fixtures/restart.jsonl"));
    let ids: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Handshake {
                stage: chasm_model::Handshake::Ready { session },
            } => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::TurnStarted { .. }))
            .count(),
        2
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::TaskUpdated { .. }))
    );
}

#[test]
fn authentication_errors_explain_how_to_sign_in() {
    for (code, data) in [(-32000, None), (-32603, Some(json!({"status":401})))] {
        let error = RpcError {
            code,
            data,
            message: "Unauthorized".into(),
        };
        assert!(
            OpenCode::default()
                .error_message("session/prompt", &error)
                .contains("opencode auth login")
        );
    }
}

#[test]
fn tool_names_and_input_keys() {
    for (name, expected) in [
        ("read", ToolKind::Read),
        ("write", ToolKind::Write),
        ("edit", ToolKind::Edit),
        ("apply_patch", ToolKind::Edit),
        ("execute", ToolKind::Other),
    ] {
        let ItemBody::ToolCall { tool, input, .. } = OpenCode::default().tool(
            &json!({"name":name,"rawInput":{"filePath":"a","oldString":"x","newString":"y"}}),
        ) else {
            panic!()
        };
        assert_eq!(tool, expected);
        assert_eq!(
            input,
            json!({"file_path":"a","old_string":"x","new_string":"y"})
        );
    }
}

#[test]
fn checks_agent_version_and_capabilities() {
    let mut result =
        serde_json::from_str::<Value>(TURNS.lines().nth(1).unwrap()).unwrap()["msg"]["result"]
            .take();
    assert!(OpenCode::default().check_initialize(&result).is_ok());
    result["agentInfo"]["version"] = json!("1.9.9");
    assert!(OpenCode::default().check_initialize(&result).is_err());
    result["agentInfo"]["version"] = json!("2.invalid");
    assert!(OpenCode::default().check_initialize(&result).is_err());
    result["agentInfo"]["version"] = json!("2.6.4");
    result["_meta"]["steering"]["supported"] = json!(false);
    assert!(OpenCode::default().check_initialize(&result).is_err());
}

#[test]
fn repeated_questions_are_distinct_and_keep_their_field_ids() {
    let params = json!({"mode":"form","requestedSchema":{"properties":{
        "q0":{"type":"string","description":"Name"},
        "q1":{"type":"string","description":"Name"}
    }}});
    let questions = OpenCode::default().questions(&params).unwrap();
    assert_ne!(questions[0].question, questions[1].question);
    assert_eq!(questions[1].id.as_deref(), Some("q1"));
}

#[test]
fn multi_select_and_custom_answers_round_trip() {
    let params = json!({"mode":"form","requestedSchema":{"properties":{
        "q0":{"type":"array","description":"Colors","items":{"anyOf":[{"const":"Red"},{"const":"Blue"}]}},
        "q0_custom":{"type":"string"},
        "q1":{"type":"string","description":"Name"}
    }}});
    let questions = OpenCode::default().questions(&params).unwrap();
    let mut content = Map::new();
    answer(&mut content, &questions[0], &["Red".into()], Some("Azure")).unwrap();
    answer(&mut content, &questions[1], &[], Some("Sky")).unwrap();
    assert_eq!(
        json!(content),
        json!({"q0":["Red"],"q0_custom":"Azure","q1":"Sky"})
    );
    assert_eq!(
        OpenCode::default().answers(&questions, &Value::Object(content)),
        ["Red, Azure", "Sky"]
    );
}

#[test]
fn missed_steer_returns_to_the_queue_until_dispatched() {
    let mut mapper = chasm_acp::AcpMapper::new(RunSeq(1), OpenCode::default());
    let send = |mapper: &mut chasm_acp::AcpMapper<OpenCode>, bytes: &[u8]| {
        mapper.evidence(RunEvidence::In {
            req_id: 1,
            bytes,
            at_ms: 0,
        })
    };
    let receive = |mapper: &mut chasm_acp::AcpMapper<OpenCode>, line: &[u8]| {
        mapper.evidence(RunEvidence::Out {
            offset: 1,
            line,
            at_ms: 1,
        })
    };
    send(
        &mut mapper,
        br#"{"jsonrpc":"2.0","id":1,"method":"session/prompt","params":{}}"#,
    );
    send(&mut mapper,br#"{"jsonrpc":"2.0","id":2,"method":"_session/steering","params":{"_meta":{"chasm":{"action":"01MA7WXSBQ3XEYJ52GYPK22AGT"}},"sessionId":"ses_abc","prompt":[{"type":"text","text":"late"}]}}"#);
    receive(&mut mapper,br#"{"jsonrpc":"2.0","id":2,"result":{"outcome":"promptRequired","reason":"noRunningTurn"}}"#);
    assert!(mapper.pending_control().is_none());
    receive(
        &mut mapper,
        br#"{"jsonrpc":"2.0","id":1,"result":{"stopReason":"end_turn"}}"#,
    );
    assert_eq!(mapper.missed_steers().len(), 1);
    let bytes = br#"{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"_meta":{"chasm":{"action":"01MA7WXSBQ3XEYJ52GYPK22AGT"}},"sessionId":"ses_abc","prompt":[{"type":"text","text":"late"}]}}"#;
    assert!(send(&mut mapper,bytes).iter().any(|e|matches!(e,Event::ItemCompleted{item} if matches!(&item.body,ItemBody::UserMessage{text,..} if text=="late"))));
    assert!(mapper.missed_steers().is_empty());
}
