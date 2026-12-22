//! The sheet that asks before a merge rebases a branch under an agent at
//! work in its worktree, which chasmd refuses until the user agrees.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::sheet::{Look, button, kbd, note, sheet, title};
use crate::style;

actions!(rebase_busy, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "RebaseBusySheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
}

/// What the sheet asks of the shell: either way, to close it.
pub enum RebaseBusyEvent {
    Dismissed,
    Confirmed,
}

pub struct RebaseBusy {
    /// What the sidebar calls the worktree.
    name: String,
    /// What the agent does there, a clause.
    busy: String,
    /// The branch it is rebased onto and merged into.
    onto: String,
    focus: FocusHandle,
}

impl EventEmitter<RebaseBusyEvent> for RebaseBusy {}

impl Focusable for RebaseBusy {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RebaseBusy {
    pub fn new(
        name: String,
        busy: String,
        onto: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            name,
            busy,
            onto,
            focus,
        }
    }
}

impl Render for RebaseBusy {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, onto) = (&self.name, &self.onto);
        let busy = format!("In this worktree, {}.", self.busy);
        let why = format!(
            "{onto} has commits {name} lacks, so merging first rebases {name} onto {onto} under \
             the agent: its commits are rewritten and files can change while it works."
        );
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                button("rebase-busy-cancel", "Cancel", Look::Quiet)
                    .child(kbd("esc", Look::Quiet))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RebaseBusyEvent::Dismissed))),
            )
            .child(
                button("rebase-busy-confirm", "Rebase and merge", Look::Danger)
                    .child(kbd("↵", Look::Danger))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RebaseBusyEvent::Confirmed))),
            );
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Merge", name, cx))
                .child(note(&busy, style::text2()))
                .child(note(&why, style::text2()))
                .child(buttons),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RebaseBusyEvent::Dismissed)))
        .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(RebaseBusyEvent::Confirmed)))
    }
}
