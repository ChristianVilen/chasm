//! A session menu's Stop turn and Fork on a session no pane shows: the
//! session shows, then its chat takes the command or it gives up.

use chasm_protocol::Action;
use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::{acted, id, serve_chats_with};
use super::*;
use crate::chat::fixtures::running_live;
use crate::fixtures::live;
use crate::prefix::Cmd;

fn stop_turn_of(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.run_on_session(id(n), Cmd::StopTurn, cx)
    });
    cx.run_until_parked_with_frame();
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
}

fn failed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| match &shell.notice {
        Some(Notice::Failed(why)) => Some(why.clone()),
        _ => None,
    })
}

fn waiting(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| shell.pending_cmd.is_some())
}

fn interrupted(cx: &mut VisualTestContext) -> bool {
    (acted(cx).iter())
        .any(|(_, a)| matches!(a, Action::Interrupt { session, .. } if *session == id(1)))
}

#[gpui::test]
fn stop_turn_stops_the_turn_once_its_chat_is_up(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    stop_turn_of(&shell, cx, 1);
    serve_chats_with(cx, running_live());
    frame(cx);
    assert!(interrupted(cx));
    assert!(!waiting(&shell, cx));
}

#[gpui::test]
fn stop_turn_gives_up_once_its_chat_shows_the_turn_over(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    stop_turn_of(&shell, cx, 1);
    serve_chats_with(cx, live(1, ""));
    frame(cx);
    assert!(!waiting(&shell, cx));
    assert_eq!(failed(&shell, cx).as_deref(), Some("No turn is running."));
    assert!(!interrupted(cx));
}

#[gpui::test]
fn a_command_whose_chat_never_comes_gives_up_in_time(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    stop_turn_of(&shell, cx, 1);
    assert!(waiting(&shell, cx));
    cx.advance_clock(menu_commands::PENDING + Duration::from_millis(1));
    cx.run_until_parked_with_frame();
    assert!(!waiting(&shell, cx));
    assert!(failed(&shell, cx).is_some());
}

#[gpui::test]
fn a_worktree_without_an_agent_gets_one_that_is_asked_to_commit(cx: &mut TestAppContext) {
    let (shell, mut cx) = super::subagent_tests::shown(cx);
    let cx = &mut cx;
    super::tests::serve_chats(cx);
    let repo = super::worktree_tests::repo();
    let acted = |cx: &mut VisualTestContext, kind: fn(&Action) -> bool| {
        (super::tests::acted(cx).into_iter())
            .filter(|(_, a)| kind(a))
            .collect::<Vec<_>>()
    };
    let start = |cx: &mut VisualTestContext| {
        shell.update(cx, |shell, cx| shell.start_to_commit(repo.clone(), cx));
        cx.run_until_parked_with_frame();
        acted(cx, |a| matches!(a, Action::NewSession { .. }))
    };
    let asked = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| (Actions::global(cx).read(cx)).commit_asked(&repo, |_| true))
    };
    assert_eq!(start(cx).len(), 1);
    let started = start(cx);
    assert_eq!(started.len(), 1, "one is on its way");
    assert!(asked(cx).is_some());

    // The one that couldn't start leaves nothing asked.
    let reason = Rejection::Internal {
        message: "no".into(),
    };
    super::tests::ack(cx, started[0].0, ActResult::Rejected { reason });
    assert_eq!(asked(cx), None);

    let started = start(cx);
    let created = Some(Created::Session {
        session: super::tests::id(1),
    });
    let result = ActResult::Done {
        created,
        draft_rev: None,
    };
    super::tests::ack(cx, started[1].0, result);
    let sent = acted(cx, |a| matches!(a, Action::Send { .. }));
    assert!(matches!(
        &sent[..],
        [(_, Action::Send { session, text, .. })]
            if *session == super::tests::id(1) && text.starts_with("Commit what is uncommitted")
    ));
    assert!(asked(cx).is_some());
}
