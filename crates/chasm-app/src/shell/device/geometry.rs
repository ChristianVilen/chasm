//! Where the device's screen lies in the pane, and what a place in the pane
//! is on the device.

use chasm_device_protocol::{Edge, Orientation, Point as DevicePoint, Screen};
use gpui::{Bounds, Pixels, Point, Size, point, px, size};

/// The device's frame around its screen, in pixels.
pub(super) const BEZEL: Pixels = px(9.);
/// The rounding of the screen's corners, in the device's points: enough to
/// read as a device, and less than what the corners of any screen hold.
const CORNER: f32 = 16.;
/// How near an edge of the screen a press starts from beyond it, in the
/// device's points. The bottom has the bar that goes home, where nothing
/// else is to be hit.
const EDGE: f32 = 5.;
const BOTTOM_EDGE: f32 = 14.;

/// The size of a screen as the interface is turned, in the device's points,
/// and its pixels per point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shape {
    pub width: f32,
    pub height: f32,
    pub density: f32,
}

impl Shape {
    /// What is drawn before any device has said what it is.
    pub const PHONE: Self = Self {
        width: 402.,
        height: 874.,
        density: 3.,
    };

    pub fn of(screen: &Screen) -> Option<Self> {
        let usable = |v: f32| v.is_finite() && v > 0.;
        if !usable(screen.width) || !usable(screen.height) {
            return None;
        }
        let (width, height) = match is_landscape(screen.orientation) {
            true => (screen.height, screen.width),
            false => (screen.width, screen.height),
        };
        Some(Self {
            width,
            height,
            density: if usable(screen.scale) {
                screen.scale
            } else {
                1.
            },
        })
    }

    /// This shape turned as a picture of `width` by `height` is: while a
    /// device turns, its state and its picture change at different times.
    pub fn turned_as(self, width: u32, height: u32) -> Self {
        let turn = (width > height) != (self.width > self.height) && width != height;
        match turn {
            true => Self {
                width: self.height,
                height: self.width,
                ..self
            },
            false => self,
        }
    }

    pub fn short(self) -> f32 {
        self.width.min(self.height)
    }

    pub fn center(self) -> DevicePoint {
        DevicePoint::new(self.width / 2., self.height / 2.)
    }

    /// `at` moved onto the screen, at least `inset` from its edges.
    pub fn clamp(self, at: DevicePoint, inset: f32) -> DevicePoint {
        let along = |v: f32, length: f32| {
            let inset = inset.min(length / 2.);
            v.clamp(inset, length - inset)
        };
        DevicePoint::new(along(at.x, self.width), along(at.y, self.height))
    }

    /// The edge a press at `at` starts from, if it is at one or beyond.
    pub fn edge(self, at: DevicePoint) -> Option<Edge> {
        [
            (Edge::Bottom, self.height - at.y, BOTTOM_EDGE),
            (Edge::Top, at.y, EDGE),
            (Edge::Left, at.x, EDGE),
            (Edge::Right, self.width - at.x, EDGE),
        ]
        .into_iter()
        .filter(|&(_, from, zone)| from <= zone)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(edge, ..)| edge)
    }
}

pub(super) fn is_landscape(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::LandscapeLeft | Orientation::LandscapeRight
    )
}

/// A device's screen laid out in the pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placed {
    pub screen: Bounds<Pixels>,
    pub shape: Shape,
    /// Pixels of the window per point of the device.
    pub scale: f32,
}

impl Placed {
    /// `shape` centred in `room` as large as it fits with its frame, but no
    /// larger than its own pixels are on a display with `backing` pixels
    /// per point. `None` where there is no room for it.
    pub fn new(shape: Shape, room: Bounds<Pixels>, backing: f32) -> Option<Self> {
        let free = room.size.map(|side| f32::from(side - BEZEL * 2.));
        let scale = (free.width / shape.width)
            .min(free.height / shape.height)
            .min(shape.density / backing.max(1.));
        if scale <= 0. {
            return None;
        }
        // On whole pixels, so the picture isn't smeared across two.
        let snap = |v: f32| px((v * backing).round() / backing);
        let size: Size<Pixels> = size(snap(shape.width * scale), snap(shape.height * scale));
        let origin = room.center() - point(size.width / 2., size.height / 2.);
        let origin = point(snap(origin.x.into()), snap(origin.y.into()));
        Some(Self {
            screen: Bounds::new(origin, size),
            shape,
            scale,
        })
    }

    /// The device with its frame.
    pub fn body(&self) -> Bounds<Pixels> {
        self.screen.dilate(BEZEL)
    }

    pub fn corner(&self) -> Pixels {
        px(CORNER * self.scale)
    }

    /// Where `at` in the window is on the device, which may be beyond its
    /// screen.
    pub fn to_device(self, at: Point<Pixels>) -> DevicePoint {
        let from = at - self.screen.origin;
        DevicePoint::new(
            f32::from(from.x) / self.scale,
            f32::from(from.y) / self.scale,
        )
    }

    pub fn to_window(self, at: DevicePoint) -> Point<Pixels> {
        self.screen.origin + point(px(at.x * self.scale), px(at.y * self.scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(20.)), size(px(width), px(height)))
    }

    #[test]
    fn a_device_fits_whole_and_centred_on_whole_pixels() {
        let pad = Shape {
            width: 1376.,
            height: 1032.,
            density: 2.,
        };
        for shape in [Shape::PHONE, Shape::PHONE.turned_as(3, 2), pad] {
            for (width, height) in [(220., 600.), (500., 700.), (1601., 333.)] {
                let room = room(width, height);
                let placed = Placed::new(shape, room, 2.).unwrap();
                let body = placed.body();
                assert_eq!(room.intersect(&body), body, "{shape:?} in {room:?}");
                let off = body.center() - room.center();
                assert!(f32::from(off.x).abs() <= 0.5 && f32::from(off.y).abs() <= 0.5);
                let ratio = placed.screen.size.width / placed.screen.size.height;
                assert!((ratio - shape.width / shape.height).abs() < 0.02);
                for v in [placed.screen.origin.x, placed.screen.size.height] {
                    assert_eq!(f32::from(v * 2.).fract(), 0.);
                }
            }
        }
        assert_eq!(Placed::new(Shape::PHONE, room(18., 400.), 2.), None);
    }

    #[test]
    fn a_device_is_never_drawn_larger_than_its_pixels() {
        let placed = Placed::new(Shape::PHONE, room(4000., 4000.), 2.).unwrap();
        assert_eq!(placed.scale, 1.5);
    }

    #[test]
    fn places_go_to_the_device_and_back() {
        let placed = Placed::new(Shape::PHONE, room(500., 700.), 2.).unwrap();
        let at = placed.to_device(placed.screen.center());
        assert!((at.x - 201.).abs() < 1. && (at.y - 437.).abs() < 1.);
        let back = placed.to_window(at) - placed.screen.center();
        assert!(f32::from(back.x).abs() < 0.01 && f32::from(back.y).abs() < 0.01);
    }

    #[test]
    fn presses_at_and_beyond_an_edge_start_from_it() {
        let edge = |x, y| Shape::PHONE.edge(DevicePoint::new(x, y));
        assert_eq!(edge(200., 400.), None);
        assert_eq!(edge(200., 865.), Some(Edge::Bottom));
        assert_eq!(edge(200., 880.), Some(Edge::Bottom));
        assert_eq!(edge(200., 3.), Some(Edge::Top));
        assert_eq!(edge(200., 9.), None);
        assert_eq!(edge(-4., 400.), Some(Edge::Left));
        assert_eq!(edge(399., 400.), Some(Edge::Right));
    }

    #[test]
    fn a_shape_follows_the_interface_and_its_picture() {
        let mut screen = Screen {
            width: 402.,
            height: 874.,
            scale: 3.,
            ..Screen::default()
        };
        assert_eq!(Shape::of(&screen), Some(Shape::PHONE));
        screen.orientation = Orientation::LandscapeLeft;
        let turned = Shape::of(&screen).unwrap();
        assert_eq!((turned.width, turned.height), (874., 402.));
        assert_eq!(turned.turned_as(1206, 2622), Shape::PHONE);
        assert_eq!(turned.turned_as(2622, 1206), turned);
        assert_eq!(Shape::of(&Screen::default()), None);
    }
}
