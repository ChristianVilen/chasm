//! The logo a long launch shows, its two halves drifting apart and back.
//! Once the content is in they close, and the mark goes before any of the
//! content under it can be read.

use std::time::Duration;

use gpui::{IntoElement, Pixels, Rgba, Styled as _, Window, point, px};

/// The mark, in points; its drawing is [`MARK_UNITS`] wide and tall.
pub(super) const MARK: f32 = 56.;
const MARK_UNITS: f32 = 96.;
/// The gap between the halves across the crack, in points: as the logo
/// has it, and the widest and narrowest of the drift.
const GAP: f32 = 4.7;
const GAP_WIDE: f32 = 10.;
const GAP_NARROW: f32 = 7.;
/// Durations, in seconds: a drift apart and back, the mark fading in, and
/// its halves first parting.
const BREATH: f32 = 2.4;
const LOGO_IN: f32 = 0.24;
const PART: f32 = 0.8;
/// The halves closing, and the mark fading out from partway through it.
const CLOSE: f32 = 0.11;
const LOGO_OUT_FROM: f32 = 0.05;
const LOGO_OUT: f32 = 0.08;
/// A mark that has only begun to show goes this fast, without closing.
const LOGO_CUT: f32 = 0.08;

/// When the mark is gone, counted from the content coming in.
pub(super) const GONE: Duration = Duration::from_millis(130);

pub(super) fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// The mark `shown` seconds after it began to show: its gap and opacity.
fn drifting(shown: f32) -> (f32, f32) {
    let turn = (shown - PART).max(0.) / BREATH * std::f32::consts::TAU;
    let breath = (GAP_WIDE + GAP_NARROW) / 2. + (GAP_WIDE - GAP_NARROW) / 2. * turn.cos();
    let gap = GAP + (breath - GAP) * ease_in_out(shown / PART);
    (gap, ease_out(shown / LOGO_IN))
}

/// The mark `after` seconds after the content came, `shown` seconds into
/// its showing; `None` once it is gone.
fn closing(shown: f32, after: f32) -> Option<(f32, f32)> {
    let (gap, opacity) = drifting(shown);
    // Barely there, or not parted yet: nothing to close.
    if opacity < 0.6 || gap < GAP + 1. {
        return (after < LOGO_CUT).then(|| (gap, opacity * (1. - after / LOGO_CUT)));
    }
    // Slow to start and fast at the end, as things that fall shut are.
    let shut = (after / CLOSE).min(1.).powi(2);
    let out = ((after - LOGO_OUT_FROM) / LOGO_OUT).max(0.);
    (out < 1.).then_some((gap + (GAP - gap) * shut, opacity * (1. - out)))
}

/// The mark's gap and opacity: `waited` since the window opened, less what
/// passed since the content came, which is `after`.
pub(super) fn mark(
    waited: Duration,
    delay: Duration,
    after: Option<Duration>,
    still: bool,
) -> Option<(f32, f32)> {
    let shown = waited.checked_sub(delay)?.as_secs_f32();
    match (still, after) {
        (true, None) => Some((GAP, 1.)),
        (true, Some(_)) => None,
        (false, None) => Some(drifting(shown)),
        (false, Some(after)) => closing(shown, after.as_secs_f32()),
    }
}

/// The logo's halves as the SVGs draw them, `assets/logo-dark.svg` and
/// `assets/logo-light.svg`: each facet's colour on a dark and on a light
/// background, and its outline.
const LEFT: [(u32, u32, &str); 5] = [
    (
        0x8196a6,
        0x728a9d,
        "M1 33Q1 31 3 29L22 6Q23 4 26 4L62 1 36 42 50 54 36 94 5 80Q1 78 1 74Z",
    ),
    (0xbcced9, 0xa3bacc, "M9 72 24 23 62 1 36 42 50 54Z"),
    (
        0xdce8ee,
        0xc3d4df,
        "M1 32Q1 31 3 29L22 6Q23 4 26 4L62 1 24 23Z",
    ),
    (0x526a7c, 0x496377, "M9 72 50 54 36 94 5 80Q3 79 2 77Z"),
    (0x354d5e, 0x2d4658, "M9 72 36 94 5 80Q3 79 2 77Z"),
];
const RIGHT: [(u32, u32, &str); 4] = [
    (
        0x10b981,
        0x08a171,
        "M49 40 69 5 92 16Q94 17 94 20V73Q94 76 92 78L88 82Q87 83 84 84L39 95 60 54Z",
    ),
    (0x83f5c5, 0x5fddac, "M49 40 69 5 92 16 73 32Z"),
    (0x43dea0, 0x28c38d, "M49 40 73 32 65 65 39 95 60 54Z"),
    (
        0x00845d,
        0x007555,
        "M39 95 65 65 94 49V73Q94 76 92 78L88 82Q87 83 84 84Z",
    ),
];

/// Across the crack, from the left half to the right.
const ACROSS: (f32, f32) = (0.845, 0.535);

/// The mark in the middle of what holds it. It only paints, so clicks go
/// through it.
pub(super) fn paint(gap: f32, opacity: f32, dark: bool) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let rem = window.rem_size() / chasm_ui::tokens::REM;
            let unit = MARK / MARK_UNITS * rem;
            let apart = (gap - GAP) / 2. * rem;
            let corner =
                bounds.center() - point(px(MARK_UNITS / 2. * unit), px(MARK_UNITS / 2. * unit));
            let mut half = |facets: &[(u32, u32, &str)], side: f32| {
                let at = corner + point(px(ACROSS.0 * apart * side), px(ACROSS.1 * apart * side));
                for (on_dark, on_light, outline) in facets {
                    let color = gpui::rgb(if dark { *on_dark } else { *on_light });
                    fill(
                        outline,
                        at,
                        unit,
                        Rgba {
                            a: opacity,
                            ..color
                        },
                        window,
                    );
                }
            };
            half(&LEFT, -1.);
            half(&RIGHT, 1.);
        },
    )
    .absolute()
    .inset_0()
}

/// Fills an outline of absolute `M`, `L`, `Q`, `V` and `Z`, all the logo has.
fn fill(outline: &str, at: gpui::Point<Pixels>, unit: f32, color: Rgba, window: &mut Window) {
    let place = |x: f32, y: f32| at + point(px(x * unit), px(y * unit));
    let mut path = gpui::PathBuilder::fill();
    let mut x = 0.;
    for (command, numbers) in commands(outline) {
        match command {
            'M' | 'L' => {
                for (i, to) in numbers.as_chunks::<2>().0.iter().enumerate() {
                    x = to[0];
                    match command == 'M' && i == 0 {
                        true => path.move_to(place(to[0], to[1])),
                        false => path.line_to(place(to[0], to[1])),
                    }
                }
            }
            'Q' => {
                for to in numbers.as_chunks::<4>().0 {
                    x = to[2];
                    path.curve_to(place(to[2], to[3]), place(to[0], to[1]));
                }
            }
            'V' => {
                for y in &numbers {
                    path.line_to(place(x, *y));
                }
            }
            _ => path.close(),
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn commands(outline: &str) -> impl Iterator<Item = (char, Vec<f32>)> + '_ {
    let starts: Vec<usize> = (outline.char_indices())
        .filter(|(_, c)| c.is_ascii_alphabetic())
        .map(|(i, _)| i)
        .collect();
    (0..starts.len()).map(move |k| {
        let end = starts.get(k + 1).copied().unwrap_or(outline.len());
        let command = outline[starts[k]..].chars().next().unwrap_or('Z');
        let numbers = outline[starts[k] + 1..end]
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        (command, numbers)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(600);

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_launch_over_before_the_delay_never_shows_the_mark() {
        assert_eq!(mark(at(400), DELAY, None, false), None);
        assert_eq!(mark(at(400), DELAY, Some(at(0)), false), None);
    }

    #[test]
    fn the_halves_close_from_where_they_were_then_the_mark_goes() {
        let waited = DELAY + at(1500);
        let (gap, opacity) = mark(waited, DELAY, None, false).unwrap();
        assert!((GAP_NARROW..=GAP_WIDE).contains(&gap) && opacity == 1.);
        assert_eq!(mark(waited, DELAY, Some(at(0)), false), Some((gap, 1.)));
        let (shut, _) = mark(waited, DELAY, Some(at(115)), false).unwrap();
        assert!((shut - GAP).abs() < 0.01);
        assert_eq!(mark(waited, DELAY, Some(GONE), false), None);
    }

    #[test]
    fn a_still_mark_neither_drifts_nor_closes() {
        assert_eq!(mark(DELAY + at(900), DELAY, None, true), Some((GAP, 1.)));
        assert_eq!(mark(DELAY + at(900), DELAY, Some(at(0)), true), None);
    }

    #[test]
    fn every_facet_parses_whole() {
        for (_, _, outline) in LEFT.iter().chain(&RIGHT) {
            for (command, numbers) in commands(outline) {
                let n = numbers.len();
                assert!(match command {
                    'M' | 'L' => n >= 2 && n % 2 == 0,
                    'Q' => n == 4,
                    'V' => n == 1,
                    'Z' => n == 0,
                    _ => false,
                });
            }
        }
    }
}
