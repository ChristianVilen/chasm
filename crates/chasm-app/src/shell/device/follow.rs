//! What is done on a device, told from the records of its journal: the words
//! for it, and what shows of it on the picture. The pane follows the device
//! live by this, and looks back by the same.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use chasm_device_protocol::journal::{ActionNote, Entry};
use chasm_device_protocol::{
    ActionResult, Actor, Aim, Appearance, Button, Delivered, Doing, Expected, InputEvent, Outside,
    Permission, Point, Rect, Side, Step, StepPart, Stop, Target, TouchPhase, shown_link,
};
use gpui::SharedString;

pub(super) const MS: u64 = 1_000_000;
/// How long a finger's mark and the outline of what it touched stay once it
/// is lifted, and the trail it left.
const LIFTED: u64 = 700 * MS;
const TRAIL: u64 = 1000 * MS;
/// How long the mark of where a finger is about to touch takes to a new place.
const GLIDE: u64 = 200 * MS;
/// How long before its touch the target of an action that is looked back at
/// shows. It begins with finding that.
const AHEAD: u64 = 1500 * MS;
/// How far a finger goes in more than a tap, and between two points kept of
/// its way, in the device's points.
pub(super) const STILL: f32 = 12.;
const APART: f32 = 3.;
/// Deeds kept. Of more, the oldest go.
const MAX_DEEDS: usize = 5000;
/// Deeds that may show at one time, the last one's marks still going.
const TOGETHER: usize = 4;
/// What an element without a name in a list is called.
const ROW: &str = "a row";

/// Something that is or was done on the device by one command.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Deed {
    pub id: u128,
    pub actor: Actor,
    pub began: u64,
    pub ended: Option<u64>,
    act: Act,
    /// What it is done to.
    name: Option<String>,
    typed: Option<Typed>,
    expected: Option<Expected>,
    met: Option<bool>,
    /// Why it couldn't be done.
    not_done: Option<String>,
    /// What isn't as it was to be, although it was done.
    unsure: Option<String>,
    result: Option<ActionResult>,
    aims: Vec<(u64, Aim)>,
    traces: Vec<Trace>,
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Tap,
    Hold,
    Type,
    Press(Option<String>),
    Scroll(Side),
    Swipe(Option<Side>),
    Back,
    Rotate,
    Open(String),
    Launch(String),
    /// The user's launch of what was launched before, as the pane's is.
    Relaunch(String),
    Wait,
    DoubleTap,
    /// To something with a name, or not.
    Drag(Option<String>),
    Pinch {
        out: bool,
    },
    /// Something done to the device by another way than input, in each
    /// [`Tense`], and to what.
    Set([&'static str; 3], String),
}

#[derive(Clone, Debug, PartialEq)]
enum Typed {
    Text(String),
    Private,
}

/// The way of a finger.
#[derive(Clone, Debug, PartialEq)]
struct Trace {
    finger: u8,
    down: u64,
    up: Option<u64>,
    path: Vec<(u64, Point)>,
}

impl Trace {
    fn upto(&self, t: u64) -> &[(u64, Point)] {
        &self.path[..self.path.partition_point(|(at, _)| *at <= t).max(1)]
    }

    /// The way it went by `t`, unless it stayed where it was.
    fn trail(&self, t: u64, strength: f32) -> Option<Shape> {
        let path = self.upto(t);
        let went = path.iter().any(|(_, p)| distance(*p, path[0].1) > STILL);
        (strength > 0. && went).then(|| Shape::Trail {
            path: path.iter().map(|(_, at)| *at).collect(),
            strength,
        })
    }

    /// When it was lifted, if a finger whose end nobody told was at `ended`:
    /// without that, where it moved last.
    fn gone(&self, ended: Option<u64>) -> u64 {
        let last = self.path.last().map_or(self.down, |(at, _)| *at);
        self.up.or(ended).unwrap_or(last)
    }

    /// From when to when it shows, if a finger whose end nobody told was
    /// lifted at `ended`.
    fn lasted(&self, ended: Option<u64>) -> (u64, u64) {
        (self.down, self.gone(ended) + TRAIL.max(LIFTED))
    }
}

/// Where an agent was from a time on.
#[derive(Clone, Copy, Debug)]
struct Spot {
    since: u64,
    at: Point,
    /// By a finger, and not only about to be.
    touched: bool,
}

/// How what is said of a deed is meant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tone {
    #[default]
    Plain,
    Good,
    Bad,
}

/// A line in which what it is about stands out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Say {
    pub before: SharedString,
    pub name: SharedString,
    pub after: SharedString,
    /// What it goes to, which stands out as well.
    pub end: SharedString,
    pub tone: Tone,
    /// Why it couldn't be done, for where there is room.
    pub why: Option<SharedString>,
}

impl Say {
    pub fn thinking() -> Self {
        Self {
            before: "Thinking…".into(),
            ..Self::default()
        }
    }

    /// The same with each name in at most `most` characters.
    fn cut(&self, most: usize) -> Self {
        let name = |name: &SharedString| match name.starts_with('“') {
            true => shortened(name, most).into(),
            false => cut(name, most).into(),
        };
        Self {
            name: name(&self.name),
            end: name(&self.end),
            ..self.clone()
        }
    }

    /// Itself, then with ever shorter names if words come after one that a
    /// long name would push out, and without why it failed where that has no
    /// room.
    pub fn shorter(&self) -> Vec<Self> {
        let mut all = vec![self.clone()];
        if !self.after.is_empty() || self.why.is_some() {
            all.extend([24, 16, 10].map(|most| self.cut(most)));
        }
        if self.why.is_some() {
            let why = None;
            all.extend(
                Self {
                    why,
                    ..self.clone()
                }
                .shorter(),
            );
        }
        all
    }

    pub fn whole(&self) -> String {
        format!("{}{}{}{}", self.before, self.name, self.after, self.end)
    }
}

/// Something that shows over the picture, in the device's points.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shape {
    /// What is touched, just was, or is about to be.
    Outline { frame: Rect, strength: f32 },
    /// A finger that is down, or just was.
    Finger {
        at: Point,
        strength: f32,
        /// How much of a long press is over.
        held: Option<f32>,
    },
    /// Round a finger's mark: it is there for the second time, in a double
    /// tap.
    Again { at: Point, strength: f32 },
    /// The way a finger went.
    Trail { path: Vec<Point>, strength: f32 },
    /// Where a finger is about to touch.
    Rest { at: Point },
}

/// What to show of a time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Look {
    pub t: u64,
    /// What comes next is known too: a target shows from the beginning of its
    /// action, where stepping stops.
    pub back: bool,
    /// Nothing moves or fades.
    pub still: bool,
}

/// What was done, in order.
#[derive(Clone, Debug, Default)]
pub(super) struct Deeds {
    all: Vec<Arc<Deed>>,
    /// The deeds that actions under way are part of, and whether each only
    /// waits.
    parts: HashMap<u128, (u128, bool)>,
    /// When control changed last.
    changed: Option<u64>,
    /// The ways of fingers that were part of no command, as the user's are.
    own: Vec<Trace>,
}

impl Deeds {
    /// Takes in what was recorded at `t`. The deed that changed with it.
    pub fn note(&mut self, t: u64, entry: &Entry) -> Option<Arc<Deed>> {
        let id = match entry {
            Entry::Step(Step { id, actor, part }) => {
                if let StepPart::Began { doing } = part {
                    let (act, name) = Act::of(doing);
                    self.begin(t, *id, actor, act, name);
                    return self.all.last().cloned();
                }
                let deed = self.get_mut(*id)?;
                match part {
                    StepPart::Awaits { expected } => deed.expected = Some(expected.clone()),
                    StepPart::Ended {
 met,
 not_done,
 unsure,
 } => {
                        deed.met = *met;
                        deed.not_done.clone_from(not_done);
                        deed.unsure.clone_from(unsure);
                        deed.ended = Some(t);
                    }
                    StepPart::Began { .. } => {}
                }
                *id
            }
            Entry::ActionStarted {
                id,
                actor,
                action,
                step,
            } => {
                let waits = matches!(action, ActionNote::Wait { .. });
                let of = step.filter(|step| self.get_mut(*step).is_some());
                self.parts.insert(*id, (of.unwrap_or(*id), waits));
                if of.is_none() {
                    let (act, name) = Act::noted(action);
                    self.begin(t, *id, actor, act, name);
                }
                of.unwrap_or(*id)
            }
            Entry::Aimed { action, aim } => {
                let (id, _) = *self.parts.get(action)?;
                let deed = self.get_mut(id)?;
                // Its button is named after where that goes, or "Back".
                if deed.name.is_none() && deed.act != Act::Back {
                    deed.name = aim.element.clone().map(Target::Element).and_then(called);
                }
                deed.aims.push((t, aim.clone()));
                id
            }
            Entry::Input {
                action: Some(action),
                event,
                error: None,
                ..
            } => {
                let (id, _) = *self.parts.get(action)?;
                self.get_mut(id)?.input(t, event);
                id
            }
            Entry::Input {
                action: None,
                event:
                    InputEvent::Touch {
                        finger, phase, at, ..
                    },
                error,
                ..
                // A lift that went wrong is the end of it all the same.
            } if error.is_none() || matches!(phase, TouchPhase::Up | TouchPhase::Cancel) => {
                if self.own.len() >= MAX_DEEDS {
                    self.own.drain(..MAX_DEEDS / 4);
                }
                trace(&mut self.own, t, *finger, *phase, *at);
                return None;
            }
            Entry::SecureInput {
                action: Some(action),
                ..
            } => {
                let (id, _) = *self.parts.get(action)?;
                let deed = self.get_mut(id)?;
                if deed.act == Act::Type {
                    deed.typed = Some(Typed::Private);
                }
                id
            }
            Entry::ActionFinished { id: action, result } => {
                let (id, waits) = self.parts.remove(action)?;
                let deed = self.get_mut(id)?;
                let whole = id == *action;
                // A wait within a step is chasmd's own, called off once what
                // it is for has come.
                let own = !whole && waits && (result.stop.ran_its_course());
                let over = waits && result.stop == Stop::Cancelled;
                if !own && !over {
                    let mut result = (**result).clone();
                    result.diff = Default::default();
                    deed.result = Some(result);
                }
                if whole {
                    deed.ended = Some(t);
                }
                id
            }
            Entry::Control { from, .. } => {
                self.changed = Some(t);
                if let Some(from) = from {
                    self.end_of(t, from);
                }
                return None;
            }
            _ => return None,
        };
        self.all.iter().rfind(|d| d.id == id).cloned()
    }

    fn get_mut(&mut self, id: u128) -> Option<&mut Deed> {
        (self.all.iter_mut().rfind(|d| d.id == id)).map(Arc::make_mut)
    }

    /// Ends what `actor` was at, whose end nobody told.
    fn end_of(&mut self, t: u64, actor: &Actor) {
        let from = self.recent(self.all.len());
        for deed in &mut self.all[from..] {
            if deed.ended.is_none() && deed.actor.same_holder(actor) {
                Arc::make_mut(deed).ended = Some(t);
            }
        }
    }

    fn begin(&mut self, t: u64, id: u128, actor: &Actor, act: Act, name: Option<String>) {
        self.end_of(t, actor);
        let again = |app: &str| {
            (self.all.iter())
                .any(|d| matches!(&d.act, Act::Launch(a) | Act::Relaunch(a) if a == app))
        };
        let act = match act {
            Act::Launch(app) if *actor == Actor::User && again(&app) => Act::Relaunch(app),
            act => act,
        };
        if self.all.len() >= MAX_DEEDS {
            self.all.drain(..MAX_DEEDS / 4);
        }
        self.all.push(Arc::new(Deed {
            id,
            actor: actor.clone(),
            began: t,
            ended: None,
            act,
            name,
            typed: None,
            expected: None,
            met: None,
            not_done: None,
            unsure: None,
            result: None,
            aims: Vec::new(),
            traces: Vec::new(),
        }));
    }

    /// Where the last [`TOGETHER`] deeds of the first `upto` begin, with what
    /// the user set meanwhile among them.
    fn recent(&self, upto: usize) -> usize {
        let deeds = self.all[..upto].iter().enumerate().rev();
        let mut counted = deeds.filter(|(_, d)| !d.is_aside());
        counted.nth(TOGETHER - 1).map_or(0, |(n, _)| n)
    }

    /// The last thing that `actor` did.
    pub fn last_of(&self, actor: &Actor) -> Option<&Deed> {
        let last = self.all.iter().rfind(|d| !d.is_aside())?;
        last.actor.same_holder(actor).then_some(last)
    }

    /// When control changed last.
    pub fn changed(&self) -> Option<u64> {
        self.changed
    }

    /// What shows over the picture, the lowest first, and whether that is
    /// about to be otherwise by itself.
    pub fn shapes(&self, look: Look) -> (Vec<Shape>, bool) {
        let Look { t, back, still, .. } = look;
        let upto = self.all.partition_point(|d| d.began <= t);
        let mut shapes = Vec::new();
        let moves = Cell::new(false);
        let mut is_down = false;
        // The other finger of a pinch, which leaves no mark behind.
        let mut others = Vec::new();
        let mut fingers = Vec::new();
        // Marks tell of one action: the next one may show another screen, so
        // nothing is left of them once it begins.
        let newest = (self.all[..upto].iter().rfind(|d| !d.is_aside()))
            .filter(|d| d.actor != Actor::User)
            .filter(|d| d.ended.is_none_or(|ended| ended > self.touched_by(t)));
        if let Some(deed) = newest {
            let fading = |since: u64, takes: u64| {
                let age = t.saturating_sub(since) as f32 / takes as f32;
                moves.set(moves.get() || age < 1.);
                match still {
                    true => f32::from(u8::from(age < 1.)),
                    false => (1. - age).max(0.),
                }
            };
            if let Some((aimed, aim)) = deed.aim(t, back)
                && let Some(frame) = aim.frame
            {
                let touch = (deed.traces.iter())
                    .filter(|trace| trace.down >= aimed && trace.down <= t)
                    .max_by_key(|trace| trace.up.unwrap_or(u64::MAX));
                let gone = touch.map_or(deed.ended, |touch| {
                    // What is dragged away isn't there anymore.
                    let is_out = |(_, p): &&(u64, Point)| !frame.contains(*p);
                    let left = touch.path.iter().find(is_out).map(|(at, _)| *at);
                    let left = left.filter(|_| matches!(deed.act, Act::Drag(_)));
                    left.into_iter().chain(touch.up).min()
                });
                let strength = (gone.filter(|gone| *gone <= t)).map_or(1., |g| fading(g, LIFTED));
                if strength > 0. {
                    shapes.push(Shape::Outline { frame, strength });
                }
            }
            if let (Act::Pinch { .. }, Some((aimed, aim))) = (&deed.act, deed.aim(t, back))
                && let Some(at) = aim.second
                && !(deed.traces.iter()).any(|trace| trace.down >= aimed && trace.down <= t)
                && deed.ended.is_none_or(|ended| ended > t)
            {
                others.push(Shape::Rest { at });
            }
            let known = deed.traces.partition_point(|trace| trace.down <= t);
            // Stepping stops where a deed begins, and nothing goes on from
            // there by itself: what fingers are about to do shows at once.
            if known == 0 && back && still && deed.aim(t, back).is_some() {
                let whole = |trace: &Trace| trace.trail(u64::MAX, 1.);
                shapes.extend(deed.traces.iter().filter_map(whole));
                if let (Act::DoubleTap, [_, second, ..]) = (&deed.act, &deed.traces[..]) {
                    let at = second.path[0].1;
                    shapes.push(Shape::Again { at, strength: 1. });
                }
            }
            for (n, trace) in deed.traces[..known].iter().enumerate() {
                // The second tap of two takes the place of the first.
                if deed.act == Act::DoubleTap && n + 1 < known {
                    continue;
                }
                let up = trace.up.or(deed.ended).filter(|up| *up <= t);
                let path = trace.upto(t);
                let at = path[path.len() - 1].1;
                shapes.extend(trace.trail(t, up.map_or(1., |up| fading(up, TRAIL))));
                let went = path.iter().any(|(_, p)| distance(*p, path[0].1) > STILL);
                let strength = up.map_or(1., |up| fading(up, LIFTED));
                if strength > 0. {
                    let hold = deed.aim(trace.down, false).and_then(|(_, aim)| aim.hold_ms);
                    // Once it goes it is held no more.
                    let held = hold.filter(|_| !went).map(|ms| {
                        let down = up.unwrap_or(t) - trace.down;
                        (down as f32 / (u64::from(ms.max(1)) * MS) as f32).min(1.)
                    });
                    let fills = up.is_none() && held.is_some_and(|held| held < 1.);
                    moves.set(moves.get() || fills);
                    is_down |= up.is_none();
                    if deed.act == Act::DoubleTap && n % 2 == 1 {
                        shapes.push(Shape::Again { at, strength });
                    }
                    fingers.push(Shape::Finger { at, strength, held });
                }
            }
        }
        shapes.append(&mut fingers);
        let rest = newest.and_then(|deed| deed.rest(look));
        if let Some((at, glides)) = rest.filter(|_| !is_down) {
            moves.set(moves.get() || glides);
            shapes.push(Shape::Rest { at });
        }
        shapes.append(&mut others);
        (shapes, moves.get())
    }

    /// What shows at `t` of the user's own fingers, also of those that
    /// commands of theirs moved. The pane leaves them out: whose they are
    /// sees them.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub fn own_shapes(&self, t: u64) -> Vec<Shape> {
        let upto = self.own.partition_point(|trace| trace.down <= t);
        let own = self.own[upto.saturating_sub(TOGETHER)..upto].iter();
        let upto = self.all.partition_point(|d| d.began <= t);
        let theirs = (self.all[self.recent(upto)..upto].iter())
            .filter(|d| d.actor == Actor::User)
            .flat_map(|d| d.traces.iter().map(|trace| (trace, d.ended)));
        let mut shapes = Vec::new();
        // As in [`Self::shapes`], nothing is left once something else begins.
        let step = self.all[..upto].iter().rfind(|d| !d.is_aside());
        let begun = step.map_or(0, |d| d.began).max(self.touched_by(t));
        for (trace, ended) in own.map(|trace| (trace, None)).chain(theirs) {
            if trace.down > t || trace.gone(ended) < begun {
                continue;
            }
            let since = t.saturating_sub(trace.gone(ended));
            let left = |takes: u64| (1. - since as f32 / takes as f32).max(0.);
            shapes.extend(trace.trail(t, left(TRAIL)));
            if left(LIFTED) > 0. {
                let path = trace.upto(t);
                shapes.push(Shape::Finger {
                    at: path[path.len() - 1].1,
                    strength: left(LIFTED),
                    held: None,
                });
            }
        }
        shapes
    }

    /// From when to when fingers were down between two times, or on their way
    /// there, each with the time that its mark takes to go.
    pub fn touches(&self, from: u64, until: u64) -> Vec<(u64, u64)> {
        let deeds = self.all.iter().flat_map(|deed| {
            let aimed = deed.aims.iter().map(|(at, _)| (*at, at + GLIDE));
            // What it was about to touch goes with it, if it never did.
            let missed = !deed.aims.is_empty() && deed.traces.is_empty();
            let ended = deed.ended.filter(|_| missed);
            let left = ended.map(|ended| (ended, ended + LIFTED));
            let traces = deed.traces.iter().map(|trace| trace.lasted(deed.ended));
            aimed.chain(left).chain(traces)
        });
        let own = self.own.iter().map(|trace| trace.lasted(None));
        (deeds.chain(own))
            .filter(|(a, b)| *a < until && *b > from)
            .collect()
    }

    /// When the user's own finger last went down by `t`.
    fn touched_by(&self, t: u64) -> u64 {
        let upto = self.own.partition_point(|trace| trace.down <= t);
        self.own[..upto].last().map_or(0, |trace| trace.down)
    }

    /// Since when `actor` is at something, if it is.
    pub fn at_since(&self, actor: &Actor) -> Option<u64> {
        let is = |d: &&Arc<Deed>| !d.is_aside() && d.actor.same_holder(actor);
        let last = self.all.iter().rfind(is)?;
        last.ended.is_none().then_some(last.began)
    }

    /// What is said of a deed while it goes on, if no finger shows it.
    pub fn doing(&self, id: u128) -> Option<SharedString> {
        let deed = self.all.iter().rfind(|d| d.id == id)?;
        (!deed.touched()).then(|| deed.told(Tense::Now))
    }

    /// When something was next done after `t` that may have changed what the
    /// screen shows: as a finger touched it, where one did.
    pub fn next_after(&self, t: u64) -> Option<u64> {
        let after = self.all.partition_point(|d| d.began <= t);
        let deeds = (self.all[after..].iter())
            .filter(|d| d.act != Act::Wait && !d.missed())
            .map(|d| d.traces.first().map_or(d.began, |trace| trace.down));
        let own = self.own.iter().map(|trace| trace.down);
        deeds.chain(own.filter(|down| *down > t)).min()
    }
}

impl Deed {
    fn input(&mut self, t: u64, event: &InputEvent) {
        match event {
            InputEvent::Touch {
                finger, phase, at, ..
            } => trace(&mut self.traces, t, *finger, *phase, *at),
            InputEvent::Text { text } => {
                let before = match self.typed.take() {
                    Some(Typed::Text(before)) => before,
                    Some(Typed::Private) => return self.typed = Some(Typed::Private),
                    None => String::new(),
                };
                self.typed = Some(Typed::Text(before + &text.0));
            }
            InputEvent::Key { .. } | InputEvent::Button { .. } | InputEvent::Rotate { .. } => {}
        }
    }

    /// Where it was about to touch at `t`, and since when.
    fn aim(&self, t: u64, back: bool) -> Option<(u64, &Aim)> {
        let told = self.aims.partition_point(|(at, _)| *at <= t);
        let coming = |(at, _): &&(u64, Aim)| back && told == 0 && at - self.began < AHEAD;
        let aim = match told {
            0 => self.aims.first().filter(coming),
            told => self.aims.get(told - 1),
        };
        aim.map(|(at, aim)| (*at, aim))
    }

    /// Where it touched by `t` or was about to, the last first.
    fn places(&self, t: u64, back: bool) -> Vec<Spot> {
        let aimed = self.aims.iter().map(|(since, aim)| Spot {
            since: *since,
            at: aim.at,
            touched: false,
        });
        let touched = self.traces.iter().map(|trace| {
            let (since, at) = trace.upto(t)[trace.upto(t).len() - 1];
            Spot {
                since,
                at,
                touched: true,
            }
        });
        // Of one time the touch comes later.
        let mut spots: Vec<_> = aimed.chain(touched).collect();
        spots.sort_by_key(|spot| (spot.since, spot.touched));
        let known = spots.partition_point(|spot| spot.since <= t);
        let coming = |spot: &&Spot| back && spot.since.saturating_sub(self.began) < AHEAD;
        if known == 0 {
            return spots.first().filter(coming).copied().into_iter().collect();
        }
        spots.truncate(known);
        spots.reverse();
        spots
    }

    /// Where its finger is about to touch, while it goes on, and whether the
    /// mark is on its way there.
    fn rest(&self, look: Look) -> Option<(Point, bool)> {
        let Look { t, back, still } = look;
        if self.ended.is_some_and(|ended| ended <= t) {
            return None;
        }
        let mut spots = self.places(t, back).into_iter();
        let Spot { since, at, .. } = spots.next().filter(|spot| !spot.touched)?;
        let age = t.saturating_sub(since);
        let from = spots.next().map(|spot| spot.at);
        let Some(from) = from.filter(|_| !still && age < GLIDE) else {
            return Some((at, false));
        };
        let gone = 1. - (1. - age as f32 / GLIDE as f32).powi(3);
        let along = |a: f32, b: f32| a + (b - a) * gone;
        Some((Point::new(along(from.x, at.x), along(from.y, at.y)), true))
    }

    /// Whether the user only set the device up, which leaves an agent at
    /// what it does.
    pub fn is_aside(&self) -> bool {
        self.actor == Actor::User && matches!(self.act, Act::Set(..))
    }

    /// Whether a finger went down for it.
    pub fn touched(&self) -> bool {
        !self.traces.is_empty()
    }

    /// Whether it wasn't done, or didn't lead to what was expected.
    pub fn failed(&self) -> bool {
        let result = self.result.as_ref();
        let missed = result.is_some_and(|r| {
            let left = matches!(
                r.stop,
                Stop::TakenOver { .. } | Stop::Cancelled | Stop::DeviceLost | Stop::Interrupted
            );
            !r.stop.ran_its_course() && !left || r.met == Some(false)
        });
        let told = self.not_done.is_some() || self.unsure.is_some();
        told || self.met == Some(false) || missed && self.met != Some(true)
    }

    /// Whether what was expected didn't come. That counts for more than what
    /// was done, and [`Deed::how`] names it.
    pub fn unmet(&self) -> bool {
        self.met == Some(false) && self.not_done.is_none() && self.unsure.is_none()
    }

    /// Whether nothing of it was done.
    fn missed(&self) -> bool {
        let nothing = |r: &ActionResult| {
            !r.stop.ran_its_course() && r.delivered == Delivered::Nothing && self.failed()
        };
        self.not_done.is_some() || self.result.as_ref().is_some_and(nothing)
    }

    /// What it is done to, and what that goes to. Where there are both, each
    /// is short enough for the other to be read beside it: they take about
    /// `both` characters together.
    fn names(&self, both: usize) -> (Option<String>, Option<String>) {
        let name = self.name.as_deref();
        let Act::Drag(Some(end)) = &self.act else {
            return (name.map(short), None);
        };
        let Some(name) = name else {
            return (None, Some(short(end)));
        };
        let [mut from, mut to] = [name, end].map(first_part);
        if from == to {
            [from, to] = [name, end].map(|name| name.trim());
        }
        let length = |text: &str| text.chars().count();
        let room = |other: &str| both.saturating_sub(length(other)).max(both / 2);
        let short = (cut(from, room(to)), cut(to, room(from)));
        let (from, to) = match short.0 == short.1 && from != to {
            // They differ further on.
            true => (cut_start(from, both / 2), cut_start(to, both / 2)),
            false => short,
        };
        (Some(from), Some(to))
    }

    /// What is said while it goes on, and of how it came out.
    pub fn says(&self) -> Say {
        // What there is room for where the pane is as wide as it opens.
        let (name, end) = self.names(28);
        // What it is done to, and what that goes to.
        let whole = |before: String, name: Option<String>, tone| {
            let end = end.clone();
            let after = if end.is_some() { " to " } else { "" };
            Say {
                end: standing_out(end, tone),
                ..say(before, name, after, tone)
            }
        };
        if self.missed() {
            let base = format!("Couldn't {}", self.act.words(Tense::Base, name.is_some()));
            let why = self.how();
            return Say {
                why,
                ..whole(base, name, Tone::Bad)
            };
        }
        if let Some(Expected { text, gone }) = &self.expected
            && self.unsure.is_none()
            && (self.ended.is_none() || self.met.is_some())
        {
            let (before, after, tone) = match (self.met, gone) {
                (None, false) => ("Waiting to see ", " on the screen", Tone::Plain),
                (None, true) => ("Waiting for ", " to leave the screen", Tone::Plain),
                (Some(false), false) => ("Waited for ", ", which didn't come", Tone::Bad),
                (Some(met), gone) => ("", came(met, *gone), met_tone(met)),
            };
            // It is a text, and no thing of the app's.
            let text = Some(format!("“{}”", short(text)));
            return say(before, text, after, tone);
        }
        if let (Act::Scroll(_), Some(met), Some(_)) = (&self.act, self.met, &name) {
            return say("", name, came(met, false), met_tone(met));
        }
        let tone = match self.failed() {
            true => Tone::Bad,
            false => Tone::Plain,
        };
        let says = match &self.typed {
            Some(Typed::Text(text)) => say("Typing ", Some(short(text)), "", tone),
            Some(Typed::Private) => say("Typing something private", None, "", tone),
            None => {
                let words = self.act.words(Tense::Now, name.is_some());
                whole(words, name, tone)
            }
        };
        let why = self.how().filter(|_| tone == Tone::Bad);
        Say { why, ..says }
    }

    /// What was done, to follow on who did it.
    pub fn did(&self) -> SharedString {
        self.told(match self.missed() {
            true => Tense::Base,
            false => Tense::Past,
        })
    }

    fn told(&self, tense: Tense) -> SharedString {
        let now = matches!(tense, Tense::Now);
        let quoted = |name: &str| match name {
            ROW => ROW.to_owned(),
            _ => format!("“{}”", short(name)),
        };
        // As much as there is room for beside the time and who did it, where
        // the pane is as wide as it opens.
        let (name, end) = self.names(16);
        let mut name = name.as_deref().map(quoted);
        if let (Act::Wait, Some(expected)) = (&self.act, &self.expected) {
            if self.unmet() && !now {
                // That says what.
                return WAITED.into();
            }
            let text = quoted(&expected.text);
            let waits = if now { "waiting" } else { "waited" };
            return match expected.gone {
                true => format!("{waits} for {text} to leave the screen"),
                false => format!("{waits} to see {text} on the screen"),
            }
            .into();
        }
        if matches!(self.act, Act::Scroll(_)) && self.failed() {
            // It didn't come to that.
            name = None;
        }
        let words = self.act.words(tense, name.is_some());
        let tried = if matches!(tense, Tense::Base) {
            "tried to "
        } else {
            ""
        };
        let name = name.unwrap_or_default();
        match &self.typed {
            Some(typed) if tried.is_empty() => {
                let what = match typed {
                    Typed::Text(text) => quoted(text),
                    Typed::Private => "something private".to_owned(),
                };
                let into = if name.is_empty() { "" } else { " into " };
                let types = if now { "typing" } else { "typed" };
                format!("{types} {what}{into}{name}").into()
            }
            _ => {
                let end = end.map_or(String::new(), |end| format!(" to {}", quoted(&end)));
                format!("{tried}{words}{name}{end}").into()
            }
        }
    }

    /// What there is to say of how it came out, if it didn't go as asked.
    pub fn how(&self) -> Option<SharedString> {
        let told = self.not_done.as_ref().or(self.unsure.as_ref());
        // Some recordings have an empty one, where no reason was known.
        if let Some(why) = told.filter(|why| !why.is_empty()) {
            let mut rest = why.chars();
            let first = rest.next().into_iter().flat_map(char::to_lowercase);
            return Some(first.chain(rest).collect::<String>().into());
        }
        if self.met == Some(true) {
            return None;
        }
        let until = matches!(self.act, Act::Scroll(_)).then_some(self.name.as_ref());
        let expected = match &self.expected {
            Some(expected) => Some((&expected.text, expected.gone)),
            None => until.flatten().map(|text| (text, false)),
        };
        if let (Some(false), Some((text, gone))) = (self.met, expected) {
            return Some(format!("“{}”{}", short(text), came(false, gone)).into());
        }
        let result = self.result.as_ref()?;
        Some(match &result.stop {
            Stop::TakenOver { .. } => "it was taken over".into(),
            Stop::Cancelled => "it was called off".into(),
            Stop::Failed { error } => error.clone().into(),
            Stop::Unavailable { why } => why.clone().into(),
            Stop::DeviceLost => "the device stopped".into(),
            Stop::Interrupted => "it was cut off".into(),
            stop if !stop.ran_its_course() => "its target wasn't there".into(),
            _ if result.met == Some(false) => "what was expected didn't come".into(),
            _ if result.unanswered => "nothing answered it".into(),
            _ => return None,
        })
    }
}

/// Adds what a finger did at `t` to the ways of fingers.
fn trace(traces: &mut Vec<Trace>, t: u64, finger: u8, phase: TouchPhase, at: Point) {
    if phase == TouchPhase::Down {
        traces.push(Trace {
            finger,
            down: t,
            up: None,
            path: vec![(t, at)],
        });
        return;
    }
    let is = |trace: &&mut Trace| trace.finger == finger && trace.up.is_none();
    let Some(trace) = traces.iter_mut().rfind(is) else {
        return;
    };
    let lifted = phase != TouchPhase::Move;
    if lifted {
        trace.up = Some(t);
    }
    let last = trace.path.last().map(|(_, last)| distance(*last, at));
    if last.is_none_or(|away| away >= APART || lifted && away > 0.) {
        trace.path.push((t, at));
    }
}

/// Where all of it has one colour, quotes tell the name from the rest.
fn say(
    before: impl Into<SharedString>,
    name: Option<String>,
    after: &'static str,
    tone: Tone,
) -> Say {
    Say {
        before: before.into(),
        name: standing_out(name, tone),
        after: after.into(),
        end: SharedString::default(),
        tone,
        why: None,
    }
}

fn standing_out(name: Option<String>, tone: Tone) -> SharedString {
    let name = name.map(|name| match tone {
        Tone::Good | Tone::Bad if name != ROW && !name.starts_with('“') => {
            format!("“{name}”")
        }
        _ => name,
    });
    name.unwrap_or_default().into()
}

fn met_tone(met: bool) -> Tone {
    match met {
        true => Tone::Good,
        false => Tone::Bad,
    }
}

fn came(met: bool, gone: bool) -> &'static str {
    match (met, gone) {
        (true, false) => " appeared on the screen",
        (false, false) => " didn't appear on the screen",
        (true, true) => " left the screen",
        (false, true) => " is still on the screen",
    }
}

#[derive(Clone, Copy)]
enum Tense {
    Now,
    Past,
    Base,
}

const SET: [&str; 3] = ["Setting", "set", "set"];

impl Act {
    /// What a step does, and to what.
    fn of(doing: &Doing) -> (Self, Option<String>) {
        match doing {
            Doing::Tap {
                on, twice: true, ..
            } => (Act::DoubleTap, on.clone()),
            Doing::Tap {
                on, hold: false, ..
            } => (Act::Tap, on.clone()),
            Doing::Tap { on, hold: true, .. } => (Act::Hold, on.clone()),
            Doing::Drag { from, to } => (Act::Drag(to.clone()), from.clone()),
            Doing::Pinch { on, out } => (Act::Pinch { out: *out }, on.clone()),
            Doing::Type { into } => (Act::Type, into.clone()),
            Doing::Press { key } => {
                let key = key.as_deref().map(crate::fmt::capitalised);
                (Act::Press(key), None)
            }
            Doing::Scroll { to, until } => (Act::Scroll(*to), until.clone()),
            Doing::Swipe { to, on } => (Act::Swipe(Some(*to)), on.clone()),
            Doing::Back {} => (Act::Back, None),
            Doing::Rotate {} => (Act::Rotate, None),
            Doing::OpenUrl { url } => (Act::Open(shown_link(url)), None),
            Doing::Launch { app } => (Act::Launch(app.clone()), None),
            Doing::Wait {} => (Act::Wait, None),
            Doing::Appearance { to } => {
                let to = match to {
                    Appearance::Light => "light",
                    Appearance::Dark => "dark",
                };
                (Act::Set(SET, format!("the appearance to {to}")), None)
            }
            Doing::TextSize { to } => {
                let what = format!("the text size to {}", short(to));
                (Act::Set(SET, what), None)
            }
            Doing::Permission { service, app, to } => {
                let verb = match to {
                    Permission::Allowed => ["Allowing", "allowed", "allow"],
                    Permission::Denied => ["Denying", "denied", "deny"],
                    Permission::ToAsk => ["Resetting", "reset", "reset"],
                };
                let what = format!("{} for {}", short(service), short(app));
                (Act::Set(verb, what), None)
            }
            Doing::Location { to: Some(to) } => {
                let what = format!("the location to {}", short(to));
                (Act::Set(SET, what), None)
            }
            Doing::Location { to: None } => {
                let verb = ["Clearing", "cleared", "clear"];
                (Act::Set(verb, "the location".to_owned()), None)
            }
            Doing::AddPhotos { photos, videos } => {
                let some = |n: u32, one: &str, many: &str| {
                    (n > 0).then(|| crate::fmt::plural(n as usize, one, many))
                };
                let what: Vec<_> = [
                    some(*photos, "photo", "photos"),
                    some(*videos, "video", "videos"),
                ]
                .into_iter()
                .flatten()
                .collect();
                (
                    Act::Set(["Adding", "added", "add"], what.join(" and ")),
                    None,
                )
            }
            Doing::Quit { app } => {
                let verb = ["Quitting", "quit", "quit"];
                (Act::Set(verb, short(app)), None)
            }
        }
    }

    /// The same of an action by itself, whose step began before anything was
    /// heard of the device.
    fn noted(action: &ActionNote) -> (Self, Option<String>) {
        let on = |target: &Option<Target>| target.clone().and_then(called);
        match action {
            ActionNote::Tap {
                target,
                twice: false,
            } => (Act::Tap, on(target)),
            ActionNote::Tap {
                target,
                twice: true,
            } => (Act::DoubleTap, on(target)),
            ActionNote::Pinch { target, scale } => (Act::Pinch { out: *scale > 1.0 }, on(target)),
            ActionNote::Drag { from, .. } => (Act::Swipe(None), on(from)),
            ActionNote::Type { target } => (Act::Type, on(target)),
            ActionNote::Key {} => (Act::Press(None), None),
            ActionNote::Button { button } => (Act::Press(Some(name_of(*button).into())), None),
            ActionNote::Rotate { .. } => (Act::Rotate, None),
            ActionNote::Wait { after } => match after {
                Some(Outside::Launched { bundle }) => (Act::Launch(bundle.clone()), None),
                Some(Outside::OpenedUrl { url }) => (Act::Open(shown_link(url)), None),
                None => (Act::Wait, None),
            },
        }
    }

    /// The words before the name of what it is done to, or all of them.
    fn words(&self, tense: Tense, named: bool) -> String {
        let of = |now: &str, past: &str, base: &str| {
            match tense {
                Tense::Now => now,
                Tense::Past => past,
                Tense::Base => base,
            }
            .to_owned()
        };
        let side = |side: &Side| match side {
            Side::Up => "up",
            Side::Down => "down",
            Side::Left => "left",
            Side::Right => "right",
        };
        let (verb, what) = match self {
            Act::Tap if named => (of("Tapping", "tapped", "tap"), " ".to_owned()),
            Act::Tap => (of("Tapping", "tapped", "tap"), " the screen".to_owned()),
            Act::Hold if named => (of("Holding", "held", "hold"), " ".to_owned()),
            Act::Hold => (
                of("Holding", "held", "hold"),
                " a finger on the screen".to_owned(),
            ),
            Act::Type => {
                let into = if named { " into " } else { "" };
                (of("Typing", "typed", "type"), into.to_owned())
            }
            Act::Press(key) => {
                let key = key.as_deref().unwrap_or("a key");
                (of("Pressing", "pressed", "press"), format!(" {key}"))
            }
            Act::Scroll(_) if named => (of("Scrolling", "scrolled", "scroll"), " to ".to_owned()),
            Act::Scroll(to) => (
                of("Scrolling", "scrolled", "scroll"),
                format!(" {}", side(to)),
            ),
            Act::Swipe(to) => {
                let to = to.as_ref().map(|to| format!(" {}", side(to)));
                let on = if named { " on " } else { "" };
                let to = to.unwrap_or_default();
                (of("Swiping", "swiped", "swipe"), format!("{to}{on}"))
            }
            Act::Back => (of("Going", "went", "go"), " back".to_owned()),
            Act::Rotate => (of("Turning", "turned", "turn"), " the device".to_owned()),
            Act::Open(url) => (of("Opening", "opened", "open"), format!(" {}", short(url))),
            Act::Launch(app) => (
                of("Launching", "launched", "launch"),
                format!(" {}", short(app)),
            ),
            Act::Relaunch(app) => (
                of("Relaunching", "relaunched", "relaunch"),
                format!(" {}", short(app)),
            ),
            Act::Wait => (of("Waiting", "waited", "wait"), String::new()),
            Act::DoubleTap => (
                of("Double-tapping", "double-tapped", "double-tap"),
                if named { " " } else { " the screen" }.to_owned(),
            ),
            Act::Drag(to) => {
                let what = match (named, to) {
                    (true, _) => " ",
                    (false, Some(_)) => "",
                    (false, None) => " across the screen",
                };
                (of("Dragging", "dragged", "drag"), what.to_owned())
            }
            Act::Pinch { out } => {
                // Fingers that part bring closer what is under them.
                let way = if *out { " in" } else { " out" };
                let on = if named { " on " } else { "" };
                (of("Zooming", "zoomed", "zoom"), format!("{way}{on}"))
            }
            Act::Set([now, past, base], what) => (of(now, past, base), format!(" {what}")),
        };
        verb + &what
    }
}

/// What is told of a wait whose end didn't come, as that is told beside it.
pub(super) const WAITED: &str = "waited for it";

/// `text` in one line of no more than it takes to know it.
fn short(text: &str) -> String {
    cut(text, 60)
}

/// `text` in one line of at most `most` characters.
pub(super) fn cut(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.chars().count() > most {
        true => {
            let kept: String = line.chars().take(most - 1).collect();
            format!("{}…", kept.trim_end())
        }
        false => line,
    }
}

/// `text` with what it has in quotes in at most `most` characters each.
pub(super) fn shortened(text: &str, most: usize) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, quoted)) = rest.split_once('“')
        && let Some((name, after)) = quoted.split_once('”')
    {
        out += &format!("{before}“{}”", cut(name, most));
        rest = after;
    }
    out + rest
}

/// `text` without what can go for its deed to fit: what was typed into a
/// field, and that something is looked for on the screen.
pub(super) fn terse(text: &str) -> String {
    if let Some(name) = text.strip_prefix("Nothing on the screen says ") {
        return format!("No {name}");
    }
    let missed = text.strip_suffix(" didn't appear on the screen");
    if let Some((before, name)) = missed.and_then(|text| text.rsplit_once('“')) {
        let no = if before.is_empty() { "No" } else { "no" };
        return format!("{before}{no} “{name}");
    }
    let text = text.replace(" on the screen", "");
    match (text.split_once(" “"), text.split_once("” into “")) {
        (Some((typed, _)), Some((_, field))) => format!("{typed} into “{field}"),
        _ => text,
    }
}

/// `text` with the web addresses in it in at most `most` characters each. The
/// end of an address tells more than its beginning.
fn short_links(text: &str, most: usize) -> String {
    let word = |word: &str| match word.split_once("://") {
        Some((before, address)) => {
            let of_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
            let before = before.trim_end_matches(of_scheme);
            match address.chars().count() > most {
                true => format!("{before}{}", cut_start(address, most)),
                false => format!("{before}{address}"),
            }
        }
        None => word.to_owned(),
    };
    text.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// `text` with ever shorter web addresses, then the first of them alone, if
/// it has any.
pub(super) fn shorter_links(text: &str) -> Vec<String> {
    let Some(link) = text.split(' ').find(|word| word.contains("://")) else {
        return Vec::new();
    };
    let within = [60, 40, 30, 22, 16].map(|most| short_links(text, most));
    let alone = [40, 22, 16].map(|most| short_links(link, most));
    let mut all: Vec<_> = within.into_iter().chain(alone).collect();
    all.dedup();
    all
}

/// The end of `text` in at most `most` characters.
fn cut_start(text: &str, most: usize) -> String {
    let left = text.chars().count().saturating_sub(most - 1);
    let kept: String = text.chars().skip(left).collect();
    format!("…{}", kept.trim_start())
}

/// The first of the texts that a row or a card is called by, which is its
/// title: `Fir` of `Fir, Schooner, 18.9 m`.
fn first_part(name: &str) -> &str {
    let first = name.split(", ").next().unwrap_or_default().trim();
    if first.is_empty() { name.trim() } else { first }
}

/// What people call an element.
fn called(target: Target) -> Option<String> {
    let (name, class) = match target {
        Target::Element(e) => (
            e.label.filter(|l| !l.is_empty()).or(e.identifier),
            Some(e.class),
        ),
        Target::Match(s) => (s.text.or(s.label).or(s.identifier), s.class),
        Target::Point(_) => return None,
    };
    // The class is a name for programmers only.
    let row = || class.filter(|c| c.contains("Cell")).map(|_| ROW.to_owned());
    name.or_else(row)
}

pub(super) fn name_of(button: Button) -> &'static str {
    match button {
        Button::Home => "Home",
        Button::Lock => "the side button",
        Button::VolumeUp => "volume up",
        Button::VolumeDown => "volume down",
        Button::Action => "the action button",
        Button::Keyboard => "the on-screen keyboard's key",
    }
}

fn distance(a: Point, b: Point) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = "s";

    fn agent(turn: &str) -> Actor {
        Actor::Agent {
            session: AGENT.into(),
            turn: Some(turn.into()),
        }
    }

    fn step(id: u128, part: StepPart) -> Entry {
        let actor = agent("1");
        Entry::Step(Step { id, actor, part })
    }

    fn began(id: u128, doing: Doing) -> Entry {
        step(id, StepPart::Began { doing })
    }

    fn ended(id: u128, met: Option<bool>) -> Entry {
        let not_done = None;
        step(
            id,
            StepPart::Ended {
                met,
                not_done,
                unsure: None,
            },
        )
    }

    fn awaits(id: u128, text: &str, gone: bool) -> Entry {
        let text = text.into();
        let expected = Expected { text, gone };
        step(id, StepPart::Awaits { expected })
    }

    fn started(id: u128, step: Option<u128>, action: ActionNote) -> Entry {
        Entry::ActionStarted {
            id,
            actor: agent("1"),
            action,
            step,
        }
    }

    fn input(action: u128, event: InputEvent) -> Entry {
        Entry::Input {
            actor: agent("1"),
            event,
            action: Some(action),
            error: None,
        }
    }

    /// The deeds of entries at times in ms.
    fn of(entries: Vec<(u64, Entry)>) -> Deeds {
        let mut deeds = Deeds::default();
        for (ms, entry) in entries {
            deeds.note(ms * MS, &entry);
        }
        deeds
    }

    fn says(doing: Doing, after: Vec<Entry>) -> (String, Tone) {
        let entries = std::iter::once(began(1, doing)).chain(after);
        let deeds = of(entries.enumerate().map(|(n, e)| (n as u64, e)).collect());
        let says = deeds.all.last().unwrap().says();
        (says.whole(), says.tone)
    }

    #[test]
    fn the_line_says_what_is_done_and_how_it_came_out() {
        let tap = || Doing::Tap {
            on: Some("Add".into()),
            hold: false,
            twice: false,
        };
        let plain = |says: &str| (says.to_owned(), Tone::Plain);
        let good = |says: &str| (says.to_owned(), Tone::Good);
        let bad = |says: &str| (says.to_owned(), Tone::Bad);
        assert_eq!(says(tap(), vec![]), plain("Tapping Add"));
        assert_eq!(says(tap(), vec![ended(1, None)]), plain("Tapping Add"));
        let waits = || awaits(1, "Oat milk", false);
        assert_eq!(
            says(tap(), vec![waits()]),
            plain("Waiting to see “Oat milk” on the screen")
        );
        assert_eq!(
            says(tap(), vec![waits(), ended(1, Some(true))]),
            good("“Oat milk” appeared on the screen")
        );
        assert_eq!(
            says(Doing::Wait {}, vec![waits(), ended(1, Some(false))]),
            bad("Waited for “Oat milk”, which didn't come")
        );
        assert_eq!(
            says(Doing::Wait {}, vec![awaits(1, "Loading", true)]),
            plain("Waiting for “Loading” to leave the screen")
        );
        let not_done = StepPart::Ended {
            met: None,
            not_done: Some("Nothing on the screen matches".into()),
            unsure: None,
        };
        assert_eq!(
            says(tap(), vec![step(1, not_done)]),
            bad("Couldn't tap “Add”")
        );
        let down = Doing::Scroll {
            to: Side::Down,
            until: None,
        };
        assert_eq!(says(down, vec![]), plain("Scrolling down"));
        let app = "Todo".into();
        assert_eq!(says(Doing::Launch { app }, vec![]), plain("Launching Todo"));
    }

    #[test]
    fn what_is_typed_is_said_unless_it_is_private() {
        let typing = || Doing::Type { into: None };
        let action = || started(2, Some(1), ActionNote::Type { target: None });
        let text = |text: &str| {
            let text = chasm_device_protocol::TypedText(text.into());
            input(2, InputEvent::Text { text })
        };
        let (said, _) = says(typing(), vec![action(), text("Buy "), text("milk")]);
        assert_eq!(said, "Typing Buy milk");
        let secret = Entry::SecureInput {
            actor: agent("1"),
            action: Some(2),
        };
        let private = vec![action(), secret, text("x")];
        assert_eq!(says(typing(), private).0, "Typing something private");
    }

    #[test]
    fn a_failed_expectation_is_told_from_what_could_not_be_done() {
        let last = |entries| of(entries).all.last().unwrap().clone();
        let tap = Doing::Tap {
            on: Some("Save".into()),
            hold: false,
            twice: false,
        };
        let missed = last(vec![
            (0, began(1, tap.clone())),
            (1, awaits(1, "Saved", false)),
            (2, ended(1, Some(false))),
        ]);
        assert!(missed.failed());
        assert_eq!(missed.did(), "tapped “Save”");
        assert_eq!(missed.how().unwrap(), "“Saved” didn't appear on the screen");
        let not_done = Some("Nothing matches".into());
        let undone = StepPart::Ended {
            met: None,
            not_done,
            unsure: None,
        };
        let undone = last(vec![(0, began(1, tap.clone())), (1, step(1, undone))]);
        assert!(undone.failed());
        assert_eq!(undone.did(), "tried to tap “Save”");
        assert_eq!(undone.how().unwrap(), "nothing matches");
        // The user's doing is no failure.
        let taken = ActionResult::stopped(Stop::TakenOver { by: Actor::User }, Delivered::Nothing);
        let taken = last(vec![
            (0, began(1, tap)),
            (
                1,
                started(
                    2,
                    Some(1),
                    ActionNote::Tap {
                        target: None,
                        twice: false,
                    },
                ),
            ),
            (
                2,
                Entry::ActionFinished {
                    id: 2,
                    result: Box::new(taken),
                },
            ),
            (3, ended(1, None)),
        ]);
        assert!(!taken.failed());
        assert_eq!(taken.how().unwrap(), "it was taken over");
    }

    #[test]
    fn a_drag_is_told_by_both_of_its_ends() {
        let did = |from: &str, to: &str| {
            let (from, to) = (Some(from.into()), Some(to.into()));
            let deeds = of(vec![(0, began(1, Doing::Drag { from, to }))]);
            deeds.all[0].did().to_string()
        };
        assert_eq!(
            did("Fir, Schooner, 18.9 m", "Alder, Sloop, 9.8 m"),
            "dragged “Fir” to “Alder”"
        );
        assert_eq!(did("Lamps", "25%"), "dragged “Lamps” to “25%”");
        // What the first part doesn't tell apart.
        assert_eq!(did("Row, 1", "Row, 2"), "dragged “Row, 1” to “Row, 2”");
        let alike = did("Order varnish 1", "Order varnish 2");
        assert_eq!(alike, "dragged “…rnish 1” to “…rnish 2”");
        let long = did("Paint the bollard by the gate", "Order varnish for Elm");
        assert!(long.contains("“Paint") && long.contains("“Order"), "{long}");
        assert!(long.chars().count() < 40, "{long}");
    }

    #[test]
    fn stopped_where_a_deed_begins_all_of_its_way_shows() {
        let touch = |phase, x| {
            let at = Point::new(x, 100.);
            input(
                2,
                InputEvent::Touch {
                    finger: 0,
                    phase,
                    at,
                    edge: None,
                },
            )
        };
        use TouchPhase::{Down, Move, Up};
        let aimed = |second| Entry::Aimed {
            action: 2,
            aim: Aim {
                element: None,
                frame: None,
                at: Point::new(10., 100.),
                hold_ms: None,
                second,
            },
        };
        let note = || ActionNote::Tap {
            target: None,
            twice: false,
        };
        let drag = Doing::Drag {
            from: Some("Fir".into()),
            to: Some("Alder".into()),
        };
        let deeds = of(vec![
            (0, began(1, drag)),
            (5, started(2, Some(1), note())),
            (100, aimed(None)),
            (200, touch(Down, 10.)),
            (300, touch(Move, 200.)),
            (400, touch(Up, 200.)),
            (500, ended(1, None)),
        ]);
        let shapes = |deeds: &Deeds, still, back| deeds.shapes(Look { t: 0, back, still }).0;
        let way = |shapes: Vec<Shape>| {
            shapes.into_iter().find_map(|shape| match shape {
                Shape::Trail { path, .. } => path.last().copied(),
                _ => None,
            })
        };
        assert_eq!(
            way(shapes(&deeds, true, true)),
            Some(Point::new(200., 100.))
        );
        // It comes by itself as it plays, and live nobody knows of it.
        assert_eq!(way(shapes(&deeds, false, true)), None);
        assert_eq!(way(shapes(&deeds, true, false)), None);

        let twice = Doing::Tap {
            on: Some("Elm".into()),
            hold: false,
            twice: true,
        };
        let deeds = of(vec![
            (0, began(1, twice)),
            (5, started(2, Some(1), note())),
            (100, aimed(None)),
            (200, touch(Down, 10.)),
            (240, touch(Up, 10.)),
            (330, touch(Down, 10.)),
            (370, touch(Up, 10.)),
            (500, ended(1, None)),
        ]);
        let again = |shape: &Shape| matches!(shape, Shape::Again { .. });
        assert!(shapes(&deeds, true, true).iter().any(again));
        assert!(!shapes(&deeds, false, true).iter().any(again));
    }

    #[test]
    fn what_the_user_sets_leaves_an_agent_at_what_it_does() {
        let tap = Doing::Tap {
            on: Some("Add".into()),
            hold: false,
            twice: false,
        };
        let note = ActionNote::Tap {
            target: None,
            twice: false,
        };
        let by_user = |part| {
            let actor = Actor::User;
            Entry::Step(Step { id: 7, actor, part })
        };
        let dark = Doing::Appearance {
            to: Appearance::Dark,
        };
        let (met, not_done) = (None, None);
        let deeds = of(vec![
            (0, began(1, tap)),
            (10, started(2, Some(1), note)),
            (200, by_user(StepPart::Began { doing: dark })),
            (
                300,
                by_user(StepPart::Ended {
                    met,
                    not_done,
                    unsure: None,
                }),
            ),
        ]);
        let last = deeds.last_of(&agent("1")).unwrap();
        assert_eq!(last.says().whole(), "Tapping Add");
        assert!(last.ended.is_none());
    }

    #[test]
    fn a_link_is_told_without_its_secrets() {
        let url = || "quay://ada:pw@login/in?token=1#at".to_owned();
        let note = ActionNote::Wait {
            after: Some(Outside::OpenedUrl { url: url() }),
        };
        for entry in [
            began(1, Doing::OpenUrl { url: url() }),
            started(1, None, note),
        ] {
            let deeds = of(vec![(0, entry)]);
            let deed = &deeds.all[0];
            assert_eq!(deed.did(), "opened quay://login/in");
            assert_eq!(deed.says().whole(), "Opening quay://login/in");
        }
    }

    #[test]
    fn what_is_unsure_is_told_after_what_was_done() {
        let adding = Doing::AddPhotos {
            photos: 2,
            videos: 0,
        };
        let part = StepPart::Ended {
            met: None,
            not_done: None,
            unsure: Some("Only 1 of 2 came into the library".into()),
        };
        let deeds = of(vec![(0, began(1, adding)), (9, step(1, part))]);
        let deed = &deeds.all[0];
        assert!(deed.failed() && !deed.unmet());
        assert_eq!(deed.did(), "added 2 photos");
        assert_eq!(deed.how().unwrap(), "only 1 of 2 came into the library");
        assert_eq!(deed.says().tone, Tone::Bad);

        let unknown = StepPart::Ended {
            met: None,
            not_done: Some(String::new()),
            unsure: None,
        };
        let quit = Doing::Quit { app: "Quay".into() };
        let deeds = of(vec![(0, began(1, quit)), (9, step(1, unknown))]);
        assert!(deeds.all[0].failed());
        assert_eq!(deeds.all[0].how(), None);
    }

    #[test]
    fn settings_of_the_users_leave_an_agents_finger_where_it_is() {
        let hold = Doing::Tap {
            on: Some("Add".into()),
            hold: true,
            twice: false,
        };
        let note = ActionNote::Tap {
            target: None,
            twice: false,
        };
        let down = InputEvent::Touch {
            finger: 0,
            phase: TouchPhase::Down,
            at: Point::new(30., 40.),
            edge: None,
        };
        let mut entries = vec![
            (0, began(1, hold)),
            (1, started(2, Some(1), note)),
            (2, input(2, down)),
        ];
        for n in 0..6 {
            let doing = Doing::Location { to: None };
            let part = StepPart::Began { doing };
            let (id, actor) = (10 + u128::from(n), Actor::User);
            entries.push((10 + n, Entry::Step(Step { id, actor, part })));
        }
        let control = Entry::Control {
            from: Some(agent("1")),
            to: Some(Actor::User),
            cause: chasm_device_protocol::journal::ControlCause::Input,
        };
        let mut deeds = of(entries);
        let look = Look {
            t: 20 * MS,
            back: false,
            still: false,
        };
        let is_finger = |shape: &Shape| matches!(shape, Shape::Finger { .. });
        assert!(deeds.shapes(look).0.iter().any(is_finger));
        deeds.note(30 * MS, &control);
        assert_eq!(deeds.all[0].ended, Some(30 * MS));
    }
}
