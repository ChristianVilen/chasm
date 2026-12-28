//! What the user can do with an automation: the same from its page, its
//! row, their menus, its card in a chat and the palette.

use chasm_protocol::AutomationRow;
use chasm_ui::menu::MenuItem;

use super::automations::{folder_gone, held};
use super::menu::{Pick, disabled, item, marked};
use super::model::SidebarModel;
pub use crate::automation_acts::Act;
use crate::workspace::AutomationKey;

/// Why it can't be done with `row` now. `offline` says why nothing can
/// be done on its machine.
pub(crate) fn blocked(
    act: Act,
    row: &AutomationRow,
    model: &SidebarModel,
    offline: Option<&str>,
) -> Option<String> {
    if let Some(why) = offline {
        return Some(why.to_owned());
    }
    match act {
        Act::RunNow if held(row, model).is_some() => Some("A run waits for you".into()),
        Act::RunNow if row.latest.as_ref().is_some_and(|r| r.outcome.is_none()) => {
            Some("A run is going".into())
        }
        Act::RunNow if row.waiting_runs().next().is_some() => {
            Some("A run's changes wait for you".into())
        }
        Act::RunNow | Act::Resume => folder_gone(row, model),
        Act::Edit | Act::Pause | Act::Delete => None,
    }
}

fn entry(
    id: AutomationKey,
    act: Act,
    row: &AutomationRow,
    model: &SidebarModel,
    offline: Option<&str>,
) -> MenuItem<Pick> {
    let pick = Pick::Automation(id, act);
    let entry = match blocked(act, row, model, offline) {
        Some(why) => disabled(act.label(), Some(why), pick),
        None => item(act.label(), None, pick).danger(act == Act::Delete),
    };
    marked(entry, act.icon())
}

/// The menu on `row`'s line.
pub(crate) fn menu(
    id: AutomationKey,
    row: &AutomationRow,
    model: &SidebarModel,
    offline: Option<&str>,
) -> Vec<MenuItem<Pick>> {
    let entry = |act| entry(id, act, row, model, offline);
    vec![
        entry(Act::Edit),
        entry(Act::RunNow),
        entry(Act::pause_or_resume(row)),
        MenuItem::separator(),
        entry(Act::Delete),
    ]
}

/// The menu of its page's header, whose buttons do the rest.
pub(crate) fn more_menu(
    id: AutomationKey,
    row: &AutomationRow,
    model: &SidebarModel,
    offline: Option<&str>,
) -> Vec<MenuItem<Pick>> {
    vec![entry(id, Act::Delete, row, model, offline)]
}
