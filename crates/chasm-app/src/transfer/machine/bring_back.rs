//! **Bring changes back…**: [`BringBackMachine`].

use super::*;

#[derive(Clone, Debug)]
pub(crate) struct BringBackContext {
    pub server_id: ServerId,
    pub host_name: String,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub remote_project: ProjectId,
    pub remote_worktree: WorktreeRef,
    pub remote_branch: Option<String>,
    pub remote_agent_working: bool,
    /// Verified local destination project from `TransferOrigin`, when known.
    /// Never guessed by display name.
    pub local_project: Option<ProjectId>,
    pub local_project_name: String,
    /// Local Git projects with full paths, offered when no verified origin or
    /// unique confirmed pairing exists.
    pub local_projects: Vec<LocalGitProject>,
    /// Origin provenance from the remote worktree, if it started from a local
    /// snapshot (`departure_transfer_id`, `departure_tip`).
    pub origin: Option<TransferOrigin>,
    /// What its commits are listed since, on the server: the commit it left
    /// this machine at, else the branch it merges into.
    pub base: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReturnStage {
    PreparingRemote,
    StagingLocal,
    Downloading,
    ImportingLocal,
    CreatingWorktree,
}

impl ReturnStage {
    pub(crate) fn label(self, host: &str) -> String {
        match self {
            Self::PreparingRemote => format!("Preparing return bundle on {host}…"),
            Self::StagingLocal => {
                format!("Reserving space on {}…", crate::hosts::local_name_in_text())
            }
            Self::Downloading => format!("Downloading from {host}…"),
            Self::ImportingLocal => "Importing return bundle…".to_owned(),
            Self::CreatingWorktree => "Creating new review worktree…".to_owned(),
        }
    }
}

/// Active return phase for [`BringBackMachine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReturnPhase {
    Transfer(BundleTransfer),
    CreatingWorktree { manifest: TransferManifest },
}

impl ReturnPhase {
    pub(crate) fn stage(&self) -> ReturnStage {
        match self {
            Self::Transfer(transfer) => match transfer.phase {
                BundlePhase::Preparing => ReturnStage::PreparingRemote,
                BundlePhase::Staging { .. } => ReturnStage::StagingLocal,
                BundlePhase::Copying { .. } => ReturnStage::Downloading,
                BundlePhase::Importing { .. } => ReturnStage::ImportingLocal,
            },
            Self::CreatingWorktree { .. } => ReturnStage::CreatingWorktree,
        }
    }

    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::Transfer(transfer) => transfer.progress(),
            Self::CreatingWorktree { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BringBackState {
    /// Explicit local-repository picker shown when a remote worktree has no
    /// verified `TransferOrigin` or unique confirmed `RepoPairing`.
    PickingLocalRepo {
        filter: String,
        pairings_loading: bool,
        error: Option<String>,
    },
    Inspecting {
        mode: TransferMode,
        preview: Load<TransferPreview>,
        branch: BranchSelection,
        error: Option<String>,
    },
    Returning {
        mode: TransferMode,
        branch: String,
        transfer_id: TransferId,
        phase: ReturnPhase,
    },
    Done {
        local_worktree: WorktreeRef,
        branch: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum BringBackEvent {
    SetFilter(String),
    PairingsLoaded {
        op_gen: u64,
        result: Result<Vec<RepoPairing>, String>,
    },
    SelectLocalRepo {
        project: ProjectId,
    },
    ToggleIncludeUncommitted(bool),
    PreviewReady {
        op_gen: u64,
        result: Result<TransferPreview, String>,
    },
    LocalBranchesReady {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    SetBranch(String),
    Confirm {
        transfer_id: TransferId,
    },
    Prepared {
        op_gen: u64,
        result: Result<(Box<TransferRecord>, TransferManifest), TransferFailure>,
    },
    StageBegan {
        op_gen: u64,
        result: Result<(), String>,
    },
    DownloadProgress {
        op_gen: u64,
        bytes: u64,
    },
    DownloadFinished {
        op_gen: u64,
        result: Result<(), String>,
    },
    Imported {
        op_gen: u64,
        result: Result<(), String>,
    },
    WorktreeCreated {
        op_gen: u64,
        result: Result<TransferRecord, String>,
    },
    Cancel,
}

#[derive(Clone, Debug)]
pub(crate) struct BringBackMachine {
    pub ctx: BringBackContext,
    pub state: BringBackState,
    pub op_gen: u64,
    /// Latched when any `WorkingTree` preview observed uncommitted remote edits
    /// so toggling to `CommittedOnly` does not hide the checkbox.
    pub had_uncommitted: bool,
}

impl BringBackMachine {
    pub(crate) fn new(ctx: BringBackContext) -> (Self, Vec<Effect>) {
        if ctx.local_project.is_some() {
            let mut this = Self {
                ctx,
                state: BringBackState::PickingLocalRepo {
                    filter: String::new(),
                    pairings_loading: false,
                    error: None,
                },
                op_gen: 0,
                had_uncommitted: false,
            };
            let effects = this.enter_inspecting();
            return (this, effects);
        }
        let check_pairings = !ctx.dest_store_id.is_empty() && !ctx.dest_channel.is_empty();
        let effects = if check_pairings {
            vec![Effect::FetchLocal {
                op_gen: 1,
                query: TransferFetch::ListPairings {
                    source_project: None,
                    dest_store_id: Some(ctx.dest_store_id.clone()),
                    dest_channel: Some(ctx.dest_channel.clone()),
                },
            }]
        } else {
            Vec::new()
        };
        let this = Self {
            ctx,
            state: BringBackState::PickingLocalRepo {
                filter: String::new(),
                pairings_loading: check_pairings,
                error: None,
            },
            op_gen: 1,
            had_uncommitted: false,
        };
        (this, effects)
    }

    pub(crate) fn handle_reply(&mut self, reply: RunnerReply) -> Vec<Effect> {
        let event = match reply {
            RunnerReply::Pairings { op_gen, result } => {
                BringBackEvent::PairingsLoaded { op_gen, result }
            }
            RunnerReply::Preview { op_gen, result } => {
                BringBackEvent::PreviewReady { op_gen, result }
            }
            RunnerReply::Branches { op_gen, result } => {
                BringBackEvent::LocalBranchesReady { op_gen, result }
            }
            RunnerReply::ActionCompleted {
                op_gen,
                purpose,
                result,
            } => match purpose {
                ActionPurpose::Prepare => BringBackEvent::Prepared {
                    op_gen,
                    result: expect_prepared(result),
                },
                ActionPurpose::Stage => BringBackEvent::StageBegan {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::Import => BringBackEvent::Imported {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::CreateReview => BringBackEvent::WorktreeCreated {
                    op_gen,
                    result: expect_updated(result).map(|b| *b),
                },
                ActionPurpose::ConfirmLocalPairing
                | ActionPurpose::ConfirmRemotePairing
                | ActionPurpose::Finalize
                | ActionPurpose::Discard => return Vec::new(),
            },
            RunnerReply::BundleProgress { op_gen, bytes } => {
                BringBackEvent::DownloadProgress { op_gen, bytes }
            }
            RunnerReply::BundleFinished { op_gen, result } => BringBackEvent::DownloadFinished {
                op_gen,
                result: result.map_err(TransferFailure::into_message),
            },
            _ => return Vec::new(),
        };
        self.apply(event)
    }

    /// Whether `preview` holds nothing but what was sent.
    pub(crate) fn nothing_new(&self, preview: &TransferPreview) -> bool {
        let none = (preview.committed.as_ref()).is_some_and(|c| c.commits == 0);
        let sent = self
            .ctx
            .origin
            .as_ref()
            .and_then(|o| o.departure_tip.as_ref());
        let files = preview.files.len() as u64 + preview.omitted_files;
        files == 0 && (none || sent == Some(&preview.token.head))
    }

    pub(crate) fn filtered_projects(&self) -> Vec<&LocalGitProject> {
        let filter = match &self.state {
            BringBackState::PickingLocalRepo { filter, .. } => filter.as_str(),
            _ => "",
        };
        filter_projects(&self.ctx.local_projects, filter)
    }

    fn local_project_id(&self) -> Option<&ProjectId> {
        self.ctx.local_project.as_ref()
    }

    fn enter_inspecting(&mut self) -> Vec<Effect> {
        // Default to CommittedOnly while an agent is actively editing so we
        // don't race an unstable working tree; user can still request a stable
        // snapshot explicitly.
        let mode = if self.ctx.remote_agent_working {
            TransferMode::CommittedOnly {}
        } else {
            TransferMode::WorkingTree {}
        };
        let branch = unique_branch_name(
            self.ctx.remote_branch.as_deref().unwrap_or("remote"),
            "review",
            &[],
        );
        self.reload_preview(mode, branch, None)
    }

    /// Looks at the changes again if the server was away when it was asked.
    pub(crate) fn server_back(&mut self) -> Vec<Effect> {
        match self.state.clone() {
            BringBackState::Inspecting {
                mode,
                preview: Load::Failed(_),
                branch,
                error,
            } => self.reload_preview(mode, branch.name, error),
            _ => Vec::new(),
        }
    }

    pub(crate) fn can_confirm(&self) -> bool {
        self.ctx.local_project.is_some()
            && matches!(
                &self.state,
                BringBackState::Inspecting {
                    preview: Load::Ready(_),
                    branch,
                    ..
                } if branch.is_ready_valid()
            )
    }

    fn reload_preview(
        &mut self,
        mode: TransferMode,
        branch: String,
        error: Option<String>,
    ) -> Vec<Effect> {
        let Some(local_project) = self.local_project_id().cloned() else {
            self.state = BringBackState::PickingLocalRepo {
                filter: String::new(),
                pairings_loading: false,
                error,
            };
            return Vec::new();
        };
        self.op_gen += 1;
        let (branch, _) = BranchSelection::from_cached(
            Some(branch),
            self.ctx.remote_branch.as_deref().unwrap_or("remote"),
            "review",
            None,
        );
        self.state = BringBackState::Inspecting {
            mode,
            preview: Load::Loading,
            branch,
            error,
        };
        vec![
            Effect::FetchRemote {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                query: TransferFetch::Preview {
                    project: self.ctx.remote_project.clone(),
                    worktree: self.ctx.remote_worktree.path.clone(),
                    mode,
                    base: self.ctx.base.clone(),
                },
            },
            Effect::FetchLocalBranches {
                op_gen: self.op_gen,
                project: local_project,
            },
        ]
    }

    pub(crate) fn apply(&mut self, event: BringBackEvent) -> Vec<Effect> {
        match event {
            BringBackEvent::SetFilter(next) => {
                if let BringBackState::PickingLocalRepo { filter, .. } = &mut self.state {
                    *filter = next;
                }
                Vec::new()
            }
            BringBackEvent::PairingsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::PickingLocalRepo { .. } = &self.state else {
                    return Vec::new();
                };
                match result {
                    Ok(pairings) => {
                        let matches: Vec<&LocalGitProject> = pairings
                            .iter()
                            .filter(|p| {
                                p.dest_project_id == self.ctx.remote_project
                                    && p.dest_store_id == self.ctx.dest_store_id
                                    && p.dest_channel == self.ctx.dest_channel
                            })
                            .filter_map(|p| {
                                self.ctx
                                    .local_projects
                                    .iter()
                                    .find(|lp| lp.project == p.source_project_id)
                            })
                            .collect();
                        // Auto-select ONLY when there is a single verified
                        // confirmed pairing; never guess by display name.
                        if matches.len() == 1 {
                            let repo = matches[0].clone();
                            self.ctx.local_project = Some(repo.project);
                            self.ctx.local_project_name = repo.name;
                            return self.enter_inspecting();
                        }
                        if let BringBackState::PickingLocalRepo {
                            pairings_loading, ..
                        } = &mut self.state
                        {
                            *pairings_loading = false;
                        }
                        Vec::new()
                    }
                    Err(e) => {
                        if let BringBackState::PickingLocalRepo {
                            pairings_loading,
                            error,
                            ..
                        } = &mut self.state
                        {
                            *pairings_loading = false;
                            *error = Some(e);
                        }
                        Vec::new()
                    }
                }
            }
            BringBackEvent::SelectLocalRepo { project } => {
                let Some(repo) = self
                    .ctx
                    .local_projects
                    .iter()
                    .find(|p| p.project == project)
                    .cloned()
                else {
                    return Vec::new();
                };
                self.ctx.local_project = Some(repo.project);
                self.ctx.local_project_name = repo.name;
                self.enter_inspecting()
            }
            BringBackEvent::ToggleIncludeUncommitted(include) => {
                let BringBackState::Inspecting { branch, .. } = self.state.clone() else {
                    return Vec::new();
                };
                let mode = if include {
                    TransferMode::WorkingTree {}
                } else {
                    TransferMode::CommittedOnly {}
                };
                self.reload_preview(mode, branch.name, None)
            }
            BringBackEvent::PreviewReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let BringBackState::Inspecting { preview, mode, .. } = &mut self.state {
                    if *mode == (TransferMode::WorkingTree {})
                        && let Ok(p) = &result
                        && (p.tracked_changes > 0 || p.deletions > 0 || p.untracked_count > 0)
                    {
                        self.had_uncommitted = true;
                    }
                    *preview = match result {
                        Ok(p) => Load::Ready(p),
                        Err(e) => Load::Failed(e),
                    };
                }
                Vec::new()
            }
            BringBackEvent::LocalBranchesReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let BringBackState::Inspecting { branch, .. } = &mut self.state {
                    let base = self.ctx.remote_branch.as_deref().unwrap_or("remote");
                    branch.apply_existing(result, base, "review");
                }
                Vec::new()
            }
            BringBackEvent::SetBranch(next) => {
                // The field reports text set by the sheet as an edit too.
                if let BringBackState::Inspecting { branch, error, .. } = &mut self.state
                    && branch.name != next
                {
                    branch.set_name(next);
                    *error = None;
                }
                Vec::new()
            }
            BringBackEvent::Confirm { transfer_id } => {
                let BringBackState::Inspecting {
                    mode,
                    preview: Load::Ready(preview),
                    branch,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if branch.error.is_some() || branch.name.trim().is_empty() {
                    return Vec::new();
                }
                self.op_gen += 1;
                let departure_transfer_id = self.ctx.origin.as_ref().map(|o| o.transfer_id.clone());
                let candidate_bases: Vec<String> = self
                    .ctx
                    .origin
                    .as_ref()
                    .and_then(|o| o.departure_tip.clone())
                    .into_iter()
                    .collect();
                let (transfer, effect) = BundleTransfer::start_prepare(
                    transfer_id.clone(),
                    BundleDirection::Download,
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    TransferAction::PrepareOutgoing {
                        transfer_id: transfer_id.clone(),
                        project: self.ctx.remote_project.clone(),
                        worktree: self.ctx.remote_worktree.path.clone(),
                        token: preview.token,
                        force_seed: false,
                        candidate_bases,
                        departure_transfer_id,
                        is_return: true,
                    },
                );
                self.state = BringBackState::Returning {
                    mode,
                    branch: branch.name.trim().to_owned(),
                    transfer_id,
                    phase: ReturnPhase::Transfer(transfer),
                };
                vec![effect]
            }
            BringBackEvent::Prepared { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(failure) => {
                        let msg = match failure {
                            TransferFailure::PreviewChanged(_) => {
                                format!(
                                    "The files on {} changed meanwhile. Check them, then bring them back.",
                                    self.ctx.host_name
                                )
                            }
                            other => other.into_message(),
                        };
                        return self.reload_preview(mode, branch, Some(msg));
                    }
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                if !transfer.mark_staging(manifest) {
                    return Vec::new();
                }
                self.op_gen += 1;
                let departure_transfer_id = self.ctx.origin.as_ref().map(|o| o.transfer_id.clone());
                let departure_tip = self
                    .ctx
                    .origin
                    .as_ref()
                    .and_then(|o| o.departure_tip.clone());
                let Some(effect) = transfer.stage_effect(
                    self.op_gen,
                    HostTarget::Local,
                    TransferDirection::Return {},
                    local_project,
                    None,
                    departure_transfer_id,
                    departure_tip,
                ) else {
                    return Vec::new();
                };
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(transfer),
                };
                vec![effect]
            }
            BringBackEvent::StageBegan { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                self.op_gen += 1;
                let Some(effect) =
                    transfer.advance_to_copying(self.op_gen, self.ctx.server_id.clone(), "returns")
                else {
                    return Vec::new();
                };
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(transfer),
                };
                vec![effect]
            }
            BringBackEvent::DownloadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let BringBackState::Returning {
                    phase: ReturnPhase::Transfer(transfer),
                    ..
                } = &mut self.state
                {
                    transfer.record_progress(bytes);
                }
                Vec::new()
            }
            BringBackEvent::DownloadFinished { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                self.op_gen += 1;
                let Some(effect) = transfer.advance_to_importing(
                    self.op_gen,
                    HostTarget::Local,
                    local_project,
                    RETURNS_REF_PREFIX,
                ) else {
                    return Vec::new();
                };
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(transfer),
                };
                vec![effect]
            }
            BringBackEvent::Imported { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    phase: ReturnPhase::Transfer(transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                let Some(manifest) = transfer.take_manifest() else {
                    return Vec::new();
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                self.op_gen += 1;
                self.state = BringBackState::Returning {
                    mode,
                    branch: branch.clone(),
                    transfer_id: transfer_id.clone(),
                    phase: ReturnPhase::CreatingWorktree { manifest },
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    purpose: ActionPurpose::CreateReview,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::CreateReturnWorktree {
                            transfer_id,
                            project: local_project,
                            branch,
                        }),
                    },
                }]
            }
            BringBackEvent::WorktreeCreated { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let rec = match result {
                    Ok(r) => r,
                    Err(error) => return self.reload_preview(mode, branch, Some(error)),
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                let wt_path = rec.worktree_path.unwrap_or_else(|| branch.clone());
                let local_worktree = WorktreeRef {
                    project: local_project.clone(),
                    path: wt_path,
                };
                let origin = TransferOrigin {
                    transfer_id,
                    departure_transfer_id: self.ctx.origin.as_ref().map(|o| o.transfer_id.clone()),
                    departure_tip: self
                        .ctx
                        .origin
                        .as_ref()
                        .and_then(|o| o.departure_tip.clone()),
                    local_project: Some(local_project),
                    local_branch: self
                        .ctx
                        .origin
                        .as_ref()
                        .and_then(|o| o.local_branch.clone()),
                    local_head_at_departure: self
                        .ctx
                        .origin
                        .as_ref()
                        .and_then(|o| o.local_head_at_departure.clone()),
                    return_transport_tip: rec.transport_tip.clone(),
                };
                self.state = BringBackState::Done {
                    local_worktree: local_worktree.clone(),
                    branch: branch.clone(),
                };
                vec![
                    Effect::RecordOrigin {
                        host: HostId::Local,
                        worktree: local_worktree.clone(),
                        origin,
                    },
                    Effect::Toast(format!(
                        "Created review worktree {branch} on {}.",
                        crate::hosts::local_name_in_text()
                    )),
                    Effect::OpenLocalWorktree(local_worktree),
                    Effect::Close,
                ]
            }
            BringBackEvent::Cancel => {
                self.op_gen += 1;
                let mut effects = Vec::new();
                if let BringBackState::Returning { transfer_id, .. } = &self.state {
                    effects.push(Effect::CancelTransfer {
                        host: HostId::Local,
                        transfer_id: transfer_id.clone(),
                    });
                }
                effects.push(Effect::Close);
                effects
            }
        }
    }
}
