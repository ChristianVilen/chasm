//! Rows of the sidebar easing in and out as they come, go and fold.

use std::time::Duration;

use chasm_client::{ConnState, Event};
use chasm_protocol::{Row, SessionStatus};
use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, px};

use super::sidebar_toggle::tests::load_rows;
use super::sidebar_view::tests::{EASES, index_events};
use super::tests::theme_app_config;
use super::*;
use crate::fixtures::{id, project, session, worktree};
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
fn connect(cx: &mut VisualTestContext, rows: Vec<Row>) {
    let mut config = theme_app_config(Default::default(), Default::default(), Default::default());
    config.compact_worktrees = false;
    config.sidebar_motion = true;
    load_rows(cx, 0, "{}", Some(config), rows);
}

/// An agent that starts in the first worktree.
fn start(cx: &mut VisualTestContext, seq: u64, n: u8) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, seq, vec![agent(n, "/one")]), cx);
    });
    cx.run_until_parked_with_frame();
}

/// Two worktrees with an agent each, as an app in use shows them.
fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = super::sidebar_view::tests::mount(cx);
    let cx = &mut window_cx;
    cx.update(|_, cx| crate::shell::init(cx));
    connect(
        cx,
        vec![
            project("p", "Repo", "/repo"),
            worktree("p", "/one", Some("one"), false),
            worktree("p", "/two", Some("two"), false),
            agent(1, "/one"),
            agent(2, "/two"),
        ],
    );
    EASES.set(true);
    (shell, window_cx)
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
    cx.run_until_parked_with_frame();
}

fn moving(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |s, cx| s.sidebar.as_ref().unwrap().0.read(cx).moving())
}

#[gpui::test]
fn a_line_that_comes_makes_its_room_and_one_that_goes_gives_it_up(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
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
    cx.run_until_parked_with_frame();
    assert!(moving(&shell, cx));
    settle(&shell, cx);
    assert_eq!(at(cx, &format!("agent-{}", id(1))), None);
    shell.update(cx, |s, cx| {
        s.sidebar_event(sidebar::SidebarEvent::ToggleFold(ProjectId("p".into())), cx)
    });
    cx.run_until_parked_with_frame();
    settle(&shell, cx);
    assert_eq!(top(cx, 2), after);
}

#[gpui::test]
fn a_reconnect_or_reduced_motion_shows_rows_at_once(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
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
    cx.run_until_parked_with_frame();
    assert!(!moving(&shell, cx));
    assert!(at(cx, &format!("agent-{}", id(3))).is_some());

    cx.update(|_, cx| cx.set_reduce_motion(true));
    start(cx, 2, 4);
    assert!(!moving(&shell, cx));
    assert!(at(cx, &format!("agent-{}", id(4))).is_some());
}

#[gpui::test]
fn rows_that_change_places_glide_there_and_then_nothing_draws(cx: &mut TestAppContext) {
    use super::sidebar_view::tests::ROWS;
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    let mut later = agent(2, "/two");
    if let Row::Session(s) = &mut later {
        s.last_activity_ms = 1_000_000;
        s.changed_ms = Some(1_000_000);
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 1, vec![later]), cx);
    });
    cx.run_until_parked_with_frame();
    settle(&shell, cx);
    let (first, second) = (top(cx, 1), top(cx, 2));
    assert!(first < second);

    let sort = |sort, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| s.set_sidebar_sort(sort, cx));
        cx.run_until_parked_with_frame();
    };
    sort(chasm_config::SidebarSort::Activity, cx);
    assert!(top(cx, 2) > first + px(5.), "it is still on its way");
    std::thread::sleep(crate::sidebar::motion::GLIDE);
    redraw(&shell, cx);
    assert_eq!((top(cx, 2), top(cx, 1)), (first, second));

    let drawn = ROWS.get();
    for _ in 0..3 {
        cx.run_until_parked_with_frame();
    }
    assert_eq!(ROWS.get(), drawn, "at rest it asks for no frames");

    cx.update(|_, cx| cx.set_reduce_motion(true));
    sort(chasm_config::SidebarSort::Manual, cx);
    assert_eq!((top(cx, 1), top(cx, 2)), (first, second));

    cx.update(|_, cx| cx.set_reduce_motion(false));
    crate::sidebar::motion::set_on(false);
    sort(chasm_config::SidebarSort::Activity, cx);
    assert_eq!((top(cx, 2), top(cx, 1)), (first, second), "turned off");
}

#[gpui::test]
fn the_project_in_focus_stays_in_view_as_the_others_fold_away(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    let mut mine = agent(3, "/three");
    if let Row::Session(s) = &mut mine {
        s.project = Some(ProjectId("q".into()));
        s.worktree = Some(chasm_protocol::WorktreeRef {
            project: ProjectId("q".into()),
            path: "/three".into(),
        });
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        let rows = vec![
            project("q", "Zed", "/zed"),
            worktree("q", "/three", Some("three"), false),
            mine,
        ];
        hub.apply_events(index_events(index, false, 1, rows), cx);
    });
    cx.run_until_parked_with_frame();
    shell.update(cx, |s, cx| {
        s.worktree = Some(chasm_protocol::WorktreeRef {
            project: ProjectId("q".into()),
            path: "/three".into(),
        });
        cx.notify();
    });
    cx.run_until_parked_with_frame();
    settle(&shell, cx);
    let whole = top(cx, 3);
    assert!(whole > top(cx, 2));

    let focus = |on, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| s.set_focused(on, cx));
        cx.run_until_parked_with_frame();
    };
    let done = |cx: &mut VisualTestContext| {
        std::thread::sleep(crate::sidebar::motion::FOCUS);
        redraw(&shell, cx);
        assert!(!moving(&shell, cx));
    };
    focus(true, cx);
    let starts = top(cx, 3);
    assert!(moving(&shell, cx));
    done(cx);
    let alone = top(cx, 3);
    assert!(
        alone < starts && starts <= whole,
        "{alone:?} {starts:?} {whole:?}"
    );
    focus(false, cx);
    let back = top(cx, 3);
    assert!(back < whole, "it makes its way back");
    done(cx);
    assert_eq!(top(cx, 3), whole);

    crate::sidebar::motion::set_on(false);
    focus(true, cx);
    assert!(!moving(&shell, cx), "turned off");
    assert_eq!(top(cx, 3), alone);
}
