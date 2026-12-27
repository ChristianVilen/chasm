use chasm_model::Attachment;
use chasm_protocol::layout::Placed;
use chasm_protocol::{Created, Key, Op, SessionStatus, TerminalKind};
use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};

use super::super::approval_tests::{beside_one_agent, select, settle, shown};
use super::super::tests::{ack, acted, id, index_delta, last_acted, serve_chats};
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
