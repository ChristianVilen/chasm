//! Widgets the modal sheets share: the scrim and panel, titled blocks of
//! rows, buttons and notes.

use chasm_protocol::FetchError;
use gpui::{FocusHandle, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::style::modal_shadow;

/// Worktree progress above the status bar, optionally followed by an action.
pub(crate) fn progress_bar(text: String, color: gpui::Rgba) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .px(style::space::S12)
        .py(style::space::S4)
        .bg(style::panel())
        .border_t_1()
        .border_color(style::border())
        .ty(style::ty::CAPTION)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(color)
                .child(text),
        )
}

pub(crate) fn checking(what: &str, cx: &gpui::App) -> gpui::AnyElement {
    div()
        .h(style::r(36.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run()),
            style::ty::LABEL,
            cx,
        ))
        .child(SharedString::from(what.to_owned()))
        .into_any_element()
}

pub(crate) fn note(text: &str, color: gpui::Rgba) -> gpui::Div {
    div()
        .ty(style::ty::LABEL)
        .text_color(color)
        .child(SharedString::from(text.to_owned()))
}

/// What an [`inline`] message says about the sheet it sits in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Something didn't work, or can't: a muted red, not the full alarm
    /// of a destructive button.
    Error,
}

/// A message inside a sheet, under or in place of the field it concerns:
/// an icon at the start of the first line, then the text in sentence case.
/// It starts at the field's left edge, so it reads as part of the form.
pub(crate) fn inline(tone: Tone, text: &str) -> gpui::Div {
    let ty = style::ty::LABEL;
    let (glyph, color) = match tone {
        Tone::Error => (Icon::Warn, style::mix(style::fail(), 0.55, style::muted())),
    };
    div()
        .flex()
        .items_start()
        .gap(style::r(7.))
        .ty(ty)
        .text_color(color)
        .child(
            div()
                .flex_none()
                .h(ty.line)
                .flex()
                .items_center()
                .child(icon(glyph, style::icon::I13).text_color(color)),
        )
        .child(
            div()
                .min_w_0()
                .child(SharedString::from(sentence_case(text))),
        )
}

/// [`inline`] with [`Tone::Error`].
pub(crate) fn inline_error(text: &str) -> gpui::Div {
    inline(Tone::Error, text)
}

/// `text` with its first letter capitalised and a full stop at the end,
/// for messages that come from chasmd or git as bare lowercase phrases.
pub(crate) fn sentence_case(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?', '…', ':']) && !out.contains('\n') {
        out.push('.');
    }
    out
}

/// A bordered list under a tinted heading.
pub(crate) fn block(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
) -> gpui::AnyElement {
    block_with(glyph, heading, color, rows, None)
}

/// A [`block`] with `action` at the right of its heading.
pub(crate) fn block_with(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
    action: Option<gpui::AnyElement>,
) -> gpui::AnyElement {
    let ok = matches!(glyph, Icon::Check);
    div()
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::border())
        .overflow_hidden()
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .px(style::r(11.))
                .py(style::r(8.))
                .bg(if ok {
                    style::panel2()
                } else {
                    style::mix(color, 0.08, style::panel())
                })
                .text_color(color)
                .child(icon(glyph, style::icon::I13).text_color(if ok {
                    style::run()
                } else {
                    color
                }))
                .child(div().flex_1().child(SharedString::from(heading)))
                .children(action),
        )
        .children(rows)
        .into_any_element()
}

/// A small text button, as a block's heading or row has.
pub(crate) fn small_action(
    id: (&'static str, usize),
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(style::r(6.))
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::text2())
        .cursor_pointer()
        .hover(|s| s.bg(style::panel2()).text_color(style::text()))
        .child(label)
}

/// A row of a [`block`]: a one-character kind, what, and a note on the
/// right.
pub(crate) fn line(key: &str, color: gpui::Rgba, what: String, detail: String) -> gpui::Div {
    div()
        .h(style::r(27.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .px(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .child(
            div()
                .w(style::r(12.))
                .flex_none()
                .text_center()
                .font_weight(FontWeight::SEMIBOLD)
                .ty(style::ty::CAPTION.mono())
                .text_color(color)
                .child(SharedString::from(key.to_owned())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::text2())
                .child(SharedString::from(what)),
        )
        .child(
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
}

/// A checkbox with its label and, if it has one, the key that toggles it.
pub(crate) fn checkbox(
    id: &'static str,
    label: &'static str,
    key: Option<&'static str>,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(style::r(8.))
        .cursor_pointer()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()))
        .child(
            div()
                .size(style::r(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .border_1()
                .map(|b| {
                    if checked {
                        b.border_color(style::accent()).bg(style::accent()).child(
                            icon(Icon::Check, style::icon::I10).text_color(style::on_accent()),
                        )
                    } else {
                        b.border_color(style::edge()).bg(style::bg())
                    }
                }),
        )
        .child(label)
        .children(key.map(|k| kbd(k, Look::Quiet)))
}

/// The key that does what a button or checkbox does, beside its label, in
/// a colour that reads on `look`.
pub(crate) fn kbd(key: &'static str, look: Look) -> gpui::Div {
    div()
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::NORMAL)
        .text_color(match look {
            Look::Danger => style::mix(style::bg(), 0.7, style::fail()),
            Look::Quiet | Look::Plain => style::faint(),
        })
        .child(key)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Look {
    Quiet,
    Plain,
    Danger,
}

pub(crate) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    look: Look,
) -> gpui::Stateful<gpui::Div> {
    let (bg, border, fg) = match look {
        Look::Quiet => (style::panel(), style::panel(), style::muted()),
        Look::Plain => (style::panel2(), style::edge(), style::text()),
        Look::Danger => (style::fail(), style::fail(), style::bg()),
    };
    div()
        .id(id)
        .h(style::r(26.))
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .ty(style::ty::LABEL)
        .font_weight(if look == Look::Danger {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .child(label.into())
}

/// The scrim and centered panel of a sheet.
pub(crate) fn sheet(
    key_context: &'static str,
    focus: &FocusHandle,
    window: &Window,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("remove-backdrop")
        .key_context(key_context)
        .track_focus(focus)
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(window.viewport_size().height * 0.13)
        .bg(style::modal_scrim())
        .child(
            chasm_ui::scroll_edges::shaded(
                div()
                    .id("remove-panel")
                    .w(style::r(520.))
                    .max_w(window.viewport_size().width - px(48.))
                    .max_h(window.viewport_size().height * 0.8)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .px(style::r(18.))
                    .py(style::r(16.))
                    .rounded(style::radius::R12)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::panel())
                    .shadow(modal_shadow())
                    .child(content),
            )
            .rounded(style::radius::R12),
        )
}

pub(crate) fn title(prefix: &str, name: &str) -> gpui::Div {
    div()
        .flex()
        .items_baseline()
        .gap(style::r(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .ty(style::ty::BODY)
        .text_color(style::strong())
        .child(SharedString::from(prefix.to_owned()))
        .when(!name.is_empty(), |d| {
            d.child(
                div()
                    .ty(style::ty::UI.mono())
                    .child(SharedString::from(format!("{name}?"))),
            )
        })
}

pub(crate) fn fetch_error(e: &FetchError) -> String {
    match e {
        FetchError::NotFound {} => "it isn't there any more".into(),
        FetchError::Superseded {} => "another request replaced it".into(),
        FetchError::Internal { message } => message.clone(),
    }
}
