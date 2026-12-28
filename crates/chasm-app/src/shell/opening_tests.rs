//! What is typed for a chat or terminal asked for of a server, which takes
//! a while to open it.

use chasm_protocol::SessionStatus;
use chasm_protocol::layout::{Axis, Placed, Side, WorktreeLayout};
use gpui::{TestAppContext, VisualTestContext};

use super::opening::Stage;
use super::sidebar_view::tests::index_events;
use super::tests::{ack, id, last_acted, serve_chats};
use super::worktree_tests::*;
use super::*;
use crate::prefix::Cmd;

const OLD: u8 = 2;
const NEW: u8 = 4;

/// The old chat with the keys, of a machine that answers late.
fn on_server(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    SEQ.set(1);
    let (shell, mut window_cx) = ready_chat(cx);
    let cx = &mut window_cx;
    shell.update(cx, |s, _| s.late_for_test = true);
    (shell, window_cx)
}

/// The old chat's tab and the new one's, or the new one beside it.
fn both(split: bool) -> WorktreeLayout {
    beside_old(NEW, split)
}

fn beside_old(new: u8, split: bool) -> WorktreeLayout {
    let mut layout = WorktreeLayout::new(repo(), LayoutRev(3));
    let chat = |n| Binding::Agent { session: id(n) };
    layout
        .open_window(id(10), id(11), chat(OLD), None, true)
        .unwrap();
    match split {
        true => layout.split(
            id(10),
            id(11),
            id(12),
            id(13),
            chat(new),
            Axis::LeftRight,
            Side::After,
        ),
        false => layout.open_window(id(20), id(12), chat(new), None, true),
    }
    .unwrap();
    layout
}

thread_local! {
    /// The Index's last change.
    static SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn rows(cx: &mut VisualTestContext, rows: Vec<Row>) {
    let seq = SEQ.get() + 1;
    SEQ.set(seq);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, seq, rows), cx);
    });
    cx.run_until_parked_with_frame();
}

fn draft(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) -> String {
    shell.read_with(cx, |s, cx| {
        let draft = s.actions.read(cx).draft(id(n));
        draft.map(|d| d.text().to_owned()).unwrap_or_default()
    })
}

fn ahead(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, cx| Some(s.opening_chat()?.read(cx).text(cx)))
}

fn sends(cx: &mut VisualTestContext) -> Vec<(ActionId, SessionId, String)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter_map(|(at, action)| match action {
                Action::Send { session, text, .. } => Some((*at, *session, text.clone())),
                _ => None,
            })
            .collect()
    })
}

fn last(cx: &mut VisualTestContext, is: fn(&Action) -> bool) -> ActionId {
    last_acted(cx, is).expect("asked of chasmd").0
}

fn is_place(action: &Action) -> bool {
    matches!(action, Action::Layout(LayoutAction::Place { .. }))
}

fn placed() -> ActResult {
    done(Some(Created::Placed {
        row: None,
        window: id(20),
        pane: id(12),
        resource: Placed::Agent { session: id(NEW) },
    }))
}

fn refused() -> ActResult {
    ActResult::Rejected {
        reason: Rejection::NotFound {},
    }
}

/// chasmd made the new chat and shows it, and it loaded.
fn arrives(cx: &mut VisualTestContext, split: bool) {
    rows(cx, vec![agent(NEW, SessionStatus::New {})]);
    workspace(cx, both(split));
    serve_chats(cx);
}

fn new_chat_has_keys(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, w, cx| {
        assert!(s.openings.is_empty(), "still on its way");
        assert_eq!(s.selected(), Some(Selection::Agent(id(NEW))));
        let chat = s.selected_chat().unwrap().read(cx);
        assert_eq!(chat.session(), id(NEW));
        assert!(chat.composer_focus(cx).unwrap().is_focused(w));
    });
}

type Ask = fn(&mut Shell, &mut Window, &mut Context<Shell>);
type IsAsked = fn(&Action) -> bool;

#[gpui::test]
fn what_is_typed_for_a_new_chat_is_its_own_from_the_key_press(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    let asks: [(Ask, bool); 3] = [
        (|s, w, cx| s.run(Cmd::NewAgentTab, w, cx), false),
        (
            |s, _, cx| s.sidebar_event(SidebarEvent::NewAgentIn(repo()), cx),
            false,
        ),
        (
            |s, w, cx| {
                s.run(
                    Cmd::Split {
                        agent: true,
                        axis: Axis::LeftRight,
                    },
                    w,
                    cx,
                )
            },
            true,
        ),
    ];
    for (n, (ask, split)) in asks.into_iter().enumerate() {
        shell.update_in(cx, ask);
        cx.simulate_input("he");
        let stage = shell.read_with(cx, |s, _| s.stage());
        assert_eq!(
            stage,
            Some(match split {
                false => Stage::Tab,
                true => Stage::Beside(id(11), Axis::LeftRight, Side::After),
            })
        );
        assert_eq!(ahead(&shell, cx).unwrap(), "he");
        let action = last(cx, is_place);
        // chasmd's rows come before its answer.
        rows(cx, vec![agent(NEW, SessionStatus::New {})]);
        workspace(cx, both(split));
        cx.simulate_input("ll");
        ack(cx, action, placed());
        cx.run_until_parked_with_frame();
        cx.simulate_input("o");
        serve_chats(cx);
        new_chat_has_keys(&shell, cx);
        assert_eq!(draft(&shell, cx, NEW), "hello", "opened the {n}. way");
        assert_eq!(draft(&shell, cx, OLD), "");
        assert!(sends(cx).is_empty());
        // Back to where it was.
        shell.update(cx, |s, cx| {
            s.actions.update(cx, |a, cx| a.edited(id(NEW), "", cx))
        });
        placement(cx);
        serve_chats(cx);
    }
}

#[gpui::test]
fn what_is_sent_to_a_new_chat_goes_in_order(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    shell.update(cx, |s, cx| s.new_agent(cx));
    for text in ["one", "two"] {
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
    }
    cx.simulate_input("three");
    assert!(sends(cx).is_empty());
    let action = last(cx, is_place);
    arrives(cx, false);
    ack(cx, action, placed());
    cx.run_until_parked_with_frame();
    serve_chats(cx);
    let texts = |cx: &mut VisualTestContext| {
        (sends(cx).into_iter())
            .map(|(_, session, text)| {
                assert_eq!(session, id(NEW));
                text
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(cx), ["one"]);
    let first = sends(cx)[0].0;
    ack(cx, first, done(None));
    cx.run_until_parked_with_frame();
    assert_eq!(texts(cx), ["one", "two"]);
    new_chat_has_keys(&shell, cx);
    assert_eq!(draft(&shell, cx, NEW), "three");
    assert_eq!(draft(&shell, cx, OLD), "");
}

/// A terminal's output added to a new chat goes with what is sent to that
/// chat before it is there.
#[gpui::test]
fn added_output_goes_with_what_is_sent_ahead(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    let home = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("dev-ahead").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), 501);
    cx.update(|_, cx| crate::chat::attachments::init(paths, cx));
    let output = crate::chat::attachments::SelectedText {
        text: "error".into(),
        from: chasm_model::TerminalSource::new("just dev", "/repo"),
    };
    shell.update(cx, |s, cx| {
        s.new_agent_with_intent(AgentIntent::Attach(Rc::new(output)), cx)
    });
    cx.simulate_input("why?");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("next");
    let action = last(cx, is_place);
    arrives(cx, false);
    ack(cx, action, placed());
    cx.run_until_parked_with_frame();
    serve_chats(cx);
    super::approval_tests::settle(cx);
    // It goes once the draft with the output is saved.
    let save = last(cx, |a| matches!(a, Action::SetDraft { .. }));
    let saved = ActResult::Done {
        created: None,
        draft_rev: Some(chasm_protocol::DraftRev(2)),
    };
    ack(cx, save, saved);
    cx.run_until_parked_with_frame();
    let is_send = |a: &Action| matches!(a, Action::Send { .. });
    let (_, sent) = last_acted(cx, is_send).expect("sent");
    let Action::Send {
        text, attachments, ..
    } = sent
    else {
        unreachable!()
    };
    assert_eq!(text, "why?");
    assert_eq!(attachments.len(), 1);
    assert!(attachments[0].terminal().is_some());
    new_chat_has_keys(&shell, cx);
    assert_eq!(draft(&shell, cx, NEW), "next");
}

/// A fork, a hand-over and a side chat are made by an action of their own,
/// and shown once chasmd names them.
#[gpui::test]
fn what_is_typed_for_a_chat_made_from_another_is_its_own(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    let asks: [(Ask, IsAsked); 3] = [
        (
            |s, _, cx| {
                let chat = s.selected_chat().unwrap().clone();
                s.fork(id(OLD), None, &chat, cx)
            },
            |a| matches!(a, Action::ForkSession { .. }),
        ),
        (
            |s, _, cx| s.hand_over(id(OLD), chasm_model::Harness::Codex, cx),
            |a| matches!(a, Action::HandOver { .. }),
        ),
        (
            |s, _, cx| {
                let chat = s.selected_chat().unwrap().clone();
                let asked = chat::SideChatRequested {
                    question: None,
                    draft: String::new(),
                    attachments: Vec::new(),
                };
                s.start_side_chat(id(OLD), &asked, &chat, cx)
            },
            |a| matches!(a, Action::StartSideChat { .. }),
        ),
    ];
    for (n, (ask, is)) in asks.into_iter().enumerate() {
        shell.update_in(cx, ask);
        cx.simulate_input("hel");
        let action = last(cx, is);
        assert_eq!(draft(&shell, cx, OLD), "", "opened the {n}. way");
        let side = n == 2;
        ack(
            cx,
            action,
            match side {
                true => placed(),
                false => done(Some(Created::Session { session: id(NEW) })),
            },
        );
        cx.run_until_parked_with_frame();
        cx.simulate_input("l");
        arrives(cx, side);
        cx.simulate_input("o");
        serve_chats(cx);
        new_chat_has_keys(&shell, cx);
        assert_eq!(draft(&shell, cx, NEW), "hello", "opened the {n}. way");
        assert_eq!(draft(&shell, cx, OLD), "");
        shell.update(cx, |s, cx| {
            s.actions.update(cx, |a, cx| a.edited(id(NEW), "", cx));
            s.ops = Default::default();
        });
        placement(cx);
        serve_chats(cx);
    }
}

#[gpui::test]
fn what_is_typed_for_a_new_worktree_waits_for_its_form(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    rows(cx, vec![agent(OLD, SessionStatus::Idle {})]);
    shell.update_in(cx, |s, w, cx| s.start_worktree(w, cx));
    cx.simulate_input("fix it");
    assert_eq!(draft(&shell, cx, OLD), "");
    let action = last(cx, is_place);
    arrives(cx, false);
    ack(cx, action, placed());
    cx.run_until_parked_with_frame();
    serve_chats(cx);
    check_form(&shell, cx, NEW, true);
    new_chat_has_keys(&shell, cx);
    assert_eq!(draft(&shell, cx, NEW), "fix it");
}

#[gpui::test]
fn a_chat_without_a_tab_takes_what_is_typed_as_its_row_is_clicked(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    let mut row = agent(NEW, SessionStatus::Idle {});
    if let Row::Session(row) = &mut row {
        row.worktree = Some(repo());
    }
    rows(cx, vec![row]);
    shell.update(cx, |s, cx| s.show(Selection::Agent(id(NEW)), cx));
    cx.simulate_input("hello");
    assert_eq!(draft(&shell, cx, OLD), "");
    assert_eq!(ahead(&shell, cx).unwrap(), "hello");
    let action = last(cx, |a| {
        matches!(a, Action::Layout(LayoutAction::OpenAgent { .. }))
    });
    workspace(cx, both(false));
    ack(cx, action, placed());
    cx.run_until_parked_with_frame();
    serve_chats(cx);
    new_chat_has_keys(&shell, cx);
    assert_eq!(draft(&shell, cx, NEW), "hello");
}

#[gpui::test]
fn what_is_typed_for_a_chat_that_is_refused_goes_to_the_next(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    shell.update(cx, |s, cx| s.new_agent(cx));
    cx.simulate_input("one");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("two");
    let action = last(cx, is_place);
    ack(cx, action, refused());
    cx.run_until_parked_with_frame();
    // What it covered is back, and doesn't get the rest either.
    cx.simulate_input("!");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.stage(), None);
        assert_eq!(s.selected(), Some(Selection::Agent(id(OLD))));
        let Some(Notice::Failed(why)) = &s.notice else {
            panic!("it doesn't say why");
        };
        assert!(
            why.ends_with("The next new chat gets what you typed."),
            "{why}"
        );
    });
    assert_eq!(draft(&shell, cx, OLD), "");
    assert!(sends(cx).is_empty());
    shell.update(cx, |s, cx| s.new_agent(cx));
    cx.run_until_parked_with_frame();
    assert_eq!(ahead(&shell, cx).unwrap(), "one\n\ntwo!");
}

#[gpui::test]
fn a_new_chat_gets_what_was_typed_for_it_after_the_user_left(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    shell.update(cx, |s, cx| s.new_agent(cx));
    cx.simulate_input("for the new one");
    let action = last(cx, is_place);
    shell.update(cx, |s, cx| s.show(Selection::Agent(id(OLD)), cx));
    cx.run_until_parked_with_frame();
    cx.simulate_input("for the old one");
    ack(cx, action, placed());
    rows(cx, vec![agent(NEW, SessionStatus::New {})]);
    assert_eq!(draft(&shell, cx, NEW), "for the new one");
    assert_eq!(draft(&shell, cx, OLD), "for the old one");
}

/// A chat that loads makes the app wait to act on it, not to open another.
#[gpui::test]
fn things_open_while_a_chat_loads(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let split = |agent| Cmd::Split {
        agent,
        axis: Axis::LeftRight,
    };
    let cmds = [
        Cmd::NewShellTab,
        Cmd::NewAgentTab,
        split(false),
        split(true),
        Cmd::NewWorktree,
    ];
    for (n, cmd) in (NEW..).zip(cmds) {
        rows(cx, vec![agent(n, SessionStatus::Idle {})]);
        placement(cx);
        serve_chats(cx);
        workspace(cx, beside_old(n, false));
        shell.update(cx, |s, cx| {
            s.stop_typing_ahead(cx);
            s.focus_selected = true;
            cx.notify();
        });
        cx.run_until_parked_with_frame();
        assert!(!hub.read_with(cx, |hub, _| hub.state().can_act()));
        let before = hub.read_with(cx, |hub, _| hub.acted().len());
        shell.update_in(cx, |s, w, cx| s.run(cmd, w, cx));
        cx.simulate_input("x");
        let asked = hub.read_with(cx, |hub, _| {
            hub.acted()[before..].iter().any(|(_, a)| is_place(a))
        });
        assert!(asked, "{cmd:?} was dropped");
        assert_eq!(draft(&shell, cx, n), "", "{cmd:?}");
        shell.update(cx, |s, _| {
            s.ops = Default::default();
            s.openings.clear();
        });
    }
}

#[gpui::test]
fn on_this_machine_a_new_chat_shows_once_it_is_there(cx: &mut TestAppContext) {
    let (shell, mut cx) = ready_chat(cx);
    let cx = &mut cx;
    shell.update(cx, |s, cx| s.new_agent(cx));
    cx.run_until_parked_with_frame();
    shell.read_with(cx, |s, _| {
        assert!(s.openings.is_empty());
        assert_eq!(s.stage(), None);
    });
    let action = last(cx, is_place);
    arrives(cx, false);
    ack(cx, action, placed());
    cx.run_until_parked_with_frame();
    new_chat_has_keys(&shell, cx);
}

#[gpui::test]
fn a_new_terminal_shows_before_it_is_there(cx: &mut TestAppContext) {
    let (shell, mut cx) = on_server(cx);
    let cx = &mut cx;
    shell.update(cx, |s, cx| s.new_shell(repo(), cx));
    cx.simulate_input("ls");
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.stage(), Some(Stage::Tab));
        assert_eq!(
            s.opening_panes().next().unwrap().read(cx).text_ahead(),
            "ls"
        );
    });
    assert!(cx.debug_bounds("tab-opening").is_some());
    let action = last(cx, is_place);
    ack(cx, action, refused());
    cx.run_until_parked_with_frame();
    assert_eq!(shell.read_with(cx, |s, _| s.stage()), None);
    assert!(cx.debug_bounds("tab-opening").is_none());
}
