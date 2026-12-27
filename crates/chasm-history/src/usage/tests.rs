use serde_json::json;

use super::*;

fn source(harness: Harness) -> Source {
    Source {
        harness,
        path: "/logs/x.jsonl".into(),
        compressed: false,
        native_id: Some("s1".into()),
    }
}

fn read(harness: Harness, lines: &[serde_json::Value]) -> (Vec<Call>, State) {
    let mut state = State::default();
    let calls = (lines.iter())
        .filter_map(|l| line(&source(harness), l.to_string().as_bytes(), &mut state))
        .collect();
    (calls, state)
}

/// A reply's parts are one call by its message, whichever session's log has
/// them; the error Claude writes itself is none.
#[test]
fn a_claude_message_is_one_call_with_its_hour_long_cache_writes() {
    let part = |session: &str, output: u64| {
        json!({
            "type": "assistant", "sessionId": session, "cwd": "/w/app",
            "timestamp": "2026-12-10T09:00:00.000Z", "requestId": "r1",
            "message": {"id": "m1", "model": "claude-opus-5-5", "role": "assistant", "usage": {
                "input_tokens": 3, "cache_read_input_tokens": 100,
                "cache_creation_input_tokens": 20, "output_tokens": output, "speed": "fast",
                "cache_creation": {"ephemeral_5m_input_tokens": 5, "ephemeral_1h_input_tokens": 15},
            }},
        })
    };
    let mut own = part("a", 7);
    own["message"]["model"] = "<synthetic>".into();
    let (calls, state) = read(
        Harness::Claude,
        &[
            json!({"type": "user", "message": {"content": "say \"assistant\" \"usage\""}}),
            part("a", 1),
            part("fork", 7),
            own,
        ],
    );
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].key, calls[1].key);
    assert_eq!(state.cwd.as_deref(), Some("/w/app"));
    assert!(calls[1].fast);
    assert_eq!(
        calls[1].tokens,
        Tokens {
            input: 3,
            cache_read: 100,
            cache_write: 20,
            cache_write_1h: 15,
            output: 7
        }
    );
}

/// Codex repeats a total, and a fork's log its source's; the input it gives
/// includes what was cached.
#[test]
fn a_codex_call_is_told_by_its_totals() {
    let count = |total: u64, last: u64| {
        let usage = |n: u64| {
            json!({"input_tokens": n, "cached_input_tokens": n / 2,
                "output_tokens": 10, "reasoning_output_tokens": 4, "total_tokens": n + 10})
        };
        json!({"timestamp": "2026-12-10T09:00:00.000Z", "type": "event_msg", "payload": {
            "type": "token_count",
            "info": {"total_token_usage": usage(total), "last_token_usage": usage(last)}}})
    };
    let tier = |tier: &str| {
        json!({"type": "event_msg", "payload": {"type": "thread_settings_applied",
            "thread_settings": {"service_tier": tier}}})
    };
    let (calls, state) = read(
        Harness::Codex,
        &[
            json!({"type": "session_meta", "payload": {
                "id": "s1", "cwd": "/w/app", "parent_thread_id": "lead"}}),
            json!({"type": "session_meta", "payload": {"id": "lead", "cwd": "/other"}}),
            json!({"type": "turn_context", "payload": {"model": "gpt-6.3"}}),
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
            count(100, 100),
            count(100, 100),
            count(300, 200),
            tier("priority"),
            count(400, 100),
            tier("default"),
            count(500, 100),
        ],
    );
    assert_eq!(state.parent.as_deref(), Some("lead"));
    assert_eq!(state.cwd.as_deref(), Some("/w/app"));
    let keys: Vec<i64> = calls.iter().map(|c| c.key).collect();
    assert_eq!(keys[0], keys[1]);
    assert_ne!(keys[1], keys[2]);
    assert_eq!(calls[2].model, "gpt-6.3");
    let t = calls[2].tokens;
    assert_eq!((t.input, t.cache_read, t.output), (100, 100, 10));
    let fast: Vec<bool> = calls.iter().map(|c| c.fast).collect();
    assert_eq!(fast, [false, false, false, true, false]);
}

#[test]
fn pi_and_antigravity_calls_carry_their_tokens() {
    let (calls, state) = read(
        Harness::Pi,
        &[
            json!({"type": "session", "id": "s1", "cwd": "/w/app"}),
            json!({"type": "message", "id": "e1", "timestamp": "2026-12-10T09:00:00.000Z",
                "message": {"role": "assistant", "provider": "anthropic", "model": "claude-x",
                    "usage": {"input": 1, "cacheRead": 2, "cacheWrite": 3, "output": 4,
                        "cost": {"total": 0.5}}}}),
        ],
    );
    assert_eq!(state.cwd.as_deref(), Some("/w/app"));
    assert_eq!(calls[0].model, "anthropic/claude-x");
    assert_eq!(calls[0].cost_usd, Some(0.5));
    assert_eq!(calls[0].tokens.cache_write, 3);

    let (calls, _) = read(
        Harness::Agy,
        &[
            json!({"step_index": 4, "source": "MODEL", "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-10T09:00:00Z", "model": "gemini-x",
            "input_tokens": "9", "cache_read_tokens": 5, "output_tokens": 2}),
        ],
    );
    assert_eq!(calls[0].model, "gemini-x");
    assert_eq!(calls[0].tokens.input, 9);
}

/// Subagents' logs count for the session whose directory they are in.
#[test]
fn claude_s_subagents_logs_are_found() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("projects/-w-app");
    let deep = project.join("s1/subagents/workflows/w1");
    std::fs::create_dir_all(&deep).unwrap();
    for path in [
        project.join("s1.jsonl"),
        project.join("s1/subagents/agent-1.jsonl"),
        deep.join("agent-2.jsonl"),
        project.join("s1/subagents/agent-1.meta.json"),
    ] {
        std::fs::write(path, "").unwrap();
    }
    let stores = Stores::new(vec![crate::Store::new(
        Harness::Claude,
        tmp.path().to_owned(),
        "p",
    )]);
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(crate::adapters::Claude {
        stores: stores.clone(),
    })];
    let found = logs(&adapters, &stores);
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|s| s.native_id.as_deref() == Some("s1")));
}
