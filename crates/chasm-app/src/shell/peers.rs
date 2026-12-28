//! The shells of a window's machines, as each of them sees the others.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{App, Entity, WeakEntity};

use super::Shell;
use super::navigation::Navigation;
use crate::hosts::{HostId, HostRegistry};
use crate::status_bar::agents::Machine;

/// What the shells of one window share. A shell is being updated whenever
/// it looks here, so it must take itself from `self`: reading its own
/// entity would panic.
#[derive(Default)]
pub(super) struct Peers {
    shells: RefCell<BTreeMap<HostId, WeakEntity<Shell>>>,
    /// Never borrowed while a shell is told to do something, as that may
    /// note a visit.
    pub navigation: RefCell<Navigation>,
}

impl Peers {
    pub fn add(&self, host: HostId, shell: &Entity<Shell>) {
        self.shells.borrow_mut().insert(host, shell.downgrade());
    }

    pub fn remove(&self, host: &HostId) {
        self.shells.borrow_mut().remove(host);
    }

    /// The shell of `host`, which isn't the one asking.
    pub fn get(&self, host: &HostId) -> Option<Entity<Shell>> {
        self.shells.borrow().get(host)?.upgrade()
    }

    /// Every shell but the one of `host`, this machine's first.
    pub fn others(&self, host: &HostId) -> Vec<(HostId, Entity<Shell>)> {
        (self.shells.borrow().iter())
            .filter(|(of, _)| *of != host)
            .filter_map(|(of, shell)| Some((of.clone(), shell.upgrade()?)))
            .collect()
    }
}

impl Shell {
    /// Every connected machine with an index, this one's first. One whose
    /// connection just dropped counts as connected.
    pub(super) fn machines(&self, cx: &App) -> Vec<Machine> {
        let registry = HostRegistry::try_global(cx);
        let of = |host: &HostId, shell: &Shell| {
            let name = match host {
                HostId::Local => None,
                HostId::Remote(_) => {
                    let registry = registry.as_ref()?.read(cx);
                    let hub = shell.hub.read(cx);
                    if !registry.entry(host)?.status(cx).is_ready() && !hub.just_dropped() {
                        return None;
                    }
                    Some(registry.host_display_name(host).to_owned().into())
                }
            };
            shell.loaded.then(|| Machine {
                host: host.clone(),
                name,
                model: Rc::clone(&shell.model),
                as_of: shell.hub.read(cx).as_of(),
            })
        };
        let own = self.host.id();
        let mut machines: Vec<Machine> = (self.peers.others(own).iter())
            .filter_map(|(host, shell)| of(host, shell.read(cx)))
            .chain(of(own, self))
            .collect();
        machines.sort_by(|a, b| a.host.cmp(&b.host));
        machines
    }
}
