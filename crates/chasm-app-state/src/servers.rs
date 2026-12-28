//! Setting up, checking and updating a server over SSH.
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

pub mod machine;
pub mod ssh;
pub mod ssh_config;
pub mod types;

#[cfg(test)]
mod tests;

pub use ssh::SshServerRunner;
pub use types::{
    CheckResult, InstallReceipt, InstallationStatus, Preflight, ServerRunner, SetupError,
    SetupModalEvent, SetupTarget, SkewKind, VerifiedServer, Versions, classify_protocol_skew,
    may_push_headless, may_uninstall, server_status_label,
};
