//! Back and Forward within one window and profile.

use chasm_client::View;
use gpui::{App, Context};

use super::Shell;
use crate::workspace::{self, Place, Selection};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
struct Visit {
    shows: Selection,
    // A closed pane mustn't turn into a loose visit just because its
    // session still exists in the index.
    loose: bool,
}

#[derive(Default)]
pub(super) struct Navigation {
    entries: Vec<Visit>,
    cursor: usize,
    /// Repeated keys step from the requested visit while chasmd catches
    /// up. Only landing on it commits the cursor.
    pending: Option<usize>,
}

impl Navigation {
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(super) fn observe(&mut self, shown: Option<Selection>, loose: bool) {
        let pending = self.pending.take();
        let Some(shows) = shown else { return };
        if let Some(at) = pending
            && self.entries[at].shows == shows
        {
            self.cursor = at;
        }
        if let Some(current) = self.entries.get_mut(self.cursor)
            && current.shows == shows
        {
            current.loose = loose;
            return;
        }
        self.entries.truncate(self.cursor + 1);
        if self.entries.len() == 256 {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len();
        self.entries.push(Visit { shows, loose });
    }
}

impl Shell {
    pub(super) fn note_navigation(&mut self) {
        if self.workspace_loaded
            && self.loaded
            && !self.switch_pending()
            && self.pending_jump.is_none()
            && (self.loose.is_some() || !self.ops.selecting())
        {
            self.navigation
                .observe(self.selected(), self.loose.is_some());
        }
    }

    pub(super) fn navigation_target(
        &self,
        forward: bool,
        cx: &App,
    ) -> Option<(usize, Option<Place>)> {
        let Some((View::Workspace(view), true)) = self.hub.read(cx).view(&self.workspace) else {
            return None;
        };
        let history = &self.navigation;
        let mut at = history.pending.unwrap_or(history.cursor);
        // An empty worktree isn't a destination. Back from there returns
        // to the most recent visit, even if it's the only one.
        let current = if history.pending.is_none() && self.selected().is_none() {
            if !forward {
                at += 1;
            }
            None
        } else {
            Some(history.entries.get(at)?.shows)
        };
        loop {
            at = if forward { at + 1 } else { at.checked_sub(1)? };
            let Visit { shows, loose } = *history.entries.get(at)?;
            if Some(shows) == current {
                continue;
            }
            let available = match shows {
                Selection::Agent(id) => self.model.agent(id).is_some_and(|a| !a.archived()),
                Selection::Terminal(id) => self.model.shell(id).is_some(),
            };
            if !available {
                continue;
            }
            match workspace::find(view, shows) {
                Some(place) if workspace::listed(&self.model, &place.worktree) => {
                    return Some((at, Some(place)));
                }
                _ if loose && self.model.selected_worktree(Some(shows)).is_none() => {
                    return Some((at, None));
                }
                _ => {}
            }
        }
    }

    pub(super) fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((at, place)) = self.navigation_target(forward, cx) else {
            return;
        };
        let shows = self.navigation.entries[at].shows;
        self.pending_subagent = None;
        self.traversal = None;
        self.unfold_workers_showing(shows, cx);
        match place {
            Some(place) => {
                self.show_place(place, None, cx);
                self.navigation.pending = Some(at);
            }
            None => {
                self.navigation.pending = Some(at);
                self.show_loose(shows, cx);
            }
        }
        self.reveal_line(shows, cx);
    }

    /// The worktree selection may succeed even when its pane vanished.
    /// Continue past that visit before recording the worktree's fallback.
    pub(super) fn skip_closed_target(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.navigation.pending else {
            return;
        };
        if self.ops.selecting() || self.switch_pending() || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some((View::Workspace(view), true)) = self.hub.read(cx).view(&self.workspace) else {
            return;
        };
        if workspace::find(view, self.navigation.entries[at].shows).is_none() {
            let forward = at > self.navigation.cursor;
            // At the end of the history, return to the last surviving visit.
            let direction = if self.navigation_target(forward, cx).is_some() {
                forward
            } else {
                !forward
            };
            self.navigate(direction, cx);
        }
    }
}
