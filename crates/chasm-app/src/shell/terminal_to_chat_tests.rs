use chasm_model::Attachment;
use chasm_protocol::layout::Placed;
use chasm_protocol::{Created, Key, Op, SendMode, SessionStatus, TerminalKind};
use gpui::{Entity, Keystroke, TestAppContext, VisualTestContext};

use super::super::approval_tests::{beside_one_agent, select, settle, shown};
use super::super::machines_tests::{mount as machines, server};
use super::super::tests::{ack, acted, id, index_delta, last_acted, serve_chats, serve_chats_of};
use super::super::watch_tests::serve_live;
use super::super::*;
use super::*;
use crate::prefix::Cmd;
use crate::sidebar::model::tests::{session, terminal};

const TERMINAL: u8 = 9;

fn selected(text: &str) -> SelectedText {
    SelectedText {
        text: text.into(),
        from: TerminalSource::new("just dev", "/repo"),
    }
}

fn chat(n: u8, title: &str) -> AddTo {
    AddTo::Chat {
        session: id(n),
        title: title.into(),
    }
}

/// An attachment store in a temporary home.
fn store(cx: &mut VisualTestContext) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("dev-to-chat").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), 501);
    cx.update(|_, cx| crate::chat::attachments::init(paths, cx));
    home
}

fn add(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str, to: AddTo) {
    shell.update(cx, |shell, cx| {
        shell.add_text(id(TERMINAL), selected(text), to, cx)
    });
    cx.run_until_parked();
}

fn draft(cx: &mut VisualTestContext, n: u8) -> (String, Vec<Attachment>) {
    cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        (actions.draft(id(n)))
            .map(|d| (d.text().to_owned(), d.attachments().to_vec()))
            .unwrap_or_default()
    })
}

fn beside(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<SessionId> {
    match shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL))) {
        AddTo::Chat { session, .. } => Some(session),
        AddTo::New(_) => None,
    }
}

/// Leaves of agents 0 and 1 those in `agents`, the one active last at the
/// end, in the index's delta `seq`.
fn index(cx: &mut VisualTestContext, seq: u64, agents: &[u8]) {
    let mut shell = terminal(9, "p", "/repo", TerminalKind::Shell);
    if let Row::Terminal(row) = &mut shell {
        row.id = id(TERMINAL);
        row.foreground = Some("just".into());
        row.cwd = Some("/repo/web".into());
    }
    let mut ops = vec![Op::Upsert(Box::new(shell))];
    let gone = [0, 1].into_iter().filter(|n| !agents.contains(n));
    ops.extend(gone.map(|n| Op::Remove(Key::Session { id: id(n) })));
    for (at, n) in agents.iter().enumerate() {
        let mut row = session(*n, "/repo", Some("p"), SessionStatus::Idle {});
        if let Row::Session(s) = &mut row {
            s.last_activity_ms = at as i64;
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: "/repo".into(),
            });
        }
        ops.push(Op::Upsert(Box::new(row)));
    }
    index_delta(cx, seq, ops);
}

#[gpui::test]
fn the_chat_is_the_one_beside_used_last(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    select(cx, 1, 3, false);
    assert_eq!(beside(&shell, cx), Some(id(0)));
    select(cx, 2, 2, false);
    select(cx, 3, 3, false);
    assert_eq!(beside(&shell, cx), Some(id(1)));
}

#[gpui::test]
fn a_chat_beside_comes_before_others_in_the_worktree(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    // Agent 0 was used last, and has no pane now.
    beside_one_agent(cx, 1);
    assert_eq!(beside(&shell, cx), Some(id(1)));
    // Without the one beside, it is the one left.
    index(cx, 1, &[0]);
    assert_eq!(beside(&shell, cx), Some(id(0)));
    // Without any, a new one starts where the terminal is.
    index(cx, 2, &[]);
    let to = shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL)));
    let AddTo::New(Some(worktree)) = to else {
        panic!("{to:?}")
    };
    assert_eq!(worktree.path, "/repo");
}

#[gpui::test]
fn of_chats_not_used_the_one_active_last_is_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    index(cx, 1, &[1, 0]);
    assert_eq!(beside(&shell, cx), Some(id(0)));
    index(cx, 2, &[0, 1]);
    assert_eq!(beside(&shell, cx), Some(id(1)));
}

#[gpui::test]
fn the_terminal_is_named_as_the_sidebar_names_it(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    index(cx, 1, &[0, 1]);
    let source = shell.read_with(cx, |shell, _| shell.terminal_source(id(TERMINAL)));
    assert_eq!(source, TerminalSource::new("just", "/repo/web"));
}

#[gpui::test]
fn a_command_s_popup_goes_by_its_title(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    index(cx, 1, &[0, 1]);
    let run = command_popup::PopupCommand {
        name: "Test run".into(),
        command: "just test".into(),
        dir: None,
        env: Vec::new(),
        size: chasm_config::SizeSpec::Preset(chasm_config::POPUP_SHELL_PRESET.into()),
        paste: chasm_config::Paste::Paste,
        recheck: false,
    };
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/repo".into(),
    };
    let source = shell.update_in(cx, |shell, window, cx| {
        shell.open_command_popup(worktree, run, window, cx);
        shell.popup.as_mut().unwrap().shown = Some((id(TERMINAL), chasm_model::RunSeq(1)));
        shell.terminal_source(id(TERMINAL))
    });
    assert_eq!(source, TerminalSource::new("Test run", "/repo/web"));
}

#[gpui::test]
fn the_text_joins_the_draft_and_nothing_is_sent(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, cx| a.edited(id(1), "why does", cx));
    });
    add(&shell, cx, "error: no\nat line 3", chat(1, "Fix login"));
    // The layout's answer selects the chat's pane.
    select(cx, 1, 2, false);
    settle(cx);
    let (text, attachments) = draft(cx, 1);
    assert_eq!(text, "why does");
    let [a] = &attachments[..] else {
        panic!("{attachments:?}")
    };
    assert_eq!(a.label(), "Terminal: just dev · 2 lines");
    assert_eq!(
        a.terminal(),
        Some(&TerminalSource::new("just dev", "/repo"))
    );
    assert!(draft(cx, 0).1.is_empty());
    assert!(!(acted(cx).iter()).any(|(_, a)| matches!(a, Action::Send { .. })));
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    cx.update(|window, cx| {
        let composer = chat.read(cx).composer_editor().focus_handle(cx);
        assert!(composer.is_focused(window));
    });
    // It is there once.
    settle(cx);
    assert_eq!(draft(cx, 1).1.len(), 1);
}

#[gpui::test]
fn a_chat_that_closed_meanwhile_isnt_replaced(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    let to = shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL)));
    let AddTo::Chat { session, .. } = &to else {
        panic!("{to:?}")
    };
    let other = if *session == id(0) { 1 } else { 0 };
    index(cx, 1, &[other]);
    shell.read_with(cx, |shell, _| assert!(!shell.takes_text(&to)));
    add(&shell, cx, "error", to);
    settle(cx);
    assert!(draft(cx, other).1.is_empty());
    shell.read_with(cx, |shell, _| {
        assert!(shell.to_chat.waiting.is_empty());
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(TERMINAL))));
    });
}

#[gpui::test]
fn adding_answers_no_open_request(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[1]);
    let _home = store(cx);
    add(&shell, cx, "error", chat(1, "Fix login"));
    select(cx, 1, 2, false);
    settle(cx);
    assert_eq!(draft(cx, 1).1.len(), 1);
    let answered = |(_, a): &(ActionId, Action)| {
        matches!(
            a,
            Action::Approve { .. } | Action::Deny { .. } | Action::Send { .. }
        )
    };
    assert!(!acted(cx).iter().any(answered));
}

#[gpui::test]
fn without_a_chat_a_new_one_gets_the_text(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[]);
    let to = shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL)));
    add(&shell, cx, "error", to);
    let places = |a: &Action| matches!(a, Action::Layout(LayoutAction::Place { .. }));
    let (action, _) = last_acted(cx, places).expect("a new agent");
    let created = Created::Placed {
        row: None,
        resource: Placed::Agent { session: id(1) },
        window: id(50),
        pane: id(2),
    };
    let done = ActResult::Done {
        created: Some(created),
        draft_rev: None,
    };
    ack(cx, action, done);
    index(cx, 2, &[1]);
    select(cx, 1, 2, false);
    serve_chats(cx);
    settle(cx);
    assert_eq!(draft(cx, 1).1.len(), 1);
}

#[gpui::test]
fn blank_text_adds_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    add(&shell, cx, " \n ", chat(1, "Fix login"));
    shell.read_with(cx, |shell, _| {
        assert!(shell.to_chat.waiting.is_empty());
        assert_eq!(
            shell.hint.as_ref().map(|h| h.0.to_string()).as_deref(),
            Some("The selection has no text.")
        );
    });
}

#[gpui::test]
fn the_command_says_why_it_cant_run(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let why = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            (shell.blocked(Cmd::TerminalAddToChat, cx)).map(|why| why.to_string())
        })
    };
    assert_eq!(why(&shell, cx).as_deref(), Some(NOT_SELECTED));
    select(cx, 1, 1, false);
    assert_eq!(why(&shell, cx).as_deref(), Some("No terminal is selected."));
}

#[gpui::test]
fn a_copy_that_lacks_lines_says_so_as_adding_does(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    for (missing, done, toast) in [
        (
            Missing::Ended,
            "added",
            "The terminal ended: only its last lines were added.",
        ),
        (
            Missing::Ended,
            "copied",
            "The terminal ended: only its last lines were copied.",
        ),
        (
            Missing::Scrolled,
            "copied",
            "Older lines left the scrollback: only the last ones were copied.",
        ),
    ] {
        shell.update(cx, |shell, cx| shell.say_missing(missing, done, cx));
        shell.read_with(cx, |shell, _| {
            let last = shell.toasts.toasts.iter().last();
            assert_eq!(last.map(|t| t.text.as_ref()), Some(toast));
            assert!(shell.hint.is_none());
        });
    }
    shell.update(cx, |shell, cx| {
        shell.say_missing(Missing::All, "copied", cx)
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.hint.as_ref().map(|h| h.0.as_ref()), Some(GONE));
    });
}

const SEND_KEY: &str = chasm_editor::by_platform!("cmd-enter", "ctrl-alt-enter");

/// Selects `text` in the terminal, which gets the keys. Older lines of it
/// are gone if `lost`.
fn select_text(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str, lost: bool) {
    let pane = shell.read_with(cx, |shell, _| shell.terminals[&id(TERMINAL)].pane.clone());
    cx.update(|window, cx| {
        pane.update(cx, |pane, cx| pane.show_selected(text, lost, cx));
        window.focus(&pane.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn selects(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| {
        shell.terminals[&id(TERMINAL)]
            .pane
            .read(cx)
            .has_selection(cx)
    })
}

/// Presses the key that sends, and lets go of it.
fn press_send(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(SEND_KEY);
    let keystroke = Keystroke::parse(SEND_KEY).unwrap();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// The prompts sent: to whom, their text, what is attached and how.
fn sent(cx: &mut VisualTestContext) -> Vec<(SessionId, String, Vec<Attachment>, SendMode)> {
    (acted(cx).into_iter())
        .filter_map(|(_, action)| match action {
            Action::Send {
                session,
                text,
                attachments,
                mode,
                consumes_draft_rev,
                ..
            } => {
                assert_eq!(consumes_draft_rev, None, "the draft stays");
                Some((session, text, attachments, mode))
            }
            _ => None,
        })
        .collect()
}

fn answer(cx: &mut VisualTestContext, result: ActResult) {
    let (action, _) = last_acted(cx, |a| matches!(a, Action::Send { .. })).expect("a prompt");
    ack(cx, action, result);
}

fn done() -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: None,
    }
}

fn last_toast(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        (shell.toasts.toasts.iter().last()).map(|t| t.text.to_string())
    })
}

fn hint_of(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| shell.hint.as_ref().map(|h| h.0.to_string()))
}

#[gpui::test]
fn the_key_sends_to_the_chat_beside_and_leaves_its_draft(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    // Agent 0 was used last.
    select(cx, 1, 3, false);
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, cx| a.edited(id(0), "why does", cx));
    });
    select_text(&shell, cx, "error: no", false);
    press_send(cx);
    let went = sent(cx);
    let [(to, text, files, SendMode::Queue)] = &went[..] else {
        panic!("{went:?}")
    };
    assert_eq!((*to, text.as_str()), (id(0), ""));
    let [file] = &files[..] else {
        panic!("{files:?}")
    };
    let source = shell.read_with(cx, |shell, _| shell.terminal_source(id(TERMINAL)));
    assert_eq!(file.terminal(), Some(&source));
    // Until chasmd has it, the selection stays and isn't sent again.
    assert!(selects(&shell, cx));
    press_send(cx);
    assert_eq!(sent(cx).len(), 1);
    answer(cx, done());
    assert!(!selects(&shell, cx));
    let name = shell.read_with(cx, |shell, _| to_name(shell, 0));
    assert_eq!(last_toast(&shell, cx), Some(format!("Sent to {name}")));
    assert_eq!(draft(cx, 0), ("why does".to_owned(), Vec::new()));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(TERMINAL))));
    });
    cx.update(|window, cx| {
        let pane = &shell.read(cx).terminals[&id(TERMINAL)].pane;
        assert!(pane.focus_handle(cx).is_focused(window));
    });
}

fn to_name(shell: &Shell, n: u8) -> String {
    to(shell.model.agent(id(n)).unwrap()).name()
}

/// Sends to agent 1, of `harness` and in a turn, with a question open if
/// `asking`. Gives how it went and the toast up to the chat's name.
fn send_to_working(
    cx: &mut TestAppContext,
    composer: &str,
    harness: chasm_model::Harness,
    asking: bool,
) -> (SendMode, String) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    let mut row = session(1, "/repo", Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut row {
        s.harness = harness;
        s.worktree = Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: "/repo".into(),
        });
    }
    index_delta(cx, 2, vec![Op::Upsert(Box::new(row))]);
    let parsed = chasm_config::parse(composer, "", std::path::Path::new("/"));
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let keymap = crate::keymap::Keymap::new(&chasm_protocol::Interaction {
        keys: parsed.config.unwrap().keys,
        ..Default::default()
    });
    cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
    let mut live = crate::chat::tests::running_live();
    if asking {
        let asked = crate::chat::tests::asking(&[(2, false)]);
        live.state.open_requests = asked.state.open_requests;
    }
    serve_live(cx, 1, live, 40);
    select_text(&shell, cx, "error: no", false);
    press_send(cx);
    let went = sent(cx);
    let [(to, _, _, mode)] = &went[..] else {
        panic!("{went:?}")
    };
    assert_eq!(*to, id(1));
    let answers = |a: &Action| matches!(a, Action::Answer { .. } | Action::Deny { .. });
    assert!(!acted(cx).iter().any(|(_, a)| answers(a)));
    answer(cx, done());
    let name = shell.read_with(cx, |shell, _| to_name(shell, 1));
    let toast = last_toast(&shell, cx).unwrap();
    let said = toast.strip_suffix(&name).expect("the chat's name");
    (*mode, said.trim_end().to_owned())
}

const ENTER_QUEUES: &str = "keys:\n  composer:\n    enter: send\n    alt-enter: steer\n";

#[gpui::test]
fn a_working_agent_is_steered(cx: &mut TestAppContext) {
    let went = send_to_working(cx, "", chasm_model::Harness::Claude, false);
    assert_eq!(went, (SendMode::Steer, "Sent to".to_owned()));
}

#[gpui::test]
fn a_working_agent_gets_it_queued_if_enter_queues(cx: &mut TestAppContext) {
    let went = send_to_working(cx, ENTER_QUEUES, chasm_model::Harness::Claude, false);
    assert_eq!(went, (SendMode::Queue, "Queued for".to_owned()));
}

#[gpui::test]
fn an_agent_with_a_question_open_is_steered(cx: &mut TestAppContext) {
    let went = send_to_working(cx, "", chasm_model::Harness::Claude, true);
    assert_eq!(went, (SendMode::Steer, "Sent to".to_owned()));
}

/// Antigravity takes no prompt until its question is answered.
#[gpui::test]
fn a_steer_that_waits_for_an_answer_is_said_to_be_queued(cx: &mut TestAppContext) {
    let went = send_to_working(cx, "", chasm_model::Harness::Agy, true);
    assert_eq!(went, (SendMode::Steer, "Queued for".to_owned()));
}

#[gpui::test]
fn without_a_selection_the_key_goes_on_to_the_program(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    let applies = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.read(cx).send_key_applies(window, cx))
    };
    assert!(applies(&shell, cx));
    let pane = shell.read_with(cx, |shell, _| shell.terminals[&id(TERMINAL)].pane.clone());
    pane.update(cx, |pane, cx| {
        let selection = pane.selection(cx).unwrap();
        pane.deselect(&selection, cx);
    });
    assert!(!applies(&shell, cx));
    press_send(cx);
    assert_eq!(sent(cx), []);
    assert_eq!(hint_of(&shell, cx), None);
}

#[gpui::test]
fn a_chat_out_of_view_gets_it_in_its_draft(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    // The terminal alone is on screen.
    select(cx, 1, 3, true);
    select_text(&shell, cx, "error: no", false);
    let to = shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL)));
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.menu_send(id(TERMINAL), &to, cx), None)
    });
    press_send(cx);
    select(cx, 2, 2, false);
    settle(cx);
    assert_eq!(sent(cx), []);
    assert_eq!(draft(cx, 1).1.len(), 1);
}

#[gpui::test]
fn the_menu_sends_to_the_chat_in_view(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    let to = shell.read_with(cx, |shell, _| shell.chat_beside(id(TERMINAL)));
    let item = shell.read_with(cx, |shell, cx| shell.menu_send(id(TERMINAL), &to, cx));
    let key = chasm_config::display_key(SEND_KEY);
    assert_eq!(
        item,
        Some(SendItem {
            key: Some(key),
            enabled: true
        })
    );
    let AddTo::Chat { session, .. } = to else {
        panic!("{to:?}")
    };
    shell.update(cx, |shell, cx| {
        shell.send_selection(id(TERMINAL), session, cx)
    });
    cx.run_until_parked();
    assert!(matches!(&sent(cx)[..], [(to, ..)] if *to == session));
}

#[gpui::test]
fn a_refused_selection_stays_and_says_why(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    press_send(cx);
    let reason = chasm_protocol::Rejection::RunUnavailable {};
    let why = describe(&reason);
    answer(cx, ActResult::Rejected { reason });
    assert!(selects(&shell, cx));
    let session = sent(cx)[0].0;
    let notice = shell.update(cx, |shell, _| shell.notice.take().unwrap().into_text());
    assert!(notice.starts_with("Not sent to '"), "{notice}");
    assert!(notice.contains(&why), "{notice}");
    // It is said once, and sends again.
    cx.update(|_, cx| assert_eq!(Actions::global(cx).read(cx).notice(session), None));
    press_send(cx);
    assert_eq!(sent(cx).len(), 2);
}

#[gpui::test]
fn a_part_left_in_the_scrollback_is_added_and_not_sent(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", true);
    press_send(cx);
    let toast = last_toast(&shell, cx).unwrap();
    assert!(toast.contains("added to the draft of '"), "{toast}");
    assert!(toast.ends_with("not sent."), "{toast}");
    select(cx, 1, 2, false);
    settle(cx);
    assert_eq!(sent(cx), []);
    assert_eq!(draft(cx, 1).1.len(), 1);
    assert!(selects(&shell, cx));
}

#[gpui::test]
fn an_agent_that_takes_no_messages_says_why(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    let chat = shell.read_with(cx, |shell, _| shell.slots[&id(2)].chat.clone().unwrap());
    chat.update(cx, |chat, cx| chat.set_checkout_missing(true, cx));
    shell.update(cx, |shell, cx| shell.send_shown_selection(cx));
    cx.run_until_parked();
    assert!(hint_of(&shell, cx).unwrap().contains("directory is gone"));
    assert_eq!(sent(cx), []);
    assert!(selects(&shell, cx));
}

#[gpui::test]
fn held_down_the_key_sends_once_and_types_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    cx.simulate_keystrokes(SEND_KEY);
    cx.run_until_parked();
    answer(cx, done());
    assert!(!selects(&shell, cx));
    // Its repeats are swallowed until it is let go of.
    let held = |shell: &Shell| shell.prefix.held.as_ref().is_some_and(|h| h.is("enter"));
    shell.read_with(cx, |shell, _| assert!(held(shell)));
    let keystroke = Keystroke::parse(SEND_KEY).unwrap();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    shell.read_with(cx, |shell, _| assert!(!held(shell)));
}

#[gpui::test]
fn while_chasmd_is_away_nothing_is_sent(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    let _home = store(cx);
    index(cx, 1, &[0, 1]);
    select_text(&shell, cx, "error: no", false);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let lost = chasm_client::Event::State(chasm_client::ConnState::Connecting);
        hub.apply_events(vec![lost], cx)
    });
    press_send(cx);
    let hint = hint_of(&shell, cx);
    assert_eq!(
        hint.as_deref(),
        Some("chasmd isn't connected. Nothing can be sent now.")
    );
    assert_eq!(sent(cx), []);
    assert!(selects(&shell, cx));
}

/// A server's agent reads the text from its server's store, so it goes there
/// first. The message goes to the server's chasmd, not this machine's.
#[gpui::test]
fn on_a_server_the_text_goes_there_before_the_message(cx: &mut TestAppContext) {
    let host = server("a");
    let (m, cx) = machines(&["a"], cx);
    let _home = store(cx);
    let there = std::sync::Arc::new(crate::remote_ports::tests::FakeForwards::default());
    m.reg.update(cx, |reg, _| {
        reg.set_forwards(host.remote_id().unwrap(), there.clone())
    });
    m.connect(&host, super::super::machines_tests::chats(&[1]), 1, cx);
    m.go(&host, 1, cx);
    let hub = m.hub(&host, cx);
    serve_chats_of(&hub, crate::chat::tests::live(1, ""), cx);
    let shell = m.shell(&host, cx);
    let start = |cx: &mut VisualTestContext| {
        let (told, went) = async_channel::bounded(1);
        shell.update(cx, |shell, cx| {
            let chat = shell.selected_chat().unwrap().clone();
            cx.spawn(async move |this, cx| {
                let sent = send(&this, &chat, selected("error: no"), cx).await;
                let _ = told.try_send(sent);
            })
            .detach();
        });
        cx.run_until_parked();
        went
    };
    let prompts = |cx: &mut VisualTestContext| {
        hub.read_with(cx, |hub, _| {
            let sends = |(_, a): &&(ActionId, Action)| matches!(a, Action::Send { .. });
            hub.acted()
                .iter()
                .filter(sends)
                .cloned()
                .collect::<Vec<_>>()
        })
    };

    let refused = || chasm_client::ssh::SshError::Outdated;
    *there.refuses.lock().unwrap() = Some(refused);
    let why = start(cx).try_recv().unwrap().unwrap_err();
    assert!(why.contains("too old"), "{why}");
    assert!(prompts(cx).is_empty());

    *there.refuses.lock().unwrap() = None;
    let sending = start(cx);
    assert!(sending.try_recv().is_err());
    assert_eq!(*there.attached.lock().unwrap(), [b"error: no".to_vec()]);
    let went = prompts(cx);
    let [(action_id, Action::Send { session, .. })] = &went[..] else {
        panic!("{went:?}")
    };
    assert_eq!(*session, id(1));
    let (action_id, result) = (*action_id, done());
    hub.update(cx, |hub, cx| {
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
    });
    cx.run_until_parked();
    assert_eq!(sending.try_recv().unwrap(), Ok(false));
    assert_eq!(sent(cx), [], "this machine's chasmd isn't asked");
}
