//! The reasoning effort picker: an effort's name and bars, the efforts a
//! model takes, and the choices of the menu.

use chasm_model::{Harness, ModelOption};
use chasm_ui::menu::MenuItem;

use super::{Menu, PillText, item};

pub(crate) const MENU: Menu = Menu {
    id: "agent-effort-menu",
    filter: Some("Filter efforts"),
    described: Some(76.),
    below: false,
};

/// The heading over the efforts.
pub(crate) const HEADING: &str = "Reasoning effort";

/// The efforts `harness` can take on `model`, if any. With no `model`
/// known, the harness's own, unless the agent `listed` its models: then
/// chasmd accepts only efforts of a model it can identify in that list.
pub(crate) fn offered(
    harness: Harness,
    model: Option<&ModelOption>,
    listed: bool,
) -> Option<Vec<String>> {
    let efforts = match model {
        Some(model) => model.efforts.clone(),
        None if harness.caps().reported_models && listed => return None,
        None => harness.efforts().iter().map(|e| (*e).to_owned()).collect(),
    };
    (!efforts.is_empty()).then_some(efforts)
}

/// What the picker says for `effort`, unknown until the agent tells.
pub(crate) fn text(effort: Option<&str>) -> PillText {
    let (label, short) = match effort {
        Some(e) => (format!("{} effort", effort_label(e)), effort_label(e)),
        None => ("Default effort".to_owned(), "Effort".to_owned()),
    };
    PillText {
        label,
        short,
        note: None,
    }
}

/// The menu's rows: `efforts`, the one in force ticked and the one the
/// agent starts with marked; `action` is what choosing one does.
pub(crate) fn items<A>(
    efforts: Vec<String>,
    checked: Option<&str>,
    default: Option<&str>,
    action: impl Fn(String) -> A,
) -> Vec<MenuItem<A>> {
    efforts
        .into_iter()
        .map(|e| {
            let is_default = default == Some(e.as_str());
            let is_checked = checked == Some(e.as_str());
            let (label, subtitle) = (effort_label(&e), effort_subtitle(&e));
            let mut item = item(label, subtitle, is_checked, action(e));
            item.detail = is_default.then_some("default".into());
            item
        })
        .collect()
}

/// What an effort does, in a line beside its name.
fn effort_subtitle(effort: &str) -> Option<&'static str> {
    Some(match effort {
        "low" => "Quickest, for simple tasks",
        "medium" => "Balances speed and depth",
        "high" => "Thinks hard about complex tasks",
        "xhigh" => "Thinks longer still",
        "max" => "Thinks as long as it needs",
        "ultra" => "Max, plus subtask delegation",
        _ => return None,
    })
}

pub(crate) fn effort_label(effort: &str) -> String {
    if effort == "xhigh" {
        return "Extra-high".to_owned();
    }
    let mut chars = effort.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
