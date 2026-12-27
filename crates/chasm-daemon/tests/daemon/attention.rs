//! A session's effective attention in the Index, from real fake-claude
//! runs: the same after a restart and after the cache is lost, read from
//! the Index alone. And its attention edges, each after its row, none for
//! what a restart or a rebuilt cache finds.

use crate::support;

use std::fs;
use std::time::Instant;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{Event, View};
use chasm_fake::claude;
use chasm_model::{Harness, RequestId, RunSeq, SessionId, TurnId};
use chasm_protocol::{
    Action, AttentionRank, AttentionReason, DraftRev, EffectiveAttention, Key, Row, SessionStatus,
    SessionSummary, Topic,
};
use support::app::App;
use support::live::Live;

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const INIT_OK: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[]}}}"#;
const SYSTEM: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp/project","session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","tools":["Bash"],"model":"claude-haiku-5-5","permissionMode":"default","uuid":"0e7d9a51-3b6f-4c22-8f14-6a0b9d2c7e31"}"#;
/// When the scripted rate limit resets: 2100-01-01, in seconds.
const RESETS_AT: i64 = 4_102_444_800;

fn user(n: u32, text: &str) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-00000000000{n}","message":{{"role":"user","content":"{text}"}}}}"#
    )
}

fn echo(n: u32, text: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":"{text}"}},"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-00000000000{n}","isReplay":true}}"#
    )
}

fn result(fields: &str) -> String {
    format!(
        r#"{{"type":"result",{fields},"num_turns":1,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"}}"#
    )
}

fn rate_limit(status: &str) -> String {
    format!(
        r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"{status}","resetsAt":{RESETS_AT}}},"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"}}"#
    )
}

/// Turns that complete, are interrupted, fail behind a rate limit, and
/// stop at an approval that stays open.
fn outcomes_script() -> String {
    let success = result(
        r#""subtype":"success","is_error":false,"result":"done","terminal_reason":"completed""#,
    );
    let aborted = result(
        r#""subtype":"error_during_execution","is_error":false,"result":"","terminal_reason":"aborted_streaming""#,
    );
    let failed = result(
        r#""subtype":"success","is_error":true,"result":"API Error: rate limited","terminal_reason":"completed""#,
    );
    let tool = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_a1","name":"Bash","input":{"command":"ls"}}]},"parent_tool_use_id":null,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","uuid":"msg_a1-u"}"#;
    let request = r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_a1"}}"#;
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {}", user(1, "one")),
        SYSTEM.to_owned(),
        echo(1, "one"),
        success,
        format!(">>> {}", user(2, "two")),
        echo(2, "two"),
        aborted,
        format!(">>> {}", user(3, "three")),
        echo(3, "three"),
        rate_limit("rejected"),
        rate_limit("rejected"),
        failed,
        format!(">>> {}", user(4, "four")),
        echo(4, "four"),
        rate_limit("allowed"),
        tool.to_owned(),
        request.to_owned(),
        "### hang".to_owned(),
    ]
    .join("\n")
        + "\n"
}

/// A run that completes a turn, then dies during the next.
fn crash_script() -> String {
    let success = result(
        r#""subtype":"success","is_error":false,"result":"done","terminal_reason":"completed""#,
    );
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {}", user(1, "one")),
        SYSTEM.to_owned(),
        echo(1, "one"),
        success,
        format!(">>> {}", user(2, "two")),
        echo(2, "two"),
        "### kill".to_owned(),
    ]
    .join("\n")
        + "\n"
}

/// A client with the Index topic's snapshot, welcomed, so it hears every
/// edge from then on.
fn index(live: &Live) -> (App, chasm_client::TopicHandle) {
    let mut app = App::new(live);
    let handle = app.subscribe(Topic::Index {});
    app.wait("the index snapshot", |app| {
        app.store
            .get(handle)
            .is_some_and(|t| !matches!(t.view, View::Empty))
    });
    (app, handle)
}

/// Waits for the session's row to satisfy `cond` and returns it.
fn row(
    app: &mut App,
    handle: chasm_client::TopicHandle,
    session: SessionId,
    what: &str,
    cond: impl Fn(&SessionSummary) -> bool,
) -> SessionSummary {
    app.wait(what, |app| {
        app.summary(handle, session).is_some_and(|s| cond(&s))
    });
    app.summary(handle, session).unwrap()
}

fn reason(row: &SessionSummary) -> Option<&AttentionReason> {
    row.effective_attention.as_ref().map(|a| &a.reason)
}

#[test]
fn the_index_shows_each_cause_live_after_restart_and_without_a_cache() {
    let mut live = Live::new(&[&outcomes_script(), &crash_script()]);
    let (a, _) = live.new_session();
    let sa: SessionId = a.parse().unwrap();
    let (mut app, handle) = index(&live);

    // Success: finished, unread until seen.
    live.sent(&a, INIT);
    live.sent(&a, &user(1, "one"));
    let done = row(&mut app, handle, sa, "a completed turn", |s| {
        reason(s) == Some(&AttentionReason::TurnCompleted {})
    });
    let done = done.effective_attention.unwrap();
    assert_eq!(done.rank, AttentionRank::FinishedUnread);
    assert!(
        done.cause_id.starts_with(&format!("turn:{sa}:")),
        "{done:?}"
    );
    let turn = live.live_state(&a).last_turn.unwrap();
    app.act(Action::MarkSeen {
        session: sa,
        turn: Some(turn),
    });
    row(&mut app, handle, sa, "the completion seen", |s| {
        s.effective_attention.is_none()
    });

    // An ordinary interruption draws no attention, old or new.
    live.sent(&a, &user(2, "two"));
    row(&mut app, handle, sa, "the interrupted turn", |s| {
        s.status == (SessionStatus::Idle {}) && s.effective_attention.is_none()
    });

    // A rejection of known reset is waited out: neither it nor the failed
    // turn it caused asks anything of the user. The turn before this one
    // was interrupted, and chasm continues this one.
    live.sent(&a, &user(3, "three"));
    let limited = row(&mut app, handle, sa, "the rate limit", |s| {
        s.status == (SessionStatus::Idle {}) && s.usage_limit.is_some() && s.last_turn_failed
    });
    assert_eq!(limited.effective_attention, None);
    assert_eq!(
        limited.usage_limit,
        Some(chasm_protocol::UsageLimit {
            resets_at_ms: RESETS_AT * 1000,
            continues: true,
        })
    );

    // Allowed again, the turn stops at an approval.
    live.sent(&a, &user(4, "four"));
    let blocked = row(&mut app, handle, sa, "the approval", |s| {
        matches!(reason(s), Some(AttentionReason::Approval { .. }))
    });
    let approval = blocked.effective_attention.clone().unwrap();
    assert_eq!(approval.rank, AttentionRank::NeedsYou);

    // A draft and later activity leave the cause and its time alone.
    app.act(Action::SetDraft {
        attachments: Vec::new(),
        session: sa,
        text: "later".into(),
        base_rev: DraftRev(0),
    });
    let drafted = row(&mut app, handle, sa, "the draft", |s| {
        s.draft_preview.is_some()
    });
    assert_eq!(drafted.effective_attention.as_ref(), Some(&approval));

    // Another session completes a turn, then its run dies mid-turn. It
    // starts once the first runs: fake-claude plays the scripts in the
    // order their processes start.
    let (b, _) = live.new_session();
    let sb: SessionId = b.parse().unwrap();
    live.sent(&b, INIT);
    live.sent(&b, &user(1, "one"));
    row(&mut app, handle, sb, "b's completed turn", |s| {
        reason(s) == Some(&AttentionReason::TurnCompleted {})
    });
    live.sent(&b, &user(2, "two"));
    let lost = row(&mut app, handle, sb, "b's lost run", |s| {
        reason(s) == Some(&AttentionReason::RunLost { interrupt: None })
    })
    .effective_attention
    .unwrap();
    assert_eq!(lost.cause_id, format!("run:{sb}:1:lost"));
    drop(app);

    let expected: [(SessionId, &EffectiveAttention); 2] = [(sa, &approval), (sb, &lost)];
    let check = |live: &Live, when: &str| {
        let (mut app, handle) = index(live);
        for (session, attention) in expected {
            row(&mut app, handle, session, when, |s| {
                s.effective_attention.as_ref() == Some(attention)
            });
        }
    };

    live.kill9();
    live.start();
    check(&live, "the same causes after a restart");

    live.kill9();
    lose_cache(&live);
    live.start();
    check(&live, "the same causes without a cache");
}

/// A run that reports the plan's five-hour window `used` (a fraction) used
/// after its first turn, then waits.
fn usage_script(used: f64) -> String {
    let success = result(
        r#""subtype":"success","is_error":false,"result":"done","terminal_reason":"completed""#,
    );
    let usage = format!(
        r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","unifiedWindows":{{"five_hour":{{"utilization":{used},"resetsAt":{RESETS_AT}}}}}}},"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"}}"#
    );
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {}", user(1, "one")),
        SYSTEM.to_owned(),
        echo(1, "one"),
        usage,
        success,
        "### hang".to_owned(),
    ]
    .join("\n")
        + "\n"
}

/// The Index's plan usage for Claude, as a whole percentage.
fn claude_usage(app: &App, handle: chasm_client::TopicHandle) -> Option<u16> {
    harness_usage(app, handle, Harness::Claude)
}

/// The Index's plan usage for `harness`, as a whole percentage.
fn harness_usage(app: &App, handle: chasm_client::TopicHandle, harness: Harness) -> Option<u16> {
    let View::Index(rows) = &app.store.get(handle)?.view else {
        return None;
    };
    let Some(Row::Daemon(daemon)) = rows.get(&Key::Daemon {}) else {
        return None;
    };
    let usage = daemon.usage.iter().find(|u| u.harness == harness)?;
    Some(usage.usage.windows.first()?.used_pct)
}

#[test]
fn the_index_shows_the_newest_plan_usage_any_session_reported() {
    let mut live = Live::new(&[&usage_script(0.4), &usage_script(0.25)]);
    let (mut app, handle) = index(&live);
    assert_eq!(claude_usage(&app, handle), None);

    let (a, _) = live.new_session();
    live.sent(&a, INIT);
    live.sent(&a, &user(1, "one"));
    app.wait("a's usage", |app| claude_usage(app, handle) == Some(40));

    // A later report wins, though it is lower: the window may have reset.
    let (b, _) = live.new_session();
    live.sent(&b, INIT);
    live.sent(&b, &user(1, "one"));
    app.wait("b's usage", |app| claude_usage(app, handle) == Some(25));
    drop(app);

    live.kill9();
    lose_cache(&live);
    live.start();
    let (mut app, handle) = index(&live);
    app.wait("the same usage without a cache", |app| {
        claude_usage(app, handle) == Some(25)
    });
}

/// The Index shows the active profile's usage, not the newest of every
/// profile's: a switch shows the other's, and a restart the active one's
/// again before any run reports.
#[test]
fn the_index_shows_the_active_profiles_plan_usage_after_a_switch_and_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let config = format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  \
         work:\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n  \
         personal:\n    default: true\n    roots: ['{b}/code']\n    claude_dir: '{b}/.claude-personal'\n",
        b = base.display()
    );
    for dir in [".claude-work", ".claude-personal", "work/a", "code/b"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    let mut live = Live::with_config(&[&usage_script(0.4), &usage_script(0.25)], &[], &config);
    let start = |live: &Live, dir: &str| {
        let Response::SessionStarted { session_id, .. } = live.ctl(Ctl::SessionNew {
            cwd: base.join(dir),
            harness: Harness::Claude,
            ask_approvals: false,
        }) else {
            panic!("no session\n{}", live.log());
        };
        live.sent(&session_id, INIT);
        live.sent(&session_id, &user(1, "one"));
    };
    let (mut app, handle) = index(&live);

    // Personal is active: its session's report shows, and a later report
    // of work's does not replace it.
    start(&live, "code/b");
    app.wait("personal's usage", |app| {
        claude_usage(app, handle) == Some(40)
    });
    start(&live, "work/a");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(claude_usage(&app, handle), Some(40));

    let activate = |profile: &str| Action::SetActiveProfile {
        profile: profile.into(),
    };
    app.act(activate("work"));
    app.wait("work's usage", |app| claude_usage(app, handle) == Some(25));
    app.act(activate("personal"));
    app.wait("personal's usage again", |app| {
        claude_usage(app, handle) == Some(40)
    });
    drop(app);

    // Neither profile's usage is lost to a restart, whichever is active.
    for (profile, used) in [("personal", 40), ("work", 25)] {
        let mut app = App::new(&live);
        app.act(activate(profile));
        drop(app);
        live.kill9();
        lose_cache(&live);
        live.start();
        let (mut app, handle) = index(&live);
        app.wait("the active profile's usage after a restart", |app| {
            claude_usage(app, handle) == Some(used)
        });
    }
}

/// Deletes the stopped chasmd's cache, so it rebuilds it from the runs.
fn lose_cache(live: &Live) {
    let dir = &live.env.paths.data_dir;
    fs::remove_file(dir.join("cache.sqlite")).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(dir.join(format!("cache.sqlite{suffix}")));
    }
}

/// A run whose first turn plays `after` once prompted.
fn one_turn(after: &[String]) -> String {
    let mut lines = vec![
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {}", user(1, "one")),
        SYSTEM.to_owned(),
        echo(1, "one"),
    ];
    lines.extend(after.iter().cloned());
    lines.join("\n") + "\n"
}

#[test]
fn seeing_a_failed_turn_clears_attention_but_keeps_the_failure_across_restart() {
    let failed = result(
        r#""subtype":"success","is_error":true,"result":"API Error: overloaded","terminal_reason":"completed""#,
    );
    let mut live = Live::new(&[&one_turn(&[failed, "### exit 0".into()])]);
    let (a, _) = live.new_session();
    let session = a.parse().unwrap();
    let (mut app, handle) = index(&live);
    live.sent(&a, INIT);
    live.sent(&a, &user(1, "one"));
    row(&mut app, handle, session, "unseen turn failure", |s| {
        matches!(s.status, SessionStatus::Ended { .. })
            && matches!(reason(s), Some(AttentionReason::TurnFailed { .. }))
            && s.unseen
    });
    app.act(Action::MarkSeen {
        session,
        turn: live.live_state(&a).last_turn,
    });
    let seen =
        |s: &SessionSummary| s.last_turn_failed && !s.unseen && s.effective_attention.is_none();
    row(&mut app, handle, session, "seen failure", seen);
    drop(app);
    live.kill9();
    live.start();
    let (mut app, handle) = index(&live);
    row(
        &mut app,
        handle,
        session,
        "seen failure after restart",
        seen,
    );
}

#[test]
fn each_parked_cause_is_the_same_after_restart_and_without_a_cache() {
    let success = result(
        r#""subtype":"success","is_error":false,"result":"done","terminal_reason":"completed""#,
    );
    let aborted = result(
        r#""subtype":"error_during_execution","is_error":false,"result":"","terminal_reason":"aborted_streaming""#,
    );
    let failed = result(
        r#""subtype":"success","is_error":true,"result":"API Error: overloaded","terminal_reason":"completed""#,
    );
    let tool = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_a1","name":"Bash","input":{"command":"ls"}}]},"parent_tool_use_id":null,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","uuid":"msg_a1-u"}"#.to_owned();
    let request = r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_a1"}}"#.to_owned();
    let hang = "### hang".to_owned();
    // Each session's run, with the reason its row should end up showing.
    let cases: Vec<(String, Option<AttentionReason>)> = vec![
        (
            one_turn(&[success.clone(), hang.clone()]),
            Some(AttentionReason::TurnCompleted {}),
        ),
        (one_turn(&[aborted, hang.clone()]), None),
        (
            one_turn(&[failed, hang.clone()]),
            Some(AttentionReason::TurnFailed {
                message: "API Error: overloaded".into(),
            }),
        ),
        (
            one_turn(&[rate_limit("rejected"), success.clone(), hang.clone()]),
            Some(AttentionReason::TurnCompleted {}),
        ),
        (
            one_turn(&[tool, request, hang]),
            Some(AttentionReason::Approval {
                tool: "Bash".into(),
            }),
        ),
        // Ended runs, which the cache rebuild reaches only by catching up.
        (
            one_turn(&[success, "### exit 0".to_owned()]),
            Some(AttentionReason::TurnCompleted {}),
        ),
        (
            crash_script(),
            Some(AttentionReason::RunLost { interrupt: None }),
        ),
    ];
    let scripts: Vec<&str> = cases.iter().map(|(s, _)| s.as_str()).collect();
    let mut live = Live::new(&scripts);
    let (mut app, handle) = index(&live);
    let mut expected = Vec::new();
    // One at a time: fake-claude plays the scripts in the order their
    // processes start.
    for (script, reason_wanted) in &cases {
        let (session, _) = live.new_session();
        let session = &session;
        let id: SessionId = session.parse().unwrap();
        for line in script.lines().filter_map(|l| l.strip_prefix(">>> ")) {
            live.sent(session, line);
        }
        // Its first turn started, and the row shows what it left.
        let got = row(&mut app, handle, id, &format!("{reason_wanted:?}"), |s| {
            s.unseen
                && !matches!(s.status, SessionStatus::Working {} | SessionStatus::New {})
                && reason(s) == reason_wanted.as_ref()
        });
        expected.push((id, got.effective_attention));
    }
    drop(app);

    let check = |live: &Live, when: &str| {
        let (mut app, handle) = index(live);
        for (id, attention) in &expected {
            row(&mut app, handle, *id, when, |s| {
                s.unseen && &s.effective_attention == attention
            });
        }
    };
    live.kill9();
    live.start();
    check(&live, "the same causes after a restart");
    live.kill9();
    lose_cache(&live);
    live.start();
    check(&live, "the same causes without a cache");
}

/// An attention edge as the test compares it.
#[derive(Clone, Debug, PartialEq)]
enum Edge {
    Raised(String),
    Cleared(String),
}

/// Acts without waiting, so [`edges`] sees what the action causes.
fn send(app: &App, action: Action) {
    app.client
        .act_with_id(chasm_client::new_action_id(), action);
}

/// Applies events until `want` edges arrived, checking that each raised
/// cause's row came first, and returns every edge seen.
#[track_caller]
fn edges(app: &mut App, handle: chasm_client::TopicHandle, want: usize) -> Vec<Edge> {
    let deadline = Instant::now() + support::TIMEOUT;
    let mut seen = Vec::new();
    while seen.len() < want {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = app.events.recv_timeout(left) else {
            panic!("timed out waiting for {want} edges, got {seen:?}");
        };
        let _ = app.store.apply(event.clone());
        match event {
            Event::Attention {
                cause_id,
                session,
                reason,
                ..
            } => {
                // Each cause here is its session's most pressing.
                let row = app.summary(handle, session).expect("the row first");
                let shown = row.effective_attention.expect("a cause shown");
                assert_eq!(shown.cause_id, cause_id, "the row shows the cause first");
                assert_eq!(Some(shown.reason), reason);
                seen.push(Edge::Raised(cause_id));
            }
            Event::AttentionCleared {
                cause_id, session, ..
            } => {
                let row = app.summary(handle, session).expect("the row first");
                let shown = row.effective_attention.map(|a| a.cause_id);
                assert_ne!(shown, Some(cause_id.clone()), "the row shows it gone");
                seen.push(Edge::Cleared(cause_id));
            }
            _ => {}
        }
    }
    seen
}

#[test]
fn edges_follow_rows_and_stay_silent_for_what_a_restart_finds() {
    let approval = fs::read_to_string(claude::dir("approval-pending").join("script-0"))
        .unwrap()
        .replace("### eof", "### hang");
    let tool = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_a1","name":"Bash","input":{"command":"ls"}}]},"parent_tool_use_id":null,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","uuid":"msg_a1-u"}"#.to_owned();
    let request = r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_a1"}}"#.to_owned();
    let success = result(
        r#""subtype":"success","is_error":false,"result":"done","terminal_reason":"completed""#,
    );
    let hang = "### hang".to_owned();
    let allow = r#"{"type":"control_response","response":{"subtype":"success","request_id":"perm-1","response":{"behavior":"allow","updatedInput":{"command":"ls"}}}}"#;
    let blocked = one_turn(&[
        tool,
        request,
        format!(">>> {allow}"),
        allow.to_owned(),
        success.clone(),
        hang.clone(),
    ]);
    let completes = one_turn(&[success, hang]);
    let mut live = Live::new(&[&approval, &blocked, &completes, &completes]);
    let start = |live: &Live, script: &str| -> SessionId {
        let (session, _) = live.new_session();
        for line in script.lines().filter_map(|l| l.strip_prefix(">>> ")) {
            if !line.contains("control_response") {
                live.sent(&session, line);
            }
        }
        session.parse().unwrap()
    };
    let req = |s: SessionId| format!("req:{s}:1:perm-1");
    let turn = |s: SessionId| format!("turn:{s}:1:1");
    let first = TurnId {
        run: RunSeq(1),
        n: 1,
    };
    let (mut app, handle) = index(&live);

    // A new blocker raises once; approving it clears it, and the turn it
    // lets complete raises its own.
    let a = start(&live, &approval);
    assert_eq!(edges(&mut app, handle, 1), [Edge::Raised(req(a))]);
    let request = RequestId {
        run: RunSeq(1),
        provider: "perm-1".into(),
    };
    send(
        &app,
        Action::Approve {
            session: a,
            request,
            mode: None,
            from: None,
            chat: None,
        },
    );
    assert_eq!(
        edges(&mut app, handle, 2),
        [Edge::Cleared(req(a)), Edge::Raised(turn(a))]
    );

    // A blocker that stays open; a draft beside it changes no cause.
    let b = start(&live, &blocked);
    assert_eq!(edges(&mut app, handle, 1), [Edge::Raised(req(b))]);
    app.act(Action::SetDraft {
        attachments: Vec::new(),
        session: b,
        text: "later".into(),
        base_rev: DraftRev(0),
    });
    // As one launched here from another machine is recorded.
    live.env
        .db()
        .execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, worktree_path, \
              session_id, prompt_action_id, created_at, updated_at) \
             VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FA1', 'd', 'accepted', 'p1', '/wt/r', \
                     ?1, '01ARZ3NDEKTSV4RRFFQ69G5FA2', 1, 1)",
            [b.to_string()],
        )
        .unwrap();
    drop(app);

    // A restart finds both open causes and raises neither: the next edge
    // is a new session's. Seeing it clears it.
    live.kill9();
    live.start();
    let (mut app, handle) = index(&live);
    let c = start(&live, &completes);
    assert_eq!(edges(&mut app, handle, 1), [Edge::Raised(turn(c))]);
    send(
        &app,
        Action::MarkSeen {
            session: c,
            turn: Some(first),
        },
    );
    assert_eq!(edges(&mut app, handle, 1), [Edge::Cleared(turn(c))]);
    drop(app);

    // Nor does a chasmd that rebuilds its cache from the runs.
    live.kill9();
    lose_cache(&live);
    live.start();
    let (mut app, handle) = index(&live);
    let d = start(&live, &completes);
    assert_eq!(edges(&mut app, handle, 1), [Edge::Raised(turn(d))]);
    // The blocker found open clears when approved, and the turn it lets
    // complete raises.
    let request = RequestId {
        run: RunSeq(1),
        provider: "perm-1".into(),
    };
    send(
        &app,
        Action::Approve {
            session: b,
            request,
            mode: None,
            from: None,
            chat: None,
        },
    );
    assert_eq!(
        edges(&mut app, handle, 2),
        [Edge::Cleared(req(b)), Edge::Raised(turn(b))]
    );
}

/// Codex's plan usage shows without any Claude login or Claude usage, and
/// again after a restart that lost the cache.
#[test]
fn the_index_shows_codex_plan_usage_without_claude_usage() {
    // The weekly window at 61%, reported before the first turn ends.
    let report = r#"{"dir": "out", "msg": {"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex", "limitName": null, "primary": {"usedPercent": 61, "windowDurationMins": 10080, "resetsAt": 4102444800}, "secondary": null, "credits": null, "planType": "pro", "rateLimitReachedType": null}}}}"#;
    let mut script = chasm_fake::codex::scripts("resume").unwrap();
    let mut lines: Vec<&str> = script[0].lines().collect();
    let end = lines
        .iter()
        .position(|l| l.contains(r#""method": "turn/completed""#))
        .unwrap();
    lines.insert(end, report);
    script[0] = lines.join("\n") + "\n";
    let mut live = Live::codex(&script[..1]);
    let (mut app, handle) = index(&live);
    assert_eq!(harness_usage(&app, handle, Harness::Codex), None);

    let cwd = live.env.home.path().join("proj");
    fs::create_dir(&cwd).unwrap();
    let Response::SessionStarted { session_id, .. } = live.ctl(Ctl::SessionNew {
        cwd,
        harness: Harness::Codex,
        ask_approvals: false,
    }) else {
        panic!("no session\n{}", live.log());
    };
    let session = session_id.parse().unwrap();
    app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: "Reply with one word: pong.".into(),
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    app.wait("codex's usage", |app| {
        harness_usage(app, handle, Harness::Codex) == Some(61)
    });
    assert_eq!(claude_usage(&app, handle), None);
    drop(app);

    live.kill9();
    lose_cache(&live);
    live.start();
    let (mut app, handle) = index(&live);
    app.wait("codex's usage without a cache", |app| {
        harness_usage(app, handle, Harness::Codex) == Some(61)
    });
    assert_eq!(claude_usage(&app, handle), None);
}

/// Antigravity's plan usage is polled from Cloud Code when the active
/// profile enables agy and has stored credentials, and hidden when switching
/// to a profile with `agy: false`.
#[test]
fn the_index_shows_antigravity_plan_usage_for_profiles_with_agy_enabled() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let agy_bin = base.join("fake-agy");
    fs::write(&agy_bin, "#!/bin/sh\necho 1.6.0\n").unwrap();
    fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let api = cloud_code(
        r#"{"groups":[{"displayName":"Gemini Models","buckets":[{"window":"weekly","remainingFraction":0.287,"resetTime":"2099-12-12T22:28:34Z"},{"window":"5h","remainingFraction":0.966,"resetTime":"2099-12-11T17:18:29Z"}]},{"displayName":"Claude and GPT models","buckets":[{"window":"weekly","remainingFraction":1},{"window":"5h","remainingFraction":1}]}]}"#,
    );

    let config = format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  \
         personal:\n    default: true\n    roots: ['{b}/code']\n    claude_dir: '{b}/.claude-personal'\n  \
         work:\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n    agy: false\n",
        b = base.display()
    );
    for dir in [".claude-personal", ".claude-work", "code", "work"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    let agy_bin_str = Box::leak(agy_bin.display().to_string().into_boxed_str());
    let api = Box::leak(api.into_boxed_str());
    let mut live = Live::with_config(
        &[],
        &[
            (chasm_agy::launch::BIN_ENV, agy_bin_str),
            (chasm_daemon::agy_usage::API_ENV, api),
        ],
        &config,
    );
    // Write a token file in the test's isolated HOME and restart chasmd so
    // the poller picks it up immediately.
    let token = live
        .env
        .home
        .path()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    fs::write(
        &token,
        r#"{"token":{"access_token":"tok","expiry":"2099-01-01T00:00:00Z"},"auth_method":"consumer"}"#,
    )
    .unwrap();
    live.kill9();
    live.start();

    let (mut app, handle) = index(&live);
    let agy_windows = |app: &App| -> Option<Vec<(Option<String>, u16)>> {
        let View::Index(rows) = &app.store.get(handle)?.view else {
            return None;
        };
        let Some(Row::Daemon(daemon)) = rows.get(&Key::Daemon {}) else {
            return None;
        };
        let usage = daemon.usage.iter().find(|u| u.harness == Harness::Agy)?;
        Some(
            usage
                .usage
                .windows
                .iter()
                .map(|w| (w.group.clone(), w.used_pct))
                .collect(),
        )
    };
    let expected = vec![
        (Some("Gemini Models".to_owned()), 3),
        (Some("Gemini Models".to_owned()), 71),
        (Some("Claude and GPT models".to_owned()), 0),
        (Some("Claude and GPT models".to_owned()), 0),
    ];
    app.wait("antigravity's usage", |app| {
        agy_windows(app).as_ref() == Some(&expected)
    });

    // Switching to a profile with `agy: false` hides Antigravity's usage.
    app.act(Action::SetActiveProfile {
        profile: "work".into(),
    });
    app.wait("no antigravity usage when agy is off", |app| {
        agy_windows(app).is_none()
    });

    // Switching back shows it again.
    app.act(Action::SetActiveProfile {
        profile: "personal".into(),
    });
    app.wait("antigravity's usage back", |app| {
        agy_windows(app).as_ref() == Some(&expected)
    });

    // Editing config.yaml live to disable agy on the active profile clears
    // Antigravity's usage without switching profiles or restarting chasmd.
    let disabled_config = format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  \
         personal:\n    default: true\n    roots: ['{b}/code']\n    claude_dir: '{b}/.claude-personal'\n    agy: false\n  \
         work:\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n    agy: false\n",
        b = base.display()
    );
    live.env.write_config(&disabled_config);
    app.wait("no antigravity usage after live config reload", |app| {
        agy_windows(app).is_none()
    });
}

/// Antigravity's last reading stands in after a restart while agy's login
/// has expired, until a fresh one, another account, signing out or turning
/// agy off.
#[test]
fn antigravity_plan_usage_outlives_a_restart_for_its_account_only() {
    use std::os::unix::fs::PermissionsExt;

    const FRESH: &str = "2099-01-01T00:00:00Z";
    const EXPIRED: &str = "2020-01-01T00:00:00Z";
    let tmp = tempfile::tempdir().unwrap();
    let agy = tmp.path().join("fake-agy");
    fs::write(&agy, "#!/bin/sh\necho 1.6.0\n").unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let quota = |remaining: &str| {
        leak(format!(
            r#"{{"groups":[{{"displayName":"Gemini Models","buckets":[{{"window":"weekly","remainingFraction":{remaining},"resetTime":"2099-12-12T22:28:34Z"}}]}}]}}"#
        ))
    };
    let agy_bin = leak(agy.display().to_string());
    let vars = |quota| {
        [
            (chasm_agy::launch::BIN_ENV, agy_bin),
            (chasm_daemon::agy_usage::API_ENV, leak(cloud_code(quota))),
        ]
    };
    let config = |agy: bool| {
        format!(
            "terminal:\n  shell: /bin/sh\nprofiles:\n  personal:\n    default: true\n    agy: {agy}\n"
        )
    };
    let mut live = Live::with_config(&[], &vars(quota("0.7")), &config(true));
    let token = (live.env.home.path()).join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    let sign_in = |email: &str, expiry: &str| {
        let login = format!(
            r#"{{"token":{{"access_token":"tok","expiry":"{expiry}"}},"auth_method":"consumer","id_token_email":"{email}"}}"#
        );
        fs::write(&token, login).unwrap();
    };
    // The percentage shown, and when it was read.
    let shown = |app: &App, handle| -> Option<(u16, i64)> {
        let View::Index(rows) = &app.store.get(handle)?.view else {
            return None;
        };
        let Some(Row::Daemon(daemon)) = rows.get(&Key::Daemon {}) else {
            return None;
        };
        let usage = &(daemon.usage.iter().find(|u| u.harness == Harness::Agy)?).usage;
        Some((usage.windows.first()?.used_pct, usage.at_ms))
    };
    let stored = |live: &Live| -> i64 {
        rusqlite::Connection::open(live.env.paths.data_dir.join(chasm_daemon::db::DB_FILE))
            .unwrap()
            .query_row("SELECT count(*) FROM plan_usage", [], |r| r.get(0))
            .unwrap()
    };
    let read = |live: &mut Live| {
        sign_in("sam@example.com", FRESH);
        live.kill9();
        live.start();
        let (mut app, handle) = index(live);
        app.wait("a fresh reading", |app| shown(app, handle).is_some());
        shown(&app, handle).unwrap()
    };

    let first = read(&mut live);
    assert_eq!(first.0, 30);
    sign_in("sam@example.com", EXPIRED);
    live.kill9();
    lose_cache(&live);
    live.start();
    let (mut app, handle) = index(&live);
    app.wait("the kept reading", |app| shown(app, handle).is_some());
    assert_eq!(shown(&app, handle), Some(first), "as it was read then");
    drop(app);

    // Renewed: the kept reading, then a fresh one.
    sign_in("sam@example.com", FRESH);
    live.kill9();
    live.start();
    let (mut app, handle) = index(&live);
    app.wait("a newer reading", |app| {
        shown(app, handle).is_some_and(|(_, at)| at > first.1)
    });
    drop(app);

    // Another account, and no login, get nothing and drop what was kept.
    for other in [Some("kim@example.com"), None] {
        read(&mut live);
        assert_eq!(stored(&live), 1);
        match other {
            Some(email) => sign_in(email, EXPIRED),
            None => fs::remove_file(&token).unwrap(),
        }
        live.kill9();
        live.start();
        let (app, handle) = index(&live);
        support::wait_until("the kept reading to be dropped", || stored(&live) == 0);
        assert_eq!(shown(&app, handle), None);
    }

    // Turned off, agy's reading is dropped.
    read(&mut live);
    sign_in("sam@example.com", EXPIRED);
    live.kill9();
    live.env.write_config(&config(false));
    live.start();
    let (app, handle) = index(&live);
    support::wait_until("the kept reading to be dropped", || stored(&live) == 0);
    assert_eq!(shown(&app, handle), None);
}

/// A Cloud Code stand-in on loopback: its base URL. It names a project to
/// `loadCodeAssist` and answers any other call with `quota`.
fn cloud_code(quota: &'static str) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1internal", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut request, mut length) = (String::new(), 0);
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            let body = if request.contains(":loadCodeAssist") {
                r#"{"cloudaicompanionProject":"p"}"#
            } else {
                quota
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}
