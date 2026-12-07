//! The composer foot's permission mode and reasoning effort, for a harness
//! that has them: each pill names what the agent last reported, falling
//! back on the choice, with a menu to choose what its next turns use. A
//! choice the agent hasn't taken yet follows the pill. ⇧⇥ steps through
//! the modes, as it does in Claude Code.

use chasm_model::AgentMode;
use chasm_protocol::{Action, Preset, StartDefaults};
use chasm_ui::menu::{MenuItem, menu_panel};
use gpui::{AnyElement, Context, anchored, deferred, div, prelude::*, px};

use super::ChatView;
use super::foot::{PillText, Squeeze, next_note};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// Which of the two settings a pill or menu is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Setting {
    Mode,
    Effort,
}

/// What a pill shows of a setting: the value in force, and the one chosen
/// for the next turn while the agent hasn't taken it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SettingView<T> {
    pub now: Option<T>,
    pub next: Option<T>,
}

impl<T: PartialEq + Clone> SettingView<T> {
    /// The agent's reported value leads; a choice differing from it is
    /// still to come. With nothing reported, the choice is what the next
    /// run starts in.
    pub fn of(reported: Option<T>, chosen: Option<T>) -> Self {
        match reported {
            Some(now) => Self {
                next: chosen.filter(|c| *c != now),
                now: Some(now),
            },
            None => Self {
                now: chosen,
                next: None,
            },
        }
    }
}

fn mode_label(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Default => "Default mode",
        AgentMode::AcceptEdits => "Accept edits",
        AgentMode::Plan => "Plan mode",
    }
}

fn mode_subtitle(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Default => "Works as its approvals say",
        AgentMode::AcceptEdits => "Makes edits without asking",
        AgentMode::Plan => "Plans without changing anything, then asks to go on",
    }
}

/// What an effort does, in a line beside its name.
fn effort_subtitle(effort: &str) -> Option<&'static str> {
    Some(match effort {
        "low" => "Quickest, for simple tasks",
        "medium" => "Balances speed and depth",
        "high" => "Thinks hard about complex tasks",
        "xhigh" => "Thinks longer still",
        "max" => "Thinks as long as it needs",
        _ => return None,
    })
}

/// The width of [`effort_bars`] for `count` levels and the gap after it
/// in the pill, in design px.
pub(super) fn effort_bars_width(count: usize) -> f32 {
    (4 * count).saturating_sub(2) as f32 + 5.
}

/// Rising bars, one per effort `count` levels, the first `filled` lit
/// (t3code's effort glyph). Its bars sit on the text's baseline.
fn effort_bars(count: usize, filled: usize) -> gpui::Div {
    let max = 10.;
    let step = (max / 2. / count.saturating_sub(1).max(1) as f32)
        .round()
        .max(1.);
    div()
        .flex_none()
        .flex()
        .items_end()
        .gap(style::r(2.))
        .h(style::r(12.))
        .pb(style::r(2.))
        .children((0..count).map(|i| {
            let height = max - (count - 1 - i) as f32 * step;
            div().w(style::r(2.)).h(style::r(height)).bg(if i < filled {
                style::muted()
            } else {
                style::alpha(style::muted(), 0.4)
            })
        }))
}

fn effort_label(effort: &str) -> String {
    if effort == "xhigh" {
        return "Extra-high".to_owned();
    }
    let mut chars = effort.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A mode the agent reported, by Chasm's name for it or else its own:
/// `bypassPermissions` is "Bypass permissions".
fn reported_label(mode: &str) -> String {
    if let Some(mode) = AgentMode::parse(mode) {
        return mode_label(mode).to_owned();
    }
    let mut label = String::new();
    for (i, c) in mode.chars().enumerate() {
        match (i, c) {
            (0, c) => label.extend(c.to_uppercase()),
            (_, '-' | '_') => label.push(' '),
            (_, c) if c.is_uppercase() => {
                label.push(' ');
                label.extend(c.to_lowercase());
            }
            (_, c) => label.push(c),
        }
    }
    label
}

impl ChatView {
    /// What `field` of the session's start defaults is, if it has one.
    fn start_default(&self, field: fn(&StartDefaults) -> &Option<Preset>) -> Option<&Preset> {
        field(&self.facts.as_ref()?.defaults).as_ref()
    }

    /// `view`, with nothing reported or chosen, in what the harness's
    /// settings start it in.
    fn or_set(
        &self,
        mut view: SettingView<String>,
        field: fn(&StartDefaults) -> &Option<Preset>,
    ) -> SettingView<String> {
        if view.now.is_none()
            && let Some(Preset::Set { value }) = self.start_default(field)
        {
            view.now = Some(value.clone());
        }
        view
    }

    /// The harness's built-in default for `field`, while nothing is
    /// reported, chosen or set.
    fn fallback(
        &self,
        view: &SettingView<String>,
        field: fn(&StartDefaults) -> &Option<Preset>,
    ) -> Option<&str> {
        match self.start_default(field) {
            Some(Preset::Fallback { value }) if view.now.is_none() => Some(value),
            _ => None,
        }
    }

    /// The mode in force and the one to come, by the agent's names.
    fn mode_view(&self, cx: &gpui::App) -> SettingView<String> {
        let reported = self.live_ref(cx).and_then(|l| l.state.mode.clone());
        let chosen = self.facts.as_ref().and_then(|f| f.mode);
        let view = SettingView::of(reported, chosen.map(|m| m.as_str().to_owned()));
        self.or_set(view, |d| &d.mode)
    }

    fn effort_view(&self, cx: &gpui::App) -> SettingView<String> {
        let reported = self.live_ref(cx).and_then(|l| l.state.effort.clone());
        let view = SettingView::of(reported, self.facts.as_ref().and_then(|f| f.effort.clone()));
        self.or_set(view, |d| &d.effort)
    }

    /// What the mode pill says, for a harness with modes.
    pub(super) fn mode_text(&self, cx: &gpui::App) -> Option<PillText> {
        let facts = self.facts.as_ref()?;
        if facts.harness.modes().is_empty() {
            return None;
        }
        let view = self.mode_view(cx);
        let label = match (&view.now, self.fallback(&view, |d| &d.mode)) {
            (Some(now), _) => reported_label(now),
            (None, Some(fallback)) => format!("Default ({})", reported_label(fallback)),
            (None, None) => mode_label(AgentMode::Default).to_owned(),
        };
        Some(PillText {
            short: label.split(' ').next().unwrap_or_default().to_owned(),
            label,
            note: (view.next.as_deref()).map(|m| next_note(&reported_label(m).to_lowercase())),
        })
    }

    /// The mode pill, for a harness with modes.
    pub(super) fn mode_pill(
        &self,
        enabled: bool,
        squeeze: Squeeze,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if squeeze >= Squeeze::NoMode {
            return None;
        }
        let text = self.mode_text(cx)?;
        let modes = self.facts.as_ref()?.harness.modes();
        let view = self.mode_view(cx);
        let checked = view
            .next
            .as_deref()
            .or(view.now.as_deref())
            .map_or(Some(AgentMode::Default), AgentMode::parse);
        let items = modes
            .iter()
            .map(|m| {
                item(
                    mode_label(*m).into(),
                    Some(mode_subtitle(*m)),
                    Some(*m) == checked,
                    *m,
                )
            })
            .collect();
        let pill = Pill {
            setting: Setting::Mode,
            glyph: None,
            described: None,
            label: text.shown(squeeze, Squeeze::Mode).to_owned(),
            note: text.note(squeeze).map(str::to_owned),
            choices: items,
            choose: Self::set_agent_mode,
        };
        Some(self.setting_pill(pill, enabled, cx))
    }

    /// The efforts the next turn can take, if any.
    pub(super) fn efforts(&self, cx: &gpui::App) -> Option<Vec<String>> {
        let facts = self.facts.as_ref()?;
        let efforts: Vec<String> = if facts.harness.caps().reported_models {
            // The efforts of the model the next turn takes.
            let state = &self.live_ref(cx)?.state;
            let model = facts.model.as_deref().or(state.model.as_deref())?;
            state.model_option(model)?.efforts.clone()
        } else {
            facts
                .harness
                .efforts()
                .iter()
                .map(|e| (*e).to_owned())
                .collect()
        };
        (!efforts.is_empty()).then_some(efforts)
    }

    /// What the effort pill says, for a harness with efforts.
    /// Before the agent lists its efforts, it shows the one it starts
    /// with if that is known.
    pub(super) fn effort_text(&self, cx: &gpui::App) -> Option<PillText> {
        let view = self.effort_view(cx);
        let fallback = self.fallback(&view, |d| &d.effort);
        if self.efforts(cx).is_none() && view.now.is_none() && fallback.is_none() {
            return None;
        }
        let (label, short) = match (&view.now, fallback) {
            (Some(e), _) => (format!("{} effort", effort_label(e)), effort_label(e)),
            (None, Some(e)) => (
                format!("Default ({} effort)", effort_label(e).to_lowercase()),
                effort_label(e),
            ),
            (None, None) => ("Default effort".to_owned(), "Effort".to_owned()),
        };
        Some(PillText {
            label,
            short,
            note: (view.next.as_deref())
                .map(|e| next_note(&format!("{} effort", effort_label(e).to_lowercase()))),
        })
    }

    /// The effort pill, for a harness with efforts.
    pub(super) fn effort_pill(
        &self,
        enabled: bool,
        squeeze: Squeeze,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if squeeze >= Squeeze::NoEffort {
            return None;
        }
        let text = self.effort_text(cx)?;
        let efforts = self.efforts(cx).unwrap_or_default();
        let enabled = enabled && !efforts.is_empty();
        let view = self.effort_view(cx);
        // Unlit while the agent's default stands.
        let level = (view.now.as_ref())
            .and_then(|now| efforts.iter().position(|e| e == now))
            .map_or(0, |i| i + 1);
        let count = efforts.len();
        let checked = view.next.as_ref().or(view.now.as_ref());
        let items = efforts
            .into_iter()
            .map(|e| {
                let label = effort_label(&e);
                let checked = checked.is_some_and(|c| *c == e);
                item(label, effort_subtitle(&e), checked, e)
            })
            .collect();
        let pill = Pill {
            setting: Setting::Effort,
            glyph: (count > 0).then(|| effort_bars(count, level)),
            described: Some(76.),
            label: text.shown(squeeze, Squeeze::Effort).to_owned(),
            note: text.note(squeeze).map(str::to_owned),
            choices: items,
            choose: Self::set_effort,
        };
        Some(self.setting_pill(pill, enabled, cx))
    }

    fn setting_pill<A: Clone + 'static>(
        &self,
        pill: Pill<A>,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Pill {
            setting,
            glyph,
            described,
            label,
            note,
            choices,
            choose,
        } = pill;
        let (id, menu_id, heading, tip) = match setting {
            Setting::Mode => (
                "agent-mode",
                "agent-mode-menu",
                "Mode",
                "How the agent works from its next turn (⇧⇥)",
            ),
            Setting::Effort => (
                "agent-effort",
                "agent-effort-menu",
                "Reasoning effort",
                "How hard the agent thinks from its next turn",
            ),
        };
        let pill = div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S5)
            .h(style::height::H22)
            .px(style::space::S6)
            .rounded(style::radius::R5)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .children(glyph)
            .child(label)
            .when(!choices.is_empty(), |p| {
                p.child(icon(Icon::ChevronDown, style::r(10.)).text_color(style::faint()))
            })
            .when(enabled, |p| {
                p.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .tooltip(move |_, cx| crate::tabs::tip(gpui::SharedString::from(tip), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.setting_menu = match this.setting_menu {
                            Some(open) if open == setting => None,
                            _ => Some(setting),
                        };
                        cx.notify();
                    }))
            });
        let menu = (enabled && self.setting_menu == Some(setting)).then(|| {
            let items: Vec<_> = std::iter::once(MenuItem {
                label: heading.into(),
                checked: false,
                enabled: false,
                action: None,
                detail: None,
                heading: true,
                icon: None,
                icon_color: None,
                subtitle: None,
            })
            .chain(choices)
            .collect();
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(div().id(menu_id).mb(style::r(4.)).child({
                        let panel = menu_panel(
                            &chasm_ui::theme::Palette::dark(),
                            &items,
                            move |value: A, _, cx| {
                                this.update(cx, |this, cx| choose(this, value, cx)).ok();
                            },
                            move |_, cx| {
                                dismiss
                                    .update(cx, |this, cx| {
                                        this.setting_menu = None;
                                        cx.notify();
                                    })
                                    .ok();
                            },
                        );
                        match described {
                            Some(width) => panel.described(width),
                            None => panel,
                        }
                    })),
            )
            .with_priority(1)
        });
        let note = note.map(|note| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(note)
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .child(
                div()
                    .relative()
                    .child(pill)
                    .children(menu.map(|m| div().absolute().top_0().left_0().child(m))),
            )
            .children(note)
            .into_any_element()
    }

    /// Steps to the harness's next mode after the one the next turn uses,
    /// if it has modes; whether it does.
    pub(super) fn cycle_mode(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(facts) = &self.facts else {
            return false;
        };
        let modes = facts.harness.modes();
        if modes.is_empty() {
            return false;
        }
        if self.mode != super::Mode::Active || !self.hub.read(cx).state().can_act() {
            return true;
        }
        let view = self.mode_view(cx);
        let current = view.next.or(view.now);
        let current = current.as_deref().and_then(AgentMode::parse);
        // From a mode Chasm doesn't offer, the first is next.
        let at = current
            .and_then(|c| modes.iter().position(|m| *m == c))
            .unwrap_or(modes.len() - 1);
        let next = modes[(at + 1) % modes.len()];
        self.set_agent_mode(next, cx);
        true
    }

    /// Asks chasmd to put the agent in `mode` from its next turn.
    fn set_agent_mode(&mut self, mode: AgentMode, cx: &mut Context<Self>) {
        self.setting_menu = None;
        // Shown, and stepped on from, until the Index has it.
        if let Some(facts) = &mut self.facts {
            facts.mode = Some(mode);
        }
        let action = Action::SetMode {
            session: self.session,
            mode,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        cx.notify();
    }

    /// Asks chasmd to give the agent `effort` from its next turn.
    fn set_effort(&mut self, effort: String, cx: &mut Context<Self>) {
        self.setting_menu = None;
        if let Some(facts) = &mut self.facts {
            facts.effort = Some(effort.clone());
        }
        let action = Action::SetEffort {
            session: self.session,
            effort,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        cx.notify();
    }
}

/// A setting's pill: its value, the one to come, and the choices.
struct Pill<A> {
    setting: Setting,
    /// Drawn before the label.
    glyph: Option<gpui::Div>,
    /// Draws the menu's items on one line each, their names this wide.
    described: Option<f32>,
    label: String,
    /// What the next turn takes, as the note after the pill says it.
    note: Option<String>,
    choices: Vec<MenuItem<A>>,
    choose: fn(&mut ChatView, A, &mut Context<ChatView>),
}

fn item<A>(label: String, subtitle: Option<&'static str>, checked: bool, action: A) -> MenuItem<A> {
    MenuItem {
        label: label.into(),
        checked,
        enabled: true,
        action: Some(action),
        detail: None,
        heading: false,
        icon: None,
        icon_color: None,
        subtitle: subtitle.map(Into::into),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reported_value_leads_and_a_differing_choice_is_next() {
        let view = |r: Option<&'static str>, c: Option<&'static str>| SettingView::of(r, c);
        assert_eq!(
            view(Some("plan"), Some("plan")),
            SettingView {
                now: Some("plan"),
                next: None
            }
        );
        assert_eq!(
            view(Some("default"), Some("plan")),
            SettingView {
                now: Some("default"),
                next: Some("plan")
            }
        );
        // Before a run reports it, the choice is what it starts in.
        assert_eq!(
            view(None, Some("plan")),
            SettingView {
                now: Some("plan"),
                next: None
            }
        );
        assert_eq!(
            view(None, None),
            SettingView {
                now: None,
                next: None
            }
        );
    }

    #[test]
    fn modes_chasm_doesnt_offer_show_by_the_agents_name() {
        assert_eq!(reported_label("plan"), "Plan mode");
        assert_eq!(reported_label("bypassPermissions"), "Bypass permissions");
        assert_eq!(reported_label("auto"), "Auto");
        assert_eq!(reported_label("accept-edits"), "Accept edits");
    }

    #[test]
    fn efforts_are_named_for_people() {
        assert_eq!(effort_label("high"), "High");
        assert_eq!(effort_label("xhigh"), "Extra-high");
    }
}
