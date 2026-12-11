//! Esc Esc opens the rewind sheet, as in Claude Code and pi: two presses
//! of Esc in a row that nothing else in the chat took, such as the
//! composer's stop or closing a menu, wherever focus is in the chat, while
//! the agent is idle. Any other keystroke between them, one an action
//! took too, starts over.

use std::time::{Duration, Instant};

use gpui::{Context, KeyDownEvent, KeystrokeEvent, Window};

use super::{ChatView, Mode, RewindRequested};

/// How soon after the first Esc the second one opens the sheet.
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
    /// second, which asks for the sheet.
    pub(super) fn rewind_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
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
        if second {
            let Ok(to) = self.rewind_point(cx) else {
                return;
            };
            cx.stop_propagation();
            cx.emit(RewindRequested { to });
        } else if self.rewind_blocked(cx).is_none() {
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use chasm_model::{ItemBody, ItemId, ItemStatus};
    use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};

    use super::super::tests::{live, mount_split, reply, serve_live, serve_timeline};
    use super::*;

    /// The first chat, its composer focused, with two prompts sent and
    /// replied to; and the rewinds it asks for.
    fn two_prompts(
        cx: &mut TestAppContext,
    ) -> (
        Entity<ChatView>,
        Rc<RefCell<Vec<ItemId>>>,
        &mut VisualTestContext,
    ) {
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
        let asked = Rc::<RefCell<Vec<ItemId>>>::default();
        let into = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, r: &RewindRequested, _| {
                into.borrow_mut().push(r.to.clone())
            })
            .detach()
        });
        (chat, asked, cx)
    }

    #[gpui::test]
    fn esc_esc_asks_to_rewind_to_the_latest_prompt(cx: &mut TestAppContext) {
        let (_chat, asked, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape");
        assert!(asked.borrow().is_empty(), "one Esc rewound");
        cx.simulate_keystrokes("escape");
        assert_eq!(*asked.borrow(), vec![ItemId::user("i3")]);
    }

    #[gpui::test]
    fn a_key_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (_chat, asked, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape a escape");
        assert!(asked.borrow().is_empty());
        cx.simulate_keystrokes("escape");
        assert_eq!(asked.borrow().len(), 1);
    }

    /// A key an action takes between the presses starts over too.
    #[gpui::test]
    fn an_action_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (_chat, asked, cx) = two_prompts(cx);
        cx.simulate_keystrokes("x escape backspace escape");
        assert!(asked.borrow().is_empty());
        cx.simulate_keystrokes("escape");
        assert_eq!(asked.borrow().len(), 1);
    }

    #[gpui::test]
    fn leaving_the_chat_between_the_presses_starts_over(cx: &mut TestAppContext) {
        let (chat, asked, cx) = two_prompts(cx);
        cx.simulate_keystrokes("escape");
        chat.update(cx, |chat, cx| {
            chat.set_mode(Mode::ReadOnly, cx);
            chat.set_mode(Mode::Active, cx);
        });
        cx.simulate_keystrokes("escape");
        assert!(asked.borrow().is_empty());
    }

    #[gpui::test]
    fn esc_esc_counts_with_the_transcript_focused(cx: &mut TestAppContext) {
        let (chat, asked, cx) = two_prompts(cx);
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("escape escape");
        assert_eq!(asked.borrow().len(), 1);
    }

    #[gpui::test]
    fn rewind_blocked_and_point_match_rewind_prompts(cx: &mut TestAppContext) {
        let (chat, _asked, cx) = two_prompts(cx);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.rewind_blocked(cx), None);
            assert_eq!(chat.rewind_point(cx), Ok(ItemId::user("i3")));
            let prompts = chat.rewind_prompts(cx).unwrap();
            assert_eq!(prompts.len(), 2);
            assert_eq!(prompts[0].label, "first");
            assert_eq!(prompts[1].label, "second");
        });
        serve_timeline(cx, 1, Vec::new());
        chat.read_with(cx, |chat, cx| {
            assert!(chat.rewind_blocked(cx).is_some());
            assert_eq!(chat.rewind_point(cx).err(), chat.rewind_blocked(cx));
        });
    }
}
