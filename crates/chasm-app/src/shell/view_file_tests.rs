//! A local file a chat links to opens in the changes panel, which takes
//! the keys; Esc closes it.

use gpui::TestAppContext;

use super::*;

#[gpui::test]
fn a_viewed_file_keeps_the_keys_after_the_click_and_esc_closes_it(cx: &mut TestAppContext) {
    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.log");
    let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, text).unwrap();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    shell.update(cx, |shell, cx| {
        // The click on the link selected the pane it is in, as it went.
        shell.focus_selected = true;
        cx.notify();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat::ViewFile {
                worktree: None,
                path: log.clone(),
                line: Some(11),
            })
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    assert!(cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.shown_changes().is_none()));
}

#[gpui::test]
fn refer_to_a_commit_in_the_selected_chat(cx: &mut TestAppContext) {
    use crate::chat::{NoComposer, ReferInChat, Referred};

    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    let editor = chat.read_with(cx, |chat, _| chat.composer_editor().clone());
    editor.update(cx, |editor, cx| editor.set_text("", cx));
    let toasts = |cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            (shell.toasts.toasts.iter())
                .map(|t| t.text.to_string())
                .collect::<Vec<_>>()
        })
    };
    let commit = |subject| chasm_model::GitReference::commit("6c15e8d0a1b2", subject);
    let refer = |subject, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(ReferInChat(vec![commit(subject)])), cx)
        });
        cx.run_until_parked();
    };
    // Beside the chat, the composer takes the keys.
    shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
    cx.run_until_parked();
    refer("one", cx);
    cx.simulate_input("x");
    let draft = format!("{} x", commit("one").text());
    assert_eq!(editor.read_with(cx, |e, _| e.text().to_owned()), draft);
    assert!(toasts(cx).is_empty());
    // Under a maximised panel it is added unseen: the panel keeps the
    // keys, and a toast says so.
    shell.update_in(cx, |shell, window, cx| {
        shell.maximise_changes(Some(true), window, cx)
    });
    cx.run_until_parked();
    refer("two", cx);
    assert_eq!(editor.read_with(cx, |e, _| e.chips().len()), 2);
    assert!(shell.read_with(cx, |shell, _| shell.changes_maximised()));
    assert!(!cx.update(|window, cx| editor.focus_handle(cx).is_focused(window)));
    refer("two", cx);
    assert_eq!(
        toasts(cx),
        [
            "Added to your message in the chat",
            "Already in your message"
        ]
    );
    // With no chat selected there is nowhere to put it.
    let done = shell.update_in(cx, |shell, window, cx| {
        shell.loose = Some(Selection::Terminal(super::tests::id(99)));
        shell.loose_chat = None;
        shell.refer_in_chat(&[commit("three")], window, cx)
    });
    assert_eq!(done, Err::<Referred, _>(NoComposer::NoChat));
}

#[gpui::test]
fn quote_rendered_markdown_into_the_selected_chat(cx: &mut TestAppContext) {
    use crate::changes::ChangesEvent;
    use chasm_ui::selectable::Pos;

    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guide.md");
    std::fs::write(&path, "Before **café**\n\nAfter this.\n").unwrap();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    let editor = chat.read_with(cx, |chat, _| chat.composer_editor().clone());
    editor.update(cx, |editor, cx| editor.set_text("Draft", cx));
    chat.update(cx, |_, cx| {
        cx.emit(crate::chat::ViewFile {
            worktree: None,
            path,
            line: None,
        })
    });
    cx.run_until_parked();
    shell.update_in(cx, |shell, window, cx| {
        shell.maximise_changes(Some(true), window, cx)
    });
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    // An event from a different agent in this worktree can't edit this draft.
    panel.update(cx, |_, cx| {
        cx.emit(ChangesEvent::Quote(super::tests::id(1), "> wrong".into()))
    });
    assert!(shell.read_with(cx, |shell, _| shell.changes_maximised()));
    let selection = panel.read_with(cx, |view, _| view.rendered_selection());
    selection.update_in(cx, |s, window, cx| {
        window.focus(&s.focus_handle(cx), cx);
        s.select(
            Pos {
                key: (0, 1),
                offset: 7,
            },
            Pos {
                key: (1, 1),
                offset: 5,
            },
            cx,
        );
    });
    cx.simulate_keystrokes(">");
    cx.run_until_parked();
    assert!(!shell.read_with(cx, |shell, _| shell.changes_maximised()));
    assert!(selection.read_with(cx, |s, _| s.range().is_none()));
    cx.simulate_input("reply>");
    assert_eq!(
        editor.read_with(cx, |e, _| e.text().to_owned()),
        "Draft\n\n> café\n> After\n\nreply>"
    );
}

/// ⇧⌘O and the viewer's Edit button open the viewed file at its marked
/// line, and ⌘-click on a chat's link opens the file it names.
#[gpui::test]
fn the_viewed_or_linked_file_opens_in_the_editor_at_its_line(cx: &mut TestAppContext) {
    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("it's $(x); run.log");
    let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, text).unwrap();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    shell.update(cx, |shell, cx| {
        shell.test_editor = Some(crate::open_in::Planned {
            argv: vec!["/bin/vim".into()],
            terminal: true,
        });
        shell.focus_selected = true;
        cx.notify();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat::ViewFile {
                worktree: None,
                path: log.clone(),
                line: Some(11),
            })
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    assert!(cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx)));
    shell.update_in(cx, |shell, window, cx| {
        shell.run(crate::prefix::Cmd::OpenInEditor, window, cx)
    });
    cx.run_until_parked();
    panel.update(cx, |_, cx| cx.emit(crate::changes::ChangesEvent::Edit));
    cx.run_until_parked();
    chat.update(cx, |_, cx| {
        cx.emit(crate::chat::EditFile {
            worktree: None,
            path: log.clone(),
            line: Some(3),
        })
    });
    cx.run_until_parked();
    let edited = shell.read_with(cx, |shell, _| shell.edited.clone());
    assert_eq!(
        edited,
        [
            (log.clone(), Some(11)),
            (log.clone(), Some(11)),
            (log, Some(3))
        ]
    );
}

/// An executable script opens in the viewer and the editor, and is only
/// revealed when the editor's command could run it, as is an executable
/// video, which the system's default app would open.
#[cfg(unix)]
#[gpui::test]
fn an_executable_is_viewed_and_edited_and_never_run(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;

    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let made = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let (script, page, video) = (made("run.py"), made("page.html"), made("run.mp4"));
    let viewed = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| {
            shell.file_in_view(cx).map(|(path, ..)| path)
        })
    };
    let mention = |path: &std::path::Path, cx: &mut gpui::VisualTestContext| {
        let open = crate::chat::OpenMentioned {
            path: path.to_owned(),
            edit: false,
        };
        shell.update_in(cx, |shell, window, cx| {
            shell.open_mentioned(&open, window, cx)
        });
    };
    for path in [&script, &page] {
        mention(path, cx);
        assert_eq!(viewed(cx).as_ref(), Some(path));
    }
    assert!(REVEALED.take().is_empty());
    mention(&video, cx);
    assert_eq!(viewed(cx).as_ref(), Some(&page));
    assert_eq!(REVEALED.take(), [video]);

    for (editor, revealed) in [("/usr/bin/xdg-open", true), ("/nonexistent/zed", false)] {
        shell.update(cx, |shell, cx| {
            shell.test_editor = Some(crate::open_in::Planned {
                argv: vec![editor.into(), script.clone().into()],
                terminal: false,
            });
            shell.edit_file(script.clone(), Some(3), None, cx);
        });
        cx.run_until_parked();
        let edited = shell.update(cx, |shell, _| std::mem::take(&mut shell.edited));
        assert_eq!(edited, [(script.clone(), Some(3))], "{editor}");
        assert_eq!(!REVEALED.take().is_empty(), revealed, "{editor}");
        // The editor that isn't there was started, and the bar says it failed.
        let hint = shell.update(cx, |shell, _| shell.hint.take());
        let failed = hint.is_some_and(|(text, _)| text.contains("didn't start"));
        assert_eq!(failed, !revealed, "{editor}");
    }
    assert_eq!(cx.opened_url(), None);
}

/// A denial's feedback field keeps the keys when the shell next gives
/// them to the selected pane, as it does the transcript's.
#[gpui::test]
fn the_feedback_field_keeps_the_keys_from_the_selected_chat(cx: &mut TestAppContext) {
    let (shell, cx) = super::subagent_tests::shown(cx);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    let request = chasm_model::RequestId {
        provider: "ask-1".into(),
        run: chasm_model::RunSeq(1),
    };
    // No request is open, so the field isn't drawn: a frame would take the
    // keys from it.
    shell.update_in(cx, |shell, window, cx| {
        chat.update(cx, |chat, cx| chat.open_feedback(&request, window, cx));
        shell.focus_selected = true;
        shell.focus_selection(window, cx);
        assert!(!shell.focus_selected);
        assert!(chat.read(cx).feedback_focused(window, cx));
    });
}

/// With the keys, the panel steps back from the file a link opened to
/// the changes and forward to it again, before the window steps through
/// its chats; and find opens the panel's bar.
#[gpui::test]
fn back_forward_and_find_act_on_the_panel_with_the_keys(cx: &mut TestAppContext) {
    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.log");
    let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, text).unwrap();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    shell.update(cx, |shell, cx| {
        shell.focus_selected = true;
        cx.notify();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat::ViewFile {
                worktree: None,
                path: log.clone(),
                line: Some(11),
            })
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    let steps = |cx: &mut gpui::VisualTestContext| {
        panel.read_with(cx, |panel, _| (panel.can_step(false), panel.can_step(true)))
    };
    assert_eq!(steps(cx), (true, false));
    let run = |cmd, cx: &mut gpui::VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| shell.run(cmd, window, cx));
        cx.run_until_parked();
    };
    use crate::prefix::Cmd;
    run(Cmd::Navigate { forward: false }, cx);
    assert_eq!(steps(cx), (false, true));
    assert!(panel.read_with(cx, |panel, _| panel.file_in_view().is_none()));
    run(Cmd::Navigate { forward: true }, cx);
    assert_eq!(steps(cx), (true, false));
    assert!(panel.read_with(cx, |panel, _| panel.file_in_view().is_some()));

    assert!(!panel.read_with(cx, |panel, _| panel.finding()));
    run(Cmd::Find, cx);
    assert!(panel.read_with(cx, |panel, _| panel.finding()));
    // Esc closes the bar first, then the panel.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!panel.read_with(cx, |panel, _| panel.finding()));
    assert!(shell.read_with(cx, |shell, _| shell.shown_changes().is_some()));
}

#[gpui::test]
fn the_undo_key_leaves_a_branch_alone_while_a_field_has_the_keys(cx: &mut TestAppContext) {
    use crate::changes::{ChangesEvent, GitUndo};
    use chasm_protocol::{Action, GitAct};

    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    let editor = chat.read_with(cx, |chat, _| chat.composer_editor().clone());
    shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    let id: ActionId = format!("{:026}", 7).parse().unwrap();
    let worktree = WorktreeRef {
        project: chasm_protocol::ProjectId("p".into()),
        path: "/w".into(),
    };
    let discarded = |cx: &mut gpui::VisualTestContext| {
        let undo = GitUndo {
            worktree: worktree.clone(),
            id,
            rebase: false,
            said: "Discarded a.txt".into(),
        };
        panel.update(cx, |_, cx| {
            cx.emit(ChangesEvent::Said {
                text: "Discarded a.txt".into(),
                undo: Some(undo),
            })
        });
        cx.run_until_parked();
    };
    let undone = |cx: &mut gpui::VisualTestContext| {
        hub.read_with(cx, |hub, _| {
            let undoes = |a: &Action| {
                matches!(a, Action::Git { act: GitAct::UndoDiscard { discard }, .. } if *discard == id)
            };
            hub.acted().iter().filter(|(_, a)| undoes(a)).count()
        })
    };
    let press = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.dispatch_action(Box::new(chasm_editor::Undo), cx));
        cx.run_until_parked();
    };
    let offers = |cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let toasts = shell.toasts.toasts.iter();
            (toasts.filter(|t| t.leaving.is_none() && t.action.is_some())).count()
        })
    };

    discarded(cx);
    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
    cx.run_until_parked();
    press(cx);
    assert_eq!((undone(cx), offers(cx)), (0, 1));

    // Undone from elsewhere, its toast offers nothing any more.
    panel.update(cx, |_, cx| cx.emit(ChangesEvent::Undone(id)));
    cx.run_until_parked();
    assert_eq!(offers(cx), 0);

    discarded(cx);
    cx.update(|window, cx| window.focus(&panel.focus_handle(cx), cx));
    cx.run_until_parked();
    press(cx);
    assert_eq!((undone(cx), offers(cx)), (1, 0));
}

/// Whether the banner that says why something wasn't done is drawn.
fn told(cx: &mut gpui::VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.debug_bounds("dismiss-notice").is_some()
}

#[gpui::test]
fn a_refusal_shows_over_a_maximised_panel_until_the_next_try(cx: &mut TestAppContext) {
    use crate::changes::ChangesEvent;

    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    for max in [false, true] {
        shell.update_in(cx, |shell, window, cx| {
            shell.maximise_changes(Some(true), window, cx);
            shell.maximise_changes(Some(max), window, cx);
        });
        let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
        assert!(!told(cx));
        panel.update(cx, |_, cx| {
            cx.emit(ChangesEvent::Failed("Nothing was pushed.".into()))
        });
        assert!(told(cx), "maximised: {max}");
        panel.update(cx, |_, cx| cx.emit(ChangesEvent::Acting));
        assert!(!told(cx), "maximised: {max}");
    }

    // What something else failed at stays.
    shell.update(cx, |shell, cx| {
        shell.notice = Some(Notice::Failed("Script build: exit 1".into()));
        cx.notify();
    });
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    panel.update(cx, |_, cx| cx.emit(ChangesEvent::Acting));
    assert!(told(cx));
}
