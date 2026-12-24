//! An item's picture where it is told of, in Settings and in a chat, and
//! the line of text beside it.

use chasm_model::status_bar::words;
use chasm_protocol::{StatusItemRow, StatusItemState};
use gpui::{App, Entity, IntoElement, RenderOnce, SharedString, Window, canvas, div, prelude::*};

use super::pieces::{PictureView, Place};
use crate::style;
use crate::style::Typed as _;

/// One line of text, cut with an ellipsis where it doesn't fit; what was
/// cut, or `more`, then shows in a tooltip.
#[derive(IntoElement)]
pub(crate) struct Cut {
    id: SharedString,
    text: SharedString,
    more: Option<SharedString>,
}

impl Cut {
    pub(crate) fn new(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            // Shaped as one line, which a line break can't be.
            text: text.into().replace(['\n', '\r'], " ").into(),
            more: None,
        }
    }

    /// Shows `more` in the tooltip whether or not the text fits.
    pub(crate) fn more(mut self, more: Option<impl Into<SharedString>>) -> Self {
        self.more = more.map(Into::into);
        self
    }
}

impl RenderOnce for Cut {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let tip = (self.more).or_else(|| cut.read(cx).then(|| self.text.clone()));
        let text = self.text.clone();
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .truncate()
            .child(self.text)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let style = window.text_style();
                        let size = style.font_size.to_pixels(window.rem_size());
                        let run = style.to_run(text.len());
                        let line = (window.text_system()).shape_line(text, size, &[run], None);
                        // Layout rounds a line's width to whole pixels.
                        let over = line.width > bounds.size.width + gpui::px(1.);
                        if *cut.read(cx) != over {
                            cut.update(cx, |cut, cx| {
                                *cut = over;
                                cx.notify();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
                .top_0()
                .left_0(),
            )
            .when_some(tip, |d, tip| {
                d.tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            })
    }
}

/// An item's picture outside the bar, and the picture's words.
#[derive(Clone)]
pub(crate) struct Preview {
    picture: Entity<PictureView>,
    words: SharedString,
}

impl Preview {
    /// What `row`'s item shows, drawn by the view of the one `kept`;
    /// `None` while it shows nothing.
    pub(crate) fn of(row: &StatusItemRow, kept: Option<Self>, cx: &mut App) -> Option<Self> {
        let bar = &row.picture.as_ref().filter(|p| !p.bar.is_empty())?.bar;
        let faint = matches!(row.state, StatusItemState::Failed { .. });
        let picture = kept.map_or_else(
            || cx.new(|cx| PictureView::new(Place::Bar, cx)),
            |kept| kept.picture,
        );
        picture.update(cx, |view, cx| view.show(bar, faint, cx));
        Some(Self {
            picture,
            words: words(bar).into(),
        })
    }
}

/// An item's picture on a piece of the status bar. One wider than the room
/// ends in an ellipsis, and its words show in a tooltip.
#[derive(IntoElement)]
pub(crate) struct OnTheBar {
    id: SharedString,
    preview: Preview,
}

impl OnTheBar {
    pub(crate) fn new(id: impl Into<SharedString>, preview: Preview) -> Self {
        Self {
            id: id.into(),
            preview,
        }
    }
}

/// The room beside a picture on its piece of the bar.
const BESIDE: f32 = 8.;

impl RenderOnce for OnTheBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let is_cut = *cut.read(cx);
        let Preview { picture, words } = self.preview;
        let measure = canvas(
            move |bounds, window, cx| {
                // The mask is the piece's, inside its edge.
                let room = window.content_mask().bounds.right()
                    - style::r(BESIDE).to_pixels(window.rem_size());
                let over = bounds.right() > room + gpui::px(1.);
                if *cut.read(cx) != over {
                    cut.update(cx, |cut, cx| {
                        *cut = over;
                        cx.notify();
                    });
                }
            },
            |_, _, _, _| {},
        );
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .h(style::height::H26)
            .px(style::r(BESIDE))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(style::radius::R6)
            .border_1()
            .border_color(style::border())
            .bg(style::panel())
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(picture)
                    .child(measure.absolute().size_full().top_0().left_0()),
            )
            .when(is_cut, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .px(style::r(5.))
                        .flex()
                        .items_center()
                        .bg(style::panel())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child("…"),
                )
                .when(!words.is_empty(), |d| {
                    d.tooltip(move |_, cx| crate::tooltip::text(words.clone(), cx))
                })
            })
    }
}
