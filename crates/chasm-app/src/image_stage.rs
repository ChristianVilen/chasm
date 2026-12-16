//! Shared image stage geometry, zoom state, and pan/zoom pointer gestures
//! used by both the chat image viewer and the changes panel image preview.

use std::io::{Read, Seek, SeekFrom};

use gpui::{Bounds, MouseButton, MouseMoveEvent, Pixels, Point, Size, point, px, size};

/// The closest zoom: eight times the image's actual size.
pub(crate) const MAX_LEVEL: f32 = 8.;
/// The most the fit enlarges an image smaller than the stage, so that an
/// icon or a small crop isn't blown up into a blur.
pub(crate) const MAX_FIT: f32 = 2.;
/// The levels the keys and buttons step through, between the fit and
/// [`MAX_LEVEL`].
const STEPS: [f32; 12] = [0.1, 0.25, 0.33, 0.5, 0.67, 1., 1.5, 2., 3., 4., 6., 8.];
/// How far the pointer moves with the button down before the press is a
/// drag rather than a click.
pub(crate) const DRAG_SLOP: Pixels = px(3.);

/// How large the image is drawn, and which part of it is in view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Zoom {
    /// How large the image is drawn against its actual size, 1 drawing
    /// each of its points on a point; `None` fits the image to the stage.
    pub level: Option<f32>,
    /// The image's centre from the stage's.
    pub pan: Point<Pixels>,
}

/// What an image is fitted into and magnified in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stage {
    /// The image's own size, in its pixels.
    pub image: Size<f32>,
    /// The part of the window a fitted image stays inside, clear of the
    /// controls.
    pub area: Bounds<Pixels>,
    /// Screen pixels per point.
    pub scale: f32,
    /// The image's pixels per point at its actual size, as its pixel
    /// density says: 2 for a screenshot taken on a Retina display.
    pub density: f32,
}

impl Stage {
    /// Open attachments at actual size unless they overflow the stage or
    /// their longer side is shorter than 400 points. Fit limits both the
    /// available space and how far a small image can be enlarged.
    pub(crate) fn attachment_zoom(&self) -> Zoom {
        let actual = self.size(1.);
        let longest = f32::from(actual.width.max(actual.height));
        let target = (400. / longest).max(1.);
        Zoom {
            level: (target < self.fit()).then_some(target),
            pan: Point::default(),
        }
    }

    /// The level that shows the whole image as large as the stage allows,
    /// up to [`MAX_FIT`] times its actual size.
    pub(crate) fn fit(&self) -> f32 {
        let actual = self.size(1.);
        let across = f32::from(self.area.size.width) / f32::from(actual.width);
        let down = f32::from(self.area.size.height) / f32::from(actual.height);
        across.min(down).clamp(f32::MIN_POSITIVE, MAX_FIT)
    }

    /// Whether the fit shows the image at its actual size.
    pub(crate) fn fits_actual(&self) -> bool {
        same(self.fit(), 1.)
    }

    /// The lowest level on offer: the fit, or the actual size where the
    /// fit enlarges the image.
    fn floor(&self) -> f32 {
        self.fit().min(1.)
    }

    pub(crate) fn level(&self, zoom: &Zoom) -> f32 {
        zoom.level.unwrap_or_else(|| self.fit())
    }

    /// The level a click on a fitted image goes to: its actual size, or
    /// twice it for an image that fits at it.
    pub(crate) fn detail(&self) -> f32 {
        if self.fits_actual() { 2. } else { 1. }
    }

    pub(crate) fn size(&self, level: f32) -> Size<Pixels> {
        let per_point = level / self.density.max(f32::MIN_POSITIVE);
        size(
            px(self.image.width * per_point),
            px(self.image.height * per_point),
        )
    }

    /// Keeps `zoom` within the levels on offer and the image over the
    /// stage: an edge leaves the stage's edge only while the image is
    /// narrower than the stage, and then the image is centred.
    pub(crate) fn settle(&self, zoom: &mut Zoom) {
        let (fit, floor) = (self.fit(), self.floor());
        zoom.level = zoom
            .level
            .map(|level| level.clamp(floor, MAX_LEVEL))
            .filter(|level| !same(*level, fit));
        let shown = self.size(self.level(zoom));
        let reach = |shown: Pixels, stage: Pixels| ((shown - stage) / 2.).max(px(0.));
        let (x, y) = (
            reach(shown.width, self.area.size.width),
            reach(shown.height, self.area.size.height),
        );
        zoom.pan = point(zoom.pan.x.clamp(-x, x), zoom.pan.y.clamp(-y, y));
    }

    /// Goes to `level`, the image point under `at` staying under it.
    pub(crate) fn zoom_to(&self, zoom: &mut Zoom, level: f32, at: Point<Pixels>) {
        let old = self.level(zoom);
        let level = level.clamp(self.floor(), MAX_LEVEL);
        let at = at - self.area.center();
        let ratio = level / old;
        zoom.pan = point(
            at.x - (at.x - zoom.pan.x) * ratio,
            at.y - (at.y - zoom.pan.y) * ratio,
        );
        zoom.level = Some(level);
        self.settle(zoom);
    }

    /// The next level up or down from `zoom`'s, the fit among the steps.
    /// The fit or the actual size, whichever is smaller, is the lowest.
    pub(crate) fn step(&self, zoom: &Zoom, closer: bool) -> f32 {
        let (level, floor) = (self.level(zoom), self.floor());
        let stops = STEPS.into_iter().chain([self.fit()]);
        if closer {
            (stops.filter(|stop| *stop > level * 1.01)).fold(MAX_LEVEL, f32::min)
        } else {
            (stops.filter(|stop| *stop < level / 1.01)).fold(floor, f32::max)
        }
    }

    /// Toggles between fit and detail zoom around `at`.
    pub(crate) fn toggle_zoom(&self, zoom: &mut Zoom, at: Point<Pixels>) {
        match zoom.level {
            Some(_) => *zoom = Zoom::default(),
            None => self.zoom_to(zoom, self.detail(), at),
        }
    }

    /// Where the image is drawn, on whole screen pixels so that its own
    /// pixels land on them where each covers whole screen pixels.
    pub(crate) fn bounds(&self, zoom: &Zoom) -> Bounds<Pixels> {
        let shown = self.size(self.level(zoom));
        let centre = self.area.center() + zoom.pan;
        let snap = |at: Pixels| px((f32::from(at) * self.scale).round() / self.scale);
        Bounds::new(
            point(
                snap(centre.x - shown.width / 2.),
                snap(centre.y - shown.height / 2.),
            ),
            shown,
        )
    }
}

/// Whether two levels are the same to the eye.
fn same(a: f32, b: f32) -> bool {
    (a / b - 1.).abs() < 0.001
}

/// The pixels per point an image file's header gives at its actual size:
/// a PNG's `pHYs` chunk or a JPEG's JFIF density. 144 dpi, as macOS
/// writes for a Retina screenshot, is 2; anything that isn't a whole
/// multiple of 72 dpi up to 3, such as a photo's 300 dpi, is 1.
pub(crate) fn density(mut file: impl Read + Seek) -> f32 {
    let dpi = png_dpi(&mut file).or_else(|| {
        file.rewind().ok()?;
        jpeg_dpi(&mut file)
    });
    dpi.map_or(1., |dpi| {
        let per_point = dpi / 72.;
        let whole = per_point.round();
        match (per_point - whole).abs() < 0.02 && (2. ..=3.).contains(&whole) {
            true => whole,
            false => 1.,
        }
    })
}

/// The horizontal dots per inch of a PNG's `pHYs` chunk, read chunk by
/// chunk up to the pixels.
fn png_dpi(file: &mut (impl Read + Seek)) -> Option<f32> {
    let mut signature = [0; 8];
    file.read_exact(&mut signature).ok()?;
    if signature != *b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    loop {
        let mut head = [0; 8];
        file.read_exact(&mut head).ok()?;
        let len = u32::from_be_bytes(head[..4].try_into().ok()?);
        match &head[4..] {
            b"pHYs" if len == 9 => {
                let mut body = [0; 9];
                file.read_exact(&mut body).ok()?;
                let per_unit = u32::from_be_bytes(body[..4].try_into().ok()?);
                // Unit 1 is the metre; 0 gives only the pixels' shape.
                return (body[8] == 1).then_some(per_unit as f32 * 0.0254);
            }
            b"IDAT" | b"IEND" => return None,
            _ => {
                file.seek(SeekFrom::Current(i64::from(len) + 4)).ok()?;
            }
        }
    }
}

/// The horizontal dots per inch of a JPEG's JFIF segment, read segment
/// by segment up to the pixels.
fn jpeg_dpi(file: &mut (impl Read + Seek)) -> Option<f32> {
    let mut soi = [0; 2];
    file.read_exact(&mut soi).ok()?;
    if soi != [0xff, 0xd8] {
        return None;
    }
    loop {
        let mut head = [0; 4];
        file.read_exact(&mut head).ok()?;
        if head[0] != 0xff || matches!(head[1], 0xda | 0xd9) {
            return None;
        }
        let len = u16::from_be_bytes([head[2], head[3]]);
        if head[1] == 0xe0 && len >= 14 {
            let mut body = [0; 12];
            file.read_exact(&mut body).ok()?;
            if &body[..5] == b"JFIF\0" {
                let across = f32::from(u16::from_be_bytes([body[8], body[9]]));
                return match body[7] {
                    1 => Some(across),
                    2 => Some(across * 2.54),
                    _ => None,
                };
            }
            file.seek(SeekFrom::Current(i64::from(len) - 14)).ok()?;
        } else {
            file.seek(SeekFrom::Current(i64::from(len) - 2)).ok()?;
        }
    }
}

/// Active left-button press state for panning or click-zooming an image.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PanZoomGesture {
    at: Point<Pixels>,
    pan: Point<Pixels>,
    on_image: bool,
    pub(crate) dragged: bool,
}

/// Outcome of releasing a [`PanZoomGesture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseOutcome {
    /// The pointer dragged past [`DRAG_SLOP`]; no click action.
    Dragged,
    /// A click outside the image bounds (e.g. to dismiss a modal viewer).
    Outside,
    /// A click on the image; zoom was toggled between fit and detail.
    Toggled,
}

impl PanZoomGesture {
    /// Begins a gesture at `at`, recording whether it landed on the image.
    pub(crate) fn press(at: Point<Pixels>, stage: &Stage, zoom: &mut Zoom) -> Self {
        stage.settle(zoom);
        Self {
            at,
            pan: zoom.pan,
            on_image: stage.bounds(zoom).contains(&at),
            dragged: false,
        }
    }

    /// Updates the gesture on mouse move. Returns `None` if the left button
    /// is no longer held (caller should clear the gesture), `Some(true)` if
    /// `zoom` was updated, or `Some(false)` if still within [`DRAG_SLOP`].
    pub(crate) fn drag(
        &mut self,
        event: &MouseMoveEvent,
        stage: &Stage,
        zoom: &mut Zoom,
        only_when_zoomed: bool,
    ) -> Option<bool> {
        if event.pressed_button != Some(MouseButton::Left) {
            return None;
        }
        let moved = event.position - self.at;
        self.dragged |= moved.x.abs().max(moved.y.abs()) > DRAG_SLOP;
        if self.dragged && (!only_when_zoomed || zoom.level.is_some()) {
            zoom.pan = self.pan + moved;
            stage.settle(zoom);
            Some(true)
        } else {
            Some(false)
        }
    }

    /// Completes the gesture on mouse up, toggling zoom on a click inside the
    /// image.
    pub(crate) fn release(
        self,
        at: Point<Pixels>,
        stage: &Stage,
        zoom: &mut Zoom,
        check_on_image: bool,
    ) -> ReleaseOutcome {
        if self.dragged {
            return ReleaseOutcome::Dragged;
        }
        if check_on_image && !self.on_image {
            return ReleaseOutcome::Outside;
        }
        stage.toggle_zoom(zoom, at);
        ReleaseOutcome::Toggled
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A stage of 1000 × 600 points at `scale` screen pixels a point, for
    /// an image of `w` × `h` pixels at `density` a point.
    fn stage(w: f32, h: f32, scale: f32, density: f32) -> Stage {
        Stage {
            image: size(w, h),
            area: Bounds::new(point(px(24.), px(56.)), size(px(1000.), px(600.))),
            scale,
            density,
        }
    }

    #[test]
    fn actual_size_follows_the_image_s_density_not_the_screen_s() {
        for scale in [1., 2.] {
            // A screenshot taken on a 1x display shows at its own pixels
            // in points, on any screen.
            let plain = stage(1400., 900., scale, 1.);
            assert_eq!(plain.size(1.), size(px(1400.), px(900.)));
            // A Retina one, at half its pixels.
            let retina = stage(1400., 900., scale, 2.);
            assert_eq!(retina.size(1.), size(px(700.), px(450.)));
        }
    }

    #[test]
    fn attachment_opening_uses_points_and_never_exceeds_fit() {
        for scale in [1., 2.] {
            let opening = |s: Stage| s.bounds(&s.attachment_zoom()).size;
            assert_eq!(
                opening(stage(1568., 928., scale, 2.)),
                size(px(784.), px(464.))
            );
            assert_eq!(
                opening(stage(300., 150., scale, 1.)),
                size(px(400.), px(200.))
            );
            assert_eq!(
                opening(stage(300., 600., scale, 2.)),
                size(px(200.), px(400.))
            );
            assert_eq!(opening(stage(40., 40., scale, 1.)), size(px(80.), px(80.)));
            assert_eq!(
                opening(stage(4000., 3000., scale, 2.)),
                size(px(800.), px(600.))
            );
        }
    }

    #[test]
    fn the_fit_enlarges_an_image_smaller_than_the_stage() {
        let small = stage(300., 200., 2., 1.);
        let fit = small.fit();
        assert!((fit - 2.).abs() < 1e-6, "{fit}");
        assert_eq!(
            small.bounds(&Zoom::default()).size,
            size(px(600.), px(400.))
        );
        // At the fit, a click and the 1 key go down to its actual size,
        // and it is centred there.
        assert!(!small.fits_actual());
        assert_eq!(small.detail(), 1.);
        let mut zoom = Zoom::default();
        small.toggle_zoom(&mut zoom, small.area.center() + point(px(50.), px(50.)));
        assert_eq!(zoom.level, Some(1.));
        assert_eq!(zoom.pan, Point::default());
        small.toggle_zoom(&mut zoom, small.area.center());
        assert_eq!(zoom, Zoom::default());

        // One that nearly fills the stage fills it.
        let near = stage(800., 400., 1., 1.);
        assert!((near.fit() - 1.25).abs() < 1e-6);
        assert_eq!(near.bounds(&Zoom::default()).size.width, px(1000.));
    }

    #[test]
    fn the_fit_enlarges_a_tiny_image_at_most_twice() {
        let icon = stage(40., 40., 2., 1.);
        assert_eq!(icon.fit(), MAX_FIT);
        assert_eq!(icon.bounds(&Zoom::default()).size, size(px(80.), px(80.)));
        let retina_icon = stage(40., 40., 2., 2.);
        assert_eq!(
            retina_icon.bounds(&Zoom::default()).size,
            size(px(40.), px(40.))
        );
    }

    #[test]
    fn an_image_that_fits_at_its_actual_size_goes_closer_on_a_click() {
        let exact = stage(1000., 600., 2., 1.);
        assert!(exact.fits_actual());
        assert_eq!(exact.detail(), 2.);
    }

    #[test]
    fn steps_below_an_enlarging_fit_stop_at_actual_size() {
        let small = stage(300., 200., 2., 1.);
        let mut zoom = Zoom::default();
        let mut seen = Vec::new();
        loop {
            let level = small.step(&zoom, false);
            small.zoom_to(&mut zoom, level, small.area.center());
            if seen.last() == Some(&small.level(&zoom)) {
                break;
            }
            seen.push(small.level(&zoom));
        }
        assert_eq!(seen, [1.5, 1.]);
        // And back up through the fit.
        let level = small.step(&zoom, true);
        assert_eq!(level, 1.5);
        small.zoom_to(&mut zoom, level, small.area.center());
        let level = small.step(&zoom, true);
        small.zoom_to(&mut zoom, level, small.area.center());
        assert_eq!(zoom, Zoom::default());
    }

    /// A PNG of one pixel whose `pHYs` chunk gives `per_metre` in `unit`,
    /// after a chunk it must skip.
    fn png(per_metre: u32, unit: u8) -> Vec<u8> {
        fn chunk(bytes: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
            bytes.extend((data.len() as u32).to_be_bytes());
            bytes.extend(tag);
            bytes.extend(data);
            bytes.extend([0; 4]);
        }
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(
            &mut bytes,
            b"IHDR",
            &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0],
        );
        chunk(&mut bytes, b"iCCP", &[7; 300]);
        let mut phys = per_metre.to_be_bytes().to_vec();
        phys.extend(per_metre.to_be_bytes());
        phys.push(unit);
        chunk(&mut bytes, b"pHYs", &phys);
        chunk(&mut bytes, b"IDAT", &[]);
        bytes
    }

    /// A JPEG's start whose JFIF segment gives `density` in `unit`, after
    /// an EXIF segment it must skip.
    fn jpeg(density: u16, unit: u8) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1, 0, 6, 1, 2, 3, 4];
        bytes.extend([0xff, 0xe0, 0, 16]);
        bytes.extend(b"JFIF\0");
        bytes.extend([1, 1, unit]);
        bytes.extend(density.to_be_bytes());
        bytes.extend(density.to_be_bytes());
        bytes.extend([0, 0]);
        bytes.extend([0xff, 0xda]);
        bytes
    }

    #[test]
    fn density_is_read_from_the_header() {
        let of = |bytes: Vec<u8>| density(Cursor::new(bytes));
        // 144 dpi, as macOS writes, is 5669 pixels a metre.
        assert_eq!(of(png(5669, 1)), 2.);
        assert_eq!(of(png(8504, 1)), 3.);
        assert_eq!(of(png(2835, 1)), 1.);
        assert_eq!(
            of(png(11811, 1)),
            1.,
            "300 dpi is a print's, not a screen's"
        );
        assert_eq!(of(png(5669, 0)), 1., "no unit gives only the pixels' shape");
        assert_eq!(of(jpeg(144, 1)), 2.);
        assert_eq!(of(jpeg(57, 2)), 2., "57 dots a centimetre is 144.8 dpi");
        assert_eq!(of(jpeg(72, 1)), 1.);
        assert_eq!(of(jpeg(144, 0)), 1.);
        assert_eq!(of(b"GIF89a".to_vec()), 1.);
        assert_eq!(of(png(5669, 1)[..40].to_vec()), 1., "a cut-off header");
    }
}
