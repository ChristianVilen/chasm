//! What the user can do with an automation: the same from its page, its
//! row, their menus, its card in a chat and the palette.

use chasm_protocol::AutomationRow;
use chasm_ui::menu::MenuItem;

use super::automations::{folder_gone, held};
use super::menu::{Pick, disabled, item, marked};
use super::model::SidebarModel;
use crate::icons::Icon;
use crate::workspace::AutomationKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Act {
    Edit,
    RunNow,
    Pause,
    Resume,
    Delete,
}

impl Act {
    /// Pausing `row`, or going on with it.
    pub(crate) fn pause_or_resume(row: &AutomationRow) -> Self {
        match row.paused {
            Some(_) => Self::Resume,
            None => Self::Pause,
        }
    }

    /// Its button's label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Edit => "Edit",
            Self::RunNow => "Run now",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Delete => "Delete automation and results",
        }
    }

    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Edit => Icon::Pencil,
            Self::RunNow | Self::Resume => Icon::Play,
            Self::Pause => Icon::Pause,
            Self::Delete => Icon::Trash,
        }
    }

    /// Why it can't be done with `row` now. `offline` says why nothing can
    /// be done on its machine.
    pub(crate) fn blocked(
        self,
        row: &AutomationRow,
        model: &SidebarModel,
        offline: Option<&str>,
    ) -> Option<String> {
        if let Some(why) = offline {
            return Some(why.to_owned());
        }
        match self {
            Self::RunNow if held(row, model).is_some() => Some("A run waits for you".into()),
            Self::RunNow if row.latest.as_ref().is_some_and(|r| r.outcome.is_none()) => {
                Some("A run is going".into())
            }
            Self::RunNow if row.waiting_runs().next().is_some() => {
                Some("A run's changes wait for you".into())
            }
            Self::RunNow | Self::Resume => folder_gone(row, model),
            Self::Edit | Self::Pause | Self::Delete => None,
        }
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
    let entry = match act.blocked(row, model, offline) {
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
