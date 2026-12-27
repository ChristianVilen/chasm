//! Who the changes panel is told can get its comments, and the chat started
//! for them, on this machine and on a server.

use chasm_protocol::Disposition;
use gpui::{TestAppContext, VisualTestContext};

use super::machines_tests::{Machines, mount, server};
use super::*;
use crate::changes::ChangesView;
use crate::changes::tests::recipient::{goes_to, listed_now, save_comment};
use crate::sidebar::model::tests::id as sid;

fn checkout() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/p".into(),
    }
}

/// A chat in the checkout.
fn titled(n: u8, title: &str) -> Row {
    let row = super::machines_tests::titled(n, title);
    with(row, |s| s.worktree = Some(checkout()))
}

/// The checkout with the chats `ns` in it.
fn chats(ns: &[u8]) -> Vec<Row> {
    let mut rows = super::machines_tests::chats(&[]);
    rows.extend(ns.iter().map(|&n| titled(n, &format!("chat {n}"))));
    rows
}

/// The changes panel of `host`'s shell, showing, with a comment.
fn panel(m: &Machines, host: &HostId, cx: &mut VisualTestContext) -> Entity<ChangesView> {
    let shell = m.shell(host, cx);
    shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
    cx.run_until_parked();
    let view = shell.read_with(cx, |shell, _| shell.shown_changes().unwrap().clone());
    save_comment(&view, "why?", cx);
    redraw(cx);
    view
}

/// Answers the reads of `host`'s chats, which hold up its actions.
fn serve(m: &Machines, host: &HostId, cx: &mut VisualTestContext) {
    let hub = m.hub(host, cx);
    tests::serve_chats_of(&hub, crate::chat::tests::live(1, ""), cx);
}

fn redraw(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn titles(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    redraw(cx);
    let rows = listed_now(view, cx).into_iter();
    rows.map(|(title, _)| title).collect()
}

fn acted(m: &Machines, host: &HostId, cx: &mut VisualTestContext) -> Vec<(ActionId, Action)> {
    m.hub(host, cx).read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter(|(_, a)| matches!(a, Action::NewSession { .. } | Action::Send { .. }))
            .cloned()
            .collect()
    })
}

fn with(mut row: Row, change: impl FnOnce(&mut chasm_protocol::SessionSummary)) -> Row {
    if let Row::Session(s) = &mut row {
        change(s);
    }
    row
}

#[gpui::test]
fn the_menu_lists_the_worktrees_chats_as_the_sidebar_does(cx: &mut TestAppContext) {
    let (m, cx) = mount(&[], cx);
    let here = HostId::Local;
    let mut rows = chats(&[1, 3]);
    // Newer than chat 1, whose tab is before it.
    rows.push(with(titled(2, "worker"), |s| s.parent = Some(sid(1))));
    rows.push(with(titled(4, "archived"), |s| {
        s.disposition = Some(Disposition::Archived { since_ms: 0 })
    }));
    rows.push(with(titled(5, "snoozed"), |s| {
        s.disposition = Some(Disposition::Snoozed {
            since_ms: 0,
            until: chasm_protocol::SnoozeUntil::UntilWoken {},
        })
    }));
    rows.push(with(titled(6, "elsewhere"), |s| s.worktree = None));
    m.connect(&here, rows, 1, cx);
    let view = panel(&m, &here, cx);
    assert_eq!(
        titles(&view, cx),
        [
            "chat 1",
            "chat 3",
            "snoozed",
            "Started by other chats",
            "worker",
            "New chat"
        ]
    );
    assert_eq!(goes_to(&view, cx).as_deref(), Some("chat 1"));
}

#[gpui::test]
fn comments_with_no_chat_left_start_one_that_shows(cx: &mut TestAppContext) {
    let (m, cx) = mount(&[], cx);
    let here = HostId::Local;
    m.connect(&here, chats(&[1]), 1, cx);
    let view = panel(&m, &here, cx);
    m.index(&here, chats(&[]), cx);
    assert_eq!(titles(&view, cx), ["New chat"]);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("New chat"));
    serve(&m, &here, cx);
    view.update(cx, |view, cx| view.send(cx));
    cx.run_until_parked();
    let (start, _) = acted(&m, &here, cx)[0].clone();
    // The chat is listed before its start is answered, so the panel reads
    // it by then, which holds up other actions.
    m.index(&here, chats(&[7]), cx);
    redraw(cx);
    assert!(
        !m.hub(&here, cx)
            .read_with(cx, |hub, _| hub.state().can_act())
    );
    let created = Some(Created::Session { session: sid(7) });
    ack(&m, &here, start, created, cx);
    assert!(matches!(
        &acted(&m, &here, cx)[..],
        [(_, Action::NewSession { cwd, last_picked: true, .. }), (_, Action::Send { session, .. })]
            if cwd == "/p" && *session == sid(7)
    ));
    m.grant(&here, 7, cx);
    assert_eq!(m.shown(cx), (here, Some(Selection::Agent(sid(7)))));
}

fn ack(
    m: &Machines,
    host: &HostId,
    action_id: ActionId,
    created: Option<Created>,
    cx: &mut VisualTestContext,
) {
    let result = ActResult::Done {
        created,
        draft_rev: None,
    };
    m.hub(host, cx).update(cx, |hub, cx| {
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
    });
    cx.run_until_parked();
}

/// Chats 1 and 2 are there on both machines, under other names.
#[gpui::test]
fn comments_on_a_servers_worktree_stay_on_that_server(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    let mut rows = chats(&[]);
    rows.extend([titled(1, "remote 1"), titled(2, "remote 2")]);
    m.connect(&build, rows, 2, cx);
    m.go(&build, 2, cx);
    let view = panel(&m, &build, cx);
    assert_eq!(titles(&view, cx), ["remote 1", "remote 2", "New chat"]);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("remote 2"));
    serve(&m, &build, cx);
    view.update(cx, |view, cx| view.send(cx));
    cx.run_until_parked();
    assert!(matches!(
        &acted(&m, &build, cx)[..],
        [(_, Action::Send { session, .. })] if *session == sid(2)
    ));
    let sent = acted(&m, &build, cx)[0].0;
    ack(&m, &build, sent, None, cx);

    save_comment(&view, "and this?", cx);
    m.index(&build, chats(&[]), cx);
    redraw(cx);
    serve(&m, &build, cx);
    view.update(cx, |view, cx| view.send(cx));
    cx.run_until_parked();
    assert!(matches!(
        acted(&m, &build, cx).last(),
        Some((_, Action::NewSession { .. }))
    ));
    assert!(acted(&m, &here, cx).is_empty());
}

/// An archived chat leaves the menu, and what was picked for it goes to
/// the default again.
#[gpui::test]
fn an_archived_pick_falls_back_to_the_default(cx: &mut TestAppContext) {
    let (m, cx) = mount(&[], cx);
    let here = HostId::Local;
    m.connect(&here, chats(&[1, 2]), 1, cx);
    let view = panel(&m, &here, cx);
    view.update(cx, |view, cx| {
        view.pick_for_test(checkout(), sid(2), cx);
    });
    assert_eq!(goes_to(&view, cx).as_deref(), Some("chat 2"));
    let archived = with(titled(2, "chat 2"), |s| {
        s.disposition = Some(Disposition::Archived { since_ms: 0 })
    });
    let mut rows = chats(&[1]);
    rows.push(archived);
    m.index(&here, rows, cx);
    redraw(cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("chat 1"));
    assert_eq!(titles(&view, cx), ["chat 1", "New chat"]);
}
