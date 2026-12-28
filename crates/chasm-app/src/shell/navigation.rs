//! Back and Forward within one window, across its machines and profiles.

use chasm_client::{View, WorkspaceView};
use chasm_model::SessionId;
use gpui::{App, Context};

use super::{Shell, WindowEvent};
use crate::hosts::HostId;
use crate::workspace::{self, Place, Selection};

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Visit {
    host: HostId,
    shows: Selection,
    // A closed pane mustn't turn into a loose visit just because its
    // session still exists in the index.
    loose: bool,
    /// The profile the window showed. Its layout alone can place the visit.
    profile: Option<String>,
}

impl Visit {
    fn shows(&self, host: &HostId, selection: Selection) -> bool {
        self.host == *host && self.shows == selection
    }
}

/// Where a visit shows again.
pub(super) enum Destination {
    Place(Place),
    Loose,
    /// Another profile's visit, placed once the window shows that profile.
    Profile(String),
    /// Another machine's visit, placed once the window shows that machine.
    Machine(HostId),
}

/// Where the user went in the window, whichever machine it was on.
#[derive(Default)]
pub(super) struct Navigation {
    entries: Vec<Visit>,
    cursor: usize,
    /// Repeated keys step from the requested visit while chasmd catches
    /// up. Only landing on it commits the cursor.
    pending: Option<usize>,
    /// The agents that were selected, the latest last.
    agents: Vec<(HostId, SessionId)>,
}

impl Navigation {
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    /// Drops the visits of a machine that was removed.
    pub(super) fn forget(&mut self, host: &HostId) {
        self.pending = None;
        let before = self.entries.iter().take(self.cursor + 1);
        self.cursor = (before.filter(|v| v.host != *host).count()).saturating_sub(1);
        self.entries.retain(|v| v.host != *host);
        self.agents.retain(|(of, _)| of != host);
    }

    fn observe(
        &mut self,
        host: &HostId,
        shown: Option<Selection>,
        chat: Option<SessionId>,
        loose: bool,
        profile: Option<&str>,
    ) {
        let pending = self.pending.take();
        let Some(shows) = shown else { return };
        if let Some(id) = chat
            && self.agents.last() != Some(&(host.clone(), id))
        {
            let agent = (host.clone(), id);
            self.agents.retain(|a| *a != agent);
            self.agents.push(agent);
        }
        if let Some(at) = pending
            && self.entries[at].shows(host, shows)
        {
            self.cursor = at;
        }
        let profile = profile.map(str::to_owned);
        if let Some(current) = self.entries.get_mut(self.cursor)
            && current.shows(host, shows)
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
            host: host.clone(),
            shows,
            loose,
            profile,
        });
    }
}

impl Navigation {
    /// How late `agent` of `host` was last selected, against others; `None`
    /// if it wasn't since the window opened.
    pub(super) fn used(&self, host: &HostId, agent: SessionId) -> Option<usize> {
        (self.agents.iter()).position(|(of, id)| of == host && *id == agent)
    }
}

impl Shell {
    /// Notes what the window shows. Only the machine in view tells where
    /// the user is.
    pub(super) fn note_navigation(&mut self) {
        if self.workspace_loaded
            && self.loaded
            && !self.switch_pending()
            && self.pending_jump.is_none()
            && (self.loose.is_some() || !self.ops.selecting())
        {
            self.observe_visit(self.loose.is_some());
        }
    }

    /// Notes what the user picked, which shows already: Back can follow it
    /// before chasmd answers.
    pub(super) fn note_pick(&self) {
        if self.workspace_loaded
            && self.loaded
            && self.loose.is_none()
            && !self.switch_pending()
            && self.pending_jump.is_none()
        {
            self.observe_visit(false);
        }
    }

    /// Notes the visit to what shows, chasmd having confirmed it or not.
    pub(super) fn observe_visit(&self, loose: bool) {
        if self.active_host && !self.leaves_for_visit() {
            self.peers.navigation.borrow_mut().observe(
                self.host.id(),
                self.selected(),
                self.chat_in_view(),
                loose,
                self.profile.as_deref(),
            );
        }
    }

    /// The visits to `from` were to what `to` names now.
    pub(super) fn replace_visits(&self, from: Selection, to: Selection) {
        let mut history = self.peers.navigation.borrow_mut();
        for visit in &mut history.entries {
            if visit.shows(self.host.id(), from) {
                visit.shows = to;
            }
        }
    }

    /// Notes what this machine shows as the user comes to it, unless
    /// something else is about to show or covers it.
    pub(super) fn note_arrival(&mut self) {
        if !self.page_open() && !self.hides_tabs() && self.new_agent.is_none() {
            self.note_navigation();
        }
    }

    /// Gives up on the visit on its way: the user went elsewhere.
    pub(super) fn cancel_navigation(&self) {
        if self.active_host {
            self.peers.navigation.borrow_mut().cancel();
        }
    }

    /// The window is on its way to a visit on another machine, so what shows
    /// here until then is none.
    fn leaves_for_visit(&self) -> bool {
        let history = self.peers.navigation.borrow();
        let visit = history.pending.and_then(|at| history.entries.get(at));
        visit.is_some_and(|visit| visit.host != *self.host.id())
    }

    /// The visit on its way, if it is this machine's to show.
    fn pending_visit(&self) -> Option<(usize, Visit)> {
        let history = self.peers.navigation.borrow();
        let at = history.pending?;
        let visit = history.entries.get(at)?;
        (self.active_host && visit.host == *self.host.id()).then(|| (at, visit.clone()))
    }

    pub(super) fn navigation_target(
        &self,
        forward: bool,
        cx: &App,
    ) -> Option<(usize, Destination)> {
        let history = self.peers.navigation.borrow();
        let mut at = history.pending.unwrap_or(history.cursor);
        let from = history.entries.get(at)?;
        let shown = self.selected();
        // What shows here isn't always a visit: an empty worktree, or what
        // this machine showed as the user came to it for something else.
        // Back from there returns to the most recent visit, even if it's
        // the only one.
        let unvisited = shown.is_none() || from.host != *self.host.id();
        let current = if history.pending.is_none() && unvisited {
            if !forward {
                at += 1;
            }
            None
        } else {
            Some((&from.host, from.shows))
        };
        loop {
            at = if forward { at + 1 } else { at.checked_sub(1)? };
            let visit = history.entries.get(at)?;
            if Some((&visit.host, visit.shows)) == current {
                continue;
            }
            if let Some(to) = self.destination(visit, cx) {
                return Some((at, to));
            }
        }
    }

    /// Where `visit` shows, on whichever machine; `None` if it closed or
    /// went, or its machine can't show it now.
    fn destination(&self, visit: &Visit, cx: &App) -> Option<Destination> {
        if visit.host == *self.host.id() {
            return self.own_destination(visit, cx);
        }
        let peer = self.peers.get(&visit.host)?;
        let peer = peer.read(cx);
        (peer.has_in_view(visit) || peer.own_destination(visit, cx).is_some())
            .then(|| Destination::Machine(visit.host.clone()))
    }

    /// This machine shows `visit` as it is, which needs no answer from its
    /// chasmd.
    fn has_in_view(&self, visit: &Visit) -> bool {
        self.selected() == Some(visit.shows) && !self.ops.selecting() && !self.switch_pending()
    }

    fn own_destination(&self, visit: &Visit, cx: &App) -> Option<Destination> {
        match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), true)) => self.visit_place(view, visit),
            _ => None,
        }
    }

    /// Where `visit` shows in the profile shown, or the other profile to
    /// switch to for it. What closed or went is no destination.
    fn visit_place(&self, view: &WorkspaceView, visit: &Visit) -> Option<Destination> {
        let shows = visit.shows;
        if let Selection::Automation { id, .. } = shows
            && (self.model.automation(id).is_some() || self.automations.editors.contains_key(&id))
        {
            return Some(Destination::Loose);
        }
        let here = match shows {
            Selection::Agent(id) => self.model.agent(id).is_some_and(|a| !a.archived()),
            Selection::Terminal(id) => self.model.shell(id).is_some(),
            Selection::Automation { .. } => false,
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
            Selection::Automation { id, .. } => self.all.automation(id).is_some(),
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
        let shows = self.peers.navigation.borrow().entries[at].shows;
        let pend = |this: &Self| this.peers.navigation.borrow_mut().pending = Some(at);
        self.pending_subagent = None;
        self.traversal = None;
        match to {
            Destination::Machine(host) => {
                pend(self);
                cx.emit(WindowEvent::GoToVisit { host, forward });
                return;
            }
            Destination::Profile(profile) => {
                self.cancel_navigation();
                if self.switch_for_navigation(profile, forward, cx) {
                    pend(self);
                }
                return;
            }
            Destination::Place(place) => {
                self.unfold_workers_showing(shows, cx);
                self.show_place(place, None, cx);
                pend(self);
            }
            Destination::Loose => {
                self.unfold_workers_showing(shows, cx);
                pend(self);
                self.show_loose(shows, cx);
            }
        }
        self.reveal_line(shows, cx);
    }

    /// Shows the pending visit now that the window shows its machine.
    pub(super) fn arrive_at_visit(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((at, visit)) = self.pending_visit() else {
            return self.cancel_navigation();
        };
        self.close_page(cx);
        if self.has_in_view(&visit) {
            self.observe_visit(self.loose.is_some());
            return;
        }
        match self.own_destination(&visit, cx) {
            Some(to) => self.navigate_to(at, forward, to, cx),
            None => self.navigate_past(forward, cx),
        }
    }

    /// Shows the pending visit once its profile shows, or continues past
    /// it if it closed there.
    pub(super) fn land_navigation(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((at, visit)) = self.pending_visit() else {
            return;
        };
        let to = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => {
                (self.visit_place(view, &visit)).filter(|to| !matches!(to, Destination::Profile(_)))
            }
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
        let Some((at, visit)) = self.pending_visit() else {
            return;
        };
        if self.ops.selecting() || self.switch_pending() || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some((View::Workspace(view), true)) = self.hub.read(cx).view(&self.workspace) else {
            return;
        };
        if workspace::find(view, visit.shows).is_none() {
            let cursor = self.peers.navigation.borrow().cursor;
            self.navigate_past(at > cursor, cx);
        }
    }

    /// Steps on from the pending visit, which can't show. At the end of
    /// the history, returns to the last surviving visit.
    pub(super) fn navigate_past(&mut self, forward: bool, cx: &mut Context<Self>) {
        for direction in [forward, !forward] {
            if let Some((at, to)) = self.navigation_target(direction, cx) {
                return self.navigate_to(at, direction, to, cx);
            }
        }
        self.cancel_navigation();
        self.note_navigation();
    }
}
