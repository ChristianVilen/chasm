//! The sheet that asks before a link opens a folder Chasm doesn't know:
//! the whole path, and the checkout holding it if that is another.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::sheet::{Look, button, note, sheet, title};
use crate::style;
use crate::style::Typed as _;

actions!(open_folder, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "OpenFolderSheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
}

/// What the sheet asks of the shell: either way, to close it.
#[derive(Debug, PartialEq, Eq)]
pub enum OpenFolderEvent {
    Cancelled,
    Confirmed,
}

pub struct OpenFolder {
    /// The folder, as the link resolves.
    path: String,
    /// The checkout holding it, where that is another folder.
    root: Option<String>,
    /// The folder changed since the user was last asked.
    changed: bool,
    focus: FocusHandle,
}

impl EventEmitter<OpenFolderEvent> for OpenFolder {}

impl Focusable for OpenFolder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl OpenFolder {
    pub fn new(
        path: String,
        root: Option<String>,
        changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            path,
            root,
            changed,
            focus,
        }
    }
}

impl Render for OpenFolder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                button("open-folder-cancel", "Cancel", Look::Quiet)
                    .child(
                        div()
                            .ty(style::ty::MICRO)
                            .text_color(style::faint())
                            .child("esc"),
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenFolderEvent::Cancelled))),
            )
            .child(
                button("open-folder-confirm", "Open", Look::Plain)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenFolderEvent::Confirmed))),
            );
        let name = crate::paths::basename(&self.path).to_owned();
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Open", &name, cx))
                .children(self.changed.then(|| {
                    note(
                        "The folder this link leads to changed since you were asked.",
                        style::wait(),
                    )
                }))
                .child(note("A link asks to open this folder:", style::muted()))
                .child(note(&self.path, style::text2()))
                .children(self.root.as_ref().map(|root| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(note("It opens as part of the project at:", style::muted()))
                        .child(note(root, style::text2()))
                }))
                .child(note(
                    "Opening it adds it to your projects. Nothing runs in it.",
                    style::muted(),
                ))
                .child(buttons),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(OpenFolderEvent::Cancelled)))
        .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(OpenFolderEvent::Confirmed)))
    }
}
