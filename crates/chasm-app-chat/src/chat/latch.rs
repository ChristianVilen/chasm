//! Scroll latching for the transcript's nested scrollers (wells).
//!
//! A trackpad gesture that starts over a well that can move stays with it
//! until the next gesture starts, momentum included, even once the well
//! reaches its end or slides out from under the pointer. Only a gesture
//! that begins with the well unable to move that way goes to the
//! transcript. Wheel notches, which have no gestures, go to the well only
//! while it can move.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Pixels, Point, ScrollEvent, ScrollHandle, TouchPhase, Window, point, px};

use super::model::RowKey;
use super::rows::Well;

type Key = (RowKey, Well);

#[derive(Default)]
enum State {
    /// No gesture seen yet.
    #[default]
    Idle,
    /// A gesture began at `origin` and no well has taken it yet.
    Undecided { origin: Point<Pixels> },
    /// The gesture belongs to this well.
    Well(Key),
    /// The gesture belongs to the transcript.
    Outer,
}

#[derive(Default)]
struct Inner {
    state: State,
    /// A well took the gesture on the event that began it, which every
    /// well sees in turn.
    took_start: bool,
}

/// Which well, if any, the current scroll gesture belongs to; shared by
/// all the wells of a chat.
#[derive(Clone, Default)]
pub(super) struct Latch(Rc<RefCell<Inner>>);

impl Latch {
    /// Moves `handle` by `event` if the gesture belongs to it. Says
    /// whether the gesture does, so that the transcript must not see the
    /// event, and whether the well moved. Runs before the transcript's own
    /// handling, for every well.
    pub(super) fn capture(
        &self,
        key: &Key,
        handle: &ScrollHandle,
        event: &ScrollEvent,
        window: &Window,
    ) -> Option<bool> {
        // Wheel notches have no gesture to latch.
        if !event.delta.precise() {
            return None;
        }
        let delta = event
            .delta
            .pixel_delta(window.line_height(), handle.bounds().size);
        let mut inner = self.0.borrow_mut();
        if event.touch_phase == TouchPhase::Started {
            if !inner.took_start {
                inner.state = State::Undecided {
                    origin: event.position,
                };
            }
        } else {
            inner.took_start = false;
        }
        match inner.state {
            State::Well(ref latched) if latched == key => Some(scroll(handle, delta)),
            State::Undecided { origin }
                if handle.bounds().contains(&origin) && delta != Point::default() =>
            {
                if scroll(handle, delta) {
                    inner.state = State::Well(key.clone());
                    inner.took_start = event.touch_phase == TouchPhase::Started;
                    Some(true)
                } else {
                    inner.state = State::Outer;
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether a gesture, which no well took, is under way: the transcript
    /// keeps it, even over a well.
    pub(super) fn held_by_transcript(&self, event: &ScrollEvent) -> bool {
        event.delta.precise() && !matches!(self.0.borrow().state, State::Idle)
    }
}

/// Moves `handle` by `delta` along the axis `delta` moves most on, and
/// says whether it moved.
pub(super) fn scroll(handle: &ScrollHandle, delta: Point<Pixels>) -> bool {
    let old = handle.offset();
    let max = handle.max_offset();
    let new = if delta.x.abs() > delta.y.abs() {
        point((old.x + delta.x).clamp(-max.x, px(0.)), old.y)
    } else {
        point(old.x, (old.y + delta.y).clamp(-max.y, px(0.)))
    };
    let moved = new != old;
    if moved {
        handle.set_offset(new);
    }
    moved
}
