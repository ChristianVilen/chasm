//! chasm's config file (`chasm_config`) as chasmd holds it: read at startup,
//! read again whenever it changes, and published on the `Workspace` topic
//! for the app.
//!
//! A change applies to what starts afterwards: terminals and hooks already
//! running keep what they started with, and pruning takes a new interval
//! after its current wait. A file that can't be read as a whole leaves the
//! last config read in force (the defaults, if it never could be), and its
//! problems are published either way.
//!
//! The watcher looks at the file's metadata every [`POLL`], so a save by
//! rename, a symlink pointed elsewhere and a file created later are all
//! seen, and reads it once it has stopped changing for [`SETTLE`].

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, SystemTime};

use chasm_config::{Config, Diagnostic, Parsed};
use chasm_protocol::AppConfig;

use crate::Shared;
use crate::publish::global::GlobalMsg;

/// How often the file's metadata is looked at.
const POLL: Duration = Duration::from_millis(250);
/// How long the metadata must stay the same before the file is read, so a
/// save in several writes is read once.
const SETTLE: Duration = Duration::from_millis(50);

/// The config in force and the file's problems as last read.
pub struct Settings {
    /// `None` without a `HOME`: there is no file, only defaults.
    path: Option<PathBuf>,
    home: PathBuf,
    channel: String,
    current: Mutex<Current>,
}

#[derive(Clone, PartialEq)]
struct Current {
    config: Arc<Config>,
    diagnostics: Vec<Diagnostic>,
}

impl Settings {
    /// Reads the file `chasm_config::path_from_process` names, for
    /// `channel`.
    pub fn load(channel: &str) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let settings = Self {
            path: chasm_config::path_from_process(),
            home: home.unwrap_or_default(),
            channel: channel.to_owned(),
            current: Mutex::new(Current {
                config: Arc::new(Config::default()),
                diagnostics: Vec::new(),
            }),
        };
        settings.reload();
        settings
    }

    /// The config in force.
    pub fn config(&self) -> Arc<Config> {
        self.current.lock().unwrap().config.clone()
    }

    /// What the app is published.
    pub fn app(&self) -> AppConfig {
        let current = self.current.lock().unwrap();
        AppConfig {
            path: self
                .path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            editor: current.config.editor.clone(),
            text_size: current.config.ui.text_size,
            cursor_blink: current.config.terminal.cursor_blink,
            terminal_font: current.config.terminal.font.clone(),
            interaction: Box::new(chasm_protocol::Interaction {
                keys: current.config.keys.clone(),
                popups: current.config.popups.clone(),
                popup_sizes: current.config.popup_sizes.clone(),
            }),
            idle_stop_secs: current.config.agents.idle_stop.map(|d| d.as_secs()),
            outside_processes: current.config.sidebar.outside_processes,
            diagnostics: current.diagnostics.clone(),
        }
    }

    /// Reads the file again. Returns whether the config in force or the
    /// problems changed.
    pub fn reload(&self) -> bool {
        let parsed = match &self.path {
            Some(path) => chasm_config::load(path, &self.channel, &self.home),
            None => Parsed::defaults(),
        };
        let file = self.path.as_deref().map_or("config", file_name);
        for diagnostic in &parsed.diagnostics {
            eprintln!("chasmd: {}", diagnostic.render(file));
        }
        let mut current = self.current.lock().unwrap();
        let next = Current {
            config: parsed
                .config
                .map_or_else(|| current.config.clone(), Arc::new),
            diagnostics: parsed.diagnostics,
        };
        if next == *current {
            return false;
        }
        *current = next;
        true
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.yaml")
}

/// What tells one state of the file from another without reading it.
#[derive(Clone, PartialEq)]
struct Stamp(Option<(u64, u64, u64, Option<SystemTime>)>);

impl Stamp {
    fn of(path: &Path) -> Self {
        Self(
            fs::metadata(path)
                .ok()
                .map(|m| (m.dev(), m.ino(), m.len(), m.modified().ok())),
        )
    }
}

/// Watches the file while chasmd runs, publishing the `Workspace` topic
/// again when what it holds changes.
pub(crate) fn watch(shared: Weak<Shared>) {
    let Some(path) = shared.upgrade().and_then(|s| s.settings.path.clone()) else {
        return;
    };
    let _ = thread::Builder::new()
        .name("chasmd-config".into())
        .spawn(move || {
            let mut seen = Stamp::of(&path);
            loop {
                thread::sleep(POLL);
                let mut now = Stamp::of(&path);
                if now == seen {
                    if shared.strong_count() == 0 {
                        return;
                    }
                    continue;
                }
                loop {
                    thread::sleep(SETTLE);
                    let settled = Stamp::of(&path);
                    if settled == now {
                        break;
                    }
                    now = settled;
                }
                seen = now;
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if shared.settings.reload() {
                    shared.publish(GlobalMsg::Workspace);
                }
            }
        });
}
