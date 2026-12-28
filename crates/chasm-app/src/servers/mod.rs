//! Remote server setup, SSH preflight, guided headless installation, and
//! explicit server updates.

mod modal;
mod progress;
mod view;

#[cfg(test)]
mod modal_tests;

use gpui::{App, KeyBinding, actions};

use crate::style;

pub use chasm_app_state::servers::*;
pub use modal::ServerSetupModal;

actions!(server_setup, [Dismiss, Confirm, Next, Previous]);

pub(super) const KEY_CONTEXT: &str = "ServerSetup";

pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new("enter", Confirm, ctx),
            KeyBinding::new("down", Next, ctx),
            KeyBinding::new("ctrl-n", Next, ctx),
            KeyBinding::new("up", Previous, ctx),
            KeyBinding::new("ctrl-p", Previous, ctx),
        ]);
    }
}

pub(super) fn field_style() -> chasm_editor::EditorStyle {
    chasm_editor::EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..chasm_ui::find_bar::query_style()
    }
}
