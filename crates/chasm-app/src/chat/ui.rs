//! The chat's small parts after the prototype's CSS: key caps, buttons,
//! status marks and the animated ones (spinner, shimmer, streaming caret).

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, div, prelude::*, px,
};

use crate::icons::{Icon, icon, status_icon};
use crate::style;
use crate::style::Typed as _;

/// How a key cap sits on what holds it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// On its own or on a quiet surface: an outlined cap (`.kh kbd`).
    Outline,
    /// Inside a bordered button: a light fill (`.btn kbd`).
    Fill,
    /// Inside an accent button: a dark fill (`.btn.pri kbd`).
    OnAccent,
    /// An outlined cap picked out in the accent (`.opt.hi kbd`).
    Accent,
}

/// A key cap, such as `↵` or an option's number.
pub fn kbd(label: impl Into<SharedString>, cap: Cap) -> Div {
    let base = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(style::r(17.))
        .h(style::r(17.))
        .px(style::space::S4)
        .rounded(style::radius::R4)
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::MEDIUM);
    match cap {
        Cap::Outline => base
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .text_color(style::muted()),
        Cap::Accent => base
            .border_1()
            .border_color(style::accent())
            .bg(style::panel2())
            .text_color(style::text()),
        Cap::Fill => base.bg(style::wash()),
        Cap::OnAccent => base.bg(style::wash_dark()),
    }
    .child(label.into())
}

/// A button's look (`.btn`, `.btn.pri`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Primary,
    Secondary,
}

/// A 26 px button in a card. It takes the pointer only when `enabled`;
/// callers attach the click. Without a label, callers add its content.
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    tone: Tone,
    enabled: bool,
) -> Stateful<Div> {
    let b = div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .h(style::height::H26)
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::space::S7)
        .rounded(style::radius::R6)
        .border_1()
        .ty(style::ty::LABEL)
        .whitespace_nowrap();
    let label: SharedString = label.into();
    let b = if label.is_empty() { b } else { b.child(label) };
    let b = match tone {
        Tone::Primary => b
            .border_color(style::accent())
            .bg(style::accent())
            .text_color(style::on_accent())
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |b| {
                b.hover(|s| {
                    s.bg(style::mix(style::strong(), 0.08, style::accent()))
                        .border_color(style::mix(style::strong(), 0.08, style::accent()))
                })
            }),
        Tone::Secondary => b
            .border_color(style::edge())
            .bg(style::panel2())
            .text_color(style::text())
            .when(enabled, |b| {
                b.hover(|s| s.bg(style::hover()).border_color(style::edge_hover()))
            }),
    };
    b.when(enabled, |b| b.cursor_pointer())
        .when(!enabled, |b| b.opacity(0.5))
}

/// A small text button in a strip's header or row (`.qdock .qi button`).
pub fn text_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(style::space::S7)
        .py(style::r(3.))
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .when(!enabled, |b| b.opacity(0.5))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
        })
        .child(label.into())
}

/// A disclosure chevron, turned down when `open`.
pub fn chevron(open: bool, size: gpui::Rems) -> gpui::Svg {
    icon(
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        size,
    )
    .text_color(style::faint())
}

/// A status dot with a soft halo, as an open request's (`.st.approval`).
pub fn halo_dot(color: Rgba) -> Div {
    div()
        .flex_none()
        .size(style::space::S8)
        .rounded_full()
        .bg(color)
        .shadow(vec![chasm_ui::shadow(
            style::alpha(color, 0.22).into(),
            0.,
            0.,
            3.,
        )])
}

/// A turning ring (`.st.running`), `size` square.
pub fn spinner(size: gpui::Rems, color: Rgba) -> AnyElement {
    status_icon(Icon::StatusRunning, size, color)
}

/// `text` with a highlight sweeping across it (`.shimmer`), from muted
/// to strong; see [`crate::icons::shimmer`].
pub fn shimmer(text: impl Into<SharedString>) -> AnyElement {
    crate::icons::shimmer(text, style::muted(), style::strong())
}

/// The dot that ends a reply still being written, breathing
/// (`.cursor`, `caret-pulse 1.2s ease-in-out infinite`).
pub fn caret() -> AnyElement {
    crate::icons::caret(CARET, style::radius::R3, style::muted().into())
}

/// The streaming caret's size (`.cursor`): a round dot.
const CARET: gpui::Size<gpui::Pixels> = gpui::size(px(6.), px(6.));

/// The streaming caret drawn after the last word of a reply's text
/// (`.cursor`: 4 px after it, its bottom half a pixel above the
/// baseline, about the middle of a lowercase letter), at the text `zoom`.
pub fn inline_caret(zoom: f32) -> chasm_ui::inline_text::Trailing {
    chasm_ui::inline_text::Trailing {
        size: CARET.map(|d| d * zoom),
        gap: px(4.) * zoom,
        drop: px(-0.5) * zoom,
        paint: std::rc::Rc::new(move |bounds, window, cx| {
            crate::icons::paint_caret(
                bounds,
                style::radius::R3 * zoom,
                style::muted().into(),
                window,
                cx,
            )
        }),
    }
}

/// CSS's `ease-out`, near enough, for `t` in 0..=1; later `t` hold at 1.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t) * (1. - t)
}
