//! Soft shadows at the edges of a scrolled viewport, hinting at the content
//! past them: one along the top once the content has scrolled down, one
//! along the bottom while more is below, and the same sideways.
//!
//! [`ScrollEdges`] reads the scroll area's handle as it paints, after the
//! area has laid out, and draws over the area's viewport wherever it sits in
//! the tree, as long as it paints after the area: as the area's last child,
//! or a later sibling. It takes no room and catches no pointer. A scroll
//! area whose view keeps no handle is wrapped in [`shaded`] instead, which
//! keeps one for as long as the area is drawn. A shadow
//! fades in over [`crate::tokens::motion::FADE`] as it appears and goes at once; it asks
//! for frames only during that fade, and not at all with reduced motion.

use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, ListState, Overflow, Pixels, Point, Position,
    ScrollHandle, Stateful, StatefulInteractiveElement, Style, Styled, UniformListScrollHandle,
    Window, fill, linear_color_stop, linear_gradient, point, px, size,
};

use crate::fade::{eased, reduced};
use crate::tokens::{color, r};

/// How far a shadow reaches into the viewport, at the design's text size.
const DEPTH: f32 = 12.;

/// Less than this much scroll left counts as none, so subpixel rounding at
/// an end shows no shadow.
const SLACK: Pixels = px(0.5);

/// The scroll area whose edges are shaded.
#[derive(Clone)]
pub enum Scrolled {
    Div(ScrollHandle),
    List(ListState),
    Uniform(UniformListScrollHandle),
}

impl From<&ScrollHandle> for Scrolled {
    fn from(handle: &ScrollHandle) -> Self {
        Self::Div(handle.clone())
    }
}

impl From<&ListState> for Scrolled {
    fn from(state: &ListState) -> Self {
        Self::List(state.clone())
    }
}

impl From<&UniformListScrollHandle> for Scrolled {
    fn from(handle: &UniformListScrollHandle) -> Self {
        Self::Uniform(handle.clone())
    }
}

impl Scrolled {
    /// The viewport, how far it has scrolled (positive, as distances) and
    /// how far it can.
    fn read(&self) -> (Bounds<Pixels>, Point<Pixels>, Point<Pixels>) {
        let div = |handle: &ScrollHandle| {
            let offset = handle.offset();
            (
                handle.bounds(),
                point(-offset.x, -offset.y),
                handle.max_offset(),
            )
        };
        match self {
            Self::Div(handle) => div(handle),
            Self::Uniform(handle) => div(&handle.0.borrow().base_handle),
            Self::List(state) => {
                let offset = state.scroll_px_offset_for_scrollbar();
                (
                    state.viewport_bounds(),
                    point(-offset.x, -offset.y),
                    state.max_offset_for_scrollbar(),
                )
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

const EDGES: [Edge; 4] = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];

/// When each edge's shadow appeared, kept across frames.
#[derive(Default)]
struct Shown([Option<Instant>; 4]);

/// Shadows over the edges of `scrolled`'s viewport; see the module. Add it
/// after the scroll area. Every edge is shaded by default.
pub fn scroll_edges(scrolled: impl Into<Scrolled>) -> ScrollEdges {
    ScrollEdges {
        scrolled: scrolled.into(),
        edges: [true; 4],
        radius: Pixels::ZERO,
    }
}

pub struct ScrollEdges {
    scrolled: Scrolled,
    edges: [bool; 4],
    radius: Pixels,
}

/// What an edge is painted with: a shadow, or the surface's own colour,
/// which fades the content out at the edge rather than darkening it.
#[derive(Clone, Copy)]
enum Ink {
    Shadow,
    Fade(Hsla),
}

impl ScrollEdges {
    /// Shades only the top edge, for a view whose bottom is its resting
    /// place, such as a chat.
    pub fn top_only(mut self) -> Self {
        self.edges = [true, false, false, false];
        self
    }

    /// Shades only the top and bottom edges, for an area that scrolls only
    /// vertically: GPUI reports how far its content reaches sideways too,
    /// though nothing scrolls it there.
    pub fn vertical(mut self) -> Self {
        self.edges = [true, true, false, false];
        self
    }

    /// Rounds the shadows' outer corners by `radius`, for a viewport inside
    /// rounded corners.
    pub fn rounded(mut self, radius: Pixels) -> Self {
        self.radius = radius;
        self
    }
}

impl IntoElement for ScrollEdges {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for ScrollEdges {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("scroll-edges".into())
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
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        paint(
            &self.scrolled,
            self.edges,
            self.radius,
            Ink::Shadow,
            id,
            window,
        );
    }
}

/// `area`, a scroll area, with shadows over the edges along the axes it
/// scrolls; see the module. It keeps the area's scroll handle as its
/// element state, under the area's id, so the area must have no handle of
/// its own.
pub fn shaded(mut area: Stateful<Div>) -> Shaded {
    let overflow = area.style().overflow.clone();
    let y = overflow.y == Some(Overflow::Scroll);
    let x = overflow.x == Some(Overflow::Scroll);
    Shaded {
        id: Element::id(&area).expect("a scroll area has an id"),
        area: Some(area),
        edges: [y, y, x, x],
        radius: Pixels::ZERO,
        ink: Ink::Shadow,
    }
}

pub struct Shaded {
    id: ElementId,
    area: Option<Stateful<Div>>,
    edges: [bool; 4],
    radius: Pixels,
    ink: Ink,
}

impl Shaded {
    /// As [`ScrollEdges::rounded`].
    pub fn rounded(mut self, radius: Pixels) -> Self {
        self.radius = radius;
        self
    }

    /// Fades the content out into `background`, the opaque colour behind
    /// the area, at an edge past which there's more, instead of shading
    /// it: for an area inside a surface of its own, such as a code block,
    /// where a shadow would read as a divider.
    pub fn fading_into(mut self, background: Hsla) -> Self {
        self.ink = Ink::Fade(background);
        self
    }
}

impl IntoElement for Shaded {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Shaded {
    type RequestLayoutState = (AnyElement, ScrollHandle);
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
        let handle = match id {
            Some(id) => window.with_element_state(id, |handle: Option<ScrollHandle>, _| {
                let handle = handle.unwrap_or_default();
                (handle.clone(), handle)
            }),
            None => ScrollHandle::new(),
        };
        let area = self.area.take().expect("laid out once");
        let mut area = area.track_scroll(&handle).into_any_element();
        // Its layout is the area's own: this adds no node.
        let layout = area.request_layout(window, cx);
        (layout, (area, handle))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (area, _): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        area.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (area, handle): &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        area.paint(window, cx);
        paint(
            &Scrolled::Div(handle.clone()),
            self.edges,
            self.radius,
            self.ink,
            id,
            window,
        );
    }
}

/// Paints the shadows of `edges` over `scrolled`'s viewport, keeping when
/// each appeared under `id`.
fn paint(
    scrolled: &Scrolled,
    edges: [bool; 4],
    radius: Pixels,
    ink: Ink,
    id: Option<&GlobalElementId>,
    window: &mut Window,
) {
    let (viewport, scrolled, max) = scrolled.read();
    if viewport.size.width <= Pixels::ZERO || viewport.size.height <= Pixels::ZERO {
        return;
    }
    let past = |edge: Edge| match edge {
        Edge::Top => scrolled.y > SLACK,
        Edge::Bottom => max.y - scrolled.y > SLACK,
        Edge::Left => scrolled.x > SLACK,
        Edge::Right => max.x - scrolled.x > SLACK,
    };
    let showing: [bool; 4] = std::array::from_fn(|i| edges[i] && past(EDGES[i]));
    let now = Instant::now();
    let shown: [f32; 4] = match id {
        Some(id) if !reduced() => window.with_element_state(id, |state: Option<Shown>, _| {
            let mut state = state.unwrap_or_default();
            let shown = std::array::from_fn(|i| {
                let since = &mut state.0[i];
                if !showing[i] {
                    *since = None;
                    return 0.;
                }
                eased(*since.get_or_insert(now), now)
            });
            (shown, state)
        }),
        _ => showing.map(|on| if on { 1. } else { 0. }),
    };
    if shown.iter().any(|s| *s > 0. && *s < 1.) {
        window.request_animation_frame();
    }

    let depth = r(DEPTH).to_pixels(window.rem_size());
    let shadow = match ink {
        Ink::Shadow => color::scroll_edge(),
        Ink::Fade(background) => background.into(),
    };
    for (i, edge) in EDGES.into_iter().enumerate() {
        if shown[i] == 0. {
            continue;
        }
        let from = color::alpha(shadow, shadow.a * shown[i]);
        let to = color::alpha(shadow, 0.);
        let o = viewport.origin;
        let s = viewport.size;
        let reach_y = depth.min(s.height / 2.);
        let reach_x = depth.min(s.width / 2.);
        let r = radius;
        // The angle points from `from` to `to`; 0° is up, clockwise.
        let (bounds, angle, corners) = match edge {
            Edge::Top => (
                Bounds::new(o, size(s.width, reach_y)),
                180.,
                corners(r, r, Pixels::ZERO, Pixels::ZERO),
            ),
            Edge::Bottom => (
                Bounds::new(point(o.x, o.y + s.height - reach_y), size(s.width, reach_y)),
                0.,
                corners(Pixels::ZERO, Pixels::ZERO, r, r),
            ),
            Edge::Left => (
                Bounds::new(o, size(reach_x, s.height)),
                90.,
                corners(r, Pixels::ZERO, Pixels::ZERO, r),
            ),
            Edge::Right => (
                Bounds::new(point(o.x + s.width - reach_x, o.y), size(reach_x, s.height)),
                270.,
                corners(Pixels::ZERO, r, r, Pixels::ZERO),
            ),
        };
        window.paint_quad(
            fill(
                bounds,
                linear_gradient(
                    angle,
                    linear_color_stop(from, 0.),
                    linear_color_stop(to, 1.),
                ),
            )
            .corner_radii(corners),
        );
    }
}

fn corners(
    top_left: Pixels,
    top_right: Pixels,
    bottom_right: Pixels,
    bottom_left: Pixels,
) -> Corners<Pixels> {
    Corners {
        top_left,
        top_right,
        bottom_right,
        bottom_left,
    }
}
