//! What a session's row shows from the click on its Archive button until it
//! is gone, one update from chasmd at a time, and the same of a terminal's
//! Close.

use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{Disposition, Op, SessionStatus, TerminalKind};
use gpui::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext,
    VisualTestContext, point, px,
};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, acted, id, index_delta, serve_chats, workspace_events};
use super::*;
use crate::sidebar::focus::LineKind;
use crate::sidebar::model::tests::{project, session, terminal, worktree};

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
    cx.run_until_parked();
}

fn agents(ids: &[u8]) -> Vec<Binding> {
    (ids.iter())
        .map(|n| Binding::Agent { session: id(*n) })
        .collect()
}

/// A worktree with agents 1, 2 and 3, a tab each, and `more` rows and tabs.
fn shown(
    cx: &mut TestAppContext,
    more: Vec<Row>,
    tabs: Vec<Binding>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
    ];
    rows.extend((1..4).map(|n| agent(n, false)));
    rows.extend(more);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
    });
    layout(cx, 1, &[agents(&[1, 2, 3]), tabs].concat());
    serve_chats(cx);
    (shell, cx)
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
    cx.run_until_parked();
}

/// Hovers agent `n`'s row, then clicks its Archive button, and answers
/// where that is.
fn archive(cx: &mut VisualTestContext, n: u8) -> gpui::Point<Pixels> {
    let line = row(cx, n)[0].expect("a row");
    let start = point(line.left() + px(6.), line.center().y);
    cx.simulate_mouse_move(start, None, Modifiers::none());
    cx.run_until_parked();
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
    let (shell, cx) = shown(cx, vec![], vec![]);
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
    let (_, cx) = shown(cx, vec![], vec![]);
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
    let (shell, cx) = shown(cx, vec![], vec![]);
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
    let (shell, cx) = shown(cx, vec![], vec![]);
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

#[gpui::test]
fn sessions_archived_together_go_together(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, vec![], vec![]);
    shell.update(cx, |shell, cx| {
        shell.chosen.toggle(id(1), None);
        shell.chosen.toggle(id(2), None);
        shell.focus_act_all(ids(&[1, 2]), FocusOp::Archive, cx);
    });
    cx.run_until_parked();
    let chosen = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.chosen.ids().len());
    assert_eq!(listed(&shell, cx), ids(&[1, 2, 3]));
    assert_eq!(chosen(cx), 2, "they lost their highlight before they went");
    layout(cx, 2, &agents(&[2, 3]));
    assert_eq!(listed(&shell, cx), ids(&[3]));
    let of = |cx: &mut VisualTestContext, n| {
        let session = id::<SessionId>(n);
        archives(cx).into_iter().find(|a| a.1 == session).unwrap().0
    };
    index(cx, 1, agent(1, true));
    let first = of(cx, 1);
    ack(cx, first, done());
    assert_eq!(listed(&shell, cx), ids(&[3]));
    // One chasmd refuses comes back.
    let second = of(cx, 2);
    let reason = Rejection::WorktreeBusy {};
    ack(cx, second, ActResult::Rejected { reason });
    assert_eq!(listed(&shell, cx), ids(&[2, 3]));
    assert_eq!(chosen(cx), 0);
}

#[gpui::test]
fn a_session_in_no_tab_goes_with_its_row(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, vec![], vec![]);
    layout(cx, 2, &agents(&[2, 3]));
    let count =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, cx| s.focus_model(cx).shown().count());
    assert_eq!(count(cx), 3);
    archive(cx, 1);
    assert_eq!(count(cx), 3);
    index(cx, 1, agent(1, true));
    assert_eq!(count(cx), 2);
}

#[gpui::test]
fn a_closed_terminal_goes_with_the_first_word_of_it(cx: &mut TestAppContext) {
    let shell_row = terminal(9, "p", "/repo", TerminalKind::Shell);
    let Row::Terminal(t) = &shell_row else {
        unreachable!()
    };
    let terminal = t.id;
    let (shell, cx) = shown(cx, vec![shell_row], vec![Binding::Terminal { terminal }]);
    let count =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, cx| s.focus_model(cx).shown().count());
    assert_eq!(count(cx), 4);
    shell.update(cx, |shell, cx| shell.close_shell(terminal, cx));
    cx.run_until_parked();
    assert_eq!(count(cx), 4);
    // chasmd drops its row before its tab.
    index_delta(cx, 1, vec![Op::Remove(Key::Terminal { id: terminal })]);
    assert_eq!(count(cx), 3);
}

/// Archiving the session in view shows a chat that isn't loaded. The
/// buttons of the headings and of the other terminals stay meanwhile, and
/// a click on one waits for the chat.
#[gpui::test]
fn headings_and_terminals_keep_their_buttons_while_a_chat_loads(cx: &mut TestAppContext) {
    let shell_row = terminal(9, "p", "/repo", TerminalKind::Shell);
    let Row::Terminal(t) = &shell_row else {
        unreachable!()
    };
    let terminal = t.id;
    let tabs = vec![Binding::Terminal { terminal }];
    let (_, cx) = shown(cx, vec![shell_row], tabs.clone());
    layout(cx, 2, &[tabs.clone(), agents(&[1, 2, 3])].concat());
    serve_chats(cx);
    // Each shows with the pointer on its row.
    let close = format!("close-{terminal}");
    let line = format!("window-{}", id::<WindowId>(29));
    let buttons = |cx: &mut VisualTestContext| {
        [
            (line.as_str(), close.as_str()),
            ("worktree-/repo", "new-agent-/repo"),
            ("worktree-/repo", "new-shell-/repo"),
            ("project-p", "open-branch-p"),
        ]
        .map(|(row, button)| {
            let row = bounds(cx, row.into()).unwrap_or_else(|| panic!("no {row}"));
            let at = point(row.left() + px(30.), row.center().y);
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            bounds(cx, button.into()).unwrap_or_else(|| panic!("no {button}"))
        })
    };
    let before = buttons(cx);
    archive(cx, 3);
    layout(cx, 3, &[tabs, agents(&[1, 2])].concat());
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    assert!(!hub.read_with(cx, |hub, _| hub.state().can_act()));
    let during = buttons(cx);
    assert_eq!(during[1..], before[1..]);
    let closes = |cx: &mut VisualTestContext| {
        (acted(cx).into_iter())
            .filter(|(_, a)| matches!(a, Action::CloseTerminal { .. }))
            .count()
    };
    let at = during[0].center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    press(cx, at, 1);
    assert_eq!(closes(cx), 0, "sent before the app can act");
    serve_chats(cx);
    assert_eq!(closes(cx), 1);
}
