use super::*;

#[gpui::test]
fn composer_undo_splits_typing_after_a_pause(cx: &mut TestAppContext) {
    use std::time::Duration;

    let (chat, cx) = asked(cx, live(1, ""));
    cx.simulate_input("f");
    for key in ["i", "r", "s", "t"] {
        cx.executor().advance_clock(Duration::from_millis(750));
        cx.simulate_input(key);
    }
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.simulate_input(" second");
    assert_eq!(text(&chat, cx), "first second");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "first");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "");
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert_eq!(text(&chat, cx), "first");
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert_eq!(text(&chat, cx), "first second");
}

#[gpui::test]
fn composer_undo_keeps_a_slow_ime_conversion_together(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;

    let (chat, cx) = asked(cx, live(1, ""));
    let editor = chat.read_with(cx, |chat, _| chat.editor.clone());
    cx.simulate_input("first ");
    for preedit in ["に", "にほん"] {
        editor.update_in(cx, |e, window, cx| {
            e.replace_and_mark_text_in_range(None, preedit, None, window, cx);
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
    }
    editor.update_in(cx, |e, window, cx| {
        let caret = "first に".len();
        e.select_range(caret..caret, cx);
        e.replace_text_in_range(None, "日本", window, cx);
    });
    cx.simulate_input("!");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "first 日本");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "first ");
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert_eq!(text(&chat, cx), "first 日本");
}

#[gpui::test]
fn files_dropped_on_the_transcript_go_into_the_composer(cx: &mut TestAppContext) {
    use gpui::{FileDropEvent, point};

    let (chat, cx) = asked(cx, live(1, ""));
    let (home, _paths) = store(cx);
    let png = home.path().join("shot.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([9, 8, 7]))
        .save(&png)
        .unwrap();
    let paths = ExternalPaths(vec![png, "/tmp/notes.txt".into()].into());
    let drop_over = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.drop_over);
    // The first chat's transcript, far above its composer.
    let at = point(px(40.), px(40.));
    cx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: paths.clone(),
    });
    assert!(drop_over(cx), "the composer doesn't show it takes the drop");
    cx.simulate_event(FileDropEvent::Submit { position: at });
    cx.run_until_parked();
    assert!(!drop_over(cx));
    assert!(matches!(
        &chips(&chat, cx)[..],
        [chasm_model::Attachment::Image {
            width: 4,
            height: 3,
            ..
        }]
    ));
    assert_eq!(text(&chat, cx), "@/tmp/notes.txt ");

    // A read-only chat beside it takes none.
    let width = cx.update(|window, _| window.viewport_size().width);
    let beside = point(width / 2., px(40.));
    cx.simulate_event(FileDropEvent::Entered {
        position: beside,
        paths,
    });
    assert!(!drop_over(cx));
    cx.simulate_event(FileDropEvent::Submit { position: beside });
    cx.run_until_parked();
    assert_eq!(chips(&chat, cx).len(), 1);
    assert_eq!(text(&chat, cx), "@/tmp/notes.txt ");
}

#[gpui::test]
fn edit_as_text_swaps_a_chip_for_its_text_as_one_undo_step(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let pending = attachments::Pending::Text("one\ntwo".into());
    let pasted = attachments::import(&paths, pending).unwrap();
    cx.simulate_input("see ");
    chat.update(cx, |chat, cx| {
        let session = chat.session;
        (chat.actions).update(cx, |a, cx| {
            a.set_attachments(session, vec![pasted.clone()], cx)
        });
    });

    assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
    chat.update_in(cx, |chat, window, cx| {
        chat.edit_as_text(&pasted, window, cx)
    });
    assert_eq!(text(&chat, cx), "see one\ntwo");
    assert!(chips(&chat, cx).is_empty());
    // Typing after it is a step of its own.
    cx.simulate_input("!");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "see one\ntwo");
    assert!(chips(&chat, cx).is_empty());
    // Undone, the chip is back in place of the text; redone, it goes.
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "see ");
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert_eq!(text(&chat, cx), "see one\ntwo");
    assert!(chips(&chat, cx).is_empty());
    // An unfinished composition that returns to the original text
    // leaves the conversion as the next undo step.
    let editor = chat.read_with(cx, |chat, _| chat.editor.clone());
    editor.update_in(cx, |e, window, cx| {
        use gpui::EntityInputHandler;
        e.select_range(4..7, cx);
        for preedit in ["x", "one"] {
            e.replace_and_mark_text_in_range(None, preedit, None, window, cx);
        }
        e.undo(cx);
    });
    assert_eq!(text(&chat, cx), "see ");
    assert_eq!(chips(&chat, cx), [pasted]);
}

#[gpui::test]
fn converting_a_chip_over_identical_text_undoes_only_the_chip(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let pasted = attachments::import(&paths, attachments::Pending::Text("same".into())).unwrap();
    cx.simulate_input("same");
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    chat.update_in(cx, |chat, window, cx| {
        let session = chat.session;
        chat.actions.update(cx, |a, cx| {
            a.set_attachments(session, vec![pasted.clone()], cx)
        });
        chat.edit_as_text(&pasted, window, cx);
    });
    assert!(chips(&chat, cx).is_empty());
    assert_eq!(text(&chat, cx), "same");
    cx.simulate_input("!");
    assert_eq!(text(&chat, cx), "same!");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "same");
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert!(chips(&chat, cx).is_empty());
    assert_eq!(text(&chat, cx), "same");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "");
    assert_eq!(chips(&chat, cx), [pasted]);
}

#[gpui::test]
fn backspace_at_the_start_picks_a_chip_then_removes_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, [one, two]) = two_chips(&chat, cx);
    cx.simulate_input("hi");
    // Mid-text, Backspace deletes text and leaves the chips be.
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "h");
    assert_eq!(picked(&chat, cx), None);
    cx.simulate_keystrokes("left backspace");
    assert_eq!(picked(&chat, cx), Some(1));
    assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
    cx.simulate_keystrokes("backspace");
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
    assert_eq!(picked(&chat, cx), Some(0));
    cx.simulate_keystrokes("backspace");
    assert!(chips(&chat, cx).is_empty());
    assert_eq!(picked(&chat, cx), None);
    assert_eq!(text(&chat, cx), "h");
    // Each removal is an undo step that brings its chip back.
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
    assert_eq!(text(&chat, cx), "h");
    cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
}

#[gpui::test]
fn arrows_move_the_chip_pick_and_escape_or_typing_ends_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, [one, two]) = two_chips(&chat, cx);
    cx.simulate_keystrokes("backspace left");
    assert_eq!(picked(&chat, cx), Some(0));
    cx.simulate_keystrokes("left");
    assert_eq!(picked(&chat, cx), Some(0));
    cx.simulate_keystrokes("right");
    assert_eq!(picked(&chat, cx), Some(1));
    // Past the last chip, back to the text.
    cx.simulate_keystrokes("right");
    assert_eq!(picked(&chat, cx), None);
    cx.simulate_keystrokes("backspace escape");
    assert_eq!(picked(&chat, cx), None);
    assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
    cx.simulate_keystrokes("backspace left");
    cx.simulate_input("x");
    assert_eq!(picked(&chat, cx), None);
    assert_eq!(text(&chat, cx), "x");
    // Delete removes a picked chip too.
    cx.simulate_keystrokes("left backspace left delete");
    assert_eq!(chips(&chat, cx), [two]);
    assert_eq!(picked(&chat, cx), Some(0));
}

#[gpui::test]
fn the_pick_goes_through_the_attachments_as_they_show(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let clip = chasm_model::Attachment::Video {
        path: "/tmp/clip.mp4".into(),
        bytes: 10,
        duration_ms: None,
        poster: None,
    };
    let pasted = attachments::import(&paths, attachments::Pending::Text("one".into())).unwrap();
    chat.update(cx, |chat, cx| {
        let session = chat.session;
        let list = vec![clip.clone(), pasted.clone()];
        chat.actions
            .update(cx, |a, cx| a.set_attachments(session, list, cx));
    });
    // The video without a still is a chip, after the pasted text's
    // tile, so it is the last on screen and Backspace picks it first.
    let shown = chat.read_with(cx, |chat, cx| chat.on_screen(cx));
    assert_eq!(shown, [pasted.clone(), clip.clone()]);
    cx.simulate_keystrokes("backspace");
    assert_eq!(picked(&chat, cx), Some(1));
    cx.simulate_keystrokes("left");
    assert_eq!(picked(&chat, cx), Some(0));
    cx.simulate_keystrokes("right backspace");
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
    assert_eq!(picked(&chat, cx), Some(0));
    // Undone, it comes back where it was in the draft.
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(chips(&chat, cx), [clip, pasted]);
}

#[gpui::test]
fn a_pasted_text_s_tile_opens_it_whole_to_copy_or_insert(cx: &mut TestAppContext) {
    use find::tests::frames;

    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let pasted =
        attachments::import(&paths, attachments::Pending::Text("one\ntwo".into())).unwrap();
    cx.simulate_input("see ");
    chat.update(cx, |chat, cx| {
        let session = chat.session;
        (chat.actions).update(cx, |a, cx| {
            a.set_attachments(session, vec![pasted.clone()], cx)
        });
    });
    frames(cx);
    let click = |selector: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_click(at, gpui::Modifiers::none());
        frames(cx);
    };
    let open =
        |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.pasted_view.is_some());

    click("attachment-0", cx);
    assert!(open(cx));
    assert!(cx.debug_bounds("pasted-view").is_some());
    let lines = chat.read_with(cx, |chat, _| chat.pasted_view_lines());
    assert_eq!(lines, ["one", "two"]);
    // It no longer opens inside the composer.
    assert_eq!(text(&chat, cx), "see ");
    cx.simulate_keystrokes("escape");
    assert!(!open(cx));
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));

    click("attachment-0", cx);
    click("pasted-copy", cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("one\ntwo"));
    assert!(open(cx));
    click("pasted-insert", cx);
    assert!(!open(cx));
    assert_eq!(text(&chat, cx), "see one\ntwo");
    assert!(chips(&chat, cx).is_empty());
    // Undone, the tile is back.
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(chips(&chat, cx), [pasted]);
}

#[gpui::test]
fn a_long_paste_is_a_chip_unless_pasted_as_text(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, _paths) = store(cx);
    let long = "a line of a long paste\n".repeat(attachments::LARGE_PASTE / 10);
    let paste = |keys: &str, cx: &mut VisualTestContext| {
        let item = gpui::ClipboardItem::new_string(long.clone());
        cx.update(|_, cx| cx.set_global(chasm_editor::ClipboardOverride(Some(item))));
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };

    cx.simulate_input("before");
    paste(chasm_editor::secondary!("shift-v"), cx);
    assert_eq!(text(&chat, cx), format!("before{long}"));
    assert!(chips(&chat, cx).is_empty());

    cx.simulate_input("!");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), format!("before{long}"));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "before");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "");
    paste(chasm_editor::secondary!("v"), cx);
    assert_eq!(text(&chat, cx), "");
    assert!(matches!(
        chips(&chat, cx)[..],
        [chasm_model::Attachment::Text { .. }]
    ));
    // The new chip says how to paste as text, until the text changes.
    assert!(chat.read_with(cx, |chat, _| chat.fresh_paste));
    cx.simulate_input("x");
    assert!(!chat.read_with(cx, |chat, _| chat.fresh_paste));
}

#[gpui::test]
fn a_paste_too_long_to_send_in_full_says_it_goes_as_a_file(cx: &mut TestAppContext) {
    use find::tests::frames;

    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let half = chasm_model::INLINE_TEXT as usize / 2 + 1;
    let [small, large] = [("a", half), ("b", half + 1)].map(|(c, n)| {
        attachments::import(&paths, attachments::Pending::Text(c.repeat(n))).unwrap()
    });
    let attach = |list: Vec<chasm_model::Attachment>, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            (chat.actions).update(cx, |a, cx| a.set_attachments(session, list, cx));
        });
        frames(cx);
    };
    attach(vec![small.clone()], cx);
    assert!(cx.debug_bounds("attachment-0").is_some());
    assert!(cx.debug_bounds("attachment-by-file-0").is_none());
    // Together they are too long: the larger goes as a file.
    attach(vec![small.clone(), large], cx);
    assert!(cx.debug_bounds("attachment-by-file-0").is_none());
    assert!(cx.debug_bounds("attachment-by-file-1").is_some());
    attach(vec![small], cx);
    assert!(cx.debug_bounds("attachment-by-file-0").is_none());

    // The message counts too.
    chat.update(cx, |chat, cx| {
        (chat.editor).update(cx, |e, cx| e.set_text(&"y".repeat(half), cx));
    });
    frames(cx);
    assert!(cx.debug_bounds("attachment-by-file-0").is_some());
}

#[gpui::test]
fn cmd_s_stashes_the_draft_and_the_stash_tab_restores_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let notice = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .notice(session(1))
                .map(str::to_owned)
        })
    };
    cx.simulate_keystrokes(chasm_editor::secondary!("s"));
    assert!(notice(cx).is_some_and(|n| n.starts_with("Nothing to stash")));

    // Typed and not saved yet, it goes at once, and not to the agent.
    cx.simulate_input("long prompt");
    cx.simulate_keystrokes(chasm_editor::secondary!("s"));
    assert_eq!(text(&chat, cx), "");
    assert_eq!(sent(cx), 0);
    assert!(cx.update(|_, cx| {
        Actions::global(cx)
            .read(cx)
            .draft(session(1))
            .is_some_and(|d| d.sending())
    }));
    assert!(cx.debug_bounds("stash-tab").is_none());

    // chasmd's stash shows as a tab, which opens its drawer; Escape
    // closes it.
    let id = chasm_client::new_action_id();
    let stashed = chasm_protocol::LiveSnapshot {
        stash: vec![chasm_protocol::StashedDraft {
            id,
            text: "long prompt".into(),
            attachments: Vec::new(),
            stashed_ms: 0,
        }],
        ..live(2, "")
    };
    serve_live(cx, vec![(1, stashed)], 1);
    let tab = cx.debug_bounds("stash-tab").expect("the stash tab");
    assert!(cx.debug_bounds("stash-drawer").is_none());
    cx.simulate_click(tab.center(), gpui::Modifiers::none());
    assert!(cx.debug_bounds("stash-drawer").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("stash-drawer").is_none());
}

#[gpui::test]
fn a_stashed_row_restores_though_a_frame_comes_between_press_and_release(cx: &mut TestAppContext) {
    let id = chasm_client::new_action_id();
    let stashed = chasm_protocol::LiveSnapshot {
        stash: vec![chasm_protocol::StashedDraft {
            id,
            text: "long prompt".into(),
            attachments: Vec::new(),
            stashed_ms: 0,
        }],
        ..live(1, "")
    };
    let (_chat, cx) = asked(cx, stashed);
    let tab = cx.debug_bounds("stash-tab").expect("the stash tab");
    cx.simulate_click(tab.center(), gpui::Modifiers::none());
    let drawer = cx.debug_bounds("stash-drawer").expect("the drawer");
    let row = gpui::point(drawer.center().x, drawer.bottom() - gpui::px(16.));
    cx.simulate_mouse_down(row, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(row, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| {
        Actions::global(cx)
            .read(cx)
            .is_busy(&crate::actions::Busy::Stashed(session(1), id))
    }));
    assert!(cx.debug_bounds("stash-drawer").is_none());
}

#[gpui::test]
fn the_menu_says_it_is_loading_until_the_list_is_in(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, cataloged(true, false));
    let shows = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    };
    cx.simulate_input("/zz");
    assert!(shows("commands-loading", cx));
    assert_eq!(menu(&chat, cx), Vec::<String>::new());

    // Once read, the list rules out what was typed, and offers the rest.
    serve_live(cx, vec![(1, cataloged(false, true))], 1);
    assert!(!shows("commands-loading", cx));
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    cx.simulate_keystrokes("backspace backspace");
    cx.simulate_input("com");
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    assert!(!shows("commands-refreshing", cx));

    // A list read before shows while a fresh one is on its way.
    serve_live(cx, vec![(1, cataloged(true, true))], 2);
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    assert!(shows("commands-refreshing", cx));
}

#[gpui::test]
fn tab_chooses_an_agent_by_its_mention(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/exp");
    assert_eq!(menu(&chat, cx), ["[Explore]"]);
    cx.simulate_keystrokes("tab");
    assert_eq!(text(&chat, cx), "@agent-Explore ");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "/exp", "choosing wasn't one undo step");
}

#[gpui::test]
fn escape_closes_the_menu_until_the_word_is_left(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/c");
    cx.simulate_keystrokes("escape");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    assert_eq!(text(&chat, cx), "/c");
    // Typing on in the word keeps it closed.
    cx.simulate_input("o");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    // Enter sends what is typed.
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1);
}
