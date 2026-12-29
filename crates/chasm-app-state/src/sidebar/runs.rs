//! How an automation's run looks, and which of its runs keep the next from
//! starting.

use chasm_protocol::{AutomationOutcome, AutomationRow, AutomationRunRow, ReportKind};
use gpui::Rgba;

use crate::icons::Icon;
use crate::style;

/// How a run looks, wherever it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Going,
    Quiet,
    Finding,
    Failed,
    Stopped,
}

impl Look {
    pub fn of(run: &AutomationRunRow) -> Self {
        match &run.outcome {
            None => Self::Going,
            Some(outcome) if outcome.failure().is_some() => Self::Failed,
            Some(AutomationOutcome::Stopped {}) => Self::Stopped,
            Some(AutomationOutcome::Reported {
                kind: ReportKind::Attention,
                ..
            }) => Self::Finding,
            // Changes to deal with, or that the user hasn't seen, are news
            // whatever the agent made of its run.
            Some(_) if run.left.is_some() && (run.waits || !run.seen) => Self::Finding,
            Some(_) => Self::Quiet,
        }
    }

    /// Whether the user should see how the run ended.
    pub fn is_news(self) -> bool {
        matches!(self, Self::Finding | Self::Failed)
    }

    pub fn text_color(self) -> Rgba {
        match self {
            Self::Failed => style::fail(),
            _ => style::muted(),
        }
    }

    pub fn glyph(self) -> (Icon, Rgba) {
        match self {
            Self::Going => (Icon::StatusRunning, style::GlyphTone::Run.color()),
            Self::Quiet => (Icon::StatusDone, style::muted()),
            Self::Finding => (Icon::Dot, style::accent()),
            Self::Failed => (Icon::StatusFailed, style::fail()),
            Self::Stopped => (Icon::StatusStopped, style::muted()),
        }
    }
}

/// The runs of `row` that are over and whose changes keep the next from
/// starting, newest first.
pub fn unmerged(row: &AutomationRow) -> impl Iterator<Item = &AutomationRunRow> {
    row.waiting_runs().filter(|r| r.left.is_some())
}

/// Whether `row`'s current failure was already opened by the user.
pub fn failure_seen(row: &AutomationRow) -> bool {
    match &row.failing {
        Some(f) => f.seen || f.run.as_ref().is_some_and(|r| r.seen),
        None => row.latest.as_ref().is_some_and(|r| r.seen),
    }
}
