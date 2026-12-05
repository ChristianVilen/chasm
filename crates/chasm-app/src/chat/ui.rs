//! The chat's small parts after the prototype's CSS: key caps, buttons,
//! status marks and the animated ones (spinner, shimmer, streaming caret).

use gpui::{
    Animation, AnimationExt, AnyElement, BoxShadow, Div, ElementId, FontWeight, HighlightStyle,
    Rgba, SharedString, Stateful, StyledText, Transformation, div, percentage, point, prelude::*,
    px,
};

use crate::icons::{Icon, icon};
use crate::style;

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
        .min_w(px(17.))
        .h(px(17.))
        .px(style::space::S4)
        .rounded(style::radius::R4)
        .text_size(style::size::S10_5)
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(17.));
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
/// callers attach the click.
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
        .px(px(11.))
        .flex()
        .items_center()
        .gap(style::space::S7)
        .rounded(style::radius::R6)
        .border_1()
        .text_size(style::size::S12_5)
        .whitespace_nowrap()
        .child(label.into());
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
        .py(px(3.))
        .rounded(style::radius::R5)
        .text_size(style::size::S11_5)
        .text_color(style::muted())
        .when(!enabled, |b| b.opacity(0.5))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
        })
        .child(label.into())
}

/// A disclosure chevron, turned down when `open`.
pub fn chevron(open: bool, size: f32) -> gpui::Svg {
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
        .shadow(vec![BoxShadow {
            color: style::alpha(color, 0.22).into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(3.),
            inset: false,
        }])
}

/// A turning ring (`.st.running`), `size` px square.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Rgba) -> AnyElement {
    icon(Icon::StatusRunning, size)
        .text_color(color)
        .with_animation(
            id,
            Animation::new(style::motion::SPIN)
                .repeat()
                .with_max_fps(30.),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
}

/// `text` with a highlight sweeping across it (`.shimmer`): a repeating
/// muted to strong to muted gradient twice the text's width, whose peak
/// moves from the text's left edge to twice its width once per
/// [`style::motion::SHIMMER`], sampled per character.
pub fn shimmer(id: impl Into<ElementId>, text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    let chars: Vec<std::ops::Range<usize>> = text
        .char_indices()
        .map(|(at, c)| at..at + c.len_utf8())
        .collect();
    let n = chars.len().max(1) as f32;
    div()
        .text_color(style::muted())
        .with_animation(
            id,
            Animation::new(style::motion::SHIMMER)
                .repeat()
                .with_max_fps(30.),
            move |el, delta| {
                // The gradient tiles every two widths, so the distance to
                // the nearest peak wraps and the loop has no seam.
                let peak = 2. * delta;
                let highlights = chars
                    .iter()
                    .enumerate()
                    .map(|(i, range)| {
                        let x = (i as f32 + 0.5) / n;
                        let d = (x - peak).rem_euclid(2.);
                        let t = (1. - d.min(2. - d)).clamp(0., 1.);
                        let color = style::mix(style::strong(), t, style::muted());
                        (
                            range.clone(),
                            HighlightStyle {
                                color: Some(color.into()),
                                ..Default::default()
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                el.child(StyledText::new(text.clone()).with_highlights(highlights))
            },
        )
        .into_any_element()
}

/// The block that ends a reply still being written, blinking
/// (`.cursor`, `blink 1s steps(2)`).
pub fn caret(id: impl Into<ElementId>) -> AnyElement {
    div()
        .w(style::space::S7)
        .h(px(15.))
        .rounded(style::radius::R1)
        .bg(style::accent())
        .with_animation(
            id,
            Animation::new(style::motion::CARET_BLINK)
                .repeat()
                .with_max_fps(4.),
            |el, delta| el.opacity(if delta < 0.5 { 1. } else { 0. }),
        )
        .into_any_element()
}
