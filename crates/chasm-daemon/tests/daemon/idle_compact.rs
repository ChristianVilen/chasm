//! Idle compaction of large Claude chats shortly before their 1-hour prompt
//! cache expires (`agents.idle_compact`), tested against a real chasmd with a
//! fake clock and scripted `fake-claude` runs.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_client::{TopicHandle, View};
use chasm_model::{Attachment, BlobId, Harness, ItemBody, Notice, ScopeId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, DraftRev, SendMode, SessionStatus, Topic, WakeupCadence,
};
use rusqlite::Connection;
use support::app::App;
use support::live::Live;

const MINUTE: i64 = 60_000;
const SESSION_UUID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

fn system_init(cwd: &Path) -> String {
    serde_json::json!({
        "type": "system",
        "subtype": "init",
        "cwd": cwd,
        "session_id": SESSION_UUID,
        "tools": ["Bash"],
        "model": "claude-opus-5-5",
        "permissionMode": "default",
        "uuid": "0e7d9a51-3b6f-4c22-8f14-6a0b9d2c7e31",
    })
    .to_string()
}

fn assistant_usage(msg_id: &str, text: &str, tokens: u64, one_hour: bool) -> String {
    let (h1, m5) = if one_hour { (tokens, 0) } else { (0, tokens) };
    serde_json::json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "session_id": SESSION_UUID,
        "uuid": format!("a-{msg_id}"),
        "message": {
            "id": msg_id,
            "model": "claude-opus-5-5",
            "role": "assistant",
            "content": [{"type": "text", "text": text}],
            "usage": {
                "input_tokens": 0,
                "output_tokens": 10,
                "cache_creation_input_tokens": tokens,
                "cache_read_input_tokens": 0,
                "cache_creation": {
                    "ephemeral_1h_input_tokens": h1,
                    "ephemeral_5m_input_tokens": m5,
                }
            }
        }
    })
    .to_string()
}

fn turn_result(tokens: u64, one_hour: bool) -> String {
    let (h1, m5) = if one_hour { (tokens, 0) } else { (0, tokens) };
    serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "num_turns": 1,
        "terminal_reason": "completed",
        "session_id": SESSION_UUID,
        "total_cost_usd": 0.1,
        "usage": {
            "input_tokens": 0,
            "output_tokens": 10,
            "cache_creation_input_tokens": tokens,
            "cache_read_input_tokens": 0,
            "cache_creation": {
                "ephemeral_1h_input_tokens": h1,
                "ephemeral_5m_input_tokens": m5,
            }
        },
        "modelUsage": {
            "claude-opus-5-5": {"contextWindow": 1_000_000}
        }
    })
    .to_string()
}

fn user_replay(uuid: &str, text: &str) -> String {
    serde_json::json!({
        "type": "user",
        "isReplay": true,
        "uuid": uuid,
        "session_id": SESSION_UUID,
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": text},
    })
    .to_string()
}

fn compact_expect(uuid: &str) -> String {
    format!(
        ">>> {}",
        serde_json::json!({
            "type": "user",
            "session_id": "",
            "parent_tool_use_id": null,
            "uuid": uuid,
            "message": {"role": "user", "content": "/compact"},
        })
    )
}

fn compact_reply(uuid: &str, pre: u64, post: u64, pause: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        compact_expect(uuid),
        serde_json::json!({
            "type": "command_lifecycle",
            "command_uuid": uuid,
            "state": "started",
            "session_id": SESSION_UUID,
        })
        .to_string(),
        serde_json::json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
            "session_id": SESSION_UUID,
        })
        .to_string(),
    ];
    if let Some(gate) = pause {
        lines.push(format!("### await {gate}"));
    }
    lines.extend([
        serde_json::json!({
            "type": "system",
            "subtype": "status",
            "status": null,
            "compact_result": "success",
            "session_id": SESSION_UUID,
        })
        .to_string(),
        serde_json::json!({
            "type": "system",
            "subtype": "compact_boundary",
            "session_id": SESSION_UUID,
            "compact_metadata": {
                "trigger": "manual",
                "pre_tokens": pre,
                "post_tokens": post,
            }
        })
        .to_string(),
        user_replay(
            uuid,
            "<command-name>/compact</command-name><command-message>compact</command-message>",
        ),
        serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 0,
            "local_command": "compact",
            "user_message_uuid": uuid,
            "session_id": SESSION_UUID,
            "usage": {"input_tokens": 0, "output_tokens": 0},
        })
        .to_string(),
    ]);
    lines
}

/// One turn with `tokens` and 1h or 5m cache, then optional idle compaction
/// and follow-up lines.
fn script_turn(
    cwd: &Path,
    tokens: u64,
    one_hour: bool,
    extra_before_result: &[String],
    tail: &[String],
) -> String {
    let mut lines = vec![
        "### prompt U1".to_owned(),
        system_init(cwd),
        user_replay("U1", "hello"),
        assistant_usage("m1", "done", tokens, one_hour),
    ];
    lines.extend(extra_before_result.iter().cloned());
    lines.push(turn_result(tokens, one_hour));
    lines.extend(tail.iter().cloned());
    lines.join("\n") + "\n"
}

struct Rig {
    live: Live,
    app: App,
    index: TopicHandle,
    dir: PathBuf,
    ahead: i64,
}

impl Rig {
    fn start(scripts: &[String], config: &str) -> Self {
        let vars = [
            ("CHASM_TEST_SCHEDULE_MS", "50"),
            ("CHASM_TEST_WAKE_GRACE_MS", "150"),
        ];
        let refs: Vec<&str> = scripts.iter().map(String::as_str).collect();
        let mut live = Live::unstarted(&refs, &vars);
        live.os_vars.push((
            chasm_core::clock::TEST_SHIFT_ENV,
            live.env.home.path().join("shift").into_os_string(),
        ));
        live.env.write_config(config);
        let dir = fs::canonicalize(live.env.home.path()).unwrap().join("work");
        fs::create_dir_all(&dir).unwrap();
        live.start();
        let mut app = App::new(&live);
        let index = app.subscribe(Topic::Index {});
        app.wait("the index snapshot", |app| {
            app.store
                .get(index)
                .is_some_and(|t| !matches!(t.view, View::Empty))
        });
        Self {
            live,
            app,
            index,
            dir,
            ahead: 0,
        }
    }

    fn sleep(&mut self, ms: i64) {
        self.ahead += ms;
        let next = self.live.env.home.path().join("shift.next");
        fs::write(&next, self.ahead.to_string()).unwrap();
        fs::rename(next, self.live.env.home.path().join("shift")).unwrap();
        std::thread::sleep(chasm_core::clock::REREAD);
    }

    fn restart(&mut self) {
        self.live.kill9();
        self.app = App::new(&self.live);
        self.live.start();
        self.index = self.app.subscribe(Topic::Index {});
        let index = self.index;
        self.app.wait("the index snapshot after restart", |app| {
            app.store
                .get(index)
                .is_some_and(|t| !matches!(t.view, View::Empty))
        });
    }

    fn timeline(&mut self, session: SessionId) -> TopicHandle {
        self.app.subscribe(Topic::Timeline {
            session,
            scope: ScopeId::Main {},
            tail: 100,
        })
    }

    fn new_claude(&mut self) -> SessionId {
        match self.app.act(Action::NewSession {
            parent: None,
            harness: Harness::Claude,
            cwd: self.dir.to_str().unwrap().to_owned(),
            resume: None,
            fork: false,
            ask_approvals: false,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        }) {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => session,
            other => panic!("{other:?}\n{}", self.live.log()),
        }
    }

    fn send(&mut self, session: SessionId, text: &str, from: Option<SessionId>) {
        let res = self.app.act(Action::Send {
            session,
            text: text.into(),
            attachments: Vec::new(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from,
            no_report: false,
        });
        assert!(matches!(res, ActResult::Done { .. }), "{res:?}");
    }

    fn wait_idle(&mut self, session: SessionId) {
        let index = self.index;
        self.app.wait("session idle after turn", |app| {
            app.summary(index, session)
                .is_some_and(|s| matches!(s.status, SessionStatus::Idle {}) && s.completed)
        });
    }

    fn db(&self) -> Connection {
        Connection::open(self.live.env.paths.data_dir.join("chasm.sqlite")).unwrap()
    }

    fn idle_compact_rows(&self, session: SessionId) -> Vec<(String, Option<String>)> {
        let db = self.db();
        let mut stmt = db
            .prepare(
                "SELECT intent_id, retired_by FROM outbox \
                 WHERE session_id = ?1 AND intent_id GLOB 'compact:*:idle'",
            )
            .unwrap();
        stmt.query_map([session.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }
}

#[test]
fn off_by_default_live_reload_compacts_quietly_once_and_survives_restart() {
    let probe = Rig::start(&[], "agents:\n  idle_stop: 2h\n");
    let dir = probe.dir.clone();
    drop(probe);

    let mut tail = compact_reply("U2", 250_000, 15_000, None);
    tail.push("### hang".into());
    let s0 = script_turn(&dir, 250_000, true, &[], &tail);
    let s1 = script_turn(&dir, 50_000, true, &[], &["### hang".into()]);

    // Default config: `agents.idle_compact` is off.
    let mut rig = Rig::start(&[s0, s1], "agents:\n  idle_stop: 2h\n");
    let session = rig.new_claude();
    let timeline = rig.timeline(session);
    let live_topic = rig.app.subscribe(Topic::Live { session });

    rig.send(session, "hello", None);
    rig.wait_idle(session);
    assert!(matches!(
        rig.app.act(Action::MarkSeen {
            session,
            turn: None
        }),
        ActResult::Done { .. }
    ));
    let index = rig.index;
    rig.app.wait("marked seen", |app| {
        app.summary(index, session).is_some_and(|s| !s.unseen)
    });

    let before = rig.app.summary(index, session).unwrap();
    let raised_before = rig.app.raised.len();
    let notices_before = rig.app.notices.len();
    let checkpoints_before: Vec<(String, Option<String>)> = {
        let db = rig.db();
        let mut stmt = db
            .prepare("SELECT action_id, end_status FROM turn_checkpoints WHERE session_id = ?1")
            .unwrap();
        stmt.query_map([session.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };

    // 55 minutes pass while off: must NOT compact.
    rig.sleep(55 * MINUTE);
    std::thread::sleep(Duration::from_millis(350));
    assert!(
        rig.idle_compact_rows(session).is_empty(),
        "compacted while agents.idle_compact was off"
    );

    // Enable `agents.idle_compact` live in config.yaml while still inside the warm window.
    rig.live
        .env
        .write_config("agents:\n  idle_stop: 2h\n  idle_compact: true\n");

    rig.app.wait("idle compaction notice in timeline", |app| {
        app.rows(timeline).is_some_and(|rows| {
            rows.iter().any(|item| {
                matches!(
                    &item.body,
                    ItemBody::Notice {
                        notice: Notice::Compacted {
                            pre_tokens: Some(250_000),
                            post_tokens: Some(15_000),
                            idle: true,
                        },
                        ..
                    }
                )
            })
        })
    });
    rig.app.wait("context tokens updated after compact", |app| {
        app.live(live_topic)
            .and_then(|l| l.state.context.and_then(|c| c.tokens))
            == Some(15_000)
    });

    // Outbox row is recorded and retired as settled.
    let rows = rig.idle_compact_rows(session);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1.as_deref(), Some("settled"));

    // No UserMessage item was added for the internal `/compact`.
    let items = rig.app.rows(timeline).unwrap();
    let user_msgs: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }))
        .collect();
    assert_eq!(user_msgs.len(), 1, "unexpected extra user messages");

    // Quietness: unread, attention, status, sidebar timestamps, notifications,
    // and end-of-turn checkpoints are all untouched.
    let after = rig.app.summary(index, session).unwrap();
    assert!(!after.unseen);
    assert_eq!(after.status, SessionStatus::Idle {});
    assert_eq!(after.effective_attention, before.effective_attention);
    assert_eq!(after.last_activity_ms, before.last_activity_ms);
    assert_eq!(after.changed_ms, before.changed_ms);
    assert_eq!(after.completed, before.completed);
    assert_eq!(rig.app.raised.len(), raised_before);
    assert_eq!(rig.app.notices.len(), notices_before);
    let checkpoints_after: Vec<(String, Option<String>)> = {
        let db = rig.db();
        let mut stmt = db
            .prepare("SELECT action_id, end_status FROM turn_checkpoints WHERE session_id = ?1")
            .unwrap();
        stmt.query_map([session.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(checkpoints_after, checkpoints_before);

    // Restart chasmd and advance 1m (still inside 56m..59m): must never fire twice.
    rig.restart();
    rig.sleep(MINUTE);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(rig.idle_compact_rows(session).len(), 1);

    // A fresh Claude session launched while `agents.idle_compact: true` passes
    // `"idleCompaction":false` in `--settings` so Claude's built-in idle
    // compaction won't compete.
    let second = rig.new_claude();
    rig.send(second, "hello", None);
    rig.wait_idle(second);
    let rec: serde_json::Value =
        serde_json::from_slice(&fs::read(rig.live.fake.path().join("record-1")).unwrap()).unwrap();
    let args: Vec<&str> = rec["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let pos = args.iter().position(|a| *a == "--settings").unwrap();
    let settings: serde_json::Value = serde_json::from_str(args[pos + 1]).unwrap();
    assert_eq!(settings["idleCompaction"], serde_json::json!(false));
}

#[test]
fn skips_below_threshold_five_minute_cache_and_missed_warm_window() {
    let dir = Path::new("/tmp");
    let small = script_turn(dir, 200_000, true, &[], &["### hang".into()]);
    let five_min = script_turn(dir, 250_000, false, &[], &["### hang".into()]);
    let mut eligible_tail = compact_reply("U2", 250_000, 12_000, None);
    eligible_tail.push("### hang".into());
    let eligible = script_turn(dir, 250_000, true, &[], &eligible_tail);
    let missed = script_turn(dir, 250_000, true, &[], &["### hang".into()]);

    let mut rig = Rig::start(
        &[small, five_min, eligible, missed],
        "agents:\n  idle_stop: 2h\n  idle_compact: true\n",
    );
    let s_small = rig.new_claude();
    let s_five = rig.new_claude();
    let s_ok = rig.new_claude();
    let t_ok = rig.timeline(s_ok);

    for s in [s_small, s_five, s_ok] {
        rig.send(s, "hello", None);
        rig.wait_idle(s);
    }

    // 55 minutes: only `s_ok` (>200k + 1h cache) compacts.
    rig.sleep(55 * MINUTE);
    rig.app.wait("eligible session compacted", |app| {
        app.rows(t_ok).is_some_and(|rows| {
            rows.iter().any(|i| {
                matches!(
                    i.body,
                    ItemBody::Notice {
                        notice: Notice::Compacted { idle: true, .. },
                        ..
                    }
                )
            })
        })
    });
    assert!(rig.idle_compact_rows(s_small).is_empty());
    assert!(rig.idle_compact_rows(s_five).is_empty());
    assert_eq!(rig.idle_compact_rows(s_ok).len(), 1);

    // A new large 1h-cache session whose warm window is missed (clock jumps
    // straight past 59m, as after Mac sleep or daemon downtime) is skipped.
    let s_missed = rig.new_claude();
    rig.send(s_missed, "hello", None);
    rig.wait_idle(s_missed);
    rig.sleep(60 * MINUTE);
    std::thread::sleep(Duration::from_millis(350));
    assert!(rig.idle_compact_rows(s_missed).is_empty());
}

#[test]
fn vetoes_drafts_archive_wakeup_running_task_merged_worker_and_exited_process() {
    let dir = Path::new("/tmp");
    let mut ctrl_tail = compact_reply("U2", 250_000, 12_000, None);
    ctrl_tail.push("### hang".into());
    let s_ctrl_script = script_turn(dir, 250_000, true, &[], &ctrl_tail);
    let hang = script_turn(dir, 250_000, true, &[], &["### hang".into()]);
    let bg_task = serde_json::json!({
        "type": "system",
        "subtype": "task_started",
        "task_id": "bg-1",
        "task_type": "local_bash",
        "description": "watch",
        "is_backgrounded": true,
        "session_id": SESSION_UUID,
    })
    .to_string();
    let with_task = script_turn(dir, 250_000, true, &[bg_task], &["### hang".into()]);
    let exits = script_turn(dir, 250_000, true, &[], &["### exit 0".into()]);

    let mut rig = Rig::start(
        &[
            s_ctrl_script,
            hang.clone(), // text draft
            hang.clone(), // attachment/note draft
            hang.clone(), // archived
            hang.clone(), // wakeup before expiry
            with_task,    // background task running
            hang.clone(), // merged worker
            exits,        // exited process
        ],
        "agents:\n  idle_stop: 2h\n  idle_compact: true\n",
    );

    let s_ctrl = rig.new_claude();
    let s_text_draft = rig.new_claude();
    let s_note_draft = rig.new_claude();
    let s_archived = rig.new_claude();
    let s_wakeup = rig.new_claude();
    let s_task = rig.new_claude();
    let s_merged = rig.new_claude();
    let s_exited = rig.new_claude();

    let t_ctrl = rig.timeline(s_ctrl);
    let index = rig.index;

    for s in [
        s_ctrl,
        s_text_draft,
        s_note_draft,
        s_archived,
        s_wakeup,
        s_task,
        s_merged,
        s_exited,
    ] {
        rig.send(s, "hello", None);
        if s == s_exited {
            rig.app.wait("exited session ended", |app| {
                app.summary(index, s)
                    .is_some_and(|sum| matches!(sum.status, SessionStatus::Ended { .. }))
            });
        } else {
            rig.wait_idle(s);
        }
    }

    // Apply each veto before the 55m mark.
    assert!(matches!(
        rig.app.act(Action::SetDraft {
            session: s_text_draft,
            text: "half typed".into(),
            attachments: Vec::new(),
            base_rev: DraftRev(0),
        }),
        ActResult::Done { .. }
    ));
    let blob = chasm_core::attachments::store(&rig.live.env.paths, b"note").unwrap();
    let draft_res = rig.app.act(Action::SetDraft {
        session: s_note_draft,
        text: String::new(),
        attachments: vec![Attachment::Text {
            blob: blob.parse::<BlobId>().unwrap(),
            bytes: 4,
            lines: 1,
            terminal: None,
        }],
        base_rev: DraftRev(0),
    });
    assert!(matches!(draft_res, ActResult::Done { .. }), "{draft_res:?}");
    assert!(matches!(
        rig.app.act(Action::Archive {
            session: s_archived,
            force: false,
        }),
        ActResult::Done { .. }
    ));
    let wake_at = chasm_core::clock::now_ms() + rig.ahead + 57 * MINUTE;
    assert!(matches!(
        rig.app.act(Action::AddWakeup {
            session: s_wakeup,
            prompt: "check deploy".into(),
            name: None,
            cadence: WakeupCadence::At { at_ms: wake_at },
            expires_in_ms: None,
            max_runs: None,
            from: None,
        }),
        ActResult::Done { .. }
    ));
    // Mark `s_merged` as a worker whose worktree is already merged.
    rig.db()
        .execute(
            "INSERT INTO merged_worktrees (session_id, removal) VALUES (?1, 'rem-1')",
            [s_merged.to_string()],
        )
        .unwrap();

    // Advance 55m: control compacts, every vetoed session is skipped.
    rig.sleep(55 * MINUTE);
    rig.app.wait("control compacted", |app| {
        app.rows(t_ctrl).is_some_and(|rows| {
            rows.iter().any(|i| {
                matches!(
                    i.body,
                    ItemBody::Notice {
                        notice: Notice::Compacted { idle: true, .. },
                        ..
                    }
                )
            })
        })
    });
    assert_eq!(rig.idle_compact_rows(s_ctrl).len(), 1);
    for vetoed in [
        s_text_draft,
        s_note_draft,
        s_archived,
        s_wakeup,
        s_task,
        s_merged,
        s_exited,
    ] {
        assert!(
            rig.idle_compact_rows(vetoed).is_empty(),
            "vetoed session {vetoed} was unexpectedly compacted"
        );
    }
    // Exited session was not restarted.
    assert!(matches!(
        rig.app.summary(index, s_exited).unwrap().status,
        SessionStatus::Ended { .. }
    ));
}

#[test]
fn concurrent_user_prompt_waits_for_idle_compaction_without_loss_or_reordering() {
    let dir = Path::new("/tmp");
    let mut tail = compact_reply("U2", 250_000, 14_000, Some("$FAKE_CLAUDE_DIR/release"));
    tail.extend([
        "### prompt U3".into(),
        user_replay("U3", "after compact"),
        assistant_usage("m2", "got after compact", 16_000, true),
        turn_result(16_000, true),
        "### hang".into(),
    ]);
    let script = script_turn(dir, 250_000, true, &[], &tail);

    let mut rig = Rig::start(
        &[script],
        "agents:\n  idle_stop: 2h\n  idle_compact: true\n",
    );
    let session = rig.new_claude();
    let timeline = rig.timeline(session);

    rig.send(session, "hello", None);
    rig.wait_idle(session);

    // Advance 55m and wait until idle compaction is actively in flight.
    rig.sleep(55 * MINUTE);
    rig.app.wait("idle compaction started", |app| {
        app.rows(timeline).is_some_and(|rows| {
            rows.iter().any(|i| {
                matches!(
                    i.body,
                    ItemBody::Notice {
                        notice: Notice::Compacting { idle: true },
                        ..
                    }
                )
            })
        })
    });

    // User sends a prompt right while idle compaction is in progress.
    rig.send(session, "after compact", None);

    // Release compaction; the user prompt must run cleanly right after it.
    fs::write(rig.live.fake.path().join("release"), "").unwrap();

    rig.app
        .wait("user prompt completed after compaction", |app| {
            app.rows(timeline).is_some_and(|rows| {
                rows.iter().any(|i| {
                    matches!(
                        &i.body,
                        ItemBody::AssistantText { text, .. } if text == "got after compact"
                    )
                })
            })
        });

    let rows = rig.app.rows(timeline).unwrap();
    let compacted_pos = rows
        .iter()
        .position(|i| {
            matches!(
                i.body,
                ItemBody::Notice {
                    notice: Notice::Compacted { idle: true, .. },
                    ..
                }
            )
        })
        .unwrap();
    let prompt_pos = rows
        .iter()
        .position(|i| {
            matches!(
                &i.body,
                ItemBody::UserMessage { text, .. } if text == "after compact"
            )
        })
        .unwrap();
    assert!(
        compacted_pos < prompt_pos,
        "compaction should settle before the concurrent user prompt"
    );
}

#[test]
fn idle_compaction_does_not_report_to_coordinator_and_skips_rate_limited_run() {
    let dir = Path::new("/tmp");
    let coord_script = script_turn(dir, 50_000, true, &[], &["### hang".into()]);
    let mut worker_tail = compact_reply("U2", 250_000, 14_000, None);
    worker_tail.push("### hang".into());
    let worker_script = script_turn(dir, 250_000, true, &[], &worker_tail);
    // Rate-limited run: rejected until year 2100.
    let rate_limit = serde_json::json!({
        "type": "rate_limit_event",
        "rate_limit_info": {"status": "rejected", "resetsAt": 4_102_444_800i64},
        "session_id": SESSION_UUID,
    })
    .to_string();
    let limited_script = script_turn(dir, 250_000, true, &[rate_limit], &["### hang".into()]);

    let mut rig = Rig::start(
        &[coord_script, worker_script, limited_script],
        "agents:\n  idle_stop: 2h\n  idle_compact: true\n",
    );
    let coord = rig.new_claude();
    rig.send(coord, "hello", None);
    rig.wait_idle(coord);

    let worker = rig.new_claude();
    let t_worker = rig.timeline(worker);
    rig.send(worker, "hello", Some(coord));
    rig.wait_idle(worker);

    let limited = rig.new_claude();
    rig.send(limited, "hello", None);
    rig.wait_idle(limited);

    let reports_before: i64 = rig
        .db()
        .query_row(
            "SELECT COUNT(*) FROM reports WHERE session_id = ?1",
            [worker.to_string()],
            |r| r.get(0),
        )
        .unwrap();

    // Advance 55m: worker compacts quietly, rate-limited session is skipped.
    rig.sleep(55 * MINUTE);
    rig.app.wait("worker compacted quietly", |app| {
        app.rows(t_worker).is_some_and(|rows| {
            rows.iter().any(|i| {
                matches!(
                    i.body,
                    ItemBody::Notice {
                        notice: Notice::Compacted { idle: true, .. },
                        ..
                    }
                )
            })
        })
    });
    std::thread::sleep(Duration::from_millis(250));
    let reports_after: i64 = rig
        .db()
        .query_row(
            "SELECT COUNT(*) FROM reports WHERE session_id = ?1",
            [worker.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        reports_after, reports_before,
        "idle compaction must not generate a coordinator report"
    );
    assert!(rig.idle_compact_rows(limited).is_empty());
}
