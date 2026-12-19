use super::*;
use chasm_model::{
    CanonicalEvent as Event, Resolution, RunEvidence, RunMapper, RunSeq, ToolOutcome, TurnOutcome,
};
use serde_json::json;

const TURNS: &str = include_str!("../fixtures/turns.jsonl");

fn replay(record: &str) -> Vec<Event> {
    let mut mapper = chasm_acp::AcpMapper::new(RunSeq(1), OpenCode);
    record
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
        .collect()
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
        3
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
            OpenCode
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
        let ItemBody::ToolCall { tool, input, .. } = OpenCode.tool(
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
    assert!(OpenCode.check_initialize(&result).is_ok());
    result["agentInfo"]["version"] = json!("1.9.9");
    assert!(OpenCode.check_initialize(&result).is_err());
    result["agentInfo"]["version"] = json!("2.invalid");
    assert!(OpenCode.check_initialize(&result).is_err());
    result["agentInfo"]["version"] = json!("2.6.4");
    result["_meta"]["steering"]["supported"] = json!(false);
    assert!(OpenCode.check_initialize(&result).is_err());
}

#[test]
fn repeated_questions_are_distinct_and_keep_their_field_ids() {
    let params = json!({"mode":"form","requestedSchema":{"properties":{
        "q0":{"type":"string","description":"Name"},
        "q1":{"type":"string","description":"Name"}
    }}});
    let questions = OpenCode.questions(&params).unwrap();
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
    let questions = OpenCode.questions(&params).unwrap();
    let mut content = Map::new();
    answer(&mut content, &questions[0], &["Red".into()], Some("Azure")).unwrap();
    answer(&mut content, &questions[1], &[], Some("Sky")).unwrap();
    assert_eq!(
        json!(content),
        json!({"q0":["Red"],"q0_custom":"Azure","q1":"Sky"})
    );
    assert_eq!(
        OpenCode.answers(&questions, &Value::Object(content)),
        ["Red, Azure", "Sky"]
    );
}

#[test]
fn missed_steer_returns_to_the_queue_until_dispatched() {
    let mut mapper = chasm_acp::AcpMapper::new(RunSeq(1), OpenCode);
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
