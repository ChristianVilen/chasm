//! The changes panel: a worktree's changed files as a tree, their diff,
//! comments on its lines, and the pull request's review threads. It knows
//! nothing of the shell that holds it. What only the app can do, the app
//! installs: [`changes::CommentStore`].

#[cfg(test)]
use chasm_app_base::svg_draw;
use chasm_app_base::{
    control, desktop, display_blob, fmt, icons, image_stage, keymap, paths, prefix, sheet, times,
    tooltip,
};
use chasm_app_chat::{chat, commit_menu, file_menu};
#[cfg(test)]
use chasm_app_state::fixtures;
use chasm_app_state::{
    actions, file_actions, harness, hosts, open_in, server_files, sidebar, sync, transfer,
};

pub mod changes;
pub mod review_failure;

mod style {
    pub use chasm_app_base::style::*;
    pub use chasm_app_chat::chat::prose::{chat_markup, review_markup, table_tools};
}
