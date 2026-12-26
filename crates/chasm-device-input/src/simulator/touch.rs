//! Fingers on the screen, one gesture at a time.
//!
//! The device has one digitizer, so two sources of touches would be mixed into
//! one nonsensical gesture. Each source has a [`TouchStream`], and the one
//! that touches last has the screen: the other's fingers are lifted first and
//! its later moves fail.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::error::{Result, SimulatorError};
use super::hid::Hid;
use super::{Link, lock};
use crate::geometry::{Edge, Point, Screen};
use crate::input::Contacts;

/// The device reads its digitizer once in this time and drops all but the first
/// event of it, so a fast finger would come to rest short of where it stopped.
const FRAME: Duration = Duration::from_millis(16);
/// Fingers rest once they haven't moved for this long. iOS hears nothing of
/// fingers that keep still, unlike from a real screen, and would take them to
/// be as fast as they last were: a scroll that was held still flies on when
/// they are lifted.
const REST: Duration = Duration::from_millis(40);
/// So the device is told of a move this small, in points, and of the way back.
const TREMBLE: f64 = 0.34;
/// How long a touch may wait to learn which way the screen is turned, which
/// takes about 1 ms.
const SCREEN_LIMIT: Duration = Duration::from_millis(250);

/// The gesture in progress.
#[derive(Clone, Copy, Debug)]
pub(super) struct Touch {
    id: u64,
    /// The screen when the gesture began, which its later points are on too
    /// even if the interface turns meanwhile.
    screen: Screen,
    contacts: Contacts,
    /// Where the device was last told they are.
    told: Contacts,
    edge: Option<Edge>,
    /// When the device was last told where the fingers are.
    sent: Instant,
    /// The fingers have moved since.
    moved: bool,
    /// A thread runs [`pace`] for the gesture.
    paced: bool,
}

impl Touch {
    pub(super) fn lift(self, hid: &Hid) {
        let fingers = |contacts| matches!(contacts, Contacts::Two(..));
        // All that the device knows of are lifted, and no others.
        let lifted = match fingers(self.contacts) == fingers(self.told) {
            true => self.contacts,
            false => self.told,
        };
        hid.touch_up(&self.screen, lifted, self.edge);
    }

    fn send_move(&mut self, hid: &Hid) {
        self.moved = false;
        self.tell(hid, self.contacts);
    }

    fn tell(&mut self, hid: &Hid, contacts: Contacts) {
        hid.touch_move(&self.screen, contacts, self.edge);
        self.told = contacts;
        self.sent = Instant::now();
    }
}

fn trembled(contacts: Contacts) -> Contacts {
    let aside = |at: Point| Point::new(at.x + TREMBLE, at.y);
    match contacts {
        Contacts::One(a) => Contacts::One(aside(a)),
        Contacts::Two(a, b) => Contacts::Two(aside(a), aside(b)),
    }
}

/// Sends where gesture `id` has got to in every frame, until its fingers rest.
fn pace(link: Arc<Link>, id: u64) {
    thread::spawn(move || {
        let mut trembles = false;
        loop {
            thread::sleep(FRAME);
            let input = &mut *lock(&link.input);
            let (Some(hid), Some(touch)) = (&input.hid, &mut input.fingers.down) else {
                return;
            };
            if touch.id != id {
                return;
            }
            let since = touch.sent.elapsed();
            if touch.moved {
                trembles = false;
                if since >= FRAME {
                    touch.send_move(hid);
                }
            } else if trembles {
                touch.send_move(hid);
                touch.paced = false;
                return;
            } else if since >= REST {
                trembles = true;
                touch.tell(hid, trembled(touch.contacts));
            }
        }
    });
}

#[derive(Debug, Default)]
pub(super) struct Fingers {
    down: Option<Touch>,
    /// How many gestures there have been.
    gestures: u64,
}

impl Fingers {
    pub(super) fn take(&mut self) -> Option<Touch> {
        self.down.take()
    }

    /// With nothing down, since the connection it went through is gone.
    pub(super) fn forgotten(self) -> Self {
        Self { down: None, ..self }
    }
}

/// Touches from one source. Dropping it lifts its fingers.
#[derive(Debug)]
pub struct TouchStream {
    link: Arc<Link>,
    /// Its gesture, by [`Touch::id`].
    gesture: Option<u64>,
}

impl TouchStream {
    pub(super) fn new(link: Arc<Link>) -> Self {
        Self {
            link,
            gesture: None,
        }
    }

    /// Puts one or two fingers down, ending any gesture in progress. `edge`
    /// makes it a system gesture from that edge.
    pub fn down(&mut self, contacts: Contacts, edge: Option<Edge>) -> Result<()> {
        let screen = self.link.screen(SCREEN_LIMIT)?;
        let mut input = lock(&self.link.input);
        let earlier = input.fingers.take();
        let hid = input.hid(&self.link.device)?;
        if let Some(earlier) = earlier {
            earlier.lift(hid);
        }
        hid.touch_down(&screen, contacts, edge);
        input.fingers.gestures += 1;
        let id = input.fingers.gestures;
        input.fingers.down = Some(Touch {
            id,
            screen,
            contacts,
            told: contacts,
            edge,
            sent: Instant::now(),
            moved: false,
            paced: false,
        });
        self.gesture = Some(id);
        Ok(())
    }

    /// Moves the fingers. Moves may come at any rate: the device gets the
    /// latest of each frame. A second finger may join, and either may leave.
    pub fn move_to(&mut self, contacts: Contacts) -> Result<()> {
        let link = Arc::clone(&self.link);
        self.continue_with(|hid, touch| {
            touch.contacts = contacts;
            touch.moved = true;
            if touch.sent.elapsed() >= FRAME {
                touch.send_move(hid);
            }
            if !touch.paced {
                touch.paced = true;
                pace(link, touch.id);
            }
            true
        })
    }

    /// Lifts the fingers where they are.
    pub fn up(&mut self) -> Result<()> {
        let result = self.continue_with(|hid, touch| {
            touch.lift(hid);
            false
        });
        self.gesture = None;
        result
    }

    /// Runs `send` on this stream's gesture, which goes on if it says so.
    fn continue_with(&mut self, send: impl FnOnce(&Hid, &mut Touch) -> bool) -> Result<()> {
        let id = self.gesture.ok_or(SimulatorError::NoTouch)?;
        let mut input = lock(&self.link.input);
        let Some(mut touch) = input.fingers.down.filter(|t| t.id == id) else {
            self.gesture = None;
            return Err(SimulatorError::TouchTaken);
        };
        // Never reconnects: a new connection knows nothing of the gesture.
        let alive = input.hid.as_ref().filter(|h| h.is_valid());
        let goes_on = alive.map(|hid| send(hid, &mut touch));
        input.fingers.down = (goes_on == Some(true)).then_some(touch);
        if goes_on.is_none() {
            self.gesture = None;
            return Err(SimulatorError::TouchLost);
        }
        Ok(())
    }
}

impl Drop for TouchStream {
    fn drop(&mut self) {
        if self.gesture.is_some() {
            // Nothing is left to lift if it fails.
            let _ = self.up();
        }
    }
}
