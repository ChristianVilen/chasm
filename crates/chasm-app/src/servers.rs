//! Remote server setup, SSH preflight, guided headless installation, explicit
//! server updates, and manual-provider error formatting.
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

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chasm_client::bridge::{BridgeStatus, DaemonState, validate_destination, validate_store_id};
use chasm_client::ssh::{
    HostIdentity, SshConfig, SshError, SshOptions, SshTransport, build_ssh_command, fetch_status,
};
use chasm_editor::{Editor, EditorEvent};
use chasm_model::Harness;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    SharedString, Subscription, Task, Window, actions, div, prelude::*,
};

use crate::dev_control::maybe_target;
use crate::hosts::{HostChange, HostRegistry, ServerId, ServerRecord};
use crate::icons::{Icon, icon};
use crate::sheet::{
    Look, button, button_off, checking, inline_error, kbd, note, sentence_case, sheet,
};
use crate::style::{self, Typed as _};

actions!(server_setup, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "ServerSetup";

pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new("enter", Confirm, ctx),
        ]);
    }
}

fn field_style() -> chasm_editor::EditorStyle {
    chasm_editor::EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..chasm_ui::find_bar::query_style()
    }
}

/// Default SSH preflight command timeout.
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(20);
/// Default SSH install/service command timeout.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Cap on captured stdout/stderr from a remote helper command.
const MAX_CMD_OUTPUT: u64 = 256 << 10;

/// Events emitted by [`ServerSetupModal`] to its host (`SettingsPage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupModalEvent {
    /// Dismissed without completing a fresh install (or cancelled).
    Closed,
    /// User clicked **Done** after installation or update, or connected to a
    /// compatible server. Caller switches sidebar/focus to this server.
    Completed(ServerId),
}

/// Target server parameters for preflight and guided setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupTarget {
    pub destination: String,
    pub channel: String,
    pub remote_bin: Option<String>,
}

impl SetupTarget {
    pub fn new(destination: impl Into<String>, channel: impl Into<String>) -> Self {
        Self {
            destination: destination.into(),
            channel: channel.into(),
            remote_bin: None,
        }
    }

    pub fn host_label(&self) -> &str {
        host_label(&self.destination)
    }

    pub fn account_hint(&self) -> &str {
        self.destination
            .split_once('@')
            .map_or("remote user", |(user, _)| user)
    }

    pub fn ssh_config(&self, remote_bin: Option<&str>) -> SshConfig {
        let mut opts = SshOptions::new(self.destination.clone());
        if let Some(bin) = remote_bin {
            opts.remote_bin = bin.to_owned();
        }
        SshConfig::new(SshTransport::Ssh(opts), self.channel.clone())
    }
}

/// Short display host label derived from an SSH destination (`dev@build` -> `build`).
pub fn host_label(destination: &str) -> &str {
    destination
        .trim()
        .rsplit_once('@')
        .map_or(destination.trim(), |(_, host)| host)
}

/// Result of a single silent preflight check on the remote machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckResult {
    Ok,
    Failed { detail: String },
    Unknown { detail: String },
}

/// Whether the remote Chasm installation is absent, healthy, stopped, or skewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallationStatus {
    /// Positive confirmation that no Chasm binary/service exists on the server.
    Missing,
    /// Compatible daemon running and speaking the desktop's protocol.
    Compatible(Box<BridgeStatus>),
    /// Chasm is installed but the daemon protocol does not match desktop.
    ProtocolMismatch(Box<BridgeStatus>),
    /// Chasm is installed but the daemon is stopped.
    Stopped(Box<BridgeStatus>),
    /// An existing installation could not be classified cleanly; never overwrite it.
    Broken { detail: String },
}

/// Snapshot of silent SSH preflight checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preflight {
    pub destination: String,
    pub channel: String,
    pub account: String,
    pub platform: Option<String>,
    pub remote_bin: Option<String>,
    pub installation: InstallationStatus,
    pub systemd_user: CheckResult,
    pub linger: CheckResult,
    pub git: CheckResult,
}

impl Preflight {
    /// Returns the first blocking preflight issue with a concrete impact
    /// message, if any.
    pub fn blocking_issue(&self) -> Option<String> {
        let host = host_label(&self.destination);
        if let Some(platform) = &self.platform
            && !platform.starts_with("linux-")
        {
            return Some(format!(
                "Guided setup supports Linux hosts; {host} reports {platform}."
            ));
        }
        if let CheckResult::Failed { detail } = &self.systemd_user {
            return Some(format!(
                "Agents would stop when you disconnect because systemd user services aren't available on {host} ({detail})."
            ));
        }
        if let CheckResult::Failed { .. } = &self.linger {
            return Some(format!(
                "Agents would stop when you disconnect. Set up background execution on {host} (loginctl enable-linger {}).",
                self.account
            ));
        }
        if let CheckResult::Failed { .. } = &self.git {
            return Some(format!(
                "Git isn't installed on {host}. Install git on {host}, then retry."
            ));
        }
        None
    }
}

/// Direction of daemon protocol mismatch between desktop and server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkewKind {
    /// Server daemon protocol is older than the desktop client expects.
    ServerOlder,
    /// Desktop client protocol is older than the server daemon expects.
    DesktopOlder,
    /// Protocol ranges don't overlap and ordering cannot be determined.
    Incompatible,
}

/// Compares the **desktop** `chasm_protocol::PROTOCOL` against the server's
/// advertised protocol range in [`BridgeStatus`].
///
/// Note: `BridgeStatus.compatible` only compares the *remote CLI* with the
/// remote daemon, so desktop compatibility must always be checked here.
pub fn classify_protocol_skew(status: &BridgeStatus) -> Option<SkewKind> {
    let desktop = chasm_protocol::PROTOCOL;
    if let (Some(min), Some(max)) = (status.protocol_min, status.protocol_max) {
        if desktop >= min && desktop <= max {
            return None;
        }
        return if desktop > max {
            Some(SkewKind::ServerOlder)
        } else {
            Some(SkewKind::DesktopOlder)
        };
    }
    if let Some(daemon) = status.daemon_protocol {
        if desktop == daemon {
            return None;
        }
        return if desktop > daemon {
            Some(SkewKind::ServerOlder)
        } else {
            Some(SkewKind::DesktopOlder)
        };
    }
    if status.daemon_state == DaemonState::ProtocolMismatch {
        return Some(SkewKind::Incompatible);
    }
    None
}

/// Paths and unit metadata displayed under **Installation details**.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallationDetails {
    pub account: String,
    pub install_dir: String,
    pub bin_link: String,
    pub unit_path: String,
    pub service_unit: String,
}

impl InstallationDetails {
    pub fn for_target(account: &str, channel: &str) -> Self {
        let dir_name = if channel == "stable" {
            "chasm".to_owned()
        } else {
            format!("chasm-{channel}")
        };
        let unit_name = if channel == "stable" {
            "chasmd.service".to_owned()
        } else {
            format!("chasmd-{channel}.service")
        };
        let install_dir = format!("~/.local/lib/{dir_name}/");
        let bin_link = format!("~/.local/bin/{dir_name}");
        let unit_path = format!("~/.config/systemd/user/{unit_name}");
        let service_unit = format!(
            "[Unit]\nDescription=Chasm daemon ({channel})\n\n[Service]\nType=simple\nWorkingDirectory=%h\nExecStart=%h/.local/lib/{dir_name}/chasmd\nEnvironment=CHASM_CHANNEL={channel}\nKillMode=process\nRestart=on-failure\nRestartSec=2\n\n[Install]\nWantedBy=default.target"
        );
        Self {
            account: account.to_owned(),
            install_dir,
            bin_link,
            unit_path,
            service_unit,
        }
    }

    pub fn manual_command(channel: &str) -> String {
        let env = if channel == "stable" {
            "CHASM_HEADLESS=1".to_owned()
        } else {
            format!("CHASM_HEADLESS=1 CHASM_CHANNEL={channel}")
        };
        format!(
            "curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | {env} bash && sudo loginctl enable-linger \"$USER\""
        )
    }
}

/// Verified server identity returned after preflight or step 3 of install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedServer {
    pub destination: String,
    pub channel: String,
    pub store_id: String,
    pub remote_bin: Option<String>,
    pub display_name: String,
    pub hostname: Option<String>,
}

/// Opaque receipt returned by step 1 (`copy_binaries`) and passed to steps
/// 2, 3, and rollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallReceipt {
    pub target: SetupTarget,
    pub staging_dir: String,
    pub is_update: bool,
    pub installer_path: String,
}

/// Errors produced by [`ServerRunner`] steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupError {
    pub message: String,
    pub retryable: bool,
}

impl SetupError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }

    pub fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }
}

/// Injectable backend for SSH preflight, guided install, update, and rollback.
pub trait ServerRunner: Send + Sync + 'static {
    fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError>;
    fn copy_binaries(
        &self,
        target: &SetupTarget,
        is_update: bool,
    ) -> Result<InstallReceipt, SetupError>;
    fn start_service(&self, receipt: &InstallReceipt) -> Result<(), SetupError>;
    fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError>;
    fn rollback(&self, receipt: &InstallReceipt) -> Result<(), String>;
    fn cleanup_staging(&self, _receipt: &InstallReceipt) {}
}

/// Status of one of the three guided install/update steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Passed { detail: Option<String> },
    Failed { message: String },
}

/// One row in the 3-step guided install/update progress list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallStep {
    pub title: &'static str,
    pub state: StepState,
}

impl InstallStep {
    pub fn initial_three() -> [Self; 3] {
        [
            Self {
                title: "Copy headless binaries over SSH",
                state: StepState::Pending,
            },
            Self {
                title: "Start background service",
                state: StepState::Pending,
            },
            Self {
                title: "Check service outlives last login",
                state: StepState::Pending,
            },
        ]
    }
}

/// Whether the 3-step progress screen is installing fresh or updating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMode {
    FreshInstall,
    Update,
}

/// Pure UI/workflow phase of server setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupPhase {
    Destination {
        destination: String,
        error: Option<String>,
    },
    Checking {
        target: SetupTarget,
    },
    PreflightBlocked {
        target: SetupTarget,
        issue: String,
        retryable: bool,
        manual_open: bool,
    },
    ProtocolSkew {
        target: SetupTarget,
        status: Box<BridgeStatus>,
        kind: SkewKind,
        existing_id: Option<ServerId>,
    },
    IdentityMismatch {
        target: SetupTarget,
        existing_id: ServerId,
        display_name: String,
        expected_store_id: String,
        actual_store_id: String,
        remote_bin: Option<String>,
        pending_launches: usize,
    },
    ConfirmInstall {
        target: SetupTarget,
        details: InstallationDetails,
        details_open: bool,
        manual_open: bool,
    },
    Installing {
        target: SetupTarget,
        mode: InstallMode,
        details: Box<InstallationDetails>,
        steps: Box<[InstallStep; 3]>,
        receipt: Option<InstallReceipt>,
        verified: Option<Box<VerifiedServer>>,
        /// Set only after all 3 steps pass AND `HostRegistry` persists the server.
        registered_id: Option<ServerId>,
        error: Option<String>,
        rolling_back: bool,
        rolled_back: bool,
        rollback_error: Option<String>,
    },
}

impl SetupPhase {
    pub fn heading(&self) -> String {
        match self {
            Self::Destination { .. } | Self::Checking { .. } => "Add server".to_owned(),
            Self::PreflightBlocked { target, .. } => {
                format!("Can't connect to {}", target.host_label())
            }
            Self::ProtocolSkew { target, kind, .. } => match kind {
                SkewKind::ServerOlder => format!("Update {}?", target.host_label()),
                SkewKind::DesktopOlder => "Update Chasm on this machine".to_owned(),
                SkewKind::Incompatible => {
                    format!("{} is incompatible", target.host_label())
                }
            },
            Self::IdentityMismatch { display_name, .. } => {
                format!("{display_name}'s identity changed")
            }
            Self::ConfirmInstall { target, .. } => {
                format!("Install Chasm on {}?", target.host_label())
            }
            Self::Installing {
                target,
                mode,
                registered_id,
                error,
                ..
            } => {
                let host = target.host_label();
                if registered_id.is_some() {
                    match mode {
                        InstallMode::FreshInstall => format!("Chasm installed on {host}"),
                        InstallMode::Update => format!("Chasm updated on {host}"),
                    }
                } else if error.is_some() {
                    match mode {
                        InstallMode::FreshInstall => format!("Couldn't install Chasm on {host}"),
                        InstallMode::Update => format!("Couldn't update Chasm on {host}"),
                    }
                } else {
                    match mode {
                        InstallMode::FreshInstall => format!("Installing Chasm on {host}"),
                        InstallMode::Update => format!("Updating Chasm on {host}"),
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub fn is_installed(&self) -> bool {
        matches!(
            self,
            Self::Installing {
                registered_id: Some(_),
                ..
            }
        )
    }

    pub fn can_dismiss_with_escape(&self) -> bool {
        match self {
            // Once all 3 checks pass and the server is registered, ONLY the
            // explicit Done button closes the modal and switches to the server.
            Self::Installing {
                registered_id: Some(_),
                ..
            } => false,
            Self::Installing {
                rolling_back: true, ..
            } => false,
            Self::Installing { error: None, .. } => false,
            _ => true,
        }
    }
}

/// Inputs driving [`SetupMachine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupEvent {
    Connect {
        destination: String,
    },
    PreflightDone(Result<Preflight, SetupError>),
    /// Existing registration matched destination with a different `store_id`.
    IdentityMismatchDetected {
        existing_id: ServerId,
        display_name: String,
        expected_store_id: String,
        actual_store_id: String,
        remote_bin: Option<String>,
        pending_launches: usize,
    },
    ConfirmRePair,
    ConfirmAbandonAndRePair,
    ToggleDetails,
    ToggleManual,
    StartInstall,
    StartUpdate,
    Step1Done(Result<InstallReceipt, SetupError>),
    Step2Done(Result<(), SetupError>),
    Step3Done(Result<VerifiedServer, SetupError>),
    Registered(Result<ServerId, String>),
    RollbackFinished(Result<(), String>),
    Cancel,
    Retry,
    Done,
}

/// Side effects requested by [`SetupMachine::transition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupEffect {
    RunPreflight(SetupTarget),
    RegisterExisting(VerifiedServer),
    RePairExisting {
        id: ServerId,
        store_id: String,
        remote_bin: Option<String>,
        abandon_pending_launches: bool,
    },
    RunCopyBinaries {
        target: SetupTarget,
        is_update: bool,
    },
    RunStartService(InstallReceipt),
    RunVerifyService(InstallReceipt),
    RegisterInstalled(VerifiedServer),
    CleanupStaging(InstallReceipt),
    Rollback(InstallReceipt),
    Close,
    CompleteAndSwitch(ServerId),
}

/// Pure state machine for the Add Server / Install / Update workflow.
#[derive(Clone, Debug)]
pub struct SetupMachine {
    pub channel: String,
    pub phase: SetupPhase,
}

impl SetupMachine {
    pub fn new(channel: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            phase: SetupPhase::Destination {
                destination: String::new(),
                error: None,
            },
        }
    }

    pub fn transition(&mut self, event: SetupEvent) -> Vec<SetupEffect> {
        match event {
            SetupEvent::Connect { destination } => {
                let dest = destination.trim().to_owned();
                if let Err(err) = validate_destination(&dest) {
                    self.phase = SetupPhase::Destination {
                        destination: dest,
                        error: Some(err),
                    };
                    return Vec::new();
                }
                let target = SetupTarget::new(dest, self.channel.clone());
                self.phase = SetupPhase::Checking {
                    target: target.clone(),
                };
                vec![SetupEffect::RunPreflight(target)]
            }
            SetupEvent::PreflightDone(result) => {
                let SetupPhase::Checking { target } = self.phase.clone() else {
                    return Vec::new();
                };
                match result {
                    Err(err) => {
                        self.phase = SetupPhase::PreflightBlocked {
                            target,
                            issue: err.message,
                            retryable: err.retryable,
                            manual_open: false,
                        };
                        Vec::new()
                    }
                    Ok(pf) => self.handle_preflight(target, pf),
                }
            }
            SetupEvent::IdentityMismatchDetected {
                existing_id,
                display_name,
                expected_store_id,
                actual_store_id,
                remote_bin,
                pending_launches,
            } => {
                let target = match &self.phase {
                    SetupPhase::Checking { target } => target.clone(),
                    _ => return Vec::new(),
                };
                self.phase = SetupPhase::IdentityMismatch {
                    target,
                    existing_id,
                    display_name,
                    expected_store_id,
                    actual_store_id,
                    remote_bin,
                    pending_launches,
                };
                Vec::new()
            }
            SetupEvent::ConfirmRePair => {
                let SetupPhase::IdentityMismatch {
                    existing_id,
                    actual_store_id,
                    remote_bin,
                    ..
                } = self.phase.clone()
                else {
                    return Vec::new();
                };
                vec![SetupEffect::RePairExisting {
                    id: existing_id,
                    store_id: actual_store_id,
                    remote_bin,
                    abandon_pending_launches: false,
                }]
            }
            SetupEvent::ConfirmAbandonAndRePair => {
                let SetupPhase::IdentityMismatch {
                    existing_id,
                    actual_store_id,
                    remote_bin,
                    ..
                } = self.phase.clone()
                else {
                    return Vec::new();
                };
                vec![SetupEffect::RePairExisting {
                    id: existing_id,
                    store_id: actual_store_id,
                    remote_bin,
                    abandon_pending_launches: true,
                }]
            }
            SetupEvent::ToggleDetails => {
                if let SetupPhase::ConfirmInstall { details_open, .. } = &mut self.phase {
                    *details_open = !*details_open;
                }
                Vec::new()
            }
            SetupEvent::ToggleManual => {
                match &mut self.phase {
                    SetupPhase::ConfirmInstall { manual_open, .. }
                    | SetupPhase::PreflightBlocked { manual_open, .. } => {
                        *manual_open = !*manual_open;
                    }
                    _ => {}
                }
                Vec::new()
            }
            SetupEvent::StartInstall => {
                let SetupPhase::ConfirmInstall {
                    target, details, ..
                } = self.phase.clone()
                else {
                    return Vec::new();
                };
                let mut steps = InstallStep::initial_three();
                steps[0].state = StepState::Running;
                self.phase = SetupPhase::Installing {
                    target: target.clone(),
                    mode: InstallMode::FreshInstall,
                    details: Box::new(details),
                    steps: Box::new(steps),
                    receipt: None,
                    verified: None,
                    registered_id: None,
                    error: None,
                    rolling_back: false,
                    rolled_back: false,
                    rollback_error: None,
                };
                vec![SetupEffect::RunCopyBinaries {
                    target,
                    is_update: false,
                }]
            }
            SetupEvent::StartUpdate => {
                let SetupPhase::ProtocolSkew {
                    target,
                    kind: SkewKind::ServerOlder,
                    ..
                } = self.phase.clone()
                else {
                    return Vec::new();
                };
                let details =
                    InstallationDetails::for_target(target.account_hint(), &target.channel);
                let mut steps = InstallStep::initial_three();
                steps[0].state = StepState::Running;
                self.phase = SetupPhase::Installing {
                    target: target.clone(),
                    mode: InstallMode::Update,
                    details: Box::new(details),
                    steps: Box::new(steps),
                    receipt: None,
                    verified: None,
                    registered_id: None,
                    error: None,
                    rolling_back: false,
                    rolled_back: false,
                    rollback_error: None,
                };
                vec![SetupEffect::RunCopyBinaries {
                    target,
                    is_update: true,
                }]
            }
            SetupEvent::Step1Done(res) => {
                let SetupPhase::Installing {
                    steps,
                    receipt,
                    error,
                    ..
                } = &mut self.phase
                else {
                    return Vec::new();
                };
                match res {
                    Ok(rec) => {
                        steps[0].state = StepState::Passed { detail: None };
                        steps[1].state = StepState::Running;
                        *receipt = Some(rec.clone());
                        vec![SetupEffect::RunStartService(rec)]
                    }
                    Err(err) => {
                        steps[0].state = StepState::Failed {
                            message: err.message.clone(),
                        };
                        *error = Some(err.message);
                        Vec::new()
                    }
                }
            }
            SetupEvent::Step2Done(res) => {
                let SetupPhase::Installing {
                    steps,
                    receipt,
                    error,
                    rolling_back,
                    ..
                } = &mut self.phase
                else {
                    return Vec::new();
                };
                let Some(rec) = receipt.clone() else {
                    return Vec::new();
                };
                match res {
                    Ok(()) => {
                        steps[1].state = StepState::Passed { detail: None };
                        steps[2].state = StepState::Running;
                        vec![SetupEffect::RunVerifyService(rec)]
                    }
                    Err(err) => {
                        steps[1].state = StepState::Failed {
                            message: err.message.clone(),
                        };
                        *error = Some(err.message);
                        *rolling_back = true;
                        vec![SetupEffect::Rollback(rec)]
                    }
                }
            }
            SetupEvent::Step3Done(res) => {
                let SetupPhase::Installing {
                    steps,
                    receipt,
                    verified,
                    error,
                    rolling_back,
                    ..
                } = &mut self.phase
                else {
                    return Vec::new();
                };
                let Some(rec) = receipt.clone() else {
                    return Vec::new();
                };
                match res {
                    Ok(server) => {
                        steps[2].state = StepState::Passed {
                            detail: Some("service active and lingering enabled".to_owned()),
                        };
                        *verified = Some(Box::new(server.clone()));
                        vec![SetupEffect::RegisterInstalled(server)]
                    }
                    Err(err) => {
                        steps[2].state = StepState::Failed {
                            message: err.message.clone(),
                        };
                        *error = Some(err.message);
                        *rolling_back = true;
                        vec![SetupEffect::Rollback(rec)]
                    }
                }
            }
            SetupEvent::Registered(res) => match &mut self.phase {
                SetupPhase::Installing {
                    registered_id,
                    receipt,
                    error,
                    rolling_back,
                    ..
                } => match res {
                    Ok(id) => {
                        *registered_id = Some(id);
                        receipt
                            .clone()
                            .map_or_else(Vec::new, |r| vec![SetupEffect::CleanupStaging(r)])
                    }
                    Err(msg) => {
                        *error = Some(msg);
                        match receipt.clone() {
                            Some(r) => {
                                *rolling_back = true;
                                vec![SetupEffect::Rollback(r)]
                            }
                            None => Vec::new(),
                        }
                    }
                },
                SetupPhase::Checking { .. } => match res {
                    Ok(id) => vec![SetupEffect::CompleteAndSwitch(id)],
                    Err(msg) => {
                        let destination = match &self.phase {
                            SetupPhase::Checking { target } => target.destination.clone(),
                            _ => String::new(),
                        };
                        self.phase = SetupPhase::Destination {
                            destination,
                            error: Some(msg),
                        };
                        Vec::new()
                    }
                },
                SetupPhase::IdentityMismatch { .. } => match res {
                    Ok(id) => vec![SetupEffect::CompleteAndSwitch(id)],
                    Err(msg) => {
                        let destination = match &self.phase {
                            SetupPhase::IdentityMismatch { target, .. } => {
                                target.destination.clone()
                            }
                            _ => String::new(),
                        };
                        self.phase = SetupPhase::Destination {
                            destination,
                            error: Some(msg),
                        };
                        Vec::new()
                    }
                },
                _ => Vec::new(),
            },
            SetupEvent::RollbackFinished(result) => {
                if let SetupPhase::Installing {
                    rolling_back,
                    rolled_back,
                    rollback_error,
                    ..
                } = &mut self.phase
                {
                    *rolling_back = false;
                    match result {
                        Ok(()) => *rolled_back = true,
                        Err(err) => *rollback_error = Some(err),
                    }
                }
                Vec::new()
            }
            SetupEvent::Retry => match self.phase.clone() {
                SetupPhase::PreflightBlocked { target, .. } => {
                    self.phase = SetupPhase::Checking {
                        target: target.clone(),
                    };
                    vec![SetupEffect::RunPreflight(target)]
                }
                SetupPhase::Installing {
                    target,
                    mode: InstallMode::FreshInstall,
                    details,
                    error: Some(_),
                    rolling_back: false,
                    ..
                } => {
                    self.phase = SetupPhase::ConfirmInstall {
                        target,
                        details: *details,
                        details_open: false,
                        manual_open: false,
                    };
                    Vec::new()
                }
                SetupPhase::Installing {
                    target,
                    mode: InstallMode::Update,
                    error: Some(_),
                    rolling_back: false,
                    ..
                } => {
                    self.phase = SetupPhase::Checking {
                        target: target.clone(),
                    };
                    vec![SetupEffect::RunPreflight(target)]
                }
                _ => Vec::new(),
            },
            SetupEvent::Cancel => match &self.phase {
                // Cancel from Install prompt returns to the destination field
                // with zero changes made.
                SetupPhase::ConfirmInstall { target, .. } => {
                    self.phase = SetupPhase::Destination {
                        destination: target.destination.clone(),
                        error: None,
                    };
                    Vec::new()
                }
                SetupPhase::PreflightBlocked { target, .. } => {
                    self.phase = SetupPhase::Destination {
                        destination: target.destination.clone(),
                        error: None,
                    };
                    Vec::new()
                }
                // Installed state and active rollback ignore Cancel: ONLY Done
                // closes a completed install.
                SetupPhase::Installing {
                    registered_id: Some(_),
                    ..
                }
                | SetupPhase::Installing {
                    rolling_back: true, ..
                }
                | SetupPhase::Installing { error: None, .. } => Vec::new(),
                _ => vec![SetupEffect::Close],
            },
            SetupEvent::Done => {
                if let SetupPhase::Installing {
                    registered_id: Some(id),
                    ..
                } = &self.phase
                {
                    return vec![SetupEffect::CompleteAndSwitch(id.clone())];
                }
                Vec::new()
            }
        }
    }

    fn handle_preflight(&mut self, target: SetupTarget, pf: Preflight) -> Vec<SetupEffect> {
        let mut target = target;
        if pf.remote_bin.is_some() {
            target.remote_bin = pf.remote_bin.clone();
        }
        if let Some(issue) = pf.blocking_issue() {
            self.phase = SetupPhase::PreflightBlocked {
                target,
                issue,
                retryable: true,
                manual_open: false,
            };
            return Vec::new();
        }
        match pf.installation {
            InstallationStatus::Missing => {
                let details = InstallationDetails::for_target(&pf.account, &pf.channel);
                self.phase = SetupPhase::ConfirmInstall {
                    target,
                    details,
                    details_open: false,
                    manual_open: false,
                };
                Vec::new()
            }
            InstallationStatus::ProtocolMismatch(status) => {
                let kind = classify_protocol_skew(&status).unwrap_or(SkewKind::Incompatible);
                self.phase = SetupPhase::ProtocolSkew {
                    target,
                    status,
                    kind,
                    existing_id: None,
                };
                Vec::new()
            }
            InstallationStatus::Stopped(_) => {
                let host = target.host_label().to_owned();
                let unit = if target.channel == "stable" {
                    "chasmd.service".to_owned()
                } else {
                    format!("chasmd-{}.service", target.channel)
                };
                self.phase = SetupPhase::PreflightBlocked {
                    target,
                    issue: format!(
                        "Chasm is installed on {host}, but its background service isn't running. Start it with `systemctl --user start {unit}` on {host}, then retry."
                    ),
                    retryable: true,
                    manual_open: false,
                };
                Vec::new()
            }
            InstallationStatus::Broken { detail } => {
                self.phase = SetupPhase::PreflightBlocked {
                    target,
                    issue: detail,
                    retryable: true,
                    manual_open: false,
                };
                Vec::new()
            }
            InstallationStatus::Compatible(status) => {
                if let Some(kind) = classify_protocol_skew(&status) {
                    self.phase = SetupPhase::ProtocolSkew {
                        target,
                        status,
                        kind,
                        existing_id: None,
                    };
                    return Vec::new();
                }
                let Some(store_id) = status
                    .store_id
                    .clone()
                    .filter(|s| validate_store_id(s).is_ok())
                else {
                    self.phase = SetupPhase::PreflightBlocked {
                        target,
                        issue: "The remote daemon didn't report a valid store ID.".to_owned(),
                        retryable: true,
                        manual_open: false,
                    };
                    return Vec::new();
                };
                let display_name = status
                    .hostname
                    .clone()
                    .filter(|h| !h.trim().is_empty())
                    .unwrap_or_else(|| target.host_label().to_owned());
                vec![SetupEffect::RegisterExisting(VerifiedServer {
                    destination: target.destination,
                    channel: target.channel,
                    store_id,
                    remote_bin: target.remote_bin,
                    display_name,
                    hostname: status.hostname,
                })]
            }
        }
    }
}

/// Formats draft-preserving error messages when a remote provider CLI is
/// missing or unauthenticated on `host_name`.
#[allow(dead_code)]
pub fn provider_setup_error(host_name: &str, harness: Harness, raw_error: &str) -> String {
    let lower = raw_error.to_ascii_lowercase();
    let provider = match harness {
        Harness::Claude => "Claude",
        Harness::Codex => "Codex",
        Harness::OpenCode => "OpenCode",
        Harness::Pi => "Pi",
        Harness::Agy => "Antigravity",
    };
    if lower.contains("not signed in")
        || lower.contains("unauthenticated")
        || lower.contains("unauthorized")
        || lower.contains("login")
        || lower.contains("sign in")
        || lower.contains("api key")
        || lower.contains("auth")
    {
        format!("Sign in to {provider} on {host_name}, then retry.")
    } else if lower.contains("not found")
        || lower.contains("no such file")
        || lower.contains("not installed")
        || lower.contains("command not found")
    {
        format!("Install {provider} on {host_name} and sign in there, then retry.")
    } else {
        format!("{provider} failed on {host_name}: {raw_error}")
    }
}

/// Constant remote preflight probe script invoked via `sh -c <SCRIPT> -- <channel>`.
/// All inputs arrive via positional parameters; no shell interpolation is used.
const PREFLIGHT_SCRIPT: &str = r#"
ch="$1"
name="chasm"
if [ "$ch" != "stable" ]; then name="chasm-$ch"; fi
printf 'user=%s\n' "$(id -un 2>/dev/null || echo unknown)"
printf 'os=%s\n' "$(uname -s 2>/dev/null | tr '[:upper:]' '[:lower:]')"
printf 'arch=%s\n' "$(uname -m 2>/dev/null)"
bin="$(command -v "$name" 2>/dev/null || true)"
if [ -z "$bin" ] && [ -x "$HOME/.local/bin/$name" ]; then
  bin="$HOME/.local/bin/$name"
fi
if [ -n "$bin" ]; then printf 'bin=%s\n' "$bin"; else printf 'bin=\n'; fi
if command -v git >/dev/null 2>&1; then printf 'git=ok\n'; else printf 'git=missing\n'; fi
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  printf 'systemd=ok\n'
else
  printf 'systemd=missing\n'
fi
if command -v loginctl >/dev/null 2>&1; then
  linger="$(loginctl show-user "$(id -un)" --property=Linger --value 2>/dev/null || echo unknown)"
  printf 'linger=%s\n' "$linger"
else
  printf 'linger=unknown\n'
fi
"#;

/// Real SSH-backed [`ServerRunner`] using hardened `build_ssh_command` and
/// read-only `fetch_status`.
#[derive(Clone, Default)]
pub struct SshServerRunner;

impl SshServerRunner {
    fn run_ssh(
        destination: &str,
        remote_bin: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<(i32, String, String), SetupError> {
        validate_destination(destination).map_err(SetupError::non_retryable)?;
        let mut opts = SshOptions::new(destination.to_owned());
        opts.remote_bin = remote_bin.to_owned();
        let mut cmd = build_ssh_command(&opts, args).map_err(SetupError::non_retryable)?;
        run_bounded(&mut cmd, Stdio::null(), timeout)
    }
}

fn run_bounded(
    cmd: &mut Command,
    stdin: Stdio,
    timeout: Duration,
) -> Result<(i32, String, String), SetupError> {
    let mut child = chasm_core::spawn::spawn(
        cmd.stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|e| SetupError::new(format!("couldn't start ssh: {e}")))?;

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_CMD_OUTPUT).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.take(MAX_CMD_OUTPUT).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(SetupError::new("SSH command timed out."));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(SetupError::new(format!("failed waiting on ssh: {e}")));
            }
        }
    };
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    Ok((status.code().unwrap_or(-1), out, err))
}

impl ServerRunner for SshServerRunner {
    fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError> {
        let args = vec![
            "-c".to_owned(),
            PREFLIGHT_SCRIPT.to_owned(),
            "--".to_owned(),
            target.channel.clone(),
        ];
        let (code, stdout, stderr) =
            Self::run_ssh(&target.destination, "sh", &args, PREFLIGHT_TIMEOUT)?;
        if code != 0 {
            let msg = if stderr.trim().is_empty() {
                format!("SSH exited with status {code}.")
            } else {
                stderr.trim().to_owned()
            };
            return Err(SetupError::new(msg));
        }

        let mut account = target.account_hint().to_owned();
        let mut os = String::new();
        let mut arch = String::new();
        let mut bin: Option<String> = None;
        let mut git = CheckResult::Unknown {
            detail: "not checked".into(),
        };
        let mut systemd_user = CheckResult::Unknown {
            detail: "not checked".into(),
        };
        let mut linger = CheckResult::Unknown {
            detail: "not checked".into(),
        };

        for line in stdout.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k {
                "user" if !v.is_empty() => account = v.to_owned(),
                "os" => os = v.to_owned(),
                "arch" => arch = v.to_owned(),
                "bin" if !v.is_empty() => bin = Some(v.to_owned()),
                "git" => {
                    git = if v == "ok" {
                        CheckResult::Ok
                    } else {
                        CheckResult::Failed {
                            detail: "missing".into(),
                        }
                    };
                }
                "systemd" => {
                    systemd_user = if v == "ok" {
                        CheckResult::Ok
                    } else {
                        CheckResult::Failed {
                            detail: "user bus unavailable".into(),
                        }
                    };
                }
                "linger" => {
                    linger = match v {
                        "yes" => CheckResult::Ok,
                        "no" => CheckResult::Failed {
                            detail: "disabled".into(),
                        },
                        other => CheckResult::Unknown {
                            detail: other.to_owned(),
                        },
                    };
                }
                _ => {}
            }
        }
        let platform = (!os.is_empty()).then(|| format!("{os}-{arch}"));
        let installation = match bin.as_deref() {
            None => InstallationStatus::Missing,
            Some(remote_bin) => {
                let cfg = target.ssh_config(Some(remote_bin));
                match fetch_status(&cfg) {
                    Ok(status) => match status.daemon_state {
                        DaemonState::Running => {
                            if classify_protocol_skew(&status).is_some() {
                                InstallationStatus::ProtocolMismatch(Box::new(status))
                            } else {
                                InstallationStatus::Compatible(Box::new(status))
                            }
                        }
                        DaemonState::ProtocolMismatch => {
                            InstallationStatus::ProtocolMismatch(Box::new(status))
                        }
                        DaemonState::NotRunning => InstallationStatus::Stopped(Box::new(status)),
                        other => InstallationStatus::Broken {
                            detail: format!(
                                "Chasm on {} reported {other:?}{}.",
                                target.host_label(),
                                status
                                    .error
                                    .as_deref()
                                    .map_or(String::new(), |e| format!(": {e}"))
                            ),
                        },
                    },
                    Err(SshError::ProtocolMismatch {
                        message, protocol, ..
                    }) => InstallationStatus::ProtocolMismatch(Box::new(BridgeStatus {
                        bridge_protocol: chasm_client::bridge::BRIDGE_PROTOCOL,
                        channel: target.channel.clone(),
                        daemon_state: DaemonState::ProtocolMismatch,
                        compatible: false,
                        client_protocol: chasm_protocol::PROTOCOL,
                        daemon_protocol: protocol,
                        protocol_min: protocol,
                        protocol_max: protocol,
                        store_id: None,
                        instance: None,
                        build_id: None,
                        build_seq: None,
                        phase: None,
                        scheduler_enabled: None,
                        refusal: Some(message),
                        service_state: None,
                        error: None,
                        hostname: Some(target.host_label().to_owned()),
                        platform: None,
                    })),
                    Err(err) => InstallationStatus::Broken {
                        detail: format!("Couldn't check Chasm on {}: {err}", target.host_label()),
                    },
                }
            }
        };

        Ok(Preflight {
            destination: target.destination.clone(),
            channel: target.channel.clone(),
            account,
            platform,
            remote_bin: bin,
            installation,
            systemd_user,
            linger,
            git,
        })
    }

    fn copy_binaries(
        &self,
        target: &SetupTarget,
        is_update: bool,
    ) -> Result<InstallReceipt, SetupError> {
        let local_archive = resolve_local_headless_archive()?;
        let args = vec![
            "-c".to_owned(),
            "d=$(mktemp -d \"${TMPDIR:-/tmp}/chasm-install.XXXXXX\") && if tar -xzf - -C \"$d\"; then printf '%s\\n' \"$d\"; else rm -rf -- \"$d\"; exit 1; fi".to_owned(),
        ];
        let mut opts = SshOptions::new(target.destination.clone());
        opts.remote_bin = "sh".to_owned();
        let mut cmd = build_ssh_command(&opts, &args).map_err(SetupError::non_retryable)?;
        let archive_file = std::fs::File::open(&local_archive).map_err(|e| {
            SetupError::new(format!("couldn't read {}: {e}", local_archive.display()))
        })?;
        let (code, stdout, stderr) =
            run_bounded(&mut cmd, Stdio::from(archive_file), INSTALL_TIMEOUT)?;
        if code != 0 {
            return Err(SetupError::new(format!(
                "Couldn't copy Chasm binaries to {}: {}",
                target.host_label(),
                stderr.trim()
            )));
        }
        let staging_dir = stdout.trim().to_owned();
        if staging_dir.is_empty() || !staging_dir.starts_with('/') {
            return Err(SetupError::new("Remote staging directory was invalid."));
        }
        let installer_path = format!("{staging_dir}/chasm-linux/install");
        Ok(InstallReceipt {
            target: target.clone(),
            staging_dir,
            is_update,
            installer_path,
        })
    }

    fn start_service(&self, receipt: &InstallReceipt) -> Result<(), SetupError> {
        let args = vec![
            receipt.installer_path.clone(),
            "--headless".to_owned(),
            "--channel".to_owned(),
            receipt.target.channel.clone(),
        ];
        let (code, _, stderr) = Self::run_ssh(
            &receipt.target.destination,
            "python3",
            &args,
            INSTALL_TIMEOUT,
        )?;
        if code != 0 {
            return Err(SetupError::new(format!(
                "Couldn't start Chasm service on {}: {}",
                receipt.target.host_label(),
                stderr.trim()
            )));
        }
        Ok(())
    }

    fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError> {
        let pf = self.preflight(&receipt.target)?;
        match &pf.linger {
            CheckResult::Ok => {}
            CheckResult::Failed { .. } => {
                return Err(SetupError::new(format!(
                    "Agents would stop when you disconnect. Enable lingering on {} (loginctl enable-linger {}).",
                    receipt.target.host_label(),
                    pf.account
                )));
            }
            CheckResult::Unknown { detail } => {
                return Err(SetupError::new(format!(
                    "Couldn't verify that agents survive logout on {} ({detail}). Enable lingering with `loginctl enable-linger {}`, then retry.",
                    receipt.target.host_label(),
                    pf.account
                )));
            }
        }
        let status = match pf.installation {
            InstallationStatus::Compatible(st) => st,
            other => {
                return Err(SetupError::new(format!(
                    "Service check failed on {}: {other:?}",
                    receipt.target.host_label()
                )));
            }
        };
        let store_id = status
            .store_id
            .filter(|s| validate_store_id(s).is_ok())
            .ok_or_else(|| SetupError::new("Server daemon didn't report a valid store ID."))?;
        // Staging cleanup runs in `cleanup_staging` only after `HostRegistry`
        // persists the new registration, so a registration failure can still
        // invoke the staged installer during rollback.
        Ok(VerifiedServer {
            destination: receipt.target.destination.clone(),
            channel: receipt.target.channel.clone(),
            store_id,
            remote_bin: pf.remote_bin,
            display_name: status
                .hostname
                .clone()
                .filter(|h| !h.trim().is_empty())
                .unwrap_or_else(|| receipt.target.host_label().to_owned()),
            hostname: status.hostname,
        })
    }

    fn cleanup_staging(&self, receipt: &InstallReceipt) {
        let _ = Self::run_ssh(
            &receipt.target.destination,
            "sh",
            &[
                "-c".to_owned(),
                "rm -rf -- \"$1\"".to_owned(),
                "--".to_owned(),
                receipt.staging_dir.clone(),
            ],
            PREFLIGHT_TIMEOUT,
        );
    }

    fn rollback(&self, receipt: &InstallReceipt) -> Result<(), String> {
        let mut errors = Vec::new();
        if receipt.is_update {
            errors.push(format!(
                "Update rollback on {} requires manual restoration of the previous binaries.",
                receipt.target.host_label()
            ));
        } else {
            match Self::run_ssh(
                &receipt.target.destination,
                "python3",
                &[
                    receipt.installer_path.clone(),
                    "--headless".to_owned(),
                    "--uninstall".to_owned(),
                    "--channel".to_owned(),
                    receipt.target.channel.clone(),
                ],
                INSTALL_TIMEOUT,
            ) {
                Ok((0, _, _)) => {}
                Ok((code, _, stderr)) => {
                    errors.push(format!("uninstall exited {code}: {}", stderr.trim()));
                }
                Err(err) => errors.push(err.message),
            }
        }
        self.cleanup_staging(receipt);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn resolve_local_headless_archive() -> Result<PathBuf, SetupError> {
    if let Some(path) = std::env::var_os("CHASM_HEADLESS_ARCHIVE") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(SetupError::non_retryable(format!(
            "CHASM_HEADLESS_ARCHIVE points to missing file: {}",
            p.display()
        )));
    }
    Err(SetupError::non_retryable(
        "No matching Linux headless archive was found locally. Use the manual installation instructions below or set CHASM_HEADLESS_ARCHIVE.",
    ))
}

/// GPUI modal sheet driving [`SetupMachine`] with an injectable [`ServerRunner`].
pub struct ServerSetupModal {
    machine: SetupMachine,
    runner: Arc<dyn ServerRunner>,
    registry: Option<Entity<HostRegistry>>,
    input: Entity<Editor>,
    focus: FocusHandle,
    generation: u64,
    manual_copied: bool,
    /// Whether the manual instructions are open under a failed install.
    failed_manual_open: bool,
    /// Whether focus was last put in the destination field.
    field_focused: bool,
    task: Option<Task<()>>,
    #[cfg(test)]
    offline_registration: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SetupModalEvent> for ServerSetupModal {}

impl Focusable for ServerSetupModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ServerSetupModal {
    pub fn new(
        channel: String,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let machine = SetupMachine::new(channel);
        Self::build(machine, runner, registry, window, cx)
    }

    /// Opens the modal prefilled with `destination` and immediately runs a
    /// real SSH preflight (used by Settings → Update and Re-pair).
    pub fn for_preflight(
        target: SetupTarget,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut machine = SetupMachine::new(target.channel.clone());
        let effects = machine.transition(SetupEvent::Connect {
            destination: target.destination,
        });
        let mut this = Self::build(machine, runner, registry, window, cx);
        for effect in effects {
            this.run_effect(effect, cx);
        }
        this
    }

    fn build(
        machine: SetupMachine,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| chasm_ui::theme::editor("", |_| field_style(), cx));
        input.update(cx, |e, _| e.sync_placeholder("build or dev@example.com"));
        let sub = cx.subscribe(&input, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited)
                && let SetupPhase::Destination { destination, error } = &mut this.machine.phase
            {
                *destination = this.input.read(cx).text().to_owned();
                *error = None;
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        let field_focused = matches!(machine.phase, SetupPhase::Destination { .. });
        let initial_focus = if field_focused {
            input.read(cx).focus_handle(cx)
        } else {
            focus.clone()
        };
        window.focus(&initial_focus, cx);
        Self {
            machine,
            runner,
            registry,
            input,
            focus,
            generation: 0,
            manual_copied: false,
            failed_manual_open: false,
            field_focused,
            task: None,
            #[cfg(test)]
            offline_registration: false,
            _subs: vec![sub],
        }
    }

    #[cfg(test)]
    pub fn phase(&self) -> &SetupPhase {
        &self.machine.phase
    }

    pub fn dispatch(&mut self, event: SetupEvent, cx: &mut Context<Self>) {
        let effects = self.machine.transition(event);
        for effect in effects {
            self.run_effect(effect, cx);
        }
        cx.notify();
    }

    fn run_effect(&mut self, effect: SetupEffect, cx: &mut Context<Self>) {
        match effect {
            SetupEffect::RunPreflight(target) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.preflight(&target) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::PreflightDone(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RegisterExisting(server) | SetupEffect::RegisterInstalled(server) => {
                self.register_verified(server, cx);
            }
            SetupEffect::CleanupStaging(receipt) => {
                let runner = self.runner.clone();
                cx.background_spawn(async move { runner.cleanup_staging(&receipt) })
                    .detach();
            }
            SetupEffect::RePairExisting {
                id,
                store_id,
                remote_bin,
                abandon_pending_launches,
            } => {
                let Some(reg) = self.registry.clone() else {
                    self.dispatch(
                        SetupEvent::Registered(Err("Host registry is unavailable.".into())),
                        cx,
                    );
                    return;
                };
                let res = reg
                    .update(cx, |r, cx| {
                        if abandon_pending_launches {
                            r.re_pair_remote_force(&id, store_id, remote_bin, cx)
                        } else {
                            r.re_pair_remote(&id, store_id, remote_bin, cx)
                        }
                    })
                    .map(|()| id);
                self.dispatch(SetupEvent::Registered(res), cx);
            }
            SetupEffect::RunCopyBinaries { target, is_update } => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work =
                    cx.background_spawn(async move { runner.copy_binaries(&target, is_update) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step1Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RunStartService(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.start_service(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step2Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RunVerifyService(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.verify_service(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step3Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::Rollback(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.rollback(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::RollbackFinished(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::Close => cx.emit(SetupModalEvent::Closed),
            SetupEffect::CompleteAndSwitch(id) => cx.emit(SetupModalEvent::Completed(id)),
        }
    }

    fn register_verified(&mut self, server: VerifiedServer, cx: &mut Context<Self>) {
        let Some(reg) = self.registry.clone() else {
            self.dispatch(
                SetupEvent::Registered(Err("Host registry is unavailable.".into())),
                cx,
            );
            return;
        };
        let identity = HostIdentity {
            store_id: server.store_id.clone(),
            channel: server.channel.clone(),
        };
        // Deduplicate aliases pointing at the same (store_id, channel).
        if let Some((existing_id, _)) = reg.read(cx).find_by_identity(&identity) {
            let id = existing_id.clone();
            self.dispatch(SetupEvent::Registered(Ok(id)), cx);
            return;
        }
        // Check (destination, channel) conflicts so replacing a server always
        // requires explicit re-pair confirmation (and never collides across channels).
        let dest_match = reg.read(cx).remotes().find_map(|(id, entry)| {
            let rec = entry.record()?;
            (rec.destination == server.destination
                && rec.channel == server.channel
                && rec.store_id != server.store_id)
                .then(|| {
                    (
                        id.clone(),
                        rec.display_name.clone(),
                        rec.store_id.clone(),
                        rec.pending_launches.len(),
                    )
                })
        });
        if let Some((existing_id, display_name, expected_store_id, pending_launches)) = dest_match {
            self.dispatch(
                SetupEvent::IdentityMismatchDetected {
                    existing_id,
                    display_name,
                    expected_store_id,
                    actual_store_id: server.store_id,
                    remote_bin: server.remote_bin,
                    pending_launches,
                },
                cx,
            );
            return;
        }
        let mut record = ServerRecord::new(
            ServerId::generate(),
            server.display_name,
            server.destination,
            server.store_id,
            server.channel,
        );
        record.remote_bin = server.remote_bin;
        let id = record.id.clone();
        let res = reg
            .update(cx, |r, cx| {
                #[cfg(test)]
                if self.offline_registration {
                    return r.attach_remote_offline(record, cx);
                }
                r.attach_remote_ssh(record, cx)
            })
            .map(|_| id);
        self.dispatch(SetupEvent::Registered(res), cx);
    }

    fn on_dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.machine.phase.can_dismiss_with_escape() {
            self.dispatch(SetupEvent::Cancel, cx);
        }
    }

    fn on_confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let event = match &self.machine.phase {
            SetupPhase::Destination { .. } => SetupEvent::Connect {
                destination: self.input.read(cx).text().to_owned(),
            },
            SetupPhase::PreflightBlocked {
                retryable: true, ..
            } => SetupEvent::Retry,
            SetupPhase::ProtocolSkew {
                kind: SkewKind::ServerOlder,
                ..
            } => SetupEvent::StartUpdate,
            SetupPhase::ConfirmInstall { .. } => SetupEvent::StartInstall,
            SetupPhase::Installing {
                registered_id: Some(_),
                ..
            } => SetupEvent::Done,
            // Re-pairing replaces a pinned identity, so it takes a click.
            _ => return,
        };
        self.dispatch(event, cx);
    }

    /// Keeps keyboard focus where the phase takes input: in the field while
    /// it asks for a destination, and on the sheet otherwise, so that ↵ and
    /// esc reach it.
    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wants_field = matches!(self.machine.phase, SetupPhase::Destination { .. });
        if wants_field == self.field_focused {
            return;
        }
        self.field_focused = wants_field;
        if wants_field {
            window.focus(&self.input.read(cx).focus_handle(cx), cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    fn cancel_button(label: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        button("server-setup-cancel", label, Look::Quiet)
            .children(maybe_target(|| "server-setup-cancel".to_owned()))
            .child(kbd("esc", Look::Quiet))
            .on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| this.dispatch(SetupEvent::Cancel, cx)),
            )
    }

    /// The sheet's main button, which ↵ also presses.
    fn primary_button(
        id: &'static str,
        label: impl Into<SharedString>,
        event: SetupEvent,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button(id, label, Look::Plain)
            .children(maybe_target(|| id.to_owned()))
            .child(kbd("↵", Look::Plain))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.dispatch(event.clone(), cx)),
            )
    }

    fn buttons(children: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
        div()
            .pt(style::r(4.))
            .flex()
            .items_center()
            .justify_end()
            .gap(style::r(8.))
            .children(children)
    }

    /// A bordered section whose heading row opens and closes it.
    fn disclosure(
        id: &'static str,
        label: &'static str,
        open: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        body: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .overflow_hidden()
            .child(
                div()
                    .id(id)
                    .children(maybe_target(|| id.to_owned()))
                    .h(style::r(32.))
                    .px(style::r(10.))
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .cursor_pointer()
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .hover(|s| s.bg(style::hover()).text_color(style::text()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| on_toggle(this, cx)))
                    .child(
                        div()
                            .w(style::r(14.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .child(
                                icon(
                                    if open {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    style::icon::I10,
                                )
                                .text_color(style::faint()),
                            ),
                    )
                    .child(label),
            )
            .when_some(body.filter(|_| open), |d, body| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(style::border())
                        .bg(style::panel_low())
                        .px(style::r(12.))
                        .py(style::r(10.))
                        .child(body),
                )
            })
    }

    /// The command that installs Chasm by hand, with a button that copies it.
    fn manual_body(
        host_label: &str,
        channel: &str,
        copied: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cmd = InstallationDetails::manual_command(channel);
        let cmd_for_copy = cmd.clone();
        div()
            .flex()
            .flex_col()
            .gap(style::r(8.))
            .child(note(
                &format!("Run this on {host_label} as the account Chasm should use, then come back and connect again."),
                style::muted(),
            ))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(style::r(8.))
                    .pl(style::r(10.))
                    .pr(style::r(4.))
                    .py(style::r(4.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::bg())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(style::r(3.))
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::text())
                            .child(cmd),
                    )
                    .child(
                        div()
                            .id("server-setup-copy-manual")
                            .children(maybe_target(|| "server-setup-copy-manual".to_owned()))
                            .flex_none()
                            .h(style::r(22.))
                            .px(style::r(6.))
                            .flex()
                            .items_center()
                            .gap(style::r(5.))
                            .rounded(style::radius::R5)
                            .cursor_pointer()
                            .ty(style::ty::CAPTION)
                            .text_color(if copied { style::run() } else { style::muted() })
                            .hover(|s| s.bg(style::hover()).text_color(style::text()))
                            .child(
                                icon(if copied { Icon::Check } else { Icon::Copy }, style::icon::I12)
                                    .text_color(if copied { style::run() } else { style::faint() }),
                            )
                            .child(if copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    cmd_for_copy.clone(),
                                ));
                                this.manual_copied = true;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn manual_disclosure(
        open: bool,
        host_label: &str,
        channel: &str,
        copied: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let body = open.then(|| Self::manual_body(host_label, channel, copied, cx));
        Self::disclosure(
            "server-setup-manual-toggle",
            "Install it yourself",
            open,
            move |this, cx| {
                this.manual_copied = false;
                on_toggle(this, cx);
            },
            body,
            cx,
        )
    }

    fn details_body(details: &InstallationDetails) -> gpui::AnyElement {
        let row = |key: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .items_start()
                .gap(style::r(10.))
                .child(
                    div()
                        .w(style::r(64.))
                        .flex_none()
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ty(if mono {
                            style::ty::LABEL.mono()
                        } else {
                            style::ty::LABEL
                        })
                        .text_color(style::text2())
                        .child(value),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(style::r(6.))
            .child(row(
                "Account",
                format!("{}, with that account's permissions", details.account),
                false,
            ))
            .child(row("Programs", details.install_dir.clone(), true))
            .child(row("Command", details.bin_link.clone(), true))
            .child(row("Service", details.unit_path.clone(), true))
            .child(
                div()
                    .mt(style::r(2.))
                    .p(style::r(8.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::bg())
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::muted())
                    .child(details.service_unit.clone()),
            )
            .into_any_element()
    }

    fn render_steps(steps: &[InstallStep; 3]) -> gpui::Div {
        let ty = style::ty::LABEL;
        div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .overflow_hidden()
            .children(steps.iter().enumerate().map(|(ix, step)| {
                let (glyph, color, note, text) = match &step.state {
                    StepState::Pending => (Icon::StepPending, style::faint(), None, style::muted()),
                    StepState::Running => (Icon::StatusRunning, style::run(), None, style::text()),
                    StepState::Passed { detail } => (
                        Icon::Check,
                        style::run(),
                        detail.as_deref().map(sentence_case),
                        style::text(),
                    ),
                    StepState::Failed { message } => (
                        Icon::X,
                        style::fail(),
                        Some(sentence_case(message)),
                        style::text(),
                    ),
                };
                let failed = matches!(step.state, StepState::Failed { .. });
                div()
                    .id(SharedString::from(format!("server-setup-step-{ix}")))
                    .children(maybe_target(|| format!("server-setup-step-{ix}")))
                    .flex()
                    .flex_col()
                    .gap(style::r(1.))
                    .px(style::r(11.))
                    .py(style::r(7.))
                    .when(ix > 0, |d| d.border_t_1().border_color(style::border()))
                    .when(failed, |d| {
                        d.bg(style::mix(style::fail(), 0.06, style::panel()))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::r(9.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(style::r(14.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(crate::icons::status_icon(
                                        glyph,
                                        style::icon::I12,
                                        color,
                                    )),
                            )
                            .child(div().ty(ty).text_color(text).child(step.title)),
                    )
                    .when_some(note, |d, note| {
                        d.child(
                            div()
                                .pl(style::r(23.))
                                .ty(style::ty::CAPTION)
                                .text_color(if failed {
                                    style::mix(style::fail(), 0.55, style::muted())
                                } else {
                                    style::muted()
                                })
                                .child(note),
                        )
                    })
            }))
    }
}

impl Render for ServerSetupModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_focus(window, cx);
        let heading = self.machine.phase.heading();
        let copied = self.manual_copied;
        let body: Vec<gpui::AnyElement> = match &self.machine.phase {
            SetupPhase::Destination { error, .. } => {
                let has_error = error.is_some();
                vec![
                    note(
                        "Enter a host from your SSH config, or user@host.",
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .id("server-setup-destination")
                        .children(maybe_target(|| "server-setup-destination".to_owned()))
                        .h(style::r(30.))
                        .px(style::r(9.))
                        .flex()
                        .items_center()
                        .rounded(style::radius::R6)
                        .border_1()
                        .border_color(if has_error {
                            style::mix(style::fail(), 0.6, style::edge())
                        } else {
                            style::edge()
                        })
                        .bg(style::bg())
                        .child(div().flex_1().min_w_0().child(self.input.clone()))
                        .into_any_element(),
                ]
                .into_iter()
                .chain(error.as_deref().map(|e| inline_error(e).into_any_element()))
                .chain([Self::buttons([
                    Self::cancel_button("Cancel", cx).into_any_element(),
                    button("server-setup-connect", "Connect", Look::Plain)
                        .children(maybe_target(|| "server-setup-connect".to_owned()))
                        .child(kbd("↵", Look::Plain))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let destination = this.input.read(cx).text().to_owned();
                            this.dispatch(SetupEvent::Connect { destination }, cx);
                        }))
                        .into_any_element(),
                ])
                .into_any_element()])
                .collect()
            }
            SetupPhase::Checking { target } => vec![
                checking(&format!("Checking {} over SSH…", target.host_label()), cx),
                Self::buttons([Self::cancel_button("Cancel", cx).into_any_element()])
                    .into_any_element(),
            ],
            SetupPhase::PreflightBlocked {
                target,
                issue,
                retryable,
                manual_open,
            } => {
                let host_label = target.host_label().to_owned();
                let channel = target.channel.clone();
                vec![
                    inline_error(issue).into_any_element(),
                    Self::manual_disclosure(
                        *manual_open,
                        &host_label,
                        &channel,
                        copied,
                        |this, cx| this.dispatch(SetupEvent::ToggleManual, cx),
                        cx,
                    )
                    .into_any_element(),
                    Self::buttons(
                        [Self::cancel_button("Cancel", cx).into_any_element()]
                            .into_iter()
                            .chain(retryable.then(|| {
                                Self::primary_button(
                                    "server-setup-retry",
                                    "Retry",
                                    SetupEvent::Retry,
                                    cx,
                                )
                                .into_any_element()
                            })),
                    )
                    .into_any_element(),
                ]
            }
            SetupPhase::ProtocolSkew {
                target,
                status,
                kind,
                ..
            } => {
                let host = target.host_label().to_owned();
                let theirs = status.daemon_protocol.map_or_else(
                    || "an unknown protocol".to_owned(),
                    |p| format!("protocol {p}"),
                );
                let ours = chasm_protocol::PROTOCOL;
                let detail = match kind {
                    SkewKind::ServerOlder => format!(
                        "{host} runs an older Chasm ({theirs}; this app needs protocol {ours}). Updating replaces the server's Chasm; Chasm never does that on its own."
                    ),
                    SkewKind::DesktopOlder => format!(
                        "{host} runs a newer Chasm ({theirs}) than this app (protocol {ours}). Update Chasm on this machine to connect."
                    ),
                    SkewKind::Incompatible => format!(
                        "{host} runs {theirs}, which this app (protocol {ours}) can't talk to."
                    ),
                };
                vec![
                    note(&detail, style::muted()).into_any_element(),
                    Self::buttons(
                        [Self::cancel_button("Cancel", cx).into_any_element()]
                            .into_iter()
                            .chain((*kind == SkewKind::ServerOlder).then(|| {
                                Self::primary_button(
                                    "server-setup-update",
                                    format!("Update {host}"),
                                    SetupEvent::StartUpdate,
                                    cx,
                                )
                                .into_any_element()
                            })),
                    )
                    .into_any_element(),
                ]
            }
            SetupPhase::IdentityMismatch {
                display_name,
                expected_store_id,
                actual_store_id,
                pending_launches,
                ..
            } => {
                let pending = *pending_launches;
                let noun = if pending == 1 { "launch" } else { "launches" };
                let repair = if pending > 0 {
                    button("server-setup-repair", "Abandon & Re-pair", Look::Danger)
                        .children(maybe_target(|| "server-setup-repair".to_owned()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dispatch(SetupEvent::ConfirmAbandonAndRePair, cx)
                        }))
                } else {
                    button("server-setup-repair", "Re-pair server", Look::Danger)
                        .children(maybe_target(|| "server-setup-repair".to_owned()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dispatch(SetupEvent::ConfirmRePair, cx)
                        }))
                };
                vec![
                    note(
                        &format!("The server at {display_name} isn't the one this app paired with. Pending actions are paused. Re-pair only if you rebuilt or replaced it."),
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::r(4.))
                        .px(style::r(11.))
                        .py(style::r(8.))
                        .rounded(style::radius::R8)
                        .border_1()
                        .border_color(style::border())
                        .child(id_row("Paired", expected_store_id))
                        .child(id_row("Found", actual_store_id))
                        .into_any_element(),
                ]
                .into_iter()
                .chain((pending > 0).then(|| {
                    note(
                        &format!("{pending} unresolved {noun} belong to the old server and can't be checked on it. Re-pairing abandons them."),
                        style::wait(),
                    )
                    .into_any_element()
                }))
                .chain([Self::buttons([
                    Self::cancel_button("Cancel", cx).into_any_element(),
                    repair.into_any_element(),
                ])
                .into_any_element()])
                .collect()
            }
            SetupPhase::ConfirmInstall {
                target,
                details,
                details_open,
                manual_open,
            } => {
                let host_label = target.host_label().to_owned();
                let channel = target.channel.clone();
                let details_body = details_open.then(|| Self::details_body(details));
                vec![
                    note(
                        "Chasm runs a background service on the server so agents keep working after you disconnect. Your projects, sign-ins and conversations stay on this machine.",
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::r(8.))
                        .child(Self::disclosure(
                            "server-setup-details-toggle",
                            "Installation details",
                            *details_open,
                            |this, cx| this.dispatch(SetupEvent::ToggleDetails, cx),
                            details_body,
                            cx,
                        ))
                        .child(Self::manual_disclosure(
                            *manual_open,
                            &host_label,
                            &channel,
                            copied,
                            |this, cx| this.dispatch(SetupEvent::ToggleManual, cx),
                            cx,
                        ))
                        .into_any_element(),
                    Self::buttons([
                        Self::cancel_button("Cancel", cx).into_any_element(),
                        Self::primary_button(
                            "server-setup-install",
                            "Install",
                            SetupEvent::StartInstall,
                            cx,
                        )
                        .into_any_element(),
                    ])
                    .into_any_element(),
                ]
            }
            SetupPhase::Installing {
                target,
                mode,
                steps,
                registered_id,
                error,
                rolling_back,
                rolled_back,
                rollback_error,
                ..
            } => {
                let done_ready = registered_id.is_some();
                let failed = error.is_some() && !*rolling_back;
                let rollback: Option<gpui::AnyElement> = if error.is_none() {
                    None
                } else if *rolling_back {
                    Some(checking("Rolling back setup changes…", cx))
                } else if let Some(rb_err) = rollback_error {
                    Some(inline_error(&format!("Rollback failed: {rb_err}")).into_any_element())
                } else if *rolled_back {
                    Some(note("Setup changes were rolled back.", style::muted()).into_any_element())
                } else {
                    None
                };
                // The step shows the failure; the error is repeated only
                // when no step holds it.
                let unplaced = error
                    .as_deref()
                    .filter(|_| {
                        !steps
                            .iter()
                            .any(|s| matches!(s.state, StepState::Failed { .. }))
                    })
                    .map(|e| inline_error(e).into_any_element());
                let manual = (failed && *mode == InstallMode::FreshInstall).then(|| {
                    Self::manual_disclosure(
                        self.failed_manual_open,
                        target.host_label(),
                        &target.channel,
                        copied,
                        |this, cx| {
                            this.failed_manual_open = !this.failed_manual_open;
                            cx.notify();
                        },
                        cx,
                    )
                    .into_any_element()
                });
                let buttons: Vec<gpui::AnyElement> = if failed {
                    vec![
                        Self::cancel_button("Close", cx).into_any_element(),
                        Self::primary_button("server-setup-retry", "Retry", SetupEvent::Retry, cx)
                            .into_any_element(),
                    ]
                } else if done_ready {
                    vec![
                        Self::primary_button("server-setup-done", "Done", SetupEvent::Done, cx)
                            .into_any_element(),
                    ]
                } else {
                    vec![
                        button_off("server-setup-done", "Done", Look::Plain)
                            .children(maybe_target(|| "server-setup-done".to_owned()))
                            .into_any_element(),
                    ]
                };
                [Self::render_steps(steps).into_any_element()]
                    .into_iter()
                    .chain(unplaced)
                    .chain(rollback)
                    .chain(manual)
                    .chain([Self::buttons(buttons).into_any_element()])
                    .collect()
            }
        };

        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .id("server-setup-modal")
                .children(maybe_target(|| "server-setup-modal".to_owned()))
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::r(8.))
                        .child(icon(Icon::Server, style::icon::I14).text_color(style::muted()))
                        .child(crate::sheet::title(&heading, "", cx)),
                )
                .children(body),
        )
        .on_action(cx.listener(Self::on_dismiss))
        .on_action(cx.listener(Self::on_confirm))
    }
}

/// A store identity, labelled, for the identity-changed sheet.
fn id_row(key: &'static str, id: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(style::r(10.))
        .child(
            div()
                .w(style::r(52.))
                .flex_none()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::text2())
                .child(SharedString::from(id.to_owned())),
        )
}

/// Checks if a registered host's status implies an explicit update or re-pair action.
pub fn server_status_label(
    host_status: &crate::hosts::HostStatus,
    pending_launches: usize,
) -> (&'static str, gpui::Rgba) {
    use crate::hosts::HostStatus;
    match host_status {
        HostStatus::Ready => ("Connected", style::run()),
        HostStatus::ExplicitlyDisconnected => ("Disconnected", style::muted()),
        HostStatus::IdentityMismatch(_) => ("Identity mismatch", style::fail()),
        HostStatus::Incompatible(_) => ("Update available", style::wait()),
        HostStatus::CrashLoop { .. } => ("Needs setup", style::fail()),
        HostStatus::Connecting | HostStatus::Synchronizing => ("Connecting…", style::wait()),
        HostStatus::Unavailable if pending_launches > 0 => {
            ("Offline · pending launch", style::wait())
        }
        HostStatus::Unavailable => ("Offline", style::wait()),
    }
}

#[allow(dead_code)]
fn _keep_host_change_import(_: HostChange) {}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn status(daemon_protocol: u16, store_id: &str) -> BridgeStatus {
        BridgeStatus {
            bridge_protocol: chasm_client::bridge::BRIDGE_PROTOCOL,
            channel: "stable".into(),
            daemon_state: DaemonState::Running,
            compatible: true,
            client_protocol: daemon_protocol,
            daemon_protocol: Some(daemon_protocol),
            protocol_min: Some(daemon_protocol),
            protocol_max: Some(daemon_protocol),
            store_id: Some(store_id.into()),
            instance: Some("inst-1".into()),
            build_id: Some("build-1".into()),
            build_seq: Some(1),
            phase: Some("ready".into()),
            scheduler_enabled: Some(true),
            refusal: None,
            service_state: Some("active".into()),
            error: None,
            hostname: Some("build".into()),
            platform: Some("linux-x86_64".into()),
        }
    }

    fn base_preflight(dest: &str, installation: InstallationStatus) -> Preflight {
        Preflight {
            destination: dest.into(),
            channel: "stable".into(),
            account: "dev".into(),
            platform: Some("linux-x86_64".into()),
            remote_bin: None,
            installation,
            systemd_user: CheckResult::Ok,
            linger: CheckResult::Ok,
            git: CheckResult::Ok,
        }
    }

    struct FakeRunner {
        calls: Arc<Mutex<Vec<&'static str>>>,
        fail_step2: bool,
    }

    impl FakeRunner {
        fn new(fail_step2: bool) -> (Arc<Self>, Arc<Mutex<Vec<&'static str>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let runner = Arc::new(Self {
                calls: calls.clone(),
                fail_step2,
            });
            (runner, calls)
        }
    }

    impl ServerRunner for FakeRunner {
        fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError> {
            self.calls.lock().unwrap().push("preflight");
            Ok(base_preflight(
                &target.destination,
                InstallationStatus::Missing,
            ))
        }

        fn copy_binaries(
            &self,
            target: &SetupTarget,
            _is_update: bool,
        ) -> Result<InstallReceipt, SetupError> {
            self.calls.lock().unwrap().push("copy_binaries");
            Ok(InstallReceipt {
                target: target.clone(),
                staging_dir: "/tmp/chasm-stage".into(),
                is_update: false,
                installer_path: "/tmp/chasm-stage/chasm-linux/install".into(),
            })
        }

        fn start_service(&self, _receipt: &InstallReceipt) -> Result<(), SetupError> {
            self.calls.lock().unwrap().push("start_service");
            if self.fail_step2 {
                Err(SetupError::new("systemd start failed"))
            } else {
                Ok(())
            }
        }

        fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError> {
            self.calls.lock().unwrap().push("verify_service");
            Ok(VerifiedServer {
                destination: receipt.target.destination.clone(),
                channel: receipt.target.channel.clone(),
                store_id: "store-installed-123".into(),
                remote_bin: Some("/home/dev/.local/bin/chasm".into()),
                display_name: "build".into(),
                hostname: Some("build".into()),
            })
        }

        fn rollback(&self, _receipt: &InstallReceipt) -> Result<(), String> {
            self.calls.lock().unwrap().push("rollback");
            Ok(())
        }
    }

    #[test]
    fn missing_chasm_prompts_install_and_cancel_returns_to_destination() {
        let mut machine = SetupMachine::new("stable");
        let effects = machine.transition(SetupEvent::Connect {
            destination: "dev@build".into(),
        });
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RunPreflight(t)] if t.destination == "dev@build"
        ));
        let effects = machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
            "dev@build",
            InstallationStatus::Missing,
        ))));
        assert!(effects.is_empty());
        assert_eq!(machine.phase.heading(), "Install Chasm on build?");
        assert!(matches!(
            machine.phase,
            SetupPhase::ConfirmInstall {
                details_open: false,
                manual_open: false,
                ..
            }
        ));
        machine.transition(SetupEvent::ToggleDetails);
        machine.transition(SetupEvent::ToggleManual);
        assert!(matches!(
            machine.phase,
            SetupPhase::ConfirmInstall {
                details_open: true,
                manual_open: true,
                ..
            }
        ));
        let effects = machine.transition(SetupEvent::Cancel);
        assert!(effects.is_empty());
        assert!(matches!(
            machine.phase,
            SetupPhase::Destination { destination, error: None } if destination == "dev@build"
        ));
    }

    #[test]
    fn guided_install_shows_all_three_steps_and_stays_open_until_done() {
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "dev@build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
            "dev@build",
            InstallationStatus::Missing,
        ))));
        let effects = machine.transition(SetupEvent::StartInstall);
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RunCopyBinaries {
                is_update: false,
                ..
            }]
        ));
        let SetupPhase::Installing { steps, .. } = &machine.phase else {
            panic!("expected Installing");
        };
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].state, StepState::Running);
        assert_eq!(steps[1].state, StepState::Pending);
        assert_eq!(steps[2].state, StepState::Pending);

        let receipt = InstallReceipt {
            target: SetupTarget::new("dev@build", "stable"),
            staging_dir: "/tmp/s".into(),
            is_update: false,
            installer_path: "/tmp/s/install".into(),
        };
        let effects = machine.transition(SetupEvent::Step1Done(Ok(receipt)));
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RunStartService(_)]
        ));

        let effects = machine.transition(SetupEvent::Step2Done(Ok(())));
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RunVerifyService(_)]
        ));

        let verified = VerifiedServer {
            destination: "dev@build".into(),
            channel: "stable".into(),
            store_id: "store-abc".into(),
            remote_bin: Some("/home/dev/.local/bin/chasm".into()),
            display_name: "build".into(),
            hostname: Some("build".into()),
        };
        let effects = machine.transition(SetupEvent::Step3Done(Ok(verified)));
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RegisterInstalled(_)]
        ));
        assert!(!machine.phase.is_installed());

        let id = ServerId::parse("srv-build").unwrap();
        let effects = machine.transition(SetupEvent::Registered(Ok(id.clone())));
        assert!(
            matches!(effects.as_slice(), [SetupEffect::CleanupStaging(_)]),
            "must clean up staging after registration without auto-closing, got {effects:?}"
        );
        assert!(machine.phase.is_installed());
        assert!(!machine.phase.can_dismiss_with_escape());
        assert_eq!(machine.phase.heading(), "Chasm installed on build");
        if let SetupPhase::Installing { steps, .. } = &machine.phase {
            assert!(
                steps
                    .iter()
                    .all(|s| matches!(s.state, StepState::Passed { .. }))
            );
        }
        // Cancel must be ignored once installed.
        assert!(machine.transition(SetupEvent::Cancel).is_empty());
        assert!(machine.phase.is_installed());

        // ONLY Done closes and switches to the server.
        let effects = machine.transition(SetupEvent::Done);
        assert_eq!(effects, vec![SetupEffect::CompleteAndSwitch(id)]);
    }

    #[test]
    fn failed_install_step_rolls_back_before_registration() {
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
            "build",
            InstallationStatus::Missing,
        ))));
        machine.transition(SetupEvent::StartInstall);
        let receipt = InstallReceipt {
            target: SetupTarget::new("build", "stable"),
            staging_dir: "/tmp/s".into(),
            is_update: false,
            installer_path: "/tmp/s/install".into(),
        };
        machine.transition(SetupEvent::Step1Done(Ok(receipt)));
        let effects = machine.transition(SetupEvent::Step2Done(Err(SetupError::new("boom"))));
        assert!(matches!(effects.as_slice(), [SetupEffect::Rollback(_)]));
        assert!(!machine.phase.is_installed());
        assert!(!machine.phase.can_dismiss_with_escape());
        machine.transition(SetupEvent::RollbackFinished(Ok(())));
        assert!(matches!(
            machine.phase,
            SetupPhase::Installing {
                rolling_back: false,
                rolled_back: true,
                rollback_error: None,
                registered_id: None,
                ..
            }
        ));
        assert!(machine.phase.can_dismiss_with_escape());
    }

    #[test]
    fn preflight_blocks_when_linger_disabled_or_git_missing() {
        let mut linger_pf = base_preflight("dev@build", InstallationStatus::Missing);
        linger_pf.linger = CheckResult::Failed {
            detail: "disabled".into(),
        };
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "dev@build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(linger_pf)));
        match &machine.phase {
            SetupPhase::PreflightBlocked { issue, .. } => {
                assert!(issue.contains("Agents would stop when you disconnect"));
                assert!(issue.contains("loginctl enable-linger dev"));
            }
            other => panic!("expected PreflightBlocked, got {other:?}"),
        }

        let mut git_pf = base_preflight("dev@build", InstallationStatus::Missing);
        git_pf.git = CheckResult::Failed {
            detail: "missing".into(),
        };
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "dev@build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(git_pf)));
        match &machine.phase {
            SetupPhase::PreflightBlocked { issue, .. } => {
                assert!(issue.contains("Git isn't installed on build"));
            }
            other => panic!("expected PreflightBlocked, got {other:?}"),
        }
    }

    #[test]
    fn protocol_skew_compares_desktop_protocol_not_remote_cli_flag() {
        let current = chasm_protocol::PROTOCOL;
        if current > 1 {
            let older = status(current - 1, "store-1");
            assert_eq!(classify_protocol_skew(&older), Some(SkewKind::ServerOlder));
            let mut machine = SetupMachine::new("stable");
            machine.transition(SetupEvent::Connect {
                destination: "build".into(),
            });
            machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
                "build",
                InstallationStatus::Compatible(Box::new(older)),
            ))));
            assert!(matches!(
                machine.phase,
                SetupPhase::ProtocolSkew {
                    kind: SkewKind::ServerOlder,
                    ..
                }
            ));
            let effects = machine.transition(SetupEvent::StartUpdate);
            assert!(matches!(
                effects.as_slice(),
                [SetupEffect::RunCopyBinaries {
                    is_update: true,
                    ..
                }]
            ));
        }

        let newer = status(current + 1, "store-1");
        assert_eq!(classify_protocol_skew(&newer), Some(SkewKind::DesktopOlder));
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
            "build",
            InstallationStatus::Compatible(Box::new(newer)),
        ))));
        assert!(matches!(
            machine.phase,
            SetupPhase::ProtocolSkew {
                kind: SkewKind::DesktopOlder,
                ..
            }
        ));
        assert!(machine.transition(SetupEvent::StartUpdate).is_empty());
    }

    #[test]
    fn identity_mismatch_requires_explicit_repair_confirmation() {
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "dev@build".into(),
        });
        let existing_id = ServerId::parse("srv-1").unwrap();
        let effects = machine.transition(SetupEvent::IdentityMismatchDetected {
            existing_id: existing_id.clone(),
            display_name: "build".into(),
            expected_store_id: "store-old".into(),
            actual_store_id: "store-new".into(),
            remote_bin: Some("/usr/local/bin/chasm".into()),
            pending_launches: 0,
        });
        assert!(effects.is_empty());
        assert!(matches!(machine.phase, SetupPhase::IdentityMismatch { .. }));
        let effects = machine.transition(SetupEvent::ConfirmRePair);
        assert_eq!(
            effects,
            vec![SetupEffect::RePairExisting {
                id: existing_id.clone(),
                store_id: "store-new".into(),
                remote_bin: Some("/usr/local/bin/chasm".into()),
                abandon_pending_launches: false,
            }]
        );
        let abandon = machine.transition(SetupEvent::ConfirmAbandonAndRePair);
        assert_eq!(
            abandon,
            vec![SetupEffect::RePairExisting {
                id: existing_id,
                store_id: "store-new".into(),
                remote_bin: Some("/usr/local/bin/chasm".into()),
                abandon_pending_launches: true,
            }]
        );
    }

    #[test]
    fn provider_setup_error_formats_manual_guidance() {
        assert_eq!(
            provider_setup_error("build", Harness::Claude, "not signed in"),
            "Sign in to Claude on build, then retry."
        );
        assert_eq!(
            provider_setup_error("build", Harness::Codex, "command not found: codex"),
            "Install Codex on build and sign in there, then retry."
        );
    }

    #[gpui::test]
    fn modal_runs_fake_runner_and_waits_for_done(cx: &mut gpui::TestAppContext) {
        let (runner, calls) = FakeRunner::new(false);
        let reg = cx.update(HostRegistry::init_offline);
        let completed = Arc::new(Mutex::new(None));
        let completed_sub = completed.clone();
        let (modal, cx) = cx.add_window_view(|window, cx| {
            let mut modal =
                ServerSetupModal::new("stable".into(), runner, Some(reg.clone()), window, cx);
            modal.offline_registration = true;
            modal
        });
        cx.update(|_, cx| {
            cx.subscribe(&modal, move |_, event: &SetupModalEvent, _| {
                if let SetupModalEvent::Completed(id) = event {
                    *completed_sub.lock().unwrap() = Some(id.clone());
                }
            })
            .detach();
        });
        modal.update(cx, |m, cx| {
            m.dispatch(
                SetupEvent::Connect {
                    destination: "dev@build".into(),
                },
                cx,
            )
        });
        cx.run_until_parked();
        modal.read_with(cx, |m, _| {
            assert_eq!(m.phase().heading(), "Install Chasm on build?");
        });
        modal.update(cx, |m, cx| m.dispatch(SetupEvent::StartInstall, cx));
        cx.run_until_parked();
        modal.read_with(cx, |m, _| {
            assert!(m.phase().is_installed());
            assert_eq!(m.phase().heading(), "Chasm installed on build");
        });
        assert!(completed.lock().unwrap().is_none(), "must wait for Done");
        modal.update(cx, |m, cx| m.dispatch(SetupEvent::Done, cx));
        cx.run_until_parked();
        assert!(completed.lock().unwrap().is_some());
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "preflight",
                "copy_binaries",
                "start_service",
                "verify_service"
            ]
        );
    }

    #[gpui::test]
    fn modal_rolls_back_failed_install_without_registering(cx: &mut gpui::TestAppContext) {
        let (runner, calls) = FakeRunner::new(true);
        let reg = cx.update(HostRegistry::init_offline);
        let (modal, cx) = cx.add_window_view(|window, cx| {
            ServerSetupModal::new("stable".into(), runner, Some(reg.clone()), window, cx)
        });
        modal.update(cx, |m, cx| {
            m.dispatch(
                SetupEvent::Connect {
                    destination: "dev@build".into(),
                },
                cx,
            )
        });
        cx.run_until_parked();
        modal.update(cx, |m, cx| m.dispatch(SetupEvent::StartInstall, cx));
        cx.run_until_parked();
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["preflight", "copy_binaries", "start_service", "rollback"]
        );
    }
}
