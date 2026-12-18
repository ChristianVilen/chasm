//! A session menu's Stop turn and Fork on a session no pane shows: the
//! session shows, then its chat takes the command or it gives up.

use chasm_protocol::Action;
use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::{acted, id, serve_chats_with};
use super::*;
use crate::chat::tests::{live, running_live};
use crate::prefix::Cmd;

fn stop_turn_of(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.run_on_session(id(n), Cmd::StopTurn, cx)
    });
    cx.run_until_parked();
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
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
    let (shell, cx) = shown(cx);
    stop_turn_of(&shell, cx, 1);
    serve_chats_with(cx, running_live());
    frame(cx);
    assert!(interrupted(cx));
    assert!(!waiting(&shell, cx));
}

#[gpui::test]
fn stop_turn_gives_up_once_its_chat_shows_the_turn_over(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    stop_turn_of(&shell, cx, 1);
    serve_chats_with(cx, live(1, ""));
    frame(cx);
    assert!(!waiting(&shell, cx));
    assert_eq!(failed(&shell, cx).as_deref(), Some("No turn is running."));
    assert!(!interrupted(cx));
}

#[gpui::test]
fn a_command_whose_chat_never_comes_gives_up_in_time(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    stop_turn_of(&shell, cx, 1);
    assert!(waiting(&shell, cx));
    cx.executor()
        .advance_clock(menu_commands::PENDING + Duration::from_millis(1));
    cx.run_until_parked();
    assert!(!waiting(&shell, cx));
    assert!(failed(&shell, cx).is_some());
}
