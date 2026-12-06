//! The session's model and context in the composer's foot: the model pill
//! (`.mpill`) and the context ring (`.ctxr`), with its popover (`.cpop`)
//! on hover.

use std::f32::consts::{FRAC_PI_2, TAU};

use chasm_model::{Harness, LiveState, model_short_name};
use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, PathBuilder, Pixels, Rgba, SharedString, Stateful,
    Window, canvas, div, point, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::style;

/// The ring's size and stroke (`ringSvg`: r 5.5 in 14, 2 wide).
const RING: Pixels = px(14.);
const RING_STROKE: f32 = 2.;

/// What the session's model pill and menu show.
#[derive(Debug, PartialEq)]
pub(super) struct ModelView {
    /// The model's short name: the one the agent last reported, else the
    /// one chosen for its first turn; `None` while neither is known.
    pub now: Option<String>,
    /// The chosen model, when the agent hasn't taken it yet: it applies
    /// from the next turn.
    pub next: Option<String>,
    /// The menu's checked choice: the model the next turn takes.
    pub checked: Option<&'static str>,
}

impl ModelView {
    /// From the model the agent `reported` and the one `chosen` for the
    /// session's next turns, one of `harness`'s models.
    pub fn of(harness: Harness, reported: Option<&str>, chosen: Option<&str>) -> Self {
        let reported_choice = reported.and_then(|m| harness.model_choice(m));
        let next =
            chosen.filter(|c| reported.is_some() && reported_choice.is_none_or(|r| r.id != *c));
        Self {
            now: reported.or(chosen).map(model_short_name),
            next: next.map(model_short_name),
            checked: chosen
                .and_then(|c| harness.model_choice(c))
                .or(reported_choice)
                .map(|c| c.id),
        }
    }
}

/// The model pill (`.mpill`): the harness's mark and the model's name, cut
/// short to fit, with a chevron when it opens a menu. A harness whose
/// model Chasm doesn't choose says so in its tooltip unless `inert`. The
/// tooltip names the model the latest call `ran` on, when the agent's own
/// record says.
pub(super) fn model_pill(
    harness: Harness,
    name: Option<String>,
    ran: Option<&str>,
    menu: bool,
    inert: bool,
) -> Stateful<Div> {
    let mut tip = if harness.caps().model_picker {
        "Model for this session's next turns".to_owned()
    } else {
        format!(
            "{}'s default model. Chasm doesn't choose {} models yet.",
            harness.as_str(),
            harness.as_str()
        )
    };
    if let Some(ran) = ran {
        tip.push_str(&format!("\nLast call ran on {ran}."));
    }
    let tip = SharedString::from(tip);
    div()
        .id("model")
        .min_w_0()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .h(style::height::H22)
        .ml(px(-6.))
        .px(style::space::S6)
        .rounded(style::radius::R5)
        .text_size(style::size::S12)
        .text_color(style::muted())
        .child(crate::harness::mark(
            harness,
            style::icon::I14,
            style::muted(),
            1.,
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(name.unwrap_or_else(|| "Model".to_owned())),
        )
        .when(menu, |pill| {
            pill.child(icon(Icon::ChevronDown, 10.).text_color(style::faint()))
        })
        .when(!inert, |pill| {
            pill.tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        })
}

/// How full the context is, as a ring and a percentage, once both its size
/// and the model's window are known. The popover gives the numbers unless
/// `inert`; its parts too if the harness reports them.
pub(super) fn context_ring(state: &LiveState, harness: Harness, inert: bool) -> Option<AnyElement> {
    let context = state.context.as_ref()?;
    let (tokens, window) = (context.tokens?, context.window.filter(|w| *w > 0)?);
    let split = harness.caps().context_split;
    let (system, compacts_at) = if split {
        (context.system, context.compacts_at)
    } else {
        (None, None)
    };
    let total_only = (!split).then_some(harness);
    let pct = (tokens as f32 / window as f32).min(1.);
    let tone = tone(pct);
    Some(
        div()
            .id("context")
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S5)
            .text_size(style::size::S11)
            .font_features(style::tabular())
            .text_color(style::faint())
            .child(ring(pct, tone))
            .child(format!("{}%", (pct * 100.).round()))
            .when(!inert, |ring| {
                ring.tooltip(move |_, cx| {
                    cx.new(|_| ContextPop {
                        tokens,
                        window,
                        system,
                        compacts_at,
                        total_only,
                        pct,
                        tone,
                    })
                    .into()
                })
            })
            .into_any_element(),
    )
}

/// The ring's colour: muted, then waiting past 70 %, failing past 90 %.
fn tone(pct: f32) -> Rgba {
    if pct > 0.9 {
        style::fail()
    } else if pct > 0.7 {
        style::wait()
    } else {
        style::muted()
    }
}

/// A track circle with an arc from twelve o'clock, clockwise, for `pct`.
fn ring(pct: f32, tone: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
            let center = bounds.center();
            let r = (bounds.size.width.min(bounds.size.height) - px(RING_STROKE)) / 2.;
            let arc = |from: f32, to: f32| {
                let mut path = PathBuilder::stroke(px(RING_STROKE));
                let steps = ((to - from) / TAU * 48.).ceil().max(1.) as usize;
                for i in 0..=steps {
                    let a = from + (to - from) * i as f32 / steps as f32;
                    let p = point(center.x + r * a.cos(), center.y + r * a.sin());
                    if i == 0 {
                        path.move_to(p);
                    } else {
                        path.line_to(p);
                    }
                }
                path.build().ok()
            };
            if let Some(track) = arc(0., TAU) {
                window.paint_path(track, style::edge());
            }
            if pct > 0.
                && let Some(fill) = arc(-FRAC_PI_2, -FRAC_PI_2 + TAU * pct)
            {
                window.paint_path(fill, tone);
            }
        },
    )
    .flex_none()
    .size(RING)
}

/// The ring's popover: the context's size against the window, a bar
/// marked where it compacts, and what it holds once the agent said.
struct ContextPop {
    tokens: u64,
    window: u64,
    /// Of `tokens`, the system prompt, tools and the like.
    system: Option<u64>,
    /// The size it compacts at, if it does.
    compacts_at: Option<u64>,
    /// The harness, when it reports only the total.
    total_only: Option<Harness>,
    pct: f32,
    tone: Rgba,
}

impl Render for ContextPop {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let bar = div()
            .relative()
            .h(px(4.))
            .my(style::space::S2)
            .rounded(px(2.))
            .bg(style::border())
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(gpui::relative(self.pct))
                    .rounded(px(2.))
                    .bg(self.tone),
            )
            .children(self.compacts_at.map(|at| {
                let at = (at as f32 / self.window as f32).min(1.);
                div()
                    .absolute()
                    .top(px(-3.))
                    .bottom(px(-3.))
                    .left(gpui::relative(at))
                    .w(px(1.5))
                    .bg(style::wait())
            }));
        let figure = |n: u64| {
            div()
                .text_color(style::text())
                .font_weight(FontWeight::MEDIUM)
                .font_features(style::tabular())
                .child(ktok(n))
        };
        let row = |label: &'static str, n: u64| {
            div().flex().justify_between().child(label).child(figure(n))
        };
        let split = self.system.map(|system| {
            [
                row("Messages", self.tokens.saturating_sub(system)),
                row("Tools and system", system.min(self.tokens)),
            ]
        });
        let foot = match (self.total_only, self.compacts_at) {
            (Some(h), _) => SharedString::from(format!(
                "{} reports only the total, not what it is made of",
                h.as_str()
            )),
            (None, Some(at)) => {
                SharedString::from(format!("Compacts automatically at about {}", ktok(at)))
            }
            (None, None) => "As of the agent's latest model call or compaction".into(),
        };
        div()
            .w(px(250.))
            .flex()
            .flex_col()
            .gap(style::space::S5)
            .px(style::space::S12)
            .py(style::space::S10)
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .text_size(style::size::S12)
            .text_color(style::muted())
            .child(
                div().flex().justify_between().child("Context").child(
                    div()
                        .text_color(style::text())
                        .font_weight(FontWeight::MEDIUM)
                        .font_features(style::tabular())
                        .child(format!("{} / {}", ktok(self.tokens), ktok(self.window))),
                ),
            )
            .child(bar)
            .children(split.into_iter().flatten())
            .child(div().text_color(style::faint()).child(foot))
    }
}

/// Tokens in thousands, or tenths of millions from a million up, rounded:
/// `148k`, `1M`, `1.2M`; fewer than 500 as they are.
fn ktok(n: u64) -> String {
    match n {
        0..500 => n.to_string(),
        500..999_500 => format!("{}k", (n + 500) / 1_000),
        _ => {
            let tenths = (n + 50_000) / 100_000;
            match tenths % 10 {
                0 => format!("{}M", tenths / 10),
                t => format!("{}.{t}M", tenths / 10),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_shows_the_model_now_and_the_next_turns() {
        let view = |reported, chosen| ModelView::of(Harness::Claude, reported, chosen);
        let names = |v: ModelView| (v.now, v.next, v.checked);
        let s = |s: &str| Some(s.to_owned());
        // Nothing known yet; then a choice before the first turn.
        assert_eq!(names(view(None, None)), (None, None, None));
        assert_eq!(
            names(view(None, Some("haiku"))),
            (s("Haiku 5.5"), None, Some("haiku"))
        );
        // The agent's own default, and a choice it has taken.
        assert_eq!(
            names(view(Some("claude-opus-5-5"), None)),
            (s("Opus 5.5"), None, Some("opus"))
        );
        assert_eq!(
            names(view(Some("claude-sonnet-5-5"), Some("sonnet"))),
            (s("Sonnet 5.5"), None, Some("sonnet"))
        );
        // A choice it hasn't taken yet applies from the next turn.
        assert_eq!(
            names(view(Some("claude-opus-5-5"), Some("haiku"))),
            (s("Opus 5.5"), s("Haiku 5.5"), Some("haiku"))
        );
        // An alias names a family, whichever version it resolved to.
        assert_eq!(
            names(view(Some("claude-opus-5-5[1m]"), Some("opus"))),
            (s("Opus 5.5 1M"), None, Some("opus"))
        );
        // A model that isn't a choice checks nothing.
        assert_eq!(
            names(view(Some("claude-3-5-sonnet-20241022"), None)),
            (s("claude-3-5-sonnet-20241022"), None, None)
        );
        // agy's own name.
        assert_eq!(
            names(ModelView::of(
                Harness::Agy,
                Some("Gemini 4 Neon (High)"),
                None
            )),
            (s("Gemini 4 Neon (High)"), None, None)
        );
    }

    #[test]
    fn token_counts_are_rounded() {
        assert_eq!(ktok(148_400), "148k");
        assert_eq!(ktok(200_000), "200k");
        assert_eq!(ktok(1_000_000), "1M");
        assert_eq!(ktok(1_250_000), "1.3M");
        assert_eq!(ktok(999_600), "1M");
        assert_eq!(ktok(1_040_000), "1M");
        assert_eq!(ktok(400), "400");
    }
}
