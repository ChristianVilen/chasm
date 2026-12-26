//! Back and Forward within one window, across its profiles.

use chasm_client::{View, WorkspaceView};
use chasm_model::SessionId;
use gpui::{App, Context};

use super::Shell;
use crate::workspace::{self, Place, Selection};

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Visit {
    shows: Selection,
    // A closed pane mustn't turn into a loose visit just because its
    // session still exists in the index.
    loose: bool,
    /// The profile the window showed. Its layout alone can place the visit.
    profile: Option<String>,
}

/// Where a visit shows again.
pub(super) enum Destination {
    Place(Place),
    Loose,
    /// Another profile's visit, placed once the window shows that profile.
    Profile(String),
}

#[derive(Default)]
pub(super) struct Navigation {
    entries: Vec<Visit>,
    cursor: usize,
    /// Repeated keys step from the requested visit while chasmd catches
    /// up. Only landing on it commits the cursor.
    pending: Option<usize>,
    /// The agents that were selected, the latest last.
    agents: Vec<SessionId>,
}

impl Navigation {
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(super) fn observe(&mut self, shown: Option<Selection>, loose: bool, profile: Option<&str>) {
        let pending = self.pending.take();
        let Some(shows) = shown else { return };
        if let Selection::Agent(id) = shows
            && self.agents.last() != Some(&id)
        {
            self.agents.retain(|a| *a != id);
            self.agents.push(id);
        }
        if let Some(at) = pending
            && self.entries[at].shows == shows
        {
            self.cursor = at;
        }
        let profile = profile.map(str::to_owned);
        if let Some(current) = self.entries.get_mut(self.cursor)
            && current.shows == shows
        {
            current.loose = loose;
            current.profile = profile;
            return;
        }
        self.entries.truncate(self.cursor + 1);
        if self.entries.len() == 256 {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len();
        self.entries.push(Visit {
            shows,
            loose,
            profile,
        });
    }
}

impl Navigation {
    /// How late `agent` was last selected, against others; `None` if it
    /// wasn't since the window opened.
    pub(super) fn used(&self, agent: SessionId) -> Option<usize> {
        self.agents.iter().position(|a| *a == agent)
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
            self.navigation.observe(
                self.selected(),
                self.loose.is_some(),
                self.profile.as_deref(),
            );
        }
    }

    pub(super) fn navigation_target(
        &self,
        forward: bool,
        cx: &App,
    ) -> Option<(usize, Destination)> {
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
            let visit = history.entries.get(at)?;
            if Some(visit.shows) == current {
                continue;
            }
            if let Some(to) = self.destination(view, visit) {
                return Some((at, to));
            }
        }
    }

    /// Where `visit` shows in the profile shown, or the other profile to
    /// switch to for it. What closed or went is no destination.
    fn destination(&self, view: &WorkspaceView, visit: &Visit) -> Option<Destination> {
        let shows = visit.shows;
        let here = match shows {
            Selection::Agent(id) => self.model.agent(id).is_some_and(|a| !a.archived()),
            Selection::Terminal(id) => self.model.shell(id).is_some(),
        };
        if here {
            match workspace::find(view, shows) {
                Some(place) if !workspace::gone(&self.model, &place.worktree) => {
                    return Some(Destination::Place(place));
                }
                _ if visit.loose && self.model.selected_worktree(Some(shows)).is_none() => {
                    return Some(Destination::Loose);
                }
                _ => {}
            }
        }
        // Another profile's layout isn't known until it shows: whether
        // its pane is still open is checked once it does.
        let profile = (visit.profile.as_ref()).filter(|p| self.profile.as_ref() != Some(p))?;
        self.all.profile(profile)?;
        let alive = match shows {
            Selection::Agent(id) => self.all.agent(id).is_some_and(|a| !a.archived()),
            Selection::Terminal(id) => self.all.shell(id).is_some(),
        };
        let theirs = self.all.profile_of(shows).is_none_or(|p| p == profile);
        (alive && theirs).then(|| Destination::Profile(profile.clone()))
    }

    pub(super) fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some((at, to)) = self.navigation_target(forward, cx) {
            self.navigate_to(at, forward, to, cx);
        }
    }

    fn navigate_to(&mut self, at: usize, forward: bool, to: Destination, cx: &mut Context<Self>) {
        let shows = self.navigation.entries[at].shows;
        self.pending_subagent = None;
        self.traversal = None;
        match to {
            Destination::Profile(profile) => {
                self.navigation.cancel();
                if self.switch_for_navigation(profile, forward, cx) {
                    self.navigation.pending = Some(at);
                }
                return;
            }
            Destination::Place(place) => {
                self.unfold_workers_showing(shows, cx);
                self.show_place(place, None, cx);
                self.navigation.pending = Some(at);
            }
            Destination::Loose => {
                self.unfold_workers_showing(shows, cx);
                self.navigation.pending = Some(at);
                self.show_loose(shows, cx);
            }
        }
        self.reveal_line(shows, cx);
    }

    /// Shows the pending visit once its profile shows, or continues past
    /// it if it closed there.
    pub(super) fn land_navigation(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(at) = self.navigation.pending else {
            return;
        };
        let to = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => (self.navigation.entries.get(at))
                .and_then(|visit| self.destination(view, visit))
                .filter(|to| !matches!(to, Destination::Profile(_))),
            _ => None,
        };
        match to {
            Some(to) => self.navigate_to(at, forward, to, cx),
            None => self.navigate_past(forward, cx),
        }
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
            self.navigate_past(at > self.navigation.cursor, cx);
        }
    }

    /// Steps on from the pending visit, which can't show. At the end of
    /// the history, returns to the last surviving visit.
    fn navigate_past(&mut self, forward: bool, cx: &mut Context<Self>) {
        for direction in [forward, !forward] {
            if let Some((at, to)) = self.navigation_target(direction, cx) {
                return self.navigate_to(at, direction, to, cx);
            }
        }
        self.navigation.cancel();
        self.note_navigation();
    }
}
