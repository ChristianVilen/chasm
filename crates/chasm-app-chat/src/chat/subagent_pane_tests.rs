//! The agent pane: what it lists of an agent's scope, how it says where
//! the agent is, and how it keeps an agent through its end.

use chasm_model::{ItemBody, ScopeId, TaskId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::super::ChatView;
use super::super::model::RowKey;
use super::super::subagent_tests::{acted, holders, shown};
use super::super::tests::{serve_live, serve_scope};
use crate::subagents::fixtures::{self, Scene, State, one, task_id, three};

fn open(chat: &Entity<ChatView>, task: &TaskId, cx: &mut VisualTestContext) {
    let task = task.clone();
    chat.update(cx, |chat, cx| chat.open_subagent(task, cx));
    frames(cx);
}

/// Draws until nothing is left to do.
fn frames(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked_with_frame();
        cx.update(|window, _| window.refresh());
    }
    cx.run_until_parked_with_frame();
}

/// The pane's rows, by key.
fn pane_rows(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<RowKey> {
    chat.read_with(cx, |chat, _| {
        (chat.agent_pane.rows.iter())
            .map(|r| r.key.clone())
            .collect()
    })
}

fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// Item `k` of subagent `n`'s scope, from the JSON the Claude mapper's
/// goldens hold.
fn scoped(n: &str, k: u64, body: serde_json::Value) -> TimelineRow {
    let item = serde_json::from_value(json!({
        "id": format!("agent:{n}:{k}"),
        "scope": {"Agent": {"task": task_id(n)}},
        "status": "Complete",
        "at_ms": fixtures::STARTED_MS + 1_000 * k as i64,
        "body": body,
    }))
    .unwrap();
    fixtures::row(k, item)
}

fn said(n: &str, k: u64, text: &str) -> TimelineRow {
    scoped(n, k, json!({"AssistantText": {"text": text}}))
}

fn read(n: &str, k: u64, path: &str) -> TimelineRow {
    scoped(
        n,
        k,
        json!({"ToolCall": {
            "tool": "Read", "name": "Read", "input": {"file_path": path},
            "result": {"outcome": "Success", "preview": "1\tfn main() {}"},
        }}),
    )
}

/// Subagent `n`'s scope: it says what it will do, reads three files,
/// then says what it found.
fn work(n: &str) -> Vec<TimelineRow> {
    vec![
        said(n, 1, "I'll read the spec first."),
        read(n, 2, "src/a.rs"),
        read(n, 3, "src/b.rs"),
        read(n, 4, "src/c.rs"),
        said(n, 5, "The card builds every option in one place."),
    ]
}

/// The scope's rows as the pane folds them: messages on rows of their
/// own, the reads between them on one run row.
fn folded(n: &str) -> Vec<RowKey> {
    let id = |k: u64| -> chasm_model::ItemId {
        serde_json::from_value(json!(format!("agent:{n}:{k}"))).unwrap()
    };
    let scope = ScopeId::Agent { task: task_id(n) };
    vec![
        RowKey::Item(scope.clone(), id(1)),
        RowKey::Run(scope.clone(), id(2)),
        RowKey::Item(scope, id(5)),
    ]
}

#[gpui::test]
fn a_live_agent_shows_its_scope_folded_and_follows_what_comes(cx: &mut TestAppContext) {
    let (chat, mut cx) = shown(cx, &one(State::Working));
    let cx = &mut cx;
    let a = task_id("a");
    open(&chat, &a, cx);
    let scope = ScopeId::Agent { task: a.clone() };
    serve_scope(cx, 1, scope.clone(), 400, work("a")[..1].to_vec());
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a")[..1].to_vec());
    let following = chat.read_with(cx, |chat, _| chat.agent_pane.list.is_following_tail());
    assert!(following, "it follows the agent at work");

    // More arrives: the pane projects anew, the transcript doesn't.
    let before = chat.read_with(cx, |chat, _| chat.full_projections);
    serve_scope(cx, 1, scope, 401, work("a"));
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a"));
    assert_eq!(chat.read_with(cx, |chat, _| chat.full_projections), before);
    let lead_rows = chat.read_with(cx, |chat, _| {
        (chat.rows.iter()).any(|r| matches!(&r.key, RowKey::Item(ScopeId::Agent { .. }, _)))
    });
    assert!(!lead_rows, "the lead's transcript keeps to its own scope");
    assert!(shows(cx, "agent-pane-title"));
    assert!(shows(cx, "agent-pane-brief-text"));
    assert!(shows(cx, "agent-pane-stop"));
    // At work, it has no end yet.
    assert!(!shows(cx, "agent-pane-note"));
}

#[gpui::test]
fn a_finished_agent_keeps_its_rows_and_shows_its_report_and_files(cx: &mut TestAppContext) {
    let (chat, mut cx) = shown(cx, &one(State::Working));
    let cx = &mut cx;
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);

    let finished = one(State::Finished);
    serve_live(cx, vec![(1, finished.snapshot())], 1);
    serve_scope(cx, 1, ScopeId::Main {}, 300, finished.rows.clone());
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a"));
    // The report says more than its last message, so it shows.
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);
    assert!(shows(cx, "agent-pane-note"));
    assert!(shows(cx, "agent-pane-report"));
    assert!(shows(cx, "agent-pane-files"));
    assert!(!shows(cx, "agent-pane-stop"), "no stop once it ended");

    // The next run: its task and launch gone, the pane still holds it.
    let later = finished.next_run();
    serve_live(cx, vec![(1, later.snapshot())], 2);
    serve_scope(cx, 1, ScopeId::Main {}, 301, Vec::new());
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a"));
    assert_eq!(holders(cx, &a), 1);
    assert!(shows(cx, "agent-pane-title"));
}

/// One foreground agent, finished: its result, cut short in the timeline,
/// is its report, and it has no report item.
fn foreground(preview: &str, full: &str) -> (Scene, chasm_model::ItemId, chasm_model::SpoolPos) {
    let mut scene = one(State::Finished);
    // A foreground agent's stats ride on its launch, not a report item.
    let stats = (scene.rows.iter())
        .find_map(|r| match &r.item.body {
            ItemBody::SubagentReport { stats, .. } => Some(stats.clone()),
            _ => None,
        })
        .unwrap();
    scene
        .rows
        .retain(|r| !matches!(r.item.body, ItemBody::SubagentReport { .. }));
    let pos = chasm_model::SpoolPos {
        run: chasm_model::RunSeq(1),
        file: chasm_model::SpoolFile::Out,
        offset: 0,
        len: full.len() as u64,
    };
    let launch = (scene.rows.iter_mut())
        .find(|r| matches!(r.item.body, ItemBody::Subagent { .. }))
        .unwrap();
    let ItemBody::Subagent {
        result: Some(result),
        agent,
        ..
    } = &mut launch.item.body
    else {
        unreachable!()
    };
    agent.background = false;
    agent.report = None;
    *agent.stats = stats;
    result.preview = preview.into();
    result.full = Some(pos.clone());
    let id = launch.item.id.clone();
    for t in &mut scene.live.tasks {
        t.backgrounded = false;
    }
    (scene, id, pos)
}

fn report_text(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<String> {
    let a = task_id("a");
    chat.read_with(cx, |chat, cx| {
        let agent = chat.find_subagent(&a, cx)?;
        chat.pane_report(&agent, cx)
    })
}

#[gpui::test]
fn a_foreground_agents_result_shows_whole_with_its_stats(cx: &mut TestAppContext) {
    let whole = "Redesigned the question cards.\n\nThe picker now shares one card, \
                 and the old dialog is gone.";
    let (scene, id, full) = foreground("Redesigned the question cards.", whole);
    let (chat, mut cx) = shown(cx, &scene);
    let cx = &mut cx;
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);

    // The preview shows while the whole result is read.
    assert!(shows(cx, "agent-pane-report"));
    assert!(shows(cx, "agent-pane-files"));
    let asked = chat.read_with(cx, |c, _| {
        c.outputs.get(&id, &full) == Some(super::super::output::Output::Loading)
    });
    assert!(asked, "it reads the whole result");
    assert_eq!(
        report_text(&chat, cx).as_deref(),
        Some("Redesigned the question cards.")
    );

    chat.update(cx, |c, cx| {
        use chasm_protocol::{FetchBody, FetchId};
        c.outputs.start(id.clone(), full.clone(), FetchId(9));
        c.outputs.answered(
            FetchId(9),
            &Ok(FetchBody::ItemContent {
                text: whole.into(),
                offset: 0,
                total: whole.len() as u64,
            }),
        );
        c.invalidate(cx);
    });
    frames(cx);
    assert_eq!(report_text(&chat, cx).as_deref(), Some(whole));
    assert!(shows(cx, "agent-pane-report"));
    // Its stats come from the agent, as for one in the background.
    assert!(shows(cx, "agent-pane-counts"));
}

/// Item `k` of detached child `c2`'s scope, as chasmd reads it from the
/// child's own transcript.
fn child_item(k: u64, status: &str, body: serde_json::Value) -> TimelineRow {
    let item = serde_json::from_value(json!({
        "id": format!("step:conv:{k}:2"),
        "scope": {"Agent": {"task": TaskId::detached("c2")}},
        "status": status,
        "at_ms": fixtures::STARTED_MS + 1_000 * k as i64,
        "body": body,
    }))
    .unwrap();
    fixtures::row(k, item)
}

#[gpui::test]
fn a_detached_childs_card_opens_its_transcript_and_its_report_ends_it(cx: &mut TestAppContext) {
    use chasm_model::ChildStatus;
    let (chat, mut cx) = shown(cx, &fixtures::detached(ChildStatus::Working, &[]));
    let cx = &mut cx;
    let c2 = TaskId::detached("c2");
    let card = chat.read_with(cx, |chat, cx| chat.session_subagents(cx));
    assert_eq!(card.len(), 1);
    assert!(card[0].openable && card[0].task.as_ref() == Some(&c2));
    open(&chat, &c2, cx);
    assert_eq!(holders(cx, &c2), 1);
    let scope = ScopeId::Agent { task: c2.clone() };
    let call = |k, command: &str, result: serde_json::Value| {
        let status = if result.is_null() {
            "Streaming"
        } else {
            "Complete"
        };
        child_item(
            k,
            status,
            json!({"ToolCall": {
                "tool": "Bash", "name": "Bash", "input": {"command": command},
                "result": result,
            }}),
        )
    };
    let rows = vec![
        child_item(
            1,
            "Complete",
            json!({"AssistantText": {"text": "Counting files."}}),
        ),
        call(2, "ls", json!({"outcome": "Success", "preview": "src"})),
        call(3, "find . | wc -l", serde_json::Value::Null),
    ];
    serve_scope(cx, 1, scope.clone(), 400, rows.clone());
    frames(cx);
    // Its latest call shows live, as a native subagent's does.
    let keys = pane_rows(&chat, cx);
    assert!(
        matches!(keys.last(), Some(RowKey::Live(s, _)) if *s == scope),
        "{keys:?}"
    );
    assert!(!shows(cx, "agent-pane-note"));

    // It settles and reports in its last message.
    let done = fixtures::detached(ChildStatus::Idle, &["Halfway.", "Found 412 files."]);
    serve_live(cx, vec![(1, done.snapshot())], 1);
    let mut rows = rows;
    rows[2] = call(
        3,
        "find . | wc -l",
        json!({"outcome": "Success", "preview": "412"}),
    );
    serve_scope(cx, 1, scope, 401, rows);
    frames(cx);
    assert_eq!(opened_task(&chat, cx), Some(c2.clone()));
    let report = chat.read_with(cx, |chat, cx| {
        let agent = chat.find_subagent(&c2, cx)?;
        chat.pane_report(&agent, cx)
    });
    assert_eq!(report.as_deref(), Some("Found 412 files."));
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);
    assert!(shows(cx, "agent-pane-note"));
    assert!(shows(cx, "agent-pane-report"));
}

fn opened_task(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<TaskId> {
    chat.read_with(cx, |chat, _| chat.subagent_open().cloned())
}

/// The tasks of the tabs the strip shows, in order.
fn tabs(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<TaskId> {
    chat.read_with(cx, |chat, cx| {
        (chat.pane_tab_agents(cx).into_iter())
            .filter_map(|a| a.task)
            .collect()
    })
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    frames(cx);
}

#[gpui::test]
fn closing_the_open_tab_opens_the_next_and_leaves_its_agent_working(cx: &mut TestAppContext) {
    let (chat, mut cx) = shown(cx, &three());
    let cx = &mut cx;
    let (a, b, c) = (task_id("a"), task_id("b"), task_id("c"));
    open(&chat, &a, cx);
    assert_eq!(tabs(&chat, cx), vec![a.clone(), b.clone(), c.clone()]);

    click(cx, "agent-pane-tab-close-task-a");
    assert_eq!(opened_task(&chat, cx), Some(b.clone()));
    assert_eq!(tabs(&chat, cx), vec![b.clone(), c.clone()]);
    assert!(!shows(cx, "agent-pane-tab-task-a"));
    // It works on: closing a tab stops nothing, and the dock still has it.
    assert!(
        !acted(cx)
            .iter()
            .any(|a| matches!(a, chasm_protocol::Action::StopTask { .. }))
    );
    let live = chat.read_with(cx, |chat, cx| {
        (chat.session_subagents(cx).into_iter())
            .find(|agent| agent.task.as_ref() == Some(&a))
            .is_some_and(|agent| agent.is_live())
    });
    assert!(live);
    assert_eq!(holders(cx, &a), 0, "its scope is let go");

    // The last tab's close opens the one before it.
    click(cx, "agent-pane-tab-close-task-c");
    click(cx, "agent-pane-tab-close-task-b");
    assert_eq!(opened_task(&chat, cx), None);
}
