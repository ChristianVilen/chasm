//! Tooltips beside what they describe. GPUI draws a tooltip at the pointer,
//! over the element it names; [`Beside::tooltip_beside`] draws it below the
//! element instead, or above it where there's no room below, a small gap
//! off, never over it.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, AnyView, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Style, Window, canvas, point, prelude::*, px,
};

use crate::tokens::r;

/// The gap between a tooltip and its element, in design pixels.
const GAP: f32 = 4.;
/// How near the window's edges a tooltip may come.
const EDGE: Pixels = px(4.);

/// Where an element was last drawn, for its tooltip.
type Anchor = Rc<Cell<Option<Bounds<Pixels>>>>;

pub trait Beside: StatefulInteractiveElement + ParentElement + Styled + Sized {
    /// [`StatefulInteractiveElement::tooltip`], drawn beside this element
    /// rather than at the pointer. An element not positioned otherwise
    /// becomes `.relative()`, to learn where it is.
    fn tooltip_beside(
        mut self,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> Self {
        if self.style().position.is_none() {
            self = self.relative();
        }
        let anchor = Anchor::default();
        let drawn = anchor.clone();
        self.child(
            canvas(move |bounds, _, _| drawn.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .tooltip(move |window, cx| beside(build(window, cx), anchor.get(), cx))
    }
}

impl<E: StatefulInteractiveElement + ParentElement + Styled> Beside for E {}

/// `tooltip`, drawn beside `anchor` when it is known.
pub fn beside(tooltip: AnyView, anchor: Option<Bounds<Pixels>>, cx: &mut App) -> AnyView {
    match anchor {
        Some(anchor) => cx.new(|_| Placed { tooltip, anchor }).into(),
        None => tooltip,
    }
}

struct Placed {
    tooltip: AnyView,
    anchor: Bounds<Pixels>,
}

impl Render for Placed {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        PlacedElement {
            tooltip: self.tooltip.clone().into_any_element(),
            anchor: self.anchor,
        }
    }
}

/// The tooltip, at the size GPUI places it by, moved down or up off its
/// anchor.
struct PlacedElement {
    tooltip: AnyElement,
    anchor: Bounds<Pixels>,
}

impl IntoElement for PlacedElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PlacedElement {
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
        let tooltip = self.tooltip.request_layout(window, cx);
        (window.request_layout(Style::default(), [tooltip], cx), ())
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
        let gap = r(GAP).to_pixels(window.rem_size());
        let y = place(
            self.anchor,
            bounds.size.height,
            gap,
            window.viewport_size().height,
        );
        window.with_element_offset(point(px(0.), y - bounds.origin.y), |window| {
            self.tooltip.prepaint(window, cx)
        });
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
        self.tooltip.paint(window, cx);
    }
}

/// The top of a tooltip `height` tall for `anchor`, in a window `bottom`
/// tall: `gap` below it if it fits there, else `gap` above it if it fits
/// there, else wherever below it the window has room.
fn place(anchor: Bounds<Pixels>, height: Pixels, gap: Pixels, bottom: Pixels) -> Pixels {
    let below = anchor.bottom() + gap;
    let above = anchor.top() - gap - height;
    if below + height <= bottom - EDGE {
        below
    } else if above >= EDGE {
        above
    } else {
        below.min(bottom - EDGE - height).max(EDGE)
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    #[test]
    fn a_tip_goes_below_its_anchor_or_above_it_near_the_bottom() {
        let anchor = |top: f32| Bounds::new(point(px(10.), px(top)), size(px(80.), px(20.)));
        let place = |top| place(anchor(top), px(24.), px(4.), px(600.));
        // Room below: 4px under it.
        assert_eq!(place(100.), px(124.));
        // Near the bottom: 4px over it.
        assert_eq!(place(560.), px(532.));
        // Just fits below.
        assert_eq!(place(548.), px(572.));
    }

    #[test]
    fn a_tip_with_no_room_either_side_stays_in_the_window() {
        let anchor = Bounds::new(point(px(0.), px(2.)), size(px(80.), px(90.)));
        assert_eq!(place(anchor, px(40.), px(4.), px(100.)), px(56.));
    }
}
