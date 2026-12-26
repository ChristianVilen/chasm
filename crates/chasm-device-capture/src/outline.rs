//! The shape of a screen: what of its rectangle can be seen.

use crate::geometry::Orientation;

/// Where a mask's coverage is taken for whole or for none.
const FULL: f32 = 254.5 / 255.;
/// How far a straight line may be from the curve it stands for, in the
/// mask's pixels.
const SLACK: f32 = 0.05;

/// A screen's shape: a convex polygon, and what a notch takes of it. Their
/// points go from 0 to 1 over the screen's width and height, from the top
/// left, and around clockwise as they are seen.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    points: Vec<[f32; 2]>,
    notch: Vec<[f32; 2]>,
}

/// How much of each pixel a mask lets through, in rows from the top.
pub(crate) struct Coverage<'a> {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub alpha: &'a [u8],
}

impl Coverage<'_> {
    fn at(&self, x: usize, y: usize) -> f32 {
        f32::from(self.alpha[y * self.stride + x]) / 255.
    }
}

impl Outline {
    /// All of the screen.
    pub fn square() -> Self {
        Self {
            points: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            notch: Vec::new(),
        }
    }

    /// A screen of `width` by `height` with corners of `radius`.
    pub fn rounded(width: f32, height: f32, radius: f32) -> Self {
        const STEPS: usize = 16;
        let radius = radius.min(width / 2.).min(height / 2.);
        let corners = [
            (width - radius, radius),
            (width - radius, height - radius),
            (radius, height - radius),
            (radius, radius),
        ];
        let points = corners.iter().enumerate().flat_map(|(corner, &(x, y))| {
            (0..=STEPS).map(move |step| {
                let quarter = corner as f32 - 1. + step as f32 / STEPS as f32;
                let (sin, cos) = (quarter * std::f32::consts::FRAC_PI_2).sin_cos();
                [(x + radius * cos) / width, (y + radius * sin) / height]
            })
        });
        Self {
            points: points.collect(),
            notch: Vec::new(),
        }
    }

    /// The shape a mask lets through, and never more than that. What a row or
    /// a column of pixels is lacking at an end is, for a convex shape, no less
    /// than what its middle line lacks: so the points found lie in the shape,
    /// and the lines between them too. A notch is in the middle of the top,
    /// and is taken a pixel wider than it is.
    pub(crate) fn trace(mask: &Coverage) -> Option<Self> {
        let (width, height) = (mask.width, mask.height);
        if width < 2 || height < 2 {
            return None;
        }
        let mut found = Vec::new();
        // What is lacking from an end to the middle; none if that's all.
        let lacking = |half: usize, at: &dyn Fn(usize) -> f32| {
            let mut sum = 0.;
            for i in 0..half {
                let covered = at(i);
                if covered >= FULL {
                    return Some(sum);
                }
                sum += 1. - covered;
            }
            None
        };
        let (right, lower) = ((width - 1), (height - 1));
        for y in 0..height {
            let middle = y as f32 + 0.5;
            if let Some(from) = lacking(width / 2, &|i| mask.at(i, y)) {
                found.push([from, middle]);
            }
            if let Some(from) = lacking(width / 2, &|i| mask.at(right - i, y)) {
                found.push([width as f32 - from, middle]);
            }
        }
        for x in 0..width {
            let middle = x as f32 + 0.5;
            if let Some(from) = lacking(height / 2, &|i| mask.at(x, i)) {
                found.push([middle, from]);
            }
            if let Some(from) = lacking(height / 2, &|i| mask.at(x, lower - i)) {
                found.push([middle, height as f32 - from]);
            }
        }
        for (x, y) in [(0, 0), (right, 0), (0, lower), (right, lower)] {
            if mask.at(x, y) >= FULL {
                let end = |v: usize| if v == 0 { 0. } else { v as f32 + 1. };
                found.push([end(x), end(y)]);
            }
        }
        let points = thinned(hull(found));
        let depth = |x: usize| lacking(height / 2, &|i| mask.at(x, i)).unwrap_or(0.);
        let notch = thinned(notch(width, depth));
        let part = |points: Vec<[f32; 2]>| {
            let points = points.into_iter();
            let points = points.map(|[x, y]| [x / width as f32, y / height as f32]);
            points.collect()
        };
        (points.len() >= 4).then(|| Self {
            points: part(points),
            notch: part(notch),
        })
    }

    /// The polygon without regard to the notch.
    pub fn points(&self) -> &[[f32; 2]] {
        &self.points
    }

    /// What is cut out of it; empty for most screens.
    pub fn notch(&self) -> &[[f32; 2]] {
        &self.notch
    }

    /// The shape of the upright picture of an interface turned so: turned as
    /// the pictures are, in `convert.metal`.
    pub fn turned(&self, orientation: Orientation) -> Self {
        let turn = |[x, y]: [f32; 2]| match orientation {
            Orientation::Portrait => [x, y],
            Orientation::PortraitUpsideDown => [1. - x, 1. - y],
            Orientation::LandscapeRight => [1. - y, x],
            Orientation::LandscapeLeft => [y, 1. - x],
        };
        Self {
            points: self.points.iter().copied().map(turn).collect(),
            notch: self.notch.iter().copied().map(turn).collect(),
        }
    }
}

/// The notch in the middle of the top, given how deep the mask begins in each
/// column.
fn notch(width: usize, depth: impl Fn(usize) -> f32) -> Vec<[f32; 2]> {
    const NONE: f32 = 0.02;
    let middle = width / 2;
    if depth(middle) < 1. {
        return Vec::new();
    }
    let from = (0..middle).rev().find(|&x| depth(x) <= NONE).unwrap_or(0);
    let to = (middle..width).find(|&x| depth(x) <= NONE);
    let to = to.unwrap_or(width - 1);
    // Clockwise, so from the right along the bottom, once closed at the top.
    let deepest = |x: usize| {
        let near = x.saturating_sub(1)..=(x + 1).min(width - 1);
        near.map(&depth).fold(0., f32::max)
    };
    let mut points = vec![[from as f32, 0.], [to as f32 + 1., 0.]];
    let bottom = (from..=to).rev();
    points.extend(bottom.map(|x| [x as f32 + 0.5, deepest(x)]));
    points
}

/// Which side of the line from `a` to `b` the point `c` is on, by twice the
/// area between them.
fn side(a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> f64 {
    let [ax, ay, bx, by, cx, cy] = [a[0], a[1], b[0], b[1], c[0], c[1]].map(f64::from);
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

/// The convex polygon around `points`, clockwise where y goes down.
fn hull(mut points: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    let half = |points: &mut dyn Iterator<Item = [f32; 2]>| {
        let mut line: Vec<[f32; 2]> = Vec::new();
        for point in points {
            while let [.., a, b] = line[..]
                && side(a, b, point) <= 0.
            {
                line.pop();
            }
            line.push(point);
        }
        line.pop();
        line
    };
    let mut around = half(&mut points.iter().copied());
    around.extend(half(&mut points.iter().rev().copied()));
    around
}

/// `points` without those that are as good as on a line between others.
fn thinned(points: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    let near = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let length = f64::from((b[0] - a[0]).hypot(b[1] - a[1]));
        side(a, b, c).abs() <= f64::from(SLACK) * length
    };
    let mut kept: Vec<[f32; 2]> = Vec::new();
    let mut from = 0;
    while from < points.len() {
        kept.push(points[from]);
        let mut to = from + 1;
        while to + 1 < points.len()
            && (from + 1..=to).all(|i| near(points[from], points[to + 1], points[i]))
        {
            to += 1;
        }
        from = to;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mask with corners of these radii, from the top left clockwise, each
    /// a curve of the power `n`: 2 is a circle, more a continuous curve.
    fn mask(width: usize, height: usize, radii: [f32; 4], n: f32) -> Vec<u8> {
        const FINE: usize = 8;
        let (w, h) = (width as f32, height as f32);
        let inside = |x: f32, y: f32| {
            let (left, top) = (x < w / 2., y < h / 2.);
            let radius = radii[match (left, top) {
                (true, true) => 0,
                (false, true) => 1,
                (false, false) => 2,
                (true, false) => 3,
            }];
            let along = |v: f32| (radius - v).max(0.) / radius.max(1e-6);
            let (x, y) = (x.min(w - x), y.min(h - y));
            along(x).powf(n) + along(y).powf(n) <= 1.
        };
        let mut alpha = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let mut hits = 0;
                for i in 0..FINE * FINE {
                    let fine = |i: usize| (i as f32 + 0.5) / FINE as f32;
                    let at = (x as f32 + fine(i % FINE), y as f32 + fine(i / FINE));
                    hits += usize::from(inside(at.0, at.1));
                }
                alpha.push((hits * 255 / (FINE * FINE)) as u8);
            }
        }
        alpha
    }

    fn trace(width: usize, height: usize, radii: [f32; 4], n: f32) -> Outline {
        let alpha = mask(width, height, radii, n);
        Outline::trace(&Coverage {
            width,
            height,
            stride: width,
            alpha: &alpha,
        })
        .unwrap()
    }

    /// How far the shape goes from the corner of the screen at `corner`
    /// before it begins, along the diagonal of a square there.
    fn cut(outline: &Outline, (width, height): (usize, usize), corner: [f32; 2]) -> f32 {
        let scale = [width as f32, height as f32];
        let toward = corner.map(|v| if v == 0. { 1. } else { -1. });
        let at = |d: f32| [0, 1].map(|i| corner[i] * scale[i] + toward[i] * d);
        let points: Vec<_> = (outline.points.iter())
            .map(|p| [p[0] * scale[0], p[1] * scale[1]])
            .collect();
        let mut depth = 0.;
        while !(0..points.len())
            .all(|i| side(points[i], points[(i + 1) % points.len()], at(depth)) >= -1e-3)
        {
            depth += 0.05;
            assert!(depth < scale[0]);
        }
        depth
    }

    const CORNERS: [[f32; 2]; 4] = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];

    #[test]
    fn a_mask_is_followed_closely_and_never_beyond_it() {
        for (width, height, radius, n) in [
            // A phone's and a tablet's, and a circle.
            (201, 437, 40., 2.6),
            (512, 683, 15., 2.6),
            (200, 300, 50., 2.),
        ] {
            let outline = trace(width, height, [radius; 4], n);
            let whole = radius * (1. - 0.5f32.powf(1. / n));
            for corner in CORNERS {
                let cut = cut(&outline, (width, height), corner);
                assert!(
                    (whole - 0.1..whole + 0.4).contains(&cut),
                    "{cut} of {whole}"
                );
            }
            // The sides are the screen's own.
            for side in 0..2 {
                let ends = outline.points.iter().map(|p| p[side]);
                assert_eq!(ends.clone().fold(1., f32::min), 0.);
                assert_eq!(ends.fold(0., f32::max), 1.);
            }
            assert!(outline.points.len() < 120, "{}", outline.points.len());
        }
    }

    #[test]
    fn a_square_screen_is_all_there() {
        let outline = trace(60, 80, [0.; 4], 2.);
        assert_eq!(outline, trace(90, 50, [0.; 4], 2.));
        let mut points = outline.points.clone();
        points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        assert_eq!(points, [[0., 0.], [0., 1.], [1., 0.], [1., 1.]]);
    }

    #[test]
    fn a_screen_whose_corners_differ_turns_with_the_interface() {
        // A foldable's outer screen, square at the hinge on its left.
        let size = (140, 203);
        let hinged = trace(size.0, size.1, [0., 40., 40., 0.], 2.6);
        let square = |orientation| {
            let turned = hinged.turned(orientation);
            let size = match orientation.is_landscape() {
                true => (size.1, size.0),
                false => size,
            };
            CORNERS.map(|corner| cut(&turned, size, corner) < 1.)
        };
        // From the top left clockwise.
        assert_eq!(square(Orientation::Portrait), [true, false, false, true]);
        assert_eq!(
            square(Orientation::PortraitUpsideDown),
            [false, true, true, false]
        );
        assert_eq!(
            square(Orientation::LandscapeRight),
            [true, true, false, false]
        );
        assert_eq!(
            square(Orientation::LandscapeLeft),
            [false, false, true, true]
        );
    }

    #[test]
    fn a_notch_is_cut_out_whole_and_turns_with_the_interface() {
        let (width, height) = (200, 400);
        let mut alpha = mask(width, height, [30.; 4], 2.6);
        for y in 0..20 {
            alpha[y * width + 60..y * width + 140].fill(0);
        }
        let outline = Outline::trace(&Coverage {
            width,
            height,
            stride: width,
            alpha: &alpha,
        })
        .unwrap();
        let bounds = |points: &[[f32; 2]], size: [f32; 2]| {
            [0, 1].map(|i| {
                let along = points.iter().map(|p| p[i] * size[i]);
                let least = along.clone().fold(f32::MAX, f32::min);
                (least.round(), along.fold(f32::MIN, f32::max).round())
            })
        };
        let whole = [(0., 1.), (0., 1.)];
        assert_eq!(bounds(outline.points(), [1., 1.]), whole);
        assert_eq!(
            bounds(outline.notch(), [200., 400.]),
            [(59., 141.), (0., 20.)]
        );
        let turned = outline.turned(Orientation::LandscapeLeft);
        assert_eq!(
            bounds(turned.notch(), [400., 200.]),
            [(0., 20.), (59., 141.)]
        );
    }

    #[test]
    fn nothing_is_traced_from_an_empty_mask() {
        let empty = Coverage {
            width: 20,
            height: 30,
            stride: 20,
            alpha: &[0; 600],
        };
        assert_eq!(Outline::trace(&empty), None);
    }
}
