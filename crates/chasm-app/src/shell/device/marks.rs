//! How what is done on the device is drawn over its picture. The window and
//! the picture's own layer draw the same.

use gpui::{BorderStyle, Bounds, PathBuilder, Pixels, Point, Rgba, Window, point, px, quad, size};

use super::follow::Shape;
use super::geometry::Placed;
use crate::style;

/// Across a finger's mark, and the mark of where an agent is between touches.
const FINGER: Pixels = px(26.);
const REST: Pixels = px(16.);
/// The ring that a long press fills in place of a finger's mark, wide enough
/// to be seen round a fingertip and to leave what is under it readable:
/// across it, and its line.
const HELD: (f32, f32) = (36., 3.);
/// Half the width of a trail, where it begins and at the finger.
const TRAIL: (f32, f32) = (0.5, 2.);
/// The corners of an outline, and its distance from what it is around.
const CORNER: Pixels = px(9.);
const AROUND: Pixels = px(3.);

/// Something to draw, in the window's pixels.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Mark {
    Ring {
        bounds: Bounds<Pixels>,
        corner: Pixels,
        line: Pixels,
        fill: Rgba,
        color: Rgba,
    },
    Filled {
        points: Vec<Point<Pixels>>,
        color: Rgba,
    },
}

/// What to draw of `shapes`. Each is an accent with a light edge, readable on
/// dark and light screens.
pub(super) fn drawn(shapes: &[Shape], placed: Placed) -> Vec<Mark> {
    let accent = |alpha: f32| style::alpha(style::accent(), alpha);
    let light = |alpha: f32| style::alpha(style::on_accent(), alpha);
    let mut marks = Vec::new();
    for shape in shapes {
        match shape {
            Shape::Outline { frame, strength } => {
                let corner = |x, y| placed.to_window(chasm_device_protocol::Point::new(x, y));
                let bounds = Bounds::from_corners(
                    corner(frame.x, frame.y),
                    corner(frame.x + frame.width, frame.y + frame.height),
                );
                // One that is as wide as the screen has its sides in sight.
                let inside = placed.screen.dilate(-AROUND);
                let bounds = bounds.dilate(AROUND).intersect(&inside);
                if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    continue;
                }
                let ring = |by, line, fill, color| Mark::Ring {
                    bounds: bounds.dilate(by),
                    corner: CORNER + by,
                    line,
                    fill,
                    color,
                };
                marks.push(ring(px(1.), px(1.), accent(0.), light(0.7 * strength)));
                let line = accent(0.95 * strength);
                marks.push(ring(px(0.), px(2.), accent(0.06 * strength), line));
            }
            Shape::Finger { at, strength, held } => {
                let at = placed.to_window(*at);
                let Some(held) = held else {
                    marks.extend(finger(at, 1., *strength));
                    continue;
                };
                let (across, line) = HELD;
                let ring = |wider: f32, part, color| Mark::Filled {
                    points: arc(at, across / 2. + wider, line + 2. * wider, part),
                    color,
                };
                marks.push(ring(1., 1., light(0.35 * strength)));
                marks.push(ring(0., 1., accent(0.35 * strength)));
                marks.push(ring(0., *held, accent(*strength)));
            }
            Shape::Trail { path, strength } => {
                let path: Vec<_> = path.iter().map(|at| placed.to_window(*at)).collect();
                let trail = |wider, color| Mark::Filled {
                    points: tapered(&path, wider),
                    color,
                };
                marks.push(trail(0.75, light(0.35 * strength)));
                marks.push(trail(0., accent(0.7 * strength)));
            }
            Shape::Rest { at, finger: is } => {
                marks.extend(finger(placed.to_window(*at), *is, 1.));
            }
        }
    }
    marks
}

/// The mark of a finger, or of where one was the less it `is` one.
fn finger(at: Point<Pixels>, is: f32, strength: f32) -> [Mark; 2] {
    let accent = |alpha: f32| style::alpha(style::accent(), alpha * strength);
    let across = REST + (FINGER - REST) * is;
    let edge = style::alpha(style::on_accent(), 0.5 * strength);
    let line = px(1.5 + 0.5 * is);
    [
        circle(at, across + px(2.), px(1.), accent(0.), edge),
        circle(at, across, line, accent(0.1), accent(0.75 + 0.2 * is)),
    ]
}

fn circle(at: Point<Pixels>, across: Pixels, line: Pixels, fill: Rgba, color: Rgba) -> Mark {
    let half = across / 2.;
    Mark::Ring {
        bounds: Bounds::new(at - point(half, half), size(across, across)),
        corner: half,
        line,
        fill,
        color,
    }
}

/// `part` of a ring, clockwise from its top.
fn arc(at: Point<Pixels>, radius: f32, line: f32, part: f32) -> Vec<Point<Pixels>> {
    const STEPS: f32 = 48.;
    let steps = (STEPS * part).ceil().max(1.) as usize;
    let on = |radius: f32, n: usize| {
        let angle = std::f32::consts::TAU * part * n as f32 / steps as f32;
        at + point(px(radius * angle.sin()), px(-radius * angle.cos()))
    };
    let outer = (0..=steps).map(|n| on(radius, n));
    let inner = (0..=steps).rev().map(|n| on(radius - line, n));
    outer.chain(inner).collect()
}

/// The way `path` as an area that gets wider towards its end, which tells
/// where it went without moving.
fn tapered(path: &[Point<Pixels>], wider: f32) -> Vec<Point<Pixels>> {
    let mut path = path.to_vec();
    path.dedup();
    let length = |a: Point<Pixels>, b: Point<Pixels>| {
        let along = (b - a).map(f32::from);
        along.x.hypot(along.y)
    };
    let whole: f32 = path.windows(2).map(|p| length(p[0], p[1])).sum();
    let mut gone = 0.;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for (n, &at) in path.iter().enumerate() {
        let before = path[n.saturating_sub(1)];
        let after = path[(n + 1).min(path.len() - 1)];
        gone += length(before, at);
        let (from, to) = TRAIL;
        let half = from + (to - from) * gone / whole.max(1.) + wider;
        let along = (after - before).map(f32::from);
        let by = half / along.x.hypot(along.y).max(0.01);
        let out = point(px(along.y * by), px(-along.x * by));
        left.push(at + out);
        right.push(at - out);
    }
    left.extend(right.into_iter().rev());
    left
}

pub(super) fn paint(marks: &[Mark], window: &mut Window) {
    for mark in marks {
        match mark {
            Mark::Ring {
                bounds,
                corner,
                line,
                fill,
                color,
            } => window.paint_quad(quad(
                *bounds,
                *corner,
                *fill,
                *line,
                *color,
                BorderStyle::Solid,
            )),
            Mark::Filled { points, color } => {
                let mut path = PathBuilder::fill();
                path.add_polygon(points, true);
                if let Ok(path) = path.build() {
                    window.paint_path(path, *color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trail_is_widest_where_the_finger_is() {
        let path: Vec<_> = (0..5).map(|n| point(px(50.), px(n as f32 * 40.))).collect();
        let area = tapered(&path, 0.);
        assert_eq!(area.len(), 10);
        let across = |n: usize| f32::from((area[n].x - area[9 - n].x).abs());
        let widths: Vec<_> = (0..5).map(across).collect();
        assert!(widths.is_sorted(), "{widths:?}");
        assert!((widths[0] - 1.).abs() < 0.1 && (widths[4] - 4.).abs() < 0.1);
    }

    #[test]
    fn a_long_press_fills_its_ring_from_the_top() {
        let at = point(px(100.), px(100.));
        let quarter = arc(at, 20., 4., 0.25);
        let right = quarter.iter().map(|p| f32::from(p.x)).fold(0., f32::max);
        assert!((right - 120.).abs() < 0.1);
        assert!(quarter.iter().all(|p| p.x >= px(99.9) && p.y <= px(100.1)));
    }
}
