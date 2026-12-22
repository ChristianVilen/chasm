//! The Agents section's list of agents: one line each for whether new
//! sessions offer it and where in their order (`agents.order`), the mode
//! it starts in (`agents.default_mode.<agent>`) and whether `chasm agent
//! new` starts it (`agents.default_harness`). Claude's and Codex's lines
//! have a second one under them for whether the agent's picker lists only
//! the newest models (`agents.hide_older_models.<agent>`).
//!
//! `agents.order` lists only the agents offered, so the list shows those
//! in its order, then the others, switched off, in the built-in order.

use chasm_model::Harness;
use chasm_protocol::{HarnessRow, Row as IndexRow};
use chasm_ui::fade::Hover;
use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, SharedString, div, prelude::*};

use super::{
    Away, PendingWrite, SettingsPage, lock_reason, mode_label, own_mode, problem, target, toggle,
};
use crate::harness::{CHOICES, availability, mark, unavailable};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use chasm_config::Setting;
use chasm_protocol::AppConfig;
use chasm_ui::menu::MenuItem;

pub(super) const ORDER: &str = "agents.order";
pub(super) const DEFAULT: &str = "agents.default_harness";

/// The keys the list writes.
pub(super) const KEYS: &[&str] = &[
    ORDER,
    DEFAULT,
    "agents.hide_older_models.claude",
    "agents.hide_older_models.codex",
    "agents.default_mode.claude",
    "agents.default_mode.codex",
    "agents.default_mode.opencode",
    "agents.default_mode.agy",
];

/// The list's hover group, and its name among what holds focus.
const LIST: &str = "settings-agents";

/// The key of the mode `harness`'s new sessions start in; `None` for one
/// without modes.
fn mode_key(harness: Harness) -> Option<&'static str> {
    match harness {
        Harness::Claude => Some("agents.default_mode.claude"),
        Harness::Codex => Some("agents.default_mode.codex"),
        Harness::OpenCode => Some("agents.default_mode.opencode"),
        Harness::Agy => Some("agents.default_mode.agy"),
        Harness::Pi => None,
    }
}

/// The key of whether `harness`'s model picker lists only the newest
/// models, and what the switch for it says; `None` for one without the
/// choice.
fn newest_key(harness: Harness) -> Option<(&'static str, &'static str)> {
    match harness {
        Harness::Claude => Some((
            "agents.hide_older_models.claude",
            "The model picker lists only the newest version of each Claude family.",
        )),
        Harness::Codex => Some((
            "agents.hide_older_models.codex",
            "The model picker lists only the newest version of each GPT family.",
        )),
        Harness::Agy | Harness::OpenCode | Harness::Pi => None,
    }
}

/// The agents `agents.order`'s value, as `[claude, pi]`, offers; every
/// one in the built-in order for a value that names none.
fn listed(value: &str) -> Vec<Harness> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    let mut out = Vec::new();
    for harness in inner.split(',').filter_map(|name| name.trim().parse().ok()) {
        if !out.contains(&harness) {
            out.push(harness);
        }
    }
    if out.is_empty() {
        return CHOICES.to_vec();
    }
    out
}

/// Every agent, each with whether it is offered: those `enabled` lists in
/// its order, then the rest in the built-in order.
fn lines(enabled: &[Harness]) -> Vec<(Harness, bool)> {
    let rest = CHOICES.into_iter().filter(|h| !enabled.contains(h));
    (enabled.iter().map(|&h| (h, true)))
        .chain(rest.map(|h| (h, false)))
        .collect()
}

/// `enabled` as `agents.order` is written.
fn written(enabled: &[Harness]) -> String {
    let names: Vec<_> = enabled.iter().map(|h| h.as_str()).collect();
    format!("[{}]", names.join(", "))
}

/// `enabled` with `harness` moved to `to`, among those offered.
fn moved(enabled: &[Harness], harness: Harness, to: usize) -> Vec<Harness> {
    let mut out: Vec<_> = enabled.iter().copied().filter(|h| *h != harness).collect();
    out.insert(to.min(out.len()), harness);
    out
}

/// `enabled` with `harness` switched on, at the end, or off; `None` when
/// that would leave no agent offered.
fn toggled(enabled: &[Harness], harness: Harness) -> Option<Vec<Harness>> {
    match enabled.contains(&harness) {
        true if enabled.len() == 1 => None,
        true => Some(enabled.iter().copied().filter(|h| *h != harness).collect()),
        false => Some(enabled.iter().copied().chain([harness]).collect()),
    }
}

/// An offered agent's line while it is dragged to another place.
#[derive(Clone)]
struct AgentDrag(Harness);

impl SettingsPage {
    /// What `key` shows, `None` taking it back to `default`.
    fn shown_or(&self, key: &str, setting: &Setting, default: &str) -> String {
        match self.pending.get(key) {
            Some(PendingWrite { value: None, .. }) => default.to_owned(),
            _ => self.shown(key, setting).to_owned(),
        }
    }

    /// The agents offered, as shown.
    fn enabled(&self, config: &AppConfig) -> Vec<Harness> {
        let setting = config.settings.iter().find(|s| s.key == ORDER);
        setting.map_or_else(
            || CHOICES.to_vec(),
            |s| listed(&self.shown_or(ORDER, s, "")),
        )
    }

    /// Writes `next` as the agents offered, and when the default agent
    /// isn't among them, makes the first of them the default, so `chasm
    /// agent new` starts an agent the app offers.
    fn set_order(&mut self, next: Vec<Harness>, cx: &mut Context<Self>) {
        let Some(config) = self.config(cx).cloned() else {
            return;
        };
        let away = self.away(&config, cx);
        let default = config.settings.iter().find(|s| s.key == DEFAULT);
        let moves = default
            .filter(|s| lock_reason(away, s).is_none())
            .and_then(|s| self.shown_or(DEFAULT, s, "claude").parse::<Harness>().ok())
            .is_some_and(|d| !next.contains(&d));
        self.set(ORDER, Some(written(&next)), cx);
        if moves && let Some(first) = next.first() {
            self.set(DEFAULT, Some(first.as_str().to_owned()), cx);
        }
    }

    /// The list, with the keys it writes and their problems below it.
    pub(super) fn agents(
        &self,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let find = |key: &str| config.settings.iter().find(|s| s.key == key);
        let order = find(ORDER)?;
        let default = find(DEFAULT)?;
        let order_lock = lock_reason(away, order);
        let default_lock = lock_reason(away, default);
        let enabled = self.enabled(config);
        let chosen = self
            .shown_or(DEFAULT, default, "claude")
            .parse::<Harness>()
            .ok();
        // What chasmd says each can do; nothing until it has said.
        let rows: Option<Vec<HarnessRow>> = self.hub.read(cx).index().and_then(|index| {
            index.values().find_map(|row| match row {
                IndexRow::Daemon(d) => Some(d.harnesses.clone()),
                _ => None,
            })
        });
        let heading = |text: &'static str| {
            div()
                .whitespace_nowrap()
                .ty(style::ty::MICRO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::faint())
                .child(text)
        };
        let head = div()
            .h(style::r(26.))
            .px(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .border_b_1()
            .border_color(style::border())
            .child(div().flex_1().pl(style::r(16.)).child(heading("AGENT")))
            .child(heading("STARTS IN"))
            .child(div().w(style::r(72.)).child(heading("DEFAULT")))
            .child(
                div()
                    .w(style::r(40.))
                    .flex()
                    .justify_end()
                    .child(heading("SHOWN")),
            );
        let count = enabled.len();
        let list = lines(&enabled)
            .into_iter()
            .enumerate()
            .map(|(at, (harness, on))| {
                let why = rows
                    .as_ref()
                    .and_then(|rows| unavailable(harness, &availability(rows, harness)))
                    .map(|(why, _)| why);
                let line = Line {
                    harness,
                    on,
                    at,
                    count,
                    default: chosen == Some(harness),
                    why,
                };
                let line =
                    self.agent_line(line, &enabled, order_lock, default_lock, config, away, cx);
                match self.newest_line(harness, config, away, cx) {
                    Some(newest) => div()
                        .flex()
                        .flex_col()
                        .child(line)
                        .child(newest)
                        .into_any_element(),
                    None => line,
                }
            });
        let card = div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel_low())
            .child(head)
            .children(list);
        let note = |tone: gpui::Rgba, text: String| {
            div()
                .pt(style::r(4.))
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .child(SharedString::from(text))
        };
        // The keys the file sets or has wrong, each with its place in the
        // file and Reset, then the order's and the default's while they are
        // neither. Those of modes and older models are said in their lines.
        let (quiet, loud): (Vec<_>, Vec<_>) = (KEYS.iter())
            .filter_map(|&key| Some((key, find(key)?)))
            .partition(|(key, setting)| self.quiet(key, setting, config));
        let loud = loud.into_iter().map(|(key, setting)| {
            let locked = lock_reason(away, setting);
            (self.key_line(key, setting, config, locked.is_none(), cx)).pt(style::r(3.))
        });
        let quiet: Vec<_> = (quiet.into_iter())
            .filter(|(key, _)| [ORDER, DEFAULT].contains(key))
            .map(|(key, setting)| self.key_line(key, setting, config, false, cx).flex_none())
            .collect();
        let quiet = (!quiet.is_empty()).then(|| {
            let line = div()
                .pt(style::r(3.))
                .flex()
                .gap(style::r(20.))
                .overflow_hidden()
                .children(quiet);
            self.on_approach(line, &LIST.into(), LIST)
        });
        let problems = KEYS.iter().filter_map(|&key| {
            let d = problem(&config.diagnostics, key)?;
            Some(note(
                style::fail(),
                match d.line {
                    Some(line) => format!("Line {line}: {}", d.message),
                    None => d.message.clone(),
                },
            ))
        });
        let refused = KEYS.iter().filter_map(|&key| {
            let why = self.refused_for(key)?;
            Some(note(style::fail(), format!("Not written: {why}")))
        });
        let locked = order_lock.map(|why| note(style::faint(), format!("{ORDER}: {why}")));
        Some(
            div()
                .track_focus(&self.handle(LIST, cx))
                .group(LIST)
                .relative()
                .child(Hover::probe(LIST))
                .pt(style::r(12.))
                .pb(style::r(7.))
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(style::border())
                .child(
                    div()
                        .ty(style::ty::UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style::text())
                        .child("Agents for new sessions"),
                )
                .child(
                    div()
                        .pb(style::r(10.))
                        .max_w(style::r(520.))
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child(
                            "Order, availability and starting mode of each agent. A new session's picker and ⇧⇥ offer those shown, in this order. Drag to reorder.",
                        ),
                )
                .child(card)
                .child(
                    div()
                        .pt(style::r(3.))
                        .flex()
                        .flex_col()
                        .children(loud)
                        .children(quiet),
                )
                .children(problems)
                .children(refused)
                .children(locked),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_line(
        &self,
        line: Line,
        enabled: &[Harness],
        order_lock: Option<&'static str>,
        default_lock: Option<&'static str>,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Line {
            harness,
            on,
            at,
            count,
            default,
            why,
        } = line;
        let name = harness.as_str();
        let group = SharedString::from(format!("settings-agent-{name}"));
        let movable = on && order_lock.is_none();
        let enabled_up = enabled.to_vec();
        let enabled_down = enabled.to_vec();
        let enabled_toggle = enabled.to_vec();
        let enabled_drop = enabled.to_vec();
        let mover = |dir: &'static str, shown: bool, to: usize, list: Vec<Harness>| {
            let id = format!("settings-agent-{dir}-{name}");
            let button = div()
                .id(SharedString::from(id.clone()))
                .relative()
                .children(target(|| id))
                .w(style::r(18.))
                .h(style::r(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .tooltip(move |_, cx| {
                    crate::tooltip::text(if dir == "up" { "Move up" } else { "Move down" }, cx)
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_order(moved(&list, harness, to), cx)
                }))
                .child(
                    icon(
                        if dir == "up" {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        style::icon::I12,
                    )
                    .text_color(style::muted()),
                );
            match shown {
                true => Hover::revealed(button, &group).into_any_element(),
                false => div().h(style::r(16.)).into_any_element(),
            }
        };
        let up = mover("up", movable && at > 0, at.saturating_sub(1), enabled_up);
        let down = mover("down", movable && at + 1 < count, at + 1, enabled_down);
        // The grip, and in its place while the pointer is on the line,
        // buttons that move it a place up or down.
        let handle = div()
            .relative()
            .flex_none()
            .w(style::r(18.))
            .h(style::r(32.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!movable, |d| d.invisible())
                    .group_hover(group.clone(), |s| s.invisible())
                    .child(icon(Icon::Grip, style::icon::I12).text_color(style::faint())),
            )
            .child(up)
            .child(down);
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .child(div().when(!on, |d| d.opacity(0.5)).child(mark(
                harness,
                style::icon::I14,
                style::text(),
                1.,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .ty(style::ty::UI)
                            .text_color(if on { style::text() } else { style::muted() })
                            .child(harness.display_name()),
                    )
                    .children(why.map(|why| {
                        div()
                            .truncate()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(SharedString::from(why))
                    })),
            );
        let mode = self.mode_select(harness, config, away, cx);
        let default_cell = div()
            .w(style::r(72.))
            .whitespace_nowrap()
            .flex()
            .items_center()
            .child(match default {
                true => div()
                    .id(SharedString::from(format!("settings-agent-default-{name}")))
                    .px(style::r(6.))
                    .h(style::r(18.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R5)
                    .bg(style::sel())
                    .ty(style::ty::CAPTION)
                    .text_color(style::text())
                    .tooltip(|_, cx| {
                        crate::tooltip::text(
                            "What chasm agent new starts when nothing else chooses one (agents.default_harness)",
                            cx,
                        )
                    })
                    .child("Default")
                    .into_any_element(),
                false if on && default_lock.is_none() => {
                    let id = format!("settings-agent-make-default-{name}");
                    Hover::revealed(
                        div()
                            .id(SharedString::from(id.clone()))
                            .relative()
                            .children(target(|| id))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|s| s.text_color(style::text()))
                            .tooltip(|_, cx| {
                                crate::tooltip::text(
                                    "Make it what chasm agent new starts when nothing else chooses one",
                                    cx,
                                )
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set(DEFAULT, Some(name.to_owned()), cx)
                            })),
                        &group,
                    )
                    .child("Make default")
                    .into_any_element()
                }
                false => div().into_any_element(),
            });
        let last_on = on && count == 1;
        let switch = toggle(&format!("agent-shown-{name}"), on, order_lock.is_some())
            .when(order_lock.is_none() && !last_on, |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(next) = toggled(&enabled_toggle, harness) {
                        this.set_order(next, cx);
                    }
                }))
            })
            .when(last_on, |d| {
                d.opacity(0.5)
                    .tooltip(|_, cx| crate::tooltip::text("At least one agent stays shown", cx))
            });
        self.hold(&group, div().id(group.clone()), cx)
            .group(group.clone())
            .relative()
            .h(style::r(40.))
            .pl(style::r(4.))
            .pr(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .when(at > 0, |d| d.border_t_1().border_color(style::border()))
            .child(Hover::probe(group.clone()))
            .child(handle)
            .child(title)
            .child(mode)
            .child(default_cell)
            .child(div().w(style::r(40.)).flex().justify_end().child(switch))
            .when(movable, |d| {
                d.cursor_grab()
                    .on_drag(AgentDrag(harness), |drag, _, _, cx| {
                        cx.new(|_| crate::sidebar::DragChip(drag.0.display_name().into()))
                    })
                    .drag_over::<AgentDrag>(|s, _, _, _| s.bg(style::hover()))
                    .on_drop(cx.listener(move |this, drag: &AgentDrag, _, cx| {
                        if drag.0 != harness {
                            this.set_order(moved(&enabled_drop, drag.0, at), cx);
                        }
                    }))
            })
            .into_any_element()
    }

    /// The line under `harness`'s for whether its model picker lists only
    /// the newest version of each family.
    fn newest_line(
        &self,
        harness: Harness,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (key, hint) = newest_key(harness)?;
        let setting = config.settings.iter().find(|s| s.key == key)?;
        let locked = lock_reason(away, setting);
        let on = self.shown_or(key, setting, "false") == "true";
        let switch = toggle(key, on, locked.is_some())
            .when(locked.is_none(), |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set(key, Some((!on).to_string()), cx)
                }))
            })
            .when_some(locked, |d, why| {
                d.tooltip(move |_, cx| crate::tooltip::text(why, cx))
            });
        let group = SharedString::from(format!("settings-row-{key}"));
        let meta = self.quiet(key, setting, config).then(|| {
            let line = self.key_line(key, setting, config, false, cx).flex_none();
            self.on_approach(line, &group, key)
        });
        // Indented to the agent's name, past the grip and the mark.
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(12.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::LABEL)
                            .text_color(style::text())
                            .child("Newest models only"),
                    )
                    .children(meta),
            )
            .child(
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(hint),
            );
        Some(
            self.hold(key, div(), cx)
                .group(group.clone())
                .child(Hover::probe(group))
                .pl(style::r(52.))
                .pr(style::r(10.))
                .pb(style::r(8.))
                .flex()
                .items_center()
                .gap(style::r(8.))
                .child(text)
                .child(div().w(style::r(40.)).flex().justify_end().child(switch))
                .into_any_element(),
        )
    }

    /// The menu of modes `harness` starts in, room for one where it has
    /// none.
    fn mode_select(
        &self,
        harness: Harness,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let empty = || div().into_any_element();
        let Some(key) = mode_key(harness) else {
            return empty();
        };
        let Some(setting) = config.settings.iter().find(|s| s.key == key) else {
            return empty();
        };
        let locked = lock_reason(away, setting).is_some();
        let value = self.shown_or(key, setting, "");
        let chosen = (!setting.unset || self.pending.contains_key(key))
            .then_some(value)
            .filter(|v| !v.is_empty());
        let own = match harness {
            Harness::Claude | Harness::OpenCode => "Agent's own",
            _ => own_mode(harness),
        };
        let label = match chosen.as_deref() {
            Some(mode) => mode_label(mode).to_owned(),
            None => format!("{own} (default)"),
        };
        let hint = |mode: &str| match (harness, mode) {
            (Harness::OpenCode, "default") => Some("Selects Build"),
            (Harness::OpenCode, "plan") => Some("Selects the planning agent"),
            _ => None,
        };
        self.select_menu(
            key,
            label,
            locked,
            move || {
                let mut items = vec![
                    MenuItem::action(format!("{own} (default)"), None)
                        .checked(chosen.is_none())
                        .subtitle(key),
                ];
                items.extend(harness.modes().iter().map(|mode| {
                    let name = mode.as_str();
                    MenuItem::action(mode_label(name).to_owned(), Some(name.to_owned()))
                        .checked(chosen.as_deref() == Some(name))
                        .when_some(hint(name), MenuItem::subtitle)
                }));
                items
            },
            cx,
        )
    }
}

/// One agent's line of the list.
struct Line {
    harness: Harness,
    on: bool,
    /// Its place in the list.
    at: usize,
    /// How many are offered.
    count: usize,
    /// Whether it is `agents.default_harness`.
    default: bool,
    /// Why it can't run.
    why: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use Harness::*;

    #[test]
    fn the_order_reads_as_written_and_unset_shows_every_agent() {
        assert_eq!(listed("[codex, claude]"), [Codex, Claude]);
        assert_eq!(listed("[claude, pi, agy, codex, opencode]"), CHOICES);
        assert_eq!(listed(""), CHOICES);
        assert_eq!(written(&[Codex, Claude]), "[codex, claude]");
        assert_eq!(listed(&written(&[Pi, Agy])), [Pi, Agy]);
    }

    #[test]
    fn agents_switched_off_follow_those_shown_in_the_built_in_order() {
        assert_eq!(
            lines(&[Codex, Pi]),
            [
                (Codex, true),
                (Pi, true),
                (Claude, false),
                (Agy, false),
                (OpenCode, false),
            ]
        );
    }

    #[test]
    fn an_agent_moves_among_those_shown() {
        let order = [Claude, Pi, Agy];
        assert_eq!(moved(&order, Agy, 0), [Agy, Claude, Pi]);
        assert_eq!(moved(&order, Claude, 1), [Pi, Claude, Agy]);
        assert_eq!(moved(&order, Claude, 9), [Pi, Agy, Claude]);
    }

    #[test]
    fn every_agent_with_modes_has_a_mode_key_in_the_list() {
        for harness in CHOICES {
            let key = mode_key(harness);
            assert_eq!(key.is_some(), !harness.modes().is_empty(), "{harness:?}");
            assert!(key.is_none_or(|k| KEYS.contains(&k)));
        }
    }
}
