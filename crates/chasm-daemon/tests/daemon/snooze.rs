//! Snoozes from real fake-claude runs: what the Index shows of a snoozed
//! session, the urgent causes and prompts that wake it and those that
//! don't, its deadline across a restart, which undo still applies, and
//! that one until woken outlasts everything but a wake.

use crate::support;

use std::fs;
use std::time::{Duration, Instant};

use chasm_client::{Event, View};
use chasm_model::{ActionId, RequestId, RunSeq, SessionId};
use chasm_protocol::{
    ActResult, Action, AttentionReason, Disposition, Rejection, SessionSummary, SnoozeUntil, Topic,
};
use chasm_run::session_dir::EXIT;
use support::app::App;
use support::live::Live;
use support::wait_until;

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const INIT_OK: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[]}}}"#;
const SYSTEM: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp/project","session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","tools":["Bash"],"model":"claude-haiku-5-5","permissionMode":"default","uuid":"0e7d9a51-3b6f-4c22-8f14-6a0b9d2c7e31"}"#;
const USER: &str = r#"{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","message":{"role":"user","content":"one"}}"#;
const ECHO: &str = r#"{"type":"user","message":{"role":"user","content":"one"},"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","isReplay":true}"#;
const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","terminal_reason":"completed","num_turns":1,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"}"#;

fn tool_use(n: u32) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"model":"claude-haiku-5-5","id":"msg_a{n}","type":"message","role":"assistant","content":[{{"type":"tool_use","id":"toolu_a{n}","name":"Bash","input":{{"command":"ls"}}}}]}},"parent_tool_use_id":null,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","uuid":"msg_a{n}-u"}}"#
    )
}

fn request(n: u32) -> String {
    format!(
        r#"{{"type":"control_request","request_id":"perm-{n}","request":{{"subtype":"can_use_tool","tool_name":"Bash","input":{{"command":"ls"}},"tool_use_id":"toolu_a{n}"}}}}"#
    )
}

fn allow(n: u32) -> String {
    format!(
        r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"perm-{n}","response":{{"behavior":"allow","updatedInput":{{"command":"ls"}}}}}}}}"#
    )
}

/// Two approvals open at once; once the first is allowed and `go` exists,
/// a third.
fn approvals(go: &str) -> String {
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {USER}"),
        SYSTEM.to_owned(),
        ECHO.to_owned(),
        tool_use(1),
        request(1),
        tool_use(2),
        request(2),
        format!(">>> {}", allow(1)),
        allow(1),
        format!("### await {go}"),
        tool_use(3),
        request(3),
        "### hang".to_owned(),
    ]
    .join("\n")
        + "\n"
}

/// Starts a turn, then dies in it once `go` exists.
fn dies(go: &str) -> String {
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {USER}"),
        SYSTEM.to_owned(),
        ECHO.to_owned(),
        format!("### await {go}"),
        "### kill".to_owned(),
    ]
    .join("\n")
        + "\n"
}

fn completes() -> String {
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {USER}"),
        SYSTEM.to_owned(),
        ECHO.to_owned(),
        SUCCESS.to_owned(),
        "### hang".to_owned(),
    ]
    .join("\n")
        + "\n"
}

#[derive(Clone, Debug, PartialEq)]
enum Edge {
    Raised(String),
    Cleared(String),
}

fn edge(event: &Event) -> Option<Edge> {
    match event {
        Event::Attention { cause_id, .. } => Some(Edge::Raised(cause_id.clone())),
        Event::AttentionCleared { cause_id, .. } => Some(Edge::Cleared(cause_id.clone())),
        _ => None,
    }
}

/// Applies events until `cond` holds of the store, returning the edges.
fn until(app: &mut App, what: &str, cond: impl Fn(&App) -> bool) -> Vec<Edge> {
    let deadline = Instant::now() + support::TIMEOUT;
    let mut edges = Vec::new();
    while !cond(app) {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for {what}");
        if let Ok(event) = app
            .events
            .recv_timeout(left.min(Duration::from_millis(100)))
        {
            let _ = app.store.apply(event.clone());
            edges.extend(edge(&event));
        }
    }
    edges
}

/// Acts under `id`, returning its result and the edges before its `Ack`.
fn act(app: &mut App, id: ActionId, action: Action) -> (ActResult, Vec<Edge>) {
    app.client.act_with_id(id, action);
    let deadline = Instant::now() + support::TIMEOUT;
    let mut edges = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = app.events.recv_timeout(left).expect("an ack");
        let _ = app.store.apply(event.clone());
        edges.extend(edge(&event));
        if let Event::Ack { action_id, result } = event
            && action_id == id
        {
            return (result, edges);
        }
    }
}

/// The edges that arrive within `wait`.
fn quiet(app: &mut App, wait: Duration) -> Vec<Edge> {
    let deadline = Instant::now() + wait;
    let mut edges = Vec::new();
    while let Ok(event) = app
        .events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        let _ = app.store.apply(event.clone());
        edges.extend(edge(&event));
    }
    edges
}

fn index(live: &Live) -> (App, chasm_client::TopicHandle) {
    let mut app = App::new(live);
    let handle = app.subscribe(Topic::Index {});
    until(&mut app, "the index snapshot", |app| {
        app.store
            .get(handle)
            .is_some_and(|t| !matches!(t.view, View::Empty))
    });
    (app, handle)
}

fn summary(app: &App, handle: chasm_client::TopicHandle, s: SessionId) -> SessionSummary {
    app.summary(handle, s).expect("the session's row")
}

fn snoozed(row: &SessionSummary) -> bool {
    matches!(row.disposition, Some(Disposition::Snoozed { .. }))
}

/// Starts the next script's session and sends its first prompt.
fn start(live: &Live) -> SessionId {
    let (session, _) = live.new_session();
    live.sent(&session, INIT);
    live.sent(&session, USER);
    session.parse().unwrap()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn snoozes_hold_their_baseline_and_deadlines_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let die = dir.path().join("die");
    let blocked = approvals(go.to_str().unwrap());
    let done = completes();
    let dying = dies(die.to_str().unwrap());
    let mut live = Live::new(&[&blocked, &done, &done, &dying]);
    let (mut app, handle) = index(&live);
    let req = |s: SessionId, n: u32| format!("req:{s}:1:perm-{n}");

    // A: two approvals open, both raised.
    let a = start(&live);
    let raised = until(&mut app, "a's two approvals", |app| {
        app.summary(handle, a)
            .is_some_and(|s| s.open_request.is_some() && s.effective_attention.is_some())
    });
    let mut raised = raised;
    raised.extend(quiet(&mut app, Duration::from_millis(300)));
    assert_eq!(
        raised,
        [Edge::Raised(req(a, 1)), Edge::Raised(req(a, 2))],
        "both raise"
    );

    // Snoozed until needed, its causes clear and its row shows none.
    let snooze_a = chasm_client::new_action_id();
    let until_needed = Action::Snooze {
        session: a,
        until: SnoozeUntil::UntilNeeded {},
    };
    let (result, edges) = act(&mut app, snooze_a, until_needed.clone());
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    assert_eq!(
        edges,
        [Edge::Cleared(req(a, 1)), Edge::Cleared(req(a, 2))],
        "the row's causes clear"
    );
    let row = summary(&app, handle, a);
    assert!(snoozed(&row) && row.effective_attention.is_none());
    assert!(row.open_request.is_some(), "the session itself stays shown");
    // The same action again is the same snooze.
    assert_eq!(act(&mut app, snooze_a, until_needed).0, result);

    // Allowing the first leaves the second, which was open: still snoozed.
    let (result, edges) = act(
        &mut app,
        chasm_client::new_action_id(),
        Action::Approve {
            session: a,
            request: RequestId {
                run: RunSeq(1),
                provider: "perm-1".into(),
            },
            mode: None,
            from: None,
            chat: None,
        },
    );
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    let mut edges = edges;
    edges.extend(quiet(&mut app, Duration::from_millis(500)));
    assert_eq!(edges, [], "no edge while snoozed");
    assert!(snoozed(&summary(&app, handle, a)));

    // B and C, snoozed for an hour: both completed a turn.
    let b = start(&live);
    until(&mut app, "b's completed turn", |app| {
        app.summary(handle, b)
            .is_some_and(|s| s.effective_attention.is_some())
    });
    let c = start(&live);
    until(&mut app, "c's completed turn", |app| {
        app.summary(handle, c)
            .is_some_and(|s| s.effective_attention.is_some())
    });
    let snooze_b = chasm_client::new_action_id();
    let hour = now_ms() + 3_600_000;
    let (result, _) = act(
        &mut app,
        snooze_b,
        Action::Snooze {
            session: b,
            until: SnoozeUntil::Deadline { at_ms: hour },
        },
    );
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    let snooze_c = chasm_client::new_action_id();
    let (result, _) = act(
        &mut app,
        snooze_c,
        Action::Snooze {
            session: c,
            until: SnoozeUntil::Deadline { at_ms: hour },
        },
    );
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    // D, snoozed until needed, loses its run mid-turn while chasmd is down.
    let d = start(&live);
    until(&mut app, "d's turn under way", |app| {
        app.summary(handle, d)
            .is_some_and(|s| s.status == chasm_protocol::SessionStatus::Working {})
    });
    let (result, _) = act(
        &mut app,
        chasm_client::new_action_id(),
        Action::Snooze {
            session: d,
            until: SnoozeUntil::UntilNeeded {},
        },
    );
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    // A deadline already past is refused.
    let (result, _) = act(
        &mut app,
        chasm_client::new_action_id(),
        Action::Snooze {
            session: c,
            until: SnoozeUntil::Deadline {
                at_ms: now_ms() - 1,
            },
        },
    );
    assert_eq!(
        result,
        ActResult::Rejected {
            reason: Rejection::Expired {}
        }
    );
    drop(app);
    let runs = live.env.status().expect("a status").runs;
    let run = runs.iter().find(|r| r.session_id == d.to_string());
    let lost = live.dir(&d.to_string(), &run.expect("d's run").run_id);

    // C's deadline passes while chasmd is down: awake when it starts, its
    // completion shown and not raised again. A and B hold.
    live.kill9();
    fs::write(&die, "").unwrap();
    wait_until("d's run to be lost", || lost.join(EXIT).exists());
    let passed = live.env.db().execute(
        "UPDATE dispositions SET until_ms = ?1 WHERE session_id = ?2",
        (now_ms() - 1, c.to_string()),
    );
    assert_eq!(passed, Ok(1));
    live.start();
    let (mut app, handle) = index(&live);
    // D's lost run wakes it, quietly: it arose before chasmd started.
    let edges = until(&mut app, "the rows after the restart", |app| {
        [a, b, c].iter().all(|s| app.summary(handle, *s).is_some())
            && app.summary(handle, d).is_some_and(|s| {
                s.disposition.is_none()
                    && matches!(
                        s.effective_attention.map(|e| e.reason),
                        Some(AttentionReason::RunLost { .. })
                    )
            })
    });
    let rows = [a, b, c].map(|s| summary(&app, handle, s));
    assert!(snoozed(&rows[0]), "{:?}", rows[0]);
    assert_eq!(
        rows[1].disposition,
        Some(Disposition::Snoozed {
            until: SnoozeUntil::Deadline { at_ms: hour },
            since_ms: match rows[1].disposition {
                Some(Disposition::Snoozed { since_ms, .. }) => since_ms,
                _ => 0,
            },
        })
    );
    assert_eq!(rows[2].disposition, None);
    assert_eq!(
        rows[2].effective_attention.as_ref().map(|e| &e.reason),
        Some(&AttentionReason::TurnCompleted {})
    );
    let mut edges = edges;
    edges.extend(quiet(&mut app, Duration::from_millis(500)));
    assert_eq!(edges, [], "nothing raised for old evidence");

    // A new approval behind the open one wakes A, and only it raises.
    fs::write(&go, "").unwrap();
    let edges = until(&mut app, "a new approval to wake a", |app| {
        app.summary(handle, a).is_some_and(|s| !snoozed(&s))
    });
    let mut edges = edges;
    edges.extend(quiet(&mut app, Duration::from_millis(300)));
    assert_eq!(edges, [Edge::Raised(req(a, 3))]);
    let row = summary(&app, handle, a);
    assert_eq!(
        row.effective_attention.map(|e| e.cause_id),
        Some(req(a, 2)),
        "the older approval comes first"
    );

    // Undo of a snooze a cause or a deadline ended is stale; B's isn't.
    let stale = ActResult::Rejected {
        reason: Rejection::AlreadyResolved {},
    };
    for (session, snooze) in [(a, snooze_a), (c, snooze_c)] {
        let undo = Action::UndoSnooze { session, snooze };
        assert_eq!(act(&mut app, chasm_client::new_action_id(), undo).0, stale);
    }
    let undo = Action::UndoSnooze {
        session: b,
        snooze: snooze_b,
    };
    let (result, edges) = act(&mut app, chasm_client::new_action_id(), undo.clone());
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    assert_eq!(edges, [], "b's old completion isn't raised again");
    let row = summary(&app, handle, b);
    assert!(row.disposition.is_none() && row.effective_attention.is_some());
    // Twice is stale too.
    assert_eq!(act(&mut app, chasm_client::new_action_id(), undo).0, stale);
    // Wake on an awake session does nothing.
    let (result, edges) = act(
        &mut app,
        chasm_client::new_action_id(),
        Action::Wake { session: b },
    );
    assert!(matches!(result, ActResult::Done { .. }) && edges.is_empty());
}

#[test]
fn the_users_prompt_wakes_a_snooze_and_an_agents_does_not() {
    let done = completes();
    let live = Live::new(&[&done, &done]);
    let (mut app, handle) = index(&live);
    let worker = start(&live);
    until(&mut app, "the worker's completed turn", |app| {
        app.summary(handle, worker)
            .is_some_and(|s| s.effective_attention.is_some())
    });
    let coordinator = start(&live);
    until(&mut app, "the coordinator's completed turn", |app| {
        app.summary(handle, coordinator)
            .is_some_and(|s| s.effective_attention.is_some())
    });
    let ok = |result: ActResult| assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    let send = |from, attachments| Action::Send {
        session: worker,
        text: "more".into(),
        attachments,
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from,
        no_report: true,
    };
    ok(act(
        &mut app,
        chasm_client::new_action_id(),
        Action::Snooze {
            session: worker,
            until: SnoozeUntil::Deadline {
                at_ms: now_ms() + 3_600_000,
            },
        },
    )
    .0);
    assert!(snoozed(&summary(&app, handle, worker)));

    // Another agent's prompt leaves it snoozed.
    ok(act(
        &mut app,
        chasm_client::new_action_id(),
        send(Some(coordinator), Vec::new()),
    )
    .0);
    assert!(snoozed(&summary(&app, handle, worker)));

    // A prompt refused leaves it snoozed too.
    let missing = chasm_model::Attachment::Text {
        blob: "0".repeat(64).parse().unwrap(),
        bytes: 1,
        lines: 1,
        terminal: None,
    };
    let refused = send(None, vec![missing]);
    let (result, _) = act(&mut app, chasm_client::new_action_id(), refused);
    assert!(matches!(result, ActResult::Rejected { .. }), "{result:?}");
    assert!(snoozed(&summary(&app, handle, worker)));

    // The user's own prompt wakes it.
    ok(act(
        &mut app,
        chasm_client::new_action_id(),
        send(None, Vec::new()),
    )
    .0);
    assert_eq!(summary(&app, handle, worker).disposition, None);
}

#[test]
fn a_snooze_until_woken_outlasts_prompts_causes_and_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let mut live = Live::new(&[&approvals(go.to_str().unwrap())]);
    let (mut app, handle) = index(&live);
    let s = start(&live);
    until(&mut app, "two open approvals", |app| {
        app.summary(handle, s)
            .is_some_and(|s| s.open_request_ids.len() == 2)
    });
    quiet(&mut app, Duration::from_millis(300));

    let ok = |app: &mut App, action| {
        let (result, edges) = act(app, chasm_client::new_action_id(), action);
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
        edges
    };
    let held = |app: &App| {
        let row = summary(app, handle, s);
        assert!(
            matches!(
                row.disposition,
                Some(Disposition::Snoozed {
                    until: SnoozeUntil::UntilWoken {},
                    ..
                })
            ),
            "{:?}",
            row.disposition
        );
        assert_eq!(row.effective_attention, None);
    };
    ok(
        &mut app,
        Action::Snooze {
            session: s,
            until: SnoozeUntil::UntilWoken {},
        },
    );
    held(&app);

    // The user's own prompt leaves it snoozed.
    let mut edges = ok(
        &mut app,
        Action::Send {
            session: s,
            text: "more".into(),
            attachments: Vec::new(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: true,
        },
    );
    held(&app);

    // So does an approval asked for since, which raises nothing.
    edges.extend(ok(
        &mut app,
        Action::Approve {
            session: s,
            request: RequestId {
                run: RunSeq(1),
                provider: "perm-1".into(),
            },
            mode: None,
            from: None,
            chat: None,
        },
    ));
    fs::write(&go, "").unwrap();
    edges.extend(until(&mut app, "the new approval", |app| {
        app.summary(handle, s)
            .is_some_and(|s| s.open_request_ids.iter().any(|r| r.provider == "perm-3"))
    }));
    edges.extend(quiet(&mut app, Duration::from_millis(500)));
    assert_eq!(edges, [], "no edge while snoozed");
    held(&app);
    drop(app);

    // It holds with the approvals still open after a restart.
    live.kill9();
    live.start();
    let (mut app, handle) = index(&live);
    let mut edges = until(&mut app, "the open approvals after the restart", |app| {
        app.summary(handle, s)
            .is_some_and(|s| s.open_request_ids.len() == 2)
    });
    edges.extend(quiet(&mut app, Duration::from_millis(500)));
    assert_eq!(edges, [], "nothing raised after the restart");
    let row = summary(&app, handle, s);
    assert!(
        matches!(
            row.disposition,
            Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilWoken {},
                ..
            })
        ) && row.effective_attention.is_none(),
        "{row:?}"
    );

    // Wake ends it, showing what waits.
    ok(&mut app, Action::Wake { session: s });
    let row = summary(&app, handle, s);
    assert_eq!(row.disposition, None);
    assert_eq!(
        row.effective_attention.map(|e| e.cause_id),
        Some(format!("req:{s}:1:perm-2"))
    );
}
