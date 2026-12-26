//! What a click on a project's heading does, on the heading itself and on
//! the buttons in it.

use chasm_model::config::GithubLevel;
use chasm_protocol::{
    AttentionRank, AttentionReason, EffectiveAttention, ProjectGithub, Row, ServerMsg,
    SessionStatus, TopicSnapshot,
};
use gpui::{
    Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, TestAppContext,
    VisualTestContext, point, px,
};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{acted, workspace_events};
use super::*;
use crate::sidebar::model::tests::{project, session, worktree};

const HEADING: &str = "project-p";
const BARE: &str = "project-q";

/// Project `p`, with two agents waiting on the user and GitHub issues, its
/// worktree in view, and `q`, whose one worktree is quiet, so that nothing
/// is listed under its heading.
fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    cx.update(|_, cx| chasm_ui::menu::init(cx));
    let mut rows = vec![
        project("p", "acme", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        session(1, "/repo", Some("p"), SessionStatus::Blocked {}),
        session(2, "/repo", Some("p"), SessionStatus::Blocked {}),
        project("q", "beacon", "/q"),
        worktree("q", "/q", Some("topic"), false),
    ];
    if let Row::Project(p) = &mut rows[0] {
        p.github = Some(ProjectGithub {
            url: "https://github.com/acme/app".into(),
            choice: None,
            level: Some(GithubLevel::Everything),
            new_issues: 2,
            new_prs: 0,
            open_issues: 2,
            open_prs: 0,
        });
    }
    for row in &mut rows {
        if let Row::Session(s) = row {
            s.effective_attention = Some(EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason: AttentionReason::Question {},
                cause_id: "q".into(),
                cause_ms: 1,
            });
        }
    }
    let mut workspace = workspace_events(cx, 0, vec![]);
    for event in &mut workspace {
        if let chasm_client::Event::Topic {
            msg: ServerMsg::Snapshot { body, .. },
            ..
        } = event
            && let TopicSnapshot::Workspace {
                sidebar_projects, ..
            } = body
        {
            *sidebar_projects = vec![id("p"), id("q")];
        }
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    shell.update(cx, |shell, cx| {
        shell.worktree = Some(WorktreeRef {
            project: id("p"),
            path: "/repo".into(),
        });
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn id(project: &str) -> ProjectId {
    ProjectId(project.into())
}

fn folded(shell: &Entity<Shell>, cx: &mut VisualTestContext, project: &str) -> bool {
    shell.read_with(cx, |s, _| s.folds.is_folded(&id(project)))
}

fn center(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Point<Pixels> {
    (cx.debug_bounds(selector))
        .unwrap_or_else(|| panic!("no {selector}"))
        .center()
}

fn click(cx: &mut VisualTestContext, position: gpui::Point<Pixels>, click_count: usize) {
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(MouseDownEvent {
        position,
        click_count,
        ..Default::default()
    });
    cx.simulate_event(MouseUpEvent {
        position,
        click_count,
        ..Default::default()
    });
    cx.run_until_parked();
}

/// The layout changes asked of chasmd: what going anywhere sends.
fn moves(cx: &mut VisualTestContext) -> usize {
    (acted(cx).iter())
        .filter(|(_, a)| matches!(a, Action::Layout(_)))
        .count()
}

#[gpui::test]
fn each_click_folds_or_unfolds_the_project_in_view(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let before = moves(cx);
    let heading = cx.debug_bounds(HEADING).unwrap();
    let name = point(heading.left() + px(40.), heading.center().y);
    for at in [name, center(cx, "fold-p")] {
        // The second press of a double click is a click like the first.
        click(cx, at, 1);
        assert!(folded(&shell, cx, "p"));
        click(cx, at, 2);
        assert!(!folded(&shell, cx, "p"));
    }
    click(cx, name, 1);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    assert!(folded(&shell, cx, "p"), "it stays folded");
    assert_eq!(moves(cx), before);
    let current = shell.read_with(cx, |s, _| s.current_project());
    assert_eq!(current, Some(id("p")));
}

#[gpui::test]
fn the_buttons_in_a_heading_leave_its_fold_alone(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let heading = center(cx, HEADING);
    click(cx, heading, 1);
    // The branch button is last, as what it opens stays over the heading.
    for button in ["needs-p", "github-p", "open-branch-p"] {
        cx.simulate_mouse_move(heading, None, Modifiers::none());
        cx.run_until_parked();
        let at = center(cx, button);
        for click_count in [1, 2] {
            click(cx, at, click_count);
            assert!(folded(&shell, cx, "p"), "{button}");
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_click_on_a_project_with_nothing_to_fold_goes_to_it(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let before = moves(cx);
    let at = center(cx, BARE);
    click(cx, at, 1);
    assert!(!folded(&shell, cx, "q"));
    assert_eq!(moves(cx), before + 1);
    let last = (acted(cx).into_iter().rev()).find(|(_, a)| matches!(a, Action::Layout(_)));
    assert!(
        matches!(&last, Some((_, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })))
            if worktree.project == id("q")),
        "{last:?}"
    );
    // It shows before chasmd answers.
    let current = shell.read_with(cx, |s, _| s.current_project());
    assert_eq!(current, Some(id("q")));
}

#[gpui::test]
fn dragging_a_project_leaves_its_fold_alone(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let from = center(cx, HEADING);
    // Let go over the other project, then back on its own heading.
    for to in [center(cx, BARE), from] {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for position in [from + point(px(0.), px(12.)), to] {
            cx.simulate_event(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
        }
        assert!(cx.update(|_, cx| cx.has_active_drag()));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(!folded(&shell, cx, "p"));
    }
}
