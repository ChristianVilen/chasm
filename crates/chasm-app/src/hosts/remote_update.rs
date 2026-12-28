//! Keeping Chasm-managed headless servers on this app's release.
//!
//! When a remote daemon refuses this app's protocol, or welcomes it but is of
//! an earlier release, the registry asks the server what it runs (`chasm
//! bridge --status`, through the setup preflight). An older headless install
//! is updated over SSH with this build's own release and reconnected; its
//! agents and terminals keep running. Anything else is only described: an
//! update never goes backwards, never replaces a desktop app, and never
//! touches a server whose store isn't the one this app paired with.
//!
//! A server that welcomed the app stays in use while it is checked and
//! updated. A development build has no release to install, so it updates
//! only servers it can't talk to.
//!
//! An automatic update runs at most once per server, remote build and
//! desktop build, so a failing install isn't repeated; an explicit Retry
//! runs it again.

use std::collections::HashSet;
use std::sync::Arc;

use chasm_client::Incompatible;
use chasm_client::bridge::BridgeStatus;
use chasm_protocol::Refusal;
use chasm_update::headless::platform_for;
use chasm_update::version::Build;
use gpui::{AppContext as _, Context};

use super::{HostChange, HostId, HostRegistry, HostStatus, ServerId, ServerRecord};
use crate::servers::{
    InstallationStatus, Preflight, ServerRunner, SetupError, SetupTarget, SkewKind,
    classify_protocol_skew, may_push_headless,
};

/// What the registry is doing about a server's version, for the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RemoteUpdatePhase {
    #[default]
    Idle,
    Updating {
        detail: String,
    },
    /// The last update failed, or an explicit one couldn't check the
    /// server. Nothing retries it automatically for the same builds.
    Failed {
        detail: String,
    },
    /// The server can't be updated from here, for this reason: another
    /// store answers, its architecture has no build, or it is newer.
    Blocked {
        detail: String,
    },
}

/// One server's update state, kept for the app's lifetime only.
#[derive(Clone, Debug, Default)]
pub struct RemoteUpdate {
    phase: RemoteUpdatePhase,
    /// From the latest probe: whether the server's `chasm` is a headless
    /// install.
    headless: Option<bool>,
    /// From the latest probe: which side is older, `None` once the
    /// protocols match.
    skew: Option<SkewKind>,
    attempted: HashSet<AttemptKey>,
    /// The last install failed after its check confirmed the server's store,
    /// so a server that no longer answers may be installed on again.
    failed_install: bool,
    /// The operation whose result is awaited; any other is stale.
    in_flight: Option<u64>,
}

/// How the UI describes a server that refuses this app's protocol, or whose
/// update failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateHint {
    /// An update is installing.
    Updating,
    /// The server needs updating; Update installs it.
    Needed,
    /// The server is newer: this app needs updating.
    ThisApp,
    /// The server runs the desktop app, which updates itself.
    RemoteDesktop,
    Failed(String),
    /// Nothing can be installed, for this reason.
    Blocked(String),
}

impl RemoteUpdate {
    #[cfg(test)]
    pub fn failed(detail: &str) -> Self {
        Self {
            phase: RemoteUpdatePhase::Failed {
                detail: detail.into(),
            },
            ..Self::default()
        }
    }

    pub fn phase(&self) -> &RemoteUpdatePhase {
        &self.phase
    }

    /// Whether the server's `chasm` is a desktop install, which is never
    /// replaced over SSH.
    pub fn is_desktop(&self) -> bool {
        self.headless == Some(false)
    }

    pub fn is_updating(&self) -> bool {
        matches!(self.phase, RemoteUpdatePhase::Updating { .. })
    }

    /// Whether a check or install is running, automatic ones included.
    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub(super) fn skew(&self) -> Option<SkewKind> {
        self.skew
    }

    pub fn hint(&self) -> UpdateHint {
        let elsewhere = match self.skew {
            Some(SkewKind::DesktopOlder) => Some(UpdateHint::ThisApp),
            Some(SkewKind::ServerOlder) if self.is_desktop() => Some(UpdateHint::RemoteDesktop),
            _ => None,
        };
        match &self.phase {
            RemoteUpdatePhase::Updating { .. } => UpdateHint::Updating,
            RemoteUpdatePhase::Failed { detail } => UpdateHint::Failed(detail.clone()),
            RemoteUpdatePhase::Blocked { detail } => {
                elsewhere.unwrap_or_else(|| UpdateHint::Blocked(detail.clone()))
            }
            RemoteUpdatePhase::Idle => elsewhere.unwrap_or(UpdateHint::Needed),
        }
    }
}

/// The builds an automatic update was tried for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct AttemptKey {
    remote_protocol: Option<u16>,
    remote_build: Option<String>,
    desktop_build: &'static str,
}

impl AttemptKey {
    fn of(status: &BridgeStatus) -> Self {
        Self {
            remote_protocol: status.daemon_protocol.or(status.protocol_max),
            remote_build: status.build_id.clone(),
            desktop_build: chasm_build::BUILD_ID,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Trigger {
    /// The host just started refusing this app's protocol, or welcomed it
    /// while of an earlier release.
    Automatic,
    /// The user asked: no attempt history or preference holds it back.
    Explicit,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Install(AttemptKey),
    /// The server speaks this app's protocol now: connect again, once per
    /// server build when automatic.
    Reconnect(AttemptKey),
    /// Leave it to the user without a message; the probe's findings say
    /// enough.
    Hold,
    /// Nothing can be installed, for this reason.
    Refuse(String),
}

/// Which side `status`'s server needs updating on. `older_build`: the
/// daemon refused this app's build as older than its own. A server whose
/// release is newer than this build's is never downgraded, whatever its
/// protocol.
pub(super) fn skew_of(status: &BridgeStatus, older_build: bool) -> Option<SkewKind> {
    if older_build || newer_release(status.build_id.as_deref(), chasm_build::BUILD_ID) {
        return Some(SkewKind::DesktopOlder);
    }
    classify_protocol_skew(status)
}

/// Whether `ours`, the release this app can install, replaces a server's
/// build. It must also be a later build, or the server's chasmd wouldn't
/// give way to it.
pub(crate) fn is_outdated(build_id: &str, build_seq: u64, ours: Option<&Build>) -> bool {
    matches!((Build::parse(build_id, build_seq), ours), (Some(theirs), Some(ours))
        if theirs.is_replaced_by(&ours.version, ours.build_seq))
}

/// Whether the build `theirs` is a later release than `ours`; unknown
/// when either isn't a version.
fn newer_release(theirs: Option<&str>, ours: &str) -> bool {
    let parse = chasm_update::version::parse_version;
    matches!((theirs.and_then(parse), parse(ours)), (Some(theirs), Some(ours))
        if theirs.cmp_precedence(&ours).is_gt())
}

/// What to do about `record`'s server, which reported `status`, after
/// this app's connection was refused (`older_build`: as an older build) or
/// found it `outdated`.
pub(super) fn decide(
    record: &ServerRecord,
    status: &BridgeStatus,
    older_build: bool,
    outdated: bool,
    trigger: Trigger,
    attempted: &HashSet<AttemptKey>,
) -> Decision {
    let name = &record.display_name;
    let automatic = trigger == Trigger::Automatic;
    if status.store_id.as_deref() != Some(record.store_id.as_str()) {
        return Decision::Refuse(format!(
            "Couldn't confirm that {name} is the server this app paired with, so Chasm left it alone."
        ));
    }
    let key = AttemptKey::of(status);
    let skew = skew_of(status, older_build);
    match skew.or(outdated.then_some(SkewKind::ServerOlder)) {
        None if automatic && attempted.contains(&key) => Decision::Hold,
        None => Decision::Reconnect(key),
        Some(SkewKind::DesktopOlder) => Decision::Refuse(format!(
            "{name} runs a newer Chasm. Update Chasm on this machine to connect."
        )),
        Some(SkewKind::Incompatible) => {
            Decision::Refuse(format!("Couldn't tell which Chasm version {name} runs."))
        }
        Some(SkewKind::ServerOlder) if !may_push_headless(status) => Decision::Refuse(format!(
            "{name} runs the Chasm desktop app. Update Chasm on {name} through that app."
        )),
        Some(SkewKind::ServerOlder) => {
            if automatic && (status.headless != Some(true) || attempted.contains(&key)) {
                return Decision::Hold;
            }
            match status.platform.as_deref() {
                Some(platform) if platform_for(platform).is_none() => Decision::Refuse(format!(
                    "Chasm publishes no server build for {platform}. Update Chasm on {name} by hand."
                )),
                _ => Decision::Install(key),
            }
        }
    }
}

/// Whether `status` is a daemon refusing this app's protocol or build,
/// which an update on one side may resolve.
pub(super) fn is_version_skew(status: &HostStatus) -> bool {
    matches!(
        status,
        HostStatus::Incompatible(
            Incompatible::Protocol(_)
                | Incompatible::Refused(Refusal::Protocol { .. } | Refusal::OlderBuild { .. })
        )
    )
}

/// Installs this build's release on `target` over SSH and checks the
/// server comes back as the store `expected_store_id`, speaking this app's
/// protocol. `runs`: Chasm is known to run there now. Blocks.
pub(super) fn install_update(
    runner: &dyn ServerRunner,
    target: &SetupTarget,
    expected_store_id: &str,
    runs: bool,
) -> Result<(), SetupError> {
    let receipt = (runner.copy_binaries(target, true))
        .map_err(|err| if runs { err.nothing_changed() } else { err })?;
    let result = runner
        .start_service(&receipt)
        .and_then(|()| runner.verify_service(&receipt))
        .and_then(|verified| {
            if verified.store_id == expected_store_id {
                Ok(())
            } else {
                Err(SetupError::non_retryable(format!(
                    "{} reports another store after the update; re-pair it from Settings → Servers.",
                    target.host_label()
                )))
            }
        });
    runner.cleanup_staging(&receipt);
    result
}

/// The status a preflight read from the server's `chasm bridge --status`.
fn probed_status(preflight: &Preflight) -> Option<&BridgeStatus> {
    match &preflight.installation {
        InstallationStatus::ProtocolMismatch(status)
        | InstallationStatus::Compatible(status)
        | InstallationStatus::Stopped(status) => Some(status),
        InstallationStatus::Missing | InstallationStatus::Broken { .. } => None,
    }
}

/// Whether an install that failed may be tried again on a server whose
/// chasmd, as `preflight` found, no longer answers and so can't tell its
/// store. The install itself checks the store once chasmd runs. `headless`:
/// how the server's `chasm` was installed, from the check before.
fn may_install_again(headless: Option<bool>, preflight: &Preflight) -> bool {
    match &preflight.installation {
        InstallationStatus::Stopped(status) => {
            status.headless == Some(true) && status.client_protocol <= chasm_protocol::PROTOCOL
        }
        InstallationStatus::Broken { .. } => headless == Some(true),
        InstallationStatus::Missing
        | InstallationStatus::Compatible(_)
        | InstallationStatus::ProtocolMismatch(_) => false,
    }
}

impl HostRegistry {
    /// The runner that reaches servers over SSH, `None` in tests that
    /// never should.
    pub fn server_runner(&self) -> Option<Arc<dyn ServerRunner>> {
        self.server_runner.clone()
    }

    #[cfg(test)]
    pub fn set_server_runner(&mut self, runner: Arc<dyn ServerRunner>) {
        self.server_runner = Some(runner);
    }

    /// Updates `id`'s server now, whatever its earlier attempts: Update and Retry. Still never a desktop install, a newer
    /// server or another store.
    pub fn update_remote(&mut self, id: &ServerId, cx: &mut Context<Self>) {
        self.start_remote_update(id, Trigger::Explicit, cx);
    }

    /// Records an update the setup sheet installed on `id`'s server and
    /// connects to it again.
    pub fn finish_manual_update(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(entry) = self.remotes.get_mut(id) {
            entry.remote_update.phase = RemoteUpdatePhase::Idle;
            entry.remote_update.skew = None;
        }
        self.reconnect_remote(id, cx)
    }

    /// Whether `id`'s server welcomed this app but runs an earlier release
    /// than the app can install.
    fn runs_outdated(&self, id: &ServerId, cx: &gpui::App) -> bool {
        let Some(ours) = self.server_runner.as_ref().and_then(|r| r.release()) else {
            return false;
        };
        self.remotes.get(id).is_some_and(|entry| {
            entry.status(cx).is_ready()
                && (entry.hub().read(cx).state().daemon_build())
                    .is_some_and(|(build_id, seq)| is_outdated(build_id, seq, Some(&ours)))
        })
    }

    /// Follows `id`'s connection from `previous` to `status`: a new version
    /// refusal or an outdated server starts an automatic update, and a
    /// ready connection to one that needs none ends what an update left
    /// behind.
    pub(super) fn remote_status_changed(
        &mut self,
        id: &ServerId,
        previous: &HostStatus,
        status: &HostStatus,
        cx: &mut Context<Self>,
    ) {
        let outdated = self.runs_outdated(id, cx);
        if status.is_ready()
            && !outdated
            && let Some(entry) = self.remotes.get_mut(id)
            && !entry.remote_update.is_updating()
        {
            entry.remote_update.phase = RemoteUpdatePhase::Idle;
            entry.remote_update.skew = None;
        }
        if outdated || (is_version_skew(status) && !is_version_skew(previous)) {
            self.start_remote_update(id, Trigger::Automatic, cx);
        }
    }

    fn start_remote_update(&mut self, id: &ServerId, trigger: Trigger, cx: &mut Context<Self>) {
        let Some(runner) = self.server_runner.clone() else {
            return;
        };
        let outdated = self.runs_outdated(id, cx);
        let Some(entry) = self.remotes.get(id) else {
            return;
        };
        let Some(record) = entry.record.clone() else {
            return;
        };
        if record.explicitly_disconnected
            || entry.remote_update.in_flight.is_some()
            || entry.uninstall.is_running()
            || !(outdated
                || is_version_skew(&entry.status(cx))
                || (trigger == Trigger::Explicit && entry.remote_update.failed_install))
        {
            return;
        }
        // What was found for these builds holds, so each new connection to
        // a server that can't be updated doesn't check it again.
        if outdated
            && trigger == Trigger::Automatic
            && let Some((build_id, _)) = entry.hub().read(cx).state().daemon_build()
            && (entry.remote_update.attempted.iter())
                .any(|key| key.remote_build.as_deref() == Some(build_id))
        {
            return;
        }
        self.next_update_op += 1;
        let op = self.next_update_op;
        let entry = self.remotes.get_mut(id).expect("checked above");
        entry.remote_update.in_flight = Some(op);
        if trigger == Trigger::Explicit {
            entry.remote_update.phase = RemoteUpdatePhase::Updating {
                detail: format!("Checking {}…", record.display_name),
            };
        }
        let mut target = SetupTarget::new(record.destination, record.channel);
        target.remote_bin = record.remote_bin;
        let probe = cx.background_spawn(async move { runner.preflight(&target) });
        let server = id.clone();
        cx.spawn(async move |this, cx| {
            let result = probe.await;
            this.update(cx, |this, cx| {
                this.finish_probe(&server, op, trigger, result, cx);
            })
            .ok();
        })
        .detach();
        self.notify_update(id, cx);
    }

    fn finish_probe(
        &mut self,
        id: &ServerId,
        op: u64,
        trigger: Trigger,
        result: Result<Preflight, SetupError>,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.server_runner.clone() else {
            return;
        };
        let Some(entry) = self.remotes.get_mut(id) else {
            return;
        };
        if entry.remote_update.in_flight != Some(op) {
            return;
        }
        let Some(record) = entry.record.clone() else {
            return;
        };
        let hub_status = HostStatus::from_hub(entry.hub().read(cx));
        let still_skewed = is_version_skew(&hub_status);
        let older_build = matches!(
            hub_status,
            HostStatus::Incompatible(Incompatible::Refused(Refusal::OlderBuild { .. }))
        );
        let state = &mut entry.remote_update;
        state.in_flight = None;
        let explicit = trigger == Trigger::Explicit;
        // An automatic check that can't reach the server leaves what the
        // user last saw.
        let fail = |state: &mut RemoteUpdate, detail: String| {
            if explicit {
                state.phase = RemoteUpdatePhase::Failed { detail };
            }
        };
        let name = record.display_name.clone();
        let preflight = match result {
            Ok(preflight) => preflight,
            Err(err) => {
                fail(state, format!("Couldn't check {name}: {}", err.detail()));
                return self.notify_update(id, cx);
            }
        };
        if explicit && state.failed_install && may_install_again(state.headless, &preflight) {
            state.in_flight = Some(op);
            state.phase = RemoteUpdatePhase::Updating {
                detail: format!("Updating {name}…"),
            };
            let target = SetupTarget {
                destination: record.destination.clone(),
                channel: record.channel.clone(),
                remote_bin: preflight.remote_bin.clone().or(record.remote_bin.clone()),
                platform: preflight.platform.clone(),
            };
            self.install_on(id, op, runner, target, record.store_id, false, cx);
            return self.notify_update(id, cx);
        }
        let Some(status) = probed_status(&preflight) else {
            fail(state, format!("Couldn't check which Chasm {name} runs."));
            return self.notify_update(id, cx);
        };
        state.headless = status.headless;
        state.skew = skew_of(status, older_build);
        // A server whose update just failed may not be connected yet.
        let still_skewed =
            still_skewed || (explicit && state.failed_install && state.skew.is_some());
        // The server just told what it runs, whether or not the connection
        // holds at this moment.
        let outdated = !still_skewed
            && !matches!(hub_status, HostStatus::IdentityMismatch(_))
            && (status.build_id.as_deref().zip(status.build_seq))
                .is_some_and(|(id, seq)| is_outdated(id, seq, runner.release().as_ref()));
        if record.explicitly_disconnected || !(still_skewed || outdated) {
            state.phase = RemoteUpdatePhase::Idle;
            return self.notify_update(id, cx);
        }
        let mut status = status.clone();
        if status.platform.is_none() {
            status.platform = preflight.platform.clone();
        }
        let decision = decide(
            &record,
            &status,
            older_build,
            outdated,
            trigger,
            &state.attempted,
        );
        if outdated {
            state.attempted.insert(AttemptKey::of(&status));
        }
        let decision = match (decision, preflight.foreign_install()) {
            (Decision::Install(_), Some(foreign)) => Decision::Refuse(foreign.detail()),
            (decision, _) => decision,
        };
        match decision {
            Decision::Install(key) => {
                state.attempted.insert(key);
                state.in_flight = Some(op);
                state.phase = RemoteUpdatePhase::Updating {
                    detail: format!("Updating {name}…"),
                };
                let target = SetupTarget {
                    destination: record.destination.clone(),
                    channel: record.channel.clone(),
                    remote_bin: preflight.remote_bin.clone().or(record.remote_bin.clone()),
                    platform: status.platform,
                };
                self.install_on(id, op, runner, target, record.store_id, true, cx);
            }
            Decision::Reconnect(key) => {
                if !explicit {
                    state.attempted.insert(key);
                }
                state.phase = RemoteUpdatePhase::Idle;
                let _ = self.reconnect_remote(id, cx);
            }
            Decision::Hold => {
                if explicit {
                    state.phase = RemoteUpdatePhase::Idle;
                }
            }
            // Nothing keeps this one from being used.
            Decision::Refuse(_) if outdated => state.phase = RemoteUpdatePhase::Idle,
            Decision::Refuse(detail) => state.phase = RemoteUpdatePhase::Blocked { detail },
        }
        self.notify_update(id, cx);
    }

    /// Installs on `target`, `id`'s server, as operation `op`. `runs`: as
    /// for [`install_update`].
    #[allow(clippy::too_many_arguments)]
    fn install_on(
        &self,
        id: &ServerId,
        op: u64,
        runner: Arc<dyn ServerRunner>,
        target: SetupTarget,
        store_id: String,
        runs: bool,
        cx: &mut Context<Self>,
    ) {
        let install = cx.background_spawn(async move {
            install_update(runner.as_ref(), &target, &store_id, runs)
        });
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let result = install.await;
            this.update(cx, |this, cx| this.finish_install(&id, op, result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_install(
        &mut self,
        id: &ServerId,
        op: u64,
        result: Result<(), SetupError>,
        cx: &mut Context<Self>,
    ) {
        let outdated = self.runs_outdated(id, cx);
        let Some(entry) = self.remotes.get_mut(id) else {
            return;
        };
        if entry.remote_update.in_flight != Some(op) {
            return;
        }
        let name = entry.display_name().to_owned();
        let updated = entry.status(cx).is_ready() && !outdated;
        let explicit_disconnect = entry
            .record
            .as_ref()
            .is_some_and(|r| r.explicitly_disconnected);
        let state = &mut entry.remote_update;
        state.in_flight = None;
        state.failed_install = false;
        match result {
            Ok(()) => {
                state.phase = RemoteUpdatePhase::Idle;
                state.skew = None;
                if !explicit_disconnect {
                    let _ = self.reconnect_remote(id, cx);
                }
            }
            // A later step failed, but the new build is what the app is
            // connected to.
            Err(_) if updated => state.phase = RemoteUpdatePhase::Idle,
            Err(err) => {
                state.failed_install = true;
                state.phase = RemoteUpdatePhase::Failed {
                    detail: format!("Couldn't update {name}: {}", err.detail()),
                };
            }
        }
        self.notify_update(id, cx);
    }

    pub(super) fn notify_update(&self, id: &ServerId, cx: &mut Context<Self>) {
        cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chasm_client::bridge::DaemonState;
    use chasm_client::{ConnState, Event};

    use super::*;
    use crate::servers::{CheckResult, InstallReceipt, VerifiedServer};

    const STORE: &str = "store-build";

    fn record() -> ServerRecord {
        ServerRecord::new(
            ServerId::parse("srv-build").unwrap(),
            "Build",
            "build",
            STORE,
            "stable",
        )
    }

    fn older() -> u16 {
        chasm_protocol::PROTOCOL - 1
    }

    fn status(protocol: u16, headless: Option<bool>) -> BridgeStatus {
        BridgeStatus {
            bridge_protocol: chasm_client::bridge::BRIDGE_PROTOCOL,
            channel: "stable".into(),
            daemon_state: DaemonState::Running,
            compatible: false,
            client_protocol: protocol,
            daemon_protocol: Some(protocol),
            protocol_min: Some(protocol),
            protocol_max: Some(protocol),
            store_id: Some(STORE.into()),
            instance: Some("inst-1".into()),
            build_id: Some("0.1.0".into()),
            build_seq: Some(1),
            phase: Some("ready".into()),
            scheduler_enabled: Some(true),
            refusal: None,
            service_state: Some("active".into()),
            error: None,
            hostname: Some("build".into()),
            platform: Some("linux-x86_64".into()),
            headless,
        }
    }

    #[test]
    fn only_an_older_headless_server_is_updated_automatically() {
        let rec = record();
        let none = HashSet::new();
        let auto = Trigger::Automatic;
        let explicit = Trigger::Explicit;
        let headless = status(older(), Some(true));
        let Decision::Install(key) = decide(&rec, &headless, false, false, auto, &none) else {
            panic!("an older headless server updates automatically");
        };

        // Once per build pair; explicit Retry ignores the history.
        let tried = HashSet::from([key]);
        assert_eq!(
            decide(&rec, &headless, false, false, auto, &tried),
            Decision::Hold
        );
        assert!(matches!(
            decide(&rec, &headless, false, false, explicit, &tried),
            Decision::Install(_)
        ));

        // An install of unknown kind: only on request.
        let unknown = status(older(), None);
        assert_eq!(
            decide(&rec, &unknown, false, false, auto, &none),
            Decision::Hold
        );
        assert!(matches!(
            decide(&rec, &unknown, false, false, explicit, &none),
            Decision::Install(_)
        ));

        // Never a desktop install, a newer server, or another store.
        for trigger in [auto, explicit] {
            let desktop = status(older(), Some(false));
            assert!(matches!(
                decide(&rec, &desktop, false, false, trigger, &none),
                Decision::Refuse(why) if why.contains("desktop app")
            ));
            let newer = status(chasm_protocol::PROTOCOL + 1, Some(true));
            assert!(matches!(
                decide(&rec, &newer, false, false, trigger, &none),
                Decision::Refuse(why) if why.contains("Update Chasm on this machine")
            ));
            let mut other = status(older(), Some(true));
            other.store_id = Some("store-evil".into());
            assert!(matches!(
                decide(&rec, &other, false, false, trigger, &none),
                Decision::Refuse(_)
            ));
            let mut arm = status(older(), Some(true));
            arm.platform = Some("linux-riscv64".into());
            assert!(matches!(
                decide(&rec, &arm, false, false, trigger, &none),
                Decision::Refuse(why) if why.contains("linux-riscv64")
            ));
        }

        // Matching protocols: connect again, once per server build when
        // automatic.
        let current = status(chasm_protocol::PROTOCOL, Some(true));
        let Decision::Reconnect(key) = decide(&rec, &current, false, false, auto, &none) else {
            panic!("a server updated elsewhere is connected to again");
        };
        let tried = HashSet::from([key]);
        assert_eq!(
            decide(&rec, &current, false, false, auto, &tried),
            Decision::Hold
        );
        assert!(matches!(
            decide(&rec, &current, false, false, explicit, &tried),
            Decision::Reconnect(_)
        ));
    }

    #[test]
    fn a_newer_server_build_is_never_replaced() {
        let rec = record();
        let none = HashSet::new();
        for trigger in [Trigger::Automatic, Trigger::Explicit] {
            // Refused as an older build, whatever the protocols.
            let same = status(chasm_protocol::PROTOCOL, Some(true));
            assert!(matches!(
                decide(&rec, &same, true, false, trigger, &none),
                Decision::Refuse(why) if why.contains("Update Chasm on this machine")
            ));
            // A later release than this app's, even on an older protocol.
            if chasm_update::version::parse_version(chasm_build::BUILD_ID).is_some() {
                let mut later = status(older(), Some(true));
                later.build_id = Some("999.0.0".into());
                assert_eq!(skew_of(&later, false), Some(SkewKind::DesktopOlder));
                assert!(matches!(
                    decide(&rec, &later, false, false, trigger, &none),
                    Decision::Refuse(_)
                ));
            }
        }
        assert!(newer_release(Some("0.4.0"), "0.3.0"));
        assert!(newer_release(Some("0.3.1+abc"), "0.3.0"));
        assert!(!newer_release(Some("0.3.0+abc"), "0.3.0"));
        assert!(!newer_release(Some("0.2.9"), "0.3.0"));
        assert!(!newer_release(Some("dev"), "0.3.0"));
        assert!(!newer_release(None, "0.3.0"));
        assert!(!newer_release(Some("0.4.0"), "check"));
    }

    #[test]
    fn version_skew_is_a_protocol_or_build_refusal() {
        assert!(is_version_skew(&HostStatus::Incompatible(
            Incompatible::Protocol(1)
        )));
        assert!(is_version_skew(&HostStatus::Incompatible(
            Incompatible::Refused(Refusal::OlderBuild { build_seq: 3 })
        )));
        assert!(!is_version_skew(&HostStatus::Incompatible(
            Incompatible::Refused(Refusal::UiLocked {})
        )));
        assert!(!is_version_skew(&HostStatus::ExplicitlyDisconnected));
    }

    /// A server reached through scripted SSH steps.
    struct FakeServer {
        status: Mutex<BridgeStatus>,
        fail_install: Mutex<bool>,
        fail_copy: Mutex<bool>,
        /// What the installer has against the server.
        refused: Mutex<Option<String>>,
        release: Mutex<Option<Build>>,
        fail_uninstall: Mutex<bool>,
        /// Its chasmd isn't running.
        stopped: Mutex<bool>,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeServer {
        fn new(status: BridgeStatus) -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(status),
                fail_install: Mutex::new(false),
                fail_copy: Mutex::new(false),
                refused: Mutex::new(None),
                release: Mutex::new(None),
                fail_uninstall: Mutex::new(false),
                stopped: Mutex::new(false),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }

        fn installs(&self) -> usize {
            self.calls().iter().filter(|c| **c == "copy").count()
        }
    }

    impl ServerRunner for FakeServer {
        fn release(&self) -> Option<Build> {
            self.release.lock().unwrap().clone()
        }

        fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError> {
            self.calls.lock().unwrap().push("preflight");
            Ok(Preflight {
                destination: target.destination.clone(),
                channel: target.channel.clone(),
                account: "dev".into(),
                platform: Some("linux-x86_64".into()),
                remote_bin: None,
                installation: {
                    let status = Box::new(self.status.lock().unwrap().clone());
                    match classify_protocol_skew(&status) {
                        _ if *self.stopped.lock().unwrap() => {
                            let mut found = BridgeStatus::unavailable(
                                "stable".into(),
                                DaemonState::NotRunning,
                                chasm_protocol::PROTOCOL,
                            );
                            found.headless = status.headless;
                            InstallationStatus::Stopped(Box::new(found))
                        }
                        Some(_) => InstallationStatus::ProtocolMismatch(status),
                        None => InstallationStatus::Compatible(status),
                    }
                },
                systemd_user: CheckResult::Ok,
                linger: CheckResult::Ok,
                git: CheckResult::Ok,
                versions: Default::default(),
                refused: self.refused.lock().unwrap().clone(),
            })
        }

        fn copy_binaries(
            &self,
            target: &SetupTarget,
            is_update: bool,
        ) -> Result<InstallReceipt, SetupError> {
            assert!(is_update);
            assert_eq!(target.platform.as_deref(), Some("linux-x86_64"));
            self.calls.lock().unwrap().push("copy");
            if *self.fail_copy.lock().unwrap() {
                return Err(SetupError::new("The connection was lost."));
            }
            Ok(InstallReceipt {
                target: target.clone(),
                staging_dir: "/tmp/s".into(),
                is_update,
            })
        }

        fn start_service(&self, _receipt: &InstallReceipt) -> Result<(), SetupError> {
            self.calls.lock().unwrap().push("start");
            if *self.fail_install.lock().unwrap() {
                Err(SetupError::new("systemctl failed"))
            } else {
                Ok(())
            }
        }

        fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError> {
            self.calls.lock().unwrap().push("verify");
            Ok(VerifiedServer {
                destination: receipt.target.destination.clone(),
                channel: receipt.target.channel.clone(),
                store_id: STORE.into(),
                remote_bin: None,
                display_name: "build".into(),
                hostname: None,
            })
        }

        fn rollback(&self, _receipt: &InstallReceipt) -> Result<(), String> {
            unreachable!("updates never roll back")
        }

        fn uninstall(&self, target: &SetupTarget, store_id: &str) -> Result<(), SetupError> {
            assert_eq!((target.channel.as_str(), store_id), ("test", STORE));
            self.calls.lock().unwrap().push("uninstall");
            if *self.fail_uninstall.lock().unwrap() {
                Err(SetupError::new("The uninstaller failed.").with_output("install: no bus\n"))
            } else {
                Ok(())
            }
        }

        fn cleanup_staging(&self, _receipt: &InstallReceipt) {
            self.calls.lock().unwrap().push("cleanup");
        }
    }

    #[gpui::test]
    fn a_server_is_forgotten_only_once_chasm_is_uninstalled(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(chasm_protocol::PROTOCOL, Some(true)));
        *server.fail_uninstall.lock().unwrap() = true;
        let mut record = record();
        record.channel = "test".into();
        let Fixture { reg, id, .. } = fixture(cx, &server, record);
        let start = |cx: &mut gpui::TestAppContext| {
            reg.update(cx, |r, cx| r.uninstall_remote(&id, cx)).unwrap();
            reg.read_with(cx, |r, _| assert!(r.remotes[&id].uninstall().is_running()));
            cx.run_until_parked();
        };
        start(cx);
        reg.read_with(cx, |r, _| {
            let crate::hosts::Uninstall::Failed(why) = r.remotes[&id].uninstall() else {
                panic!("the failure is kept with the server");
            };
            assert!(why.contains("install: no bus"), "{why}");
        });
        *server.fail_uninstall.lock().unwrap() = false;
        start(cx);
        reg.read_with(cx, |r, _| assert!(r.remotes.is_empty()));
        assert_eq!(server.calls(), ["uninstall", "uninstall"]);
    }

    #[gpui::test]
    fn another_channel_s_install_can_t_be_removed(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(chasm_protocol::PROTOCOL, Some(true)));
        let Fixture { reg, id, .. } = fixture(cx, &server, record());
        reg.update(cx, |r, cx| {
            assert!(!r.can_uninstall(&id));
            assert!(r.uninstall_remote(&id, cx).is_err());
        });
        cx.run_until_parked();
        assert!(server.calls().is_empty());
        reg.read_with(cx, |r, _| assert_eq!(r.remotes.len(), 1));
    }

    struct Fixture {
        reg: gpui::Entity<HostRegistry>,
        hub: gpui::Entity<crate::sync::SyncHub>,
        id: ServerId,
    }

    fn fixture(
        cx: &mut gpui::TestAppContext,
        server: &Arc<FakeServer>,
        record: ServerRecord,
    ) -> Fixture {
        let reg = cx.update(HostRegistry::init_offline);
        let id = record.id.clone();
        let runner: Arc<dyn ServerRunner> = server.clone();
        let handle = reg.update(cx, |r, cx| {
            r.set_server_runner(runner);
            r.attach_remote_offline(record, cx).unwrap()
        });
        Fixture {
            reg,
            hub: handle.hub().clone(),
            id,
        }
    }

    impl Fixture {
        fn set_conn(&self, cx: &mut gpui::TestAppContext, conn: ConnState) {
            self.hub
                .update(cx, |h, cx| h.apply_events(vec![Event::State(conn)], cx));
            cx.run_until_parked();
        }

        fn refuse(&self, cx: &mut gpui::TestAppContext) {
            self.set_conn(cx, ConnState::Incompatible(Incompatible::Protocol(older())));
        }

        fn update(&self, cx: &mut gpui::TestAppContext) -> RemoteUpdate {
            self.reg.read_with(cx, |r, _| {
                r.entry(&HostId::Remote(self.id.clone()))
                    .unwrap()
                    .remote_update()
                    .clone()
            })
        }
    }

    #[gpui::test]
    fn a_chasm_installed_by_hand_is_told_instead_of_updated(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), Some(true)));
        *server.refused.lock().unwrap() =
            Some("refusing to change an unrelated or modified installation: /x".into());
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(server.installs(), 0);
        let UpdateHint::Blocked(why) = f.update(cx).hint() else {
            panic!("{:?}", f.update(cx));
        };
        assert!(why.contains("wasn't installed by this app"), "{why}");
        assert!(why.contains("refusing to change"), "{why}");
    }

    #[gpui::test]
    fn a_failed_upload_says_that_the_old_version_still_runs(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), Some(true)));
        *server.fail_copy.lock().unwrap() = true;
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(server.installs(), 1);
        let UpdateHint::Failed(why) = f.update(cx).hint() else {
            panic!("{:?}", f.update(cx));
        };
        assert!(
            why.contains("The connection was lost. The previous version still runs."),
            "{why}"
        );
    }

    #[gpui::test]
    fn an_older_headless_server_is_updated_once(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), Some(true)));
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(
            server.calls(),
            vec!["preflight", "copy", "start", "verify", "cleanup"]
        );
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);

        // The same builds refusing again don't install again.
        f.set_conn(cx, ConnState::Connecting);
        f.refuse(cx);
        assert_eq!(server.installs(), 1);
    }

    /// A server the app talks to, of the release `build_id`, while the app
    /// is `ours`.
    fn talking(build_id: &str, headless: Option<bool>, ours: Option<Build>) -> Arc<FakeServer> {
        let mut status = status(chasm_protocol::PROTOCOL, headless);
        status.build_id = Some(build_id.into());
        status.build_seq = Some(10);
        let server = FakeServer::new(status);
        *server.release.lock().unwrap() = ours;
        server
    }

    impl Fixture {
        fn welcome(&self, cx: &mut gpui::TestAppContext, server: &FakeServer) {
            let status = server.status.lock().unwrap().clone();
            self.hub.update(cx, |h, cx| {
                h.apply_events(
                    vec![
                        Event::Welcome {
                            instance: "01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap(),
                            build_id: status.build_id.unwrap(),
                            build_seq: status.build_seq.unwrap(),
                            projection_epoch: 1,
                            phase: chasm_protocol::DaemonPhase::Ready {},
                            store_id: STORE.into(),
                        },
                        Event::State(ConnState::Ready),
                    ],
                    cx,
                )
            });
        }

        fn status(&self, cx: &mut gpui::TestAppContext) -> HostStatus {
            self.hub.read_with(cx, |h, _| HostStatus::from_hub(h))
        }
    }

    #[gpui::test]
    fn a_server_of_an_earlier_release_is_updated_while_in_use(cx: &mut gpui::TestAppContext) {
        let server = talking("0.0.3", Some(true), Build::parse("0.0.4", 11));
        let f = fixture(cx, &server, record());
        f.welcome(cx, &server);
        assert!(f.update(cx).is_busy());
        assert!(f.status(cx).is_ready(), "the check holds nothing up");
        cx.run_until_parked();
        assert_eq!(
            server.calls(),
            vec!["preflight", "copy", "start", "verify", "cleanup"]
        );
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);

        // One that is still of that build isn't checked or updated again.
        f.set_conn(cx, ConnState::Connecting);
        f.welcome(cx, &server);
        cx.run_until_parked();
        assert_eq!(server.calls().len(), 5);
    }

    #[gpui::test]
    fn a_failed_update_of_a_server_in_use_waits_for_retry(cx: &mut gpui::TestAppContext) {
        let server = talking("0.0.3", Some(true), Build::parse("0.0.4", 11));
        *server.fail_install.lock().unwrap() = true;
        let f = fixture(cx, &server, record());
        for _ in 0..2 {
            f.set_conn(cx, ConnState::Connecting);
            f.welcome(cx, &server);
            cx.run_until_parked();
            assert_eq!(server.installs(), 1);
            assert!(f.status(cx).is_ready());
            assert!(matches!(
                f.update(cx).hint(),
                UpdateHint::Failed(why) if why.contains("systemctl failed")
            ));
        }
        *server.fail_install.lock().unwrap() = false;
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 2);
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);
    }

    #[gpui::test]
    fn a_failed_update_that_left_the_server_offline_is_tried_again(cx: &mut gpui::TestAppContext) {
        let server = talking("0.0.3", Some(true), Build::parse("0.0.4", 11));
        *server.fail_install.lock().unwrap() = true;
        let f = fixture(cx, &server, record());
        f.welcome(cx, &server);
        cx.run_until_parked();
        assert_eq!(server.installs(), 1);

        *server.stopped.lock().unwrap() = true;
        f.set_conn(cx, ConnState::Connecting);
        let shown = |cx: &mut gpui::TestAppContext| {
            let status = f.status(cx);
            crate::servers::server_status_label(&status, &f.update(cx), 0).0
        };
        assert_eq!(shown(cx), "Update failed");
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 2);
        assert_eq!(shown(cx), "Update failed");

        *server.fail_install.lock().unwrap() = false;
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 3);
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);

        // Without a failed install, a stopped server is left alone.
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 3);
    }

    #[gpui::test]
    fn a_retry_outlasts_a_dropped_connection(cx: &mut gpui::TestAppContext) {
        let server = talking("0.0.3", Some(true), Build::parse("0.0.4", 11));
        *server.fail_install.lock().unwrap() = true;
        let f = fixture(cx, &server, record());
        f.welcome(cx, &server);
        cx.run_until_parked();
        *server.fail_install.lock().unwrap() = false;
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        f.set_conn(cx, ConnState::Connecting);
        assert_eq!(server.installs(), 2);
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);
    }

    #[gpui::test]
    fn another_store_in_use_is_not_updated(cx: &mut gpui::TestAppContext) {
        let server = talking("0.0.3", Some(true), Build::parse("0.0.4", 11));
        server.status.lock().unwrap().store_id = Some("store-evil".into());
        let f = fixture(cx, &server, record());
        f.welcome(cx, &server);
        cx.run_until_parked();
        assert_eq!(server.calls(), vec!["preflight"]);
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);
    }

    #[gpui::test]
    fn a_server_in_use_that_needs_no_update_is_not_even_checked(cx: &mut gpui::TestAppContext) {
        for (theirs, ours) in [
            // The same release, or a later one.
            ("0.0.4", Build::parse("0.0.4", 11)),
            ("0.0.4+abc", Build::parse("0.0.4", 11)),
            ("0.4.0", Build::parse("0.0.4", 11)),
            // A build made after the release, which wouldn't give way to it.
            ("0.0.3+abc", Build::parse("0.0.4", 9)),
            ("dev", Build::parse("0.0.4", 11)),
            // The app is a development build.
            ("0.0.3", None),
        ] {
            let server = talking(theirs, Some(true), ours);
            let f = fixture(cx, &server, record());
            f.welcome(cx, &server);
            cx.run_until_parked();
            assert!(server.calls().is_empty(), "{theirs}");
        }
    }

    #[gpui::test]
    fn a_server_in_use_that_must_not_be_replaced_is_checked_once(cx: &mut gpui::TestAppContext) {
        for headless in [Some(false), None] {
            let server = talking("0.0.3", headless, Build::parse("0.0.4", 11));
            let f = fixture(cx, &server, record());
            for _ in 0..2 {
                f.set_conn(cx, ConnState::Connecting);
                f.welcome(cx, &server);
                cx.run_until_parked();
            }
            assert_eq!(server.calls(), vec!["preflight"], "{headless:?}");
        }
    }

    #[gpui::test]
    fn a_failed_update_waits_for_retry(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), Some(true)));
        *server.fail_install.lock().unwrap() = true;
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(server.installs(), 1);
        let update = f.update(cx);
        assert!(matches!(
            update.hint(),
            UpdateHint::Failed(why) if why.contains("systemctl failed")
        ));

        f.set_conn(cx, ConnState::Connecting);
        f.refuse(cx);
        assert_eq!(server.installs(), 1, "no retry loop");
        assert!(matches!(f.update(cx).hint(), UpdateHint::Failed(_)));

        *server.fail_install.lock().unwrap() = false;
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 2);
        assert_eq!(f.update(cx).phase(), &RemoteUpdatePhase::Idle);
    }

    #[gpui::test]
    fn servers_that_must_not_be_updated_are_left_alone(cx: &mut gpui::TestAppContext) {
        // A desktop install: a message, never an install, even on request.
        let server = FakeServer::new(status(older(), Some(false)));
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(f.update(cx).hint(), UpdateHint::RemoteDesktop);
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        // A refusal offers no Retry.
        assert_eq!(f.update(cx).hint(), UpdateHint::RemoteDesktop);
        assert_eq!(server.installs(), 0);

        // A newer server: this app needs updating.
        let server = FakeServer::new(status(chasm_protocol::PROTOCOL + 1, Some(true)));
        let f = fixture(cx, &server, record());
        f.set_conn(
            cx,
            ConnState::Incompatible(Incompatible::Protocol(chasm_protocol::PROTOCOL + 1)),
        );
        assert_eq!(f.update(cx).hint(), UpdateHint::ThisApp);
        assert_eq!(server.installs(), 0);

        // Another store answering at the address.
        let mut other = status(older(), Some(true));
        other.store_id = Some("store-evil".into());
        let server = FakeServer::new(other);
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(server.installs(), 0);
        assert!(matches!(
            f.update(cx).hint(),
            UpdateHint::Blocked(why) if why.contains("paired with")
        ));
    }

    #[gpui::test]
    fn an_older_app_build_is_told_to_update_itself(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(chasm_protocol::PROTOCOL, Some(true)));
        let f = fixture(cx, &server, record());
        f.set_conn(
            cx,
            ConnState::Incompatible(Incompatible::Refused(Refusal::OlderBuild { build_seq: 9 })),
        );
        assert_eq!(f.update(cx).hint(), UpdateHint::ThisApp);
        assert_eq!(server.installs(), 0);
    }

    #[gpui::test]
    fn the_update_waits_while_a_check_runs(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), None));
        let f = fixture(cx, &server, record());
        f.hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::State(ConnState::Incompatible(
                    Incompatible::Protocol(older()),
                ))],
                cx,
            )
        });
        assert!(f.update(cx).is_busy());
        cx.run_until_parked();
        assert!(!f.update(cx).is_busy());
        assert_eq!(server.installs(), 0);
    }

    #[gpui::test]
    fn an_unknown_install_waits_for_update(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), None));
        let f = fixture(cx, &server, record());
        f.refuse(cx);
        assert_eq!(server.calls(), vec!["preflight"]);
        assert_eq!(f.update(cx).hint(), UpdateHint::Needed);
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert_eq!(server.installs(), 1);
    }

    #[gpui::test]
    fn an_explicitly_disconnected_server_is_not_probed(cx: &mut gpui::TestAppContext) {
        let server = FakeServer::new(status(older(), Some(true)));
        let mut rec = record();
        rec.explicitly_disconnected = true;
        let f = fixture(cx, &server, rec);
        f.refuse(cx);
        f.reg.update(cx, |r, cx| r.update_remote(&f.id, cx));
        cx.run_until_parked();
        assert!(server.calls().is_empty());
    }
}
