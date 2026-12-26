//! Remote server setup, SSH preflight, guided headless installation, and
//! explicit server updates.
//!
//! `SetupMachine` is a pure state machine decoupled from GPUI and SSH so every
//! transition (missing installation, Cancel returning cleanly, 3-step install
//! staying open until explicit `Done`, rollback before registration, protocol
//! skew, identity mismatch, duplicate alias handling) can be tested
//! deterministically through an injectable [`ServerRunner`].
//!
//! Real SSH execution reuses [`chasm_client::ssh::build_ssh_command`],
//! [`chasm_client::ssh::fetch_status`], and
//! [`chasm_client::bridge::validate_destination`] with no shell interpolation
//! of user input.

mod machine;
mod modal;
mod progress;
mod ssh;
mod ssh_config;
mod types;
mod view;

#[cfg(test)]
mod tests;

use std::time::Duration;

use gpui::{App, KeyBinding, actions};

use crate::style;

pub use modal::ServerSetupModal;
pub use ssh::SshServerRunner;
pub use types::{
    InstallationStatus, Preflight, ServerRunner, SetupError, SetupModalEvent, SetupTarget,
    SkewKind, classify_protocol_skew, may_push_headless, server_status_label,
};

#[cfg(test)]
use machine::SetupMachine;
#[cfg(test)]
pub use types::{CheckResult, InstallReceipt, VerifiedServer, Versions, may_uninstall};
#[cfg(test)]
use types::{SetupEffect, SetupEvent, SetupPhase, StepState};

actions!(server_setup, [Dismiss, Confirm, Next, Previous]);

pub(super) const KEY_CONTEXT: &str = "ServerSetup";

/// Default SSH preflight command timeout.
pub(super) const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default SSH install/service command timeout.
pub(super) const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a service that was just started may take to answer. The installer
/// waits as long (`START_TIMEOUT` in `scripts/install-linux`).
pub(super) const SERVICE_START_TIMEOUT: Duration = Duration::from_secs(20);
/// Pause between two checks of a service that is starting.
pub(super) const SERVICE_POLL: Duration = Duration::from_millis(500);
/// Cap on captured stdout/stderr from a remote helper command.
pub(super) const MAX_CMD_OUTPUT: u64 = 256 * 1024;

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
