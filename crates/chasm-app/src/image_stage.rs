//! Shared image stage geometry, zoom state, and pan/zoom pointer gestures
//! used by both the chat image viewer and the changes panel image preview.

use gpui::{Bounds, MouseButton, MouseMoveEvent, Pixels, Point, Size, point, px, size};

/// The most screen pixels an image pixel is drawn across.
pub(crate) const MAX_LEVEL: f32 = 8.;
/// The levels the keys and buttons step through, between the fit and
/// [`MAX_LEVEL`].
const STEPS: [f32; 12] = [0.1, 0.25, 0.33, 0.5, 0.67, 1., 1.5, 2., 3., 4., 6., 8.];
/// How far the pointer moves with the button down before the press is a
/// drag rather than a click.
pub(crate) const DRAG_SLOP: Pixels = px(3.);

/// How large the image is drawn, and which part of it is in view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Zoom {
    /// Screen pixels per image pixel; `None` fits the image to the stage.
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
}

impl Stage {
    /// The level that shows the whole image, never larger than its own
    /// pixels.
    pub(crate) fn fit(&self) -> f32 {
        let across = f32::from(self.area.size.width) * self.scale / self.image.width;
        let down = f32::from(self.area.size.height) * self.scale / self.image.height;
        across.min(down).clamp(f32::MIN_POSITIVE, 1.)
    }

    pub(crate) fn level(&self, zoom: &Zoom) -> f32 {
        zoom.level.unwrap_or_else(|| self.fit())
    }

    /// The level a click on a fitted image goes to: its own pixels, or
    /// twice them for an image that already shows at them.
    pub(crate) fn detail(&self) -> f32 {
        if self.fit() < 1. { 1. } else { 2. }
    }

    pub(crate) fn size(&self, level: f32) -> Size<Pixels> {
        size(
            px(self.image.width * level / self.scale),
            px(self.image.height * level / self.scale),
        )
    }

    /// Keeps `zoom` within the levels on offer and the image over the
    /// stage: an edge leaves the stage's edge only while the image is
    /// narrower than the stage, and then the image is centred.
    pub(crate) fn settle(&self, zoom: &mut Zoom) {
        let fit = self.fit();
        zoom.level = zoom
            .level
            .map(|level| level.min(MAX_LEVEL))
            .filter(|level| *level > fit * 1.001);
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
        let level = level.clamp(self.fit(), MAX_LEVEL);
        let at = at - self.area.center();
        let ratio = level / old;
        zoom.pan = point(
            at.x - (at.x - zoom.pan.x) * ratio,
            at.y - (at.y - zoom.pan.y) * ratio,
        );
        zoom.level = Some(level);
        self.settle(zoom);
    }

    /// The next level up or down from `zoom`'s. The fit is the lowest.
    pub(crate) fn step(&self, zoom: &Zoom, closer: bool) -> f32 {
        let (level, fit) = (self.level(zoom), self.fit());
        if closer {
            (STEPS.into_iter().find(|step| *step > level * 1.01)).unwrap_or(MAX_LEVEL)
        } else {
            (STEPS.into_iter().rev())
                .find(|step| *step < level / 1.01)
                .map_or(fit, |step| step.max(fit))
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
    /// pixels land on them at 100%.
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
