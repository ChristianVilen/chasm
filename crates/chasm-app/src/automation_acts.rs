//! What the user can do with an automation, wherever it is shown.

use chasm_protocol::AutomationRow;

use crate::icons::Icon;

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
    pub fn pause_or_resume(row: &AutomationRow) -> Self {
        match row.paused {
            Some(_) => Self::Resume,
            None => Self::Pause,
        }
    }

    /// Its button's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Edit => "Edit",
            Self::RunNow => "Run now",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Delete => "Delete automation and results",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Edit => Icon::Pencil,
            Self::RunNow | Self::Resume => Icon::Play,
            Self::Pause => Icon::Pause,
            Self::Delete => Icon::Trash,
        }
    }
}
