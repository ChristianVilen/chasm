//! "Run in terminal": where the terminal opens, for which commands, and
//! what happens when one can't run where it was first asked to.

use chasm_client::Event;
use chasm_model::ItemStatus;
use chasm_protocol::layout::{Axis, Placed, Side};
use chasm_protocol::{Created, Op, ServerMsg, SessionStatus, SubId, TopicSnapshot};
use chasm_terminal_view::Ran;
use gpui::{TestAppContext, VisualTestContext};

use super::approval_tests::{settle, shown};
use super::last_command_tests::{reply, row, serve};
use super::run_command::Command;
use super::tests::{ack, acted, id, index_delta};
use super::worktree_tests::repo;
use super::*;
use crate::chat::RunInTerminal;
use crate::sidebar::model::tests::session;

const NEW: u8 = 30;

/// Agents 0 and 1 side by side, and terminal 9 in pane 3 right of them.
fn chats(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = shown(cx, 1, &[]);
    let cx = &mut window_cx;
    let mut row = session(0, "/repo", Some("p"), SessionStatus::Idle {});
    if let Row::Session(row) = &mut row {
        row.worktree = Some(repo());
    }
    index_delta(cx, 1, vec![Op::Upsert(Box::new(row))]);
    (shell, window_cx)
}

fn of_chat(text: &str) -> Command {
    Command {
        session: id(0),
        worktree: repo(),
        text: text.into(),
    }
}

fn places(cx: &mut VisualTestContext) -> Vec<(ActionId, PlaceResource, Placement)> {
    (acted(cx).into_iter())
        .filter_map(|(id, action)| match action {
            Action::Layout(LayoutAction::Place { resource, at, .. }) => Some((id, resource, at)),
            _ => None,
        })
        .collect()
}

fn click(cx: &mut VisualTestContext) {
    let button = cx.debug_bounds("run-code").expect("a Run button");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
}

fn split_of(pane: u8, axis: Axis) -> Placement {
    Placement::Split {
        window: id(50),
        pane: id(pane),
        axis,
        side: Side::After,
    }
}

fn in_repo() -> PlaceResource {
    PlaceResource::Shell {
        cwd: Some("/repo".into()),
    }
}

/// chasmd made terminal `n` for the last split asked for.
fn placed(cx: &mut VisualTestContext, n: u8) {
    let (action, ..) = places(cx).pop().unwrap();
    let created = Created::Placed {
        row: None,
        window: id(50),
        pane: id(n + 1),
        resource: Placed::Terminal {
            terminal: id(n),
            run: RunSeq(1),
        },
    };
    let done = ActResult::Done {
        created: Some(created),
        draft_rev: None,
    };
    ack(cx, action, done);
    cx.run_until_parked_with_frame();
}

fn failure(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| match &s.notice {
        Some(Notice::Failed(why)) => Some(why.clone()),
        _ => None,
    })
}

#[gpui::test]
fn a_click_opens_a_shell_right_of_the_chat_for_the_command(cx: &mut TestAppContext) {
    // On this machine and on one that answers late, whose hub the shell is of.
    let (shell, mut cx) = chats(cx);
    let cx = &mut cx;
    for late in [false, true] {
        shell.update(cx, |s, _| s.late_for_test = late);
        serve(
            cx,
            0,
            vec![reply(0, "```console\n$ ls\na\n$ pwd\n```")],
            None,
        );
        let before = places(cx).len();
        click(cx);
        let asked = places(cx);
        assert_eq!(asked.len(), before + 1);
        let (_, resource, at) = asked.last().unwrap();
        assert_eq!(*resource, in_repo());
        assert_eq!(*at, split_of(1, Axis::LeftRight));
        placed(cx, NEW + u8::from(late));
        // Known once it is there, with what it was opened for.
        let command = of_chat("ls\npwd");
        shell.read_with(cx, |s, _| {
            let terminal = id(NEW + u8::from(late));
            assert_eq!(s.run_splits.waits(terminal), Some(&command));
        });
    }
}

#[gpui::test]
fn a_double_click_runs_it_once(cx: &mut TestAppContext) {
    let (_, mut cx) = chats(cx);
    let cx = &mut cx;
    serve(cx, 0, vec![reply(0, "```sh\nls\n```")], None);
    let at = cx.debug_bounds("run-code").unwrap().center();
    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            position: at,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: at,
            click_count,
            ..Default::default()
        });
    }
    cx.run_until_parked_with_frame();
    assert_eq!(places(cx).len(), 1);
}

#[gpui::test]
fn only_a_whole_command_has_the_button(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx);
    let cx = &mut cx;
    let mut sub = 1300;
    let mut has = |cx: &mut VisualTestContext, status, text: &str| {
        let body = chasm_model::ItemBody::AssistantText {
            text: text.into(),
            resume_at: None,
        };
        // Never one served before: a client ignores those.
        sub += 1;
        let sub = SubId(sub);
        let body = TopicSnapshot::Timeline {
            rows: vec![row(sub.0.into(), status, body)],
            len: 1,
            older: None,
        };
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let topic = crate::chat::timeline(id(0), chasm_model::ScopeId::Main {});
            let handle = hub.handle(&topic).unwrap();
            let msg = ServerMsg::Snapshot { sub, seq: 0, body };
            let events = vec![
                Event::Resubscribed { handle, sub },
                Event::Topic { handle, msg },
            ];
            hub.apply_events(events, cx);
        });
        settle(cx);
        assert!(cx.debug_bounds("copy-code").is_some());
        cx.debug_bounds("run-code").is_some()
    };
    let whole = "```sh\nls\n```";
    assert!(has(cx, ItemStatus::Complete, whole));
    assert!(!has(cx, ItemStatus::Streaming, "```sh\nls"));
    assert!(!has(cx, ItemStatus::Complete, "```sh\nls"));
    assert!(!has(cx, ItemStatus::Complete, "```rust\nls\n```"));
    assert!(!has(cx, ItemStatus::Complete, "```sh\nls \u{202e}\n```"));
    assert!(has(cx, ItemStatus::Complete, whole));
    // Its worktree is gone.
    let chat = shell.read_with(cx, |s, _| s.slots[&id(1)].chat.clone().unwrap());
    chat.update(cx, |chat, cx| chat.set_checkout_missing(true, cx));
    assert!(!has(cx, ItemStatus::Complete, whole));
}

#[gpui::test]
fn a_command_no_split_can_take_opens_another_below(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx);
    let cx = &mut cx;
    let run = RunInTerminal {
        worktree: repo(),
        command: "ls".into(),
    };
    // The terminal in pane 3, as one a command opened.
    shell.update(cx, |s, cx| {
        s.run_splits.opened(id(9), of_chat("ls"));
        s.command_ran(id(9), Ran::Typed, cx);
    });
    assert_eq!(places(cx).len(), 0);
    shell.update(cx, |s, cx| s.run_in_terminal(id(0), &run, cx));
    cx.run_until_parked_with_frame();
    let (_, resource, at) = places(cx).pop().unwrap();
    assert_eq!((resource, at), (in_repo(), split_of(3, Axis::TopBottom)));
    placed(cx, NEW);
    assert_eq!(failure(&shell, cx), None);
    // A new shell is the last resort: it says so, and opens no more.
    shell.update(cx, |s, cx| s.command_ran(id(NEW), Ran::NotTyped, cx));
    cx.run_until_parked_with_frame();
    assert_eq!(places(cx).len(), 1);
    assert!(failure(&shell, cx).unwrap().contains("wasn't run"));
}
