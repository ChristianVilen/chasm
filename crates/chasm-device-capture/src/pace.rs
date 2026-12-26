//! When a picture goes on the glass.
//!
//! The simulator draws on a steady beat, but tells of it a few milliseconds
//! early or late, and its beat drifts against the display's refreshes. Shown
//! as they come, some pictures would stay for one refresh and others for
//! three, which looks like stutter though none is lost. So the beat is
//! worked out from when pictures were captured, each is shown a little after
//! its own beat, and always as many refreshes after the one before as the
//! beat has.
//!
//! A picture in a window isn't on the glass at the refresh after it was
//! drawn: the window server takes it at one refresh, puts the screen together
//! and has it on at a later one. A picture aimed at a sooner refresh than
//! that misses it, some by one and some by two, so none is.
//!
//! The first picture after a pause goes on at once: it answers a touch.

/// Between two frames of a simulator, which draws at 60 Hz at most.
const BEAT: i64 = 16_666_667;
/// A longer pause than this ends the beat.
const PAUSE: i64 = 60_000_000;
/// How long after its beat a picture is shown, for those that come late.
const SLACK: i64 = 2_500_000;
/// What a picture is off the beat by corrects the beat by one part in this.
const GAIN: i64 = 10;
/// From when a picture is given until it can be on the glass: this many
/// refreshes, and the time for drawing it. Measured at 120 Hz, where none
/// took less than 17.6 ms.
const REFRESHES: i64 = 2;
const DRAWING: i64 = 1_000_000;
/// How old the last known refresh may be to count from.
const STALE: i64 = 1_000_000_000;

/// All times are in nanoseconds on one clock.
#[derive(Debug, Default)]
pub struct Pacer {
    beat: Option<Beat>,
    /// When the display last refreshed, and how often it does.
    refresh: Option<(i64, i64)>,
}

#[derive(Clone, Copy, Debug)]
struct Beat {
    /// When the last picture should have been captured.
    at: i64,
    captured: i64,
    /// The refresh it was meant for.
    aimed: Option<i64>,
}

impl Pacer {
    /// The display was refreshed at `at`, and is every `every`.
    pub fn refreshed(&mut self, at: u64, every: u64) {
        self.refresh = (every > 0).then_some((at as i64, every as i64));
    }

    /// When to show a picture captured at `captured`, as the time from which
    /// the window server may take it. It is on the glass at the refresh after
    /// the one it is taken at.
    pub fn show_at(&mut self, captured: u64, now: u64) -> u64 {
        let (captured, now) = (captured as i64, now as i64);
        let going = (self.beat).filter(|beat| (0..PAUSE).contains(&(captured - beat.captured)));
        let (at, beats) = match going {
            Some(beat) => {
                let beats = ((captured - beat.at + BEAT / 2).div_euclid(BEAT)).max(0);
                let at = beat.at + beats * BEAT;
                (at + (captured - at) / GAIN, beats)
            }
            None => (captured, 0),
        };
        let due = match going {
            Some(_) => now.max(at + SLACK),
            None => now,
        };
        let refresh = (self.refresh).filter(|(last, _)| (0..STALE).contains(&(now - last)));
        let aimed = refresh.map(|(last, every)| {
            let lead = REFRESHES * every + DRAWING;
            let (soonest, due) = (now + lead, due + lead);
            let on = |time: i64| last + (time - last + every / 2).div_euclid(every) * every;
            let first = last - (last - due).div_euclid(every) * every;
            let steady = going.and_then(|beat| beat.aimed).map(|aimed| {
                let whole = (beats * BEAT + every / 2).div_euclid(every) * every;
                on(aimed + whole)
            });
            // It moves to another refresh only once it is well off, or it
            // would go back and forth where the beat falls on one.
            let near = due - every / 4..due + every + every / 4;
            let at = steady
                .filter(|at| *at >= soonest && near.contains(at))
                .unwrap_or(first);
            (at, every)
        });
        self.beat = Some(Beat {
            at,
            captured,
            aimed: aimed.map(|(at, _)| at),
        });
        // Halfway between the refresh it is to be taken at and the one
        // before, so that neither clock's error matters.
        let from = aimed.map_or(due, |(at, every)| at - every - every / 2);
        from.max(now) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refresh a picture is on the glass at, as measured: 2 refreshes and
    /// some more after it was given, and one after that it is taken at.
    fn on_glass(given: i64, from: i64, every: i64, phase: i64) -> i64 {
        let ready = (given + 2 * every + 1_000_000).max(from + every);
        phase - (phase - ready).div_euclid(every) * every
    }

    /// When pictures were captured and given.
    fn drifting() -> Vec<(i64, i64)> {
        let mut random = 7u64;
        let picture = |n: i64| {
            random = random
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            // As measured: up to 4 ms off the beat, more than that rarely.
            let off = (random >> 40) as i64 % 7_000_000 - 3_500_000;
            let off = if n % 97 == 96 { 6_000_000 } else { off };
            let captured = 1_000_000_000 + n * (BEAT + BEAT / 5000) + off;
            (captured, captured + 800_000)
        };
        (0..1200).map(picture).collect()
    }

    /// The same of a simulator where someone went in and out of the pages of
    /// iOS's Settings, as once measured in the app: microseconds
    /// from the first capture, and from each capture until it was given.
    fn settings() -> Vec<(i64, i64)> {
        let numbers = |line: &str| {
            let (captured, given) = line.split_once(' ').unwrap();
            let captured = 1_000_000_000 + captured.parse::<i64>().unwrap() * 1000;
            (captured, captured + given.parse::<i64>().unwrap() * 1000)
        };
        include_str!("pace/settings.txt")
            .lines()
            .map(numbers)
            .collect()
    }

    /// Runs pictures past a display that refreshes every `every` from `phase`
    /// on. Gives when each went on, unless the next took its place.
    fn shown(pictures: &[(i64, i64)], every: i64, phase: i64, paced: bool) -> Vec<Option<i64>> {
        let mut pacer = Pacer::default();
        let mut glass = Vec::<Option<i64>>::new();
        for &(captured, given) in pictures {
            let from = match paced {
                true => pacer.show_at(captured as u64, given as u64) as i64,
                false => given,
            };
            let at = on_glass(given, from, every, phase);
            for before in glass.iter_mut().rev().take(3) {
                *before = before.filter(|before| *before < at);
            }
            glass.push(Some(at));
            // It is told of a refresh once that was.
            let seen = phase + (given - phase).div_euclid(every) * every;
            pacer.refreshed(seen as u64, every as u64);
        }
        glass
    }

    /// Whether the simulator drew evenly for three pictures either side.
    fn steady(pictures: &[(i64, i64)], n: usize) -> bool {
        n >= 4
            && pictures.get(n - 4..n + 4).is_some_and(|near| {
                near.windows(2)
                    .all(|w| (12_000_000..21_500_000).contains(&(w[1].0 - w[0].0)))
            })
    }

    /// The share of steady pictures that came on after more or less than a
    /// beat, or never, over all phases of the display.
    fn uneven(pictures: &[(i64, i64)], hz: i64, paced: bool) -> f64 {
        let every = 1_000_000_000 / hz;
        let beat = (BEAT + every / 2) / every * every;
        let (mut all, mut off) = (0, 0);
        for phase in 0..8 {
            let glass = shown(pictures, every, every * phase / 8, paced);
            for n in (1..glass.len()).filter(|n| steady(pictures, *n)) {
                all += 1;
                let even = matches!(glass[n - 1..=n], [Some(a), Some(b)] if b - a == beat);
                off += usize::from(!even);
            }
        }
        off as f64 / all as f64
    }

    #[test]
    fn pictures_stay_equally_long_whatever_the_displays_phase() {
        for hz in [60, 120] {
            let share = uneven(&drifting(), hz, true);
            assert!(share < 0.02, "{hz} Hz: {share}");
        }
        let share = uneven(&settings(), 120, true);
        assert!(share < 0.02, "Settings: {share}");
        // What it is for: shown as they come, they don't.
        assert!(uneven(&settings(), 120, false) > 0.08);
    }

    #[test]
    fn evenness_costs_less_than_half_a_refresh() {
        let every = 1_000_000_000 / 120;
        for pictures in [drifting(), settings()] {
            let middle = |paced| {
                let mut ages: Vec<i64> = (0..8)
                    .flat_map(|n| shown(&pictures, every, every * n / 8, paced))
                    .zip(pictures.iter().cycle())
                    .filter_map(|(at, (captured, _))| Some(at? - captured))
                    .collect();
                ages.sort_unstable();
                ages[ages.len() / 2]
            };
            let cost = middle(true) - middle(false);
            assert!(cost < every / 2, "{cost} ns");
        }
    }

    #[test]
    fn the_first_picture_after_a_pause_goes_on_at_once() {
        let mut pacer = Pacer::default();
        for n in 0..10 {
            pacer.show_at(
                1_000_000_000 + n * BEAT as u64,
                1_000_500_000 + n * BEAT as u64,
            );
        }
        let (captured, now) = (2_000_000_000, 2_000_500_000);
        assert_eq!(pacer.show_at(captured, now), now);
    }

    #[test]
    fn a_picture_that_follows_at_once_takes_the_place_of_the_last() {
        let mut pacer = Pacer::default();
        let at = |n: u64| 1_000_000_000 + n * BEAT as u64;
        for n in 0..10 {
            pacer.show_at(at(n), at(n) + 500_000);
        }
        let last = pacer.show_at(at(10), at(10) + 500_000);
        let again = pacer.show_at(at(10) + 1_500_000, at(10) + 2_000_000);
        assert!(again.abs_diff(last) < 1_000_000, "{last} {again}");
        // And the beat goes on as it was.
        let next = pacer.show_at(at(11), at(11) + 500_000);
        assert!(
            next.abs_diff(last + BEAT as u64) < 1_000_000,
            "{last} {next}"
        );
    }
}
