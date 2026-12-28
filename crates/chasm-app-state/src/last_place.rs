//! What the window showed that no chasmd keeps, as it takes in more than
//! one machine or belongs to this one: the machine in view, the page open
//! beside its chat, the automation in place of a chat and the machines
//! folded in the sidebar. Kept in [`FILE`] in the channel's data directory,
//! private to the user. Which chat a machine shows its own chasmd knows.
//!
//! [`init`] reads it, [`get`] gives it to a window that opens, and [`set`]
//! takes what a window shows now, writing a change once it settles and any
//! unwritten one when the app quits.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_model::SessionId;
use chasm_protocol::BrowserUrl;
use chasm_protocol::layout::Direction;
use gpui::{App, AppContext as _, Entity, Global, Subscription, Task};
use serde::{Deserialize, Serialize};

use crate::hosts::HostId;
use crate::workspace::{AutomationKey, RunKey, Selection};

/// The file, in the channel's data directory.
pub const FILE: &str = "place.json";

/// How long the place must stay as it is before it is written.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    /// The server in view; `None` for this machine.
    server: Option<String>,
    pub page: Option<Page>,
    /// The machines folded in the sidebar, by [`HostId`]'s text.
    folded: BTreeSet<String>,
    /// The automation in view, which no tab holds, and its run.
    automation: Option<(String, Option<String>)>,
}

/// The browser open beside a chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub session: SessionId,
    pub split: Direction,
    /// None before an address was opened.
    pub url: Option<BrowserUrl>,
}

impl Place {
    pub fn new(host: &HostId, page: Option<Page>) -> Self {
        Self {
            server: host.remote_id().map(|id| id.as_str().to_owned()),
            page,
            folded: BTreeSet::new(),
            automation: None,
        }
    }

    /// This place with `shown` in view, if that is an automation.
    pub fn showing(mut self, shown: Option<Selection>) -> Self {
        self.automation = match shown {
            Some(Selection::Automation { id, run }) => Some((id.id().0, run.map(|r| r.id().0))),
            _ => None,
        };
        self
    }

    /// The automation that was in view.
    pub fn automation(&self) -> Option<Selection> {
        let (id, run) = self.automation.as_ref()?;
        Some(Selection::Automation {
            id: AutomationKey::parse(id)?,
            run: run.as_deref().and_then(RunKey::parse),
        })
    }

    /// This place with `hosts` folded in the sidebar.
    pub fn folding(mut self, hosts: &BTreeSet<HostId>) -> Self {
        self.folded = hosts.iter().map(HostId::to_string).collect();
        self
    }

    pub fn folds(&self, host: &HostId) -> bool {
        self.folded.contains(&host.to_string())
    }

    /// Whether `host` is the machine in view.
    pub fn at(&self, host: &HostId) -> bool {
        self.server.as_deref() == host.remote_id().map(|id| id.as_str())
    }
}

struct LastPlace {
    path: PathBuf,
    latest: Place,
    /// What [`FILE`] holds.
    written: Place,
    /// Writes `latest` once it settles.
    pending: Option<Task<()>>,
    _quit: Subscription,
}

struct GlobalLastPlace(Entity<LastPlace>);

impl Global for GlobalLastPlace {}

/// Reads what was kept in `data_dir`.
pub fn init(data_dir: &Path, cx: &mut App) {
    let path = data_dir.join(FILE);
    let kept: Place = (std::fs::read(&path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let last = cx.new(|cx| LastPlace {
        path,
        latest: kept.clone(),
        written: kept,
        pending: None,
        _quit: cx.on_app_quit(|this: &mut LastPlace, _| {
            this.flush();
            async {}
        }),
    });
    cx.set_global(GlobalLastPlace(last));
}

/// What the window showed last.
pub fn get(cx: &App) -> Place {
    (cx.try_global::<GlobalLastPlace>())
        .map(|last| last.0.read(cx).latest.clone())
        .unwrap_or_default()
}

/// The window shows `place` now.
pub fn set(place: Place, cx: &mut App) {
    let Some(last) = cx.try_global::<GlobalLastPlace>().map(|g| g.0.clone()) else {
        return;
    };
    if last.read(cx).latest == place {
        return;
    }
    last.update(cx, |last, cx| {
        last.latest = place;
        last.pending = Some(cx.spawn(async move |last, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = last.update(cx, |last, _| last.flush());
        }));
    });
}

/// Writes what isn't written yet now.
pub fn flush(cx: &mut App) {
    if let Some(last) = cx.try_global::<GlobalLastPlace>().map(|g| g.0.clone()) {
        last.update(cx, |last, _| last.flush());
    }
}

impl LastPlace {
    fn flush(&mut self) {
        self.pending = None;
        if self.written == self.latest {
            return;
        }
        let (Some(dir), Ok(bytes)) = (self.path.parent(), serde_json::to_vec(&self.latest)) else {
            return;
        };
        match chasm_run::session_dir::write_atomic(dir, FILE, &bytes) {
            Ok(()) => self.written = self.latest.clone(),
            Err(err) => eprintln!("chasm-app: save {}: {err}", self.path.display()),
        }
    }
}
