//! **Copy from This Mac…**: [`SeedMachine`].

use super::*;

#[derive(Clone, Debug)]
pub(crate) struct SeedContext {
    pub server_id: ServerId,
    pub host_name: String,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub source_store_id: String,
    /// Local Git projects in the current profile with full paths.
    /// NEVER pre-selects the project from the active chat!
    pub local_projects: Vec<LocalGitProject>,
    /// When launched from `Use current files` with no matching remote checkout,
    /// completing the seed copy resumes this launch instead of closing.
    pub continuation: Option<Box<UseCurrentFilesContext>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedStage {
    PreparingBundle,
    RegisteringDestination,
    StagingRemote,
    Uploading,
    Importing,
    Finalizing,
    ConfirmingLocalPairing,
}

impl SeedStage {
    pub(crate) fn label(self, host: &str) -> String {
        match self {
            Self::PreparingBundle => format!(
                "Preparing history bundle on {}…",
                crate::hosts::local_name_in_text()
            ),
            Self::RegisteringDestination => {
                format!("Registering destination folder on {host}…")
            }
            Self::StagingRemote => format!("Reserving space on {host}…"),
            Self::Uploading => format!("Uploading to {host}…"),
            Self::Importing => format!("Seeding repository on {host}…"),
            Self::Finalizing => format!("Finalizing repository on {host}…"),
            Self::ConfirmingLocalPairing => format!(
                "Saving repository pairing on {}…",
                crate::hosts::local_name_in_text()
            ),
        }
    }
}

/// Active execution phase for [`SeedMachine`].
///
/// Couples each step's exact data to its phase so placeholder pairing IDs and
/// manifests cannot exist in invalid combinations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SeedPhase {
    /// Preparing the local seed bundle, or running `Staging -> Copying -> Importing`
    /// with an optional remote placeholder pairing owned until `ImportStaged`
    /// returns the real project.
    Transfer {
        transfer: BundleTransfer,
        pairing_id: Option<String>,
    },
    /// Registering the destination folder as a remote placeholder pairing after
    /// the local bundle is prepared and before staging on the server.
    RegisteringDestination { transfer: BundleTransfer },
    /// Running `ReserveAndSetup` against the real registered remote project.
    Finalizing {
        remote_project: ProjectId,
        branch: String,
    },
    /// Confirming the final pairing on the local daemon.
    ConfirmingLocalPairing { remote_project: ProjectId },
}

impl SeedPhase {
    pub(crate) fn stage(&self) -> SeedStage {
        match self {
            Self::Transfer { transfer, .. } => match transfer.phase {
                BundlePhase::Preparing => SeedStage::PreparingBundle,
                BundlePhase::Staging { .. } => SeedStage::StagingRemote,
                BundlePhase::Copying { .. } => SeedStage::Uploading,
                BundlePhase::Importing { .. } => SeedStage::Importing,
            },
            Self::RegisteringDestination { .. } => SeedStage::RegisteringDestination,
            Self::Finalizing { .. } => SeedStage::Finalizing,
            Self::ConfirmingLocalPairing { .. } => SeedStage::ConfirmingLocalPairing,
        }
    }

    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::Transfer { transfer, .. } => transfer.progress(),
            _ => None,
        }
    }
}

/// Placeholder destination project ID used while seeding a brand-new server
/// repository before `ImportStaged` opens and registers the real project.
pub(crate) fn seed_placeholder_project(transfer_id: &TransferId) -> ProjectId {
    ProjectId(format!("seed-{}", transfer_id.0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SeedState {
    /// Step 1: explicit local project selection. No project is pre-selected.
    PickingLocalRepo { filter: String },
    /// Step 2: confirm selected repo, server, destination folder, and size.
    Confirming {
        repo: LocalGitProject,
        /// Empty until the server says where new projects go, or if it
        /// can't.
        dest_path: String,
        /// Whether the user typed `dest_path`, which a suggestion then
        /// never replaces.
        dest_edited: bool,
        dest_error: Option<String>,
        /// What to know of the destination that doesn't prevent the copy.
        dest_note: Option<String>,
        preview: Load<TransferPreview>,
        /// Measured `.git/objects` size on disk (committed history estimate).
        repo_bytes: Option<u64>,
        error: Option<String>,
    },
    /// Step 3: executing the seed pipeline.
    Running {
        repo: LocalGitProject,
        dest_path: String,
        transfer_id: TransferId,
        placeholder_project: ProjectId,
        phase: SeedPhase,
    },
    /// The server has the repository, but `phase`, one of those after that,
    /// failed.
    Failed {
        repo: LocalGitProject,
        dest_path: String,
        transfer_id: TransferId,
        phase: SeedPhase,
        error: String,
    },
    Done {
        remote_project: ProjectId,
        dest_path: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct SeedMachine {
    pub ctx: SeedContext,
    pub state: SeedState,
    /// The server's home directory, which a typed `~` stands for.
    pub remote_home: Option<String>,
    pub op_gen: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum SeedEvent {
    SetFilter(String),
    SelectRepo {
        project: ProjectId,
    },
    BackToPicker,
    SetDestPath(String),
    PreviewReady {
        op_gen: u64,
        result: Result<TransferPreview, String>,
    },
    RepoSizeReady {
        op_gen: u64,
        bytes: u64,
    },
    RemoteRootReady {
        op_gen: u64,
        root: Option<String>,
    },
    RemoteHomeReady {
        op_gen: u64,
        home: Option<String>,
    },
    DestChecked {
        op_gen: u64,
        path: String,
        found: CheckoutValidation,
    },
    Confirm {
        transfer_id: TransferId,
    },
    BundlePrepared {
        op_gen: u64,
        result: Result<(Box<TransferRecord>, TransferManifest), TransferFailure>,
    },
    RemotePairingConfirmed {
        op_gen: u64,
        result: Result<RepoPairing, String>,
    },
    StageBegan {
        op_gen: u64,
        result: Result<(), String>,
    },
    UploadProgress {
        op_gen: u64,
        bytes: u64,
    },
    UploadFinished {
        op_gen: u64,
        result: Result<(), String>,
    },
    Imported {
        op_gen: u64,
        result: Result<Box<TransferRecord>, String>,
    },
    Finalized {
        op_gen: u64,
        result: Result<(), String>,
    },
    LocalPairingConfirmed {
        op_gen: u64,
        result: Result<RepoPairing, String>,
    },
    /// Does the step again that failed after the server had the repository.
    Retry,
    Cancel,
}

impl SeedMachine {
    pub(crate) fn new(ctx: SeedContext) -> Self {
        Self {
            ctx,
            state: SeedState::PickingLocalRepo {
                filter: String::new(),
            },
            remote_home: None,
            op_gen: 1,
        }
    }

    pub(crate) fn handle_reply(&mut self, reply: RunnerReply) -> Vec<Effect> {
        let event = match reply {
            RunnerReply::Preview { op_gen, result } => SeedEvent::PreviewReady { op_gen, result },
            RunnerReply::RepoSize { op_gen, bytes } => SeedEvent::RepoSizeReady { op_gen, bytes },
            RunnerReply::RemoteRoot { op_gen, root } => SeedEvent::RemoteRootReady { op_gen, root },
            RunnerReply::RemoteHome { op_gen, home } => SeedEvent::RemoteHomeReady { op_gen, home },
            RunnerReply::DestChecked {
                op_gen,
                path,
                found,
            } => SeedEvent::DestChecked {
                op_gen,
                path,
                found,
            },
            RunnerReply::ActionCompleted {
                op_gen,
                purpose,
                result,
            } => match purpose {
                ActionPurpose::Prepare => SeedEvent::BundlePrepared {
                    op_gen,
                    result: expect_prepared(result),
                },
                ActionPurpose::ConfirmRemotePairing => SeedEvent::RemotePairingConfirmed {
                    op_gen,
                    result: expect_pairing(result),
                },
                ActionPurpose::Stage => SeedEvent::StageBegan {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::Import => SeedEvent::Imported {
                    op_gen,
                    result: expect_updated(result),
                },
                ActionPurpose::Finalize => SeedEvent::Finalized {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::ConfirmLocalPairing => SeedEvent::LocalPairingConfirmed {
                    op_gen,
                    result: expect_pairing(result),
                },
                ActionPurpose::CreateReview | ActionPurpose::Discard => return Vec::new(),
            },
            RunnerReply::BundleProgress { op_gen, bytes } => {
                SeedEvent::UploadProgress { op_gen, bytes }
            }
            RunnerReply::BundleFinished { op_gen, result } => SeedEvent::UploadFinished {
                op_gen,
                result: result.map_err(TransferFailure::into_message),
            },
            _ => return Vec::new(),
        };
        self.apply(event)
    }

    fn delete_placeholder_pairing_effect(&self, pairing_id: Option<&str>) -> Option<Effect> {
        let pairing_id = pairing_id?.to_owned();
        Some(Effect::ActRemote {
            op_gen: self.op_gen,
            server_id: self.ctx.server_id.clone(),
            purpose: ActionPurpose::Discard,
            action: Action::Transfer {
                action: Box::new(TransferAction::DeletePairing { pairing_id }),
            },
        })
    }

    fn local_confirm_pairing_action(
        &self,
        source_project_id: ProjectId,
        dest_project_id: ProjectId,
        dest_main_root: String,
    ) -> Action {
        Action::Transfer {
            action: Box::new(TransferAction::ConfirmPairing {
                source_store_id: self.ctx.source_store_id.clone(),
                source_project_id,
                dest_store_id: self.ctx.dest_store_id.clone(),
                dest_channel: self.ctx.dest_channel.clone(),
                dest_project_id,
                dest_main_root,
                origin_url: None,
            }),
        }
    }

    /// The action of the running phase, one of those after the server has
    /// the repository.
    fn run_phase(&self) -> Vec<Effect> {
        let SeedState::Running {
            repo,
            dest_path,
            transfer_id,
            phase,
            ..
        } = &self.state
        else {
            return Vec::new();
        };
        match phase {
            SeedPhase::Finalizing {
                remote_project,
                branch,
            } => vec![Effect::ActRemote {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                purpose: ActionPurpose::Finalize,
                action: Action::Transfer {
                    action: Box::new(TransferAction::ReserveAndSetup {
                        transfer_id: transfer_id.clone(),
                        project: remote_project.clone(),
                        branch: branch.clone(),
                        trust_setup: false,
                    }),
                },
            }],
            SeedPhase::ConfirmingLocalPairing { remote_project } => vec![Effect::ActLocal {
                op_gen: self.op_gen,
                purpose: ActionPurpose::ConfirmLocalPairing,
                action: self.local_confirm_pairing_action(
                    repo.project.clone(),
                    remote_project.clone(),
                    dest_path.clone(),
                ),
            }],
            SeedPhase::Transfer { .. } | SeedPhase::RegisteringDestination { .. } => Vec::new(),
        }
    }

    /// Shows the form again with why the copy failed, to copy as a transfer
    /// of its own. `left` is the failed one and its placeholder pairing,
    /// which the server drops.
    fn back_to_form(
        &mut self,
        repo: LocalGitProject,
        dest_path: String,
        left: Option<(TransferId, Option<String>)>,
        why: String,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some((transfer_id, pairing_id)) = left {
            effects.extend(self.delete_placeholder_pairing_effect(pairing_id.as_deref()));
            effects.push(Effect::ActRemote {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                purpose: ActionPurpose::Discard,
                action: Action::Transfer {
                    action: Box::new(TransferAction::Cancel { transfer_id }),
                },
            });
        }
        self.op_gen += 1;
        effects.extend(self.inspect(&repo));
        self.state = SeedState::Confirming {
            repo,
            dest_path: String::new(),
            dest_edited: true,
            dest_error: None,
            dest_note: None,
            preview: Load::Loading,
            repo_bytes: None,
            error: None,
        };
        effects.extend(self.set_dest(dest_path));
        if let SeedState::Confirming { error, .. } = &mut self.state {
            *error = Some(why);
        }
        effects
    }

    /// Asks the server again what it didn't answer while it was away.
    pub(crate) fn server_back(&mut self) -> Vec<Effect> {
        let SeedState::Confirming {
            dest_path,
            dest_edited,
            ..
        } = &self.state
        else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if !dest_edited || self.remote_home.is_none() {
            effects.push(Effect::FetchRemoteRoot {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
            });
        }
        if let Ok(path) = self.full_dest(dest_path) {
            effects.push(Effect::CheckRemoteDest {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                path,
            });
        }
        effects
    }

    /// Asks this machine what copying `repo` moves.
    fn inspect(&self, repo: &LocalGitProject) -> [Effect; 2] {
        [
            Effect::FetchLocal {
                op_gen: self.op_gen,
                query: TransferFetch::Preview {
                    project: repo.project.clone(),
                    worktree: repo.main_root.clone(),
                    mode: TransferMode::CommittedOnly {},
                    base: None,
                },
            },
            Effect::MeasureLocalRepoSize {
                op_gen: self.op_gen,
                path: PathBuf::from(&repo.main_root),
            },
        ]
    }

    /// The folder on the server that `path`, as typed, means, or why it
    /// can't be the destination.
    fn full_dest(&self, path: &str) -> Result<String, String> {
        let home = self.remote_home.as_deref();
        let full = crate::paths::expand_server_tilde(path.trim(), home).ok_or_else(|| {
            let host = &self.ctx.host_name;
            format!("{host} didn't say where ~ is. Type the whole path.")
        })?;
        match validate_remote_dest(&full) {
            Some(why) => Err(why),
            None => Ok(full),
        }
    }

    /// Takes `path` as the destination and asks the server what is there.
    fn set_dest(&mut self, path: String) -> Vec<Effect> {
        let full = self.full_dest(&path);
        let SeedState::Confirming {
            dest_path,
            dest_error,
            dest_note,
            error,
            ..
        } = &mut self.state
        else {
            return Vec::new();
        };
        *dest_error = full.as_ref().err().cloned();
        *dest_note = None;
        *error = None;
        *dest_path = path;
        let Ok(path) = full else {
            return Vec::new();
        };
        vec![Effect::CheckRemoteDest {
            op_gen: self.op_gen,
            server_id: self.ctx.server_id.clone(),
            path,
        }]
    }

    /// Returns filtered local Git projects; empty filter lists all.
    /// Whether the copy can start as things are.
    pub(crate) fn can_confirm(&self) -> bool {
        matches!(
            &self.state,
            SeedState::Confirming {
                preview: Load::Ready(_),
                dest_error: None,
                ..
            }
        )
    }

    pub(crate) fn filtered_projects(&self) -> Vec<&LocalGitProject> {
        let filter = match &self.state {
            SeedState::PickingLocalRepo { filter } => filter.as_str(),
            _ => "",
        };
        filter_projects(&self.ctx.local_projects, filter)
    }

    pub(crate) fn apply(&mut self, event: SeedEvent) -> Vec<Effect> {
        match event {
            SeedEvent::SetFilter(filter) => {
                if let SeedState::PickingLocalRepo { filter: slot } = &mut self.state {
                    *slot = filter;
                }
                Vec::new()
            }
            SeedEvent::SelectRepo { project } => {
                let Some(repo) = self
                    .ctx
                    .local_projects
                    .iter()
                    .find(|p| p.project == project)
                    .cloned()
                else {
                    return Vec::new();
                };
                self.op_gen += 1;
                let mut effects = Vec::from(self.inspect(&repo));
                effects.push(Effect::FetchRemoteRoot {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                });
                self.state = SeedState::Confirming {
                    repo,
                    dest_path: String::new(),
                    dest_edited: false,
                    dest_error: None,
                    dest_note: None,
                    preview: Load::Loading,
                    repo_bytes: None,
                    error: None,
                };
                effects
            }
            SeedEvent::BackToPicker => {
                self.op_gen += 1;
                self.state = SeedState::PickingLocalRepo {
                    filter: String::new(),
                };
                Vec::new()
            }
            SeedEvent::SetDestPath(path) => {
                let SeedState::Confirming {
                    dest_path,
                    dest_edited,
                    ..
                } = &mut self.state
                else {
                    return Vec::new();
                };
                // The field reports text set by the sheet as an edit too.
                if *dest_path == path {
                    return Vec::new();
                }
                *dest_edited = true;
                self.set_dest(path)
            }
            SeedEvent::RemoteRootReady { op_gen, root } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                match (&self.state, root) {
                    (
                        SeedState::Confirming {
                            repo,
                            dest_edited: false,
                            ..
                        },
                        Some(root),
                    ) => {
                        let path = default_remote_dest(&root, &repo.name);
                        self.set_dest(path)
                    }
                    _ => Vec::new(),
                }
            }
            SeedEvent::RemoteHomeReady { op_gen, home } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                self.remote_home = home;
                match &self.state {
                    SeedState::Confirming { dest_path, .. }
                        if dest_path.trim().starts_with('~') =>
                    {
                        self.set_dest(dest_path.clone())
                    }
                    _ => Vec::new(),
                }
            }
            SeedEvent::DestChecked {
                op_gen,
                path,
                found,
            } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let asked = match &self.state {
                    SeedState::Confirming { dest_path, .. } => self.full_dest(dest_path),
                    _ => return Vec::new(),
                };
                if let SeedState::Confirming {
                    dest_error,
                    dest_note,
                    ..
                } = &mut self.state
                    && asked.as_deref() == Ok(path.as_str())
                {
                    (*dest_error, *dest_note) =
                        match judge_remote_dest(&self.ctx.host_name, &path, &found) {
                            DestFound::Free => (None, None),
                            DestFound::Note(note) => (None, Some(note)),
                            DestFound::Blocked(why) => (Some(why), None),
                        };
                }
                Vec::new()
            }
            SeedEvent::PreviewReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let SeedState::Confirming { preview, .. } = &mut self.state {
                    *preview = match result {
                        Ok(p) => Load::Ready(p),
                        Err(e) => Load::Failed(e),
                    };
                }
                Vec::new()
            }
            SeedEvent::RepoSizeReady { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let SeedState::Confirming { repo_bytes, .. } = &mut self.state {
                    *repo_bytes = Some(bytes);
                }
                Vec::new()
            }
            SeedEvent::Confirm { transfer_id } => {
                let SeedState::Confirming {
                    repo,
                    dest_path,
                    dest_error: None,
                    preview: Load::Ready(preview),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let dest_path = match self.full_dest(&dest_path) {
                    Ok(path) => path,
                    Err(err) => {
                        if let SeedState::Confirming { dest_error, .. } = &mut self.state {
                            *dest_error = Some(err);
                        }
                        return Vec::new();
                    }
                };
                self.op_gen += 1;
                let placeholder_project = seed_placeholder_project(&transfer_id);
                // Prepare the non-WIP full seed bundle locally FIRST, bound to
                // the reviewed preview token. Never invoke Action::CreateProject
                // (which creates an unrelated empty initial commit); the remote
                // daemon seeds `dest_path` directly in `ImportStaged`.
                let (transfer, effect) = BundleTransfer::start_prepare(
                    transfer_id.clone(),
                    BundleDirection::Upload,
                    self.op_gen,
                    HostTarget::Local,
                    TransferAction::PrepareOutgoing {
                        transfer_id: transfer_id.clone(),
                        project: repo.project.clone(),
                        worktree: repo.main_root.clone(),
                        token: preview.token,
                        force_seed: true,
                        candidate_bases: Vec::new(),
                        departure_transfer_id: None,
                        is_return: false,
                    },
                );
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Transfer {
                        transfer,
                        pairing_id: None,
                    },
                };
                vec![effect]
            }
            SeedEvent::BundlePrepared { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Transfer { mut transfer, .. },
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(error) => {
                        let why = match error {
                            TransferFailure::PreviewChanged(_) => {
                                "The project changed meanwhile. Check it, then copy it.".to_owned()
                            }
                            other => other.into_message(),
                        };
                        return self.back_to_form(repo, dest_path, None, why);
                    }
                };
                if !transfer.mark_staging(manifest) {
                    return Vec::new();
                }
                self.op_gen += 1;
                self.state = SeedState::Running {
                    repo: repo.clone(),
                    dest_path: dest_path.clone(),
                    transfer_id,
                    placeholder_project: placeholder_project.clone(),
                    phase: SeedPhase::RegisteringDestination { transfer },
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    purpose: ActionPurpose::ConfirmRemotePairing,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ConfirmPairing {
                            source_store_id: self.ctx.source_store_id.clone(),
                            source_project_id: repo.project,
                            dest_store_id: self.ctx.dest_store_id.clone(),
                            dest_channel: self.ctx.dest_channel.clone(),
                            dest_project_id: placeholder_project,
                            dest_main_root: dest_path,
                            origin_url: None,
                        }),
                    },
                }]
            }
            SeedEvent::RemotePairingConfirmed { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::RegisteringDestination { transfer },
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let pairing = match result {
                    Ok(p) => p,
                    Err(error) => return self.back_to_form(repo, dest_path, None, error),
                };
                self.op_gen += 1;
                let pairing_id = pairing.pairing_id;
                let Some(effect) = transfer.stage_effect(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    TransferDirection::Seed {},
                    placeholder_project.clone(),
                    Some(pairing_id.clone()),
                    None,
                    None,
                ) else {
                    return Vec::new();
                };
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Transfer {
                        transfer,
                        pairing_id: Some(pairing_id),
                    },
                };
                vec![effect]
            }
            SeedEvent::StageBegan { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase:
                        SeedPhase::Transfer {
                            mut transfer,
                            pairing_id,
                        },
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    let left = Some((transfer_id, pairing_id));
                    return self.back_to_form(repo, dest_path, left, error);
                }
                self.op_gen += 1;
                let Some(effect) =
                    transfer.advance_to_copying(self.op_gen, self.ctx.server_id.clone(), "")
                else {
                    return Vec::new();
                };
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Transfer {
                        transfer,
                        pairing_id,
                    },
                };
                vec![effect]
            }
            SeedEvent::UploadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let SeedState::Running {
                    phase: SeedPhase::Transfer { transfer, .. },
                    ..
                } = &mut self.state
                {
                    transfer.record_progress(bytes);
                }
                Vec::new()
            }
            SeedEvent::UploadFinished { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase:
                        SeedPhase::Transfer {
                            mut transfer,
                            pairing_id,
                        },
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    let left = Some((transfer_id, pairing_id));
                    return self.back_to_form(repo, dest_path, left, error);
                }
                self.op_gen += 1;
                let Some(effect) = transfer.advance_to_importing(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    placeholder_project.clone(),
                    INCOMING_REF_PREFIX,
                ) else {
                    return Vec::new();
                };
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Transfer {
                        transfer,
                        pairing_id,
                    },
                };
                vec![effect]
            }
            SeedEvent::Imported { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase:
                        SeedPhase::Transfer {
                            transfer,
                            pairing_id,
                        },
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let rec = match result {
                    Ok(rec) => rec,
                    Err(error) => {
                        let left = Some((transfer_id, pairing_id));
                        return self.back_to_form(repo, dest_path, left, error);
                    }
                };
                let Some(manifest) = transfer.take_manifest() else {
                    return Vec::new();
                };
                let remote_project = rec.project_id;
                let dest_path = rec
                    .worktree_path
                    .filter(|p| !p.is_empty())
                    .unwrap_or(dest_path);
                let branch = rec
                    .branch
                    .or_else(|| {
                        manifest
                            .ref_name
                            .strip_prefix("refs/heads/")
                            .filter(|b| !b.is_empty())
                            .map(str::to_owned)
                    })
                    .or_else(|| repo.main_branch.clone())
                    .unwrap_or_else(|| "main".to_owned());
                self.op_gen += 1;
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::Finalizing {
                        remote_project,
                        branch,
                    },
                };
                self.run_phase()
            }
            SeedEvent::Finalized { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase,
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let SeedPhase::Finalizing { remote_project, .. } = &phase else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    self.state = SeedState::Failed {
                        repo,
                        dest_path,
                        transfer_id,
                        phase,
                        error,
                    };
                    return Vec::new();
                }
                self.op_gen += 1;
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    placeholder_project,
                    phase: SeedPhase::ConfirmingLocalPairing {
                        remote_project: remote_project.clone(),
                    },
                };
                self.run_phase()
            }
            SeedEvent::LocalPairingConfirmed { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    phase: SeedPhase::ConfirmingLocalPairing { remote_project },
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    self.state = SeedState::Failed {
                        repo,
                        dest_path,
                        transfer_id,
                        phase: SeedPhase::ConfirmingLocalPairing { remote_project },
                        error,
                    };
                    return Vec::new();
                }
                self.state = SeedState::Done {
                    remote_project: remote_project.clone(),
                    dest_path: dest_path.clone(),
                };
                let mut effects = vec![Effect::Toast(format!(
                    "Copied {} to {}.",
                    repo.name, self.ctx.host_name
                ))];
                let worktree = WorktreeRef {
                    project: remote_project,
                    path: dest_path,
                };
                if let Some(context) = self.ctx.continuation.clone() {
                    effects.push(Effect::SeedFinishedForLaunch { worktree, context });
                } else {
                    effects.push(Effect::OpenRemoteProject {
                        server_id: self.ctx.server_id.clone(),
                        worktree,
                    });
                    effects.push(Effect::Close);
                }
                effects
            }
            SeedEvent::Retry => {
                let SeedState::Failed {
                    repo,
                    dest_path,
                    transfer_id,
                    phase,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                self.op_gen += 1;
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    placeholder_project: seed_placeholder_project(&transfer_id),
                    transfer_id,
                    phase,
                };
                self.run_phase()
            }
            SeedEvent::Cancel => {
                self.op_gen += 1;
                let mut effects = Vec::new();
                if let SeedState::Running {
                    transfer_id, phase, ..
                } = &self.state
                {
                    if let SeedPhase::Transfer { pairing_id, .. } = phase {
                        if let Some(del) =
                            self.delete_placeholder_pairing_effect(pairing_id.as_deref())
                        {
                            effects.push(del);
                        }
                        effects.push(Effect::CancelTransfer {
                            host: HostId::Remote(self.ctx.server_id.clone()),
                            transfer_id: transfer_id.clone(),
                        });
                    } else if matches!(phase, SeedPhase::RegisteringDestination { .. }) {
                        effects.push(Effect::CancelTransfer {
                            host: HostId::Remote(self.ctx.server_id.clone()),
                            transfer_id: transfer_id.clone(),
                        });
                    }
                }
                effects.push(Effect::Close);
                effects
            }
        }
    }
}
