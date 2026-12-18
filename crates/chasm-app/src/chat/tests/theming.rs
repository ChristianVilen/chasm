use super::*;

#[gpui::test]
fn theme_switch_updates_chat_markup_diffs_and_editor_preserving_state(cx: &mut TestAppContext) {
    use chasm_config::{ThemeId, ThemeSetting};
    use chasm_ui::scheme;
    use std::cell::Cell;

    cx.update(chasm_ui::theme::init);
    let (host, cx) = mount(cx);
    let left = host.read_with(cx, |h, _| h.left.clone());
    let editor = left.read_with(cx, |chat, _| chat.editor.clone());

    let editor_notified = Rc::new(Cell::new(0usize));
    let notified = editor_notified.clone();
    let _sub = cx.update(|_, cx| cx.observe(&editor, move |_, _| notified.set(notified.get() + 1)));

    // Type draft text into the composer, select a range, focus it, and seed DiffCache.
    editor.update_in(cx, |e, window, cx| {
        e.set_text("keep this draft", cx);
        e.select_range(5..9, cx);
        window.focus(&e.focus_handle(cx), cx);
    });
    let edit_id = chasm_model::ItemId::tool(chasm_model::RunSeq(1), "edit-1");
    let input = serde_json::json!({
        "file_path": "src/main.rs",
        "old_string": "let a = 1;",
        "new_string": "let a = 2;"
    });
    left.update(cx, |chat, cx| {
        let edit = diff::Edit {
            id: &edit_id,
            rev: chasm_protocol::ItemRev { epoch: 1, n: 1 },
            tool: chasm_model::ToolKind::Edit,
            input: &input,
            result: None,
            cumulative: None,
        };
        let view = cx.entity_id();
        let colors = chat.markup.syntax.as_ref();
        let _ = chat.diffs.get(&edit).segments(0..2, colors, view, cx);
    });
    cx.run_until_parked();

    let (initial_prepares, initial_renders, initial_editor_notifies) = (
        left.read_with(cx, |chat, _| chat.diffs.prepares),
        renders(&left),
        editor_notified.get(),
    );
    assert_eq!(initial_prepares, 1);
    left.read_with(cx, |chat, _| {
        assert_eq!(
            chat.markup.text_color,
            gpui::Hsla::from(scheme::DEFAULT.text)
        );
        assert_eq!(
            chat.markup_prompt.background,
            gpui::Hsla::from(scheme::DEFAULT.panel2)
        );
        assert_eq!(
            chat.markup_thought.text_color,
            gpui::Hsla::from(scheme::DEFAULT.muted)
        );
    });

    // Switch Default -> CatppuccinLatte -> CatppuccinMocha -> Default.
    for (target, expected) in [
        (ThemeId::CatppuccinLatte, &scheme::LATTE),
        (ThemeId::CatppuccinMocha, &scheme::MOCHA),
        (ThemeId::Default, &scheme::DEFAULT),
    ] {
        let before_notifies = editor_notified.get();
        let before_renders = renders(&left);
        cx.update(|_, cx| {
            chasm_ui::theme::set_theme_config(
                ThemeSetting::Fixed(target),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
        });
        cx.run_until_parked();

        assert!(renders(&left) > before_renders);
        assert!(editor_notified.get() > before_notifies);
        left.read_with(cx, |chat, cx| {
            assert_eq!(chat.markup.text_color, gpui::Hsla::from(expected.text));
            assert_eq!(
                chat.markup_plain.text_color,
                gpui::Hsla::from(expected.text)
            );
            assert_eq!(
                chat.markup_prompt.background,
                gpui::Hsla::from(expected.panel2)
            );
            assert_eq!(
                chat.markup_thought.text_color,
                gpui::Hsla::from(expected.muted)
            );
            assert_eq!(
                chat.markup_thought_plain.text_color,
                gpui::Hsla::from(expected.muted)
            );
            assert!(chat.markup.image.is_some());
            assert!(chat.markup_prompt.image.is_some());
            assert_eq!(chat.diffs.prepares, initial_prepares);
            assert_eq!(chat.editor.read(cx).text(), "keep this draft");
            assert_eq!(chat.editor.read(cx).selected_range(), 5..9);
        });
        cx.update(|window, cx| {
            assert!(editor.read(cx).focus_handle(cx).is_focused(window));
        });
    }
    assert!(renders(&left) > initial_renders);
    assert!(editor_notified.get() > initial_editor_notifies);
}
