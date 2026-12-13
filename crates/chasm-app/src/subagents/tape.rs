//! The step tape: one tick per step a subagent took, newest at the
//! right. A tick's height says what kind of step it was (short for a
//! read or search, medium for a command, tall for an edit), its colour
//! how it went: red failed or denied, amber waiting on an approval, the
//! run colour and pulsing for the step under way. The left end fades
//! where there are more steps than ticks shown.

use std::time::Duration;

use chasm_model::{StepCounts, StepKind, StepMark};
use gpui::{
    AnimationExt, AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div,
};

use super::{COMPACT_TICKS, Tape};
use crate::style;

/// How much of a tape shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapeForm {
    /// The dock's: the latest [`COMPACT_TICKS`] steps in a fixed width.
    Compact,
    /// The pane header's: the latest `fit` steps ([`wide_fit`]), across
    /// the width it is given.
    Wide { fit: usize },
}

/// A tick's width and the gap after it, in design pixels.
const TICK: f32 = 2.;
const GAP: f32 = 2.;
/// The tape's height, and each kind of tick's.
const HEIGHT: f32 = 12.;
const SHORT: f32 = 4.;
const MEDIUM: f32 = 7.;
const TALL: f32 = 11.;
/// The share of the ticks shown that fade in from the left when some
/// don't fit.
const FADE_SHARE: f32 = 0.3;
/// One pulse of the step under way.
const PULSE: Duration = Duration::from_millis(1100);

/// `tape` as ticks in `form`, its tooltip saying what the steps were;
/// `id` keys it among its siblings.
pub fn step_tape(id: impl Into<ElementId>, tape: &Tape, form: TapeForm, cx: &App) -> AnyElement {
    let id: ElementId = id.into();
    let shown = match form {
        TapeForm::Compact => COMPACT_TICKS,
        TapeForm::Wide { fit } => fit,
    };
    let marks = tape.last(shown);
    let over = tape.total() as usize > marks.len();
    let still = cx.reduce_motion();
    let tick_key = SharedString::from(format!("{id:?}-tick"));
    let fading = if over {
        ((marks.len() as f32 * FADE_SHARE).ceil() as usize).max(1)
    } else {
        0
    };
    let ticks = marks.iter().enumerate().map(|(ix, &(kind, mark))| {
        let fade = if ix < fading {
            (ix as f32 + 1.) / (fading as f32 + 1.)
        } else {
            1.
        };
        let tick = tick(kind, mark).opacity(fade);
        if mark == StepMark::Current && !still {
            tick.with_animation(
                ElementId::NamedInteger(tick_key.clone(), ix as u64),
                gpui::Animation::new(PULSE).repeat(),
                move |el, delta| {
                    // Down to 0.3 halfway through, and back.
                    let dip = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
                    el.opacity(fade * (1. - 0.7 * dip))
                },
            )
            .into_any_element()
        } else {
            tick.into_any_element()
        }
    });
    let tip = SharedString::from(tape_tip(&tape.counts, tape.total()));
    let row = div()
        .id(id)
        .flex_none()
        .flex()
        .items_end()
        .gap(style::r(GAP))
        .h(style::r(HEIGHT))
        .overflow_hidden()
        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .children(ticks);
    match form {
        TapeForm::Compact => row
            .justify_end()
            .w(style::r(COMPACT_TICKS as f32 * (TICK + GAP) - GAP))
            .into_any_element(),
        // As wide as its ticks from the left of the room it has, and cut
        // at its oldest end if that room is short.
        TapeForm::Wide { .. } => row
            .flex_shrink(1.)
            .min_w_0()
            .max_w_full()
            .justify_end()
            .into_any_element(),
    }
}

/// How many ticks a wide tape `width` across shows, at rem size `rem`.
pub fn wide_fit(width: gpui::Pixels, rem: gpui::Pixels) -> usize {
    let gap = style::r(GAP).to_pixels(rem);
    let step = style::r(TICK + GAP).to_pixels(rem);
    ((width + gap) / step).floor().max(1.) as usize
}

fn tick(kind: StepKind, mark: StepMark) -> gpui::Div {
    let height = match (mark, kind) {
        (StepMark::Waiting, _) => MEDIUM,
        (_, StepKind::Edit) => TALL,
        (_, StepKind::Command) => MEDIUM,
        (_, StepKind::Read | StepKind::Search | StepKind::Other) => SHORT,
    };
    let color = match (mark, kind) {
        (StepMark::Failed, _) => style::fail(),
        (StepMark::Waiting, _) => style::wait(),
        (StepMark::Current, _) => style::run(),
        (StepMark::Done, StepKind::Edit) => style::text2(),
        (StepMark::Done, StepKind::Command) => style::muted(),
        (StepMark::Done, _) => style::faint(),
    };
    div()
        .flex_none()
        .w(style::r(TICK))
        .h(style::r(height))
        .rounded(style::r(1.))
        .bg(color)
}

/// What a tape's tooltip says of `total` steps counted as `counts`:
/// "14 steps: 8 read or searched, 4 edited, 2 ran. Tall ticks are
/// edits, red ones failed."
pub fn tape_tip(counts: &StepCounts, total: u32) -> String {
    if total == 0 {
        return "No steps yet".to_owned();
    }
    let steps = match total {
        1 => "1 step".to_owned(),
        n => format!("{n} steps"),
    };
    format!(
        "{steps}: {} read or searched, {} edited, {} ran. Tall ticks are edits, red ones failed.",
        counts.read + counts.search,
        counts.edit,
        counts.command,
    )
}
