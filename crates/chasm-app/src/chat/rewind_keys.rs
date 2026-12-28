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
