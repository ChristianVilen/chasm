use super::*;
use gpui::Action;

#[gpui::test]
fn empty_marked_paste_has_its_own_undo_step(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("keep", cx));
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
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("a @chip", cx));
    editor.update_in(cx, |editor, window, cx| {
        let chip = Chip {
            range: 2..7,
            icon: None,
            icon_color: gpui::red(),
            label: vec![("chip".into(), gpui::red())],
            background: gpui::blue(),
            border: None,
            tooltip: None,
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

#[gpui::test]
fn clearing_expired_styles_releases_storage_without_reshaping(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;

    let editor = cx.new(|cx| Editor::new("file cmd", cx));
    editor.update(cx, |editor, cx| {
        let chip = Chip {
            range: 0..4,
            icon: None,
            icon_color: gpui::red(),
            label: vec![("file".into(), gpui::red())],
            background: gpui::blue(),
            border: None,
            tooltip: Some("path".into()),
        };
        editor.set_chips(vec![chip], cx);
        editor.set_emphasis(vec![(5..8, gpui::red())], cx);
        assert_eq!(editor.chips().len(), 1);
        assert_eq!(editor.emphasis().len(), 1);
        editor.set_text("plain", cx);
        let epoch = editor.shaping_epoch;
        editor.set_chips(vec![], cx);
        editor.set_emphasis(vec![], cx);
        assert_eq!(editor.shaping_epoch, epoch);
        assert_eq!(
            (editor.chips.is_some(), editor.emphasis.is_some()),
            (false, false)
        );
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

#[test]
fn the_selection_replaces_the_extra_ranges_it_overlaps() {
    let extra = [0..5, 10..20];
    assert_eq!(all_ranges(&extra, 7..7), [0..5, 10..20]);
    assert_eq!(all_ranges(&extra, 6..8), [0..5, 6..8, 10..20]);
    assert_eq!(all_ranges(&extra, 18..30), [0..5, 18..30]);
    assert_eq!(all_ranges(&extra[..1], 6..8), [0..5, 6..8]);
}

#[test]
fn ctrl_keys_are_unique_and_do_not_use_super() {
    let bindings = ctrl_bindings();
    let mut keys = std::collections::HashSet::new();
    for binding in &bindings {
        let key = format!("{:?}", binding.keystrokes());
        assert!(keys.insert(key.clone()), "duplicate binding: {key}");
        assert!(
            !binding
                .keystrokes()
                .iter()
                .any(|key| key.modifiers().platform)
        );
    }
    let select_all = bindings
        .iter()
        .find(|binding| binding.action().name() == SelectAll.name())
        .unwrap();
    assert!(select_all.keystrokes()[0].modifiers().control);
    assert_eq!(select_all.keystrokes()[0].key(), "a");
}

#[cfg(target_os = "macos")]
#[test]
fn a_key_names_the_editor_action_it_runs() {
    let action = |k: &str| {
        let k = gpui::Keystroke::parse_with_os(k, gpui::OperatingSystem::Mac).unwrap();
        action_for(&k).map(|a| a.name())
    };
    assert_eq!(action("ctrl-n"), Some(Down.name()));
    assert_eq!(action("ctrl-f"), Some(Right.name()));
    assert_eq!(action("ctrl-t"), None);
}
