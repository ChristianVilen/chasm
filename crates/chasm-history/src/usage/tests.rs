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
    assert_eq!(calls[1].fast, Some(true));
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
            json!({"type": "turn_context", "payload": {"model": "gpt-6.3", "turn_id": "t2"}}),
            count(100, 100),
            count(300, 200),
            tier("priority"),
            count(400, 100),
            tier("fast"),
            count(500, 100),
            tier("ultrafast"),
            count(600, 100),
            tier("default"),
            count(700, 100),
        ],
    );
    assert_eq!(state.parent.as_deref(), Some("lead"));
    assert_eq!(state.cwd.as_deref(), Some("/w/app"));
    let keys: Vec<i64> = calls.iter().map(|c| c.key).collect();
    assert_eq!(keys.len(), 6);
    assert_ne!(keys[0], keys[1]);
    assert_eq!(calls[1].model, "gpt-6.3");
    let t = calls[1].tokens;
    assert_eq!((t.input, t.cache_read, t.output), (100, 100, 10));
    let fast: Vec<Option<bool>> = calls.iter().map(|c| c.fast).collect();
    let (plain, faster) = (Some(false), Some(true));
    assert_eq!(fast, [plain, plain, faster, faster, None, plain]);
}

/// A fork's log has its source's calls under new times, with their turns.
#[test]
fn a_codex_fork_s_copied_calls_are_its_source_s_and_no_other_chat_s() {
    let calls = |id: &str, turn: Option<&str>, second: u32| {
        let usage = json!({"input_tokens": 100, "output_tokens": 10});
        let mut state = State::default();
        let source = Source {
            native_id: Some(id.into()),
            ..source(Harness::Codex)
        };
        let mut lines = vec![json!({"type": "session_meta", "payload": {"id": id}})];
        lines.extend(turn.map(|turn| {
            json!({"type": "turn_context", "payload": {"model": "gpt-6.3", "turn_id": turn}})
        }));
        lines.push(json!({
            "timestamp": format!("2026-12-10T09:00:{second:02}.000Z"), "type": "event_msg",
            "payload": {"type": "token_count",
                "info": {"total_token_usage": usage, "last_token_usage": usage}}}));
        (lines.iter())
            .find_map(|l| line(&source, l.to_string().as_bytes(), &mut state))
            .unwrap()
    };
    let original = calls("s1", Some("t1"), 1);
    let copy = calls("fork", Some("t1"), 30);
    assert_eq!(original.key, copy.key);
    assert_ne!(original.at_ms, copy.at_ms);
    assert_ne!(original.key, calls("s2", Some("t2"), 1).key);
    assert_ne!(calls("s1", None, 1).key, calls("s2", None, 1).key);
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

#[test]
fn pi_s_summaries_tools_and_usage_entries_count() {
    let usage = |input: u64, cost: f64| json!({"input": input, "cost": {"total": cost}});
    let entry = |kind: &str, id: &str, with: serde_json::Value| {
        let mut entry = json!({"type": kind, "id": id, "timestamp": "2026-12-10T09:00:00.000Z"});
        entry
            .as_object_mut()
            .unwrap()
            .extend(with.as_object().unwrap().clone());
        entry
    };
    let (calls, _) = read(
        Harness::Pi,
        &[
            entry(
                "compaction",
                "e1",
                json!({"summary": "s", "usage": usage(1, 0.1)}),
            ),
            entry(
                "branch_summary",
                "e2",
                json!({"summary": "s", "usage": usage(2, 0.2)}),
            ),
            entry(
                "message",
                "e3",
                json!({"message": {
                "role": "toolResult", "toolName": "t", "usage": usage(3, 0.3)}}),
            ),
            entry(
                "usage",
                "e4",
                json!({"kind": "cache_warm", "provider": "openai",
                "model": "m", "usage": usage(4, 0.4)}),
            ),
            entry(
                "message",
                "e5",
                json!({"message": {"role": "assistant", "provider": "local",
                "model": "m", "usage": usage(5, 0.)}}),
            ),
            entry("custom", "e6", json!({"data": {}, "usage": usage(6, 0.6)})),
            entry("compaction", "e7", json!({"summary": "by an extension"})),
        ],
    );
    let got: Vec<_> = (calls.iter())
        .map(|c| (c.tokens.input, c.model.as_str(), c.cost_usd))
        .collect();
    assert_eq!(
        got,
        [
            (1, "", Some(0.1)),
            (2, "", Some(0.2)),
            (3, "", Some(0.3)),
            (4, "openai/m", Some(0.4)),
            // Pi didn't know its price.
            (5, "local/m", None),
        ]
    );
}

#[test]
fn an_opencode_fork_s_copied_messages_are_its_source_s() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("opencode.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, fork_session_id TEXT, \
           time_created INTEGER);
         CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER, \
           time_created INTEGER, data TEXT);
         INSERT INTO session_v2 VALUES
           ('a', NULL, '/w', NULL, 0), ('b', NULL, '/w', 'a', 100), ('c', NULL, '/w', 'b', 200);",
    )
    .unwrap();
    let add = |id: &str, session: &str, kind: &str, seq: i64, at: i64, input: u64| {
        let data = json!({"tokens": {"input": input}, "cost": 0,
            "model": {"id": "m", "providerID": "openai"}});
        db.execute(
            "INSERT INTO session_message VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![id, session, kind, seq, at, data.to_string()],
        )
        .unwrap();
    };
    add("a1", "a", "assistant", 1, 10, 1);
    add("a2", "a", "compaction", 2, 20, 2);
    add("a3", "a", "user", 3, 30, 1000);
    // After the fork, at a place the fork has too.
    add("a4", "a", "assistant", 4, 110, 4);
    add("b1", "b", "assistant", 1, 10, 1);
    add("b2", "b", "compaction", 2, 20, 2);
    add("b4", "b", "assistant", 4, 120, 40);
    add("c1", "c", "assistant", 1, 10, 1);
    add("c4", "c", "assistant", 4, 120, 40);
    let read = || {
        let mut out = Vec::new();
        opencode(&path, 0, &mut |session, call| {
            out.push((session.native_id.clone(), call.key, call.tokens.input));
        })
        .unwrap();
        out.sort();
        out.dedup();
        out
    };
    let all = read();
    let got: Vec<_> = all.iter().map(|(id, _, n)| (id.as_str(), *n)).collect();
    let mut sorted = got.clone();
    sorted.sort();
    assert_eq!(sorted, [("a", 1), ("a", 2), ("a", 4), ("b", 40)]);
    // Copies keep their keys once the source is gone.
    db.execute_batch("DELETE FROM session_v2 WHERE id = 'a'; DELETE FROM session_message WHERE session_id = 'a';")
        .unwrap();
    let left = read();
    let key = |of: &[(String, i64, u64)], n: u64| of.iter().find(|c| c.2 == n).unwrap().1;
    for n in [1, 2, 40] {
        assert_eq!(key(&left, n), key(&all, n));
    }
}

#[test]
fn antigravity_s_subagents_are_found_by_what_their_parents_keep() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = crate::agy::subagents_dir(tmp.path(), "lead");
    std::fs::create_dir_all(dir.join("child-2")).unwrap();
    std::fs::write(dir.join("child-1.json"), "{}").unwrap();
    std::fs::create_dir_all(crate::agy::brain(tmp.path(), "child-1")).unwrap();
    let parents = agy_parents(tmp.path());
    assert_eq!(parents, HashMap::from([("child-1".into(), "lead".into())]));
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
