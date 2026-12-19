//! The step tape: one tick per step a subagent took, newest at the
//! right. A tick's height says what kind of step it was (short for a
//! read or search, medium for a command, tall for an edit), its colour
//! how it went: red failed or denied, amber waiting on an approval, the
//! run colour and pulsing for the step under way. The left end fades
//! where there are more steps than ticks shown.

use std::time::Duration;

use chasm_model::{StepCounts, StepKind, StepMark};
use gpui::{
    AnyElement, App, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, size,
};

use super::{COMPACT_TICKS, Tape};
use crate::style;

/// How much of a tape shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapeForm {
    /// The dock's: the latest [`COMPACT_TICKS`] steps in a fixed width,
    /// cut at its oldest end where the row is short.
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
/// One pulse of the step under way, and how faint it gets halfway.
const PULSE: Duration = Duration::from_millis(1100);
const PULSE_LOW: f32 = 0.3;
/// A tick's corner radius, in design pixels.
const RADIUS: f32 = 1.;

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
        if mark == StepMark::Current && !still {
            // On the spinners' clock, in their layer: it redraws neither
            // the view holding the tape nor the window more often than
            // the spinners beside it do.
            crate::icons::pulse(
                size(px(TICK), px(tick_height(kind, mark))),
                px(RADIUS),
                Hsla::from(tick_color(kind, mark)).opacity(fade),
                PULSE_LOW,
                PULSE,
            )
        } else {
            tick(kind, mark).opacity(fade).into_any_element()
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
            .flex_shrink(1.)
            .min_w_0()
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
    div()
        .flex_none()
        .w(style::r(TICK))
        .h(style::r(tick_height(kind, mark)))
        .rounded(style::r(RADIUS))
        .bg(tick_color(kind, mark))
}

/// A tick's height, in design pixels.
fn tick_height(kind: StepKind, mark: StepMark) -> f32 {
    match (mark, kind) {
        (StepMark::Waiting, _) => MEDIUM,
        (_, StepKind::Edit) => TALL,
        (_, StepKind::Command) => MEDIUM,
        (_, StepKind::Read | StepKind::Search | StepKind::Other) => SHORT,
    }
}

fn tick_color(kind: StepKind, mark: StepMark) -> gpui::Rgba {
    match (mark, kind) {
        (StepMark::Failed, _) => style::fail(),
        (StepMark::Waiting, _) => style::wait(),
        (StepMark::Current, _) => style::working(),
        (StepMark::Done, StepKind::Edit) => style::text2(),
        (StepMark::Done, StepKind::Command) => style::muted(),
        (StepMark::Done, _) => style::faint(),
    }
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chasm_model::{StepCounts, StepKind, StepMark};
    use chasm_ui::spin::{SPIN_FRAME, layer_paints};
    use gpui::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, Window, div,
    };

    use super::{TapeForm, step_tape};
    use crate::icons::{Spinners, spin_scope};
    use crate::subagents::Tape;

    thread_local! {
        static RENDERS: Cell<usize> = const { Cell::new(0) };
    }

    /// A cached view holding a tape whose last step is under way, as a
    /// chat's dock is.
    struct Dock;

    impl Render for Dock {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            RENDERS.with(|n| n.set(n.get() + 1));
            let tape = Tape {
                marks: vec![
                    (StepKind::Read, StepMark::Done),
                    (StepKind::Edit, StepMark::Current),
                ],
                counts: StepCounts::default(),
            };
            let tape = step_tape("tape", &tape, TapeForm::Compact, cx);
            spin_scope(cx.entity_id(), div().size_full().child(tape))
        }
    }

    struct Root {
        dock: Entity<Dock>,
        spinners: Entity<Spinners>,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut style = div().size_full();
            let style = style.style().clone();
            div()
                .size_full()
                .relative()
                .child(self.dock.clone().cached(style))
                .child(self.spinners.clone())
        }
    }

    fn tick(cx: &mut VisualTestContext, frames: u32) {
        for _ in 0..frames {
            cx.executor().advance_clock(SPIN_FRAME);
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn the_step_under_way_pulses_on_the_spinners_clock(cx: &mut TestAppContext) {
        let (_root, cx) = cx.add_window_view(|_, cx| {
            let dock = cx.new(|_| Dock);
            let spinners = cx.new(|_| Spinners::new(vec![dock.entity_id()]));
            Root { dock, spinners }
        });
        cx.run_until_parked();
        let renders = RENDERS.with(Cell::get);
        let painted = layer_paints();
        assert!(painted > 0, "the layer drew no pulse");
        // Two seconds of a spinner's frames: a draw each, and none of
        // them draws the tape's view again.
        tick(cx, 60);
        let draws = layer_paints() - painted;
        assert!((58..=62).contains(&draws), "{draws} draws in two seconds");
        assert_eq!(
            RENDERS.with(Cell::get),
            renders,
            "a pulse drew the tape's view"
        );
    }
}
