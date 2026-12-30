//! Easing the sidebar's rows: one that comes makes its room as it fades in,
//! one that goes gives it up as it fades out, and a disclosure's chevron
//! turns.
//!
//! What came and went is a [`Swap`]'s to say, and how far along it is; the
//! elements here only draw that. A chevron remembers how it last pointed,
//! so one that is first drawn, or scrolled back into view, is at rest.

use std::f32::consts::FRAC_PI_2;
use std::time::Instant;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Rems, Style, Svg, Transformation, Window,
    div, prelude::*, radians, relative, size,
};

use crate::icons::{Icon, icon};
use crate::style::motion;

/// `row` on its way in: `done` of its height, from its top, and as opaque.
pub fn comes(row: impl IntoElement, done: f32) -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .opacity(done)
        .child(Room::of(row, done))
        .into_any_element()
}

/// `row` on its way out, which takes no press any more.
pub fn goes(row: impl IntoElement, done: f32) -> AnyElement {
    let left = 1. - done;
    div()
        .flex_none()
        .relative()
        .w_full()
        .opacity(left)
        .child(Room::of(row, left))
        .child(div().absolute().inset_0().block_mouse_except_scroll())
        .into_any_element()
}

/// `row`, which took the height of `before` until now, `done` of the way to
/// its own.
pub(super) fn grows(row: impl IntoElement, before: impl IntoElement, done: f32) -> AnyElement {
    let from = div().flex().flex_col().w_full().child(before);
    Room {
        from: Some(from.into_any_element()),
        ..Room::of(row, done)
    }
    .into_any_element()
}

/// [`comes`] for a row that takes over `room` from the rows beside it, which
/// they gave up at once.
pub fn comes_from(row: impl IntoElement, room: Rems, done: f32) -> AnyElement {
    let row = div().flex_none().w_full().opacity(done).child(row);
    grows(row, div().h(room), done)
}

/// Takes the width it is given and a share of its child's height, and
/// clips the child to that.
struct Room {
    child: AnyElement,
    /// What the share is from, instead of nothing. It is only measured.
    from: Option<AnyElement>,
    share: f32,
}

impl Room {
    fn of(child: impl IntoElement, share: f32) -> Self {
        Self {
            // By itself it would be only as wide as it needs.
            child: (div().flex().flex_col().w_full().child(child)).into_any_element(),
            from: None,
            share: share.clamp(0., 1.),
        }
    }

    fn lay_out(&mut self, width: Pixels, window: &mut Window, cx: &mut App) -> Pixels {
        let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        self.child.layout_as_root(space, window, cx).height
    }
}

impl Element for Room {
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
        // Rows cut their text short rather than wrap it, so any width
        // tells their height.
        let width = window.viewport_size().width;
        let height = self.lay_out(width, window, cx);
        let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let from = (self.from.as_mut()).map_or(Pixels::ZERO, |from| {
            from.layout_as_root(space, window, cx).height
        });
        let mut style = Style {
            flex_shrink: 0.,
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        // In whole device pixels, or what is under it would shimmer as each
        // row rounds its own place.
        let scale = window.scale_factor();
        let takes = (from + (height - from) * self.share) * scale;
        style.size.height = (takes.round() / scale).into();
        (window.request_layout(style, [], cx), ())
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
        self.lay_out(bounds.size.width, window, cx);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.prepaint_at(bounds.origin, window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.paint(window, cx);
        });
    }
}

/// The chevron of a disclosure, down while `open` and right while not,
/// which turns from one to the other. `id` is unique within the element
/// around it that has one, and `look` gives it its colours.
pub(super) fn chevron(
    id: &'static str,
    open: bool,
    size: Rems,
    look: impl Fn(Svg) -> Svg + 'static,
) -> Chevron {
    Chevron {
        id,
        open,
        size,
        look: Box::new(look),
    }
}

pub(super) struct Chevron {
    id: &'static str,
    open: bool,
    size: Rems,
    look: Box<dyn Fn(Svg) -> Svg>,
}

/// How a chevron points, from 0, right, to 1, down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    open: bool,
    /// Where it turns from, and since when.
    from: f32,
    at: Option<Instant>,
}

impl Turn {
    fn rest(open: bool) -> Self {
        Self {
            open,
            from: f32::from(u8::from(open)),
            at: None,
        }
    }

    /// How far down it points at `now`, or `None` at rest.
    fn down(self, now: Instant) -> Option<f32> {
        let t =
            now.saturating_duration_since(self.at?).as_secs_f32() / motion::CHEVRON.as_secs_f32();
        let to = f32::from(u8::from(self.open));
        (t < 1.).then_some(self.from + (to - self.from) * (1. - (1. - t) * (1. - t)))
    }

    /// The same chevron, `open` as of `now`: one that changes its mind
    /// halfway turns back from there.
    fn to(self, open: bool, now: Instant) -> Self {
        if open == self.open {
            return self;
        }
        Self {
            open,
            from: self.down(now).unwrap_or(Self::rest(self.open).from),
            at: Some(now),
        }
    }
}

impl Element for Chevron {
    type RequestLayoutState = ();
    type PrepaintState = AnyElement;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.into())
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
        let mut style = Style {
            flex_shrink: 0.,
            ..Style::default()
        };
        style.size.width = self.size.into();
        style.size.height = self.size.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let (now, open) = (Instant::now(), self.open);
        let still = cx.reduce_motion();
        let turn = id.map_or(Turn::rest(open), |id| {
            window.with_element_state(id, |was: Option<Turn>, _| {
                let turn = match was {
                    Some(was) if !still => was.to(open, now),
                    _ => Turn::rest(open),
                };
                (turn, turn)
            })
        });
        let glyph = match turn.down(now) {
            Some(down) => {
                window.request_animation_frame();
                icon(Icon::ChevronRight, self.size)
                    .with_transformation(Transformation::rotate(radians(down * FRAC_PI_2)))
            }
            None if open => icon(Icon::ChevronDown, self.size),
            None => icon(Icon::ChevronRight, self.size),
        };
        let mut glyph = (self.look)(glyph).into_any_element();
        glyph.layout_as_root(bounds.size.map(AvailableSpace::Definite), window, cx);
        glyph.prepaint_at(bounds.origin, window, cx);
        glyph
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        glyph: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        glyph.paint(window, cx);
    }
}
