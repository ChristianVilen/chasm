//! The sheet that asks before a project is closed that has an agent at
//! work or waiting on the user, or a shell running a command: what closing
//! ends, and that the sessions stay in History.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::sheet::{Look, button, note, sheet, title};
use crate::style;
use crate::style::Typed as _;

actions!(close_project, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "CloseProjectSheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
}

/// What the sheet asks of the shell: either way, to close it.
pub enum CloseEvent {
    Dismissed,
    Confirmed,
}

pub struct CloseProject {
    name: String,
    /// Optional host label suffix shown in multi-host mode or on remote hosts.
    host_suffix: Option<String>,
    /// What closing ends, a line each.
    ends: Vec<String>,
    /// How many automations of the project go on without it.
    automations: usize,
    focus: FocusHandle,
}

/// What becomes of the `n` automations of a project that is closed.
pub(crate) fn automations_go_on(n: usize) -> Option<String> {
    Some(match n {
        0 => return None,
        1 => "Its automation keeps running.".to_owned(),
        n => format!("Its {n} automations keep running."),
    })
}

impl EventEmitter<CloseEvent> for CloseProject {}

impl Focusable for CloseProject {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CloseProject {
    pub fn new(
        name: String,
        ends: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            name,
            host_suffix: None,
            ends,
            automations: 0,
            focus,
        }
    }

    pub fn with_automations(mut self, automations: usize) -> Self {
        self.automations = automations;
        self
    }

    pub fn with_host_suffix(mut self, suffix: Option<String>) -> Self {
        self.host_suffix = suffix;
        self
    }
}

impl Render for CloseProject {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                button("close-project-cancel", "Cancel", Look::Quiet)
                    .child(
                        div()
                            .ty(style::ty::MICRO)
                            .text_color(style::faint())
                            .child("esc"),
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(CloseEvent::Dismissed))),
            )
            .child(
                button("close-project-confirm", "Close project", Look::Danger)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(CloseEvent::Confirmed))),
            );
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            title(
                match &self.host_suffix {
                    Some(suffix) => format!("Close {suffix}"),
                    None => "Close".to_owned(),
                }
                .as_str(),
                &self.name,
                cx,
            ),
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(self.ends.iter().map(|l| note(l, style::text2()))),
                )
                .child(note("Its sessions stay in History.", style::muted()))
                .children(automations_go_on(self.automations).map(|t| note(&t, style::muted()))),
            buttons,
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(CloseEvent::Dismissed)))
        .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(CloseEvent::Confirmed)))
    }
}
