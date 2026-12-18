//! Soft shadows at the edges of a scrolled viewport, hinting at the content
//! past them: one along the top once the content has scrolled down, one
//! along the bottom while more is below, and the same sideways.
//!
//! [`ScrollEdges`] reads the scroll area's handle as it paints, after the
//! area has laid out, and draws over the area's viewport wherever it sits in
//! the tree, as long as it paints after the area: as the area's last child,
//! or a later sibling. It takes no room and catches no pointer. A scroll
//! area whose view keeps no handle is wrapped in [`shaded`] instead, which
//! keeps one for as long as the area is drawn.
//!
//! A shadow stays on its edge of the viewport: only its opacity follows the
//! scroll, easing to nothing over its own depth as the content reaches that
//! edge. It also fades in over [`crate::tokens::motion::FADE`] as it
//! appears; it asks for frames only during that fade, and not at all with
//! reduced motion.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, ListState, Overflow, Pixels, Point, Position,
    ScrollHandle, Stateful, StatefulInteractiveElement, Style, Styled, UniformListScrollHandle,
    Window, fill, linear_color_stop, linear_gradient, point, px, size,
};

use crate::bounce::Bounce;
use crate::fade::{eased, reduced};
use crate::tokens::{color, motion, r};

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

impl Shown {
    fn update(
        previous: Option<Self>,
        showing: [bool; 4],
        fade_on_mount: bool,
        now: Instant,
    ) -> ([f32; 4], Self) {
        let start = if previous.is_none() && !fade_on_mount {
            now - motion::FADE
        } else {
            now
        };
        let mut state = previous.unwrap_or_default();
        let shown = std::array::from_fn(|i| {
            let since = &mut state.0[i];
            if !showing[i] {
                *since = None;
                return 0.;
            }
            eased(*since.get_or_insert(start), now)
        });
        (shown, state)
    }
}

/// Shadows over the edges of `scrolled`'s viewport; see the module. Add it
/// after the scroll area. Every edge is shaded by default.
pub fn scroll_edges(scrolled: impl Into<Scrolled>) -> ScrollEdges {
    ScrollEdges {
        scrolled: scrolled.into(),
        id: "scroll-edges".into(),
        edges: [true; 4],
        radius: Pixels::ZERO,
        bounce: None,
        fade_on_mount: true,
    }
}

pub struct ScrollEdges {
    scrolled: Scrolled,
    id: ElementId,
    edges: [bool; 4],
    radius: Pixels,
    bounce: Option<Rc<RefCell<Bounce>>>,
    fade_on_mount: bool,
}

/// What an edge is painted with: a shadow, or the surface's own colour,
/// which fades the content out at the edge rather than darkening it.
#[derive(Clone, Copy)]
enum Ink {
    Shadow,
    Fade(Hsla),
}

impl ScrollEdges {
    /// Names these edges. Edges under one id'd ancestor must have distinct
    /// ids, or they share their fade state.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Paints the initial scroll position at rest. Edges revealed by
    /// subsequent scrolling still fade in.
    pub fn skip_initial_fade(mut self) -> Self {
        self.fade_on_mount = false;
        self
    }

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

    /// Shades only the left and right edges, for an area that scrolls only
    /// sideways.
    pub fn horizontal(mut self) -> Self {
        self.edges = [false, false, true, true];
        self
    }

    /// Rounds the shadows' outer corners by `radius`, for a viewport inside
    /// rounded corners.
    pub fn rounded(mut self, radius: Pixels) -> Self {
        self.radius = radius;
        self
    }

    /// Keeps the shadows of a list wrapped in a [`crate::bounce::ListBounce`]
    /// driven by `bounce` where the list sits, when its rubber band draws
    /// the list, and so the viewport the list reports, past an end.
    pub fn bounced(mut self, bounce: &Rc<RefCell<Bounce>>) -> Self {
        self.bounce = Some(bounce.clone());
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
        Some(self.id.clone())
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
        paint(self, Ink::Shadow, id, window);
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
        let mut edges = scroll_edges(&*handle).rounded(self.radius);
        edges.edges = self.edges;
        paint(&edges, self.ink, id, window);
    }
}

/// Paints the shadows over the viewport, keeping when each appeared under `id`.
fn paint(area: &ScrollEdges, ink: Ink, id: Option<&GlobalElementId>, window: &mut Window) {
    let (reported, scrolled, max) = area.scrolled.read();
    let viewport = area
        .bounce
        .as_ref()
        .map_or(reported, |b| b.borrow().bounds());
    let depth = r(DEPTH).to_pixels(window.rem_size());
    let shadows = shadows(viewport, scrolled, max, area.edges, depth, area.radius);
    let showing = shadows.map(|s| s.is_some());
    let now = Instant::now();
    let shown: [f32; 4] = match id {
        Some(id) if !reduced() => window.with_element_state(id, |state, _| {
            Shown::update(state, showing, area.fade_on_mount, now)
        }),
        _ => showing.map(|on| if on { 1. } else { 0. }),
    };
    if showing.into_iter().zip(shown).any(|(on, s)| on && s < 1.) {
        window.request_animation_frame();
    }

    let ink = match ink {
        Ink::Shadow => color::scroll_edge(),
        Ink::Fade(background) => background.into(),
    };
    for (shadow, shown) in shadows.into_iter().zip(shown) {
        let Some(shadow) = shadow else { continue };
        let from = color::alpha(ink, ink.a * shadow.opacity * shown);
        let to = color::alpha(ink, 0.);
        window.paint_quad(
            fill(
                shadow.bounds,
                linear_gradient(
                    shadow.angle,
                    linear_color_stop(from, 0.),
                    linear_color_stop(to, 1.),
                ),
            )
            .corner_radii(shadow.corners),
        );
    }
}

/// One edge's shadow.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shadow {
    bounds: Bounds<Pixels>,
    /// Points from the edge into the viewport; 0° is up, clockwise.
    angle: f32,
    corners: Corners<Pixels>,
    /// How much of the shadow's full strength the scroll calls for.
    opacity: f32,
}

/// The shadows of `edges`, in [`EDGES`] order, over `viewport` scrolled
/// `scrolled` of `max`, even past either end. A shadow sits on its edge of
/// the viewport whatever the scroll; it has none left once less than
/// [`SLACK`] of the content is past that edge.
fn shadows(
    viewport: Bounds<Pixels>,
    scrolled: Point<Pixels>,
    max: Point<Pixels>,
    edges: [bool; 4],
    depth: Pixels,
    radius: Pixels,
) -> [Option<Shadow>; 4] {
    if viewport.size.width <= Pixels::ZERO || viewport.size.height <= Pixels::ZERO {
        return [None; 4];
    }
    let o = viewport.origin;
    let s = viewport.size;
    let reach_y = depth.min(s.height / 2.);
    let reach_x = depth.min(s.width / 2.);
    let r = radius;
    let zero = Pixels::ZERO;
    std::array::from_fn(|i| {
        let edge = EDGES[i];
        let (past, reach) = match edge {
            Edge::Top => (scrolled.y, reach_y),
            Edge::Bottom => (max.y - scrolled.y, reach_y),
            Edge::Left => (scrolled.x, reach_x),
            Edge::Right => (max.x - scrolled.x, reach_x),
        };
        if !edges[i] || past <= SLACK {
            return None;
        }
        let opacity = ((past - SLACK) / (reach - SLACK).max(SLACK)).min(1.);
        let (bounds, angle, corners) = match edge {
            Edge::Top => (
                Bounds::new(o, size(s.width, reach_y)),
                180.,
                corners(r, r, zero, zero),
            ),
            Edge::Bottom => (
                Bounds::new(point(o.x, o.y + s.height - reach_y), size(s.width, reach_y)),
                0.,
                corners(zero, zero, r, r),
            ),
            Edge::Left => (
                Bounds::new(o, size(reach_x, s.height)),
                90.,
                corners(r, zero, zero, r),
            ),
            Edge::Right => (
                Bounds::new(point(o.x + s.width - reach_x, o.y), size(reach_x, s.height)),
                270.,
                corners(zero, r, r, zero),
            ),
        };
        Some(Shadow {
            bounds,
            angle,
            corners,
            opacity,
        })
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(100.)), size(px(200.), px(300.)))
    }

    fn vertical(y: f32) -> [Option<Shadow>; 4] {
        shadows(
            viewport(),
            point(px(0.), px(y)),
            point(px(0.), px(500.)),
            [true, true, false, false],
            px(12.),
            px(0.),
        )
    }

    #[test]
    fn an_explicit_id_tells_siblings_apart() {
        let handle = ScrollHandle::new();
        let id = |e: ScrollEdges| Element::id(&e);
        assert_eq!(id(scroll_edges(&handle)), Some("scroll-edges".into()));
        assert_ne!(
            id(scroll_edges(&handle).id("a-edges")),
            id(scroll_edges(&handle).id("b-edges"))
        );
    }

    #[test]
    fn remounted_transcripts_start_at_rest_and_scroll_reveals_still_fade() {
        let now = Instant::now();
        let frame = |previous, y, at| {
            let top = vertical(y)[0];
            let (shown, state) =
                Shown::update(previous, [top.is_some(), false, false, false], false, at);
            (shown[0] * top.map_or(0., |s| s.opacity), Some(state))
        };
        for y in [500., 0., 500., 500., 0., 6.] {
            let expected = vertical(y)[0].map_or(0., |s| s.opacity);
            let (first, state) = frame(None, y, now);
            assert_eq!(first, expected);
            assert_eq!(frame(state, y, now + motion::FADE / 2).0, expected);
        }
        let (_, state) = frame(None, 500., now);
        let (top, state) = frame(state, 0., now);
        assert_eq!(top, 0.);
        let (start, state) = frame(state, 30., now);
        assert_eq!(start, 0.);
        let (mid, state) = frame(state, 30., now + motion::FADE / 2);
        assert!(mid > 0. && mid < 1.);
        assert_eq!(frame(state, 30., now + motion::FADE).0, 1.);
        assert_eq!(Shown::update(None, [true; 4], true, now).0, [0.; 4]);
    }

    /// Scrolled past either end, as a list reports while its rubber band
    /// stretches it, the far edge keeps its shadow in place at full
    /// strength and the near one has none.
    #[test]
    fn past_an_end_the_far_shadow_stays_on_its_edge() {
        let [top, bottom, ..] = vertical(508.);
        let top = top.expect("a top shadow");
        assert_eq!(
            top.bounds,
            Bounds::new(viewport().origin, size(px(200.), px(12.)))
        );
        assert_eq!(top.opacity, 1.);
        assert_eq!(bottom, None);

        let [top, bottom, ..] = vertical(-30.);
        assert_eq!(top, None);
        let bottom = bottom.expect("a bottom shadow");
        assert_eq!(
            bottom.bounds,
            Bounds::new(point(px(10.), px(388.)), size(px(200.), px(12.)))
        );
        assert_eq!(bottom.opacity, 1.);
    }

    /// Nearing an end, a shadow keeps its place and fades, gone exactly at
    /// the end.
    #[test]
    fn a_shadow_fades_in_place_toward_its_end() {
        let mut last = 0.;
        for y in [500., 499.6, 499., 496., 492., 488.5, 400.] {
            let bottom = vertical(y)[1];
            let opacity = bottom.map_or(0., |b| b.opacity);
            assert!(opacity >= last, "{y}: {opacity} after {last}");
            if let Some(bottom) = bottom {
                assert_eq!(bottom.bounds.origin.y, px(388.), "{y}");
            }
            last = opacity;
        }
        assert_eq!(vertical(500.)[1], None);
        assert_eq!(vertical(499.6)[1], None);
        assert_eq!(last, 1.);
    }
}
