//! Where GPUI's floating layers are, for a native child view over the
//! window's content to keep clear of them: a tooltip, menu, popover,
//! card, toast or sheet GPUI draws over that view's area would otherwise
//! be drawn under it.
//!
//! Each floating layer has a mark filling it ([`Floats::floats`], or
//! [`mark`] for a square one), which notes its bounds, corners and shadow
//! as the frame lays out. The host calls [`begin_frame`] before the window's root
//! renders; a native view asks [`holes`] for the layers over it once every
//! layer of the frame is placed, as in its own paint. The view hides the
//! part of a layer's shadow that falls on it, so it draws that itself.
//!
//! A mark in a view drawn from GPUI's cache isn't laid out again, so a
//! view cached by [`cached`] renders afresh while the last frame had a
//! layer over a native view.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{
    AbsoluteLength, AnyElement, AnyView, App, Bounds, BoxShadow, Pixels, StyleRefinement, Window,
    WindowId, canvas, prelude::*,
};

/// A floating layer over a native view: its bounds, relative to the
/// view's origin, how round its corners are, and its shadows. One beside
/// the view is over it too if its shadow is.
#[derive(Clone, Debug, PartialEq)]
pub struct Hole {
    pub bounds: Bounds<Pixels>,
    pub radius: Pixels,
    pub shadows: Vec<BoxShadow>,
}

impl Hole {
    /// What each of its shadows is cast by, before it blurs: its bounds,
    /// moved and spread.
    pub fn casts(&self) -> impl Iterator<Item = (Bounds<Pixels>, &BoxShadow)> {
        self.shadows.iter().filter(|s| !s.inset).map(|s| {
            let cast = Bounds::new(self.bounds.origin + s.offset, self.bounds.size);
            (cast.dilate(s.spread_radius), s)
        })
    }

    /// Whether the layer or a shadow of it falls on `view`.
    fn reaches(&self, view: &Bounds<Pixels>) -> bool {
        self.bounds.intersects(view)
            || self
                .casts()
                // GPUI draws a blur out to three times its radius.
                .any(|(cast, s)| cast.dilate(s.blur_radius * 3.).intersects(view))
    }
}

#[derive(Default)]
struct Frame {
    /// The layers laid out so far this frame, in window coordinates.
    marks: Vec<Hole>,
    /// Whether the last frame had a layer over a native view.
    overlapped: bool,
    /// Whether this frame has, so far.
    overlapping: bool,
}

thread_local! {
    static FRAMES: RefCell<HashMap<WindowId, Frame>> = RefCell::new(HashMap::new());
}

fn with_frame<R>(window: &Window, f: impl FnOnce(&mut Frame) -> R) -> R {
    let id = window.window_handle().window_id();
    FRAMES.with_borrow_mut(|frames| f(frames.entry(id).or_default()))
}

/// Starts the window's frame: the last frame's layers are forgotten.
pub fn begin_frame(window: &Window) {
    with_frame(window, |frame| {
        frame.marks.clear();
        frame.overlapped = std::mem::take(&mut frame.overlapping);
    });
}

/// Notes a floating layer at `bounds` with corners `radius` round and
/// these shadows, unless its clip hides it.
pub fn note(bounds: Bounds<Pixels>, radius: Pixels, shadows: Vec<BoxShadow>, window: &Window) {
    if window.content_mask().bounds.intersects(&bounds) {
        let hole = Hole {
            bounds,
            radius,
            shadows,
        };
        record(hole, window);
    }
}

fn record(hole: Hole, window: &Window) {
    if hole.bounds.size.width > Pixels::ZERO && hole.bounds.size.height > Pixels::ZERO {
        with_frame(window, |frame| frame.marks.push(hole));
    }
}

/// Marks its parent as a square floating layer. It fills the parent,
/// which needn't be positioned.
pub fn mark() -> impl IntoElement {
    shaped_mark(None, None, Vec::new())
}

fn shaped_mark(
    radius: Option<AbsoluteLength>,
    border: Option<AbsoluteLength>,
    shadows: Vec<BoxShadow>,
) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let pixels = |l: Option<AbsoluteLength>| {
                l.map_or(Pixels::ZERO, |l| l.to_pixels(window.rem_size()))
            };
            // An absolute child fills its parent up to the border.
            note(
                bounds.dilate(pixels(border)),
                pixels(radius),
                shadows,
                window,
            )
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub trait Floats: Styled + ParentElement + Sized {
    /// Marks this element as a floating layer, with its corners, border
    /// and shadows so far: call it after `rounded`, `border_1` and
    /// `shadow`.
    fn floats(mut self) -> Self {
        let corners = &self.style().corner_radii;
        let radius = [
            corners.top_left,
            corners.top_right,
            corners.bottom_right,
            corners.bottom_left,
        ]
        .into_iter()
        .flatten()
        .next();
        let shadows = self.style().box_shadow.clone().unwrap_or_default();
        let border = self.style().border_widths.top;
        self.child(shaped_mark(radius, border, shadows))
    }
}

impl<E: Styled + ParentElement> Floats for E {}

/// The frame's floating layers that are over `view`, a native view's
/// bounds, or cast a shadow on it, relative to its origin. Asked once every layer is placed: in a paint,
/// not a prepaint.
pub fn holes(view: Bounds<Pixels>, window: &Window) -> Vec<Hole> {
    with_frame(window, |frame| {
        let holes = holes_in(view, &frame.marks);
        frame.overlapping |= !holes.is_empty();
        holes
    })
}

/// The marks over `view`, each kept whole: the view clips them, and a
/// clipped one keeps its corners where they are.
fn holes_in(view: Bounds<Pixels>, marks: &[Hole]) -> Vec<Hole> {
    let mut holes: Vec<Hole> = Vec::new();
    for m in marks.iter().filter(|m| m.reaches(&view)) {
        let hole = Hole {
            bounds: Bounds::new(m.bounds.origin - view.origin, m.bounds.size),
            ..m.clone()
        };
        // A layer may be marked twice, as a tooltip and its frame are.
        if !holes.contains(&hole) {
            holes.push(hole);
        }
    }
    holes
}

/// `view`, drawn from GPUI's cache while nothing floats over a native
/// view: while something does, its marks must be laid out every frame,
/// so it renders afresh, still sized by `style`.
pub fn cached(
    view: impl Into<AnyView>,
    style: StyleRefinement,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let view = view.into();
    if with_frame(window, |frame| frame.overlapped) {
        // Mid-frame, this only marks it to render: it asks for no frame.
        cx.notify(view.entity_id());
    }
    view.cached(style).into_any_element()
}

/// Whether a view may be drawn from GPUI's cache this frame, for a view
/// cached on terms of its own: see [`cached`].
pub fn may_cache(window: &Window) -> bool {
    !with_frame(window, |frame| frame.overlapped)
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn hole(bounds: Bounds<Pixels>, radius: f32) -> Hole {
        Hole {
            bounds,
            radius: px(radius),
            shadows: Vec::new(),
        }
    }

    #[test]
    fn a_layer_beside_the_view_is_told_while_its_shadow_falls_on_it() {
        let view = rect(400., 40., 600., 500.);
        let mut card = hole(rect(60., 100., 330., 200.), 8.);
        // 10 px away: 16 px down, spread by 2 px and blurred out to 9.
        card.shadows = vec![crate::shadow(gpui::black(), 16., 3., 2.)];
        let told = holes_in(view, std::slice::from_ref(&card));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].bounds, rect(-340., 60., 330., 200.));
        let casts: Vec<_> = told[0].casts().map(|(cast, _)| cast).collect();
        assert_eq!(casts, vec![rect(-342., 74., 334., 204.)]);

        card.bounds.origin.x -= px(2.);
        assert!(holes_in(view, &[card]).is_empty());
    }

    #[test]
    fn a_layer_over_the_view_cuts_a_hole_of_its_own_shape() {
        let view = rect(400., 40., 600., 500.);
        // A tooltip rising out of the status bar over the page's corner:
        // the view clips it, and its corners stay where they are.
        let tip = hole(rect(900., 500., 200., 60.), 8.);
        assert_eq!(
            holes_in(view, &[tip]),
            vec![hole(rect(500., 460., 200., 60.), 8.)]
        );
    }

    #[test]
    fn layers_beside_the_view_or_only_touching_it_cut_none() {
        let view = rect(400., 40., 600., 500.);
        let beside = hole(rect(100., 100., 200., 200.), 0.);
        let touching = hole(rect(200., 100., 200., 200.), 0.);
        assert!(holes_in(view, &[beside, touching]).is_empty());
    }

    #[test]
    fn a_layer_marked_twice_cuts_one_hole() {
        let view = rect(0., 0., 100., 100.);
        let tip = hole(rect(10., 10., 20., 20.), 6.);
        assert_eq!(holes_in(view, &[tip.clone(), tip.clone()]), vec![tip]);
    }

    #[gpui::test]
    fn marks_found_over_a_view_keep_the_next_frame_from_the_cache(cx: &mut gpui::TestAppContext) {
        let window = cx.add_empty_window();
        window.update(|window, _| {
            begin_frame(window);
            record(hole(rect(10., 10., 20., 20.), 0.), window);
            assert!(may_cache(window), "nothing overlapped the last frame");
            assert_eq!(holes(rect(0., 0., 100., 100.), window).len(), 1);
            begin_frame(window);
            assert!(
                !may_cache(window),
                "the last frame had a layer over the view"
            );
            assert!(holes(rect(0., 0., 100., 100.), window).is_empty());
            begin_frame(window);
            assert!(may_cache(window), "the layer is gone");
        });
    }
}
