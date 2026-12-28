//! History over the window's machines: which it lists, and what it does to
//! a session on another machine than the one in view.

use std::rc::Rc;

use gpui::{Context, Entity, Window};

use super::{Shell, WindowEvent};
use crate::actions::focus::FocusOp;
use crate::history::{HistoryAct, Machine};
use crate::hosts::{HostId, HostRegistry, Hosted};
use crate::search;
use crate::sidebar::SidebarModel;
use crate::sidebar::model::Archived;
use crate::sync::SyncHub;

/// Another machine's archived sessions.
pub(super) struct Elsewhere {
    pub host: HostId,
    pub name: gpui::SharedString,
    pub archived: Archived,
    /// Every profile's rows.
    pub index: Rc<SidebarModel>,
}

impl Shell {
    /// Every machine whose sessions History can list, this one's first.
    pub(super) fn history_machines(&self, cx: &gpui::App) -> Vec<Machine> {
        let registry = HostRegistry::try_global(cx);
        let of = |shell: &Shell| {
            let host = shell.host.id().clone();
            let name = match &registry {
                Some(registry) => registry.read(cx).host_display_name(&host).to_owned(),
                None => crate::hosts::local_display_name().to_owned(),
            };
            Machine {
                name: name.into(),
                hub: shell.hub.clone(),
                model: shell.all.clone(),
                profile: shell.profile.clone().filter(|_| shell.all.multi()),
                connected: shell.hub.read(cx).state().connected(),
                host,
            }
        };
        let mut machines: Vec<_> = (self.peers.others(self.host.id()).iter())
            .map(|(_, shell)| of(shell.read(cx)))
            .chain([of(self)])
            .collect();
        machines.sort_by(|a, b| a.host.cmp(&b.host));
        machines
    }

    /// Has History or the usage page, if open, follow the machines as they
    /// are now.
    pub(super) fn follow_machines(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.history {
            let machines = self.history_machines(cx);
            (open.view).update(cx, |view, cx| view.set_machines(machines, cx));
        }
        self.usage_machine_changed(cx);
        self.refresh_palette(cx);
    }

    /// The hub of `host`, this shell's or another's.
    pub(super) fn hub_of(&self, host: &HostId, cx: &gpui::App) -> Option<Entity<SyncHub>> {
        match host == self.host.id() {
            true => Some(self.hub.clone()),
            false => Some(self.peers.get(host)?.read(cx).hub.clone()),
        }
    }

    /// This machine's index, of every profile, whichever is in view.
    pub(super) fn local_index(&self, cx: &gpui::App) -> Rc<SidebarModel> {
        match self.peers.get(&HostId::Local) {
            Some(local) if !self.host.id().is_local() => local.read(cx).all.clone(),
            _ => self.all.clone(),
        }
    }

    /// The archived sessions of the other connected machines, each in the
    /// profile shown there.
    pub(super) fn archives_elsewhere(&self, cx: &gpui::App) -> Vec<Elsewhere> {
        (self.history_machines(cx).into_iter())
            .filter(|m| m.connected && m.host != *self.host.id())
            .filter_map(|m| {
                let shell = self.peers.get(&m.host)?;
                let archived = shell.read(cx).model.archived.clone();
                (!archived.is_empty()).then_some(Elsewhere {
                    host: m.host,
                    name: m.name,
                    archived,
                    index: m.model,
                })
            })
            .collect()
    }

    /// Does `act` on its machine, going there if it isn't the one in view.
    pub(super) fn act_on_past(
        &mut self,
        act: Hosted<HistoryAct>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Hosted { host, value: act } = act;
        if host == *self.host.id() {
            return self.act_on_own(act, window, cx);
        }
        let Some(hub) = self.hub_of(&host, cx) else {
            return;
        };
        // What can't be done leaves History as it is.
        if !hub.read(cx).state().can_act() {
            let name = HostRegistry::try_global(cx)
                .map(|r| r.read(cx).host_display_name(&host).to_owned())
                .unwrap_or_default();
            return self.hint(format!("{name} isn't connected."), cx);
        }
        if let HistoryAct::Continue(hit) | HistoryAct::Fork(hit) = &act
            && host.is_local()
            && search::missing_directory(hit)
            && let Some(open) = &self.history
        {
            return match &act {
                HistoryAct::Continue(_) => open.view.update(cx, |view, cx| view.missing(hit, cx)),
                _ => self.hint("The directory this session ran in is gone.", cx),
            };
        }
        self.close_page(cx);
        cx.emit(WindowEvent::ActOnPast(Hosted::new(host, act)));
    }

    /// [`Self::act_on_past`] for a session of this shell's machine.
    pub(super) fn act_on_own(
        &mut self,
        act: HistoryAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            HistoryAct::Continue(hit) => self.continue_hit(&hit, None, window, cx),
            HistoryAct::Fork(hit) => self.fork_hit(&hit, cx),
            HistoryAct::OpenWorktree(worktree) => self.select_worktree(worktree, cx),
            HistoryAct::Restore(session) => self.focus_act(session, FocusOp::Restore, cx),
        }
    }
}
