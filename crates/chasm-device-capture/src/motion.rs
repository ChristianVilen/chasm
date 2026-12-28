//! Whether the screen is changing to something else, as when a sheet slides
//! in.
//!
//! An app has a new sheet in its accessibility tree, at its final place, from
//! the moment it begins to open, but takes no touches anywhere until it is
//! there. Only the picture tells when that is. What moves all the time, such
//! as a video, says nothing of it.

use std::time::Duration;

/// Points of the screen that are looked at, a few of a device's own points
/// apart: the last of a sheet's way moves little but the edges of its text.
pub const COLUMNS: usize = 120;
pub const ROWS: usize = 240;

const MS: u64 = 1_000_000;
/// How long nothing may move for the screen to be at rest. Sheets pause for up
/// to 75 ms before they move.
const REST: u64 = 100 * MS;
/// A place that has moved for this long, with no longer pause than that, is
/// one that always does. Even an app that starts and opens a sheet at once is
/// done sooner.
const ALWAYS: u64 = 2000 * MS;
const PAUSE: u64 = 500 * MS;
/// How many points must change at once to matter: more than a spinner, a
/// cursor or a clock has, and fewer than the last of a sheet's way.
const ENOUGH: usize = ROWS * COLUMNS / 1000;
/// How far a color must change to count. Shadows and glass go on changing a
/// little after a sheet takes touches.
const APART: u8 = 8;
/// Places are blocks of this many points each way. A video doesn't move
/// everywhere at once, so the blocks around go with one.
const BLOCK: usize = 12;
const ACROSS: usize = COLUMNS / BLOCK;
const DOWN: usize = ROWS / BLOCK;

pub type Color = [u8; 3];

/// What moved, from samples of the picture taken at each change. All times are
/// nanoseconds.
#[derive(Default)]
pub struct Motion {
    /// The colors that later ones are compared with, row by row.
    seen: Vec<Color>,
    /// From when to when each block has moved.
    moved: Vec<Option<(u64, u64)>>,
    /// When something was last on its way to somewhere.
    last: Option<u64>,
}

impl Motion {
    /// Takes in the picture as of `now`.
    pub fn see(&mut self, colors: &[Color], now: u64) {
        if self.seen.len() != colors.len() || colors.len() != ROWS * COLUMNS {
            *self = Self {
                seen: colors.to_vec(),
                moved: vec![None; ACROSS * DOWN],
                last: None,
            };
            return;
        }
        let mut changed = [0; ACROSS * DOWN];
        for (index, (seen, color)) in self.seen.iter_mut().zip(colors).enumerate() {
            // One that changes slowly is compared with what it was at first.
            if seen.iter().zip(color).any(|(a, b)| a.abs_diff(*b) > APART) {
                *seen = *color;
                changed[index / COLUMNS / BLOCK * ACROSS + index % COLUMNS / BLOCK] += 1;
            }
        }
        for (moved, _) in self.moved.iter_mut().zip(changed).filter(|(_, n)| *n > 0) {
            let from = moved.filter(|(_, to)| now.saturating_sub(*to) < PAUSE);
            *moved = Some((from.map_or(now, |(from, _)| from), now));
        }
        let new =
            (0..changed.len()).filter(|block| changed[*block] > 0 && !self.always(*block, now));
        if new.map(|block| changed[block]).sum::<usize>() >= ENOUGH {
            self.last = Some(now);
        }
    }

    /// Whether nothing is on its way to somewhere.
    pub fn is_at_rest(&self, now: u64) -> bool {
        self.still_for(now) >= Duration::from_nanos(REST)
    }

    /// How long nothing has been on its way to somewhere.
    pub fn still_for(&self, now: u64) -> Duration {
        self.last.map_or(Duration::MAX, |last| {
            Duration::from_nanos(now.saturating_sub(last))
        })
    }

    /// Whether something in the block or beside it always moves.
    fn always(&self, block: usize, now: u64) -> bool {
        let (row, column) = (block / ACROSS, block % ACROSS);
        let rows = row.saturating_sub(1)..=(row + 1).min(DOWN - 1);
        let mut around = rows.flat_map(|row| {
            (column.saturating_sub(1)..=(column + 1).min(ACROSS - 1))
                .map(move |column| row * ACROSS + column)
        });
        around.any(|block| {
            self.moved[block]
                .is_some_and(|(from, to)| to - from >= ALWAYS && now.saturating_sub(to) < PAUSE)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: u64 = 16;

    /// Shows frames from `from` to `to` in milliseconds in which the given
    /// rows and columns have another color each time.
    fn play(
        motion: &mut Motion,
        (from, to): (u64, u64),
        moves: impl Fn(u64, usize, usize) -> bool,
    ) {
        for ms in (from..to).step_by(FRAME as usize) {
            let color = |index: usize| match moves(ms, index / COLUMNS, index % COLUMNS) {
                true => [(ms / FRAME * 20 % 200) as u8 + 20; 3],
                false => [0; 3],
            };
            let colors: Vec<Color> = (0..ROWS * COLUMNS).map(color).collect();
            motion.see(&colors, ms * MS);
        }
    }

    fn at_rest(motion: &Motion, ms: u64) -> bool {
        motion.is_at_rest(ms * MS)
    }

    #[test]
    fn a_sheet_is_waited_for_until_it_has_been_still_for_a_moment() {
        let mut motion = Motion::default();
        assert!(at_rest(&motion, 0));
        play(&mut motion, (0, 100), |_, _, _| false);
        assert!(at_rest(&motion, 100));
        play(&mut motion, (100, 500), |_, row, _| row > 120);
        assert!(!at_rest(&motion, 500) && !at_rest(&motion, 560));
        assert!(at_rest(&motion, 600));
    }

    #[test]
    fn what_is_small_or_hardly_changes_does_not_matter() {
        let mut motion = Motion::default();
        play(&mut motion, (0, 500), |_, row, column| {
            row < 5 && column < 5
        });
        assert!(at_rest(&motion, 500));
        let mut motion = Motion::default();
        for ms in 0..APART {
            motion.see(&[[ms; 3]; ROWS * COLUMNS], u64::from(ms) * MS);
        }
        assert!(at_rest(&motion, 8));
        // But a slow change adds up.
        motion.see(&[[APART + 1; 3]; ROWS * COLUMNS], 9 * MS);
        assert!(!at_rest(&motion, 10));
    }

    #[test]
    fn a_video_is_passed_over_and_a_sheet_beside_it_is_not() {
        // Something moves in half of it at a time.
        let video = |ms: u64, row: usize, column: usize| {
            row < 60 && (column < 60) == (ms / 160).is_multiple_of(2)
        };
        let mut motion = Motion::default();
        play(&mut motion, (0, 1500), video);
        assert!(!at_rest(&motion, 1500));
        play(&mut motion, (1500, 5000), video);
        assert!(at_rest(&motion, 5000));
        play(&mut motion, (5000, 5200), |ms, row, column| {
            video(ms, row, column) || row > 120
        });
        assert!(!at_rest(&motion, 5200));
    }

    #[test]
    fn a_place_that_has_become_still_is_like_any_other() {
        let mut motion = Motion::default();
        play(&mut motion, (0, 3000), |_, row, _| row > 120);
        assert!(at_rest(&motion, 3000));
        play(&mut motion, (3000, 3600), |_, _, _| false);
        play(&mut motion, (3600, 3800), |_, row, _| row > 120);
        assert!(!at_rest(&motion, 3800));
    }

    #[test]
    fn a_picture_that_cannot_be_read_begins_anew() {
        let mut motion = Motion::default();
        play(&mut motion, (0, 200), |_, _, _| true);
        motion.see(&[], 200 * MS);
        assert!(at_rest(&motion, 200));
    }
}
