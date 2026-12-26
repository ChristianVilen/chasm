//! The sheet that asks before a device of another kind takes the place of the
//! worktree's own, which is deleted for it.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, SharedString, Window, actions,
    div, prelude::*, px,
};

use super::lease::Kind;
use crate::sheet::{Look, button, kbd, note, sheet, title};
use crate::style;

actions!(replace_device, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "ReplaceDeviceSheet";

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
}

/// What the sheet asks of the shell: either way, to close it.
pub(crate) enum ReplaceEvent {
    Dismissed,
    Confirmed,
}

/// A device that has to go before one of another kind can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Replaced {
    pub id: String,
    pub model: String,
    pub system: String,
    /// An agent has it.
    pub in_use: bool,
}

pub(crate) struct ReplaceDevice {
    old: Replaced,
    new: Kind,
    focus: FocusHandle,
}

impl EventEmitter<ReplaceEvent> for ReplaceDevice {}

impl Focusable for ReplaceDevice {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReplaceDevice {
    pub fn new(old: Replaced, new: Kind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { old, new, focus }
    }
}

/// What confirming does.
pub(super) fn says(old: &Replaced, new: &Kind) -> String {
    let in_use = match old.in_use {
        true => format!(" An agent is using {} now.", old.model),
        false => String::new(),
    };
    format!(
        "This worktree's {} with {} is deleted, with its apps and data. {} with {} opens in \
         its place.{in_use}",
        old.model, old.system, new.model, new.system
    )
}

impl Render for ReplaceDevice {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let does = SharedString::from(format!("Delete and open {}", self.new.model));
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                button("replace-device-cancel", "Cancel", Look::Quiet)
                    .child(kbd("esc", Look::Quiet))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ReplaceEvent::Dismissed))),
            )
            .child(
                button("replace-device-confirm", does, Look::Danger)
                    .debug_selector(|| "replace-device-confirm".into())
                    .child(kbd("↵", Look::Danger))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ReplaceEvent::Confirmed))),
            );
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            title(&format!("Replace {}?", self.old.model), "", cx),
            note(&says(&self.old, &self.new), style::text2()),
            buttons,
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(ReplaceEvent::Dismissed)))
        .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(ReplaceEvent::Confirmed)))
    }
}
