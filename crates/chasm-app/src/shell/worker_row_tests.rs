//! A worker's row under its lead, which stands for its agent and its
//! worktree. Hovered, it shows the buttons of any session's line over its
//! time, clear of its diff stats and of what a merge or a setup says at its
//! end; rested on, a card of both.

use chasm_protocol::{Action, DiffStat, Row, SessionStatus};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{acted, workspace_events};
use super::*;
use crate::sidebar::model::tests::{id, project, session, worktree};

const BRANCH: &str = "a-worker-branch-too-long-for-the-narrowest-sidebar";

/// A lead, agent 1, and its worker, agent 2, in a worktree of its own,
/// after `change` to the worker's rows and with `more` rows.
fn shown(
    cx: &mut TestAppContext,
    status: SessionStatus,
    change: impl Fn(&mut Row),
    more: Vec<Row>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    // Placed in its worktree, as chasmd does.
    let agent = |n, path: &str, status, parent| {
        let mut row = session(n, path, Some("p"), status);
        if let Row::Session(s) = &mut row {
            s.parent = parent;
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: path.into(),
            });
        }
        row
    };
    let mut worker = agent(2, "/w", status, Some(id(1)));
    let mut checkout = worktree("p", "/w", Some(BRANCH), false);
    change(&mut worker);
    change(&mut checkout);
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        worktree("p", "/lead", Some("lead"), false),
        checkout,
        agent(1, "/lead", SessionStatus::Idle {}, None),
        worker,
    ];
    rows.extend(more);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    assert!(
        part(cx, "worker-branch").is_some(),
        "the worker isn't nested"
    );
    (shell, cx)
}

/// Where the worker's `part` is drawn, if it is.
fn part(cx: &mut VisualTestContext, part: &str) -> Option<Bounds<Pixels>> {
    let selector = format!("{part}-{}", id(2));
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn hover(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

/// Rests the pointer on the start of the worker's row.
fn hover_row(cx: &mut VisualTestContext) {
    let row = part(cx, "agent").expect("the worker has a row");
    hover(cx, point(row.left() + px(6.), row.center().y));
}

fn changed(row: &mut Row) {
    if let Row::Worktree(w) = row {
        w.uncommitted = Some(DiffStat {
            files: 1,
            added: 2,
            deleted: 1,
        });
    }
}

#[gpui::test]
fn a_hovered_worker_offers_its_menu_and_archive(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    assert_eq!((part(cx, "menu"), part(cx, "archive")), (None, None));
    hover_row(cx);
    let menu = part(cx, "menu").expect("no menu button");
    let archive = part(cx, "archive").expect("no Archive button");
    assert!(menu.right() <= archive.left());
    cx.simulate_click(archive.center(), Modifiers::none());
    cx.run_until_parked();
    let archived = acted(cx)
        .into_iter()
        .any(|(_, a)| matches!(a, Action::Archive { session, .. } if session == id(2)));
    assert!(archived, "{:?}", acted(cx));
}

/// Nothing in the row moves between the click and its going, whether
/// chasmd first drops its tab or archives it.
#[gpui::test]
fn an_archived_worker_keeps_its_row_until_it_goes(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    hover_row(cx);
    let parts = ["agent", "menu", "archive", "worker-branch"];
    let before = parts.map(|p| part(cx, p));
    let archive = before[2].expect("no Archive button").center();
    cx.simulate_click(archive, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(parts.map(|p| part(cx, p)), before);
    let mut gone = session(2, "/w", Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut gone {
        s.parent = Some(id(1));
        s.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 1 });
    }
    super::tests::index_delta(cx, 1, vec![chasm_protocol::Op::Upsert(Box::new(gone))]);
    assert_eq!(part(cx, "agent"), None);
}

#[gpui::test]
fn a_working_worker_offers_only_its_menu(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Working {}, |_| {}, vec![]);
    hover_row(cx);
    assert_eq!(part(cx, "archive"), None);
    let menu = part(cx, "menu").expect("no menu button").center();
    cx.simulate_click(menu, Modifiers::none());
    cx.run_until_parked();
    let selected = shell.read_with(cx, |s, _| s.selected());
    assert_ne!(selected, Some(Selection::Agent(id(2))), "the row took it");
}

/// The worktree's stats in both kinds, small enough for a wide sidebar.
fn changed_twice(row: &mut Row) {
    changed(row);
    if let Row::Worktree(w) = row {
        w.branch = Some("fix".into());
        w.base = Some("main".into());
        w.commits = 2;
        w.diff = Some(DiffStat {
            files: 3,
            added: 9,
            deleted: 4,
        });
    }
}

const COMMITTED: &str = "branch-/w";

#[gpui::test]
fn a_hovered_row_s_stats_open_the_changes(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Idle {}, changed_twice, vec![]);
    hover_row(cx);
    let at = cx.debug_bounds(COMMITTED).expect("no committed stat");
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
    let open = shell.read_with(cx, |s, _| s.changes.as_ref().is_some_and(|c| c.open));
    assert!(open, "{:?}", acted(cx));
}
