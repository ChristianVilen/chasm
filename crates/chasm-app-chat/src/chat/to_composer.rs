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
    use super::super::tests::{asked, live};
    use super::*;

    fn focus_transcript(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked_with_frame();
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
    fn typing_in_the_transcript_types_at_the_draft_s_end(cx: &mut TestAppContext) {
        let (chat, mut cx) = asked(cx, live(1, "hello "));
        let cx = &mut cx;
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
        let (chat, mut cx) = asked(cx, live(1, ""));
        let cx = &mut cx;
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
    fn paste_in_the_transcript_types_text_at_the_draft_s_end(cx: &mut TestAppContext) {
        let (chat, mut cx) = asked(cx, live(1, "hello "));
        let cx = &mut cx;
        chat.update(cx, |c, cx| {
            c.editor.update(cx, |e, cx| e.select_range(0..0, cx))
        });
        focus_transcript(&chat, cx);
        cx.read(|cx| {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                gpui::ClipboardItem::new_string("world".into()),
            )
        });
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked_with_frame();
        assert!(composer_focused(&chat, cx));
        assert_eq!(draft(&chat, cx), ("hello world".to_owned(), 11));
    }
}
