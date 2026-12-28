//! `sidebar.compact_worktrees`: a worktree with one agent is one row, which
//! stands for both.

use chasm_protocol::{Row, SessionStatus};
use gpui::{Bounds, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::index_events;
use super::tests::workspace_events;
use super::*;
use crate::sidebar::model::tests::{id, project, session, worktree};

fn mount(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = super::sidebar_view::tests::mount(cx);
    let cx = &mut window_cx;
    cx.update(|_, cx| {
        crate::shell::init(cx);
        chasm_ui::menu::init(cx);
    });
    (shell, window_cx)
}

fn agent(n: u8, path: &str, title: &str, parent: Option<SessionId>) -> Row {
    let mut row = session(n, path, Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut row {
        s.title = Some(title.into());
        s.parent = parent;
        s.worktree = Some(place(path));
    }
    row
}

fn place(path: &str) -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: path.into(),
    }
}

/// `/told` and `/other` have one agent each, the first with a title that
/// says its branch, and `/two` has two.
fn rows() -> Vec<Row> {
    vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        worktree("p", "/told", Some("run-in-terminal"), false),
        worktree("p", "/other", Some("at-menu-speed"), false),
        worktree("p", "/two", Some("split-diff"), false),
        agent(1, "/told", "Run in terminal button", None),
        agent(2, "/other", "Fix autocomplete lag", None),
        agent(3, "/two", "Select text", None),
        agent(4, "/two", "Review it", None),
    ]
}

/// Shows `rows` to an app that can act, with the setting on.
fn shown(cx: &mut TestAppContext, rows: Vec<Row>) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked_with_frame();
    shell.update(cx, |s, cx| {
        s.compact_worktrees = true;
        cx.notify();
    });
    cx.run_until_parked_with_frame();
    (shell, window_cx)
}

fn at(cx: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn line(cx: &mut VisualTestContext, n: u8) -> Bounds<Pixels> {
    at(cx, format!("agent-{}", id(n))).expect("the agent has a row")
}

#[gpui::test]
fn a_compact_rows_menu_leads_to_its_worktrees(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, rows());
    let cx = &mut cx;
    let items = |n: u8, cx: &mut VisualTestContext| {
        let row = line(cx, n);
        cx.simulate_mouse_down(
            point(row.left() + px(6.), row.center().y),
            MouseButton::Right,
            Modifiers::none(),
        );
        cx.run_until_parked_with_frame();
        let picks = shell.update(cx, |s, cx| {
            let menu = s.menu.as_ref().expect("a menu opens");
            let picks = s.menu_items(menu, cx).unwrap().into_iter();
            let picks: Vec<_> = picks.filter_map(|i| i.action).collect();
            s.menu = None;
            cx.notify();
            picks
        });
        cx.run_until_parked_with_frame();
        picks
    };
    let one = items(1, cx);
    for pick in [
        menu::Pick::NewAgentIn(place("/told")),
        menu::Pick::NewShellIn(place("/told")),
        menu::Pick::WorktreeMenu(place("/told")),
    ] {
        assert!(one.contains(&pick), "{pick:?}");
    }
    let two = items(3, cx);
    assert!(!two.contains(&menu::Pick::WorktreeMenu(place("/two"))));
}
