//! Keeps the row under the pointer where it is while rows come above it: the
//! list scrolls by as much as they take, so what is above them makes the
//! room. A list that was at its top goes back there once the pointer left,
//! unless the user scrolled it in between.
//!
//! The list draws its rows down from its scroll position, so a row stays
//! still only if that is right before each frame. [`Still::keep`] measures the
//! rows above the kept one as they are in that frame, and scrolls to match.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, ListOffset, ListState, Pixels, Rems, Window, px,
    size,
};

use super::motion::{GLIDE, settle, through};

/// Draws row `ix` of the list, to measure it.
pub type DrawRow = Box<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// What of a list is kept still, from frame to frame.
#[derive(Clone, Default)]
pub struct Still(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    /// The row kept, and where its top is from that of the list, under the
    /// rows that leave over it.
    row: Option<(usize, Pixels)>,
    /// The list was at its top until it scrolled to keep a row still.
    from_top: bool,
    /// Its way back there: since when, and from how far down.
    back: Option<(Instant, Pixels)>,
}

impl Still {
    /// Keeps row `ix` with its top at `top` in the list, which is `at_top`
    /// of its rows now.
    pub fn hold(&self, ix: usize, top: Pixels, at_top: bool) {
        let mut state = self.0.borrow_mut();
        state.from_top |= at_top;
        state.back = None;
        state.row = Some((ix, top));
    }

    /// Where the top of row `ix` is kept.
    pub fn top_of(&self, ix: usize) -> Option<Pixels> {
        let row = self.0.borrow().row;
        row.filter(|(kept, _)| *kept == ix).map(|(_, top)| top)
    }

    /// The rows are other ones, and none is kept.
    pub fn drop_row(&self) {
        self.0.borrow_mut().row = None;
    }

    /// The list went elsewhere by other means, and stays there.
    pub fn scrolled(&self) {
        *self.0.borrow_mut() = State::default();
    }

    /// The pointer left the rows of `list`: `true` if it goes back to its
    /// top, easing there if it `eases`.
    pub fn release(&self, list: &ListState, eases: bool) -> bool {
        let mut state = self.0.borrow_mut();
        state.row = None;
        if !std::mem::take(&mut state.from_top) {
            return false;
        }
        let down = -list.scroll_px_offset_for_scrollbar().y;
        state.back = (eases && down > px(0.)).then(|| (Instant::now(), down));
        true
    }

    /// Whether the list is on its way back to its top.
    pub fn moves(&self) -> bool {
        self.0.borrow().back.is_some()
    }

    /// `child`, the list, scrolled to keep the row still before it draws;
    /// it is let go after that unless rows still make their room, as
    /// `eases` says. `inset` is what its padding takes from a row's width.
    /// `draw` draws a row with those that leave over it, `leaving` only
    /// these.
    pub fn keep(
        &self,
        list: ListState,
        inset: Rems,
        eases: bool,
        draw: DrawRow,
        leaving: DrawRow,
        child: impl IntoElement,
    ) -> impl IntoElement {
        Keep {
            still: self.clone(),
            list,
            inset,
            eases,
            draw,
            leaving,
            child: child.into_any_element(),
        }
    }
}

struct Keep {
    still: Still,
    list: ListState,
    inset: Rems,
    eases: bool,
    draw: DrawRow,
    leaving: DrawRow,
    child: AnyElement,
}

impl Keep {
    fn scroll(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let State { row, back, .. } = &mut *self.still.0.borrow_mut();
        let width = bounds.size.width - self.inset.to_pixels(window.rem_size());
        let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let mut measure = |draw: &DrawRow, ix| {
            draw(ix, window, cx)
                .layout_as_root(space, window, cx)
                .height
        };
        let mut to = ListOffset::default();
        if let Some((ix, top)) = *row {
            // The list has those that leave over it in the row.
            let top = top - measure(&self.leaving, ix);
            let mut left = top;
            for above in (0..ix).rev() {
                let takes = measure(&self.draw, above);
                if takes >= left {
                    to = ListOffset {
                        item_ix: above,
                        offset_in_item: takes - left,
                    };
                    break;
                }
                left -= takes;
            }
            // The row itself is past the top.
            if top <= px(0.) {
                to = ListOffset {
                    item_ix: ix,
                    offset_in_item: -top,
                };
            }
            if !self.eases {
                *row = None;
            }
        } else if let Some((at, from)) = *back {
            let t = through(at, GLIDE);
            let mut down = from * (1. - settle(t));
            for ix in 0..self.list.item_count() {
                let takes = measure(&self.draw, ix);
                if takes > down {
                    to = ListOffset {
                        item_ix: ix,
                        offset_in_item: down,
                    };
                    break;
                }
                down -= takes;
            }
            if t >= 1. {
                *back = None;
            }
        } else {
            return;
        }
        self.list.scroll_to(to);
    }
}

impl Element for Keep {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.scroll(bounds, window, cx);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
