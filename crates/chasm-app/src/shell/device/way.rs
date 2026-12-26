//! The way to a device that can be used, and out again, as the pane tells of
//! it: one motion from the click on, whatever chasmd, the shim and the link
//! are at meanwhile.
//!
//! The screen is black, as iOS's own is while it starts, with a spinner where
//! iOS has its. The first picture with something on it fades in over that.
//! What there is to say is on the line under the device, which has the time
//! and the way back too. So nothing of it is over the picture, and nothing
//! moves as the picture comes.

use std::time::{Duration, Instant};

use gpui::{Context, SharedString};

use super::DevicePane;
use super::lease::{Clock, Offer, Tone};
use super::phase::Phase;
use super::view::Control;

/// How long the first picture takes to be there whole.
pub(super) const FADE: Duration = Duration::from_millis(280);
/// How long a device that is lost, or one that runs and is only connected to,
/// may take before anything is said of it.
pub(super) const CALM: Duration = Duration::from_secs(1);
/// How long a device may take to begin recording before that is news.
const RECORDS: Duration = Duration::from_secs(15);
/// How often what depends on time is drawn anew.
const TICK: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Way {
    begun: Option<Begun>,
    /// When a picture that shows something was there first.
    appeared: Option<Instant>,
    /// Since when the device can be used, while it can.
    usable: Option<Instant>,
    /// When it was used last, while it can't be.
    left: Option<Instant>,
    /// It could be used before in this run.
    pub used: bool,
    /// It was recorded before in this run.
    recorded: bool,
    /// Who had control as the connection was lost.
    pub had: Option<Control>,
}

struct Begun {
    at: Instant,
    since_ms: i64,
    /// The device itself starts, or closes, and isn't only connected to.
    itself: bool,
    closing: bool,
}

/// What the line under the device says of the way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Says {
    pub says: SharedString,
    pub time: Option<SharedString>,
    pub cancel: Option<Offer>,
}

impl Way {
    /// The pane shows no run anymore, or another.
    pub fn leave(&mut self) {
        *self = Self {
            begun: self.begun.take(),
            ..Self::default()
        };
    }

    /// Whether the device was there a moment ago: it is most likely back
    /// before anybody could read that it is gone.
    pub fn is_calm(&self) -> bool {
        self.left.is_some_and(|at| at.elapsed() < CALM)
    }

    /// Whether to say that nothing is recorded: not while the recorder gets
    /// ready.
    pub fn tells_of_no_recording(&self) -> bool {
        self.recorded || self.usable.is_some_and(|at| at.elapsed() > RECORDS)
    }
}

impl DevicePane {
    /// Notes where on its way the device is, as the pane is about to be
    /// drawn in `phase`.
    pub(super) fn follow_way(&mut self, phase: &Phase, cx: &mut Context<Self>) {
        let now = Instant::now();
        let itself = self.lease.card().is_some();
        let fresh = self.state.is_none();
        let way = &mut self.way;
        way.recorded |= self.state.as_ref().is_some_and(|s| s.recording);
        if phase.is_live() {
            way.usable.get_or_insert(now);
            (way.begun, way.left, way.had) = (None, None, None);
            way.used = true;
        } else if way.usable.take().is_some() {
            way.left = Some(now);
        }
        match phase {
            Phase::Coming(card) if card.tone != Tone::Waiting => {
                let closing = card.tone == Tone::Closing;
                if way.begun.as_ref().is_none_or(|b| b.closing != closing) {
                    way.begun = Some(Begun {
                        at: now,
                        since_ms: crate::sidebar::now_ms(),
                        itself,
                        closing,
                    });
                    if itself && !closing && fresh {
                        // It starts upright, however it was turned before.
                        self.shape_of = SharedString::default();
                    }
                }
                if let Some(begun) = &mut way.begun {
                    begun.itself |= itself;
                    // It may have begun before the pane was opened.
                    if let Some(Clock::Since(at)) = card.clock {
                        begun.since_ms = begun.since_ms.min(at);
                    }
                }
            }
            _ => way.begun = None,
        }
        // One that is all black is what is there already.
        if way.appeared.is_none()
            && let Some(still) = self.frames.still()
            && (phase.is_live() || still.shows_something())
        {
            way.appeared = Some(now);
        }
        // The size of its kind, before the device itself says it.
        let model = self.drawn_model();
        if self.shape_of != model {
            if let Some(shape) = super::make::shape(&model) {
                self.shape = shape;
            }
            self.shape_of = model;
        }
        if self.ticks.is_none() && self.is_underway(phase) {
            self.ticks = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let goes_on = this.update(cx, |this, cx| {
                        if this.shown {
                            cx.notify()
                        }
                        let goes_on = this.is_underway(&this.phase());
                        if !goes_on {
                            this.ticks = None;
                        }
                        goes_on
                    });
                    if !goes_on.unwrap_or(false) {
                        return;
                    }
                }
            }));
        }
    }

    /// Whether time alone changes what the pane says.
    fn is_underway(&self, phase: &Phase) -> bool {
        match phase {
            Phase::Live => !self.way.tells_of_no_recording(),
            Phase::Coming(_) => true,
            _ => self.way.is_calm(),
        }
    }

    /// How much of the picture is there, from 0 to 1.
    pub(super) fn faded_in(&self, cx: &gpui::App) -> f32 {
        match self.way.appeared {
            None => 0.,
            Some(_) if cx.reduce_motion() => 1.,
            Some(at) => {
                let part = at.elapsed().as_secs_f32() / FADE.as_secs_f32();
                crate::chat::ui::ease_out(part.min(1.))
            }
        }
    }

    /// Whether there is a picture of the device on its screen.
    pub(super) fn way_shows(&self) -> bool {
        self.way.appeared.is_some()
    }

    /// Whether to go on as if the device could be used, though it can't at
    /// this moment.
    pub(super) fn is_calm(&self, phase: &Phase) -> bool {
        let passes = matches!(phase, Phase::Stale | Phase::Ended { .. } | Phase::Coming(_));
        passes && self.way.appeared.is_some() && self.way.is_calm()
    }

    /// What the line under the device says of the way, while it is on one.
    pub(super) fn way_says(&self, phase: &Phase) -> Option<Says> {
        let again = "Connecting again";
        let card = match phase {
            Phase::Coming(card) => card,
            Phase::Stale => {
                return Some(Says {
                    says: again.into(),
                    ..Says::default()
                });
            }
            _ => return None,
        };
        let cancel = card.offers.last().filter(|o| **o == Offer::Cancel).cloned();
        let Some(begun) = &self.way.begun else {
            return Some(Says {
                says: card.message.clone(),
                time: None,
                cancel,
            });
        };
        if !begun.itself && begun.at.elapsed() < CALM {
            return Some(Says::default());
        }
        let clock = Clock::Since(begun.since_ms);
        let now_ms = crate::sidebar::now_ms();
        let late = card.late.clone().filter(|_| clock.is_late(now_ms));
        let says = match late {
            Some(late) => late,
            None if self.way.used => again.into(),
            None if begun.itself => card.message.clone(),
            None => format!("Connecting to {}", self.kind().0).into(),
        };
        Some(Says {
            says,
            time: clock.says(now_ms).map(Into::into),
            // One that runs is closed, not called off.
            cancel: cancel.filter(|_| begun.itself && !self.way.used),
        })
    }
}
