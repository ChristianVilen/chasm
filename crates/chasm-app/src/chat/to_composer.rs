//! Keys pressed with the transcript focused that belong to the composer:
//! Tab moves there, and a typed character goes there as typed, as in
//! Slack and t3code. The paste keys, pressed anywhere in the chat but an
//! editor, paste into the composer.

use chasm_editor::{Paste, PasteAsText};
use gpui::{Action, Context, EntityInputHandler, Focusable, KeyDownEvent, Keystroke, Window};

use super::{ChatView, Mode};

impl ChatView {
    /// Tab focuses the composer with its caret at the end of the draft. A
    /// printable key does too and types there, unless the transcript holds
    /// a selection (which ⌘C still copies), find is open, or the key is a
    /// digit a question's options take.
    pub(super) fn transcript_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode != Mode::Active || !self.selection.focus_handle(cx).is_focused(window) {
            return;
        }
        let key = &event.keystroke;
        if key.key == "tab" && !key.modifiers.modified() {
            cx.stop_propagation();
            self.focus_composer_end(window, cx);
            return;
        }
        let Some(text) = typed(key) else {
            return;
        };
        if self.find.is_some()
            || self.selection.read(cx).range().is_some()
            || (is_digit(text) && self.picking(cx))
        {
            return;
        }
        cx.stop_propagation();
        self.focus_composer_end(window, cx);
        self.editor
            .update(cx, |e, cx| e.replace_text_in_range(None, text, window, cx));
    }

    /// ⌘V with something in the chat focused that isn't an editor, such
    /// as the transcript or a question's options: the composer takes the
    /// clipboard as its own ⌘V would, images as attachments, and keeps
    /// focus.
    pub(super) fn paste_into_composer(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.redirect_paste(Paste.boxed_clone(), window, cx);
    }

    /// ⇧⌘V as [`ChatView::paste_into_composer`] takes ⌘V.
    pub(super) fn paste_as_text_into_composer(
        &mut self,
        _: &PasteAsText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.redirect_paste(PasteAsText.boxed_clone(), window, cx);
    }

    fn redirect_paste(
        &mut self,
        paste: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.editor.read(cx).focus_handle(cx);
        // An overlay or the rewind dock has the keys; a composer that
        // has focus and still sent the paste here doesn't take it.
        if !self.takes_drops() || self.overlaid() || self.rewinding() || composer.is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.focus_composer_end(window, cx);
        window.dispatch_action(paste, cx);
    }

    fn focus_composer_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            let end = e.text().len();
            e.select_range(end..end, cx);
        });
        let focus = self.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }
}

/// The text `key` types, unless a shortcut's modifier is held: ⌘, ⌃, or
/// off macOS, where Option doesn't type characters, Alt.
fn typed(key: &Keystroke) -> Option<&str> {
    let m = key.modifiers;
    if m.platform || m.control || m.function || (m.alt && !cfg!(target_os = "macos")) {
        return None;
    }
    key.key_char
        .as_deref()
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

fn is_digit(text: &str) -> bool {
    matches!(text.as_bytes(), [b'1'..=b'9'])
}

#[cfg(test)]
mod tests {
    use chasm_ui::selectable::Pos;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::find;
    use super::super::tests::{asked, asking, chips, live, picks, store};
    use super::*;

    fn focus_transcript(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
    }

    fn composer_focused(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let focus = chat.read(cx).composer_focus(cx).unwrap();
            focus.is_focused(window)
        })
    }

    fn transcript_focused(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            focus.is_focused(window)
        })
    }

    fn draft(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> (String, usize) {
        chat.read_with(cx, |c, cx| {
            let editor = c.editor.read(cx);
            (editor.text().to_owned(), editor.selected_range().start)
        })
    }

    #[gpui::test]
    fn tab_in_the_transcript_focuses_the_composer_at_the_draft_s_end(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, "hello"));
        chat.update(cx, |c, cx| {
            c.editor.update(cx, |e, cx| e.select_range(0..0, cx))
        });
        focus_transcript(&chat, cx);
        // ⇧Tab is the composer's own key and stays there.
        cx.simulate_keystrokes("shift-tab");
        assert!(transcript_focused(&chat, cx));
        cx.simulate_keystrokes("tab");
        assert!(composer_focused(&chat, cx));
        assert_eq!(draft(&chat, cx), ("hello".to_owned(), 5));
        // In the composer, Tab is the editor's again.
        cx.simulate_keystrokes("tab");
        assert_ne!(draft(&chat, cx).0, "hello");
    }

    #[gpui::test]
    fn typing_in_the_transcript_types_at_the_draft_s_end(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, "hello "));
        focus_transcript(&chat, cx);
        // Shortcuts stay where they are.
        cx.simulate_keystrokes("cmd-h ctrl-h");
        assert!(transcript_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "hello ");
        cx.simulate_keystrokes("h");
        assert!(composer_focused(&chat, cx));
        cx.simulate_input("i");
        assert_eq!(draft(&chat, cx), ("hello hi".to_owned(), 8));
        // A capital types as itself.
        focus_transcript(&chat, cx);
        cx.simulate_keystrokes("shift-a");
        assert_eq!(draft(&chat, cx).0, "hello hiA");
    }

    #[gpui::test]
    fn a_selection_or_find_keeps_typed_keys_in_the_transcript(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let at = |offset| Pos {
            key: (0, 0),
            offset,
        };
        chat.update(cx, |c, cx| {
            c.selection.update(cx, |s, cx| s.select(at(0), at(3), cx))
        });
        focus_transcript(&chat, cx);
        cx.simulate_keystrokes("x");
        assert!(transcript_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "");
        // Tab still goes.
        cx.simulate_keystrokes("tab");
        assert!(composer_focused(&chat, cx));

        chat.update(cx, |c, cx| c.selection.update(cx, |s, cx| s.clear(cx)));
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "cmd-f",
                find::FindInChat,
                Some(find::CHAT_CONTEXT),
            )])
        });
        cx.simulate_keystrokes("cmd-f");
        assert!(chat.read_with(cx, |c, _| c.find.is_some()));
        focus_transcript(&chat, cx);
        cx.simulate_keystrokes("x");
        assert!(transcript_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "");
    }

    #[gpui::test]
    fn a_question_s_digits_pick_instead_of_typing(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, asking(&[(3, false)]));
        focus_transcript(&chat, cx);
        cx.simulate_keystrokes("2");
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
        // A digit past the options is held back too.
        cx.simulate_keystrokes("7");
        assert!(transcript_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "");
        cx.simulate_keystrokes("x");
        assert!(composer_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "x");
    }

    fn png() -> gpui::ClipboardItem {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 3, image::Rgb([9, 8, 7]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
        gpui::ClipboardItem::new_image(&image)
    }

    #[gpui::test]
    fn paste_in_the_transcript_attaches_an_image_to_the_composer(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, "see "));
        let (_home, _paths) = store(cx);
        focus_transcript(&chat, cx);
        cx.write_to_clipboard(png());
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked();
        assert!(composer_focused(&chat, cx));
        assert!(matches!(
            &chips(&chat, cx)[..],
            [chasm_model::Attachment::Image {
                width: 4,
                height: 3,
                ..
            }]
        ));
    }

    #[gpui::test]
    fn paste_in_the_transcript_types_text_at_the_draft_s_end(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, "hello "));
        chat.update(cx, |c, cx| {
            c.editor.update(cx, |e, cx| e.select_range(0..0, cx))
        });
        focus_transcript(&chat, cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("world".into()));
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked();
        assert!(composer_focused(&chat, cx));
        assert_eq!(draft(&chat, cx), ("hello world".to_owned(), 11));
    }

    #[gpui::test]
    fn the_find_field_keeps_its_own_paste(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "cmd-f",
                find::FindInChat,
                Some(find::CHAT_CONTEXT),
            )])
        });
        cx.simulate_keystrokes("cmd-f");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("needle".into()));
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked();
        assert!(!composer_focused(&chat, cx));
        assert_eq!(draft(&chat, cx).0, "");
        let field = chat.read_with(cx, |c, cx| {
            c.find.as_ref().unwrap().field_text(cx).to_owned()
        });
        assert_eq!(field, "needle");
    }
}
