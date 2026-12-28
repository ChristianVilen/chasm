//! A note on text the user selected on the page. `selection.js` says where
//! the selection is, and a button shows beside it, drawn by Chasm over the
//! page, which so can't press it or have it in its pictures. Pressing it, or
//! Annotate's key, freezes the page with the selected text read along, and
//! opens the note on it as on an area dragged around the text.

use super::*;
use crate::dev_control::maybe_target;
use chasm_ui::float::Floats as _;
use gpui::point;

/// The button's gap from the text and the page's edges, in design pixels.
const GAP: f32 = 6.;
/// The room the button takes at most, for it to stay on the page.
const WIDTH: f32 = 170.;

/// Where text is selected on the page, as shares of the page in view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    first: Bounds<f32>,
    last: Bounds<f32>,
}

impl Place {
    /// What `selection.js` sent: the size of what is in view, then the first
    /// and the last line of the text there, each x, y, width and height.
    /// `None` is no selection.
    #[cfg(any(unix, test))]
    pub fn read(sent: &str) -> Option<Self> {
        let [w, h, lines @ ..] = serde_json::from_str::<[f32; 10]>(sent).ok()?;
        if !(w > 0. && h > 0.) || !lines.iter().chain([&w, &h]).all(|n| n.is_finite()) {
            return None;
        }
        let share = |n: f32, of: f32| (n / of).clamp(0., 1.);
        let line = |at: usize| {
            Bounds::new(
                point(share(lines[at], w), share(lines[at + 1], h)),
                gpui::size(share(lines[at + 2], w), share(lines[at + 3], h)),
            )
        };
        Some(Self {
            first: line(0),
            last: line(4),
        })
    }

    /// Where the button, `size` large, goes on a page of `page`: `gap` above
    /// the text, else under it, else at the page's bottom.
    fn button(&self, page: Size<Pixels>, size: Size<Pixels>, gap: Pixels) -> Point<Pixels> {
        let left = |line: &Bounds<f32>| {
            (page.width * line.origin.x)
                .min(page.width - size.width - gap)
                .max(px(0.))
        };
        let above = page.height * self.first.origin.y - size.height - gap;
        if above >= px(0.) {
            return point(left(&self.first), above);
        }
        let under = page.height * self.last.bottom() + gap;
        let lowest = (page.height - size.height - gap).max(px(0.));
        point(left(&self.last), under.min(lowest))
    }
}

impl Browser {
    /// Where text is selected that a note can be written on now.
    pub(super) fn selected_text(&self) -> Option<Place> {
        self.selected
            .filter(|_| self.takes_input() && self.annotate_blocked().is_none())
    }

    /// The button beside the selected text, as the chat's Quote looks.
    pub(super) fn comment_button(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let place = self.selected_text()?;
        let rem = window.rem_size();
        let size = gpui::size(style::r(WIDTH), style::height::H26).map(|l| l.to_pixels(rem));
        let at = place.button(self.bounds.get().size, size, style::r(GAP).to_pixels(rem));
        let key = crate::keymap::direct_shortcut(crate::prefix::Cmd::AnnotatePage, cx);
        let shadow = chasm_ui::shadow(style::shadows::quote_shadow().into(), 6., 18., 0.);
        let button = div()
            .id("browser-comment-text")
            .occlude()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .pl(style::space::S8)
            .pr(style::space::S10)
            .rounded(style::radius::R6)
            .bg(style::panel2())
            .border_1()
            .border_color(style::edge())
            .shadow(vec![shadow])
            .floats()
            .ty(style::ty::LABEL)
            .text_color(style::text())
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            // On press, before the press can move the selection.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|b, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    b.annotate(window, cx);
                    // The selection was made in the page, which had the keys
                    // until this press.
                    b.restore.get_or_insert(Restore::Page);
                }),
            )
            .child(icon(Icon::Messages, style::icon::I12).text_color(style::text()))
            .child("Comment")
            .children(key.map(|key| {
                div()
                    .ml(style::space::S4)
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(key)
            }))
            .children(maybe_target(|| "browser-comment-text"));
        Some(div().absolute().left(at.x).top(at.y).child(button))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_stays_on_the_page_and_bad_places_are_none() {
        let page = gpui::size(px(400.), px(300.));
        let size = gpui::size(px(100.), px(26.));
        let at = |sent: &str| Place::read(sent).unwrap().button(page, size, px(6.));
        // The page is zoomed in to twice its size.
        assert_eq!(
            at("[200,150,10,50,80,10,0,60,40,10]"),
            point(px(20.), px(68.))
        );
        // No room above, then none under either.
        assert_eq!(
            at("[400,300,20,5,80,20,350,200,40,20]"),
            point(px(294.), px(226.))
        );
        assert_eq!(
            at("[400,300,0,0,400,20,0,280,400,20]"),
            point(px(0.), px(268.))
        );
        for sent in ["", "[]", "[0,0,1,1,1,1,1,1,1,1]", "[1,2,3]", "{}", "null"] {
            assert_eq!(Place::read(sent), None, "{sent}");
        }
    }
}
