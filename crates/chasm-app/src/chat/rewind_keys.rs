//! Esc Esc opens the rewind dock, as in Claude Code and pi: two presses
//! of Esc in a row that nothing else in the chat took, such as the
//! composer's stop or closing a menu, wherever focus is in the chat or
//! while the shell itself has it and shows the chat, while the agent is
//! idle. Any other keystroke between them, one an action
//! took too, starts over.

use std::time::{Duration, Instant};

use gpui::{Context, KeyDownEvent, KeystrokeEvent, Window};

use super::{ChatView, Mode};

/// How soon after the first Esc the second one opens the dock.
pub(super) const DOUBLE_ESC: Duration = Duration::from_millis(500);

/// The first Esc of a pair, waiting for the second.
#[derive(Default)]
pub(super) struct EscPair {
    at: Option<Instant>,
    /// Whether `at` was set by the keystroke being dispatched, which the
    /// keystroke's observer then leaves.
    fresh: bool,
}

impl EscPair {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl ChatView {
    /// An Esc that nothing before it took: the first of a pair, or the
    /// second, which opens the dock. The shell passes on one that reached
    /// it untaken while the keys were its own.
    pub fn rewind_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.key != "escape" || key.modifiers.modified() || event.is_held {
            return;
        }
        if self.mode != Mode::Active {
            return;
        }
        let now = Instant::now();
        let second = (self.esc.at.take()).is_some_and(|at| now.duration_since(at) <= DOUBLE_ESC);
        if self.rewind_blocked(cx).is_some() {
            return;
        }
        if second {
            cx.stop_propagation();
            self.open_rewind(None, window, cx);
        } else {
            self.esc = EscPair {
                at: Some(now),
                fresh: true,
            };
        }
    }

    /// After every keystroke, whatever took it: only the Esc that just
    /// started a pair keeps it.
    pub(super) fn keystroke_seen(
        &mut self,
        _: &KeystrokeEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.esc.fresh) {
            return;
        }
        self.esc.reset();
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{ItemBody, ItemStatus};
    use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};

    use super::super::tests::{live, mount_split, reply, serve_live, serve_timeline};
    use super::*;
    use crate::chat::viewer::ImageHost as _;

    /// The first chat, its composer focused, with two prompts sent and
    /// replied to.
    fn two_prompts(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let prompt = |pos: u64, text: &str| {
            let mut row = reply(pos, "", ItemStatus::Complete);
            row.item.body = ItemBody::UserMessage {
                text: text.into(),
                attachments: Vec::new(),
                action: Some(action),
                source: None,
                steers: None,
            };
            row
        };
        let rows = vec![
            prompt(1, "first"),
            reply(2, "One.", ItemStatus::Complete),
            prompt(3, "second"),
            reply(4, "Two.", ItemStatus::Complete),
        ];
        serve_timeline(cx, 1, rows);
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        (chat, cx)
    }

    /// Whether the rewind dock is open.
    fn rewinding(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |c, _| c.rewinding())
    }

    #[gpui::test]
    fn esc_esc_opens_rewind_at_the_current_position(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape");
        assert!(!rewinding(&chat, cx), "one Esc rewound");
        cx.simulate_keystrokes("escape");
        assert!(rewinding(&chat, cx));
        let cut = chat.read_with(cx, |c, cx| c.rewind_view().unwrap().read(cx).cut().cloned());
        assert_eq!(cut, None, "at now, nothing chosen");
    }

    #[gpui::test]
    fn a_key_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape a escape");
        assert!(!rewinding(&chat, cx));
        cx.simulate_keystrokes("escape");
        assert!(rewinding(&chat, cx));
    }

    /// A key an action takes between the presses starts over too.
    #[gpui::test]
    fn an_action_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        cx.simulate_keystrokes("x escape backspace escape");
        assert!(!rewinding(&chat, cx));
        cx.simulate_keystrokes("escape");
        assert!(rewinding(&chat, cx));
    }

    #[gpui::test]
    fn leaving_the_chat_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape");
        chat.update(cx, |chat, cx| {
            chat.set_mode(Mode::ReadOnly, cx);
            chat.set_mode(Mode::Active, cx);
        });
        cx.simulate_keystrokes("escape");
        assert!(!rewinding(&chat, cx));
    }

    #[gpui::test]
    fn esc_esc_counts_with_the_transcript_focused(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("escape escape");
        assert!(rewinding(&chat, cx));
    }

    #[gpui::test]
    fn rewind_blocked_matches_rewind_prompts(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.rewind_blocked(cx), None);
            let prompts = chat.rewind_prompts(cx).unwrap();
            assert_eq!(prompts.len(), 2);
            assert_eq!(prompts[0].label, "first");
            assert_eq!(prompts[1].label, "second");
        });
        serve_timeline(cx, 1, Vec::new());
        chat.read_with(cx, |chat, cx| {
            assert!(chat.rewind_blocked(cx).is_some());
            assert_eq!(chat.rewind_prompts(cx).err(), chat.rewind_blocked(cx));
        });
    }

    /// An image open in the viewer over the chat.
    fn view_image(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
        let image = chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 800,
            height: 600,
            bytes: 1,
            name: Some("shot.png".into()),
            layout: None,
            callouts: None,
        };
        chat.update_in(cx, |c, window, cx| c.open_image(image, window, cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_some()));
    }

    /// Esc closes the image viewer, and neither it nor the next Esc
    /// rewinds.
    #[gpui::test]
    fn esc_in_the_image_viewer_closes_it_and_never_rewinds(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        view_image(&chat, cx);
        cx.simulate_keystrokes("escape");
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        cx.simulate_keystrokes("escape");
        assert!(!rewinding(&chat, cx));
    }

    /// Focus taken while another application was in front, as the shell
    /// may move it to the composer, closes the viewer when the window comes
    /// back, rather than leaving it on screen with Esc going to the rewind.
    #[gpui::test]
    fn focus_taken_while_away_closes_the_viewer_on_return(cx: &mut TestAppContext) {
        let (chat, cx) = two_prompts(cx);
        let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        view_image(&chat, cx);
        cx.deactivate_window();
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&composer, cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_some()));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        assert!(cx.update(|window, _| composer.is_focused(window)));
        cx.simulate_keystrokes("escape");
        assert!(!rewinding(&chat, cx));
    }
}
