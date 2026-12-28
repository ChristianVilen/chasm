//! The session's model and context in the composer's foot: the model pill
//! (`.mpill`) and the context ring (`.ctxr`), with its popover (`.cpop`)
//! on hover.

use chasm_ui::tip::Beside as _;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::f32::consts::TAU;

use chasm_model::{Harness, LiveState};
use chasm_protocol::ChatUsage;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Div, FontWeight, Pixels, Rgba, SharedString, Stateful,
    TransformationMatrix, Window, canvas, div, prelude::*, px, quad, transparent_black,
};

use crate::icons::{Icon, icon};
use crate::pickers::model::DEFAULT_MODEL;
use crate::style;
use crate::style::Typed as _;

/// The diameter follows UI zoom. Both strokes are two logical pixels wide.
const RING: gpui::Rems = style::icon::I14;
const RING_STROKE: f32 = 2.;

/// What stands in for a model's name while the agent's list of models,
/// which names it, is read: a blank about as wide as a name.
pub(super) const LISTING_MODEL: &str = "GPT-0.0 Model";

/// What the model pill names.
pub(super) enum PillName {
    /// The model, by this name.
    Named(String),
    /// A model not known yet.
    Unknown,
    /// A model whose name is still to be listed.
    Listing,
}

impl PillName {
    pub fn of(name: Option<String>) -> Self {
        name.map_or(Self::Unknown, Self::Named)
    }
}

/// The model pill (`.mpill`): the harness's mark and the model's name, cut
/// short to fit, with a chevron when it opens a menu, and a tooltip unless
/// `inert`. The tooltip gives the model's `id` as the agent reported it,
/// and names the model the latest call `ran` on, when the agent's own
/// record says.
#[allow(clippy::too_many_arguments)]
pub(super) fn model_pill(
    harness: Harness,
    name: PillName,
    id: Option<&str>,
    ran: Option<&str>,
    menu: bool,
    inert: bool,
    named: bool,
    cx: &gpui::App,
) -> Stateful<Div> {
    let mut tip = if menu {
        "Model for this session's next turns".to_owned()
    } else {
        "The model this session starts with. The others can be chosen once Chasm has listed them, or once it runs.".to_owned()
    };
    // A pill without its name says it here.
    if !named {
        let name = match &name {
            PillName::Named(name) => name,
            PillName::Listing => LISTING_MODEL,
            _ => DEFAULT_MODEL,
        };
        tip = format!("{name}\n{tip}");
    }
    if let Some(id) = id {
        tip.push_str(&format!("\nModel ID: {id}"));
    }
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
        .ml(style::r(-6.))
        .px(style::space::S6)
        .rounded(style::radius::R5)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::harness::mark(harness, style::icon::I14, style::muted(), 1.),
            style::ty::LABEL,
            cx,
        ))
        .when(named, |pill| {
            pill.child(match name {
                PillName::Listing => div()
                    .min_w_0()
                    .overflow_hidden()
                    .rounded(style::radius::R5)
                    .bg(style::alpha(style::muted(), 0.14))
                    .text_color(transparent_black())
                    .child(LISTING_MODEL),
                name => div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(match name {
                        PillName::Named(name) => name,
                        _ => DEFAULT_MODEL.to_owned(),
                    }),
            })
        })
        .when(menu, |pill| {
            pill.child(crate::icons::beside_text(
                icon(Icon::ChevronDown, style::r(10.)).text_color(style::faint()),
                style::ty::LABEL,
                cx,
            ))
        })
        .when(!inert, |pill| {
            pill.tooltip_beside(move |_, cx| {
                let key = menu
                    .then(|| crate::keymap::shortcut(crate::prefix::Cmd::ChooseModel, cx))
                    .flatten();
                crate::tooltip::keyed(tip.clone(), key, cx)
            })
        })
}

/// How full the context is, in percent, once both its size and the model's
/// window are known.
pub(super) fn context_percent(state: &LiveState) -> Option<u8> {
    let context = state.context.as_ref()?;
    let (tokens, window) = (context.tokens?, context.window.filter(|w| *w > 0)?);
    Some(((tokens as f32 / window as f32).min(1.) * 100.).round() as u8)
}

/// How full the context is, as a ring and, `with_percent`, a percentage, once
/// both its size and the model's window are known. The popover gives the numbers unless
/// `inert`; its parts too if the harness reports them, and below them what
/// the whole session used, if the agent says.
pub(super) fn context_ring(
    state: &LiveState,
    usage: Option<&ChatUsage>,
    harness: Harness,
    inert: bool,
    with_percent: bool,
) -> Option<AnyElement> {
    let context = state.context.as_ref()?;
    let (tokens, window) = (context.tokens?, context.window.filter(|w| *w > 0)?);
    let split = harness.caps().context_split;
    let (system, compacts_at) = if split {
        (context.system, context.compacts_at)
    } else {
        (None, None)
    };
    let pct = (tokens as f32 / window as f32).min(1.);
    let percent = context_percent(state)?;
    let tone = tone(pct);
    let usage = usage.cloned();
    Some(
        div()
            .id("context")
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S5)
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(ring(percent, tone))
            .children(with_percent.then(|| format!("{percent}%")))
            .when(!inert, |ring| {
                ring.tooltip_beside(move |_, cx| {
                    let usage = usage.clone();
                    cx.new(|_| ContextPop {
                        usage,
                        tokens,
                        window,
                        system,
                        compacts_at,
                        split,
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

/// A track circle with an arc from twelve o'clock, clockwise. A partial arc
/// uses a sprite so it doesn't draw into Metal's window-sized path texture.
fn ring(percent: u8, tone: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            #[cfg(test)]
            tests::PAINTS.with(|n| n.set(n.get() + 1));
            let side = bounds.size.width.min(bounds.size.height);
            let square = Bounds::centered_at(bounds.center(), gpui::size(side, side));
            let circle = |color: Rgba| {
                quad(
                    square,
                    side / 2.,
                    transparent_black(),
                    px(RING_STROKE),
                    color,
                    BorderStyle::Solid,
                )
            };
            if percent == 100 {
                window.paint_quad(circle(tone));
                return;
            }
            window.paint_quad(circle(style::edge()));
            if percent > 0 && side > px(RING_STROKE) {
                let svg = arc_svg(side, percent);
                let _ = window.paint_svg(
                    square,
                    svg.clone(),
                    Some(svg.as_bytes()),
                    TransformationMatrix::unit(),
                    tone.into(),
                    cx,
                );
            }
        },
    )
    .flex_none()
    .size(RING)
}

thread_local! {
    /// Recent arc markup by diameter in tenths of a pixel and displayed percent.
    static ARCS: RefCell<VecDeque<(u32, u8, SharedString)>> = const { RefCell::new(VecDeque::new()) };
}

fn arc_svg(side: Pixels, percent: u8) -> SharedString {
    let diameter = (f32::from(side) * 10.).round() as u32;
    ARCS.with_borrow_mut(|cache| {
        if let Some((_, _, svg)) = cache
            .iter()
            .find(|(d, p, _)| (*d, *p) == (diameter, percent))
        {
            return svg.clone();
        }
        let svg = build_arc_svg(diameter as f32 / 10., percent);
        if cache.len() == 32 {
            cache.pop_front();
        }
        cache.push_back((diameter, percent, svg.clone()));
        svg
    })
}

fn build_arc_svg(side: f32, percent: u8) -> SharedString {
    #[cfg(test)]
    tests::BUILDS.with(|n| n.set(n.get() + 1));
    let center = side / 2.;
    let radius = (side - RING_STROKE) / 2.;
    let circumference = TAU * radius;
    let arc = circumference * f32::from(percent) / 100.;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}">
        <circle cx="{center}" cy="{center}" r="{radius}" transform="rotate(-90 {center} {center})"
                fill="none" stroke="white" stroke-width="{RING_STROKE}"
                stroke-dasharray="{arc:.3} {circumference:.3}"/></svg>"#
    )
    .into()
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
    /// Whether the harness reports what the context is made of; without
    /// that the popover shows the total alone.
    split: bool,
    pct: f32,
    tone: Rgba,
    usage: Option<ChatUsage>,
}

impl Render for ContextPop {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let bar = div()
            .relative()
            .h(style::r(4.))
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
                    .top(style::r(-3.))
                    .bottom(style::r(-3.))
                    .left(gpui::relative(at))
                    .w(px(1.5))
                    .bg(style::wait())
            }));
        let row = |label: &'static str, n: u64| figure_row(label, ktok(n));
        let split = self.system.map(|system| {
            [
                row("Messages", self.tokens.saturating_sub(system)),
                row("Tools and system", system.min(self.tokens)),
            ]
        });
        let foot: Option<SharedString> = match (self.split, self.compacts_at) {
            (false, _) => None,
            (true, Some(at)) => {
                Some(format!("Compacts automatically at about {}", ktok(at)).into())
            }
            (true, None) => Some("As of the agent's latest model call or compaction".into()),
        };
        div()
            .w(style::r(250.))
            .flex()
            .flex_col()
            .gap(style::space::S5)
            .px(style::space::S12)
            .py(style::space::S10)
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(
                div().flex().justify_between().child("Context").child(
                    div()
                        .text_color(style::text())
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("{} / {}", ktok(self.tokens), ktok(self.window))),
                ),
            )
            .child(bar)
            .children(split.into_iter().flatten())
            .children(foot.map(|foot| div().text_color(style::faint()).child(foot)))
            .children(self.usage.as_ref().map(usage_section))
    }
}

fn figure_row(label: &'static str, figure: String) -> Div {
    div().flex().justify_between().child(label).child(
        div()
            .text_color(style::text())
            .font_weight(FontWeight::MEDIUM)
            .child(figure),
    )
}

/// What the session used over all its turns, under the context's part of
/// the popover.
fn usage_section(usage: &ChatUsage) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(style::space::S5)
        .mt(style::space::S4)
        .pt(style::space::S8)
        .border_t_1()
        .border_color(style::border())
        .child(div().child("Used by this chat"))
        .children((usage_rows(usage).into_iter()).map(|(label, figure)| figure_row(label, figure)))
        .children(
            (usage_notes(usage).into_iter())
                .map(|note| div().text_color(style::faint()).child(note)),
        )
}

pub(crate) fn usage_rows(usage: &ChatUsage) -> Vec<(&'static str, String)> {
    let mut rows = vec![("Tokens in", ktok(usage.input))];
    if usage.cached > 0 {
        rows.push(("Of those, cached", ktok(usage.cached)));
    }
    rows.push(("Tokens out", ktok(usage.output)));
    rows.extend(cost_in_words(usage).map(|cost| ("Cost", cost)));
    rows
}

/// What it cost, as far as that is known.
pub(crate) fn cost_in_words(usage: &ChatUsage) -> Option<String> {
    Some(match usage.cost_usd? {
        // Free as far as is known says nothing of the rest.
        ..=0. if usage.cost_partial => return None,
        ..0.005 if usage.cost_partial => "at least a fraction of a cent".to_owned(),
        cost if usage.cost_partial => format!("at least {}", cost_amount(cost)),
        ..=0. => "$0".to_owned(),
        ..0.005 => "under $0.01".to_owned(),
        cost => format!("about {}", cost_amount(cost)),
    })
}

/// `cost` in dollars, without cents from a hundred up.
pub(crate) fn cost_amount(cost: f64) -> String {
    if cost < 99.995 {
        return format!("${cost:.2}");
    }
    let whole = format!("{cost:.0}");
    let mut out = String::from("$");
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What the figures leave out or don't say by themselves.
fn usage_notes(usage: &ChatUsage) -> Vec<&'static str> {
    let cost = (cost_in_words(usage).is_some())
        .then_some("Cost is the agent's estimate at API prices, not what a subscription charges.");
    let continued = (usage.continued)
        .then_some("Leaves out the earlier conversation this chat continues from.");
    cost.into_iter().chain(continued).collect()
}

/// Tokens in thousands, or tenths of millions or billions from one up,
/// rounded: `148k`, `1M`, `1.2M`, `4.1B`; fewer than 500 as they are.
pub(crate) fn ktok(n: u64) -> String {
    let tenths = |tenth: u64, unit: &str| {
        let tenths = (n + tenth / 2) / tenth;
        match tenths % 10 {
            0 => format!("{}{unit}", tenths / 10),
            t => format!("{}.{t}{unit}", tenths / 10),
        }
    };
    match n {
        0..500 => n.to_string(),
        500..999_500 => format!("{}k", (n + 500) / 1_000),
        999_500..999_950_000 => tenths(100_000, "M"),
        _ => tenths(100_000_000, "B"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;

    thread_local! {
        /// Context rings painted on this thread.
        pub static PAINTS: Cell<usize> = const { Cell::new(0) };
        /// Ring arc SVGs built on this thread.
        pub static BUILDS: Cell<usize> = const { Cell::new(0) };
    }
}
