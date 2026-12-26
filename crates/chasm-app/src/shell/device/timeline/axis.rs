//! Where a time is along the timeline. A stretch in which nothing happened
//! is a break of one width, however long it was, so that an hour of waiting
//! doesn't hide the minute that matters.
//!
//! What happened is what was done, what went wrong, and pictures that come
//! in numbers. One or two alone, with nothing before or after them, are the
//! clock in the status bar, its battery, or a cursor that blinked: they end
//! no quiet. Only the times say so, since nothing is decoded for it, and so
//! two things aren't told apart from others like them:
//!
//! - An app that redraws by itself, at most [`IDLE`] apart, goes on
//!   happening. One that does so less often is quiet.
//! - A lone picture counts if it comes soon after something that was done,
//!   or as the app begins to log. Of an app that logs all the time it isn't
//!   known which lines go with it, and they say nothing.

use super::story::{Moment, SECOND, Story, What};

/// What is no further apart than this is one stretch of what happened.
const IDLE: u64 = 4 * SECOND;
/// How long after something was done a lone picture is taken to come of it.
const AFTER: u64 = 10 * SECOND;
/// How near a picture the app begins to log if the two go together.
const WITH: u64 = 2 * SECOND;
/// The most pictures that are still alone: a cursor that blinks is two.
const FEW: usize = 2;
/// What of a quiet stretch is left at both its ends, for what is beside it
/// to have room.
const LEAD: u64 = SECOND / 2;
/// The longest that a stretch that wasn't recorded is drawn, in seconds.
const UNRECORDED: f64 = 4.;
/// How wide a break is, in pixels.
const BREAK: f32 = 16.;
/// The most of the track that breaks take, where there are many.
const MOST: f32 = 0.4;

/// A stretch in which nothing happened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Quiet {
    /// When the last thing before it was, and the first one after it.
    pub since: u64,
    pub until: u64,
    /// Where the break is on the axis, on which it has no length.
    x: f64,
}

impl Quiet {
    /// What the break stands for.
    fn from(&self) -> u64 {
        self.since + LEAD
    }

    fn to(&self) -> u64 {
        self.until - LEAD
    }

    /// The one time in it that the pointer finds.
    fn middle(&self) -> u64 {
        self.since + (self.until - self.since) / 2
    }

    pub fn long(&self) -> u64 {
        self.until - self.since
    }
}

/// Places on the axis are in seconds of a run without its quiet stretches.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::shell::device) struct Axis {
    /// Times and their places, with a straight line between each two.
    knots: Vec<(u64, f64)>,
    quiet: Vec<Quiet>,
}

fn seconds(ns: u64) -> f64 {
    ns as f64 / SECOND as f64
}

/// Things close together.
struct Bunch {
    from: u64,
    to: u64,
    pictures: usize,
    /// How often the interface was seen to have changed.
    changes: usize,
    /// There is more to it than that something looked different.
    told: bool,
    /// When somebody did something last.
    done: Option<u64>,
}

impl Bunch {
    fn new(from: u64, to: u64) -> Self {
        Self {
            from,
            to,
            pictures: 0,
            changes: 0,
            told: false,
            done: None,
        }
    }

    fn of(moment: &Moment) -> Self {
        let mut bunch = Self::new(moment.t, moment.until);
        match moment.what {
            What::Screen => bunch.changes = 1 + ((moment.until - moment.t) / SECOND) as usize,
            _ => bunch.told = true,
        }
        bunch.done = moment.actor().map(|_| moment.until);
        bunch
    }

    /// Takes in the next, if it belongs to this.
    fn join(&mut self, next: &Self) -> bool {
        let comes_of_it = |done| !next.told && next.from <= done + AFTER;
        if next.from > self.to + IDLE && !self.done.is_some_and(comes_of_it) {
            return false;
        }
        self.to = self.to.max(next.to);
        self.pictures += next.pictures;
        self.changes += next.changes;
        self.told |= next.told;
        self.done = self.done.max(next.done);
        true
    }

    fn happened(&self, logged: &[(u64, u64)]) -> bool {
        let after = logged.partition_point(|l| l.0 + WITH < self.from);
        let began = logged.get(after).is_some_and(|l| l.0 <= self.to + WITH);
        self.told || began || self.pictures > FEW || self.changes > FEW
    }
}

/// When something happened, in order.
fn happened(story: &Story) -> Vec<(u64, u64)> {
    let mut bunches: Vec<Bunch> = story.moments.iter().map(Bunch::of).collect();
    for film in &story.films {
        let mut open: Option<Bunch> = None;
        for entry in 0..film.index.entries().len() {
            let t = film.t0 + film.index.time_ns(entry).unwrap_or(0);
            match &mut open {
                Some(bunch) if t <= bunch.to + IDLE => {
                    bunch.to = t.max(bunch.to);
                    bunch.pictures += 1;
                }
                _ => {
                    let mut next = Bunch::new(t, t);
                    next.pictures = 1;
                    bunches.extend(open.replace(next));
                }
            }
        }
        bunches.extend(open);
    }
    bunches.sort_unstable_by_key(|b| (b.from, b.to));
    bunches.dedup_by(|next, last| last.join(next));
    (bunches.iter())
        .filter(|b| b.happened(&story.logged))
        .map(|b| (b.from, b.to))
        .collect()
}

impl Axis {
    pub fn of(story: &Story) -> Self {
        let mut busy = happened(story);
        busy.extend((story.gaps.iter()).flat_map(|g| [(g.from, g.from), (g.to, g.to)]));
        busy.push((story.start, story.start));
        busy.push((story.end, story.end));
        busy.sort_unstable();
        let mut knots = vec![(story.start, 0.)];
        let mut quiet = Vec::new();
        let (mut t, mut x) = (story.start, 0.);
        let mut last = story.start;
        for (from, to) in busy {
            if from > last + IDLE {
                let gap = story.gaps.partition_point(|g| g.to <= last);
                let unrecorded = story.gaps.get(gap).is_some_and(|g| g.from <= last);
                if unrecorded {
                    x += seconds(last - t);
                    knots.push((last, x));
                    x += UNRECORDED;
                    t = from;
                } else {
                    x += seconds(last + LEAD - t);
                    let stretch = Quiet {
                        since: last,
                        until: from,
                        x,
                    };
                    knots.push((stretch.from(), x));
                    t = stretch.to();
                    quiet.push(stretch);
                }
                knots.push((t, x));
            }
            last = last.max(to);
        }
        knots.push((last, x + seconds(last - t)));
        knots.dedup();
        Self { knots, quiet }
    }

    /// This axis with `at` as a time at which something happened: a quiet
    /// stretch ends there, and another may begin.
    pub fn parted(&self, at: u64) -> Self {
        let found = self.quiet.iter().position(|q| q.since < at && at < q.until);
        let Some(n) = found else {
            return self.clone();
        };
        let whole = self.quiet[n];
        let mut x = whole.x - seconds(LEAD);
        let mut parts = Vec::new();
        let mut knots: Vec<_> = (self.knots.iter().copied())
            .filter(|(t, _)| *t < whole.from())
            .collect();
        for (since, until) in [(whole.since, at), (at, whole.until)] {
            knots.push((since, x));
            if until - since > IDLE {
                x += seconds(LEAD);
                let part = Quiet { since, until, x };
                knots.extend([(part.from(), x), (part.to(), x)]);
                parts.push(part);
                x += seconds(LEAD);
            } else {
                x += seconds(until - since);
            }
        }
        // As far as the rest is from what it was.
        let by = x - (whole.x + seconds(LEAD));
        knots.push((whole.until, x));
        knots.extend(
            (self.knots.iter())
                .filter(|(t, _)| *t > whole.until)
                .map(|(t, x)| (*t, x + by)),
        );
        knots.dedup_by_key(|(t, _)| *t);
        let mut quiet = self.quiet.clone();
        for later in &mut quiet[n + 1..] {
            later.x += by;
        }
        quiet.splice(n..=n, parts);
        Self { knots, quiet }
    }

    pub fn len(&self) -> f64 {
        self.knots.last().map_or(0., |k| k.1)
    }

    /// Where `t` is.
    pub fn x(&self, t: u64) -> f64 {
        let after = self.knots.partition_point(|k| k.0 <= t);
        match (
            after.checked_sub(1).map(|n| self.knots[n]),
            self.knots.get(after),
        ) {
            (Some((t0, x0)), Some((t1, x1))) => x0 + (x1 - x0) * (t - t0) as f64 / (t1 - t0) as f64,
            (Some((_, x)), None) => x,
            (None, _) => 0.,
        }
    }

    /// The time at `x`: at a break, when it is over.
    pub fn t(&self, x: f64) -> u64 {
        let after = self.knots.partition_point(|k| k.1 <= x);
        match (
            after.checked_sub(1).map(|n| self.knots[n]),
            self.knots.get(after),
        ) {
            (Some((t0, x0)), Some((t1, x1))) => {
                t0 + ((t1 - t0) as f64 * (x - x0) / (x1 - x0)) as u64
            }
            (Some((t, _)), None) => t,
            (None, _) => self.knots.first().map_or(0, |k| k.0),
        }
    }

    /// The break that `t` is in.
    pub fn quiet_at(&self, t: u64) -> Option<&Quiet> {
        let after = self.quiet.partition_point(|q| q.from() < t);
        let quiet = &self.quiet[after.checked_sub(1)?];
        (t < quiet.to()).then_some(quiet)
    }

    /// `t`, or if nothing happened then, when something next did or, unless
    /// it goes `ahead`, last had.
    pub fn over(&self, t: u64, ahead: bool) -> u64 {
        let after = self.quiet.partition_point(|q| q.since < t);
        let quiet = after.checked_sub(1).map(|n| self.quiet[n]);
        match quiet.filter(|q| t < q.until) {
            Some(quiet) if ahead => quiet.until,
            Some(quiet) => quiet.since,
            None => t,
        }
    }

    /// Lays the stretch from `from`, `len` long, out over `width` pixels.
    pub fn lay(&self, (from, len): (f64, f64), width: f32) -> Laid<'_> {
        let first = self.quiet.partition_point(|q| q.x < from);
        let after = self.quiet.partition_point(|q| q.x <= from + len);
        let quiet = &self.quiet[first..after];
        let count = quiet.len() as f32;
        let wide = BREAK.min(width * MOST / count.max(1.));
        Laid {
            axis: self,
            quiet,
            from,
            wide,
            scale: f64::from(width - wide * count) / len,
        }
    }
}

/// A stretch of the axis as it is on the track, in pixels from its left.
pub(super) struct Laid<'a> {
    axis: &'a Axis,
    /// The breaks on it.
    quiet: &'a [Quiet],
    from: f64,
    wide: f32,
    /// Pixels to a second.
    scale: f64,
}

impl Laid<'_> {
    /// Where `t` is. All of a break is its middle.
    pub fn place(&self, t: u64) -> f32 {
        let begun = self.quiet.partition_point(|q| q.from() < t);
        let within = begun.checked_sub(1).is_some_and(|n| t < self.quiet[n].to());
        let breaks = begun as f32 - if within { 0.5 } else { 0. };
        ((self.axis.x(t) - self.from) * self.scale) as f32 + breaks * self.wide
    }

    /// The breaks, from where to where.
    pub fn breaks(&self) -> impl Iterator<Item = (f32, f32, &Quiet)> {
        self.quiet.iter().enumerate().map(|(n, quiet)| {
            let at = ((quiet.x - self.from) * self.scale) as f32 + n as f32 * self.wide;
            (at, at + self.wide, quiet)
        })
    }

    /// The time at `px`, which is one for all of a break.
    pub fn t(&self, px: f32) -> u64 {
        match self
            .breaks()
            .find(|(from, to, _)| (*from..*to).contains(&px))
        {
            Some((_, _, quiet)) => quiet.middle(),
            None => self.axis.t(self.x(px)),
        }
    }

    /// The place on the axis at `px`.
    pub fn x(&self, px: f32) -> f64 {
        let mut over = 0.;
        for (from, to, quiet) in self.breaks() {
            if px < from {
                break;
            }
            if px < to {
                return quiet.x;
            }
            over += self.wide;
        }
        self.from + f64::from(px - over) / self.scale
    }

    /// How far on the axis `px` is.
    pub fn length(&self, px: f32) -> f64 {
        f64::from(px) / self.scale
    }
}

#[cfg(test)]
mod tests {
    use super::super::story::Why;
    use super::super::story::tests::{agent, header, story_of, told};
    use super::*;
    use chasm_device_protocol::journal::{Entry, LogLine};

    /// When the pictures of a run came that was used for a minute and a half
    /// and then left alone, in milliseconds. iOS draws its clock anew every
    /// minute.
    const LEFT_ALONE: [u64; 102] = [
        0, 2195, 3637, 3724, 3742, 62187, 75154, 75189, 75205, 75221, 75239, 75256, 75280, 75289,
        75306, 75323, 75340, 75357, 75374, 75390, 75406, 75423, 75440, 75457, 75472, 75490, 75507,
        75524, 75539, 75556, 75559, 75564, 75570, 75577, 75593, 75610, 75626, 75643, 75659, 76621,
        76636, 76653, 76670, 76686, 76703, 76720, 76736, 76753, 76770, 76786, 76803, 76820, 76837,
        76853, 76870, 76902, 79251, 79263, 79280, 79296, 79314, 79331, 79348, 79369, 79381, 79402,
        79417, 79436, 79452, 79469, 79486, 79503, 79519, 79535, 79548, 79569, 79585, 79605, 79687,
        79803, 79872, 79948, 79988, 80111, 122191, 182194, 242197, 302190, 362331, 422265, 482200,
        542210, 602208, 662171, 722153, 782161, 842162, 902157, 962270, 1022214, 1082314, 1142212,
    ];

    fn millis(times: &[u64]) -> Vec<f64> {
        times.iter().map(|t| *t as f64 / 1000.).collect()
    }

    /// The quiet stretches of a run with these pictures, in seconds.
    fn quiet(pictures: &[f64], entries: Vec<(f64, Entry)>, end: f64) -> Vec<(f64, f64)> {
        let story = story_of(pictures, entries, end);
        let round = |t: u64| (seconds(t) * 10.).round() / 10.;
        (story.axis.quiet.iter())
            .map(|q| (round(q.since), round(q.until)))
            .collect()
    }

    /// Pictures 50 ms apart.
    fn burst(from: f64, to: f64) -> Vec<f64> {
        let count = ((to - from) / 0.05) as usize;
        (0..=count).map(|n| from + n as f64 * 0.05).collect()
    }

    fn line() -> Entry {
        Entry::Log(LogLine::default())
    }

    fn tapped() -> Entry {
        Entry::SecureInput {
            actor: agent(),
            action: None,
        }
    }

    #[test]
    fn the_clock_of_ios_ends_no_quiet() {
        let pictures = millis(&LEFT_ALONE);
        let end = 1190.;
        let found = quiet(&pictures, Vec::new(), end);
        assert_eq!(found, [(3.7, 75.2), (80.1, end)]);
        // Nor does it while it is the last thing there was.
        let found = quiet(&pictures, Vec::new(), 1142.3);
        assert_eq!(found.last(), Some(&(80.1, 1142.3)));
        // What happened has most of the track.
        let story = story_of(&pictures, Vec::new(), end);
        let laid = story.axis.lay((0., story.axis.len()), 400.);
        let quiet: f32 = laid.breaks().map(|(from, to, _)| to - from).sum();
        assert_eq!(quiet, 2. * BREAK);
    }

    #[test]
    fn a_lone_picture_counts_if_something_comes_with_it() {
        let mut pictures = burst(0., 2.);
        pictures.extend([60., 120., 120.5]);
        pictures.extend(burst(180., 182.));
        let alone = [(2., 180.)];
        assert_eq!(quiet(&pictures, Vec::new(), 182.), alone);
        // Three are more than a cursor's blink.
        let mut more = pictures.clone();
        more.insert(43, 121.);
        assert_eq!(quiet(&more, Vec::new(), 182.).len(), 2);

        let entry = |t, entry| quiet(&pictures, vec![(t, entry)], 182.);
        // It is what was waited for.
        assert_eq!(entry(52., tapped()), [(2., 52.), (60., 180.)]);
        // It comes long after what was done.
        assert_eq!(entry(30., tapped()), [(2., 30.), (30., 180.)]);
        assert_eq!(entry(61., line()), [(2., 60.), (60., 180.)]);
        assert_eq!(entry(59., line()), [(2., 60.), (60., 180.)]);
        // The log alone is nothing to see.
        assert_eq!(entry(90., line()), alone);
        // An app that always logs doesn't say so of any picture.
        let chatter = (1..180).map(|t| (f64::from(t), line())).collect();
        assert_eq!(quiet(&pictures, chatter, 182.), alone);
    }

    #[test]
    fn an_app_that_redraws_by_itself_goes_on_only_if_it_does_so_often() {
        let every =
            |secs: u32| -> Vec<f64> { (0..600 / secs).map(|n| f64::from(n * secs)).collect() };
        assert_eq!(quiet(&every(3), Vec::new(), 600.), []);
        assert_eq!(quiet(&every(6), Vec::new(), 600.), [(0., 600.)]);
    }

    #[test]
    fn a_break_is_as_wide_however_long_it_is_and_however_near_one_looks() {
        let run = |hours: f64| {
            let mut pictures = burst(0., 10.);
            pictures.extend(burst(hours * 3600., hours * 3600. + 10.));
            story_of(&pictures, Vec::new(), hours * 3600. + 10.).axis
        };
        assert!((run(1.).len() - run(8.).len()).abs() < 1e-3);
        let axis = run(1.);
        for view in [(0., axis.len()), (8., 4.)] {
            let laid = axis.lay(view, 300.);
            let breaks: Vec<_> = laid.breaks().collect();
            let [(from, to, quiet)] = breaks[..] else {
                panic!("{breaks:?}")
            };
            assert!((to - from - BREAK).abs() < 0.01);
            // The pointer finds one time in all of it.
            let within = [from + 0.1, from + 7., to - 0.1].map(|px| laid.t(px));
            assert_eq!(within, [quiet.middle(); 3]);
            assert_eq!(axis.quiet_at(within[0]), Some(quiet));
            assert!((laid.place(within[0]) - (from + to) / 2.).abs() < 0.01);
            // Beside it each place has its time.
            for px in [1., from - 1., to + 1., 299.] {
                assert!((laid.place(laid.t(px)) - px).abs() < 0.1, "{px}");
                assert_eq!(axis.quiet_at(laid.t(px)), None);
            }
        }
        // Time goes on after it.
        let before = axis.t(10.4);
        assert!(before < 11 * SECOND);
        assert!(axis.t(axis.x(before) + 0.2) > 3599 * SECOND);
        assert_eq!(axis.over(1800 * SECOND, true), 3600 * SECOND);
        assert!(axis.over(1800 * SECOND, false).abs_diff(10 * SECOND) < SECOND / 100);
        assert_eq!(axis.over(5 * SECOND, true), 5 * SECOND);
    }

    #[test]
    fn many_breaks_leave_room_for_what_happened() {
        let pictures: Vec<f64> = (0..100)
            .flat_map(|n| burst(f64::from(n) * 60., f64::from(n) * 60. + 1.))
            .collect();
        let axis = story_of(&pictures, Vec::new(), 5941.).axis;
        let laid = axis.lay((0., axis.len()), 300.);
        let breaks: f32 = laid.breaks().map(|(from, to, _)| to - from).sum();
        assert!((breaks - 300. * MOST).abs() < 0.1);
        assert!((laid.place(5941 * SECOND) - 300.).abs() < 0.1);
    }

    #[test]
    fn what_was_not_recorded_is_no_quiet() {
        // Of a run without any video nothing is known.
        let entries = vec![(0., header()), (100., Entry::Lost { count: 1 })];
        let story = told(entries, 100.).story;
        assert!(matches!(story.gaps[0].why, Why::Unknown));
        assert_eq!(story.axis.quiet, []);
        assert_eq!(story.axis.len(), UNRECORDED);
        assert_eq!(Axis::default().t(3.), 0);
    }

    #[test]
    fn every_time_has_its_place_in_order() {
        let story = story_of(&millis(&LEFT_ALONE), Vec::new(), 1190.);
        let laid = story.axis.lay((0., story.axis.len()), 400.);
        let mut last = 0.;
        for t in (0..1190).map(|s| s * SECOND) {
            let px = laid.place(t);
            assert!(px >= last, "{t}");
            last = px;
        }
        assert!((laid.place(story.end) - 400.).abs() < 0.01);
    }

    #[test]
    fn a_parted_axis_is_the_same_but_for_one_stretch() {
        let story = story_of(&millis(&LEFT_ALONE), Vec::new(), 1190.);
        let whole = &story.axis;
        assert_eq!(whole.quiet.len(), 2);
        // Where nothing is quiet it stays as it is.
        assert_eq!(whole.parted(76 * SECOND), *whole);
        for at in [500, 1187].map(|s| s * SECOND) {
            let parted = whole.parted(at);
            let stretch = (whole.quiet.iter()).find(|q| q.since < at && at < q.until);
            let stretch = stretch.unwrap();
            assert_eq!(parted.quiet_at(at), None);
            for t in (0..=1190).map(|s| s * SECOND) {
                let moved = parted.x(t) - whole.x(t);
                let after = parted.len() - whole.len();
                if t <= stretch.since {
                    assert!(moved.abs() < 1e-9, "{t}: {moved}");
                } else if t >= stretch.until {
                    assert!((moved - after).abs() < 1e-9, "{t}: {moved}");
                }
            }
            let mut last = -1.;
            for t in (0..=1190).map(|s| s * SECOND) {
                assert!(parted.x(t) >= last, "{t}");
                last = parted.x(t);
            }
        }
        // Half a second is left at either side of it, as by all that happened.
        assert_eq!(whole.parted(500 * SECOND).len(), whole.len() + 1.);
    }
}
