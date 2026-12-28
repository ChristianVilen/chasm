//! What a session's row shows from the click on its Archive button until it
//! is gone, one update from chasmd at a time, and the same of a terminal's
//! Close.

use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{Disposition, Op, SessionStatus};
use gpui::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext,
    VisualTestContext, point, px,
};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, acted, id, index_delta, serve_chats, workspace_events};
use super::*;
use crate::sidebar::focus::LineKind;
use crate::sidebar::model::tests::{project, session, worktree};

fn repo() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/repo".into(),
    }
}

fn agent(n: u8, archived: bool) -> Row {
    let mut row = session(n, "/repo", Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut row {
        s.worktree = Some(repo());
        s.disposition = archived.then_some(Disposition::Archived { since_ms: 1 });
    }
    row
}

/// The layout in which `tabs` each show one thing, the first selected.
fn layout(cx: &mut VisualTestContext, rev: u64, tabs: &[Binding]) {
    let mut layout = WorktreeLayout::new(repo(), LayoutRev(rev));
    for tab in tabs {
        let n = match tab {
            Binding::Agent { session } => (1..9).find(|n| id::<SessionId>(*n) == *session),
            Binding::Terminal { .. } => Some(9),
        };
        let n = n.unwrap();
        (layout.open_window(id(20 + n), id(40 + n), tab.clone(), None, true)).unwrap();
    }
    let selected = WorkspaceSelection {
        rev: LayoutRev(rev),
        worktree: Some(repo()),
    };
    let rows = vec![
        Row::WorktreeLayout(layout),
        Row::WorkspaceSelection(selected),
    ];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let events = workspace_events(cx, rev - 1, rows);
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
}

fn agents(ids: &[u8]) -> Vec<Binding> {
    (ids.iter())
        .map(|n| Binding::Agent { session: id(*n) })
        .collect()
}

/// A worktree with agents 1, 2 and 3, a tab each.
fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
    ];
    rows.extend((1..4).map(|n| agent(n, false)));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
    });
    layout(cx, 1, &agents(&[1, 2, 3]));
    serve_chats(cx);
    (shell, window_cx)
}

fn bounds(cx: &mut VisualTestContext, name: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(name.into_boxed_str()))
}

/// Where agent `n`'s row, its menu button and its Archive button are.
fn row(cx: &mut VisualTestContext, n: u8) -> [Option<Bounds<Pixels>>; 3] {
    ["agent", "menu", "archive"].map(|part| bounds(cx, format!("{part}-{}", id::<SessionId>(n))))
}

/// The agents with a line, in order; none may be marked as in no tab.
fn listed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<SessionId> {
    shell.read_with(cx, |shell, cx| {
        (shell.focus_model(cx).shown())
            .filter_map(|line| match &line.kind {
                LineKind::Agent(a) => {
                    assert!(!a.detached, "{} shows as in no tab", a.id);
                    Some(a.id)
                }
                _ => None,
            })
            .collect()
    })
}

fn ids(ids: &[u8]) -> Vec<SessionId> {
    ids.iter().map(|n| id(*n)).collect()
}

fn archives(cx: &mut VisualTestContext) -> Vec<(ActionId, SessionId)> {
    (acted(cx).into_iter())
        .filter_map(|(action, a)| match a {
            Action::Archive { session, .. } => Some((action, session)),
            _ => None,
        })
        .collect()
}

fn press(cx: &mut VisualTestContext, at: gpui::Point<Pixels>, click_count: usize) {
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    cx.simulate_event(MouseDownEvent {
        button,
        position: at,
        modifiers,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button,
        position: at,
        modifiers,
        click_count,
    });
    cx.run_until_parked_with_frame();
}

/// Hovers agent `n`'s row, then clicks its Archive button, and answers
/// where that is.
fn archive(cx: &mut VisualTestContext, n: u8) -> gpui::Point<Pixels> {
    let line = row(cx, n)[0].expect("a row");
    let start = point(line.left() + px(6.), line.center().y);
    cx.simulate_mouse_move(start, None, Modifiers::none());
    cx.run_until_parked_with_frame();
    let at = row(cx, n)[2].expect("an Archive button").center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    press(cx, at, 1);
    at
}

fn done() -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: None,
    }
}

fn index(cx: &mut VisualTestContext, seq: u64, row: Row) {
    index_delta(cx, seq, vec![Op::Upsert(Box::new(row))]);
}

#[gpui::test]
fn an_archived_row_stays_as_it_was_and_goes_once(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    let first = row(cx, 1)[0];
    let at = archive(cx, 1);
    // On its way: the row and its buttons are where they were.
    let [line, menu, button] = row(cx, 1);
    assert_eq!(line, first);
    assert!(menu.is_some());
    assert!(button.unwrap().contains(&at));
    assert_eq!(listed(&shell, cx), ids(&[1, 2, 3]));
    // Out of its tab, it is gone, and the next is in its place, hovered.
    layout(cx, 2, &agents(&[2, 3]));
    assert_eq!(listed(&shell, cx), ids(&[2, 3]));
    let next = row(cx, 2);
    assert_eq!(next[0], first);
    assert!(next[1].is_some() && next[2].unwrap().contains(&at));
    // The rest of the answer changes nothing.
    index(cx, 1, agent(1, true));
    assert_eq!(listed(&shell, cx), ids(&[2, 3]));
    assert_eq!(row(cx, 2), next);
    let (action, _) = archives(cx)[0];
    ack(cx, action, done());
    assert_eq!(listed(&shell, cx), ids(&[2, 3]));
    assert_eq!(row(cx, 2), next);
}

/// Archiving the session in view shows the next one's chat, which isn't
/// loaded: the row now under the pointer has its buttons all the same, and
/// a click on one waits for the chat.
#[gpui::test]
fn the_next_row_keeps_its_buttons_while_a_chat_loads(cx: &mut TestAppContext) {
    let (_, mut cx) = shown(cx);
    let cx = &mut cx;
    archive(cx, 3);
    layout(cx, 2, &agents(&[1, 2]));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    assert!(!hub.read_with(cx, |hub, _| hub.state().can_act()));
    let at = archive(cx, 2);
    assert!(row(cx, 2)[2].unwrap().contains(&at));
    assert_eq!(archives(cx).len(), 1, "sent before the app can act");
    serve_chats(cx);
    assert_eq!(archives(cx).last().unwrap().1, id::<SessionId>(2));
}

#[gpui::test]
fn a_refused_archive_leaves_its_row_and_says_why(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    archive(cx, 1);
    let before = row(cx, 1);
    let (action, _) = archives(cx)[0];
    let reason = Rejection::WorktreeBusy {};
    ack(cx, action, ActResult::Rejected { reason });
    assert_eq!(listed(&shell, cx), ids(&[1, 2, 3]));
    assert_eq!(row(cx, 1), before);
    let notice = shell.read_with(cx, |s, _| s.actions_shown.notice.clone());
    assert!(notice.unwrap().contains("Couldn't archive"));
}

#[gpui::test]
fn a_double_click_archives_one_session(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    // While the first is on its way.
    let at = archive(cx, 1);
    press(cx, at, 2);
    assert_eq!(archives(cx).len(), 1);
    // And once the next row is under the pointer.
    layout(cx, 2, &agents(&[2, 3]));
    press(cx, at, 3);
    assert_eq!(archives(cx).len(), 1);
    assert_eq!(listed(&shell, cx), ids(&[2, 3]));
    // A click of its own archives that one.
    press(cx, at, 1);
    assert_eq!(archives(cx).last().unwrap().1, id::<SessionId>(2));
}
