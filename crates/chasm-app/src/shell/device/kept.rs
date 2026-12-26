//! What the device's screen shows between two things.
//!
//! The pane goes from the device as it is now to a moment of the past and
//! back, and what is next has to be decoded or captured first. Until it is
//! there the last picture stays as it was, whole and in its own shape: not a
//! black screen, nor the picture there was before all that.

use std::time::Duration;

use gpui::{Bounds, Context, Pixels, Window};

use super::DevicePane;
use super::fitting::Fitting;
use super::geometry::Shape;
use super::rim::Seen;
use super::still::Still;
use super::timeline::{Past, paint_past};

/// How long a device takes at most to give a picture of a screen that has
/// changed. After that it hasn't.
const FRESH: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(super) enum Picture {
    Live(Still),
    Past(Past),
    /// The screen was black, as it is where nothing was recorded.
    Black,
}

impl Picture {
    pub fn paint(&self, bounds: Bounds<Pixels>, fitting: &Fitting, window: &mut Window) {
        match self {
            Picture::Live(still) => still.paint(bounds, fitting, window),
            Picture::Past(past) => paint_past(past, bounds, fitting, window),
            Picture::Black => {}
        }
    }
}

/// A picture, and all that is drawn by it.
pub(super) struct Kept {
    pub picture: Picture,
    pub shape: Shape,
    pub seen: Seen,
}

impl DevicePane {
    /// The shape to draw the screen in, which is that of what it shows.
    pub(super) fn shown_shape(&self) -> Shape {
        match &self.kept {
            Some(kept) => kept.shape,
            None if self.looking_back() => self.past_shape(),
            None => self.drawn_shape(),
        }
    }

    fn keep(&self, picture: Picture) -> Kept {
        Kept {
            picture,
            shape: self.shown_shape(),
            seen: self.seen(),
        }
    }

    /// The device's screen as the pane shows it, if there is a picture.
    pub(super) fn keep_live(&mut self) -> Option<Kept> {
        if let Some(kept) = self.kept.take() {
            return Some(kept);
        }
        let still = self.inspector.still().or_else(|| self.frames.still())?;
        Some(self.keep(Picture::Live(still)))
    }

    /// What the pane shows of the past.
    pub(super) fn keep_past(&mut self) -> Kept {
        if let Some(kept) = self.kept.take() {
            return kept;
        }
        let past = self.timeline.shown();
        self.keep(past.map_or(Picture::Black, Picture::Past))
    }

    /// The device is seen again, whose last picture may be an old one.
    pub(super) fn await_picture(&mut self, cx: &mut Context<Self>) {
        self.frames.renew();
        self.waits = self.frames.is_behind().then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FRESH).await;
                let _ = this.update(cx, |this, cx| {
                    this.frames.stop_waiting();
                    cx.notify();
                });
            })
        });
    }

    /// Lets go of what is kept once what it stands for is there. Called as
    /// the pane is about to be drawn, with the newest pictures.
    pub(super) fn settle_kept(&mut self) {
        let waits = match self.looking_back() {
            true => self.timeline.awaits_picture(),
            false => self.frames.is_behind(),
        };
        if !waits {
            self.kept = None;
        }
    }
}
