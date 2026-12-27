//! Rows of the sidebar easing in and out as they come, go and fold.

use std::time::Duration;

use chasm_client::{ConnState, Event};
use chasm_protocol::{Row, SessionStatus};
use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, px};

use super::sidebar_toggle::tests::load_rows;
use super::sidebar_view::tests::{EASES, index_events};
use super::tests::theme_app_config;
use super::*;
use crate::sidebar::model::tests::{id, project, session, worktree};
use crate::style::motion;

fn agent(n: u8, path: &str) -> Row {
    let mut row = session(n, path, Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut row {
        s.title = Some(format!("Agent {n}"));
        s.worktree = Some(chasm_protocol::WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        });
    }
    row
}

/// Everything there is, as the first connection sends it.
fn connect(cx: &mut VisualTestContext, compact: bool, rows: Vec<Row>) {
    let mut config = theme_app_config(Default::default(), Default::default(), Default::default());
    config.compact_worktrees = compact;
    load_rows(cx, 0, "{}", Some(config), rows);
}

/// An agent that starts in the first worktree.
fn start(cx: &mut VisualTestContext, seq: u64, n: u8) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, seq, vec![agent(n, "/one")]), cx);
    });
    cx.run_until_parked();
}

/// Two worktrees with an agent each, as an app in use shows them.
fn shown(cx: &mut TestAppContext, compact: bool) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = super::sidebar_view::tests::mount(cx);
    cx.update(|_, cx| crate::shell::init(cx));
    connect(
        cx,
        compact,
        vec![
            project("p", "Repo", "/repo"),
            worktree("p", "/one", Some("one"), false),
            worktree("p", "/two", Some("two"), false),
            agent(1, "/one"),
            agent(2, "/two"),
        ],
    );
    EASES.set(true);
    (shell, cx)
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(selector.to_owned().leak())
}

fn top(cx: &mut VisualTestContext, n: u8) -> Pixels {
    at(cx, &format!("agent-{}", id(n)))
        .expect("the agent has a row")
        .top()
}

/// Draws the sidebar as it is once nothing in it moves any more.
fn settle(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    std::thread::sleep(motion::ROWS + Duration::from_millis(20));
    redraw(shell, cx);
}

fn redraw(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let sidebar = shell.read_with(cx, |s, _| s.sidebar.as_ref().unwrap().0.clone());
    sidebar.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

fn moving(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |s, cx| s.sidebar.as_ref().unwrap().0.read(cx).moving())
}

#[gpui::test]
fn a_line_that_comes_makes_its_room_and_one_that_goes_gives_it_up(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, false);
    assert!(!moving(&shell, cx), "what was loaded doesn't ease in");
    let before = top(cx, 2);

    start(cx, 1, 3);
    assert!(moving(&shell, cx));
    settle(&shell, cx);
    assert!(!moving(&shell, cx));
    let after = top(cx, 2);
    assert!(
        after > before + px(20.),
        "{after:?} is a line under {before:?}"
    );

    // Folded, the project's rows leave nothing behind.
    shell.update(cx, |s, cx| {
        s.sidebar_event(sidebar::SidebarEvent::ToggleFold(ProjectId("p".into())), cx)
    });
    cx.run_until_parked();
    assert!(moving(&shell, cx));
    settle(&shell, cx);
    assert_eq!(at(cx, &format!("agent-{}", id(1))), None);
    shell.update(cx, |s, cx| {
        s.sidebar_event(sidebar::SidebarEvent::ToggleFold(ProjectId("p".into())), cx)
    });
    cx.run_until_parked();
    settle(&shell, cx);
    assert_eq!(top(cx, 2), after);
}

#[gpui::test]
fn a_row_makes_room_for_its_heading(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, true);
    let left =
        |cx: &mut VisualTestContext| at(cx, &format!("agent-{}", id(1))).expect("a row").left();
    let row = left(cx);
    start(cx, 1, 3);
    assert!(moving(&shell, cx));
    settle(&shell, cx);
    assert!(at(cx, "worktree-/one").is_some());
    assert!(left(cx) >= row + px(15.));
}

#[gpui::test]
fn a_reconnect_or_reduced_motion_shows_rows_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, false);
    // A fresh snapshot, as another connection sends.
    let rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/one", Some("one"), false),
        agent(1, "/one"),
        agent(3, "/one"),
    ];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(vec![Event::State(ConnState::Disconnected)], cx);
        hub.apply_events(index_events(index, true, 1, rows), cx);
    });
    cx.run_until_parked();
    assert!(!moving(&shell, cx));
    assert!(at(cx, &format!("agent-{}", id(3))).is_some());

    cx.update(|_, cx| cx.set_reduce_motion(true));
    start(cx, 2, 4);
    assert!(!moving(&shell, cx));
    assert!(at(cx, &format!("agent-{}", id(4))).is_some());
}
