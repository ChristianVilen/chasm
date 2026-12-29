//! What the card of a turn's files opens in the changes panel.

use std::cell::RefCell;
use std::rc::Rc;

use chasm_model::{ActionId, RunSeq, ToolKind, ToolOutcome, ToolResult, TurnId};
use chasm_protocol::{
    ChangeScope, ChangedFile, Changes, FetchBody, FetchReq, ProjectId, TimelineRow, WorktreeRef,
};

use super::*;
use crate::chat::OpenTurnChanges;

fn action(n: u32) -> ActionId {
    format!("{n:026}").parse().unwrap()
}

fn turn(n: u32) -> TurnId {
    TurnId { run: RunSeq(1), n }
}

fn prompt(pos: u64, of: u32, action: Option<ActionId>) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.item.turn = Some(turn(of));
    row.item.body = ItemBody::UserMessage {
        text: "go on".into(),
        attachments: Vec::new(),
        action,
        source: None,
        steers: None,
    };
    row
}

fn edit(pos: u64, of: u32, path: &str) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.item.turn = Some(turn(of));
    row.item.body = ItemBody::ToolCall {
        tool: ToolKind::Edit,
        name: "Edit".into(),
        input: serde_json::json!({
            "file_path": path, "old_string": "a", "new_string": "b"
        }),
        result: Some(ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            exit_code: None,
            patch: Vec::new(),
            images: Vec::new(),
        }),
        live_tail: None,
        ended_ms: None,
    };
    row
}

/// The turns asked about and not yet answered, by their prompt.
fn asked(cx: &mut VisualTestContext, from: usize) -> Vec<(chasm_protocol::FetchId, ActionId)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter().skip(from))
            .filter_map(|(id, req)| match req {
                FetchReq::Changes {
                    scope: ChangeScope::Turn { prompt, .. },
                    ..
                } => Some((*id, *prompt)),
                _ => None,
            })
            .collect()
    })
}

/// A card opens the turn of its own prompt, whatever came after it, and
/// says nothing of the panel where chasmd can't show that turn.
#[gpui::test]
fn a_files_card_opens_its_own_turn_if_it_can_be_shown(cx: &mut TestAppContext) {
    let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
    let cx = &mut cx;
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    };
    chat.update(cx, |chat, _| {
        let mut session = facts(chasm_model::Harness::Claude, "/w/sub".into());
        session.worktree = Some((worktree.clone(), None));
        chat.facts = Some(session);
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&chat, move |_, open: &OpenTurnChanges, _| {
            opened.borrow_mut().push((open.prompt, open.file.clone()));
        })
        .detach();
    });
    let rows = [
        prompt(1, 1, Some(action(1))),
        // Sent while the turn ran: it starts none.
        prompt(2, 1, Some(action(2))),
        edit(3, 1, "/w/sub/a.rs"),
        // The agent went on by itself.
        prompt(4, 2, None),
        edit(5, 2, "/w/sub/b.rs"),
        prompt(6, 3, Some(action(3))),
    ];
    for (seq, row) in rows.into_iter().enumerate() {
        timeline_delta(cx, seq as u64 + 1, upsert(row));
    }
    find::tests::frames(cx);
    // Both cards are of what the first prompt started.
    let first = asked(cx, 0);
    assert!(first.iter().all(|(_, p)| *p == action(1)), "{first:?}");
    let (last, _) = *first.last().expect("nothing was asked");
    assert!(cx.debug_bounds("show-changes").is_none());

    let answer = |id, changes: Changes, cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.answer(id, Ok(FetchBody::Changes { changes }), cx)
        });
        find::tests::frames(cx);
    };
    let listed = Changes {
        files: vec![ChangedFile {
            path: "sub/b.rs".into(),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        }],
        ..Changes::default()
    };
    answer(last, listed, cx);
    let at = cx.debug_bounds("show-changes").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    assert_eq!(opened.take(), [(action(1), None)]);
    let (shows, files) = chat.update(cx, |chat, cx| {
        let shows = chat.turn_shown(turn(2), cx).unwrap();
        let files = ["/w/sub/b.rs", "b.rs", "/w/sub/a.rs", "/elsewhere/b.rs"]
            .map(|path| chat.file_shown(&shows, path, cx));
        (shows, files)
    });
    assert_eq!(shows.prompt, action(1));
    let b = Some("sub/b.rs".to_owned());
    assert_eq!(files, [b.clone(), b, None, None]);

    // Asked again as another turn comes, the button stays until told that
    // the checkpoints are gone.
    let before = asked(cx, 0).len();
    timeline_delta(cx, 7, upsert(prompt(7, 4, Some(action(4)))));
    find::tests::frames(cx);
    let again = asked(cx, 0).split_off(before);
    assert!(!again.is_empty());
    assert!(cx.debug_bounds("show-changes").is_some());
    let gone = Changes {
        unavailable: Some("it was deleted".into()),
        ..Changes::default()
    };
    answer(again.last().unwrap().0, gone, cx);
    assert!(cx.debug_bounds("show-changes").is_none());
}

fn bash(pos: u64, of: u32, cmd: &str) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.item.turn = Some(turn(of));
    row.item.body = ItemBody::ToolCall {
        tool: ToolKind::Bash,
        name: "Bash".into(),
        input: serde_json::json!({ "command": cmd }),
        result: Some(ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            exit_code: Some(0),
            patch: Vec::new(),
            images: Vec::new(),
        }),
        live_tail: None,
        ended_ms: None,
    };
    row
}

fn git_file(path: &str, added: u64, removed: u64) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        old_path: None,
        status: 'M',
        lines: Some((added, removed)),
        whitespace_only: false,
    }
}

/// A turn that only ran shell commands gets a files card once frozen git
/// changes arrive; shared or live snapshots do not add git files; and a file
/// edited by both an edit tool and git appears once while outside-repo edits
/// stay.
#[gpui::test]
fn files_card_merges_frozen_git_changes_and_skips_shared_or_live(cx: &mut TestAppContext) {
    let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
    let cx = &mut cx;
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    };
    chat.update(cx, |chat, _| {
        let mut session = facts(chasm_model::Harness::Claude, "/w".into());
        session.worktree = Some((worktree.clone(), None));
        chat.facts = Some(session);
    });
    // Turn 1: bash-only (no Edit/Write tool calls).
    // Turn 2: Edit on tracked file + Edit on outside-repo file + Bash edit.
    let rows = [
        prompt(1, 1, Some(action(1))),
        bash(2, 1, "sed -i 's/a/b/' shell_only.rs"),
        prompt(3, 2, Some(action(2))),
        edit(4, 2, "/w/both.rs"),
        edit(5, 2, "/outside/notes.txt"),
        bash(6, 2, "echo hi > bash_added.rs"),
    ];
    for (seq, row) in rows.into_iter().enumerate() {
        timeline_delta(cx, seq as u64 + 1, upsert(row));
    }
    find::tests::frames(cx);

    let reqs = asked(cx, 0);
    let id1 = reqs.iter().rev().find(|(_, p)| *p == action(1)).unwrap().0;
    let id2 = reqs.iter().rev().find(|(_, p)| *p == action(2)).unwrap().0;

    let answer = |id, changes: Changes, cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.answer(id, Ok(FetchBody::Changes { changes }), cx)
        });
        find::tests::frames(cx);
    };

    // Live (no end snapshot), fallback to next prompt (`end_snapshot: false`),
    // or shared checkout: turn 1 gets NO files card.
    answer(
        id1,
        Changes {
            files: vec![git_file("shell_only.rs", 3, 1)],
            live: true,
            ..Changes::default()
        },
        cx,
    );
    let has_turn1_card = chat.read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| r.key == crate::chat::model::RowKey::Files(turn(1)))
    });
    assert!(!has_turn1_card, "live snapshot must not create a card");

    // Non-live fallback to next prompt (`end_snapshot: false`) must NOT create a card.
    chat.update(cx, |chat, cx| {
        chat.turn_changes.clear();
        chat.invalidate(cx);
    });
    find::tests::frames(cx);
    let reqs_fallback = asked(cx, reqs.len());
    let id1_fallback = reqs_fallback
        .iter()
        .rev()
        .find(|(_, p)| *p == action(1))
        .unwrap()
        .0;
    answer(
        id1_fallback,
        Changes {
            files: vec![git_file("unrelated_between_turns.rs", 2, 0)],
            live: false,
            end_snapshot: false,
            ..Changes::default()
        },
        cx,
    );
    let has_turn1_card = chat.read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| r.key == crate::chat::model::RowKey::Files(turn(1)))
    });
    assert!(
        !has_turn1_card,
        "fallback comparison without end_snapshot must not create a card"
    );

    // Shared checkout also does not populate card_files.
    chat.update(cx, |chat, cx| {
        chat.turn_changes.clear();
        chat.invalidate(cx);
    });
    find::tests::frames(cx);
    let reqs2 = asked(cx, reqs.len() + reqs_fallback.len());
    let id1_shared = reqs2.iter().rev().find(|(_, p)| *p == action(1)).unwrap().0;
    answer(
        id1_shared,
        Changes {
            files: vec![git_file("shell_only.rs", 3, 1)],
            shared: true,
            end_snapshot: true,
            ..Changes::default()
        },
        cx,
    );
    let has_turn1_card = chat.read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| r.key == crate::chat::model::RowKey::Files(turn(1)))
    });
    assert!(!has_turn1_card, "shared checkout must not create a card");

    // Verified, non-shared end snapshot: turn 1 gets a files card!
    chat.update(cx, |chat, cx| {
        chat.turn_changes.clear();
        chat.invalidate(cx);
    });
    find::tests::frames(cx);
    let reqs3 = asked(cx, reqs.len() + reqs_fallback.len() + reqs2.len());
    let id1_frozen = reqs3.iter().rev().find(|(_, p)| *p == action(1)).unwrap().0;
    answer(
        id1_frozen,
        Changes {
            files: vec![git_file("shell_only.rs", 3, 1)],
            end_snapshot: true,
            ..Changes::default()
        },
        cx,
    );
    let has_turn1_card = chat.read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| r.key == crate::chat::model::RowKey::Files(turn(1)))
    });
    assert!(has_turn1_card, "verified end snapshot should create a card");

    // Turn 2: both.rs is in both tool edits and git (shows once), notes.txt
    // stays from tool edits, bash_added.rs comes from git.
    answer(
        id2,
        Changes {
            files: vec![git_file("both.rs", 4, 2), git_file("bash_added.rs", 1, 0)],
            end_snapshot: true,
            ..Changes::default()
        },
        cx,
    );
    let git_turn2 = chat.read_with(cx, |chat, cx| {
        chat.turn_card_files(turn(2), cx)
            .map(|(_, _, files)| files.into_iter().map(|f| f.path).collect::<Vec<_>>())
    });
    assert_eq!(
        git_turn2,
        Some(vec!["both.rs".to_owned(), "bash_added.rs".to_owned()])
    );
    // Path normalization and rename matching.
    assert_eq!(
        crate::chat::diff::worktree_rel("/w", "/w/sub", "./../both.rs").as_deref(),
        Some("both.rs")
    );
    assert_eq!(
        crate::chat::diff::worktree_rel("/w", "/w", "/outside/notes.txt"),
        None
    );
    let renamed = ChangedFile {
        path: "new.rs".into(),
        old_path: Some("old.rs".into()),
        status: 'R',
        lines: Some((1, 1)),
        whitespace_only: false,
    };
    assert!(crate::chat::diff::find_git_file(&[renamed], "old.rs").is_some());
}

fn asked_files(cx: &mut VisualTestContext, from: usize) -> Vec<(chasm_protocol::FetchId, String)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter().skip(from))
            .filter_map(|(id, req)| match req {
                FetchReq::ChangedFile { path, .. } => Some((*id, path.clone())),
                _ => None,
            })
            .collect()
    })
}

fn hunks_patch(old_start: u32, new_start: u32, lines: &[&str]) -> chasm_protocol::FilePatch {
    chasm_protocol::FilePatch::Hunks {
        hunks: vec![chasm_model::Hunk {
            old_start,
            new_start,
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        }],
        within: Vec::new(),
        truncated: false,
        ends: None,
        ids: Default::default(),
    }
}

fn clipboard_text(cx: &mut VisualTestContext) -> Option<String> {
    cx.read(|cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
    })
}

/// Clicking "Copy diff" in the card header fetches unloaded git patches on
/// demand (never before clicking) and copies the complete unified diff of
/// every file the card lists once they arrive.
#[gpui::test]
fn copy_diff_fetches_unloaded_shell_files_on_click_and_copies_all(cx: &mut TestAppContext) {
    let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
    let cx = &mut cx;
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    };
    chat.update(cx, |chat, _| {
        let mut session = facts(chasm_model::Harness::Claude, "/w".into());
        session.worktree = Some((worktree.clone(), None));
        chat.facts = Some(session);
    });
    let rows = [
        prompt(1, 1, Some(action(1))),
        edit(2, 1, "/outside/notes.txt"),
        bash(3, 1, "sed -i 's/a/b/' shell_a.rs shell_b.rs"),
    ];
    for (seq, row) in rows.into_iter().enumerate() {
        timeline_delta(cx, seq as u64 + 1, upsert(row));
    }
    find::tests::frames(cx);

    let id = asked(cx, 0)
        .into_iter()
        .rev()
        .find(|(_, p)| *p == action(1))
        .unwrap()
        .0;
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.answer(
            id,
            Ok(FetchBody::Changes {
                changes: Changes {
                    files: vec![git_file("shell_a.rs", 1, 1), git_file("shell_b.rs", 1, 0)],
                    end_snapshot: true,
                    ..Changes::default()
                },
            }),
            cx,
        );
    });
    find::tests::frames(cx);

    // Neither file has been opened, so no ChangedFile fetch may have been sent yet.
    assert!(asked_files(cx, 0).is_empty());

    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            gpui::ClipboardItem::new_string("sentinel".into()),
        );
    });

    let at = cx
        .debug_bounds("copy-diff")
        .expect("copy-diff button")
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);

    let fetches = asked_files(cx, 0);
    assert_eq!(
        fetches.len(),
        2,
        "expected both unloaded git files to be fetched: {fetches:?}"
    );
    let id_a = fetches.iter().find(|(_, p)| p == "shell_a.rs").unwrap().0;
    let id_b = fetches.iter().find(|(_, p)| p == "shell_b.rs").unwrap().0;
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("sentinel"),
        "clipboard must not be written before all patches arrive"
    );

    // First patch arrives: still waiting for the second.
    hub.update(cx, |hub, cx| {
        hub.answer(
            id_a,
            Ok(FetchBody::ChangedFile {
                patch: hunks_patch(1, 1, &["-old_a", "+new_a"]),
            }),
            cx,
        );
    });
    find::tests::frames(cx);
    assert_eq!(clipboard_text(cx).as_deref(), Some("sentinel"));

    // Second patch arrives: full diff is now copied.
    hub.update(cx, |hub, cx| {
        hub.answer(
            id_b,
            Ok(FetchBody::ChangedFile {
                patch: hunks_patch(1, 1, &["+added_b"]),
            }),
            cx,
        );
    });
    find::tests::frames(cx);

    let copied = clipboard_text(cx).expect("diff copied to clipboard");
    assert!(copied.contains("--- a/outside/notes.txt"), "{copied}");
    assert!(
        copied.contains("--- a/shell_a.rs\n+++ b/shell_a.rs\n@@ -1,1 +1,1 @@\n-old_a\n+new_a\n"),
        "{copied}"
    );
    assert!(
        copied.contains("--- a/shell_b.rs\n+++ b/shell_b.rs\n@@ -0,0 +1,1 @@\n+added_b\n"),
        "{copied}"
    );
    assert_eq!(
        chat.read_with(cx, |chat, _| chat
            .copying(&crate::chat::output::CopyOf::Diff(turn(1)))
            .cloned()),
        Some(crate::chat::output::Copying::Copied)
    );
}

/// If any file's patch cannot be had (binary, too large, or snapshot gone),
/// "Copy diff" does not write an incomplete diff to the clipboard and reports
/// failure.
#[gpui::test]
fn copy_diff_fails_without_copying_when_a_patch_is_unavailable(cx: &mut TestAppContext) {
    for case in ["binary", "too_large", "gone"] {
        let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
        let cx = &mut cx;
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        };
        chat.update(cx, |chat, _| {
            let mut session = facts(chasm_model::Harness::Claude, "/w".into());
            session.worktree = Some((worktree.clone(), None));
            chat.facts = Some(session);
        });
        let rows = [
            prompt(1, 1, Some(action(1))),
            bash(2, 1, "touch ok.rs bad.bin"),
        ];
        for (seq, row) in rows.into_iter().enumerate() {
            timeline_delta(cx, seq as u64 + 1, upsert(row));
        }
        find::tests::frames(cx);

        let id = asked(cx, 0)
            .into_iter()
            .rev()
            .find(|(_, p)| *p == action(1))
            .unwrap()
            .0;
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.answer(
                id,
                Ok(FetchBody::Changes {
                    changes: Changes {
                        files: vec![git_file("ok.rs", 1, 0), git_file("bad.bin", 0, 0)],
                        end_snapshot: true,
                        ..Changes::default()
                    },
                }),
                cx,
            );
        });
        find::tests::frames(cx);

        cx.update(|_, cx| {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                gpui::ClipboardItem::new_string("untouched".into()),
            );
        });

        let at = cx
            .debug_bounds("copy-diff")
            .expect("copy-diff button")
            .center();
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);

        let fetches = asked_files(cx, 0);
        let id_ok = fetches.iter().find(|(_, p)| p == "ok.rs").unwrap().0;
        let id_bad = fetches.iter().find(|(_, p)| p == "bad.bin").unwrap().0;
        hub.update(cx, |hub, cx| {
            hub.answer(
                id_ok,
                Ok(FetchBody::ChangedFile {
                    patch: hunks_patch(1, 1, &["+ok"]),
                }),
                cx,
            );
            let bad = match case {
                "binary" => Ok(FetchBody::ChangedFile {
                    patch: chasm_protocol::FilePatch::Binary {},
                }),
                "too_large" => Ok(FetchBody::ChangedFile {
                    patch: chasm_protocol::FilePatch::TooLarge {},
                }),
                _ => Err(chasm_protocol::FetchError::NotFound {}),
            };
            hub.answer(id_bad, bad, cx);
        });
        find::tests::frames(cx);

        assert_eq!(
            clipboard_text(cx).as_deref(),
            Some("untouched"),
            "case {case}: incomplete diff must not overwrite clipboard"
        );
        assert_eq!(
            chat.read_with(cx, |chat, _| chat
                .copying(&crate::chat::output::CopyOf::Diff(turn(1)))
                .cloned()),
            Some(crate::chat::output::Copying::Failed),
            "case {case}: button must show failure"
        );
    }
}

/// Right-clicking an unopened shell-edited file does not fetch its patch yet
/// and offers a deferred `FileDiff::Turn`; once known to be binary/too large,
/// it disables "Copy diff" (`diff: None`) like the Changes panel.
#[gpui::test]
fn file_right_click_menu_defers_fetch_and_disables_unavailable_patches(cx: &mut TestAppContext) {
    let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
    let cx = &mut cx;
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    };
    chat.update(cx, |chat, _| {
        let mut session = facts(chasm_model::Harness::Claude, "/w".into());
        session.worktree = Some((worktree.clone(), None));
        chat.facts = Some(session);
    });
    let menus = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let menus = menus.clone();
        cx.subscribe(
            &chat,
            move |_, asked: &crate::file_actions::FileMenuRequested, _| {
                menus.borrow_mut().push(asked.file.clone());
            },
        )
        .detach();
    });
    let rows = [
        prompt(1, 1, Some(action(1))),
        bash(2, 1, "echo hi > shell_a.rs"),
    ];
    for (seq, row) in rows.into_iter().enumerate() {
        timeline_delta(cx, seq as u64 + 1, upsert(row));
    }
    find::tests::frames(cx);

    let id = asked(cx, 0)
        .into_iter()
        .rev()
        .find(|(_, p)| *p == action(1))
        .unwrap()
        .0;
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.answer(
            id,
            Ok(FetchBody::Changes {
                changes: Changes {
                    files: vec![git_file("shell_a.rs", 1, 0)],
                    end_snapshot: true,
                    ..Changes::default()
                },
            }),
            cx,
        );
    });
    find::tests::frames(cx);

    let at = cx.debug_bounds("card-file-0").expect("file row").center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    find::tests::frames(cx);

    // Right-clicking must not trigger a fetch before "Copy diff" is clicked.
    assert!(asked_files(cx, 0).is_empty());
    let first = menus.take().pop().expect("menu requested");
    assert_eq!(
        first.diff,
        Some(crate::file_actions::FileDiff::Turn(Box::new(
            crate::file_actions::TurnFileDiff {
                worktree: worktree.clone(),
                session: chat.read_with(cx, |chat, _| chat.session()),
                prompt: action(1),
                path: "shell_a.rs".into(),
                old_path: None,
                status: 'M',
            }
        )))
    );

    // Once opened and found to be binary, right-clicking disables "Copy diff".
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    let fetch_id = asked_files(cx, 0).pop().expect("opened file fetches").0;
    hub.update(cx, |hub, cx| {
        hub.answer(
            fetch_id,
            Ok(FetchBody::ChangedFile {
                patch: chasm_protocol::FilePatch::Binary {},
            }),
            cx,
        );
    });
    find::tests::frames(cx);

    let at = cx.debug_bounds("card-file-0").expect("file row").center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    find::tests::frames(cx);
    let second = menus.take().pop().expect("menu requested again");
    assert_eq!(second.diff, None);
}
