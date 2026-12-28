//! What a video of a stretch of a run is made of: which parts of which films,
//! what stands for those that weren't recorded, and what is said when.
//!
//! What was left out of the recording on purpose stays out of every video: a
//! film has nothing to show from the first such gap on.

use chasm_device_protocol::Actor;
use gpui::SharedString;

use super::story::{Moment, SECOND, Story, What};

/// How long a card stands for a gap, however long that was.
const CARD: u64 = 2 * SECOND;
/// The shortest waiting that is cut. A spinner and a clock with seconds draw
/// more often.
const WAIT: u64 = 2 * SECOND;
/// What is left of it, half at both its ends.
const LEFT: u64 = SECOND / 2;
/// How long what was done is told once it is over, if nothing else is done.
const TOLD: u64 = 3 * SECOND;
/// How much of that is left where waiting is cut: enough to read it.
const READ: u64 = SECOND * 3 / 2;
/// What shows for less can't be read.
const GLIMPSE: u64 = SECOND / 2;
/// The stretch around a time at which no agent was at work.
const AROUND: u64 = 10 * SECOND;
/// How long after an agent's last deed its turn is still what one looks at,
/// waiting left out, and what is taken with a turn before and after it.
const JUST_NOW: f64 = 5.;
const BEFORE: u64 = SECOND / 2;
const AFTER: u64 = SECOND * 3 / 2;

/// What the user wants of a video.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Wishes {
    /// Fingers and what was done are drawn in.
    pub taps: bool,
    /// Stretches in which nothing moves and nothing is done are cut.
    pub skip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// A part of the film of this number, in the run's clock.
    Film { film: usize, from: u64, until: u64 },
    /// A card for the gap of this number.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    Card { gap: usize, long: u64 },
}

impl Piece {
    fn long(&self) -> u64 {
        match self {
            Piece::Film { from, until, .. } => until - from,
            Piece::Card { long, .. } => *long,
        }
    }
}

/// What is said from when to when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Caption {
    pub from: u64,
    pub until: u64,
    pub says: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) struct Plan {
    pub pieces: Vec<Piece>,
    /// The size that the films have for the most time.
    pub size: (u32, u32),
    pub taps: bool,
    /// Empty without the taps.
    pub captions: Vec<Caption>,
}

impl Plan {
    /// A video of `from` to `until`. `None` if there is nothing to see in it.
    pub fn of(story: &Story, from: u64, until: u64, wishes: Wishes) -> Option<Self> {
        let mut pieces: Vec<(u64, Piece)> = Vec::new();
        let busy = match wishes.skip {
            true => busy(story, from, until, wishes.taps),
            false => Vec::new(),
        };
        for (n, film) in story.films.iter().enumerate() {
            let kept_out = (story.gaps.iter())
                .filter(|g| g.why.is_kept_out() && g.to > film.t0)
                .map(|g| g.from)
                .min();
            let end = kept_out.map_or(film.end, |gap| film.end.min(gap));
            let (from, until) = (from.max(film.t0), until.min(end));
            if from >= until {
                continue;
            }
            let parts = match wishes.skip {
                true => {
                    let entries = film.index.entries().len();
                    let after = film.index.at(from - film.t0).map_or(0, |n| n + 1);
                    let pictures = (after..entries)
                        .map_while(|n| Some(film.t0 + film.index.time_ns(n)?))
                        .take_while(|t| *t < until);
                    without_waiting(from, until, pictures, &busy)
                }
                false => vec![(from, until)],
            };
            pieces.extend(parts.into_iter().map(|(from, until)| {
                let film = n;
                (from, Piece::Film { film, from, until })
            }));
        }
        let size = {
            let mut sizes = std::collections::HashMap::<_, u64>::new();
            for (_, piece) in &pieces {
                if let Piece::Film { film, .. } = piece {
                    *sizes.entry(story.films[*film].index.size()).or_default() += piece.long();
                }
            }
            sizes
                .into_iter()
                .max_by_key(|(size, long)| (*long, *size))?
                .0
        };
        for (gap, g) in story.gaps.iter().enumerate() {
            if g.from < until && g.to > from {
                // As long for a stretch that only begins in it: it is there
                // to be read.
                let long = (g.to - g.from).min(CARD);
                pieces.push((g.from, Piece::Card { gap, long }));
            }
        }
        pieces.sort_by_key(|(at, _)| *at);
        Some(Self {
            pieces: pieces.into_iter().map(|(_, piece)| piece).collect(),
            size,
            taps: wishes.taps,
            captions: match wishes.taps {
                true => captions(story, from, until),
                false => Vec::new(),
            },
        })
    }

    /// Whether there is something to draw over the films.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn draws(&self, story: &Story) -> bool {
        let touched = |piece: &Piece| match piece {
            Piece::Film { from, until, .. } => !story.deeds.touches(*from, *until).is_empty(),
            Piece::Card { .. } => false,
        };
        self.taps && (!self.captions.is_empty() || self.pieces.iter().any(touched))
    }

    /// How long the video is.
    pub fn long(&self) -> u64 {
        self.pieces.iter().map(Piece::long).sum()
    }
}

/// When something was done or went wrong, or a finger's mark moves, in order,
/// and if it is `told`, when it is read how something came out.
fn busy(story: &Story, from: u64, until: u64, told: bool) -> Vec<(u64, u64)> {
    let touched = |m: &Moment| match m.what {
        What::Action { touched, .. } | What::Input { touched, .. } => touched,
        _ => false,
    };
    let moments = (story.moments.iter())
        .take_while(|m| m.t < until)
        .filter(|m| m.until > from && m.what != What::Screen)
        // An action may only wait, for what it was to lead to.
        .flat_map(|m| {
            // What left no touch may have changed nothing that shows.
            let is_told = told && says(m).is_some_and(|(_, how)| how.is_some() || !touched(m));
            let read = if is_told {
                seen(story, m) + READ
            } else {
                m.until
            };
            [(m.t, m.t), (m.until, read)]
        });
    let mut busy: Vec<_> = moments.chain(story.deeds.touches(from, until)).collect();
    busy.sort_unstable();
    busy
}

/// `from` to `until` without the middle of what is waited, with the
/// `pictures` that appear in it and when somebody was `busy`.
fn without_waiting(
    from: u64,
    until: u64,
    pictures: impl Iterator<Item = u64>,
    busy: &[(u64, u64)],
) -> Vec<(u64, u64)> {
    let mut all: Vec<(u64, u64)> = pictures.map(|t| (t, t)).collect();
    all.extend(busy.iter().filter(|(a, b)| *b > from && *a < until));
    all.push((until, until));
    all.sort_unstable();
    let mut parts = Vec::new();
    let (mut begun, mut last) = (from, from);
    for (a, b) in all {
        if a >= last + WAIT {
            parts.push((begun, last + LEFT / 2));
            begun = a - LEFT / 2;
        }
        last = last.max(b);
    }
    parts.push((begun, until));
    parts
}

/// What is said of `moment` where nobody is named: what was done, and once it
/// is known how that went.
fn says(moment: &Moment) -> Option<(SharedString, Option<SharedString>)> {
    let (says, how) = match &moment.what {
        What::Action { says, done, .. } => (says, done.as_ref().and_then(|d| d.says.as_ref())),
        What::Input { says, .. } => (says, None),
        _ => return None,
    };
    let says = crate::fmt::capitalised(says);
    let whole = how.map(|how| format!("{says}, but {how}").into());
    Some((says.into(), whole))
}

/// When what `moment` tells of shows: once the screen has settled, unless
/// that takes long or something else is done first.
fn seen(story: &Story, moment: &Moment) -> u64 {
    let over = moment.until;
    let after = story.moments.partition_point(|m| m.t <= over);
    let next = story.moments[after..].iter().find(|m| m.actor().is_some());
    let settled = story.settled(over, u64::MAX).unwrap_or(over);
    (settled.min(over + SECOND)).min(next.map_or(u64::MAX, |m| m.t))
}

fn captions(story: &Story, from: u64, until: u64) -> Vec<Caption> {
    let mut captions: Vec<Caption> = Vec::new();
    let done = (story.moments.iter())
        .take_while(|m| m.t < until)
        .filter(|m| m.t >= from || m.until > from);
    for moment in done {
        let Some((says, how)) = says(moment) else {
            continue;
        };
        let mut add = |a: u64, b: u64, says| {
            captions.push(Caption {
                from: a.max(from),
                until: b.min(until),
                says,
            });
        };
        let doing = match &moment.what {
            What::Action { id, .. } => story.deeds.doing(*id),
            _ => None,
        };
        let over = !matches!(moment.what, What::Action { done: None, .. });
        match (doing, how) {
            // Not before it is so. A finger shows what it does, of all else
            // only the outcome can be seen.
            (Some(doing), how) => {
                let seen = if over {
                    seen(story, moment)
                } else {
                    moment.until + TOLD
                };
                if seen - moment.t >= GLIMPSE {
                    add(moment.t, seen, crate::fmt::capitalised(&doing).into());
                }
                if over {
                    add(seen, seen + TOLD, how.unwrap_or(says));
                }
            }
            (None, Some(how)) => {
                add(moment.t, moment.until, says);
                add(moment.until, moment.until + TOLD, how);
            }
            (None, None) => add(moment.t, moment.until + TOLD, says),
        }
    }
    // One gives way to the next, which may have begun before the one before it
    // came out as it did.
    captions.sort_by_key(|c| c.from);
    for n in 1..captions.len() {
        captions[n - 1].until = captions[n - 1].until.min(captions[n].from);
    }
    captions.retain(|c| c.from < c.until);
    captions
}

/// The stretch that a clip begins as for one who looks at `t`: the agent's
/// turn then, or else the time around it. If nothing was done in that, it is
/// what was done last before, or first after.
pub(super) fn stretch_at(story: &Story, t: u64) -> (u64, u64) {
    let within = |from: u64, until: u64| (from.max(story.start), until.min(story.end));
    let around = |(from, until): (u64, u64)| within(from.saturating_sub(BEFORE), until + AFTER);
    if let Some(turn) = turn_at(story, t) {
        return around(turn);
    }
    let long = AROUND.min(story.end - story.start);
    let from = (t.saturating_sub(long / 2)).clamp(story.start, story.end - long);
    let (from, until) = within(from, from + long);
    if deeds(story).any(|m| m.t < until && m.until > from) {
        return (from, until);
    }
    let nearest = (deeds(story).rfind(|m| m.t <= t)).or_else(|| deeds(story).next());
    nearest.map_or((from, until), |m| {
        around(turn_at(story, m.t).unwrap_or((m.t, m.until)))
    })
}

/// What somebody did that a clip can be of, in order: all but setting the
/// device up.
pub(super) fn deeds(story: &Story) -> impl DoubleEndedIterator<Item = &Moment> {
    let is_aside = |m: &Moment| matches!(m.what, What::Action { aside: true, .. });
    (story.moments.iter()).filter(move |m| m.actor().is_some() && !is_aside(m))
}

fn turn_at(story: &Story, t: u64) -> Option<(u64, u64)> {
    let last = deeds(story).rfind(|m| m.t <= t)?;
    let actor = last.actor()?;
    if !matches!(actor, Actor::Agent { turn: Some(_), .. }) {
        return None;
    }
    let mut from = last.t;
    let mut until = last.until;
    for moment in story.moments.iter().filter(|m| m.actor() == Some(actor)) {
        (from, until) = (from.min(moment.t), until.max(moment.until));
    }
    let axis = &story.axis;
    (axis.x(t) - axis.x(until) <= JUST_NOW).then_some((from, until))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use chasm_device_capture::Index;
    use chasm_device_protocol::journal::{ActionNote, Entry, GapCause, MediaEntry};
    use chasm_device_protocol::{
        Aim, Doing, Expected, InputEvent, Orientation, Point, Step, StepPart, TouchPhase,
    };

    use super::super::story::Film;
    use super::super::story::tests::{agent, story_of};
    use super::*;

    const ALL: Wishes = Wishes {
        taps: true,
        skip: true,
    };

    fn ns(s: f64) -> u64 {
        (s * SECOND as f64).round() as u64
    }

    fn touch(actor: Actor, action: Option<u128>, phase: TouchPhase) -> Entry {
        Entry::Input {
            actor,
            event: InputEvent::Touch {
                finger: 0,
                phase,
                at: Point::new(30., 40.),
                edge: None,
            },
            action,
            error: None,
        }
    }

    fn step(id: u128, actor: Actor, part: StepPart) -> Entry {
        Entry::Step(Step { id, actor, part })
    }

    /// A tap of `actor` on “Add”, found after a third of a second.
    fn tap(at: f64, id: u128, actor: Actor) -> Vec<(f64, Entry)> {
        let doing = Doing::Tap {
            on: Some("Add".into()),
            hold: false,
            twice: false,
        };
        let started = Entry::ActionStarted {
            id: id + 1,
            actor: actor.clone(),
            action: ActionNote::Tap {
                target: None,
                twice: false,
            },
            step: Some(id),
        };
        let aim = Aim {
            element: None,
            frame: None,
            at: Point::new(30., 40.),
            second: None,
            hold_ms: None,
        };
        let action = id + 1;
        let ended = StepPart::Ended {
            met: None,
            not_done: None,
            unsure: None,
        };
        vec![
            (at, step(id, actor.clone(), StepPart::Began { doing })),
            (at, started),
            (at + 0.3, Entry::Aimed { action, aim }),
            (
                at + 0.4,
                touch(actor.clone(), Some(action), TouchPhase::Down),
            ),
            (at + 0.5, touch(actor.clone(), Some(action), TouchPhase::Up)),
            (at + 1., step(id, actor, ended)),
        ]
    }

    fn turn(turn: &str) -> Actor {
        let Actor::Agent { session, .. } = agent() else {
            unreachable!()
        };
        let turn = Some(turn.into());
        Actor::Agent { session, turn }
    }

    /// The parts of films, in seconds.
    fn films(plan: &Plan) -> Vec<(f64, f64)> {
        let secs = |t: u64| (t as f64 / SECOND as f64 * 100.).round() / 100.;
        (plan.pieces.iter())
            .filter_map(|p| match p {
                Piece::Film { from, until, .. } => Some((secs(*from), secs(*until))),
                Piece::Card { .. } => None,
            })
            .collect()
    }

    #[test]
    fn waiting_is_cut_where_nothing_moves_and_nothing_is_done() {
        // A spinner from the fourth second to the eighth, and the clock.
        let mut pictures: Vec<f64> = (0..40).map(|n| 4. + f64::from(n) * 0.1).collect();
        pictures.insert(0, 0.);
        pictures.push(20.);
        let story = story_of(&pictures, tap(30., 1, turn("1")), 40.);
        let plan = |wishes| Plan::of(&story, ns(1.), ns(39.), wishes).unwrap();
        let cut = plan(ALL);
        assert_eq!(
            films(&cut),
            // The fade of the finger's mark stays whole.
            [
                (1., 1.25),
                (3.75, 8.15),
                (19.75, 20.25),
                (29.75, 31.75),
                (38.75, 39.)
            ]
        );
        let sum: f64 = films(&cut).iter().map(|(a, b)| b - a).sum();
        assert!((cut.long() as f64 / SECOND as f64 - sum).abs() < 0.01);
        // Nothing appears and no mark moves in what is cut.
        for pair in films(&cut).windows(2) {
            let (from, until) = (ns(pair[0].1), ns(pair[1].0));
            let film = &story.films[0].index;
            assert_eq!(film.at(from), film.at(until - 1));
            let shapes = |t| {
                let look = super::super::super::follow::Look {
                    t,
                    back: true,
                    still: false,
                };
                story.deeds.shapes(look).0
            };
            assert_eq!(shapes(from), shapes(until));
        }
        let whole = plan(Wishes { skip: false, ..ALL });
        assert_eq!(films(&whole), [(1., 39.)]);
        assert_eq!(whole.long(), ns(38.));
    }

    #[test]
    fn an_action_that_only_waits_is_waiting_and_a_long_press_is_not() {
        let did = |part| step(1, turn("1"), part);
        let expected = Expected {
            text: "Done".into(),
            gone: false,
        };
        let waits = vec![
            (
                2.,
                did(StepPart::Began {
                    doing: Doing::Wait {},
                }),
            ),
            (2., did(StepPart::Awaits { expected })),
            (
                12.,
                did(StepPart::Ended {
                    met: Some(false),
                    not_done: None,
                    unsure: None,
                }),
            ),
        ];
        let story = story_of(&[0.], waits, 20.);
        let plan = Plan::of(&story, 0, ns(20.), ALL).unwrap();
        assert_eq!(
            films(&plan),
            [(0., 0.25), (1.75, 2.25), (11.75, 13.75), (19.75, 20.)]
        );
        // How it came out is told once it is so.
        let told: Vec<_> = (plan.captions.iter())
            .map(|c| (c.from / SECOND, c.until / SECOND))
            .collect();
        assert_eq!(told, [(2, 12), (12, 15)]);

        let held = vec![
            (2., touch(Actor::User, None, TouchPhase::Down)),
            (9., touch(Actor::User, None, TouchPhase::Up)),
        ];
        let story = story_of(&[0.], held, 10.);
        let plan = Plan::of(&story, ns(1.5), ns(10.), ALL).unwrap();
        assert_eq!(films(&plan), [(1.5, 10.)]);
    }

    /// How long each caption shows in the video, in seconds.
    fn shown(plan: &Plan) -> Vec<f64> {
        let within = |c: &Caption| -> u64 {
            (plan.pieces.iter())
                .map(|p| match p {
                    Piece::Film { from, until, .. } => {
                        (*until.min(&c.until)).saturating_sub(*from.max(&c.from))
                    }
                    Piece::Card { .. } => 0,
                })
                .sum()
        };
        (plan.captions.iter())
            .map(|c| within(c) as f64 / SECOND as f64)
            .collect()
    }

    #[test]
    fn what_came_of_an_action_stays_to_be_read_where_waiting_is_cut() {
        let did = |part| step(1, turn("1"), part);
        let doing = Doing::Wait {};
        let expected = Expected {
            text: "Done".into(),
            gone: false,
        };
        let ended = StepPart::Ended {
            met: Some(false),
            not_done: None,
            unsure: None,
        };
        let mut entries = vec![
            (2., did(StepPart::Began { doing })),
            (2., did(StepPart::Awaits { expected })),
            (12., did(ended)),
        ];
        entries.extend(tap(30., 5, turn("1")));
        let story = story_of(&[0.], entries, 40.);
        let plan = Plan::of(&story, 0, ns(40.), ALL).unwrap();
        let shown = shown(&plan);
        // What it did, how that came out, and the tap.
        assert!(shown.len() == 3 && shown[1] >= 1.5, "{shown:?}");
    }

    /// The user sets something, for a tenth of a second.
    fn sets(at: f64, id: u128) -> Vec<(f64, Entry)> {
        let doing = Doing::Location { to: None };
        let ended = StepPart::Ended {
            met: None,
            not_done: None,
            unsure: None,
        };
        vec![
            (at, step(id, Actor::User, StepPart::Began { doing })),
            (at + 0.1, step(id, Actor::User, ended)),
        ]
    }

    #[test]
    fn what_changes_nothing_on_the_screen_stays_to_be_read() {
        let story = story_of(&[0.], sets(10., 1), 40.);
        let shown_in = |story: &Story| shown(&Plan::of(story, 0, ns(40.), ALL).unwrap());
        let shown = shown_in(&story);
        assert!(shown.len() == 1 && shown[0] >= 1.5, "{shown:?}");

        let volume = |phase| Entry::Input {
            actor: Actor::User,
            event: InputEvent::Button {
                button: chasm_device_protocol::Button::VolumeUp,
                phase,
            },
            action: None,
            error: None,
        };
        use chasm_device_protocol::Press;
        let pressed = vec![(10., volume(Press::Down)), (10.1, volume(Press::Up))];
        let story = story_of(&[0.], pressed, 40.);
        let shown = shown_in(&story);
        assert!(shown.len() == 1 && shown[0] >= 1.5, "{shown:?}");
    }

    #[test]
    fn what_was_done_is_told_once_it_shows() {
        let did = |part| step(1, turn("1"), part);
        let app = "Quay".into();
        let ended = StepPart::Ended {
            met: None,
            not_done: None,
            unsure: None,
        };
        let entries = vec![
            (
                2.,
                did(StepPart::Began {
                    doing: Doing::Quit { app },
                }),
            ),
            (3., did(ended)),
        ];
        let story = story_of(&[0., 3.3, 3.5], entries, 20.);
        let plan = Plan::of(&story, 0, ns(20.), ALL).unwrap();
        let told: Vec<_> = (plan.captions.iter()).map(|c| (c.from, c.until)).collect();
        assert_eq!(told, [(ns(2.), ns(3.5)), (ns(3.5), ns(6.5))]);
        assert_ne!(plan.captions[0].says, plan.captions[1].says);
        assert!(shown(&plan)[1] >= 1.5);
    }

    #[test]
    fn a_setting_of_the_users_leaves_a_clip_the_agents_turn() {
        let mut entries = tap(10., 1, turn("1"));
        entries.extend(tap(20., 3, turn("1")));
        entries.extend(sets(22., 7));
        let story = story_of(&[0.], entries, 100.);
        assert_eq!(stretch_at(&story, ns(23.)), (ns(9.5), ns(22.5)));
    }

    #[test]
    fn a_caption_gives_way_to_the_next() {
        // The user touches while the agent waits for something in vain.
        let did = |part| step(1, turn("1"), part);
        let expected = Expected {
            text: "Done".into(),
            gone: false,
        };
        let ended = StepPart::Ended {
            met: Some(false),
            not_done: None,
            unsure: None,
        };
        let doing = Doing::Wait {};
        let entries = vec![
            (2., did(StepPart::Began { doing })),
            (2., did(StepPart::Awaits { expected })),
            (4., touch(Actor::User, None, TouchPhase::Down)),
            (4.1, touch(Actor::User, None, TouchPhase::Up)),
            (9., did(ended)),
        ];
        let story = story_of(&[0.], entries, 20.);
        let plan = Plan::of(&story, 0, ns(20.), ALL).unwrap();
        let told: Vec<_> = (plan.captions.iter()).map(|c| (c.from, c.until)).collect();
        // The wait, the touch, and how the wait came out.
        assert_eq!(told.len(), 3);
        assert_eq!(told[0], (ns(2.), ns(4.)));
        assert!(told[1].0 == ns(4.) && told[1].1 <= ns(9.));
        assert_eq!(told[2], (ns(9.), ns(12.)));
    }

    #[test]
    fn a_finger_whose_lift_nobody_told_goes_away() {
        let mut lost = touch(Actor::User, None, TouchPhase::Up);
        if let Entry::Input { error, .. } = &mut lost {
            *error = Some("the touch was lost".into());
        }
        let down = || touch(Actor::User, None, TouchPhase::Down);
        for rest in [vec![], vec![(3., lost)]] {
            let mut entries = vec![(2., down())];
            entries.extend(rest);
            let story = story_of(&[0.], entries, 20.);
            assert_eq!(story.deeds.own_shapes(ns(2.1)).len(), 1);
            assert_eq!(story.deeds.own_shapes(ns(6.)), []);
        }
    }

    #[test]
    fn a_command_of_the_users_own_leaves_its_mark() {
        let story = story_of(&[0.], tap(2., 1, Actor::User), 20.);
        assert_eq!(story.deeds.own_shapes(ns(2.45)).len(), 1);
    }

    #[test]
    fn a_password_is_a_card_also_where_the_stretch_begins_in_it() {
        let secret = Entry::Media(MediaEntry::VideoGap {
            cause: GapCause::Secret,
            since: ns(5.),
        });
        let mut story = story_of(&[0., 4., 6.], vec![(5., secret)], 20.);
        let index = Index::pretend(Path::new("b"), &[0, ns(1.)], ns(8.));
        story.films.push(Film {
            file: "b".into(),
            t0: ns(12.),
            end: ns(20.),
            index: Arc::new(index),
            screen: 0,
            orientation: Orientation::Portrait,
        });
        story.gaps[0].to = ns(12.);
        let cards = |plan: &Plan| {
            (plan.pieces.iter())
                .filter(|p| matches!(p, Piece::Card { .. }))
                .count()
        };
        let whole = Plan::of(&story, 0, ns(20.), Wishes::default()).unwrap();
        // The film goes on behind it, and shows nothing of that.
        assert_eq!(films(&whole), [(0., 5.), (12., 20.)]);
        assert!(matches!(
            whole.pieces[1],
            Piece::Card { gap: 0, long: CARD }
        ));
        let within = Plan::of(&story, ns(11.9), ns(14.), Wishes::default()).unwrap();
        assert!(matches!(within.pieces[0], Piece::Card { long: CARD, .. }));
        assert_eq!(films(&within), [(12., 14.)]);
        let after = Plan::of(&story, ns(12.), ns(14.), Wishes::default()).unwrap();
        assert_eq!(cards(&after), 0);
        // Nothing but the card is no video.
        assert_eq!(Plan::of(&story, ns(6.), ns(8.), ALL), None);
    }

    #[test]
    fn a_clip_begins_as_the_turn_at_the_playhead() {
        let mut entries = tap(10., 1, turn("1"));
        entries.extend(tap(20., 3, turn("1")));
        entries.extend(tap(40., 5, turn("2")));
        entries.extend([
            (60., touch(Actor::User, None, TouchPhase::Down)),
            (60.1, touch(Actor::User, None, TouchPhase::Up)),
        ]);
        let story = story_of(&[0.], entries, 100.);
        let at = |t: f64| {
            let (from, until) = stretch_at(&story, ns(t));
            (from as f64 / SECOND as f64, until as f64 / SECOND as f64)
        };
        assert_eq!(at(10.), (9.5, 22.5));
        assert_eq!(at(15.), (9.5, 22.5));
        // Waiting after it doesn't make it another's.
        assert_eq!(at(39.), (9.5, 22.5));
        assert_eq!(at(40.5), (39.5, 42.5));
        // Before anybody did anything, with something done close by.
        assert_eq!(at(9.), (4., 14.));
        // Nothing done close by: the last before, or else the first after.
        assert_eq!(at(70.), (59.5, 61.6));
        assert_eq!(at(100.), (59.5, 61.6));
        assert_eq!(at(0.), (9.5, 22.5));
        // Nothing was ever done.
        let story = story_of(&[0.], Vec::new(), 100.);
        assert_eq!(stretch_at(&story, ns(100.)), (ns(90.), ns(100.)));
        assert_eq!(deeds(&story).count(), 0);
    }

    #[test]
    fn captions_tell_only_what_was_done_in_the_stretch() {
        let mut entries = tap(2., 1, turn("1"));
        entries.extend(tap(4., 3, turn("1")));
        let story = story_of(&[0.], entries, 20.);
        let plan = Plan::of(&story, ns(3.5), ns(20.), ALL).unwrap();
        let told = |c: &Caption| (c.from, c.until);
        // Not what was over before.
        assert_eq!(
            plan.captions.iter().map(told).collect::<Vec<_>>(),
            [(ns(4.), ns(8.))]
        );
        let plain = Wishes { taps: false, ..ALL };
        let plain = Plan::of(&story, ns(1.), ns(20.), plain).unwrap();
        assert_eq!(plain.captions, []);
    }
}
