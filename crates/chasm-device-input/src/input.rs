//! Input events, and the gestures made of them.

use std::time::Duration;

use crate::geometry::{Edge, Point, Rect, Screen};
use crate::keys::{Button, Key};
use crate::tree::ElementRef;

/// The fingers on the screen. The simulator's digitizer takes at most two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Contacts {
    One(Point),
    Two(Point, Point),
}

/// The way the device is held. Whether the interface follows is up to the app;
/// [`Screen::rotation`] says what it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Orientation {
    Portrait,
    PortraitUpsideDown,
    /// Turned a quarter counterclockwise.
    LandscapeLeft,
    /// Turned a quarter clockwise.
    LandscapeRight,
}

/// One thing done to the device.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    TouchDown {
        contacts: Contacts,
        /// Set for a system edge gesture.
        edge: Option<Edge>,
    },
    TouchMove(Contacts),
    TouchUp,
    KeyDown(Key),
    KeyUp(Key),
    ButtonDown(Button),
    ButtonUp(Button),
    /// Text for whichever field has the keyboard.
    Text(String),
    /// Replaces what a field holds without the keyboard.
    SetValue {
        element: ElementRef,
        text: String,
    },
    Rotate(Orientation),
}

/// An event and how long to wait after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub event: InputEvent,
    pub then: Duration,
}

/// The way a finger moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// How long a finger stays down in a tap: well above one frame, so no app
/// misses it, and well below a long press.
const TAP_HOLD: Duration = Duration::from_millis(40);
/// One frame at 60 Hz, the rate the digitizer is read at.
const FRAME: Duration = Duration::from_millis(16);
const BUTTON_HOLD: Duration = Duration::from_millis(60);
const KEY_HOLD: Duration = Duration::from_millis(4);
const SWIPE_TIME: Duration = Duration::from_millis(200);
/// Between the taps of a double tap. Apps take them as one for about 300 ms.
const TAP_GAP: Duration = Duration::from_millis(90);

fn step(event: InputEvent, then: Duration) -> Step {
    Step { event, then }
}

pub fn tap(at: Point) -> Vec<Step> {
    press(at, TAP_HOLD)
}

/// A tap held for `hold`.
pub fn press(at: Point, hold: Duration) -> Vec<Step> {
    let down = InputEvent::TouchDown {
        contacts: Contacts::One(at),
        edge: None,
    };
    vec![step(down, hold), step(InputEvent::TouchUp, Duration::ZERO)]
}

/// Two taps as one.
pub fn double_tap(at: Point) -> Vec<Step> {
    let mut steps = tap(at);
    if let Some(up) = steps.last_mut() {
        up.then = TAP_GAP;
    }
    steps.extend(tap(at));
    steps
}

/// Has the fingers rest for `hold` before their first move and for `rest`
/// before they are lifted, so that nothing flies on.
pub fn resting(mut steps: Vec<Step>, hold: Duration, rest: Duration) -> Vec<Step> {
    if let Some(down) = steps.first_mut() {
        down.then = down.then.max(hold);
    }
    let last = steps.len().checked_sub(2);
    if let Some(last) = last.and_then(|i| steps.get_mut(i)) {
        last.then += rest;
    }
    steps
}

/// Moves from `start` to `end` over `time`, one move a frame.
fn glide(time: Duration, edge: Option<Edge>, at: impl Fn(f64) -> Contacts) -> Vec<Step> {
    let moves = (time.as_millis() / FRAME.as_millis()).max(2) as u32;
    let mut steps = vec![step(
        InputEvent::TouchDown {
            contacts: at(0.0),
            edge,
        },
        FRAME,
    )];
    steps.extend((1..=moves).map(|i| {
        let contacts = at(f64::from(i) / f64::from(moves));
        step(InputEvent::TouchMove(contacts), time / moves)
    }));
    steps.push(step(InputEvent::TouchUp, Duration::ZERO));
    steps
}

pub fn drag(from: Point, to: Point, time: Duration) -> Vec<Step> {
    glide(time, None, |f| Contacts::One(from.toward(to, f)))
}

/// A drag of a slider's thumb, which is slow until the slider has taken it:
/// how far the finger goes before that is lost to the thumb.
pub fn slide(from: Point, to: Point, time: Duration) -> Vec<Step> {
    /// iOS takes a finger to drag after about 10 points.
    const TAKEN: f64 = 14.0;
    const SLOW: Duration = Duration::from_millis(240);
    let way = (to.x - from.x).hypot(to.y - from.y);
    if way <= TAKEN {
        return drag(from, to, time);
    }
    let taken = from.toward(to, TAKEN / way);
    let mut steps = drag(from, taken, SLOW);
    steps.pop();
    steps.extend(drag(taken, to, time).into_iter().skip(1));
    steps
}

/// A quick swipe through the middle of `area`.
pub fn swipe(area: Rect, direction: Direction) -> Vec<Step> {
    const REACH: f64 = 0.35;
    let center = area.center();
    let (dx, dy) = match direction {
        Direction::Up => (0.0, -area.height * REACH),
        Direction::Down => (0.0, area.height * REACH),
        Direction::Left => (-area.width * REACH, 0.0),
        Direction::Right => (area.width * REACH, 0.0),
    };
    let from = Point::new(center.x - dx, center.y - dy);
    let to = Point::new(center.x + dx, center.y + dy);
    drag(from, to, SWIPE_TIME)
}

/// Fast enough to go home from the bottom of an iPad. A swipe of 200 ms over
/// the same way opened the app switcher in a quarter of the tries.
const EDGE_SWIPE_TIME: Duration = Duration::from_millis(120);

/// A swipe in from the middle of an edge to the middle of the screen, which
/// the system takes as its own gesture.
pub fn edge_swipe(screen: &Screen, edge: Edge) -> Vec<Step> {
    let size = screen.size();
    let middle = screen.bounds().center();
    let from = match edge {
        Edge::Top => Point::new(middle.x, 0.0),
        Edge::Bottom => Point::new(middle.x, size.height - 1.0),
        Edge::Left => Point::new(0.0, middle.y),
        Edge::Right => Point::new(size.width - 1.0, middle.y),
    };
    glide(EDGE_SWIPE_TIME, Some(edge), |f| {
        Contacts::One(from.toward(middle, f))
    })
}

const PINCH_TIME: Duration = Duration::from_millis(600);
/// How long the fingers of a pinch rest before they are lifted.
const PINCH_REST: Duration = Duration::from_millis(120);
/// How far each finger of a pinch is from the middle where they are widest
/// apart, in points: far enough for apps to take it, and not so far that they
/// reach what is around.
const PINCH_REACH: std::ops::RangeInclusive<f64> = 120.0..=180.0;
/// How far each finger goes before two are taken for a pinch, in points. The
/// scale counts from there. It is about 12 where a view scrolls and 6 where
/// an app has a gesture of its own, which can't be told apart from outside.
const PINCH_TAKEN: f64 = 9.0;
/// How near the middle a finger begins at least.
const PINCH_NEAR: f64 = 8.0;
/// How far they stay from the edges of the screen, which are the system's.
const PINCH_MARGIN: f64 = 24.0;

/// Two fingers moving apart (`scale` above 1) or together about the middle of
/// `area`. They stay inside it unless it is too small for a pinch, and then
/// on the screen, for which their middle may have to move.
pub fn pinch(screen: &Screen, area: Rect, scale: f64) -> Vec<Step> {
    let bounds = screen.bounds();
    let slant = std::f64::consts::FRAC_1_SQRT_2;
    let within = |width: f64, height: f64, (x, y): (f64, f64)| {
        let along = |side: f64, part: f64| if part > 0.0 { side / part } else { f64::MAX };
        along(width, x).min(along(height, y))
    };
    let inside = |way| within(area.width * 0.45, area.height * 0.45, way).min(*PINCH_REACH.end());
    // Across, unless there is more room along the area.
    let mut way = (slant, slant);
    for straight in [(1.0, 0.0), (0.0, 1.0)] {
        if inside(straight) > inside(way) {
            way = straight;
        }
    }
    let (half_width, half_height) = (
        (bounds.width / 2.0 - PINCH_MARGIN).max(1.0),
        (bounds.height / 2.0 - PINCH_MARGIN).max(1.0),
    );
    let room = within(half_width, half_height, way);
    let widest = inside(way).max(*PINCH_REACH.start()).min(room);
    let middle = |at: f64, half: f64, part: f64, side: f64| {
        let free = half - widest * part;
        at.clamp(side / 2.0 - free, side / 2.0 + free)
    };
    let center = area.center();
    let center = Point::new(
        middle(center.x, half_width, way.0, bounds.width),
        middle(center.y, half_height, way.1, bounds.height),
    );
    let (from, to) = if scale >= 1.0 {
        ((widest / scale - PINCH_TAKEN).max(PINCH_NEAR), widest)
    } else {
        (widest, ((widest - PINCH_TAKEN) * scale).max(PINCH_NEAR))
    };
    let steps = glide(PINCH_TIME, None, |f| {
        let reach = from + (to - from) * f;
        let (dx, dy) = (reach * way.0, reach * way.1);
        Contacts::Two(
            Point::new(center.x - dx, center.y - dy),
            Point::new(center.x + dx, center.y + dy),
        )
    });
    resting(steps, Duration::ZERO, PINCH_REST)
}

/// Presses `key` with `modifiers` held.
pub fn chord(modifiers: &[Key], key: Key) -> Vec<Step> {
    let down = |&k: &Key| step(InputEvent::KeyDown(k), KEY_HOLD);
    let up = |&k: &Key| step(InputEvent::KeyUp(k), KEY_HOLD);
    modifiers
        .iter()
        .map(down)
        .chain([down(&key), up(&key)])
        .chain(modifiers.iter().rev().map(up))
        .collect()
}

pub fn button(button: Button) -> Vec<Step> {
    vec![
        step(InputEvent::ButtonDown(button), BUTTON_HOLD),
        step(InputEvent::ButtonUp(button), Duration::ZERO),
    ]
}

/// Empties the field that has the keyboard, with shortcuts that are the same
/// on every keyboard layout: to the end, select to the start, delete. `pause`
/// is how long each takes to have its effect.
pub fn clear_field(pause: Duration) -> Vec<Step> {
    let shortcuts = [
        chord(&[Key::COMMAND], Key::DOWN),
        chord(&[Key::SHIFT, Key::COMMAND], Key::UP),
        chord(&[], Key::BACKSPACE),
    ];
    let mut steps = Vec::new();
    for shortcut in shortcuts {
        steps.extend(shortcut);
        if let Some(last) = steps.last_mut() {
            last.then += pause;
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::screen;

    /// Every gesture must leave nothing held down.
    fn assert_released(steps: &[Step]) {
        let (mut touching, mut keys) = (false, Vec::new());
        for s in steps {
            match &s.event {
                InputEvent::TouchDown { .. } => {
                    assert!(!touching);
                    touching = true;
                }
                InputEvent::TouchMove(_) => assert!(touching),
                InputEvent::TouchUp => touching = false,
                InputEvent::KeyDown(k) => keys.push(*k),
                InputEvent::KeyUp(k) => keys.retain(|held| held != k),
                _ => {}
            }
        }
        assert!(!touching && keys.is_empty());
    }

    #[test]
    fn gestures_release_what_they_press() {
        let area = Rect::new(0.0, 0.0, 200.0, 300.0);
        let p = Point::new(5.0, 5.0);
        for steps in [
            tap(p),
            press(p, Duration::from_secs(1)),
            drag(p, Point::new(9.0, 9.0), Duration::ZERO),
            swipe(area, Direction::Left),
            edge_swipe(&screen(), Edge::Bottom),
            double_tap(p),
            resting(drag(p, Point::new(9.0, 9.0), FRAME), FRAME, FRAME),
            pinch(&screen(), area, 2.0),
            clear_field(Duration::ZERO),
        ] {
            assert_released(&steps);
        }
    }

    #[test]
    fn a_drag_ends_exactly_where_asked_and_takes_its_time() {
        let to = Point::new(100.0, 50.0);
        let steps = drag(Point::new(0.0, 0.0), to, Duration::from_millis(320));
        assert_eq!(
            steps[steps.len() - 2].event,
            InputEvent::TouchMove(Contacts::One(to))
        );
        let total: Duration = steps.iter().map(|s| s.then).sum();
        assert_eq!(total, Duration::from_millis(320) + FRAME);
    }

    #[test]
    fn a_drag_rests_where_it_begins_and_where_it_ends() {
        let ms = Duration::from_millis;
        let (from, to) = (Point::new(0.0, 0.0), Point::new(100.0, 50.0));
        let steps = resting(drag(from, to, ms(320)), ms(600), ms(150));
        assert_eq!(steps[0].then, ms(600));
        let [.., last, up] = &steps[..] else { panic!() };
        assert_eq!(last.event, InputEvent::TouchMove(Contacts::One(to)));
        assert!(last.then >= ms(150));
        assert_eq!(up.event, InputEvent::TouchUp);
    }

    /// Where the fingers of a pinch begin and where they end.
    fn ends(steps: &[Step]) -> [(Point, Point); 2] {
        let at = |s: &Step| match s.event {
            InputEvent::TouchDown {
                contacts: Contacts::Two(a, b),
                ..
            }
            | InputEvent::TouchMove(Contacts::Two(a, b)) => (a, b),
            _ => panic!("not two fingers"),
        };
        [at(&steps[0]), at(&steps[steps.len() - 2])]
    }

    #[test]
    fn a_pinch_scales_the_distance_from_where_ios_takes_it() {
        let apart = |(a, b): (Point, Point)| (b.x - a.x).hypot(b.y - a.y);
        for (scale, taken) in [(2.0, 18.0), (5.0, 18.0), (0.5, -18.0), (0.2, -18.0)] {
            let area = Rect::new(50.0, 100.0, 300.0, 300.0);
            let [from, to] = ends(&pinch(&screen(), area, scale));
            let ratio = apart(to) / (apart(from) + taken);
            assert!((ratio - scale).abs() < 1e-9, "{ratio}");
            for at in [from.0, from.1, to.0, to.1] {
                assert!(area.contains(at), "{at:?}");
            }
        }
    }

    #[test]
    fn a_pinch_on_something_small_is_as_wide_as_apps_need() {
        let bounds = screen().bounds();
        for (x, y) in [(200.0, 300.0), (0.0, 0.0), (380.0, 790.0), (10.0, 400.0)] {
            let [(a, b), _] = ends(&pinch(&screen(), Rect::new(x, y, 20.0, 10.0), 0.5));
            assert!((b.x - a.x).hypot(b.y - a.y) >= 239.0, "{a:?} {b:?}");
            for at in [a, b] {
                let inner = at.x >= 23.9
                    && at.y >= 23.9
                    && at.x <= bounds.width - 23.9
                    && at.y <= bounds.height - 23.9;
                assert!(inner, "{at:?}");
            }
        }
        // Along a row, both fingers are on it.
        let row = Rect::new(0.0, 300.0, 400.0, 44.0);
        let [(a, b), _] = ends(&pinch(&screen(), row, 0.5));
        assert!(row.contains(a) && row.contains(b), "{a:?} {b:?}");
    }
}
