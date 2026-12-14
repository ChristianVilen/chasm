//! The agent pane: what it lists of an agent's scope, how it says where
//! the agent is, and how it keeps an agent through its end.

use chasm_model::{ItemBody, ScopeId, TaskId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px};
use serde_json::json;

use super::super::ChatView;
use super::super::model::RowKey;
use super::super::subagent_tests::{acted, holders, shown};
use super::super::tests::{live, mount, serve_live, serve_scope, serve_timeline, session};
use super::{end_note, state_text};
use crate::subagents::fixtures::{self, NOW_MS, Scene, State, one, task_id, three};

fn open(chat: &Entity<ChatView>, task: &TaskId, cx: &mut VisualTestContext) {
    let task = task.clone();
    chat.update(cx, |chat, cx| chat.open_subagent(task, cx));
    frames(cx);
}

/// Draws until nothing is left to do.
fn frames(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    cx.run_until_parked();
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
    let (chat, cx) = shown(cx, &one(State::Working));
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

/// A shell call of subagent `n`'s, finished or, without `output`, still
/// running.
fn ran(n: &str, k: u64, command: &str, output: Option<&str>) -> TimelineRow {
    let result = output.map(|o| json!({"outcome": "Success", "preview": o}));
    let mut row = scoped(
        n,
        k,
        json!({"ToolCall": {
            "tool": "Bash", "name": "Bash", "input": {"command": command},
            "result": result,
        }}),
    );
    if output.is_none() {
        row.item.status = chasm_model::ItemStatus::Streaming;
    }
    row
}

#[gpui::test]
fn a_working_agents_latest_call_shows_live_as_the_leads_does(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    open(&chat, &a, cx);
    let scope = ScopeId::Agent { task: a.clone() };
    let id = |k: u64| -> chasm_model::ItemId {
        serde_json::from_value(json!(format!("agent:a:{k}"))).unwrap()
    };
    let rows = vec![
        said("a", 1, "I'll look around."),
        ran("a", 2, "ls", Some("src")),
        ran("a", 3, "git log -1", Some("abc")),
        ran("a", 4, "cargo test", None),
    ];
    serve_scope(cx, 1, scope.clone(), 400, rows);
    frames(cx);
    // The calls before the latest fold into a run row; the latest has a
    // live row of its own, as in the lead's transcript.
    let live = [
        RowKey::Item(scope.clone(), id(1)),
        RowKey::Run(scope.clone(), id(2)),
        RowKey::Live(scope.clone(), id(2)),
    ];
    assert_eq!(pane_rows(&chat, cx), live);
    let members = chat.read_with(cx, |chat, _| {
        (chat.agent_pane.rows.iter())
            .map(|r| r.members.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(members[1], [id(2), id(3)]);
    assert_eq!(members[2], [id(4)]);

    // Once the agent ends, its last call joins the run and the live row
    // goes.
    let finished = one(State::Finished);
    serve_live(cx, vec![(1, finished.snapshot())], 1);
    serve_scope(cx, 1, ScopeId::Main {}, 300, finished.rows.clone());
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), live[..2]);
}

#[gpui::test]
fn a_finished_agent_keeps_its_rows_and_shows_its_report_and_files(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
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

#[gpui::test]
fn a_report_its_transcript_ends_with_shows_once(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    let a = task_id("a");
    open(&chat, &a, cx);
    let mut rows = work("a");
    rows.push(said(
        "a",
        6,
        "Redesigned the question cards.\n\nThe picker now shares one card.",
    ));
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, rows);
    frames(cx);
    // The message leaves the transcript and shows as the report, under
    // the note saying it reached the lead.
    assert_eq!(pane_rows(&chat, cx), folded("a"));
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);
    assert!(shows(cx, "agent-pane-note"));
    assert!(shows(cx, "agent-pane-report"));
}

#[gpui::test]
fn the_header_says_where_each_agent_is(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    let lead = fixtures::LEAD;
    let mut seen = Vec::new();
    for (seq, state) in (1..).zip(State::ALL) {
        let scene = one(state);
        serve_live(cx, vec![(1, scene.snapshot())], seq);
        serve_scope(
            cx,
            1,
            ScopeId::Main {},
            300 + seq as u32,
            scene.rows.clone(),
        );
        // Starting, it has no task yet: only its launch tells of it.
        let agent = chat
            .read_with(cx, |chat, cx| chat.session_subagents(cx).pop())
            .unwrap_or_else(|| panic!("{state:?}"));
        let note = end_note(&agent, lead, NOW_MS).map(|(text, _)| text);
        // The clock's time of day depends on the zone the test runs in.
        let note = note.map(|n| n.split(" at ").next().unwrap().to_owned());
        seen.push((state_text(&agent, NOW_MS), note));
    }
    let note = |s: &str| Some(s.to_owned());
    assert_eq!(
        seen,
        vec![
            ("Starting 2m 30s".into(), note("Starting up")),
            ("Working 2m 30s".into(), None),
            (
                "Needs approval 2m 30s".into(),
                note("Waiting for your approval")
            ),
            ("Finished in 2m 00s".into(), note("Reported to Fable 5.2")),
            ("Failed after 2m 00s".into(), note("Failed")),
            ("Stopped after 2m 00s".into(), note("Stopped")),
        ]
    );
    // Each it can be opened in draws.
    for (seq, state) in (10..)
        .zip(State::ALL)
        .filter(|(_, s)| *s != State::Starting)
    {
        let scene = one(state);
        serve_live(cx, vec![(1, scene.snapshot())], seq);
        serve_scope(
            cx,
            1,
            ScopeId::Main {},
            300 + seq as u32,
            scene.rows.clone(),
        );
        open(&chat, &task_id("a"), cx);
        assert!(shows(cx, "agent-pane-state"), "{state:?}");
    }
}

#[gpui::test]
fn the_header_shows_an_agent_whose_launch_is_not_loaded(cx: &mut TestAppContext) {
    let scene = one(State::Working).launch_unloaded();
    let (chat, cx) = shown(cx, &scene);
    let a = task_id("a");
    open(&chat, &a, cx);
    let agent = chat.read_with(cx, |chat, cx| chat.open_agent(cx)).unwrap();
    assert_eq!(agent.title, "Implement redesigned question cards");
    assert!(shows(cx, "agent-pane-title"));
    assert!(shows(cx, "agent-pane-state"));
}

#[gpui::test]
fn switching_tabs_shows_the_other_agent_and_lets_the_first_go(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
    let (a, b) = (task_id("a"), task_id("b"));
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a"));

    // Clicking b's tab.
    let tab = cx
        .debug_bounds("agent-pane-tab-task-b")
        .expect("a tab for every agent")
        .center();
    cx.simulate_click(tab, gpui::Modifiers::none());
    frames(cx);
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.subagent_open().cloned()),
        Some(b.clone())
    );
    assert_eq!((holders(cx, &a), holders(cx, &b)), (0, 1));
    // The list starts over: its brief and end, and none of a's rows.
    let count = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            (
                chat.agent_pane.list.item_count(),
                chat.agent_pane.rows().len() + 2,
            )
        })
    };
    let (items, rows) = count(&chat, cx);
    assert_eq!(items, rows);
    serve_scope(cx, 1, ScopeId::Agent { task: b.clone() }, 401, work("b"));
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("b"));
    let (items, rows) = count(&chat, cx);
    assert_eq!(items, rows);
}

#[gpui::test]
fn closing_gives_the_composer_focus(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    open(&chat, &task_id("a"), cx);
    let close = cx
        .debug_bounds("agent-pane-close")
        .expect("a close")
        .center();
    cx.simulate_click(close, gpui::Modifiers::none());
    frames(cx);
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.subagent_open().cloned()),
        None
    );
    assert!(pane_rows(&chat, cx).is_empty());
    let focused = cx.update(|window, cx| {
        let composer = chat.read(cx).editor.read(cx).focus_handle(cx);
        composer.is_focused(window)
    });
    assert!(focused);
}

#[gpui::test]
fn every_surface_opens_the_same_agent(cx: &mut TestAppContext) {
    let scene = one(State::Working);
    let (chat, cx) = shown(cx, &scene);
    // The handoff card opens its launch's agent, the dock row its row's,
    // the sidebar its summary's.
    let (card, dock) = chat.read_with(cx, |chat, cx| {
        let launch = chat
            .main_rows(cx)
            .find(|r| matches!(r.item.body, chasm_model::ItemBody::Subagent { .. }))
            .map(|r| r.item.clone())
            .unwrap();
        let card = chat.launched_subagent(&launch, cx).and_then(|a| a.task);
        let dock = (chat.session_subagents(cx).into_iter())
            .find(|a| a.is_live())
            .and_then(|a| a.task);
        (card, dock)
    });
    let side = scene
        .summary(session(1))
        .subagents
        .first()
        .map(|s| s.task.clone());
    assert_eq!(card, Some(task_id("a")));
    assert_eq!(dock, card);
    assert_eq!(side, card);
    for task in [card, dock, side].into_iter().flatten() {
        open(&chat, &task, cx);
        let shown = chat.read_with(cx, |chat, cx| chat.open_agent(cx).map(|a| a.title));
        assert_eq!(
            shown.as_deref(),
            Some("Implement redesigned question cards")
        );
    }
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
    let (chat, cx) = shown(cx, &scene);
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

#[gpui::test]
fn a_report_that_says_more_than_the_last_message_shows(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    let a = task_id("a");
    open(&chat, &a, cx);
    let mut rows = work("a");
    // The report opens with it, and goes on.
    rows.push(said("a", 6, "Redesigned the question cards."));
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, rows);
    frames(cx);
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);
    assert!(shows(cx, "agent-pane-report"));
}

#[gpui::test]
fn a_pane_opened_before_its_agent_is_known_reads_from_the_brief_once_it_ended(
    cx: &mut TestAppContext,
) {
    let (host, cx) = mount(cx);
    let chat = cx.update(|_, cx| host.read(cx).left.clone());
    let a = task_id("a");
    let scope = ScopeId::Agent { task: a.clone() };
    open(&chat, &a, cx);
    assert_eq!(pane_rows(&chat, cx), vec![RowKey::Pending(scope.clone())]);
    let following = chat.read_with(cx, |chat, _| chat.agent_pane.list.is_following_tail());
    assert!(following, "it follows until it is known");

    let scene = one(State::Finished);
    serve_live(cx, vec![(1, scene.snapshot()), (2, live(1, ""))], 0);
    serve_timeline(cx, 1, scene.rows.clone());
    serve_scope(cx, 1, scope, 400, work("a"));
    frames(cx);
    assert_eq!(pane_rows(&chat, cx), folded("a"));
    let following = chat.read_with(cx, |chat, _| chat.agent_pane.list.is_following_tail());
    assert!(!following, "a finished agent reads from its brief");
}

#[gpui::test]
fn a_drag_in_one_surface_leaves_the_others_clicks_alone(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);
    let in_pane = cx.debug_bounds("agent-pane-title").unwrap().center();
    let in_lead = gpui::point(in_pane.x - gpui::px(600.), in_pane.y);
    let pane_pressed = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.read_with(cx, |c, _| c.pressed_selection() == &c.agent_pane.selection)
    };

    // A drag in the pane's text...
    let text = cx.debug_bounds("agent-pane-brief-text").unwrap();
    cx.simulate_mouse_down(
        text.origin,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        text.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        text.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert!(pane_pressed(&chat, cx));
    let dragged = chat.read_with(cx, |c, cx| c.dragged(cx));
    assert!(dragged, "the pane's drag is a drag");

    // ...doesn't make the next press in the lead's transcript one.
    cx.simulate_mouse_down(in_lead, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(in_lead, gpui::MouseButton::Left, gpui::Modifiers::none());
    assert!(!pane_pressed(&chat, cx));
    let dragged = chat.read_with(cx, |c, cx| c.dragged(cx));
    assert!(!dragged, "a click in the lead is a click");
}

#[gpui::test]
fn a_call_still_running_when_its_agent_ended_shows_cut_off(cx: &mut TestAppContext) {
    use super::super::rows::ToolState;
    let state = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, _| {
            chat.agent_pane.drawing = true;
            let state = chat.call_state(chasm_model::ItemStatus::Streaming, None);
            chat.agent_pane.drawing = false;
            state
        })
    };
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);
    assert_eq!(state(&chat, cx), ToolState::Running);

    let failed = one(State::Failed);
    serve_live(cx, vec![(1, failed.snapshot())], 1);
    serve_scope(cx, 1, ScopeId::Main {}, 300, failed.rows.clone());
    frames(cx);
    assert_eq!(state(&chat, cx), ToolState::Interrupted);
    // The lead's own calls are not the pane's to judge.
    let lead = chat.read_with(cx, |chat, _| {
        chat.call_state(chasm_model::ItemStatus::Streaming, None)
    });
    assert_eq!(lead, ToolState::Running);
}

#[gpui::test]
fn an_agent_that_ends_in_the_live_state_alone_cuts_its_calls_off(cx: &mut TestAppContext) {
    use super::super::rows::ToolState;
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);

    serve_live(cx, vec![(1, one(State::Failed).snapshot())], 1);
    frames(cx);
    let state = chat.update(cx, |chat, _| {
        chat.agent_pane.drawing = true;
        let state = chat.call_state(chasm_model::ItemStatus::Streaming, None);
        chat.agent_pane.drawing = false;
        state
    });
    assert_eq!(state, ToolState::Interrupted);
}

#[gpui::test]
fn the_pane_reads_at_the_transcripts_width(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(cx, 1, ScopeId::Agent { task: a.clone() }, 400, work("a"));
    frames(cx);
    let width = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.debug_bounds(selector).unwrap().size.width
    };
    let rem = cx.update(|window, _| window.rem_size());
    let cap = crate::style::column::MAX_WIDTH.to_pixels(rem);
    let chat_width = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.agent_pane.width.get().unwrap())
    };

    // Wide: both columns at the cap, the pane no wider than its own and
    // the lead keeping the rest.
    cx.simulate_resize(gpui::size(px(6000.), px(1600.)));
    frames(cx);
    assert!(chat_width(&chat, cx) > super::pane_max_width(rem) * 2.);
    assert_eq!(width(cx, "subagent-handoff"), cap);
    assert_eq!(width(cx, "agent-pane-brief-text"), cap);
    assert_eq!(width(cx, "agent-pane"), super::pane_max_width(rem));
    chat.update(cx, |chat, _| chat.agent_pane.list.scroll_to_end());
    frames(cx);
    assert_eq!(width(cx, "agent-pane-report"), cap);

    // Narrower than both caps: the two columns share the width alike.
    cx.simulate_resize(gpui::size(px(2400.), px(1600.)));
    frames(cx);
    let half = chat_width(&chat, cx) / 2.;
    assert!(half < super::pane_max_width(rem));
    assert_eq!(width(cx, "agent-pane"), half);
    let lead = width(cx, "subagent-handoff");
    let pane = width(cx, "agent-pane-report");
    assert!(
        lead < cap && (lead - pane).abs() <= px(1.),
        "{lead:?} vs {pane:?}"
    );
}

/// Drags the line between the conversation and the pane by `dx`.
fn drag_line(cx: &mut VisualTestContext, dx: f32) {
    let from = cx.debug_bounds("agent-pane-line").unwrap().center();
    let to = gpui::point(from.x + px(dx), from.y);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_down(from, left, none);
    // GPUI starts the drag in the move past its threshold, then reports
    // the moves after it.
    cx.simulate_mouse_move(gpui::point(from.x + px(dx / 2.), from.y), left, none);
    cx.simulate_mouse_move(to, left, none);
    cx.simulate_mouse_up(to, left, none);
    frames(cx);
}

fn pane_width(cx: &mut VisualTestContext) -> gpui::Pixels {
    cx.debug_bounds("agent-pane").unwrap().size.width
}

fn kept(cx: &mut VisualTestContext) -> Option<super::PaneWidth> {
    cx.update(|_, cx| cx.try_global::<super::PaneWidth>().copied())
}

#[gpui::test]
fn dragging_the_line_sizes_the_pane_for_every_opening(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
    cx.simulate_resize(gpui::size(px(2400.), px(1600.)));
    let a = task_id("a");
    open(&chat, &a, cx);
    let chat_width = chat.read_with(cx, |chat, _| chat.agent_pane.width.get().unwrap());
    let half = chat_width / 2.;
    assert_eq!(pane_width(cx), half, "the half until it's dragged");
    assert_eq!(kept(cx), None);
    // The line sits on the pane's border.
    let line = cx.debug_bounds("agent-pane-line").unwrap();
    let pane = cx.debug_bounds("agent-pane").unwrap();
    assert_eq!(line.center().x.round(), (pane.left() + px(0.5)).round());

    // Dragged left, the pane widens by as much and keeps it.
    drag_line(cx, -200.);
    assert_eq!(pane_width(cx), half + px(200.));
    let rem = cx.update(|window, _| window.rem_size());
    assert_eq!(
        kept(cx).and_then(|w| w.pixels(rem)).map(|w| w.round()),
        Some((half + px(200.)).round())
    );
    // Dragged right, it narrows.
    drag_line(cx, 300.);
    assert_eq!(pane_width(cx), half - px(100.));

    // Closed and opened again, on another agent too, it keeps the width.
    chat.update_in(cx, |chat, window, cx| chat.close_subagent(window, cx));
    frames(cx);
    assert!(cx.debug_bounds("agent-pane").is_none());
    open(&chat, &a, cx);
    assert_eq!(pane_width(cx), half - px(100.));
    open(&chat, &task_id("b"), cx);
    assert_eq!(pane_width(cx), half - px(100.));
}

#[gpui::test]
fn a_dragged_pane_keeps_both_sides_their_least_and_passes_the_cap(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    cx.simulate_resize(gpui::size(px(2400.), px(1600.)));
    let a = task_id("a");
    open(&chat, &a, cx);
    let rem = cx.update(|window, _| window.rem_size());
    let least = super::MIN_SIDE.to_pixels(rem);
    let chat_width = chat.read_with(cx, |chat, _| chat.agent_pane.width.get().unwrap());

    // As far right as it goes: the pane keeps its least.
    drag_line(cx, 2000.);
    assert_eq!(pane_width(cx), least);
    // As far left: the lead keeps its least, and the pane passes the cap
    // it had at its half.
    drag_line(cx, -3000.);
    assert_eq!(pane_width(cx), chat_width - least);
    assert!(pane_width(cx) > super::pane_max_width(rem));

    // A chat narrowed under the width chosen keeps the lead its least.
    cx.simulate_resize(gpui::size(px(1700.), px(1600.)));
    frames(cx);
    let chat_width = chat.read_with(cx, |chat, _| chat.agent_pane.width.get().unwrap());
    assert!(chat_width < px(1000.) && chat_width >= super::BESIDE_FROM);
    assert_eq!(pane_width(cx).round(), (chat_width - least).round());
    let lead = cx.debug_bounds("subagent-handoff").unwrap().size.width;
    assert!(lead > px(0.));
}

#[gpui::test]
fn a_double_click_on_the_line_puts_the_pane_back_at_its_half(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    cx.simulate_resize(gpui::size(px(2400.), px(1600.)));
    let a = task_id("a");
    open(&chat, &a, cx);
    let half = pane_width(cx);
    drag_line(cx, -150.);
    assert_eq!(pane_width(cx), half + px(150.));

    let at = cx.debug_bounds("agent-pane-line").unwrap().center();
    for click_count in 1..=2 {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::none(),
            click_count,
        });
    }
    frames(cx);
    assert_eq!(pane_width(cx), half);
    assert_eq!(kept(cx), Some(super::PaneWidth(None)));
    let _ = chat;
}

#[gpui::test]
fn the_pane_over_a_narrow_chat_has_no_line(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    cx.update(|_, cx| cx.set_global(super::PaneWidth(Some(500))));
    cx.simulate_resize(gpui::size(px(700.), px(1600.)));
    let a = task_id("a");
    open(&chat, &a, cx);
    frames(cx);
    let chat_width = chat.read_with(cx, |chat, _| chat.agent_pane.width.get().unwrap());
    assert_eq!(pane_width(cx), chat_width, "over the conversation, whole");
    assert!(cx.debug_bounds("agent-pane-line").is_none());
}

#[gpui::test]
fn a_drag_let_go_in_its_first_move_still_sizes_the_pane(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    cx.simulate_resize(gpui::size(px(2400.), px(1600.)));
    open(&chat, &task_id("a"), cx);
    let half = pane_width(cx);
    let from = cx.debug_bounds("agent-pane-line").unwrap().center();
    let to = gpui::point(from.x - px(150.), from.y);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_down(from, left, none);
    cx.simulate_mouse_move(to, left, none);
    cx.simulate_mouse_up(to, left, none);
    frames(cx);
    assert_eq!(pane_width(cx).round(), (half + px(150.)).round());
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
    let (chat, cx) = shown(cx, &fixtures::detached(ChildStatus::Working, &[]));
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

/// [`three`] and a fourth agent, finished: "Research the docs".
fn three_and_finished() -> Scene {
    let mut scene = three();
    let (n, title, model) = ("d", "Research the docs", Some("sonnet"));
    let mut launch = fixtures::launch(n, title, model, State::Finished);
    launch.at_ms += 3;
    scene.rows.push(fixtures::row(4, launch));
    scene.rows.push(fixtures::row(
        5,
        fixtures::report(n, title, model, chasm_model::SubagentOutcome::Finished),
    ));
    scene
        .live
        .tasks
        .push(fixtures::task(n, title, model, State::Finished));
    scene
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

fn middle_click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
    frames(cx);
}

#[gpui::test]
fn closing_the_open_tab_opens_the_next_and_leaves_its_agent_working(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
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

#[gpui::test]
fn a_middle_click_closes_a_tab_and_keeps_the_open_one(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
    let (a, c) = (task_id("a"), task_id("c"));
    open(&chat, &a, cx);
    middle_click(cx, "agent-pane-tab-task-b");
    assert_eq!(opened_task(&chat, cx), Some(a.clone()));
    assert_eq!(tabs(&chat, cx), vec![a.clone(), c.clone()]);
    // On the open tab it closes that one.
    middle_click(cx, "agent-pane-tab-task-a");
    assert_eq!(opened_task(&chat, cx), Some(c.clone()));
    assert_eq!(tabs(&chat, cx), vec![c]);
}

#[gpui::test]
fn closing_the_last_tab_closes_the_pane_and_gives_the_composer_focus(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    open(&chat, &task_id("a"), cx);
    click(cx, "agent-pane-tab-close-task-a");
    assert_eq!(opened_task(&chat, cx), None);
    assert!(!shows(cx, "agent-pane"));
    let focused = cx.update(|window, cx| {
        let composer = chat.read(cx).editor.read(cx).focus_handle(cx);
        composer.is_focused(window)
    });
    assert!(focused);
}

#[gpui::test]
fn a_closed_tab_stays_closed_until_its_agent_is_opened_again(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
    let (a, b, c) = (task_id("a"), task_id("b"), task_id("c"));
    open(&chat, &a, cx);
    middle_click(cx, "agent-pane-tab-task-b");
    // The pane closes and opens again on another agent, as the dock
    // opens one: b's tab stays closed.
    click(cx, "agent-pane-close");
    open(&chat, &c, cx);
    assert_eq!(tabs(&chat, cx), vec![a.clone(), c.clone()]);
    // Opened again, as its card or dock row opens it, it has its tab.
    open(&chat, &b, cx);
    assert_eq!(tabs(&chat, cx), vec![a, b.clone(), c]);
    assert!(shows(cx, "agent-pane-tab-task-b"));
}

#[gpui::test]
fn the_tab_menu_closes_the_others_or_the_finished(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three_and_finished());
    let (a, b, c, d) = (task_id("a"), task_id("b"), task_id("c"), task_id("d"));
    open(&chat, &d, cx);
    assert_eq!(
        tabs(&chat, cx),
        vec![a.clone(), d.clone(), b.clone(), c.clone()]
    );
    // Closing the finished closes the open one: the tab after it opens.
    chat.update_in(cx, |chat, window, cx| {
        chat.close_subagent_tabs(|a| !a.is_live(), window, cx)
    });
    frames(cx);
    assert_eq!(opened_task(&chat, cx), Some(b.clone()));
    assert_eq!(tabs(&chat, cx), vec![a.clone(), b.clone(), c.clone()]);

    // The menu, asked for on b's tab.
    let at = cx.debug_bounds("agent-pane-tab-task-b").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    frames(cx);
    assert!(chat.read_with(cx, |chat, _| chat.agent_pane.menu.is_some()));
    chat.update_in(cx, |chat, window, cx| {
        chat.close_subagent_tabs(|a| a.task.as_ref() != Some(&b), window, cx)
    });
    frames(cx);
    assert_eq!(opened_task(&chat, cx), Some(b.clone()));
    assert_eq!(tabs(&chat, cx), vec![b]);
    assert!(chat.read_with(cx, |chat, _| chat.agent_pane.menu.is_none()));
}
