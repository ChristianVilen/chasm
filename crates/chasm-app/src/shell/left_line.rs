//! Where the line of the session in view was as it was snoozed. Its row
//! moves to the Snoozed group, at the sidebar's end, but the user's place in
//! the list is where it left: the next and previous session are those that
//! were around it, until the user selects something.

use chasm_model::SessionId;
use gpui::{App, Context};

use super::Shell;
use crate::sidebar::focus::FocusModel;
use crate::sidebar::model::SidebarModel;
use crate::workspace::Selection;

pub(super) struct LeftLine {
    session: SessionId,
    /// The lines that were above it and under it, the nearest first.
    above: Vec<Selection>,
    under: Vec<Selection>,
}

impl LeftLine {
    fn of(session: SessionId, focus: &FocusModel) -> Option<Self> {
        let at = (focus.shown()).position(|l| l.shows(Selection::Agent(session)))?;
        let mut above: Vec<_> = focus.shown().map(|l| l.selection()).collect();
        let under = above.split_off(at + 1);
        above.pop();
        above.reverse();
        Some(Self {
            session,
            above,
            under,
        })
    }

    /// The place among `lines` it would have, by the nearest line around it
    /// that is still there.
    fn gap(&self, lines: &[Selection]) -> Option<usize> {
        let at = |s: &Selection| lines.iter().position(|l| l == s);
        (self.under.iter().find_map(at)).or_else(|| Some(self.above.iter().find_map(at)? + 1))
    }
}

/// The stop after or before place `gap` of `stops`, wrapping, past `own`.
pub(super) fn step<T: Clone + PartialEq>(
    stops: &[T],
    gap: usize,
    own: &T,
    forward: bool,
) -> Option<T> {
    let (before, after) = stops.split_at_checked(gap)?;
    let other = |s: &&T| *s != own;
    match forward {
        true => after.iter().chain(before).find(other),
        false => (before.iter().rev()).chain(after.iter().rev()).find(other),
    }
    .cloned()
}

impl Shell {
    /// Notes where the line of the session in view is, if it is snoozed in
    /// `model`, which is about to take over.
    pub(super) fn note_left_line(&mut self, model: &SidebarModel, cx: &App) {
        let snoozed = |model: &SidebarModel, id| model.agent(id).map(|a| a.snoozed());
        if let Some(Selection::Agent(id)) = self.selected()
            && snoozed(&self.model, id) == Some(false)
            && snoozed(model, id) == Some(true)
        {
            self.left_line = LeftLine::of(id, &self.focus_model(cx));
        }
    }

    /// Forgets the line that left once its session isn't the one in view.
    pub(super) fn forget_left_line(&mut self) {
        let shown = self.selected();
        self.left_line
            .take_if(|left| shown != Some(Selection::Agent(left.session)));
    }

    /// The place among the lines of `focus` where line navigation goes on
    /// from, while the session in view has no line there since it was
    /// snoozed.
    pub(super) fn line_gap(&self, focus: &FocusModel) -> Option<usize> {
        let left = self.left_line.as_ref()?;
        let here = self.selected() == Some(Selection::Agent(left.session))
            && self.model.agent(left.session)?.snoozed();
        let lines: Vec<_> = focus.shown().map(|l| l.selection()).collect();
        here.then(|| left.gap(&lines)).flatten()
    }

    /// The user picked `selection`. If that is the snoozed session already in
    /// view, its row may be out of sight, as snoozing it doesn't scroll there.
    pub(super) fn picked_again(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selected() == Some(selection)
            && let Selection::Agent(id) = selection
            && self.model.agent(id).is_some_and(|a| a.snoozed())
        {
            self.left_line = None;
            self.reveal_line(selection, cx);
        }
    }
}
