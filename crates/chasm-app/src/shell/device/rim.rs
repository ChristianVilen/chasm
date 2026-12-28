//! The edge of the device's screen in the window: what cuts the picture to the
//! shape the screen has, and the frame along it.

use std::sync::Arc;

use chasm_device_capture::{Orientation, Outline};
use gpui::{Bounds, PathBuilder, Pixels, Point, Rgba, SharedString, Window, point, px};

use super::geometry::{BEZEL, Placed, Shape};

/// The rounding of a screen whose shape isn't known, in the device's points:
/// enough to read as a device, and less than what the corners of any screen
/// hold.
const CORNER: f32 = 16.;

/// The screen a picture is of, and how the interface was turned on it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Seen {
    pub model: SharedString,
    pub screen: u32,
    /// `None` where only the picture's shape tells.
    pub orientation: Option<Orientation>,
}

impl Seen {
    /// The outline of the screen, drawn as `shape`.
    pub fn outline(&self, shape: Shape) -> Outline {
        self.outline_from(super::make::outline(&self.model, self.screen), shape)
    }

    /// The same of a screen whose outline with the device upright is `known`.
    fn outline_from(&self, known: Option<Arc<Outline>>, shape: Shape) -> Outline {
        let Some(outline) = known else {
            return Outline::rounded(shape.width, shape.height, CORNER);
        };
        let landscape = shape.width > shape.height;
        let orientation = (self.orientation)
            .filter(|o| o.is_landscape() == landscape)
            .unwrap_or(match landscape {
                true => Orientation::LandscapeLeft,
                false => Orientation::Portrait,
            });
        outline.turned(orientation)
    }
}

type Points = Vec<Point<Pixels>>;

/// The colours of the frame.
pub(super) struct Colors {
    /// What is behind the device.
    pub behind: Rgba,
    pub frame: Rgba,
    /// The line between the frame and the screen.
    pub inner: Rgba,
    /// The line around the frame, and how wide it is.
    pub outer: (Pixels, Rgba),
}

/// A screen's outline as it lies in the window.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rim {
    screen: Bounds<Pixels>,
    around: Points,
    /// Begins with the side along the edge of the screen.
    notch: Points,
}

impl Rim {
    pub fn new(placed: &Placed, outline: &Outline) -> Self {
        let screen = placed.screen;
        let place = |points: &[[f32; 2]]| {
            let at = |&[x, y]: &[f32; 2]| {
                screen.origin + point(screen.size.width * x, screen.size.height * y)
            };
            points.iter().map(at).collect()
        };
        Self {
            screen,
            around: place(outline.points()),
            notch: place(outline.notch()),
        }
    }

    /// The polygons of the shape, from the screen's own corner. The second,
    /// if there is one, is cut out of the first.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn on_screen(&self) -> impl Iterator<Item = Points> + '_ {
        [&self.around, &self.notch]
            .into_iter()
            .filter(|points| !points.is_empty())
            .map(|points| points.iter().map(|&at| at - self.screen.origin).collect())
    }

    /// Whether the screen is a rectangle.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn is_square(&self) -> bool {
        self.around.len() == 4 && self.notch.is_empty()
    }

    /// Covers the screen itself, with a line of `width` along its edge.
    pub fn cover(&self, over: Rgba, line: Rgba, width: Pixels, window: &mut Window) {
        paint(std::slice::from_ref(&self.around), over, window);
        let inside = beside(&self.around, -width);
        band(self.around.clone(), inside, line, window);
    }

    /// Covers what the screen doesn't have of a picture painted over its
    /// whole rectangle, and paints the frame around it.
    pub fn paint(&self, colors: Colors, window: &mut Window) {
        let screen = self.screen;
        let whole = vec![
            screen.origin,
            screen.top_right(),
            screen.bottom_right(),
            screen.bottom_left(),
        ];
        let along = |by: Pixels| beside(&self.around, by);
        // Its inner end is under the frame, as is what it has beyond the
        // rectangle.
        band(whole, along(BEZEL / 2.), colors.behind, window);
        band(self.around.clone(), along(BEZEL), colors.frame, window);
        band(self.around.clone(), along(px(1.)), colors.inner, window);
        if let [from, to, ..] = self.notch[..] {
            paint(std::slice::from_ref(&self.notch), colors.inner, window);
            // It opens into the frame.
            let mut inside = self.notch.clone();
            let out = normal(from, to).map_or(point(0., 0.), |n| n * f32::from(BEZEL / 2.));
            for at in &mut inside[..2] {
                *at += out.map(px);
            }
            paint(&[beside(&inside, px(-1.))], colors.frame, window);
        }
        let (line, color) = colors.outer;
        band(along(BEZEL - line), along(BEZEL), color, window);
    }
}

/// Fills what is in only one of two polygons.
fn band(one: Points, other: Points, color: Rgba, window: &mut Window) {
    paint(&[one, other], color, window);
}

fn paint(polygons: &[Points], color: Rgba, window: &mut Window) {
    let mut path = PathBuilder::fill();
    for points in polygons {
        path.add_polygon(points, true);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Which way is out of a clockwise polygon at its side from `a` to `b`.
fn normal(a: Point<Pixels>, b: Point<Pixels>) -> Option<Point<f32>> {
    let along = (b - a).map(f32::from);
    let length = along.x.hypot(along.y);
    (length > 1e-4).then(|| point(along.y / length, -along.x / length))
}

/// The polygon at a distance of `by` outside `points`, which go clockwise,
/// or inside them if it is negative. Where it is outside a corner it goes
/// round it.
fn beside(points: &[Point<Pixels>], by: Pixels) -> Points {
    /// The most that a side of what goes round a corner turns.
    const TURN: f32 = 0.15;
    let by = f32::from(by);
    let mut sides: Vec<(Point<Pixels>, Point<f32>)> = Vec::new();
    for (i, &from) in points.iter().enumerate() {
        if let Some(normal) = normal(from, points[(i + 1) % points.len()]) {
            sides.push((from, normal));
        }
    }
    let mut beside = Vec::new();
    for (i, &(at, after)) in sides.iter().enumerate() {
        let before = sides[(i + sides.len() - 1) % sides.len()].1;
        let cross = before.x * after.y - before.y * after.x;
        let dot = before.x * after.x + before.y * after.y;
        let angle = cross.atan2(dot);
        if angle * by > 0. {
            let steps = (angle.abs() / TURN).ceil().max(1.);
            for step in 0..=steps as usize {
                let (sin, cos) = (angle * step as f32 / steps).sin_cos();
                let way = point(
                    before.x * cos - before.y * sin,
                    before.x * sin + before.y * cos,
                );
                beside.push(at + (way * by).map(px));
            }
        } else {
            // Where the two sides meet once they are moved.
            let way = point(before.x + after.x, before.y + after.y);
            beside.push(at + (way * (by / (1. + dot).max(0.2))).map(px));
        }
    }
    beside
}
