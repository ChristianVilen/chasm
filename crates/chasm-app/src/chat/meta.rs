//! The session's model and context in the composer's foot: the model pill
//! (`.mpill`) and the context ring (`.ctxr`), with its popover (`.cpop`)
//! on hover.

use chasm_ui::tip::Beside as _;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::TAU;

use chasm_model::{Harness, LiveState, ModelOption, model_short_name};
use chasm_protocol::{ChatUsage, Preset};
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Div, FontWeight, Pixels, Rgba, SharedString, Stateful,
    TransformationMatrix, Window, canvas, div, prelude::*, px, quad, transparent_black,
};

use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// The diameter follows UI zoom. Both strokes are two logical pixels wide.
const RING: gpui::Rems = style::icon::I14;
const RING_STROKE: f32 = 2.;

/// What the session's model pill and menu show.
#[derive(Debug, PartialEq)]
pub(super) struct ModelView {
    /// The model's short name: the latest choice, else the one the agent
    /// last reported; `None` while neither is known. A choice the agent
    /// hasn't taken yet shows at once.
    pub now: Option<String>,
    /// The chosen model, when the agent hasn't taken it yet; `now` is it.
    pub next: Option<String>,
    /// The menu's checked choice: the model the next turn takes.
    pub checked: Option<String>,
}

impl ModelView {
    /// From the model the agent `reported` and the one `chosen` for the
    /// session's next turns, named as the agent `listed` them. With
    /// neither, the model the agent starts with, by `default`, if that is
    /// known.
    pub fn of(
        listed: &[ModelOption],
        reported: Option<&str>,
        chosen: Option<&str>,
        default: Option<&Preset>,
    ) -> Self {
        if reported.is_none() && chosen.is_none() {
            return match default {
                Some(Preset::Set { value }) => Self::of(listed, Some(value), None, None),
                Some(Preset::Fallback { value }) => Self {
                    now: (Self::of(listed, Some(value), None, None).now)
                        .map(|name| format!("Default ({name})")),
                    next: None,
                    checked: None,
                },
                None => Self {
                    now: None,
                    next: None,
                    checked: None,
                },
            };
        }
        let name = |m: &str| {
            ModelOption::find(listed, m).map_or_else(|| model_short_name(m), |o| o.name.clone())
        };
        // A choice the agent reports by the ID it resolves to is taken.
        let found = |m: &str| ModelOption::find(listed, m).map(|o| &o.id);
        let next = chosen.filter(|c| {
            reported.is_some_and(|r| r != *c && found(r).is_none_or(|r| Some(r) != found(c)))
        });
        Self {
            now: next.or(reported).or(chosen).map(name),
            next: next.map(name),
            checked: chosen.or(reported).and_then(found).cloned(),
        }
    }
}

/// A version number without leading zeros.
fn version_number(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.parse().ok()
}

/// Only group unambiguous GPT IDs. The full suffix distinguishes variants,
/// and a date or another version in it could identify a specific snapshot.
fn gpt_family(id: &str) -> Option<(String, (u32, u32))> {
    let (version, family) = id.strip_prefix("gpt-")?.split_once('-')?;
    if !family
        .split('-')
        .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return None;
    }
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((
        family.to_owned(),
        (version_number(major)?, version_number(minor)?),
    ))
}

/// The family and version of a full Claude model ID, in a cloud
/// provider's form or not: `claude-opus-5-5`, or `claude-3-5-sonnet` with
/// the version first, either with a snapshot's date. A `[1m]` window makes
/// a family of its own, `opus[1m]`. Any other word makes the ID another
/// kind of model, which has no family here.
fn claude_id_family(id: &str) -> Option<(String, (u32, u32))> {
    let id = chasm_model::canonical_model_id(id);
    let (base, window) = id.find('[').map_or((&*id, ""), |at| id.split_at(at));
    let mut parts: Vec<&str> = base.strip_prefix("claude-")?.split('-').collect();
    if parts
        .last()
        .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        parts.pop();
    }
    let is_family = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase());
    let (family, version) = match parts.as_slice() {
        [family, version @ ..] if is_family(family) => (family, version),
        [version @ .., family] if is_family(family) => (family, version),
        _ => return None,
    };
    // A longer number is part of a date, not a version.
    let number = |p: &str| version_number(p).filter(|_| matches!(p.len(), 1 | 2));
    let version = match version {
        [major] => (number(major)?, 0),
        [major, minor] => (number(major)?, number(minor)?),
        _ => return None,
    };
    Some((format!("{family}{window}"), version))
}

/// The family and version of a model Claude Code lists. An alias such as
/// `opus` has the version of the ID it resolves to. One that isn't named
/// for that ID's family, such as `opusplan`, is another kind of model.
fn claude_family(model: &ModelOption) -> Option<(String, (u32, u32))> {
    if let Some(known) = claude_id_family(&model.id) {
        return Some(known);
    }
    let (family, version) = claude_id_family(model.resolved.as_deref()?)?;
    let base = family.split('[').next()?;
    // The window may be named by the alias, the ID or both.
    match model.id.strip_prefix(base)? {
        "" => Some((family, version)),
        window if window.starts_with('[') => Some((model.id.clone(), version)),
        _ => None,
    }
}

/// The family `model` of `harness` is a version of, and which one; `None`
/// where that isn't certain.
fn model_family(harness: Harness, model: &ModelOption) -> Option<(String, (u32, u32))> {
    match harness {
        Harness::Claude => claude_family(model),
        Harness::Codex => gpt_family(&model.id),
        _ => None,
    }
}

/// Keep the agent's order and the checked row, even when its family has
/// a newer version elsewhere in the list.
pub(super) fn picker_models<'a>(
    harness: Harness,
    listed: &'a [ModelOption],
    hide_older: bool,
    checked: Option<&'a str>,
) -> impl Iterator<Item = &'a ModelOption> {
    let family = move |m| model_family(harness, m).filter(|_| hide_older);
    let mut newest = HashMap::new();
    for (family, version) in listed.iter().filter_map(family) {
        let latest = newest.entry(family).or_insert(version);
        *latest = version.max(*latest);
    }
    listed.iter().filter(move |m| {
        checked == Some(&m.id)
            || family(m).is_none_or(|(family, version)| newest[&family] == version)
    })
}

/// What the model pill says while the model a session starts with isn't
/// known.
pub(super) const DEFAULT_MODEL: &str = "Default model";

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
pub(super) fn model_pill(
    harness: Harness,
    name: PillName,
    id: Option<&str>,
    ran: Option<&str>,
    menu: bool,
    inert: bool,
    cx: &gpui::App,
) -> Stateful<Div> {
    let mut tip = if menu {
        "Model for this session's next turns".to_owned()
    } else {
        "The model this session starts with. The others can be chosen once Chasm has listed them, or once it runs.".to_owned()
    };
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
        .child(match name {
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

/// How full the context is, as a ring and a percentage, once both its size
/// and the model's window are known. The popover gives the numbers unless
/// `inert`; its parts too if the harness reports them, and below them what
/// the whole session used, if the agent says.
pub(super) fn context_ring(
    state: &LiveState,
    usage: Option<&ChatUsage>,
    harness: Harness,
    inert: bool,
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
    let percent = (pct * 100.).round() as u8;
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
            .child(format!("{percent}%"))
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

    use super::*;

    thread_local! {
        /// Context rings painted on this thread.
        pub static PAINTS: Cell<usize> = const { Cell::new(0) };
        /// Ring arc SVGs built on this thread.
        pub static BUILDS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn ring_arc_runs_clockwise_from_the_top_at_each_zoom() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(crate::icons::Assets));
        for side in [11, 14, 22] {
            for percent in [40, 85] {
                let svg = arc_svg(px(side as f32), percent);
                let mask = renderer.render_single_frame(svg.as_bytes(), 1.).unwrap();
                let width = i32::from(mask.size(0).width) as usize;
                let center = width / 2;
                let bytes = mask.as_bytes(0).unwrap();
                let filled = |x: usize, y: usize| bytes[(y * width + x) * 4 + 3] > 127;
                assert!(filled(center + 1, 1));
                assert!(!filled(center - 2, 1));
                assert!(filled(width - 2, center));
                assert!(!filled(center, center));
                assert_eq!(filled(center, width - 2), percent == 85);
                assert_eq!(filled(1, center), percent == 85);
            }
        }
    }

    #[test]
    fn the_popover_says_what_the_chat_used() {
        let mut usage = ChatUsage {
            input: 1_200_000,
            cached: 1_100_000,
            output: 48_000,
            cost_usd: Some(3.401),
            ..ChatUsage::default()
        };
        let figures = |usage: &ChatUsage| -> Vec<String> {
            (usage_rows(usage).into_iter())
                .map(|(_, figure)| figure)
                .collect()
        };
        assert_eq!(figures(&usage), ["1.2M", "1.1M", "48k", "about $3.40"]);
        assert_eq!(usage_notes(&usage).len(), 1);
        usage.cost_partial = true;
        usage.continued = true;
        assert_eq!(figures(&usage)[3], "at least $3.40");
        assert_eq!(usage_notes(&usage).len(), 2);
        usage.cost_usd = Some(0.001);
        assert_eq!(figures(&usage)[3], "at least a fraction of a cent");
        usage.cost_usd = Some(0.);
        assert_eq!(figures(&usage).len(), 3);
        assert_eq!(usage_notes(&usage).len(), 1);
        usage.cost_usd = Some(0.001);
        usage.cost_partial = false;
        assert_eq!(figures(&usage)[3], "under $0.01");
        usage.cost_usd = Some(12_345.6);
        assert_eq!(figures(&usage)[3], "about $12,346");
        // An agent that gives no cost and used no cache.
        usage = ChatUsage {
            input: 900,
            output: 20,
            ..ChatUsage::default()
        };
        assert_eq!(figures(&usage), ["1k", "20"]);
        assert!(usage_notes(&usage).is_empty());
    }

    /// Claude Code's models, as its `initialize` answer lists them.
    fn claude_listed() -> Vec<ModelOption> {
        let option = |id: &str, name: &str, resolved: &str| ModelOption {
            id: id.into(),
            name: name.into(),
            resolved: Some(resolved.into()),
            ..Default::default()
        };
        vec![
            option("opus", "Opus 5.5", "claude-opus-5-5"),
            option("sonnet", "Sonnet 5.5", "claude-sonnet-5-5"),
            option("haiku", "Haiku 5.5", "claude-haiku-5-5"),
            option("claude-opus-4-6", "Opus 4.6", "claude-opus-4-6"),
        ]
    }

    #[test]
    fn before_its_first_run_the_pill_names_the_model_it_starts_with() {
        let claude = claude_listed();
        let set = |v: &str| Preset::Set { value: v.into() };
        let fallback = |v: &str| Preset::Fallback { value: v.into() };
        let view = |listed, chosen, default: Option<&Preset>| {
            let v = ModelView::of(listed, None, chosen, default);
            (v.now, v.next, v.checked)
        };
        let s = |s: &str| Some(s.to_owned());
        // Its settings name it: as if the agent had reported it.
        let opus = set("opus");
        assert_eq!(
            view(&claude, None, Some(&opus)),
            (s("Opus 5.5"), None, s("opus"))
        );
        let id = set("claude-sonnet-5-5[1m]");
        assert_eq!(
            view(&claude, None, Some(&id)),
            (s("Sonnet 5.5"), None, s("sonnet"))
        );
        // A choice stands over it.
        assert_eq!(
            view(&claude, Some("haiku"), Some(&opus)),
            (s("Haiku 5.5"), None, s("haiku"))
        );
        // The harness's own default, said to be one and checking nothing.
        let fb = fallback("claude-opus-5-5");
        assert_eq!(
            view(&claude, None, Some(&fb)),
            (s("Default (Opus 5.5)"), None, None)
        );
        // Before the models are listed, a Claude ID still reads as a name.
        assert_eq!(view(&[], None, Some(&fb)).0, s("Default (Opus 5.5)"));
        let codex = set("gpt-6-astra");
        assert_eq!(view(&[], None, Some(&codex)).0, s("gpt-6-astra"));
        // Unknown: the pill says so in words.
        assert_eq!(view(&[], None, None), (None, None, None));
        assert_eq!(DEFAULT_MODEL, "Default model");
    }

    #[test]
    fn the_pill_shows_the_model_now_and_the_next_turns() {
        let claude = claude_listed();
        let view = |reported, chosen| ModelView::of(&claude, reported, chosen, None);
        let names = |v: ModelView| (v.now, v.next, v.checked);
        let s = |s: &str| Some(s.to_owned());
        // Nothing known yet; then a choice before the first turn.
        assert_eq!(names(view(None, None)), (None, None, None));
        assert_eq!(
            names(view(None, Some("haiku"))),
            (s("Haiku 5.5"), None, s("haiku"))
        );
        // The agent's own default, and a choice it has taken.
        assert_eq!(
            names(view(Some("claude-opus-5-5"), None)),
            (s("Opus 5.5"), None, s("opus"))
        );
        assert_eq!(
            names(view(Some("claude-sonnet-5-5"), Some("sonnet"))),
            (s("Sonnet 5.5"), None, s("sonnet"))
        );
        // A choice it hasn't taken yet shows at once.
        assert_eq!(
            names(view(Some("claude-opus-5-5"), Some("haiku"))),
            (s("Haiku 5.5"), s("Haiku 5.5"), s("haiku"))
        );
        // A gateway's or cloud provider's form names the model alike, and
        // is the choice it resolved to.
        assert_eq!(
            names(view(Some("anthropic.claude-opus-5-5"), None)),
            (s("Opus 5.5"), None, s("opus"))
        );
        assert_eq!(
            names(view(
                Some("us.anthropic.claude-opus-5-5-v1:0"),
                Some("opus")
            )),
            (s("Opus 5.5"), None, s("opus"))
        );
        // Its 1M window is the alias's model.
        assert_eq!(
            names(view(Some("claude-opus-5-5[1m]"), Some("opus"))),
            (s("Opus 5.5"), None, s("opus"))
        );
        // A pinned version is a choice of its own.
        assert_eq!(
            names(view(Some("claude-opus-5-5"), Some("claude-opus-4-6"))),
            (s("Opus 4.6"), s("Opus 4.6"), s("claude-opus-4-6"))
        );
        // A model that isn't listed checks nothing.
        assert_eq!(
            names(view(Some("claude-fable-5-2"), None)),
            (s("Fable 5.2"), None, None)
        );
    }

    #[test]
    fn an_agent_that_lists_its_models_names_them_its_way() {
        let listed = [
            ModelOption {
                description: None,
                resolved: None,
                id: "openai-codex/gpt-6.2-astra".into(),
                name: "GPT-6.2 Astra".into(),
                provider: Some("openai-codex".into()),
                efforts: Vec::new(),
                default: false,
                default_effort: None,
                speeds: Vec::new(),
            },
            ModelOption {
                description: None,
                resolved: None,
                id: "openai/gpt-6.2-astra".into(),
                name: "GPT-6.2 Astra".into(),
                provider: Some("openai".into()),
                efforts: Vec::new(),
                default: false,
                default_effort: None,
                speeds: Vec::new(),
            },
            ModelOption {
                description: None,
                resolved: None,
                id: "deepseek/deepseek-flash".into(),
                name: "DeepSeek Flash".into(),
                provider: Some("deepseek".into()),
                efforts: Vec::new(),
                default: false,
                default_effort: None,
                speeds: Vec::new(),
            },
        ];
        let view = |reported, chosen| ModelView::of(&listed, reported, chosen, None);
        let names = |v: ModelView| (v.now, v.next, v.checked);
        let s = |s: &str| Some(s.to_owned());
        assert_eq!(
            names(view(Some("openai/gpt-6.2-astra"), None)),
            (s("GPT-6.2 Astra"), None, s("openai/gpt-6.2-astra"))
        );
        assert_eq!(
            names(view(
                Some("openai-codex/gpt-6.2-astra"),
                Some("deepseek/deepseek-flash")
            )),
            (
                s("DeepSeek Flash"),
                s("DeepSeek Flash"),
                s("deepseek/deepseek-flash")
            )
        );
        // Another provider's model of the same name is another model.
        assert_eq!(
            names(view(
                Some("openai-codex/gpt-6.2-astra"),
                Some("openai/gpt-6.2-astra")
            )),
            (
                s("GPT-6.2 Astra"),
                s("GPT-6.2 Astra"),
                s("openai/gpt-6.2-astra")
            )
        );
        assert_eq!(
            names(view(
                Some("deepseek/deepseek-flash"),
                Some("deepseek/deepseek-flash")
            )),
            (s("DeepSeek Flash"), None, s("deepseek/deepseek-flash"))
        );
        // A model the agent doesn't list goes by its ID.
        assert_eq!(names(view(Some("x/old"), None)), (s("x/old"), None, None));
    }
}
