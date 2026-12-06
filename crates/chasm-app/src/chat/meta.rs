//! The session's model and context in the composer's foot: the model pill
//! (`.mpill`) and the context ring (`.ctxr`), with its popover (`.cpop`)
//! on hover, from the live snapshot.

use std::f32::consts::{FRAC_PI_2, TAU};

use chasm_model::{Harness, LiveState};
use gpui::{
    AnyElement, App, Bounds, FontWeight, PathBuilder, Pixels, Rgba, SharedString, Window, canvas,
    div, point, prelude::*, px,
};

use crate::style;

/// The ring's size and stroke (`ringSvg`: r 5.5 in 14, 2 wide).
const RING: Pixels = px(14.);
const RING_STROKE: f32 = 2.;

/// The model pill: the harness's mark and the model's name, cut short to
/// fit, and the model's ID in its tooltip unless `inert`. A harness whose
/// model Chasm doesn't choose says so instead. The tooltip names the model
/// the latest call ran on, when the agent's own record says.
pub(super) fn model_pill(state: &LiveState, harness: Harness, inert: bool) -> Option<AnyElement> {
    let model = SharedString::from(state.model.clone()?);
    let mut tip = if harness.caps().model_picker {
        model.to_string()
    } else {
        format!(
            "{}'s default model. Chasm doesn't choose {} models yet.",
            harness.as_str(),
            harness.as_str()
        )
    };
    if let Some(ran) = state.model_call.as_ref().and_then(|c| c.model.as_deref()) {
        tip.push_str(&format!("\nLast call ran on {ran}."));
    }
    let tip = SharedString::from(tip);
    Some(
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
                    .child(model_name(&model)),
            )
            .when(!inert, |pill| {
                pill.tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
            })
            .into_any_element(),
    )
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

/// A Claude model ID as people say it: `claude-opus-5-5` is `Opus 5.5`,
/// with a dated snapshot's date left out and a `[1m]` window kept as
/// `1M`. Any other ID shows as it is.
fn model_name(id: &str) -> String {
    let (base, window) = match id.split_once('[') {
        Some((base, tag)) => (base, Some(tag.trim_end_matches(']').to_uppercase())),
        None => (id, None),
    };
    let named = base.strip_prefix("claude-").and_then(|rest| {
        let mut parts: Vec<&str> = rest.split('-').collect();
        if parts
            .last()
            .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
        {
            parts.pop();
        }
        let (family, version) = parts.split_first()?;
        let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        if version.is_empty()
            || !version.iter().all(numeric)
            || !family.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
        let mut chars = family.chars();
        let first = chars.next()?.to_uppercase();
        Some(format!("{first}{} {}", chars.as_str(), version.join(".")))
    });
    let name = named.unwrap_or_else(|| base.to_owned());
    match window {
        Some(window) => format!("{name} {window}"),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_read_as_names() {
        assert_eq!(model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_name("claude-sonnet-4-5[1m]"), "Sonnet 4.5 1M");
        assert_eq!(
            model_name("claude-3-5-sonnet-20241022"),
            "claude-3-5-sonnet-20241022"
        );
        assert_eq!(model_name("gpt-5.2"), "gpt-5.2");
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
