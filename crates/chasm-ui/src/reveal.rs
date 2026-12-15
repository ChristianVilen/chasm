//! A scroll area's handle that can scroll a child into view on the area's
//! first frame too.
//!
//! GPUI's [`ScrollHandle::scroll_to_item`] scrolls only once the area knows
//! its viewport and that it overflows, which it learns as it is laid out.
//! Asked before that, as when a list opens on a row past its end, the
//! request is used up without scrolling. [`Reveal`] keeps such a request and
//! asks again on a frame after the area is laid out: its view calls
//! [`Reveal::retry`] as it renders the area. A view that must not be seen
//! before it is scrolled makes the area transparent while
//! [`Reveal::settling`].

use std::cell::Cell;
use std::ops::Deref;
use std::rc::Rc;

use gpui::{ScrollHandle, Window, px};

use crate::scroll_edges::Scrolled;

/// How many frames [`Reveal::retry`] asks for while the area isn't laid out;
/// after that it waits for frames drawn for other reasons.
const FRAMES: u8 = 3;

/// A [`ScrollHandle`] whose [`Reveal::scroll_to_item`] holds until the area
/// can scroll. Everything else is the handle's.
#[derive(Clone, Debug, Default)]
pub struct Reveal {
    handle: ScrollHandle,
    /// The child asked for before the area was laid out, and the frames
    /// asked for since.
    pending: Rc<Cell<Option<(usize, u8)>>>,
}

impl Reveal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scrolls the least that shows the child at `ix`, on the next frame
    /// the area is laid out by.
    pub fn scroll_to_item(&self, ix: usize) {
        self.handle.scroll_to_item(ix);
        self.pending.set((!self.laid_out()).then_some((ix, 0)));
    }

    /// Asks again for a child asked for before the area was laid out, once
    /// it is, and until then for the next frame. Called as the view renders
    /// the area.
    pub fn retry(&self, window: &mut Window) {
        let Some((ix, frames)) = self.pending.get() else {
            return;
        };
        self.handle.scroll_to_item(ix);
        if self.laid_out() {
            self.pending.set(None);
        } else if frames < FRAMES {
            self.pending.set(Some((ix, frames + 1)));
            window.request_animation_frame();
        }
    }

    /// Whether a child asked for waits for the area to be laid out and
    /// frames are still asked for: the area is drawn unscrolled until then.
    /// Read after [`Reveal::retry`] in the same render.
    pub fn settling(&self) -> bool {
        self.pending
            .get()
            .is_some_and(|(_, frames)| frames < FRAMES)
    }

    /// Whether the area has been laid out with a viewport to scroll in.
    fn laid_out(&self) -> bool {
        let size = self.handle.bounds().size;
        size.width > px(0.) && size.height > px(0.)
    }
}

impl Deref for Reveal {
    type Target = ScrollHandle;

    fn deref(&self) -> &ScrollHandle {
        &self.handle
    }
}

impl From<&Reveal> for Scrolled {
    fn from(reveal: &Reveal) -> Self {
        Self::Div(reveal.handle.clone())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, InteractiveElement, IntoElement, ParentElement, Render,
        StatefulInteractiveElement, Styled, TestAppContext, div,
    };

    use super::*;

    /// A list of rows taller than its viewport, opened on a row past it.
    struct List {
        scroll: Reveal,
        retry: bool,
        /// Whether each frame drew it settling.
        settled: Vec<bool>,
    }

    impl Render for List {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            if self.retry {
                self.scroll.retry(window);
            }
            self.settled.push(!self.scroll.settling());
            div().size_full().child(
                div()
                    .id("rows")
                    .h(px(100.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children((0..50).map(|i| div().h(px(20.)).child(format!("row {i}")))),
            )
        }
    }

    /// Where row 40 is drawn relative to the viewport, after a few frames.
    fn opened_on_row_40(retry: bool, cx: &mut TestAppContext) -> (f32, f32) {
        let (list, cx) = cx.add_window_view(|_, _| {
            let scroll = Reveal::new();
            scroll.scroll_to_item(40);
            List {
                scroll,
                retry,
                settled: Vec::new(),
            }
        });
        // Drawn a few frames, as the window would be.
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        list.read_with(cx, |list, _| {
            let viewport = list.scroll.bounds();
            let row = list.scroll.bounds_for_item(40).expect("row 40 laid out");
            let top = row.top() + list.scroll.offset().y - viewport.top();
            (f32::from(top), f32::from(viewport.size.height))
        })
    }

    #[gpui::test]
    fn a_list_opens_with_the_row_asked_for_in_view(cx: &mut TestAppContext) {
        let (top, height) = opened_on_row_40(true, cx);
        assert!(
            top >= 0. && top + 20. <= height,
            "row 40 at {top} of {height}"
        );
    }

    /// Each frame drawn settled has the row in view, the first one too.
    #[gpui::test]
    fn a_list_settles_scrolled(cx: &mut TestAppContext) {
        let (list, cx) = cx.add_window_view(|_, _| {
            let scroll = Reveal::new();
            scroll.scroll_to_item(40);
            List {
                scroll,
                retry: true,
                settled: Vec::new(),
            }
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            list.read_with(cx, |list, _| {
                if !list.settled.last().copied().unwrap_or(false) {
                    return;
                }
                let viewport = list.scroll.bounds();
                let row = list.scroll.bounds_for_item(40).expect("row 40 laid out");
                let top = f32::from(row.top() + list.scroll.offset().y - viewport.top());
                assert!(top >= 0. && top + 20. <= 100., "row 40 drawn at {top}");
            });
        }
        let settled = list.read_with(cx, |list, _| list.settled.clone());
        assert_eq!(settled.first(), Some(&false), "{settled:?}");
        assert!(settled.contains(&true), "{settled:?}");
    }

    /// Without the retry the first frame's request is lost, as GPUI's own
    /// handle loses it.
    #[gpui::test]
    fn the_handle_alone_loses_the_first_frame_s_request(cx: &mut TestAppContext) {
        let (top, height) = opened_on_row_40(false, cx);
        assert!(top >= height, "row 40 at {top} of {height}");
    }
}
