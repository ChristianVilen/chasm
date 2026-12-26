//! Uninstalling Chasm from a server while forgetting it.
//!
//! The server is forgotten only once Chasm is gone from it. A failure
//! leaves it registered and is kept on its entry, so that Settings shows
//! it whenever it is opened.

use gpui::{AppContext as _, Context};

use super::{HostRegistry, ServerId};
use crate::servers::{SetupError, SetupTarget};

/// Where uninstalling Chasm from a server is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Uninstall {
    #[default]
    Idle,
    Running,
    /// It failed, for this reason.
    Failed(String),
}

impl Uninstall {
    pub fn is_running(&self) -> bool {
        *self == Self::Running
    }
}

impl HostRegistry {
    /// Whether Chasm can be uninstalled from `id`'s server from here: only
    /// an install of this app's own channel, and never a desktop one.
    pub fn can_uninstall(&self, id: &ServerId) -> bool {
        self.server_runner.is_some()
            && self.remotes.get(id).is_some_and(|entry| {
                entry.channel == self.local.channel && !entry.remote_update.is_desktop()
            })
    }

    /// Uninstalls Chasm from `id`'s server, ending its agents, and then
    /// forgets the server, with its unresolved launches.
    pub fn uninstall_remote(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let can = self.can_uninstall(id);
        let Some(runner) = self.server_runner.clone().filter(|_| can) else {
            return Err("Chasm can't be uninstalled from this server from here.".to_owned());
        };
        let entry = self.remotes.get_mut(id).expect("can_uninstall found it");
        let record = entry.record.clone().expect("a server has a record");
        if entry.uninstall.is_running() {
            return Ok(());
        }
        if entry.remote_update.is_busy() {
            return Err(format!(
                "{} is being updated. Try again when that ends.",
                record.display_name
            ));
        }
        entry.uninstall = Uninstall::Running;
        let mut target = SetupTarget::new(record.destination, record.channel);
        target.remote_bin = record.remote_bin;
        let store_id = record.store_id;
        let paired = store_id.clone();
        let work = cx.background_spawn(async move { runner.uninstall(&target, &store_id) });
        let server = id.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.finish_uninstall(&server, &paired, result, cx)
            })
            .ok();
        })
        .detach();
        self.notify_update(id, cx);
        Ok(())
    }

    fn finish_uninstall(
        &mut self,
        id: &ServerId,
        store_id: &str,
        result: Result<(), SetupError>,
        cx: &mut Context<Self>,
    ) {
        // Paired with another store meanwhile, it isn't the server that
        // was uninstalled.
        if let Some(entry) = self.remotes.get_mut(id)
            && (entry.record.as_ref()).is_some_and(|record| record.store_id != store_id)
        {
            entry.uninstall = Uninstall::Idle;
            return self.notify_update(id, cx);
        }
        let failed = match result {
            Ok(()) => match self.remove_remote_force(id, cx) {
                Ok(_) => return,
                Err(err) => {
                    format!("Chasm was uninstalled, but the server wasn't forgotten: {err}")
                }
            },
            Err(err) => format!("Couldn't uninstall Chasm. {}", err.detail()),
        };
        if let Some(entry) = self.remotes.get_mut(id) {
            entry.uninstall = Uninstall::Failed(failed);
        }
        self.notify_update(id, cx);
    }
}
