//! Data types, trait contracts, and pure helpers for server setup.

use chasm_client::bridge::{BridgeStatus, DaemonState};
use chasm_client::ssh::{SshConfig, SshFailure, SshOptions, SshTransport};
use chasm_core::text::shell_quote;
use chasm_update::version::Build;

use crate::hosts::ServerId;
use crate::style;

/// Events emitted by [`ServerSetupModal`] to its host (`SettingsPage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupModalEvent {
    /// Dismissed without completing a fresh install (or cancelled).
    Closed,
    /// User clicked **Done** after installation or update, or connected to a
    /// compatible server. Caller marks this server in its list.
    Completed(ServerId),
}

/// Target server parameters for preflight and guided setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupTarget {
    pub destination: String,
    pub channel: String,
    pub remote_bin: Option<String>,
    /// The server's `<os>-<arch>` as preflight or `bridge --status` found
    /// it, which picks the headless archive to install.
    pub platform: Option<String>,
}

impl SetupTarget {
    pub fn new(destination: impl Into<String>, channel: impl Into<String>) -> Self {
        Self {
            destination: destination.into(),
            channel: channel.into(),
            remote_bin: None,
            platform: None,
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
    pub versions: Versions,
    /// Why the installer would refuse the server, as it says it.
    pub refused: Option<String>,
}

/// What the server's own tools print of their versions, as they print it:
/// an error where one is missing. Empty where nothing was asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Versions {
    pub libc: String,
    pub python: String,
    pub git: String,
}

/// What the published server binaries are built against.
const MIN_GLIBC: (u32, u32) = (2, 35);
/// What `scripts/install-linux` runs on.
const MIN_PYTHON: (u32, u32) = (3, 8);
/// The first with `git worktree list --porcelain -z`, without which chasmd
/// can't open a repository.
const MIN_GIT: (u32, u32) = (2, 36);

/// The first `major.minor` in `line`, as in `git version 2.34.1`.
fn version_in(line: &str) -> Option<(u32, u32)> {
    line.split_whitespace().find_map(|word| {
        let (major, rest) = word.split_once('.')?;
        let digits = rest.find(|c: char| !c.is_ascii_digit());
        let minor = &rest[..digits.unwrap_or(rest.len())];
        Some((major.parse().ok()?, minor.parse().ok()?))
    })
}

impl Versions {
    /// What `host` lacks to have Chasm installed, or updated if
    /// `is_update`, each with what the server printed. A version it doesn't
    /// tell is let through.
    fn missing(&self, host: &str, is_update: bool) -> Vec<(String, String)> {
        let mut lacks = Vec::new();
        let mut check = |line: &str, min: (u32, u32), name: &str, absent: Option<&str>| {
            let found = match (version_in(line), absent) {
                (Some(found), _) if found >= min => return,
                (Some((major, minor)), _) => format!("has {major}.{minor}"),
                (None, Some(absent)) => absent.to_owned(),
                (None, None) => return,
            };
            let (major, minor) = min;
            lacks.push((
                format!("Chasm needs {name} {major}.{minor} or later; {host} {found}."),
                line.to_owned(),
            ));
        };
        let musl = self.is_musl().then_some("uses musl");
        check(&self.libc, MIN_GLIBC, "glibc", musl);
        let absent = (!self.python.is_empty()).then_some("has none");
        check(&self.python, MIN_PYTHON, "Python", absent);
        // An installed Chasm does without a newer Git as well as before.
        if !is_update {
            let absent = self.git.contains("not found").then_some("has none");
            check(&self.git, MIN_GIT, "Git", absent);
        }
        lacks
    }

    /// No published build runs on musl.
    fn is_musl(&self) -> bool {
        self.libc.contains("musl")
    }
}

/// Whether the installer refuses a server, as `refused` says, for a Chasm
/// or files there that it didn't install itself.
fn is_foreign(refused: &str) -> bool {
    refused.starts_with("refusing to ") || refused.starts_with("use the original ")
}

/// What the installer's reason `refused` means for `host`.
fn refusal_text(host: &str, is_update: bool, refused: &str) -> String {
    let folder = format!("A folder that Chasm needs on {host}");
    if is_foreign(refused) {
        match is_update {
            true => format!(
                "Chasm on {host} wasn't installed by this app, so it can't be updated from here."
            ),
            false => format!("{host} has files where Chasm would be installed."),
        }
    } else if !refused.starts_with("unsafe channel path: ") {
        format!("The installer can't install Chasm on {host}.")
    } else if refused.ends_with(" is a symbolic link") {
        format!("{folder} is a symbolic link, which Chasm doesn't support.")
    } else if refused.ends_with(" is not a folder") {
        format!("{folder} is a file.")
    } else if refused.ends_with(" belongs to another user") {
        format!("{folder} belongs to another user.")
    } else {
        format!("Other users could change a folder that Chasm needs on {host}.")
    }
}

impl Preflight {
    /// Why the Chasm on the server can't be updated from here, if the app
    /// didn't install it.
    pub fn foreign_install(&self) -> Option<SetupError> {
        let refused = self.refused.as_deref().filter(|r| is_foreign(r))?;
        let host = host_label(&self.destination);
        Some(SetupError::non_retryable(refusal_text(host, true, refused)).with_output(refused))
    }

    /// What setup would do next.
    pub(super) fn goal(&self) -> Goal {
        match self.installs() {
            Some(false) => Goal::Install,
            Some(true) => Goal::Update,
            None => Goal::Use,
        }
    }

    /// Everything that keeps the server from being used, a line for each,
    /// so that one repair is enough.
    pub fn blocking_issue(&self) -> Option<SetupError> {
        let host = host_label(&self.destination);
        if let Some(platform) = &self.platform
            && !platform.starts_with("linux-")
        {
            return Some(SetupError::non_retryable(format!(
                "Chasm runs only on Linux servers; {host} reports {platform}."
            )));
        }
        let installs = self.installs();
        if installs == Some(true)
            && let Some(foreign) = self.foreign_install()
        {
            return Some(foreign);
        }
        let mut lacks = Vec::new();
        let mut printed = Vec::new();
        let mut git_told = false;
        if let Some(is_update) = installs {
            for (why, line) in self.versions.missing(host, is_update) {
                git_told |= line == self.versions.git;
                lacks.push(why);
                printed.push(line);
            }
            if let Some(refused) = &self.refused {
                lacks.push(refusal_text(host, is_update, refused));
                printed.push(refused.clone());
            }
        }
        if let CheckResult::Failed { detail } = &self.systemd_user {
            lacks.push(format!(
                "Agents would stop when you disconnect because systemd user services aren't available on {host} ({detail})."
            ));
        }
        // The installer turns it on.
        if let CheckResult::Failed { .. } = &self.linger
            && installs.is_none()
        {
            lacks.push(self.linger_issue());
        }
        if let CheckResult::Failed { .. } = &self.git
            && !git_told
        {
            lacks.push(format!("Git isn't installed on {host}."));
        }
        if lacks.is_empty() {
            return None;
        }
        Some(SetupError {
            retryable: installs.is_none() || !self.versions.is_musl(),
            ..SetupError::new(lacks.join("\n")).with_output(&printed.join("\n"))
        })
    }

    /// What to do about lingering that is off and that Chasm couldn't or
    /// doesn't turn on.
    pub(super) fn linger_issue(&self) -> String {
        let host = host_label(&self.destination);
        let account = &self.account;
        format!(
            "Agents would stop when you disconnect, because lingering is off for {account} on {host}. Run `sudo loginctl enable-linger {account}` on {host}, then retry."
        )
    }

    /// Whether setup goes on to install Chasm on the server
    /// (`Some(false)`) or update it (`Some(true)`).
    pub(super) fn installs(&self) -> Option<bool> {
        match &self.installation {
            InstallationStatus::Missing => Some(false),
            InstallationStatus::Compatible(status)
            | InstallationStatus::ProtocolMismatch(status)
                if classify_protocol_skew(status) == Some(SkewKind::ServerOlder)
                    && may_push_headless(status) =>
            {
                Some(true)
            }
            _ => None,
        }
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

/// Whether what `found` says is installed on `target` may be uninstalled:
/// the headless install of its channel, run by its service, on the server
/// whose store is `store_id`. `Ok(false)` if nothing is installed.
pub fn may_uninstall(
    found: &InstallationStatus,
    target: &SetupTarget,
    store_id: &str,
) -> Result<(), SetupError> {
    let host = target.host_label();
    let refuse = |why: String| Err(SetupError::non_retryable(why));
    let status = match found {
        InstallationStatus::Missing => return refuse(format!("Chasm wasn't found on {host}.")),
        InstallationStatus::Broken { detail } => return refuse(detail.clone()),
        InstallationStatus::Stopped(_) => {
            return refuse(format!(
                "Chasm isn't running on {host}, so this app can't confirm it's the server it paired with."
            ));
        }
        InstallationStatus::Compatible(status) | InstallationStatus::ProtocolMismatch(status) => {
            status
        }
    };
    if status.channel != target.channel || status.store_id.as_deref() != Some(store_id) {
        return refuse(format!(
            "Couldn't confirm that {host} is the server this app paired with."
        ));
    }
    if status.headless != Some(true) {
        return refuse(format!(
            "Chasm on {host} wasn't installed from here. Uninstall it there."
        ));
    }
    if status.service_state.as_deref() != Some("active") {
        return refuse(format!(
            "Chasm on {host} isn't run by its background service. Uninstall it there."
        ));
    }
    Ok(())
}

/// Whether an older server may be replaced with the headless build over
/// SSH: never when its `chasm` belongs to a desktop install, which updates
/// through its own app.
pub fn may_push_headless(status: &BridgeStatus) -> bool {
    status.headless != Some(false)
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
            "curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | {env} bash"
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
}

/// Errors produced by [`ServerRunner`] steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupError {
    pub message: String,
    pub retryable: bool,
    /// What the user can run in a terminal to put it right.
    pub command: Option<String>,
    /// What SSH printed, to show as it is.
    pub output: Option<String>,
}

impl SetupError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            command: None,
            output: None,
        }
    }

    pub fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            ..Self::new(message)
        }
    }

    /// Why the `ssh` that exited with `code` and printed `stderr` couldn't
    /// run a check on `target`.
    pub fn ssh(target: &SetupTarget, code: i32, stderr: &str) -> Self {
        let host = target.host_label();
        let connect = || format!("ssh {}", shell_quote(&target.destination));
        // `ssh` exits with 255 for its own failures, and with the remote
        // command's status otherwise.
        let failure = (code == 255).then(|| SshFailure::of(stderr)).flatten();
        let (message, command) = match failure {
            Some(SshFailure::UnknownHostKey) => (
                format!(
                    "This computer doesn't know {host}'s key yet. Connect once in a terminal and accept it."
                ),
                Some(connect()),
            ),
            Some(SshFailure::HostKeyChanged { host: known }) => (
                format!(
                    "{host} has a different host key than before. If you know why, for example because you reinstalled it, replace the old key."
                ),
                known
                    .map(|known| format!("ssh-keygen -R {} && {}", shell_quote(&known), connect())),
            ),
            Some(SshFailure::KeyRefused) => (
                format!(
                    "{host} didn't accept your SSH key. If the key has a passphrase, unlock it first. Password login isn't supported."
                ),
                Some("ssh-add".to_owned()),
            ),
            Some(SshFailure::PasswordOnly) => (
                format!(
                    "{host} only accepts a password, which Chasm doesn't support. Turn on key login on {host}."
                ),
                None,
            ),
            Some(SshFailure::Unreachable) => (
                format!("Couldn't reach {host}. Check the address and that the server is on."),
                None,
            ),
            None if code == 255 => (format!("Couldn't connect to {host} over SSH."), None),
            None => (
                format!("Couldn't check {host}: SSH exited with status {code}."),
                None,
            ),
        };
        Self {
            command,
            ..Self::new(message)
        }
        .with_output(stderr)
    }

    /// The error with what SSH printed, if it printed anything.
    pub fn with_output(mut self, stderr: &str) -> Self {
        let output = stderr.replace('\r', "");
        let output = output.trim();
        self.output = (!output.is_empty()).then(|| output.to_owned());
        self
    }

    /// The error of an update that ended before it changed the server, where
    /// Chasm runs.
    pub fn nothing_changed(mut self) -> Self {
        self.message = format!("{} The previous version still runs.", self.message);
        self
    }

    /// The message with SSH's own output, for a place that shows one text.
    pub fn detail(&self) -> String {
        match &self.output {
            Some(output) => format!("{}\n{output}", self.message),
            None => self.message.clone(),
        }
    }
}

/// Injectable backend for SSH preflight, guided install, update, and rollback.
pub trait ServerRunner: Send + Sync + 'static {
    /// The published release this app runs, which it can install on a
    /// server. `None` for a development build, which has none.
    fn release(&self) -> Option<Build> {
        None
    }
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
    /// Uninstalls `target`'s channel from the server whose store is
    /// `store_id`, ending its agents. Keeps its data. Succeeds if Chasm
    /// is already gone.
    fn uninstall(&self, target: &SetupTarget, store_id: &str) -> Result<(), SetupError>;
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

/// What setup was about to do when something held it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// Reaching the server over SSH.
    Connect,
    Install,
    Update,
    /// Using the Chasm that is on the server.
    Use,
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
        error: SetupError,
        /// What the server is held back from.
        goal: Goal,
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
            Self::PreflightBlocked { target, goal, .. } => {
                let host = target.host_label();
                match goal {
                    Goal::Connect => format!("Can't connect to {host}"),
                    Goal::Install => format!("Can't install Chasm on {host}"),
                    Goal::Update => format!("Can't update Chasm on {host}"),
                    Goal::Use => format!("Can't use Chasm on {host}"),
                }
            }
            Self::ProtocolSkew {
                target,
                kind,
                status,
                ..
            } => match kind {
                SkewKind::ServerOlder if !may_push_headless(status) => {
                    format!("Update Chasm on {}", target.host_label())
                }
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

    #[cfg(any(test, feature = "test-support"))]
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
    Complete(ServerId),
}

/// The status a Settings row shows for a registered host, with what the
/// registry is doing about its version.
pub fn server_status_label(
    host_status: &crate::hosts::HostStatus,
    update: &crate::hosts::RemoteUpdate,
    pending_launches: usize,
) -> (&'static str, gpui::Rgba) {
    use crate::hosts::{HostStatus, UpdateHint};
    match host_status {
        HostStatus::ExplicitlyDisconnected => ("Disconnected", style::muted()),
        HostStatus::IdentityMismatch(_) => ("Identity mismatch", style::fail()),
        _ if update.is_updating() => ("Updating…", style::wait()),
        HostStatus::Ready if matches!(update.hint(), UpdateHint::Failed(_)) => {
            ("Connected · update failed", style::fail())
        }
        HostStatus::Ready => ("Connected", style::run()),
        // Rather than only that it is away.
        HostStatus::Unavailable | HostStatus::Connecting | HostStatus::Synchronizing
            if matches!(update.hint(), UpdateHint::Failed(_)) =>
        {
            ("Update failed", style::fail())
        }
        HostStatus::InUse => ("In use elsewhere", style::wait()),
        HostStatus::Incompatible(_) => match update.hint() {
            UpdateHint::Failed(_) => ("Update failed", style::fail()),
            UpdateHint::ThisApp => ("Update this app", style::wait()),
            UpdateHint::RemoteDesktop => ("Update on server", style::wait()),
            UpdateHint::Blocked(_) => ("Update needed", style::wait()),
            UpdateHint::Updating | UpdateHint::Needed => ("Update available", style::wait()),
        },
        HostStatus::CrashLoop { .. } => ("Needs setup", style::fail()),
        HostStatus::Connecting | HostStatus::Synchronizing => ("Connecting…", style::wait()),
        HostStatus::Unavailable if pending_launches > 0 => {
            ("Offline · pending launch", style::wait())
        }
        HostStatus::Unavailable => ("Offline", style::wait()),
    }
}
