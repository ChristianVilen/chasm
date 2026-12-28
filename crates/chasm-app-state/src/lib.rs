//! What the app knows, apart from what draws it: the machines and their
//! chasmds, the topics synced from them, drafts and other actions on their
//! way there, what the workspace shows, and the files and attachments of its
//! sessions.

use chasm_app_base::{desktop, fmt, icons, keymap, link_policy, paths, style, times, tooltip};

pub mod actions;
pub mod attachments;
pub mod closing;
pub mod file_actions;
pub mod file_search;
pub mod files;
#[cfg(any(test, feature = "test-support"))]
pub mod fixtures;
pub mod found_message;
pub mod harness;
pub mod hosts;
pub mod last_place;
pub mod mentions;
pub mod open_in;
pub mod prefill;
pub mod remote_files;
pub mod remote_launch;
pub mod remote_ports;
pub mod resources;
pub mod server_files;
pub mod servers;
pub mod sidebar;
pub mod subagents;
pub mod sync;
pub mod transfer;
pub mod workspace;
