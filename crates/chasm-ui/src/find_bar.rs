//! The find bar (`.findbar`): a query field, a count of matches and the
//! buttons that step through them and close it. Every surface that
//! searches its text draws this one over its top right corner and gives
//! it the query's editor, what the count says and what the buttons do.

use editor::EditorStyle;
use gpui::{
    Div, Hsla, IntoElement, Rems, SharedString, Stateful, Transformation, div, prelude::*, svg,
};

use crate::assets::{CHEVRON_DOWN_ICON, SEARCH_ICON, X_ICON};
use crate::tokens::ty::{self, Typed};
use crate::tokens::{color, height, icon, r, radius, space};

/// The bar with its glyph, to hold a [`field`], a [`count`] and
/// [`button`]s; its edge says whether the query has focus.
pub fn bar(focused: bool) -> Div {
    div()
        .occlude()
        .h(height::H32)
        .pl(space::S10)
        .pr(space::S4)
        .flex()
        .items_center()
        .gap(space::S2)
        .bg(color::panel2())
        .border_1()
        .border_color(if focused {
            color::accent()
        } else {
            color::edge()
        })
        .rounded(radius::R8)
        .shadow_lg()
        .text_color(color::faint())
        .child(
            svg()
                .path(SEARCH_ICON)
                .flex_none()
                .size(icon::I13)
                .text_color(color::faint()),
        )
}

/// The query's `editor`, in the room the bar gives it.
pub fn field(editor: impl IntoElement) -> Div {
    div()
        .w(r(190.))
        .ml(space::S6)
        .overflow_hidden()
        .child(editor)
}

/// The bar's count of matches, `label`, which says that nothing matches
/// if the flag with it is set. A long one is cut short.
pub fn count(label: Option<(impl Into<SharedString>, bool)>) -> Div {
    div()
        .min_w(r(52.))
        .max_w(r(200.))
        .mr(space::S4)
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_right()
        .ty(ty::CAPTION)
        .children(label.map(|(label, none)| {
            let label: SharedString = label.into();
            if none {
                div().text_color(color::fail()).child(label)
            } else {
                div().ty(ty::CAPTION.mono()).child(label)
            }
        }))
}

/// What a [`button`] of the bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// A chevron up: the match before.
    Up,
    /// A chevron down: the match after.
    Down,
    Close,
}

/// A square button of the bar showing `glyph`.
pub fn button(id: &'static str, glyph: Glyph) -> Stateful<Div> {
    let (path, size): (_, Rems) = match glyph {
        Glyph::Up | Glyph::Down => (CHEVRON_DOWN_ICON, icon::I12),
        Glyph::Close => (X_ICON, icon::I11),
    };
    let mut drawn = svg()
        .path(path)
        .flex_none()
        .size(size)
        .text_color(color::muted());
    if glyph == Glyph::Up {
        drawn =
            drawn.with_transformation(Transformation::rotate(gpui::radians(std::f32::consts::PI)));
    }
    square(id).child(drawn)
}

/// A square button of the bar holding a short `label`, lit while `on`:
/// an option of the search.
pub fn toggle(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    square(id)
        .ty(ty::CODE)
        .text_color(color::muted())
        .when(on, |b| b.bg(color::sel()).text_color(color::text()))
        .child(label)
}

fn square(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(height::H24)
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::R5)
        .cursor_pointer()
        .hover(|s| s.bg(color::hover()))
}

/// The tints of what a search found (`mark.fm`) and of the match it is at
/// (`.cur`), as [`crate::selectable::TextSelection::set_found_colors`]
/// takes them.
pub fn found_colors() -> (Hsla, Hsla) {
    (
        color::alpha(color::wait(), 0.3).into(),
        color::alpha(color::wait(), 0.75).into(),
    )
}

/// The query field's text.
pub fn query_style() -> EditorStyle {
    let palette = crate::theme::Palette::dark();
    EditorStyle {
        text: color::text().into(),
        caret: color::accent().into(),
        ..palette.inline_editor_style(ty::LABEL)
    }
}
