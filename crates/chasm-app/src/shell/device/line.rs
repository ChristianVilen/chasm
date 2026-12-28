//! What the line under a live device says of what an agent does there, and
//! when it says something else.

use std::time::{Duration, Instant};

use chasm_device_protocol::Actor;
use gpui::{Context, Task};

use super::DevicePane;
use super::follow::{Deeds, Look, Say, Shape};
use super::phase::Phase;

/// How long a text stays at least. Of what comes meanwhile only the last is
/// said.
const LEAST: Duration = Duration::from_millis(400);
/// How long after its last deed an agent is said to be thinking.
const THINKS: Duration = Duration::from_secs(3);

/// What the agent in control is at, as chasmd tells of its session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Work {
    /// Its turn is over, or nothing is known of it.
    #[default]
    None,
    /// Its turn runs.
    Turn,
    /// Its turn waits for the user.
    Asks,
}

/// The line as it is, and since when.
#[derive(Debug, Default)]
struct Line {
    says: Option<Say>,
    since: Option<Instant>,
}

impl Line {
    /// Says `wanted` once what it says has been there for long enough.
    /// Returns how long that takes, if it doesn't yet.
    fn hear(&mut self, wanted: Option<Say>, now: Instant) -> Option<Duration> {
        if self.says == wanted {
            return None;
        }
        let stood = self.since.map(|since| now.saturating_duration_since(since));
        let left = stood.map_or(Duration::ZERO, |stood| LEAST.saturating_sub(stood));
        if !left.is_zero() {
            return Some(left);
        }
        // What it says while nothing is done may go at once.
        self.since = wanted.is_some().then_some(now);
        self.says = wanted;
        None
    }
}

/// What the pane follows of an agent's work on the live device.
pub(super) struct Following {
    pub deeds: Deeds,
    pub work: Work,
    line: Line,
    /// Its clock's beginning. Records count from when they are heard, as the
    /// device's clock is its own.
    begun: Instant,
    /// Since when who has control now does.
    control: Option<(Actor, u64)>,
    wakes: Option<Task<()>>,
}

impl Default for Following {
    fn default() -> Self {
        Self {
            deeds: Deeds::default(),
            work: Work::None,
            line: Line::default(),
            begun: Instant::now(),
            control: None,
            wakes: None,
        }
    }
}

impl Following {
    /// Forgets what was done. The agent's turn goes on without the device.
    pub fn forget(&mut self) {
        *self = Self {
            work: self.work,
            ..Self::default()
        };
    }

    pub fn now(&self) -> u64 {
        self.begun.elapsed().as_nanos() as u64
    }

    pub fn says(&self) -> Option<&Say> {
        self.line.says.as_ref()
    }

    /// What shows over the picture now, and whether that is about to change
    /// by itself.
    pub fn shapes(&self, still: bool) -> (Vec<Shape>, bool) {
        self.deeds.shapes(Look {
            t: self.now(),
            goes_on: self.work != Work::None,
            back: false,
            still,
        })
    }

    /// What there is to say at `t` of what `actor` does, and how long until
    /// there is something else if nothing happens.
    fn wanted(&self, actor: &Actor, since: u64, t: u64) -> (Option<Say>, Option<Duration>) {
        // A command is told of before it takes control, and what an actor was
        // at ends as control goes from it.
        let changed = self.deeds.changed().unwrap_or(0);
        let last = (self.deeds.last_of(actor))
            .filter(|deed| deed.ended.is_none_or(|ended| ended > changed));
        if let Some(deed) = last.filter(|deed| deed.ended.is_none()) {
            return (Some(deed.says()), None);
        }
        let ended = last.and_then(|deed| deed.ended).unwrap_or(since);
        let idle = Duration::from_nanos(t.saturating_sub(ended));
        match THINKS.checked_sub(idle).filter(|left| !left.is_zero()) {
            Some(left) => (last.map(|deed| deed.says()), Some(left)),
            None if self.work == Work::Turn => (Some(Say::thinking()), None),
            None => (None, None),
        }
    }
}

impl DevicePane {
    /// Brings the line up to date, as the pane is about to be drawn, and has
    /// it drawn again when time changes what it says.
    pub(super) fn follow_line(&mut self, phase: &Phase, cx: &mut Context<Self>) {
        let agent = self.control().filter(|c| **c != Actor::User).cloned();
        let following = &mut self.following;
        let t = following.now();
        let Some(actor) = agent.filter(|_| phase.is_live()) else {
            following.control = None;
            following.line = Line::default();
            following.wakes = None;
            return;
        };
        let since = match &following.control {
            Some((had, since)) if had.same_holder(&actor) => *since,
            _ => {
                following.line = Line::default();
                following.control = Some((actor.clone(), t));
                t
            }
        };
        let (wanted, changes) = following.wanted(&actor, since, t);
        let waits = following.line.hear(wanted, Instant::now());
        let next = waits.into_iter().chain(changes).min();
        following.wakes = next.map(|next| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(next).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }
}
