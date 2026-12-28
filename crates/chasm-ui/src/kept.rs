//! A strip that scrolls sideways and keeps one of its children in view.
//!
//! GPUI's `ScrollHandle::scroll_to_item` is asked while a view renders, so
//! it can't follow a viewport that got narrower, which is only known as the
//! strip is laid out. [`kept`] places the strip after that and before it is
//! drawn, so no frame shows the child cut off.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, ScrollHandle, SharedString, Stateful, Window, px,
};

use crate::scroll_edges::{Shaded, shaded};

/// Tells [`kept`] which child of its strip to keep in view: the one it is
/// wrapped around.
#[derive(Clone, Default)]
pub struct Mark(Rc<RefCell<Option<(SharedString, LayoutId)>>>);

impl Mark {
    /// `child`, known as `name` among those it may be put on.
    pub fn on(&self, name: impl Into<SharedString>, child: impl IntoElement) -> Marked {
        Marked {
            name: name.into(),
            child: child.into_any_element(),
            mark: self.clone(),
        }
    }
}

/// `strip`, shaded as [`shaded`] does, with the child `mark` is on in view
/// as far as there is room. It scrolls there when `mark` is on another child
/// or the strip changes width, and follows a child in view that moves or
/// changes width. Otherwise it stays where the user scrolled it. It keeps its
/// state under the strip's id.
pub fn kept(strip: Stateful<Div>, mark: Mark) -> Kept {
    Kept {
        id: Element::id(&strip).expect("a scroll area has an id"),
        strip: Some(shaded(strip)),
        mark,
    }
}

/// Which child it was, where it was from the strip's start, and how wide it
/// and the viewport were.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    name: SharedString,
    left: Pixels,
    width: Pixels,
    room: Pixels,
}

impl Place {
    /// The least the strip scrolls from `offset`, which is negative once
    /// it has, to have the child in view, or its start if it is too wide.
    fn shown_from(&self, offset: Pixels) -> Pixels {
        let least = self.room - self.left - self.width;
        offset.max(-self.left).min(least.max(-self.left))
    }

    /// Whether the strip, at `offset` and last scrolled for `self`, scrolls
    /// for `now`.
    fn gives_way_to(&self, now: &Self, offset: Pixels) -> bool {
        let in_view = (self.shown_from(offset) - offset).abs() < px(1.);
        self.name != now.name || self.room != now.room || (self != now && in_view)
    }
}

pub struct Marked {
    name: SharedString,
    child: AnyElement,
    mark: Mark,
}

impl IntoElement for Marked {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Marked {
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
        // Its layout is the child's own: this adds no node.
        let layout = self.child.request_layout(window, cx);
        self.mark.0.replace(Some((self.name.clone(), layout)));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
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

pub struct Kept {
    id: ElementId,
    strip: Option<Shaded>,
    mark: Mark,
}

impl IntoElement for Kept {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// The strip's scroll, and the place it was last scrolled for.
type State = (ScrollHandle, Rc<RefCell<Option<Place>>>);

impl Element for Kept {
    type RequestLayoutState = (AnyElement, State);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let id = id.expect("it has an id");
        let state = window.with_element_state(id, |state: Option<State>, _| {
            let state = state.unwrap_or_default();
            (state.clone(), state)
        });
        let strip = self.strip.take().expect("laid out once");
        let mut strip = strip.tracked_by(&state.0).into_any_element();
        let layout = strip.request_layout(window, cx);
        (layout, (strip, state))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (strip, (scroll, last)): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let place = self.mark.0.take().map(|(name, child)| {
            let child = window.layout_bounds(child);
            Place {
                name,
                left: child.left() - bounds.left(),
                width: child.size.width,
                room: bounds.size.width,
            }
        });
        let mut offset = scroll.offset();
        if let Some(place) = place.as_ref().filter(|p| p.room > px(0.))
            && (last.borrow().as_ref()).is_none_or(|l| l.gives_way_to(place, offset.x))
        {
            offset.x = place.shown_from(offset.x);
            scroll.set_offset(offset);
        }
        last.replace(place);
        strip.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (strip, _): &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        strip.paint(window, cx);
    }
}
