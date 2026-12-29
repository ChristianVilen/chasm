//! The chat: a session's transcript, its composer and what an agent asks
//! for, with the pickers and menus it shares with the views around it. It
//! knows nothing of the shell that holds it. What only the app can do, the
//! app installs: [`chat::AnswerStore`], [`chat::banner_offer::BannerOffer`]
//! and [`chat::device_call::DeviceMoments`].

use chasm_app_base::{
    control, desktop, display_blob, fmt, folder_dialog, icons, image_clipboard, image_stage,
    link_policy, links, paths, prefix, sheet, side_line, svg_draw, times, titlebar, tooltip, ui,
    window,
};
#[cfg(any(test, feature = "test-support"))]
use chasm_app_state::fixtures;
use chasm_app_state::{
    actions, attachments, file_actions, file_search, files, found_message, harness, hosts,
    mentions, open_in, prefill, remote_files, remote_launch, remote_ports, server_files, sidebar,
    subagents, sync, workspace,
};

pub mod automation_acts;
pub mod branches;
pub mod chat;
pub mod commit_menu;
pub mod file_menu;
pub mod pickers;
pub mod status_bar;

mod keymap {
    pub use chasm_app_base::keymap::*;
}

mod style {
    pub use chasm_app_base::style::*;

    pub use crate::chat::prose::{chat_markup, prompt_markup, table_tools, thought_markup};
}
