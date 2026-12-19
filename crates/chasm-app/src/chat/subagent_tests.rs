//! Opening a native subagent in the chat's pane: what it holds, what it
//! keeps through updates, and stopping one.

use chasm_model::{ScopeId, SubagentPhase, TaskId};
use chasm_protocol::Action;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px};

use super::ChatView;
use super::tests::{live, mount, serve_live, serve_scope, serve_timeline, session};
use crate::subagents::fixtures::{self, State, one, task_id, three};
use crate::sync::SyncHub;

/// A mounted chat of session 1 showing `scene`.
pub(super) fn shown<'a>(
    cx: &'a mut TestAppContext,
    scene: &fixtures::Scene,
) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    let (host, cx) = mount(cx);
    let chat = cx.update(|_, cx| host.read(cx).left.clone());
    serve_live(cx, vec![(1, scene.snapshot()), (2, live(1, ""))], 0);
    // Every view current, so actions can go.
    serve_timeline(cx, 1, scene.rows.clone());
    serve_timeline(cx, 2, Vec::new());
    (chat, cx)
}

/// The same chat showing `scene` instead, as update `seq` (from 1), with
/// a fresh subscription so its snapshot replaces the last.
pub(super) fn show_scene(scene: &fixtures::Scene, seq: u64, cx: &mut VisualTestContext) {
    serve_live(cx, vec![(1, scene.snapshot())], seq);
    serve_scope(
        cx,
        1,
        ScopeId::Main {},
        300 + seq as u32,
        scene.rows.clone(),
    );
}

/// How many leases hold subagent `task`'s scope.
pub(super) fn holders(cx: &mut VisualTestContext, task: &TaskId) -> usize {
    let topic = super::timeline(session(1), ScopeId::Agent { task: task.clone() });
    cx.update(|_, cx| SyncHub::global(cx).read(cx).holders(&topic))
}

fn open(chat: &Entity<ChatView>, task: &TaskId, cx: &mut VisualTestContext) {
    let task = task.clone();
    chat.update(cx, |chat, cx| chat.open_subagent(task, cx));
    cx.run_until_parked();
}

fn opened(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<TaskId> {
    chat.read_with(cx, |chat, _| chat.subagent_open().cloned())
}

pub(super) fn acted(cx: &mut VisualTestContext) -> Vec<Action> {
    cx.update(|_, cx| {
        SyncHub::global(cx)
            .read(cx)
            .acted()
            .iter()
            .map(|(_, a)| a.clone())
            .collect()
    })
}

#[gpui::test]
fn opening_holds_its_scope_once_and_switching_lets_the_last_go(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &three());
    let (a, b) = (task_id("a"), task_id("b"));
    open(&chat, &a, cx);
    assert_eq!(opened(&chat, cx), Some(a.clone()));
    assert_eq!(holders(cx, &a), 1);
    // Again: nothing more is held.
    open(&chat, &a, cx);
    assert_eq!(holders(cx, &a), 1);
    open(&chat, &b, cx);
    assert_eq!(opened(&chat, cx), Some(b.clone()));
    assert_eq!((holders(cx, &a), holders(cx, &b)), (0, 1));
    chat.update_in(cx, |chat, window, cx| chat.close_subagent(window, cx));
    cx.run_until_parked();
    assert_eq!(opened(&chat, cx), None);
    assert_eq!(holders(cx, &b), 0);
    // Nothing was asked of chasmd: no session, no side chat, no prompt.
    assert_eq!(acted(cx), Vec::<Action>::new());
}

#[gpui::test]
fn the_pane_shows_the_subagents_own_transcript(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    open(&chat, &a, cx);
    serve_scope(
        cx,
        1,
        ScopeId::Agent { task: a.clone() },
        400,
        fixtures::Scene::scope_rows("a", "Reading the dock first."),
    );
    let lines = chat.read_with(cx, |chat, cx| {
        (chat.agent_scope(cx).into_iter())
            .flat_map(|v| v.rows.values())
            .count()
    });
    assert_eq!(lines, 1);
    // The lead's rows don't take the subagent's in.
    let projected = chat.read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| matches!(&r.key, super::RowKey::Item(ScopeId::Agent { .. }, _)))
    });
    assert!(!projected);
}

#[gpui::test]
fn the_open_agent_stays_open_as_it_works_ends_and_its_run_goes(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    open(&chat, &a, cx);
    let phase = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            chat.open_agent(cx).map(|agent| (agent.phase, agent.name()))
        })
    };
    assert_eq!(
        phase(cx),
        Some((SubagentPhase::Working, "Sonnet 5.5".into()))
    );

    // It asks for approval, then finishes and reports.
    serve_live(cx, vec![(1, one(State::NeedsApproval).snapshot())], 1);
    assert_eq!(
        phase(cx),
        Some((SubagentPhase::NeedsApproval, "Sonnet 5.5".into()))
    );
    let finished = one(State::Finished);
    serve_live(cx, vec![(1, finished.snapshot())], 2);
    serve_scope(cx, 1, ScopeId::Main {}, 300, finished.rows.clone());
    assert_eq!(opened(&chat, cx), Some(a.clone()));
    assert_eq!(
        phase(cx),
        Some((SubagentPhase::Finished, "Sonnet 5.5".into()))
    );
    assert_eq!(holders(cx, &a), 1);

    // A later run: its task is gone and its items no longer loaded.
    let later = finished.next_run();
    serve_live(cx, vec![(1, later.snapshot())], 3);
    serve_scope(cx, 1, ScopeId::Main {}, 301, Vec::new());
    assert_eq!(opened(&chat, cx), Some(a.clone()));
    assert_eq!(
        phase(cx),
        Some((SubagentPhase::Finished, "Sonnet 5.5".into()))
    );
}

#[gpui::test]
fn stop_names_the_session_run_and_provider_task(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    assert!(chat.read_with(cx, |chat, cx| chat.can_stop_subagent(&a, cx)));
    chat.update(cx, |chat, cx| chat.stop_subagent(&a, cx));
    cx.run_until_parked();
    assert_eq!(
        acted(cx),
        vec![Action::StopTask {
            session: session(1),
            run: fixtures::RUN,
            task: a.clone(),
        }]
    );
    // On its way, it can't be asked again.
    assert!(!chat.read_with(cx, |chat, cx| chat.can_stop_subagent(&a, cx)));
}

#[gpui::test]
fn a_chat_let_go_lets_go_of_its_open_agent(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, &one(State::Working));
    let a = task_id("a");
    let chat = cx.update(|window, cx| {
        cx.new(|cx| ChatView::new(session(1), super::Mode::ReadOnly, window, cx))
    });
    open(&chat, &a, cx);
    assert_eq!(holders(cx, &a), 1);
    drop(chat);
    // Dropped entities are released once an update ends.
    cx.update(|_, _| {});
    cx.run_until_parked();
    assert_eq!(holders(cx, &a), 0);
}

#[gpui::test]
fn the_dock_and_the_pane_draw_every_state(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Starting));
    for (seq, state) in (1..).zip(State::ALL) {
        let scene = one(state);
        show_scene(&scene, seq, cx);
        open(&chat, &task_id("a"), cx);
        let agents = chat.read_with(cx, |chat, cx| chat.session_subagents(cx));
        assert_eq!(agents.len(), 1, "{state:?}");
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn an_agent_its_report_says_ended_is_not_offered_a_stop(cx: &mut TestAppContext) {
    // The live state lags: the report has landed, the task still runs.
    let mut scene = one(State::Finished);
    scene.live = one(State::Working).live;
    let (chat, cx) = shown(cx, &scene);
    let a = task_id("a");
    assert!(!chat.read_with(cx, |chat, cx| chat.can_stop_subagent(&a, cx)));
    chat.update(cx, |chat, cx| chat.stop_subagent(&a, cx));
    cx.run_until_parked();
    assert_eq!(acted(cx), Vec::<Action>::new());
}

/// What runs in the session is its dock's whichever pane has focus:
/// focus moving from the chat to another pane, as to a terminal split,
/// keeps the agents card and the running command where they were, and
/// the transcript's viewport and scroll with them.
#[gpui::test]
fn the_dock_stays_while_another_pane_has_focus(cx: &mut TestAppContext) {
    use chasm_model::{RunSeq, RunState, TaskKind, TaskState};
    use gpui::Focusable as _;
    let mut scene = one(State::Working);
    scene.live.run = RunState::Running { run: RunSeq(1) };
    scene.live.tasks.push(TaskState {
        backgrounded: true,
        ..TaskState::started(task_id("sh0"), TaskKind::Bash, "cargo test")
    });
    let (chat, cx) = shown(cx, &scene);
    let host = cx.update(|window, _| {
        window
            .root::<super::tests::Host>()
            .flatten()
            .expect("the host")
    });
    let chat_focus = chat.read_with(cx, |chat, cx| chat.editor.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&chat_focus, cx));
    let frame = |cx: &mut VisualTestContext| {
        chat.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        super::find::tests::frames(cx);
        let agents = cx.debug_bounds("agents-dock-header");
        let tasks = cx.debug_bounds("running-tasks");
        let list = chat.read_with(cx, |chat, _| {
            (chat.list.viewport_bounds(), chat.list.logical_scroll_top())
        });
        (agents, tasks, list)
    };
    let focused = frame(cx);
    assert!(focused.0.is_some(), "no agents card with the chat focused");
    assert!(
        focused.1.is_some(),
        "no running command with the chat focused"
    );

    // The host makes the chat read-only as another pane takes the keys.
    let elsewhere = host.read_with(cx, |host, _| host.focus.clone());
    cx.update(|window, cx| window.focus(&elsewhere, cx));
    chat.update(cx, |chat, cx| chat.set_mode(super::Mode::ReadOnly, cx));
    assert!(!cx.update(|window, _| chat_focus.is_focused(window)));
    let unfocused = frame(cx);
    assert_eq!(unfocused.0, focused.0, "the agents card moved or went");
    assert_eq!(unfocused.1, focused.1, "the running command moved or went");
    assert_eq!(
        unfocused.2.0, focused.2.0,
        "the transcript's viewport changed"
    );
    assert_eq!(unfocused.2.1, focused.2.1, "the transcript scrolled");

    chat.update(cx, |chat, cx| chat.set_mode(super::Mode::Active, cx));
    assert_eq!(frame(cx).0, focused.0);
}

#[gpui::test]
fn a_narrow_dock_row_keeps_its_clock_inside(cx: &mut TestAppContext) {
    let (_chat, cx) = shown(cx, &one(State::Working));
    let key = task_id("a").0;
    let row_id: &'static str = format!("agents-dock-row-{key}").leak();
    let elapsed_id: &'static str = format!("agents-dock-elapsed-{key}").leak();
    for width in [1200., 420., 300.] {
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let row = cx.debug_bounds(row_id).unwrap();
        let elapsed = cx.debug_bounds(elapsed_id).unwrap();
        assert!(
            elapsed.right() <= row.right() - px(8.),
            "at {width}: clock {elapsed:?} leaves row {row:?}"
        );
    }
}
