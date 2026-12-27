use super::*;

#[gpui::test]
fn a_recognized_command_is_drawn_as_one_and_an_unknown_one_is_not(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/commit the fix");
    assert_eq!(emphasized(&chat, cx), [(0, 7)]);
    // The arguments stay plain, and the caret still sits in the text.
    assert_eq!(text(&chat, cx), "/commit the fix");
    cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    cx.simulate_input("/zzz fix");
    assert_eq!(emphasized(&chat, cx), []);
    // Chasm's own commands count as recognized too.
    cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    cx.simulate_input("/btw why");
    assert_eq!(emphasized(&chat, cx), [(0, 4)]);
    let label = chat.read_with(cx, |c, cx| c.own_send_label(&c.draft_text(cx)));
    assert_eq!(label, Some("Run"));
}

#[gpui::test]
fn commands_dont_answer_a_file_mention(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/co");
    assert_eq!(menu(&chat, cx).len(), 3);
    // Without a worktree there are no files to list.
    cx.simulate_input(" @co");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "");
    assert_eq!(sent(cx), 1);
}

#[gpui::test]
fn ime_suspends_file_completion_through_a_delayed_search(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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
        cx.run_until_parked();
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
    cx.run_until_parked();
    assert!(!editor.read_with(cx, |e, _| e.is_composing()));
    assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
    assert_eq!(sent(cx), 0);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "@日本語.md ");
    assert_eq!(editor_chips(&chat, cx).len(), 1);
}

#[gpui::test]
fn ime_rechecks_completion_on_unmark_and_cancel(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, &["日本語.md"], cx);
    cx.simulate_input("@日");
    assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
    let editor = chat.read_with(cx, |c, _| c.editor.clone());
    // Marking existing text and unmarking it change neither text nor caret.
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_and_mark_text_in_range(Some(1..2), "日", Some(1..1), window, cx);
        });
    });
    assert!(!chat.read_with(cx, |c, _| c.completing.showing()));
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.unmark_text(window, cx));
    });
    assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
    for candidate in ["ほん", ""] {
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(None, candidate, None, window, cx);
            });
        });
    }
    assert_eq!(text(&chat, cx), "@日");
    assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
}

#[gpui::test]
fn a_keystroke_starts_one_search_of_a_large_worktree(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    // More than are searched on the main thread.
    let names: Vec<String> = (0..5_001).map(|n| format!("f{n}.rs")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let _dir = in_files(&chat, &names, cx);
    cx.simulate_input("@");
    cx.run_until_parked();
    let before = chat.read_with(cx, |c, _| c.completing.searches());
    cx.simulate_input("f");
    cx.run_until_parked();
    let after = chat.read_with(cx, |c, _| c.completing.searches());
    assert_eq!(after - before, 1);
    assert!(chat.read_with(cx, |c, _| c.completing.showing()));
}

#[gpui::test]
fn an_at_browses_files_tab_opens_a_folder_and_enter_mentions(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, &["src/main.rs", "src/lib.rs", "README.md"], cx);
    cx.simulate_input("see @");
    cx.run_until_parked();
    assert_eq!(menu(&chat, cx), ["[src/]", "README.md"]);
    // Tab goes into a folder, and the menu lists what it holds.
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), "see @src/");
    assert_eq!(menu(&chat, cx), ["[src/lib.rs]", "src/main.rs"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "see @src/lib.rs ");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    // Backspace takes the space, then the whole mention.
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "see @src/lib.rs");
    assert_eq!(
        menu(&chat, cx),
        Vec::<String>::new(),
        "a finished mention is no query"
    );
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "see ");
    // Enter on a folder mentions it.
    cx.simulate_input("@");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "see @src/ ");
    // A mention of something that isn't there is plain text.
    cx.simulate_input("@nope");
    cx.run_until_parked();
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "see @src/ @nop");
}

#[gpui::test]
fn a_mentioned_session_goes_in_at_the_caret_as_a_chip(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let other = crate::sidebar::model::tests::id(9);
    let mention = format!("@session:{other}");
    cx.simulate_input("ask");
    chat.update_in(cx, |chat, window, cx| {
        chat.insert_mention(chasm_model::session_mention(other), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), format!("ask {mention} "));
    // Between words it is set apart on both sides. The caret steps
    // over the chip whole.
    cx.simulate_keystrokes("left left");
    let at = caret_range(&chat, cx);
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text("x", window, cx));
        chat.insert_mention(chasm_model::session_mention(other), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(at, 4..4);
    assert_eq!(text(&chat, cx), format!("ask x {mention} {mention} "));
    // A session the Index doesn't list shows muted, by its ID.
    let shown = editor_chips(&chat, cx);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].range, 6..6 + mention.len());
    assert_eq!(
        shown[0].icon.as_deref(),
        Some(crate::icons::Icon::Warn.path())
    );
}

#[gpui::test]
fn a_pasted_message_link_is_a_chip_and_opens_no_file_menu(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let other = crate::sidebar::model::tests::id(9);
    let link = chasm_model::SessionMention::turn(other, 2).to_string();
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(&link, window, cx));
    });
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), link);
    assert!(!chat.read_with(cx, |chat, _| chat.completing.showing()));
    let shown = editor_chips(&chat, cx);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].range, 0..link.len());
}

#[gpui::test]
fn pasted_session_links_of_this_channel_are_chips_over_unchanged_text(cx: &mut TestAppContext) {
    chasm_model::link::set_scheme("chasm-test".into());
    let (chat, cx) = asked(cx, commanding());
    let other = crate::sidebar::model::tests::id(9);
    let link = crate::links::session(chasm_model::SessionMention::turn(other, 2));
    let whole = crate::links::whole_session(other);
    let elsewhere = format!("chasm://session/{other}");
    let draft = format!("see ({link}), {whole}. not {elsewhere} or @session:{other}");
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(&draft, window, cx));
    });
    cx.run_until_parked();
    // Nothing is rewritten.
    assert_eq!(text(&chat, cx), draft);
    let ranges: Vec<_> = (editor_chips(&chat, cx).into_iter())
        .map(|c| draft[c.range].to_owned())
        .collect();
    assert_eq!(ranges, [link, whole, format!("@session:{other}")]);
}

#[gpui::test]
fn a_mention_is_a_chip_the_caret_and_backspace_take_whole(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let note = "Mobile Documents/Notes/Some note title.md";
    let dir = in_files(&chat, &[note], cx);
    let mention = format!("@\"{}\"", dir.path().join(note).display());
    let draft = format!("{mention} hi");
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(&draft, window, cx))
    });
    cx.run_until_parked();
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
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(mention.as_str()));
    // Backspace after it deletes it whole, and undo brings it back.
    cx.simulate_keystrokes("right backspace");
    assert_eq!(text(&chat, cx), " hi");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), draft);
    cx.run_until_parked();
    assert_eq!(editor_chips(&chat, cx).len(), 1);
    // Delete before it does too.
    cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-up", "ctrl-home"));
    cx.simulate_keystrokes("delete");
    assert_eq!(text(&chat, cx), " hi");
}

#[gpui::test]
fn clicking_a_file_chip_edits_its_path_in_place(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, &["docs/old note.md", "other.rs"], cx);
    let draft = r#"see @"docs/old note.md" and @other.rs "#;
    cx.simulate_input(draft);
    find::tests::frames(cx);
    let chips = editor_chips(&chat, cx);
    assert_eq!(chips.len(), 2);
    let range = &chips[0].range;
    let click_chip = |offset, cx: &mut VisualTestContext| {
        let at = chat.read_with(cx, |chat, cx| {
            chat.editor.read(cx).offset_bounds(offset).unwrap().center()
        });
        cx.simulate_click(at + gpui::point(px(3.), px(0.)), gpui::Modifiers::none());
        find::tests::frames(cx);
    };
    click_chip(range.start, cx);
    assert_eq!(text(&chat, cx), draft);
    assert_eq!(editor_chips(&chat, cx), chips[1..]);
    let caret = range.end - 1;
    assert_eq!(caret_range(&chat, cx), caret..caret);

    cx.simulate_keystrokes("shift-left shift-left");
    cx.simulate_input("txt");
    assert_eq!(
        text(&chat, cx),
        r#"see @"docs/old note.txt" and @other.rs "#
    );
    assert_eq!(editor_chips(&chat, cx).len(), 1);
    find::tests::frames(cx);

    let other = editor_chips(&chat, cx)[0].range.clone();
    click_chip(other.start, cx);
    assert_eq!(editor_chips(&chat, cx)[0].range.start, range.start);
    assert_eq!(caret_range(&chat, cx), other.end..other.end);
    cx.simulate_input("x");
    assert_eq!(
        text(&chat, cx),
        r#"see @"docs/old note.txt" and @other.rsx "#
    );
    cx.simulate_keystrokes("right");
    assert_eq!(editor_chips(&chat, cx).len(), 2);
}

#[gpui::test]
fn a_mention_of_a_missing_path_is_a_muted_chip(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let dir = in_files(&chat, &["here.md"], cx);
    cx.simulate_input("see @here.md and @gone.md ok");
    cx.run_until_parked();
    let shown = editor_chips(&chat, cx);
    let tips: Vec<String> = shown
        .iter()
        .map(|c| c.tooltip.as_deref().unwrap_or_default().to_owned())
        .collect();
    let at = |name: &str| crate::paths::tilde(&dir.path().join(name).display().to_string());
    assert_eq!(
        tips,
        [at("here.md"), format!("{} — not found", at("gone.md"))]
    );
    assert_eq!(
        shown[0].icon.as_deref(),
        Some(crate::icons::Icon::File.path())
    );
    assert_eq!(
        shown[1].icon.as_deref(),
        Some(crate::icons::Icon::Warn.path())
    );
    assert_ne!(shown[0].background, shown[1].background);
}

fn github_item() -> chasm_model::GithubMention {
    let title = "use `x` & **y** \"q\" \\ [a](https://b.c) <b> @src/main.rs $deploy _z_\n\n# hi";
    let url = "https://github.com/acme/my_widget/pull/12";
    chasm_model::GithubMention::new(true, 12, title, url).unwrap()
}

#[gpui::test]
fn a_github_item_shows_its_title_and_number_and_opens_its_page(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let item = github_item();
    for prompt in [
        format!("review {} please", item.text()),
        format!("- **do** this:\n- {}", item.text()),
    ] {
        let doc = super::super::markdown::parse_prompt(&prompt);
        let shown = chat.update(cx, |chat, cx| chat.prompt_decorations(&doc, cx));
        let chips: Vec<_> = (shown.values().flatten())
            .filter(|s| s.chip.is_some())
            .collect();
        assert_eq!(chips.len(), 2);
        assert!(chips[0].text.starts_with("use `x` & **y**"));
        assert_eq!(chips[1].text, " #12");
        let Some(chasm_ui::inline_text::Link::Action(link)) = &chips[0].link else {
            panic!("no link");
        };
        cx.update(|window, cx| (link.open)(window, cx));
        assert_eq!(cx.opened_url().as_ref(), Some(&item.url));
    }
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
    cx.run_until_parked();
}

const START: &str = chasm_editor::by_platform!("cmd-up", "ctrl-home");

#[gpui::test]
fn text_typed_against_a_chip_is_set_apart_from_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, MENTIONED, cx);
    for mention in mentions_of_each_kind() {
        cx.simulate_input("ab");
        insert(&chat, &mention, cx);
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
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        cx.simulate_keystrokes("backspace");
    }
}

#[gpui::test]
fn punctuation_stays_against_a_chip_until_text_follows_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, MENTIONED, cx);
    insert(&chat, "@src/lib.rs", cx);
    cx.simulate_keystrokes("backspace");
    cx.simulate_input(".");
    assert_eq!(text(&chat, cx), "@src/lib.rs.");
    assert_eq!(editor_chips(&chat, cx).len(), 1);
    cx.simulate_input("Then");
    assert_eq!(text(&chat, cx), "@src/lib.rs. Then");
    assert_eq!(editor_chips(&chat, cx).len(), 1);
}

#[gpui::test]
fn a_chip_pasted_against_a_word_is_set_apart(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, MENTIONED, cx);
    for mention in mentions_of_each_kind() {
        insert(&chat, &mention, cx);
        cx.simulate_keystrokes("backspace shift-left");
        cx.simulate_keystrokes(chasm_editor::secondary!("x"));
        assert_eq!(text(&chat, cx), "");
        cx.simulate_input("seeit");
        cx.simulate_keystrokes("left left");
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), format!("see {mention} it"));
        assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        cx.simulate_keystrokes("backspace");
    }
}

#[gpui::test]
fn text_that_only_looks_like_a_mention_is_left_as_it_is(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, MENTIONED, cx);
    let code =
        r##"mail me@host.com, foo(@Bar) r#"@commit:{"hash":"6c15e8d0","subject":"x"}"# a@b"##;
    chat.update_in(cx, |chat, window, cx| {
        chat.editor
            .update(cx, |e, cx| e.paste_text(code, window, cx));
    });
    cx.run_until_parked();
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
    cx.run_until_parked();
    cx.simulate_input("me");
    assert_eq!(text(&chat, cx), "me@host.com");
    assert_eq!(editor_chips(&chat, cx), []);
}

#[gpui::test]
fn text_composed_against_a_chip_is_set_apart_once_committed(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let _dir = in_files(&chat, MENTIONED, cx);
    let editor = chat.read_with(cx, |c, _| c.editor.clone());
    for mention in mentions_of_each_kind() {
        insert(&chat, &mention, cx);
        cx.simulate_keystrokes("backspace");
        for candidate in ["に", "日本"] {
            cx.update(|window, cx| {
                editor.update(cx, |e, cx| {
                    e.replace_and_mark_text_in_range(None, candidate, None, window, cx)
                });
            });
            cx.run_until_parked();
            assert_eq!(text(&chat, cx), format!("{mention}{candidate}"));
            assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
        }
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_text_in_range(None, "日本", window, cx)
            });
        });
        cx.run_until_parked();
        let draft = format!("{mention} 日本");
        assert_eq!(text(&chat, cx), draft);
        assert_eq!(caret_range(&chat, cx), draft.len()..draft.len());
        assert_eq!(editor_chips(&chat, cx).len(), 1, "{mention}");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), mention);
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        cx.simulate_keystrokes("backspace");
    }
}
