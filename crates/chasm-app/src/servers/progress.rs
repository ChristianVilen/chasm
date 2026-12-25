//! The install's step list: three rows on a rail, each arriving at a
//! checkmark.
//!
//! [`StepMotion`] notes when each step ended and says what the list shows at
//! a moment. Steps that end within an instant of each other are shown
//! [`STAGGER`] apart, so they still read as a sequence. Only the drawing
//! trails: the install, its buttons and its heading never wait for it, and a
//! failure shows at once, with every step before it caught up.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Hsla, Pixels, Rgba, SharedString, Transformation, Window, canvas, div,
    fill, prelude::*, px, relative, size,
};

use super::types::{InstallStep, StepState};
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon, ink_frame, shimmer, status_icon};
use crate::sheet::sentence_case;
use crate::style::{self, Typed as _, motion};

/// The least time between two checkmarks.
const STAGGER: Duration = Duration::from_millis(180);
/// A checkmark arriving: its disc pops in, then the mark is drawn.
const CHECK: Duration = Duration::from_millis(360);
/// How far into the last checkmark the list's border starts to glow.
const FINALE_AFTER: Duration = Duration::from_millis(200);

const COUNT: usize = 3;
/// A step's marker, and the space around the rows' content.
const MARK: gpui::Rems = style::r(16.);
const PAD_X: f32 = 11.;
const PAD_Y: f32 = 8.;
const RAIL: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Pending,
    Running,
    /// Passed this long ago.
    Passed(Duration),
    /// Failed this long ago.
    Failed(Duration),
}

/// When each step's end shows.
#[derive(Default)]
pub(super) struct StepMotion {
    ends: [Option<Instant>; COUNT],
    failed: bool,
}

impl StepMotion {
    /// Takes the steps as they are at `now`. With `failed`, the install as a
    /// whole failed, whether or not a step holds the failure.
    pub(super) fn note(&mut self, steps: &[InstallStep; COUNT], failed: bool, now: Instant) {
        self.failed = failed;
        let mut earliest = now;
        for (end, step) in self.ends.iter_mut().zip(steps) {
            match step.state {
                StepState::Pending | StepState::Running => *end = None,
                StepState::Passed { .. } | StepState::Failed { .. } => {
                    let at = end.get_or_insert(earliest);
                    if failed {
                        *at = (*at).min(now);
                    }
                    earliest = earliest.max(*at + STAGGER);
                }
            }
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// What step `ix` shows at `now`: a step whose turn hasn't come looks as
    /// it did before it ended, and the one after it waits.
    fn shown(&self, steps: &[InstallStep; COUNT], ix: usize, now: Instant) -> Shown {
        let since = |ix: usize| {
            let end = self.ends[ix]?;
            now.checked_duration_since(end)
        };
        match (&steps[ix].state, since(ix)) {
            (StepState::Passed { .. }, Some(ago)) => Shown::Passed(ago),
            (StepState::Failed { .. }, Some(ago)) => Shown::Failed(ago),
            (StepState::Pending, _) => Shown::Pending,
            _ if ix == 0 || since(ix - 1).is_some() => Shown::Running,
            _ => Shown::Pending,
        }
    }

    /// How long ago the list's closing glow began, once every step passed.
    fn finale(&self, steps: &[InstallStep; COUNT], now: Instant) -> Option<Duration> {
        let passed = |s: &InstallStep| matches!(s.state, StepState::Passed { .. });
        if self.failed || !steps.iter().all(passed) {
            return None;
        }
        now.checked_duration_since(self.ends[COUNT - 1]? + FINALE_AFTER)
    }

    /// Whether anything here still moves at `now`.
    fn moving(&self, now: Instant) -> bool {
        let settles = FINALE_AFTER + motion::TINT;
        (self.ends.iter().flatten()).any(|end| now < *end + settles)
    }
}

/// How far `ago` is through `span`, from 0 to 1.
fn through(ago: Duration, span: Duration) -> f32 {
    (ago.as_secs_f32() / span.as_secs_f32()).clamp(0., 1.)
}

fn ease_out(t: f32) -> f32 {
    1. - (1. - t) * (1. - t)
}

/// Eases to 1, going a tenth past it on the way.
fn overshoot(t: f32) -> f32 {
    let (back, u) = (1.70158, t - 1.);
    1. + (back + 1.) * u * u * u + back * u * u
}

/// The step list, drawn as it is now. It asks for the next frame only while
/// something in it moves.
pub(super) fn step_list(
    steps: &[InstallStep; COUNT],
    motion: &StepMotion,
    window: &mut Window,
    cx: &App,
) -> gpui::Div {
    let mut now = Instant::now();
    if cx.reduce_motion() {
        // Every end is long past, so the list draws settled.
        now += Duration::from_secs(60);
    } else if motion.moving(now) {
        window.request_animation_frame();
    }
    draw(steps, motion, now)
}

fn draw(steps: &[InstallStep; COUNT], motion: &StepMotion, now: Instant) -> gpui::Div {
    let shown: [Shown; COUNT] = std::array::from_fn(|ix| motion.shown(steps, ix, now));
    // How much of the rail below a step is filled.
    let rail = |ix: usize| match shown[ix] {
        Shown::Passed(ago) => ease_out(through(ago, CHECK)),
        _ => 0.,
    };
    let glow = (motion.finale(steps, now)).map_or(0., |ago| 1. - through(ago, motion::TINT));
    div()
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::mix(style::run(), 0.6 * glow, style::border()))
        .bg(style::mix(style::run(), 0.05 * glow, style::panel()))
        .overflow_hidden()
        .children(steps.iter().enumerate().map(|(ix, step)| {
            let above = (ix > 0).then(|| (rail(ix - 1) * 2. - 1.).max(0.));
            let below = (ix + 1 < COUNT).then(|| (rail(ix) * 2.).min(1.));
            row(ix, step, shown[ix], above, below)
        }))
}

/// One step, with the halves of the rail that reach its marker from the
/// steps around it, each filled by its share.
fn row(
    ix: usize,
    step: &InstallStep,
    shown: Shown,
    above: Option<f32>,
    below: Option<f32>,
) -> AnyElement {
    let failed = match shown {
        Shown::Failed(ago) => Some(ease_out(through(ago, motion::GLYPH))),
        _ => None,
    };
    let message = match (&step.state, shown) {
        (StepState::Failed { message }, Shown::Failed(_)) => Some(sentence_case(message)),
        _ => None,
    };
    // Beside the title, so that a step passing moves nothing below it.
    let detail = match (&step.state, shown) {
        (
            StepState::Passed {
                detail: Some(detail),
            },
            Shown::Passed(ago),
        ) => Some(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .opacity(ease_out(through(ago, CHECK)))
                .child(sentence_case(detail)),
        ),
        _ => None,
    };
    let rail = |share: f32| {
        div()
            .absolute()
            .left(style::r(PAD_X + (16. - RAIL) / 2.))
            .w(style::r(RAIL))
            .bg(style::border())
            .child(div().w_full().h(relative(share)).bg(style::run()))
    };
    let title: AnyElement = match shown {
        Shown::Running => shimmer(step.title, style::text2(), style::strong()),
        _ => step.title.into_any_element(),
    };
    let color = match shown {
        Shown::Pending => style::muted(),
        Shown::Running | Shown::Failed(_) => style::text(),
        Shown::Passed(ago) => style::mix(
            style::text2(),
            ease_out(through(ago, CHECK)),
            style::strong(),
        ),
    };
    div()
        .id(SharedString::from(format!("server-setup-step-{ix}")))
        .children(maybe_target(|| format!("server-setup-step-{ix}")))
        .relative()
        .flex()
        .gap(style::r(9.))
        .px(style::r(PAD_X))
        .py(style::r(PAD_Y))
        .when_some(failed, |d, t| {
            d.bg(style::mix(style::fail(), 0.06 * t, style::panel()))
        })
        .children(above.map(|share| rail(share).top_0().h(style::r(PAD_Y - 2.))))
        .children(below.map(|share| rail(share).top(style::r(PAD_Y + 18.)).bottom_0()))
        .child(marker(shown))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .min_h(MARK)
                        .flex()
                        .items_center()
                        .gap(style::r(12.))
                        .ty(style::ty::LABEL)
                        .text_color(color)
                        .child(div().flex_none().child(title))
                        .children(detail),
                )
                .children(message.map(|message| {
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::mix(style::fail(), 0.55, style::muted()))
                        .child(message)
                })),
        )
        .into_any_element()
}

fn marker(shown: Shown) -> AnyElement {
    let slot = div().flex_none().relative().size(MARK);
    let layer = |glyph: AnyElement| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(glyph)
    };
    let spinner = || status_icon(Icon::StatusRunning, style::icon::I12, style::run());
    // A spinner fades only through an ink frame, not a div's opacity.
    let leaving = |ago: Duration| {
        let t = through(ago, motion::SWAP);
        (t < 1.).then(|| {
            div()
                .absolute()
                .inset_0()
                .child(ink_frame(1. - t, layer(spinner())))
        })
    };
    match shown {
        Shown::Pending => slot.child(layer(status_icon(
            Icon::StepPending,
            style::icon::I10,
            style::faint(),
        ))),
        Shown::Running => slot.child(layer(spinner())),
        Shown::Passed(ago) => {
            let t = through(ago, CHECK);
            // The mark's stroke only ever goes right, so uncovering it from
            // the left draws it.
            let drawn = ease_out(((t - 0.2) / 0.55).clamp(0., 1.));
            let scale = overshoot(t);
            slot.children(leaving(ago))
                .child(disc(style::run(), t))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(drawn))
                        .overflow_hidden()
                        .child(
                            div()
                                .size(MARK)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    icon(Icon::Check, style::icon::I12)
                                        .text_color(style::run())
                                        .with_transformation(Transformation::scale(size(
                                            scale, scale,
                                        ))),
                                ),
                        ),
                )
        }
        Shown::Failed(ago) => {
            let t = ease_out(through(ago, motion::GLYPH));
            let x = status_icon(Icon::X, style::icon::I12, style::fail());
            slot.children(leaving(ago)).child(layer(x).opacity(t))
        }
    }
    .into_any_element()
}

/// The disc behind a checkmark at `t` of its arrival. It pops in a little
/// past its size, bright, and settles to a tint as a ring of its colour
/// spreads and is gone.
fn disc(color: Rgba, t: f32) -> impl IntoElement {
    let bloom = 1. - ease_out(t);
    let tint = move |alpha: f32| Hsla::from(color).opacity(alpha);
    let round = move |bounds: Bounds<Pixels>, by: f32, color: Hsla| {
        let side = bounds.size.width * by;
        let at = Bounds::centered_at(bounds.center(), size(side, side));
        fill(at, color).corner_radii(side / 2.)
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if bloom > 0. {
                window.paint_quad(round(bounds, 1. + 0.7 * ease_out(t), tint(0.22 * bloom)));
            }
            let side = overshoot(t).max(0.);
            if bounds.size.width * side > px(0.) {
                window.paint_quad(round(bounds, side, tint(0.16 + 0.34 * bloom)));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn steps(states: [StepState; COUNT]) -> [InstallStep; COUNT] {
        let mut steps = InstallStep::initial_three();
        for (step, state) in steps.iter_mut().zip(states) {
            step.state = state;
        }
        steps
    }

    fn passed() -> StepState {
        StepState::Passed { detail: None }
    }

    fn failed() -> StepState {
        StepState::Failed {
            message: "no".into(),
        }
    }

    fn all(motion: &StepMotion, steps: &[InstallStep; COUNT], now: Instant) -> [Shown; COUNT] {
        std::array::from_fn(|ix| motion.shown(steps, ix, now))
    }

    #[test]
    fn steps_that_end_together_show_one_after_another() {
        let start = Instant::now();
        let mut motion = StepMotion::default();
        let one = steps([passed(), StepState::Running, StepState::Pending]);
        motion.note(&one, false, start);
        assert_eq!(
            all(&motion, &one, start),
            [Shown::Passed(MS(0)), Shown::Running, Shown::Pending]
        );
        let two = steps([passed(), passed(), StepState::Running]);
        motion.note(&two, false, start + MS(1));
        let three = steps([passed(), passed(), passed()]);
        motion.note(&three, false, start + MS(2));
        assert_eq!(
            all(&motion, &three, start + MS(10)),
            [Shown::Passed(MS(10)), Shown::Running, Shown::Pending]
        );
        assert_eq!(
            all(&motion, &three, start + STAGGER),
            [Shown::Passed(STAGGER), Shown::Passed(MS(0)), Shown::Running]
        );
        assert_eq!(
            motion.shown(&three, 2, start + STAGGER * 2),
            Shown::Passed(MS(0))
        );
    }

    #[test]
    fn a_step_that_took_its_time_shows_its_end_at_once() {
        let start = Instant::now();
        let mut motion = StepMotion::default();
        let one = steps([passed(), StepState::Running, StepState::Pending]);
        motion.note(&one, false, start);
        let two = steps([passed(), passed(), StepState::Running]);
        let later = start + MS(4000);
        motion.note(&two, false, later);
        assert_eq!(
            all(&motion, &two, later),
            [
                Shown::Passed(MS(4000)),
                Shown::Passed(MS(0)),
                Shown::Running
            ]
        );
    }

    #[test]
    fn a_failure_never_waits_for_the_steps_before_it() {
        let start = Instant::now();
        let mut motion = StepMotion::default();
        let two = steps([passed(), passed(), StepState::Running]);
        motion.note(&two, false, start);
        let three = steps([passed(), passed(), failed()]);
        motion.note(&three, true, start + MS(5));
        assert_eq!(
            all(&motion, &three, start + MS(5)),
            [
                Shown::Passed(MS(5)),
                Shown::Passed(MS(0)),
                Shown::Failed(MS(0))
            ]
        );
        assert_eq!(motion.finale(&three, start + MS(5000)), None);
    }

    #[test]
    fn the_list_glows_once_and_only_when_the_install_worked() {
        let start = Instant::now();
        let done = steps([passed(), passed(), passed()]);
        let mut motion = StepMotion::default();
        motion.note(&done, false, start);
        let last = start + STAGGER * 2;
        assert_eq!(motion.finale(&done, last), None);
        assert_eq!(motion.finale(&done, last + FINALE_AFTER), Some(MS(0)));
        // Later notes of the same steps don't start anything over.
        motion.note(&done, false, start + MS(5000));
        assert!(motion.moving(last));
        assert!(!motion.moving(start + MS(5000)));

        // Every step passed, but the server couldn't be registered.
        let mut motion = StepMotion::default();
        motion.note(&done, true, start);
        assert_eq!(motion.finale(&done, start + MS(5000)), None);
    }

    #[test]
    fn a_retry_starts_the_list_over() {
        let start = Instant::now();
        let mut motion = StepMotion::default();
        let tried = steps([passed(), failed(), StepState::Pending]);
        motion.note(&tried, true, start);
        let again = steps([StepState::Running, StepState::Pending, StepState::Pending]);
        motion.note(&again, false, start + MS(50));
        assert!(!motion.moving(start + MS(50)));
        assert_eq!(
            all(&motion, &again, start + MS(50)),
            [Shown::Running, Shown::Pending, Shown::Pending]
        );
    }

    #[test]
    fn a_check_passes_its_size_a_little_and_ends_on_it() {
        assert!(overshoot(0.).abs() < 1e-4);
        assert!((overshoot(1.) - 1.).abs() < 1e-4);
        let peak = (0..=100).map(|t| overshoot(t as f32 / 100.));
        let peak = peak.fold(0., f32::max);
        assert!((1.05..1.15).contains(&peak), "{peak}");
    }
}
