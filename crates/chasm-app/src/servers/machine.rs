//! Pure state machine driving the Add Server / Install / Update workflow.

use chasm_client::bridge::{validate_destination, validate_store_id};

use super::types::{
    Goal, InstallMode, InstallReceipt, InstallStep, InstallationDetails, InstallationStatus,
    Preflight, SetupEffect, SetupError, SetupEvent, SetupPhase, SetupTarget, SkewKind, StepState,
    VerifiedServer, classify_protocol_skew, may_push_headless,
};
use crate::hosts::ServerId;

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
            SetupEvent::Connect { destination } => self.handle_connect(destination),
            SetupEvent::PreflightDone(result) => self.handle_preflight_done(result),
            SetupEvent::IdentityMismatchDetected {
                existing_id,
                display_name,
                expected_store_id,
                actual_store_id,
                remote_bin,
                pending_launches,
            } => self.handle_identity_mismatch(
                existing_id,
                display_name,
                expected_store_id,
                actual_store_id,
                remote_bin,
                pending_launches,
            ),
            SetupEvent::ConfirmRePair => self.handle_re_pair(false),
            SetupEvent::ConfirmAbandonAndRePair => self.handle_re_pair(true),
            SetupEvent::ToggleDetails => self.toggle_details(),
            SetupEvent::ToggleManual => self.toggle_manual(),
            SetupEvent::StartInstall => self.handle_start_install(),
            SetupEvent::StartUpdate => self.handle_start_update(),
            SetupEvent::Step1Done(res) => self.handle_step1_done(res),
            SetupEvent::Step2Done(res) => self.handle_step2_done(res),
            SetupEvent::Step3Done(res) => self.handle_step3_done(res),
            SetupEvent::Registered(res) => self.handle_registered(res),
            SetupEvent::RollbackFinished(result) => self.handle_rollback_finished(result),
            SetupEvent::Retry => self.handle_retry(),
            SetupEvent::Cancel => self.handle_cancel(),
            SetupEvent::Done => self.handle_done(),
        }
    }

    fn handle_connect(&mut self, destination: String) -> Vec<SetupEffect> {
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

    fn handle_preflight_done(&mut self, result: Result<Preflight, SetupError>) -> Vec<SetupEffect> {
        let SetupPhase::Checking { target } = self.phase.clone() else {
            return Vec::new();
        };
        match result {
            Err(err) => {
                self.phase = SetupPhase::PreflightBlocked {
                    target,
                    error: err,
                    goal: Goal::Connect,
                    manual_open: false,
                };
                Vec::new()
            }
            Ok(pf) => self.handle_preflight(target, pf),
        }
    }

    fn handle_identity_mismatch(
        &mut self,
        existing_id: ServerId,
        display_name: String,
        expected_store_id: String,
        actual_store_id: String,
        remote_bin: Option<String>,
        pending_launches: usize,
    ) -> Vec<SetupEffect> {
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

    fn handle_re_pair(&self, abandon_pending_launches: bool) -> Vec<SetupEffect> {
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
            abandon_pending_launches,
        }]
    }

    fn toggle_details(&mut self) -> Vec<SetupEffect> {
        if let SetupPhase::ConfirmInstall { details_open, .. } = &mut self.phase {
            *details_open = !*details_open;
        }
        Vec::new()
    }

    fn toggle_manual(&mut self) -> Vec<SetupEffect> {
        match &mut self.phase {
            SetupPhase::ConfirmInstall { manual_open, .. }
            | SetupPhase::PreflightBlocked { manual_open, .. } => {
                *manual_open = !*manual_open;
            }
            _ => {}
        }
        Vec::new()
    }

    fn begin_installing(
        &mut self,
        target: SetupTarget,
        mode: InstallMode,
        details: InstallationDetails,
    ) -> Vec<SetupEffect> {
        let is_update = matches!(mode, InstallMode::Update);
        let mut steps = InstallStep::initial_three();
        steps[0].state = StepState::Running;
        self.phase = SetupPhase::Installing {
            target: target.clone(),
            mode,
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
        vec![SetupEffect::RunCopyBinaries { target, is_update }]
    }

    fn handle_start_install(&mut self) -> Vec<SetupEffect> {
        let SetupPhase::ConfirmInstall {
            target, details, ..
        } = self.phase.clone()
        else {
            return Vec::new();
        };
        self.begin_installing(target, InstallMode::FreshInstall, details)
    }

    fn handle_start_update(&mut self) -> Vec<SetupEffect> {
        let SetupPhase::ProtocolSkew {
            target,
            status,
            kind: SkewKind::ServerOlder,
            ..
        } = self.phase.clone()
        else {
            return Vec::new();
        };
        // A desktop install updates through its own app; --headless would
        // replace it with a server-only one.
        if !may_push_headless(&status) {
            return Vec::new();
        }
        let details = InstallationDetails::for_target(target.account_hint(), &target.channel);
        self.begin_installing(target, InstallMode::Update, details)
    }

    fn handle_step1_done(&mut self, res: Result<InstallReceipt, SetupError>) -> Vec<SetupEffect> {
        let SetupPhase::Installing {
            mode,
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
                let err = match mode {
                    InstallMode::Update => err.nothing_changed(),
                    InstallMode::FreshInstall => err,
                };
                steps[0].state = StepState::Failed {
                    message: err.detail(),
                };
                *error = Some(err.detail());
                Vec::new()
            }
        }
    }

    fn handle_step2_done(&mut self, res: Result<(), SetupError>) -> Vec<SetupEffect> {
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
                    message: err.detail(),
                };
                *error = Some(err.detail());
                *rolling_back = true;
                vec![SetupEffect::Rollback(rec)]
            }
        }
    }

    fn handle_step3_done(&mut self, res: Result<VerifiedServer, SetupError>) -> Vec<SetupEffect> {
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

    fn handle_registered(&mut self, res: Result<ServerId, String>) -> Vec<SetupEffect> {
        match &mut self.phase {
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
            SetupPhase::Checking { .. } | SetupPhase::IdentityMismatch { .. } => match res {
                Ok(id) => vec![SetupEffect::Complete(id)],
                Err(msg) => {
                    let destination = match &self.phase {
                        SetupPhase::Checking { target }
                        | SetupPhase::IdentityMismatch { target, .. } => target.destination.clone(),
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
        }
    }

    fn handle_rollback_finished(&mut self, result: Result<(), String>) -> Vec<SetupEffect> {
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

    fn handle_retry(&mut self) -> Vec<SetupEffect> {
        match self.phase.clone() {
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
        }
    }

    fn handle_cancel(&mut self) -> Vec<SetupEffect> {
        match &self.phase {
            // Cancel from Install prompt returns to the destination field
            // with zero changes made.
            SetupPhase::ConfirmInstall { target, .. }
            | SetupPhase::PreflightBlocked { target, .. } => {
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
        }
    }

    fn handle_done(&self) -> Vec<SetupEffect> {
        if let SetupPhase::Installing {
            registered_id: Some(id),
            ..
        } = &self.phase
        {
            return vec![SetupEffect::Complete(id.clone())];
        }
        Vec::new()
    }

    fn handle_preflight(&mut self, target: SetupTarget, pf: Preflight) -> Vec<SetupEffect> {
        let mut target = target;
        if pf.remote_bin.is_some() {
            target.remote_bin = pf.remote_bin.clone();
        }
        if pf.platform.is_some() {
            target.platform = pf.platform.clone();
        }
        if let Some(issue) = pf.blocking_issue() {
            self.phase = SetupPhase::PreflightBlocked {
                target,
                error: issue,
                goal: pf.goal(),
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
                    error: SetupError::new(format!(
                        "Chasm is installed on {host}, but its background service isn't running. Start it with `systemctl --user start {unit}` on {host}, then retry."
                    )),
                    goal: Goal::Use,
                    manual_open: false,
                };
                Vec::new()
            }
            InstallationStatus::Broken { detail } => {
                self.phase = SetupPhase::PreflightBlocked {
                    target,
                    error: SetupError::new(detail),
                    goal: Goal::Use,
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
                        error: SetupError::new("The remote daemon didn't report a valid store ID."),
                        goal: Goal::Use,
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
