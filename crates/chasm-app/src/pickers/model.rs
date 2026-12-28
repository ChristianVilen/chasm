//! The model picker: how a model is named, and the choices of its menu.

use std::collections::HashMap;

use chasm_model::{Harness, ModelOption, model_short_name};
use chasm_protocol::Preset;
use chasm_ui::menu::MenuItem;
use gpui::prelude::*;

use super::Menu;
use crate::icons::Icon;
use crate::style;

pub(crate) const MENU: Menu = Menu {
    id: "model-menu",
    filter: Some("Filter models"),
    described: Some(96.),
    below: false,
};

/// The model of `listed` that a turn on `id` takes, or with none chosen or
/// known, the agent's default; `None` for a harness that lists none.
pub(crate) fn next<'a>(
    harness: Harness,
    listed: &'a [ModelOption],
    id: Option<&str>,
) -> Option<&'a ModelOption> {
    if !harness.caps().reported_models {
        return None;
    }
    match id {
        Some(id) => ModelOption::find(listed, id),
        None => listed.iter().find(|m| m.default),
    }
}

/// The heading over `harness`'s models.
pub(crate) fn heading<A>(harness: Harness) -> MenuItem<A> {
    MenuItem::heading(harness.display_name())
        .when(harness == Harness::Claude, |h| {
            h.icon(Icon::Claude.path(), 13.)
        })
        .icon_color(style::claude())
}

/// A row for each model of `listed` that [`picker_models`] leaves;
/// `action` is what choosing one does.
pub(crate) fn items<A>(
    harness: Harness,
    listed: &[ModelOption],
    hide_older: bool,
    checked: Option<&str>,
    action: impl Fn(String) -> A,
) -> Vec<MenuItem<A>> {
    picker_models(harness, listed, hide_older, checked)
        .map(|m| {
            MenuItem::action(m.name.clone(), action(m.id.clone()))
                .checked(checked == Some(&m.id))
                .when_some(
                    m.description.clone().or_else(|| m.provider.clone()),
                    MenuItem::subtitle,
                )
        })
        .collect()
}

/// What the session's model pill and menu show.
#[derive(Debug, PartialEq)]
pub(crate) struct ModelView {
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
pub(crate) fn picker_models<'a>(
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
pub(crate) const DEFAULT_MODEL: &str = "Default model";

#[cfg(test)]
mod tests {
    use super::*;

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
