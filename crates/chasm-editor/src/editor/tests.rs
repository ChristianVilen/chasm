use super::*;

#[gpui::test]
fn empty_marked_paste_has_its_own_undo_step(cx: &mut gpui::TestAppContext) {
    let (editor, mut cx) = cx.add_window_view(|_, cx| Editor::new("keep", cx));
    let cx = &mut cx;
    editor.update_in(cx, |editor, window, cx| {
        editor.select_range(0..4, cx);
        editor.paste_text_marked("", 1, window, cx);
        assert_eq!(editor.text(), "keep");
        assert_eq!(editor.buffer.undo_mark(), Some(1));
        assert!(editor.undo(cx));
        assert_eq!(editor.buffer.redo_mark(), Some(1));
    });
}

#[gpui::test]
fn deleting_a_chip_does_not_join_the_next_backspace(cx: &mut gpui::TestAppContext) {
    let (editor, mut cx) = cx.add_window_view(|_, cx| Editor::new("a @chip", cx));
    let cx = &mut cx;
    editor.update_in(cx, |editor, window, cx| {
        let chip = Chip {
            range: 2..7,
            icon: None,
            icon_color: gpui::red(),
            label: vec![("chip".into(), gpui::red())],
            background: gpui::blue(),
            border: None,
            tooltip: None,
            held: false,
        };
        for selection in [2..2, 2..7] {
            editor.set_chips(vec![chip.clone()], cx);
            editor.select_range(selection.clone(), cx);
            if selection.is_empty() {
                editor.delete_by(true, Buffer::delete_forward, window, cx);
            } else {
                editor.delete_by(false, Buffer::backspace, window, cx);
            }
            assert_eq!(editor.text(), "a ");
            editor.delete_by(false, Buffer::backspace, window, cx);
            assert_eq!(editor.text(), "a");
            editor.undo(cx);
            assert_eq!(editor.text(), "a ");
            editor.undo(cx);
            assert_eq!(editor.text(), "a @chip");
            assert_eq!(editor.selected_range(), selection);
        }
    });
}

#[test]
fn added_ranges_stay_ordered_and_replace_overlaps() {
    let mut ranges = Vec::new();
    add_range(&mut ranges, 10..20);
    add_range(&mut ranges, 0..5);
    add_range(&mut ranges, 30..40);
    assert_eq!(ranges, [0..5, 10..20, 30..40]);
    // Touching ranges don't overlap.
    add_range(&mut ranges, 5..10);
    assert_eq!(ranges, [0..5, 5..10, 10..20, 30..40]);
    add_range(&mut ranges, 15..35);
    assert_eq!(ranges, [0..5, 5..10, 15..35]);
    add_range(&mut ranges, 3..3);
    assert_eq!(ranges, [0..5, 5..10, 15..35]);
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[gpui::test]
fn mouse_selection_writes_primary_without_clobbering_on_select_all(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    cx.update(init);
    let (editor, mut cx) = cx.add_window_view(|_, cx| Editor::new("hello world", cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();

    let primary = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            cx.read_clipboard(gpui::ClipboardKind::Primary)
                .and_then(|item| item.text())
        })
    };
    let clipboard = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())
        })
    };
    let pos_at = |offset: usize, cx: &mut gpui::VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            let rect = editor
                .layout
                .as_ref()
                .expect("editor laid out")
                .caret_bounds(offset, Affinity::Downstream);
            rect.center()
        })
    };

    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("clipboard-kept".into()),
        );
    });

    // Drag selects "hello" and writes PRIMARY without touching CLIPBOARD.
    let p0 = pos_at(0, cx);
    let p5 = pos_at(5, cx);
    cx.simulate_mouse_down(p0, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(p5, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(p5, MouseButton::Left, Modifiers::none());
    assert_eq!(editor.read_with(cx, |e, _| e.selected_range()), 0..5);
    assert_eq!(primary(cx).as_deref(), Some("hello"));
    assert_eq!(clipboard(cx).as_deref(), Some("clipboard-kept"));

    // Plain click (empty selection) leaves PRIMARY untouched.
    let p7 = pos_at(7, cx);
    cx.simulate_mouse_down(p7, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(p7, MouseButton::Left, Modifiers::none());
    assert_eq!(primary(cx).as_deref(), Some("hello"));

    // Programmatic SelectAll (Ctrl+A) must NOT clobber PRIMARY, even mid-drag.
    cx.update(|_, cx| {
        write_primary_text(cx, "kept-primary");
    });
    cx.simulate_keystrokes("ctrl-a");
    assert_eq!(editor.read_with(cx, |e, _| e.selected_range()), 0..11);
    assert_eq!(primary(cx).as_deref(), Some("kept-primary"));
    cx.simulate_mouse_down(p0, MouseButton::Left, Modifiers::none());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_mouse_up(p0, MouseButton::Left, Modifiers::none());
    assert_eq!(editor.read_with(cx, |e, _| e.selected_range()), 0..11);
    assert_eq!(primary(cx).as_deref(), Some("kept-primary"));

    // Unfocused select_all_on_focus_click (e.g. browser address bar) must NOT clobber PRIMARY.
    cx.update(|window, cx| {
        window.blur(cx);
        cx.write_clipboard(
            gpui::ClipboardKind::Primary,
            ClipboardItem::new_string("user-primary".into()),
        );
    });
    editor.update(cx, |editor, _| editor.set_select_all_on_focus_click(true));
    cx.simulate_mouse_down(p5, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(p5, MouseButton::Left, Modifiers::none());
    assert_eq!(editor.read_with(cx, |e, _| e.selected_range()), 0..11);
    assert_eq!(primary(cx).as_deref(), Some("user-primary"));
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[gpui::test]
fn middle_click_and_shift_insert_paste_primary(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    cx.update(init);
    let (editor, mut cx) = cx.add_window_view(|_, cx| Editor::new("hello world", cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();

    let pos_at = |offset: usize, cx: &mut gpui::VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            editor
                .layout
                .as_ref()
                .expect("editor laid out")
                .caret_bounds(offset, Affinity::Downstream)
                .center()
        })
    };

    // Unfocused editor with select_all_on_focus_click + existing selection:
    // middle click focuses, skips select_all_on_focus_click, collapses selection to click pos, and pastes PRIMARY.
    editor.update(cx, |editor, cx| {
        editor.set_select_all_on_focus_click(true);
        editor.select_range(0..5, cx);
    });
    cx.update(|window, cx| {
        window.blur(cx);
        cx.write_clipboard(
            gpui::ClipboardKind::Primary,
            ClipboardItem::new_string("!".into()),
        );
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("CLIP".into()),
        );
    });
    let p5 = pos_at(5, cx);
    cx.simulate_mouse_down(p5, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(p5, MouseButton::Middle, Modifiers::none());
    cx.update(|window, cx| {
        assert!(editor.read(cx).focus_handle(cx).is_focused(window));
    });
    assert_eq!(
        editor.read_with(cx, |e, _| e.text().to_owned()),
        "hello! world"
    );
    assert_eq!(editor.read_with(cx, |e, _| e.selected_range()), 6..6);

    // Shift+Insert pastes PRIMARY at current selection (replacing selected text).
    editor.update(cx, |editor, cx| editor.select_range(7..12, cx));
    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Primary,
            ClipboardItem::new_string("linux".into()),
        );
    });
    cx.simulate_keystrokes("shift-insert");
    assert_eq!(
        editor.read_with(cx, |e, _| e.text().to_owned()),
        "hello! linux"
    );

    // Read-only editor focuses on middle click and ignores both middle-click and Shift+Insert pastes.
    editor.update(cx, |editor, cx| editor.set_read_only(true, cx));
    cx.update(|window, cx| window.blur(cx));
    let p0 = pos_at(0, cx);
    cx.simulate_mouse_down(p0, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(p0, MouseButton::Middle, Modifiers::none());
    cx.update(|window, cx| {
        assert!(editor.read(cx).focus_handle(cx).is_focused(window));
    });
    assert_eq!(
        editor.read_with(cx, |e, _| e.text().to_owned()),
        "hello! linux"
    );
    cx.simulate_keystrokes("shift-insert");
    assert_eq!(
        editor.read_with(cx, |e, _| e.text().to_owned()),
        "hello! linux"
    );
}
