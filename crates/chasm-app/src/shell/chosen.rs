//! Rows chosen together in the sidebar, session lines or worktrees' branch
//! rows but never both: ⇧-click chooses the rows from the last one chosen
//! to the one clicked, ⌥-click (Alt-click off macOS) adds or drops one.
//! Choosing a row of one kind lets go of the other. A right click on a
//! chosen row opens the menu that acts on them all. A plain click, Esc or
//! acting on them lets go.

use chasm_model::SessionId;

use super::*;
use crate::sidebar::{ChooseBy, focus::Stop};

/// The rows chosen, in the order they were, and where a range starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen<T> {
    ids: Vec<T>,
    anchor: Option<T>,
    /// Let go of once what was asked of them is answered.
    going: bool,
}

impl<T> Default for Chosen<T> {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            anchor: None,
            going: false,
        }
    }
}

impl<T: Clone + PartialEq> Chosen<T> {
    /// Lets go of every one. Returns whether any was chosen.
    pub fn clear(&mut self) -> bool {
        self.anchor = None;
        self.going = false;
        !std::mem::take(&mut self.ids).is_empty()
    }

    /// Keeps them only until what was asked of them is answered.
    pub fn let_go_later(&mut self) {
        self.going = true;
    }

    pub fn ids(&self) -> &[T] {
        &self.ids
    }

    /// Adds `id` or drops it. Starting a choice, the row shown (`shown`)
    /// is chosen first, as it is already highlighted.
    pub fn toggle(&mut self, id: T, shown: Option<T>) {
        self.going = false;
        if self.ids.is_empty()
            && let Some(shown) = shown
        {
            self.ids.push(shown);
        }
        match self.ids.iter().position(|c| *c == id) {
            Some(at) => {
                self.ids.remove(at);
            }
            None => self.ids.push(id.clone()),
        }
        self.anchor = Some(id);
    }

    /// Chooses the rows of `order` from the range's start to `id`, in
    /// place of what was chosen: the start is the last row toggled, else
    /// the row shown. Without a start in `order`, adds `id` alone.
    pub fn extend(&mut self, id: T, shown: Option<T>, order: &[T]) {
        self.going = false;
        let anchor = (self.anchor.clone())
            .or_else(|| shown.clone())
            .unwrap_or_else(|| id.clone());
        let at = |s: &T| order.iter().position(|o| o == s);
        match (at(&anchor), at(&id)) {
            (Some(a), Some(b)) => {
                self.ids = order[a.min(b)..=a.max(b)].to_vec();
                self.anchor = Some(anchor);
            }
            _ => self.toggle(id, shown),
        }
    }

    /// Keeps those still listed in `order`, in its order.
    pub fn listed(&self, order: &[T]) -> Vec<T> {
        (order.iter())
            .filter(|id| self.ids.contains(id))
            .cloned()
            .collect()
    }
}

impl Shell {
    /// Lets go of the sessions chosen once nothing asked of them is on its
    /// way.
    pub(super) fn let_go_answered(&mut self) {
        let actions = &self.actions_shown.sidebar;
        if self.chosen.going && !self.chosen.ids.iter().any(|id| actions.is_pending(*id)) {
            self.chosen.clear();
        }
    }

    /// The sessions whose lines the sidebar shows, top to bottom.
    fn listed_sessions(&self, cx: &App) -> Vec<SessionId> {
        let focus = self.focus_model(cx);
        (focus.stops())
            .filter_map(|stop| match stop {
                Stop::Line(line) => match line.selection() {
                    Selection::Agent(id) => Some(id),
                    _ => None,
                },
                Stop::Snoozed(row) => Some(row.id),
            })
            .collect()
    }

    /// The worktrees whose branch rows the sidebar shows, top to bottom.
    pub(super) fn listed_worktrees(&self, cx: &App) -> Vec<WorktreeRef> {
        self.focus_model(cx).shown_worktrees().cloned().collect()
    }

    /// The sessions chosen that the sidebar still lists, in its order.
    pub(super) fn chosen_listed(&self, cx: &App) -> Vec<SessionId> {
        if self.chosen.ids().is_empty() {
            return Vec::new();
        }
        self.chosen.listed(&self.listed_sessions(cx))
    }

    /// The worktrees chosen that the sidebar still lists, in its order.
    pub(super) fn chosen_worktrees_listed(&self, cx: &App) -> Vec<WorktreeRef> {
        if self.chosen_worktrees.ids().is_empty() {
            return Vec::new();
        }
        self.chosen_worktrees.listed(&self.listed_worktrees(cx))
    }

    /// A ⇧- or ⌥-click on session `id`'s line.
    pub(super) fn choose(&mut self, id: SessionId, by: ChooseBy, cx: &mut Context<Self>) {
        self.chosen_worktrees.clear();
        let shown = match self.selected() {
            Some(Selection::Agent(s)) => Some(s),
            _ => None,
        };
        match by {
            ChooseBy::Toggle => self.chosen.toggle(id, shown),
            ChooseBy::Range => {
                let order = self.listed_sessions(cx);
                self.chosen.extend(id, shown, &order);
            }
        }
        cx.notify();
    }

    /// A ⇧- or ⌥-click on `worktree`'s branch row. A range starts at the
    /// worktree in view; a toggle adds the row alone, as the worktree in
    /// view isn't highlighted as a chosen row is.
    pub(super) fn choose_worktree(
        &mut self,
        worktree: WorktreeRef,
        by: ChooseBy,
        cx: &mut Context<Self>,
    ) {
        self.chosen.clear();
        match by {
            ChooseBy::Toggle => self.chosen_worktrees.toggle(worktree, None),
            ChooseBy::Range => {
                let shown = self.shown_worktree().cloned();
                let order = self.listed_worktrees(cx);
                self.chosen_worktrees.extend(worktree, shown, &order);
            }
        }
        cx.notify();
    }

    /// Lets go of the rows chosen. Returns whether any was.
    pub(super) fn unchoose(&mut self, cx: &mut Context<Self>) -> bool {
        let any = self.chosen.clear() | self.chosen_worktrees.clear();
        if any {
            cx.notify();
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::Chosen;
    use chasm_model::SessionId;

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    #[test]
    fn a_toggle_starts_from_the_session_shown_and_drops_a_second_time() {
        let mut c = Chosen::default();
        c.toggle(sid(2), Some(sid(1)));
        assert_eq!(c.ids(), [sid(1), sid(2)]);
        c.toggle(sid(3), Some(sid(1)));
        c.toggle(sid(1), Some(sid(1)));
        assert_eq!(c.ids(), [sid(2), sid(3)]);
    }

    #[test]
    fn a_range_runs_from_the_last_toggled_or_the_session_shown() {
        let order: Vec<_> = (1..=6).map(sid).collect();
        let mut c = Chosen::default();
        c.extend(sid(4), Some(sid(2)), &order);
        assert_eq!(c.ids(), [sid(2), sid(3), sid(4)]);
        // Extending again keeps the start and replaces the range.
        c.extend(sid(1), Some(sid(2)), &order);
        assert_eq!(c.ids(), [sid(1), sid(2)]);
        c.toggle(sid(5), None);
        c.extend(sid(6), None, &order);
        assert_eq!(c.ids(), [sid(5), sid(6)]);
        assert_eq!(c.listed(&[sid(6), sid(1), sid(5)]), [sid(6), sid(5)]);
        assert!(c.clear());
        assert!(!c.clear());
    }
}
