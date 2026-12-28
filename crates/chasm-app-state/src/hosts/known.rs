//! The machines the app knows, as commands are told of them.

use std::sync::LazyLock;

use chasm_protocol::{Machine, ProjectRow, Row};
use gpui::Context;

use super::{HostEntry, HostId, HostRegistry, HostStatus};
use crate::servers::SkewKind;

impl HostRegistry {
    /// Why `host` can't be asked now, as what follows its name.
    pub fn away(&self, host: &HostId, cx: &gpui::App) -> Option<String> {
        away(self.entry(host)?, cx)
    }

    /// How many automations `host` has that aren't paused, as last known.
    pub fn running_automations(&self, host: &HostId, cx: &gpui::App) -> usize {
        let index = self.entry(host).and_then(|e| e.hub().read(cx).index());
        (index.into_iter().flat_map(|rows| rows.values()))
            .filter(|row| matches!(row, Row::Automation(a) if a.paused.is_none()))
            .count()
    }

    /// Every machine as the one `asker` is told of it.
    pub(super) fn machines(&self, asker: &HostId, cx: &Context<Self>) -> Vec<Machine> {
        (self.host_ids().into_iter())
            .filter_map(|host| {
                let entry = self.entry(&host)?;
                let away = away(entry, cx);
                // Of one that is away, as it was last.
                let index = entry.hub().read(cx).index();
                let now = index.filter(|_| away.is_none());
                let rows = || index.into_iter().flat_map(|rows| rows.values());
                let mut projects: Vec<_> = rows()
                    .filter_map(|row| match row {
                        Row::Project(p) => Some(ProjectRow {
                            images: Vec::new(),
                            former: Vec::new(),
                            ..p.clone()
                        }),
                        _ => None,
                    })
                    .collect();
                projects.sort_by(|a, b| a.id.0.cmp(&b.id.0));
                let mut automations: Vec<_> = rows()
                    .filter_map(|row| match row {
                        Row::Automation(a) => Some((**a).clone()),
                        _ => None,
                    })
                    .collect();
                automations.sort_by(|a, b| a.id.cmp(&b.id));
                let (name, also) = names(entry);
                Some(Machine {
                    // By its ID in this app nothing is found.
                    id: store_of(entry, cx).map_or_else(|| host.to_string(), str::to_owned),
                    name,
                    also,
                    here: host == *asker,
                    known_ms: (entry.known_until()).filter(|_| away.is_some() && index.is_some()),
                    away,
                    projects,
                    automations,
                    asking: (now.map(|rows| chasm_protocol::asking(rows.values())))
                        .unwrap_or_default(),
                    limited: (now.map(|rows| chasm_protocol::limited(rows.values())))
                        .unwrap_or_default(),
                })
            })
            .collect()
    }
}

/// The store ID of `entry`'s chasmd, once the app was connected to it.
pub(super) fn store_of<'a>(entry: &'a HostEntry, cx: &'a gpui::App) -> Option<&'a str> {
    let store = match &entry.record {
        Some(record) => Some(record.store_id.as_str()),
        None => entry.hub().read(cx).state().store_id(),
    };
    store.filter(|store| !store.is_empty())
}

/// Why `entry`'s machine can't be asked now, as what follows its name.
pub(super) fn away(entry: &HostEntry, cx: &gpui::App) -> Option<String> {
    if entry.hub().read(cx).state().connected() {
        return None;
    }
    Some(match entry.status(cx) {
        HostStatus::Incompatible(_) => match entry.remote_update() {
            update if update.is_updating() => "is being updated".into(),
            update if update.skew() == Some(SkewKind::DesktopOlder) => {
                "runs a newer Chasm than the app, which has to be updated first".into()
            }
            _ => {
                "runs a Chasm too old for the app's automations and has to be updated first".into()
            }
        },
        _ => "isn't connected".into(),
    })
}

/// What this machine is called to others: "This Mac" would be another
/// machine to a chat on a server.
static OWN_NAME: LazyLock<Option<String>> = LazyLock::new(|| {
    chasm_core::remote::hostname().map(|name| name.trim_end_matches(".local").to_owned())
});

/// What the machine is called in commands, and what else it goes by.
pub(super) fn names(entry: &HostEntry) -> (String, Vec<String>) {
    let shown = entry.display_name().to_owned();
    match entry.record() {
        None => {
            let full = chasm_core::remote::hostname();
            let mut also: Vec<_> = full.into_iter().chain([shown.clone()]).collect();
            if cfg!(target_os = "macos") {
                also.push("Mac".into());
            }
            (OWN_NAME.clone().unwrap_or(shown), also)
        }
        Some(record) => {
            let address = &record.destination;
            let host_part = address.rsplit('@').next().unwrap_or(address);
            let also = vec![host_part.to_owned(), address.clone()];
            (shown, also)
        }
    }
}
