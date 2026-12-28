use super::*;

#[gpui::test]
fn ime_suspends_file_completion_through_a_delayed_search(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let names: Vec<String> = (0..5_000).map(|n| format!("f{n}.rs")).collect();
    let mut files: Vec<&str> = names.iter().map(String::as_str).collect();
    files.push("日本語.md");
    let _dir = in_files(&chat, &files, cx);
    cx.simulate_input("@");
    assert!(chat.read_with(cx, |c, _| c.completing.showing()));

    // Start another background search, then mark text before letting
    // the executor deliver its answer.
    let searches = chat.update(cx, |c, cx| {
        c.complete(true, cx);
        c.completing.detach_search();
        c.completing.searches()
    });
    let editor = chat.read_with(cx, |c, _| c.editor.clone());
    for (text, selection) in [("にほん", 3..3), ("日本", 0..2), ("日本", 2..2)] {
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(None, text, Some(selection), window, cx);
            });
        });
        cx.run_until_parked_with_frame();
        chat.read_with(cx, |c, _| {
            assert!(!c.completing.showing());
            assert!(c.completing.entries.is_empty());
            assert_eq!(c.completing.searches(), searches);
        });
    }
    // Even if Enter reaches the composer while the candidate is marked,
    // it must neither pick a file nor submit the draft.
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 0);
    assert_eq!(text(&chat, cx), "@日本");
    assert!(editor.read_with(cx, |e, _| e.is_composing()));
    // The IME commits the same candidate with the caret already at its end.
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(None, "日本", window, cx)
        });
    });
    cx.run_until_parked_with_frame();
    assert!(!editor.read_with(cx, |e, _| e.is_composing()));
    assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
    assert_eq!(sent(cx), 0);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "@日本語.md ");
    assert_eq!(editor_chips(&chat, cx).len(), 1);
}

#[gpui::test]
fn a_mention_is_a_chip_the_caret_and_backspace_take_whole(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let note = "Mobile Documents/Notes/Some note title.md";
    let dir = in_files(&chat, &[note], cx);
    let mention = format!("@\"{}\"", dir.path().join(note).display());
    let draft = format!("{mention} hi");
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(&draft, window, cx))
    });
    cx.run_until_parked_with_frame();
    let shown = editor_chips(&chat, cx);
    assert_eq!(shown.len(), 1);
    let chip = &shown[0];
    assert_eq!(chip.range, 0..mention.len());
    let label: Vec<&str> = chip.label.iter().map(|(t, _)| t.as_ref()).collect();
    assert_eq!(label, ["Some note title.md", " Notes"]);
    assert_eq!(chip.icon.as_deref(), Some(crate::icons::Icon::File.path()));
    // The text sent stays as typed.
    assert_eq!(text(&chat, cx), draft);

    // The caret steps over the chip in one go, both ways.
    cx.simulate_keystrokes("left left left");
    assert_eq!(caret_range(&chat, cx), mention.len()..mention.len());
    cx.simulate_keystrokes("left");
    assert_eq!(caret_range(&chat, cx), 0..0);
    cx.simulate_keystrokes("right");
    assert_eq!(caret_range(&chat, cx), mention.len()..mention.len());
    // A selection takes it whole, and copying copies its text.
    cx.simulate_keystrokes("shift-left");
    assert_eq!(caret_range(&chat, cx), 0..mention.len());
    cx.simulate_keystrokes(chasm_editor::secondary!("c"));
    let copied = cx.update(|_, cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
    });
    assert_eq!(copied.as_deref(), Some(mention.as_str()));
    // Backspace after it deletes it whole, and undo brings it back.
    cx.simulate_keystrokes("right backspace");
    assert_eq!(text(&chat, cx), " hi");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), draft);
    cx.run_until_parked_with_frame();
    assert_eq!(editor_chips(&chat, cx).len(), 1);
    // Delete before it does too.
    cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-up", "ctrl-home"));
    cx.simulate_keystrokes("delete");
    assert_eq!(text(&chat, cx), " hi");
}

fn github_item() -> chasm_model::GithubMention {
    let title = "use `x` & **y** \"q\" \\ [a](https://b.c) <b> @src/main.rs $deploy _z_\n\n# hi";
    let url = "https://github.com/acme/my_widget/pull/12";
    chasm_model::GithubMention::new(true, 12, title, url).unwrap()
}

/// Each kind of mention a chip stands for, with its file in the worktree.
fn mentions_of_each_kind() -> Vec<String> {
    let session = crate::sidebar::model::tests::id(9);
    let worktree = chasm_model::WorktreeMention {
        project: "Other project".into(),
        branch: Some("fix/it".into()),
        path: if cfg!(windows) { r"C:\other" } else { "/other" }.into(),
    };
    let commit = chasm_model::GitReference::commit("6c15e8d0a1b2c3d4", "drop the limit");
    vec![
        "@src/lib.rs".into(),
        "@\"docs/a b.md\"".into(),
        chasm_model::session_mention(session),
        chasm_model::SessionMention::turn(session, 2).to_string(),
        worktree.text(),
        commit.text(),
        github_item().text(),
    ]
}

const MENTIONED: &[&str] = &["src/lib.rs", "docs/a b.md"];

/// How many chips `prompt` shows once sent.
fn sent_chips(chat: &Entity<ChatView>, prompt: &str, cx: &mut VisualTestContext) -> usize {
    let doc = super::super::markdown::parse_prompt(prompt);
    let shown = chat.update(cx, |chat, cx| chat.prompt_decorations(&doc, cx));
    (shown.values().flatten())
        .filter(|s| s.chip.as_ref().is_some_and(|c| c.icon.is_some()))
        .count()
}

fn insert(chat: &Entity<ChatView>, mention: &str, cx: &mut VisualTestContext) {
    chat.update_in(cx, |chat, window, cx| {
        chat.insert_mention(mention.to_owned(), window, cx)
    });
    cx.run_until_parked_with_frame();
}

const START: &str = chasm_editor::by_platform!("cmd-up", "ctrl-home");

#[gpui::test]
fn text_typed_against_a_chip_is_set_apart_from_it(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let _dir = in_files(&chat, MENTIONED, cx);
    for mention in mentions_of_each_kind() {
        insert(&chat, &mention, cx);
        // Without the space the chip came with, right against it.
        cx.simulate_keystrokes("backspace");
        cx.simulate_input("after");
        cx.simulate_keystrokes(START);
        cx.simulate_input("before");
        let draft = format!("before {mention} after");
        assert_eq!(text(&chat, cx), draft);
        assert_eq!(caret_range(&chat, cx), 6..6);
        assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
        assert_eq!(sent_chips(&chat, &draft, cx), 1, "{mention}");
        // The space is part of the typing it came with.
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), format!("{mention} after"));
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), mention);
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(text(&chat, cx), format!("{mention} after"));
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        cx.simulate_keystrokes("backspace");
    }
}

#[gpui::test]
fn a_space_a_chip_needs_is_stepped_over_not_deleted(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let _dir = in_files(&chat, MENTIONED, cx);
    let mention = "@src/lib.rs";
    cx.simulate_input("ab");
    insert(&chat, mention, cx);
    cx.simulate_input("cd");
    let draft = format!("ab {mention} cd");
    assert_eq!(text(&chat, cx), draft);
    let end = 3 + mention.len();
    cx.simulate_keystrokes("left left backspace");
    assert_eq!(text(&chat, cx), draft);
    assert_eq!(caret_range(&chat, cx), end..end);
    cx.simulate_keystrokes("delete");
    assert_eq!(text(&chat, cx), draft);
    assert_eq!(caret_range(&chat, cx), end + 1..end + 1);
    cx.simulate_keystrokes("left left backspace");
    assert_eq!(caret_range(&chat, cx), 2..2);
    assert_eq!(editor_chips(&chat, cx).len(), 1);
    // Backspace goes on with the text before it.
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), format!("a {mention} cd"));
}

#[gpui::test]
fn text_that_only_looks_like_a_mention_is_left_as_it_is(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let _dir = in_files(&chat, MENTIONED, cx);
    let code =
        r##"mail me@host.com, foo(@Bar) r#"@commit:{"hash":"6c15e8d0","subject":"x"}"# a@b"##;
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(code, window, cx));
    });
    cx.run_until_parked_with_frame();
    assert_eq!(text(&chat, cx), code);
    assert_eq!(editor_chips(&chat, cx), []);
    assert_eq!(sent_chips(&chat, code, cx), 0);
    // An address pasted, or typed, in two parts.
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_input("me");
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text("@host.com", window, cx));
    });
    assert_eq!(text(&chat, cx), "me@host.com");
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_input("@host.com");
    cx.simulate_keystrokes(START);
    cx.run_until_parked_with_frame();
    cx.simulate_input("me");
    assert_eq!(text(&chat, cx), "me@host.com");
    assert_eq!(editor_chips(&chat, cx), []);
}

#[gpui::test]
fn text_composed_against_a_chip_is_set_apart_once_committed(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    let _dir = in_files(&chat, MENTIONED, cx);
    let editor = chat.read_with(cx, |c, _| c.editor.clone());
    let mention = "@src/lib.rs";
    insert(&chat, mention, cx);
    cx.simulate_keystrokes("backspace");
    for candidate in ["に", "日本"] {
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(None, candidate, None, window, cx)
            });
        });
        cx.run_until_parked_with_frame();
        assert_eq!(text(&chat, cx), format!("{mention}{candidate}"));
        assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
    }
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(None, "日本", window, cx)
        });
    });
    cx.run_until_parked_with_frame();
    let draft = format!("{mention} 日本");
    assert_eq!(text(&chat, cx), draft);
    assert_eq!(caret_range(&chat, cx), draft.len()..draft.len());
    assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), mention);
}

#[gpui::test]
fn a_pane_without_focus_shows_the_draft_as_it_is_now(cx: &mut TestAppContext) {
    let (chats, mut cx) = mount_split(cx);
    let cx = &mut cx;
    let mention = chasm_model::session_mention(crate::sidebar::model::tests::id(9));
    let first = format!("go on from {mention}");
    let lives = (1..=3).map(|n| (n, live(1, ""))).collect();
    serve_live(cx, lives, 0);
    let write = |draft: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, cx| a.composed(session(2), draft, cx))
        });
        cx.run_until_parked();
    };
    // Written elsewhere, such as in another window.
    for draft in [first.clone(), format!("{first} and {mention}")] {
        write(&draft, cx);
        assert_eq!(text(&chats[1], cx), draft);
        assert_eq!(
            editor_chips(&chats[1], cx).len(),
            draft.matches(&mention).count()
        );
        let kept = cx.update(|_, cx| {
            let actions = Actions::global(cx);
            actions
                .read(cx)
                .draft(session(2))
                .unwrap()
                .text()
                .to_owned()
        });
        assert_eq!(kept, draft);
    }
}
