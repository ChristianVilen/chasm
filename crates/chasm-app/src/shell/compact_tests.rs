//! `sidebar.compact_worktrees`: a worktree with one agent is one row, which
//! stands for both.

use chasm_protocol::{Row, SessionStatus};
use gpui::{Bounds, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_toggle::tests::load_rows;
use super::sidebar_view::tests::index_events;
use super::tests::{theme_app_config, workspace_events};
use super::*;
use crate::sidebar::model::tests::{id, project, session, worktree};

fn mount(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = super::sidebar_view::tests::mount(cx);
    cx.update(|_, cx| {
        crate::shell::init(cx);
        chasm_ui::menu::init(cx);
    });
    (shell, cx)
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

fn load(cx: &mut VisualTestContext, seq: u64, compact: bool, rows: Vec<Row>) {
    let mut config = theme_app_config(Default::default(), Default::default(), Default::default());
    config.compact_worktrees = compact;
    load_rows(cx, seq, "{}", Some(config), rows);
}

/// Shows `rows` to an app that can act, with the setting on.
fn shown(cx: &mut TestAppContext, rows: Vec<Row>) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.compact_worktrees = true;
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn at(cx: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn line(cx: &mut VisualTestContext, n: u8) -> Bounds<Pixels> {
    at(cx, format!("agent-{}", id(n))).expect("the agent has a row")
}

#[gpui::test]
fn a_worktree_with_one_agent_is_one_row_while_the_setting_is_on(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    let heading = |cx: &mut VisualTestContext, path| at(cx, format!("worktree-{path}"));
    let under = |cx: &mut VisualTestContext, path| at(cx, format!("compact-branch-{path}"));
    load(cx, 0, false, rows());
    let before = line(cx, 1);
    assert!(heading(cx, "/told").is_some());

    load(cx, 1, true, rows());
    for path in ["/told", "/other"] {
        assert_eq!(heading(cx, path), None, "{path}");
    }
    // Each names its branch, whatever its title says.
    for (n, path) in [(1, "/told"), (2, "/other")] {
        let branch = under(cx, path).expect("a second line");
        assert!(line(cx, n).contains(&branch.center()), "{path}");
    }
    assert_eq!(line(cx, 1).size, line(cx, 2).size);

    // The heading of two agents starts where a compact row does, and its
    // agents further in.
    let two = heading(cx, "/two").expect("two agents have a heading");
    assert!((two.left() - line(cx, 1).left()).abs() <= px(1.));
    assert!(line(cx, 3).left() >= two.left() + px(15.));

    load(cx, 2, false, rows());
    assert_eq!(line(cx, 1), before);
}

#[gpui::test]
fn a_second_agent_brings_the_heading_back(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    load(cx, 0, true, rows());
    let row = line(cx, 1);
    assert_eq!(at(cx, "worktree-/told".into()), None);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        let second = vec![agent(5, "/told", "Another", None)];
        hub.apply_events(index_events(index, false, 1, second), cx);
    });
    cx.run_until_parked();
    assert!(at(cx, "worktree-/told".into()).is_some());
    // Still with the setting on: its agents are further in.
    assert!(line(cx, 1).left() >= row.left() + px(15.));
}

#[gpui::test]
fn a_compact_leads_workers_fold_from_its_row(cx: &mut TestAppContext) {
    let mut rows = rows();
    rows.push(worktree("p", "/w", Some("worker"), false));
    rows.push(agent(5, "/w", "Work", Some(id(1))));
    let (_, cx) = shown(cx, rows);
    let worker = line(cx, 5);
    assert!(worker.left() > line(cx, 1).left());
    let fold = at(cx, format!("workers-fold-{}", id(1))).expect("the row folds its workers");
    assert!(line(cx, 1).contains(&fold.center()));
    let open = line(cx, 1);
    cx.simulate_click(fold.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(at(cx, format!("agent-{}", id(5))), None);

    // The row keeps its size, with the badge in it, on the branch's line.
    let row = line(cx, 1);
    assert_eq!(row.size, open.size);
    let badge = at(cx, format!("workers-badge-{}", id(1))).expect("folded, it counts them");
    let branch = at(cx, "compact-branch-/told".into()).unwrap();
    assert!(row.right() >= badge.right() && row.bottom() >= badge.bottom());
    assert!(badge.top() >= branch.top());
    cx.simulate_click(badge.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(at(cx, format!("agent-{}", id(5))).is_some());
}

#[gpui::test]
fn a_compact_rows_menu_leads_to_its_worktrees(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, rows());
    let items = |n: u8, cx: &mut VisualTestContext| {
        let row = line(cx, n);
        cx.simulate_mouse_down(
            point(row.left() + px(6.), row.center().y),
            MouseButton::Right,
            Modifiers::none(),
        );
        cx.run_until_parked();
        let picks = shell.update(cx, |s, cx| {
            let menu = s.menu.as_ref().expect("a menu opens");
            let picks = s.menu_items(menu, cx).unwrap().into_iter();
            let picks: Vec<_> = picks.filter_map(|i| i.action).collect();
            s.menu = None;
            cx.notify();
            picks
        });
        cx.run_until_parked();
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

#[gpui::test]
fn the_guides_of_subagents_and_workers_are_one_line(cx: &mut TestAppContext) {
    let mut lead = agent(1, "/told", "Run in terminal button", None);
    if let Row::Session(s) = &mut lead {
        s.subagents = vec![chasm_protocol::SubagentSummary {
            task: chasm_model::TaskId("t".into()),
            item: None,
            title: "Test it".into(),
            model: None,
            started_ms: None,
            needs_approval: false,
        }];
    }
    let (_, cx) = mount(cx);
    let rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/told", Some("run-in-terminal"), false),
        worktree("p", "/w", Some("worker"), false),
        lead,
        agent(5, "/w", "Work", Some(id(1))),
    ];
    load(cx, 0, true, rows);
    let rail = at(cx, format!("subagents-{}", id(1))).expect("the subagent has a row");
    let guide = at(cx, "worker-guide-/w".into()).expect("the worker has a guide");
    assert_eq!(rail.left(), guide.left());
    assert!((rail.bottom() - guide.top()).abs() < px(0.5));
}
