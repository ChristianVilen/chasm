//! Pure, sans-IO state machines for the three E.3 transfer flows:
//! - [`SeedMachine`]: **Copy from This Mac…**
//! - [`UseCurrentFilesMachine`]: **Use current files**
//! - [`BringBackMachine`]: **Bring changes back…**
//!
//! Every asynchronous reply carries an `op_gen` epoch counter. State
//! transitions increment `op_gen` whenever inputs change (switching capture
//! mode, changing source repo, refreshing after `PreviewChanged`), so late
//! responses from superseded operations are dropped unconditionally.

use std::path::PathBuf;

use chasm_protocol::{
    Action, LaunchAgent, LaunchRequestId, LaunchTarget, MAX_TRANSFER_BUNDLE_BYTES,
    PairingSuggestion, ProjectId, RemoteLaunch, RepoPairing, TransferAction, TransferDirection,
    TransferFetch, TransferId, TransferManifest, TransferMode, TransferPreview, TransferRecord,
    WorktreeRef,
};

use crate::hosts::{HostId, ServerId};
use crate::transfer::origin::TransferOrigin;

/// Threshold above which initial transfers show an explicit large-size notice.
pub(crate) const LARGE_TRANSFER_BYTES: u64 = 32 * 1024 * 1024;

/// Required notice displayed before sending any local file-copy snapshot.
pub(crate) const PUBLISHING_NOTICE: &str = "The starting commit on the job branch is real history; a later push or merge can include all of it.";

/// Incoming ref prefix expected by `chasm-daemon` for incoming/seed imports.
pub(crate) const INCOMING_REF_PREFIX: &str = "refs/chasm/incoming/";
/// Return ref prefix expected by `chasm-daemon` for reverse-return imports.
pub(crate) const RETURNS_REF_PREFIX: &str = "refs/chasm/returns/";

/// Human-readable byte size formatting.
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes >= (GIB as u64) {
        format!("{:.1} GiB", bytes as f64 / GIB)
    } else if bytes >= (MIB as u64) {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= (KIB as u64) {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Whether `bytes` warrants a prominent large-transfer preview notice.
pub(crate) fn is_large_transfer(bytes: u64) -> bool {
    bytes >= LARGE_TRANSFER_BYTES
}

/// Whether `name` is a valid Git branch name for a transfer destination.
pub(crate) fn validate_destination_branch(name: &str, existing: &[String]) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some("Enter a destination branch name.".to_owned());
    }
    if trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.ends_with('.')
        || trimmed.ends_with(".lock")
        || trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains("@{")
        || trimmed.contains(' ')
        || trimmed.contains('\t')
        || trimmed.contains('\n')
        || trimmed.contains('\\')
        || trimmed.contains('~')
        || trimmed.contains('^')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('*')
        || trimmed.contains('[')
        || trimmed == "@"
    {
        return Some(format!("{trimmed:?} is not a valid Git branch name."));
    }
    if existing.iter().any(|b| b == trimmed) {
        return Some(format!(
            "Branch {trimmed:?} already exists. Choose a new unique branch name."
        ));
    }
    None
}

/// Proposes a unique branch name based on `base` that does not collide with
/// `existing`.
pub(crate) fn unique_branch_name(base: &str, suffix: &str, existing: &[String]) -> String {
    let clean: String = base
        .trim()
        .trim_start_matches("refs/heads/")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim_matches(|c| c == '-' || c == '/' || c == '.');
    let stem = if clean.is_empty() { "task" } else { clean };
    let candidate = format!("{stem}-{suffix}");
    if !existing.iter().any(|b| b == &candidate) {
        return candidate;
    }
    for n in 2..=999 {
        let next = format!("{candidate}-{n}");
        if !existing.iter().any(|b| b == &next) {
            return next;
        }
    }
    format!("{candidate}-new")
}

/// A local Git project offered by **Copy from This Mac…**.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalGitProject {
    pub project: ProjectId,
    pub name: String,
    /// Full filesystem path to the repository's main checkout.
    pub main_root: String,
    pub main_branch: Option<String>,
}

/// Simple async load wrapper used by all three state machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

/// Side effects emitted by pure state machines and executed by
/// [`crate::transfer::runner`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    FetchLocal {
        op_gen: u64,
        query: TransferFetch,
    },
    MeasureLocalRepoSize {
        op_gen: u64,
        path: PathBuf,
    },
    FetchRemote {
        op_gen: u64,
        server_id: ServerId,
        query: TransferFetch,
    },
    FetchRemoteBranches {
        op_gen: u64,
        server_id: ServerId,
        project: ProjectId,
    },
    FetchLocalBranches {
        op_gen: u64,
        project: ProjectId,
    },
    ListLocalCandidateCommits {
        op_gen: u64,
        path: PathBuf,
        fallback_head: String,
    },
    ActLocal {
        op_gen: u64,
        action: Action,
    },
    ActRemote {
        op_gen: u64,
        server_id: ServerId,
        action: Action,
    },
    UploadBundle {
        op_gen: u64,
        server_id: ServerId,
        transfer_id: TransferId,
        expected_bytes: u64,
        expected_sha256: String,
        max_bytes: u64,
    },
    DownloadBundle {
        op_gen: u64,
        server_id: ServerId,
        transfer_id: TransferId,
        transfer_kind: String,
        max_bytes: u64,
    },
    SubmitRemoteLaunch {
        op_gen: u64,
        server_id: ServerId,
        launch: Box<RemoteLaunch>,
        origin_host: HostId,
        origin_session: Option<chasm_model::SessionId>,
        label: String,
        origin: TransferOrigin,
    },
    RecordOrigin {
        host: HostId,
        worktree: WorktreeRef,
        origin: TransferOrigin,
    },
    CancelTransfer {
        host: HostId,
        transfer_id: TransferId,
    },
    Toast(String),
    OpenRemoteProject {
        server_id: ServerId,
        worktree: WorktreeRef,
    },
    SeedFinishedForLaunch {
        context: Box<UseCurrentFilesContext>,
    },
    OpenLocalWorktree(WorktreeRef),
    Close,
}

/// Shared reply status for checking if a daemon error indicates preview drift.
pub(crate) fn is_preview_changed_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("previewchanged")
        || lower.contains("changed since preview")
        || lower.contains("working tree changed")
        || lower.contains("head changed")
}

/// Shortens a full commit OID for compact display.
pub(crate) fn short_oid(oid: &str) -> &str {
    &oid[..oid.len().min(8)]
}

/// Computes the expected local destination directory for a seed copy.
pub(crate) fn default_remote_dest(remote_root: Option<&str>, repo_name: &str) -> String {
    let leaf = repo_name.trim().trim_matches('/');
    match remote_root.map(str::trim).filter(|r| !r.is_empty()) {
        Some(root) => format!("{}/{}", root.trim_end_matches('/'), leaf),
        None => format!("/tmp/{leaf}"),
    }
}

/// Returns whether `path` is a safe absolute POSIX destination path.
pub(crate) fn validate_remote_dest(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Some("Enter a destination folder on the server.".to_owned());
    }
    if !trimmed.starts_with('/') {
        return Some("Destination folder must be an absolute path on the server.".to_owned());
    }
    if trimmed == "/" {
        return Some("Choose a new subfolder, not /.".to_owned());
    }
    None
}

// ---------------------------------------------------------------------------
// 1. Copy from This Mac… (`SeedMachine`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct SeedContext {
    pub server_id: ServerId,
    pub host_name: String,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub source_store_id: String,
    pub remote_default_root: Option<String>,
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
            Self::PreparingBundle => "Preparing history bundle on This Mac…".to_owned(),
            Self::RegisteringDestination => {
                format!("Registering destination folder on {host}…")
            }
            Self::StagingRemote => format!("Reserving space on {host}…"),
            Self::Uploading => format!("Uploading to {host}…"),
            Self::Importing => format!("Seeding repository on {host}…"),
            Self::Finalizing => format!("Finalizing repository on {host}…"),
            Self::ConfirmingLocalPairing => "Saving repository pairing on This Mac…".to_owned(),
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
        dest_path: String,
        dest_error: Option<String>,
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
        stage: SeedStage,
        placeholder_project: ProjectId,
        remote_project: Option<ProjectId>,
        pairing_id: Option<String>,
        manifest: Option<TransferManifest>,
        bytes_sent: u64,
        total_bytes: u64,
    },
    Failed {
        repo: LocalGitProject,
        dest_path: String,
        transfer_id: TransferId,
        stage: SeedStage,
        remote_project: Option<ProjectId>,
        pairing_id: Option<String>,
        manifest: Option<TransferManifest>,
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
    Confirm {
        transfer_id: TransferId,
    },
    BundlePrepared {
        op_gen: u64,
        result: Result<(Box<TransferRecord>, TransferManifest), String>,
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
    RetryLocalPairing,
    Cancel,
}

impl SeedMachine {
    pub(crate) fn new(ctx: SeedContext) -> Self {
        Self {
            ctx,
            state: SeedState::PickingLocalRepo {
                filter: String::new(),
            },
            op_gen: 1,
        }
    }

    fn delete_placeholder_pairing_effect(&self, pairing_id: Option<&str>) -> Option<Effect> {
        let pairing_id = pairing_id?.to_owned();
        Some(Effect::ActRemote {
            op_gen: self.op_gen,
            server_id: self.ctx.server_id.clone(),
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

    /// Returns filtered local Git projects; empty filter lists all.
    pub(crate) fn filtered_projects(&self) -> Vec<&LocalGitProject> {
        let filter = match &self.state {
            SeedState::PickingLocalRepo { filter } => filter.trim(),
            _ => "",
        };
        if filter.is_empty() {
            return self.ctx.local_projects.iter().collect();
        }
        let needle = filter.to_ascii_lowercase();
        self.ctx
            .local_projects
            .iter()
            .filter(|p| {
                p.name.to_ascii_lowercase().contains(&needle)
                    || p.main_root.to_ascii_lowercase().contains(&needle)
            })
            .collect()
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
                let dest_path =
                    default_remote_dest(self.ctx.remote_default_root.as_deref(), &repo.name);
                let query = TransferFetch::Preview {
                    project: repo.project.clone(),
                    worktree: repo.main_root.clone(),
                    mode: TransferMode::CommittedOnly {},
                };
                let size_path = PathBuf::from(&repo.main_root);
                self.state = SeedState::Confirming {
                    repo,
                    dest_path,
                    dest_error: None,
                    preview: Load::Loading,
                    repo_bytes: None,
                    error: None,
                };
                vec![
                    Effect::FetchLocal {
                        op_gen: self.op_gen,
                        query,
                    },
                    Effect::MeasureLocalRepoSize {
                        op_gen: self.op_gen,
                        path: size_path,
                    },
                ]
            }
            SeedEvent::BackToPicker => {
                self.op_gen += 1;
                self.state = SeedState::PickingLocalRepo {
                    filter: String::new(),
                };
                Vec::new()
            }
            SeedEvent::SetDestPath(path) => {
                if let SeedState::Confirming {
                    dest_path,
                    dest_error,
                    error,
                    ..
                } = &mut self.state
                {
                    *dest_error = validate_remote_dest(&path);
                    *dest_path = path;
                    *error = None;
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
                    preview: Load::Ready(preview),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Some(err) = validate_remote_dest(&dest_path) {
                    if let SeedState::Confirming { dest_error, .. } = &mut self.state {
                        *dest_error = Some(err);
                    }
                    return Vec::new();
                }
                self.op_gen += 1;
                let placeholder_project = seed_placeholder_project(&transfer_id);
                // Prepare the non-WIP full seed bundle locally FIRST, bound to
                // the reviewed preview token. Never invoke Action::CreateProject
                // (which creates an unrelated empty initial commit); the remote
                // daemon seeds `dest_path` directly in `ImportStaged`.
                self.state = SeedState::Running {
                    repo: repo.clone(),
                    dest_path: dest_path.trim().to_owned(),
                    transfer_id: transfer_id.clone(),
                    stage: SeedStage::PreparingBundle,
                    placeholder_project,
                    remote_project: None,
                    pairing_id: None,
                    manifest: None,
                    bytes_sent: 0,
                    total_bytes: 0,
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::PrepareOutgoing {
                            transfer_id,
                            project: repo.project,
                            worktree: repo.main_root,
                            token: preview.token,
                            force_seed: true,
                            candidate_bases: Vec::new(),
                            departure_transfer_id: None,
                            is_return: false,
                        }),
                    },
                }]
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
                    stage: SeedStage::PreparingBundle,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(error) => {
                        self.state = SeedState::Failed {
                            repo,
                            dest_path,
                            transfer_id,
                            stage: SeedStage::PreparingBundle,
                            remote_project: None,
                            pairing_id: None,
                            manifest: None,
                            error,
                        };
                        return Vec::new();
                    }
                };
                self.op_gen += 1;
                let total_bytes = manifest.bundle_bytes;
                self.state = SeedState::Running {
                    repo: repo.clone(),
                    dest_path: dest_path.clone(),
                    transfer_id,
                    stage: SeedStage::RegisteringDestination,
                    placeholder_project: placeholder_project.clone(),
                    remote_project: None,
                    pairing_id: None,
                    manifest: Some(manifest),
                    bytes_sent: 0,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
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
                    manifest: Some(manifest),
                    stage: SeedStage::RegisteringDestination,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let pairing = match result {
                    Ok(p) => p,
                    Err(error) => {
                        self.state = SeedState::Failed {
                            repo,
                            dest_path,
                            transfer_id,
                            stage: SeedStage::RegisteringDestination,
                            remote_project: None,
                            pairing_id: None,
                            manifest: Some(manifest),
                            error,
                        };
                        return Vec::new();
                    }
                };
                self.op_gen += 1;
                let total_bytes = manifest.bundle_bytes;
                let pairing_id = pairing.pairing_id;
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id: transfer_id.clone(),
                    stage: SeedStage::StagingRemote,
                    placeholder_project: placeholder_project.clone(),
                    remote_project: None,
                    pairing_id: Some(pairing_id.clone()),
                    manifest: Some(manifest.clone()),
                    bytes_sent: 0,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::StageBegin {
                            transfer_id,
                            direction: TransferDirection::Seed {},
                            project: placeholder_project,
                            pairing_id: Some(pairing_id),
                            manifest,
                            departure_transfer_id: None,
                            departure_tip: None,
                        }),
                    },
                }]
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
                    pairing_id,
                    manifest: Some(manifest),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    let cleanup = self.delete_placeholder_pairing_effect(pairing_id.as_deref());
                    self.state = SeedState::Failed {
                        repo,
                        dest_path,
                        transfer_id,
                        stage: SeedStage::StagingRemote,
                        remote_project: None,
                        pairing_id: None,
                        manifest: Some(manifest),
                        error,
                    };
                    return cleanup.into_iter().collect();
                }
                self.op_gen += 1;
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id: transfer_id.clone(),
                    stage: SeedStage::Uploading,
                    placeholder_project,
                    remote_project: None,
                    pairing_id,
                    manifest: Some(manifest.clone()),
                    bytes_sent: 0,
                    total_bytes: manifest.bundle_bytes,
                };
                vec![Effect::UploadBundle {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    transfer_id,
                    expected_bytes: manifest.bundle_bytes,
                    expected_sha256: manifest.bundle_sha256,
                    max_bytes: MAX_TRANSFER_BUNDLE_BYTES,
                }]
            }
            SeedEvent::UploadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let SeedState::Running { bytes_sent, .. } = &mut self.state {
                    *bytes_sent = (*bytes_sent).max(bytes);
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
                    pairing_id,
                    manifest: Some(manifest),
                    total_bytes,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    let cleanup = self.delete_placeholder_pairing_effect(pairing_id.as_deref());
                    self.state = SeedState::Failed {
                        repo,
                        dest_path,
                        transfer_id,
                        stage: SeedStage::Uploading,
                        remote_project: None,
                        pairing_id: None,
                        manifest: Some(manifest),
                        error,
                    };
                    return cleanup.into_iter().collect();
                }
                self.op_gen += 1;
                let expected_ref = format!("{INCOMING_REF_PREFIX}{}", transfer_id.0);
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id: transfer_id.clone(),
                    stage: SeedStage::Importing,
                    placeholder_project: placeholder_project.clone(),
                    remote_project: None,
                    pairing_id,
                    manifest: Some(manifest.clone()),
                    bytes_sent: total_bytes,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ImportStaged {
                            transfer_id,
                            project: placeholder_project,
                            expected_ref,
                            manifest,
                        }),
                    },
                }]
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
                    pairing_id,
                    manifest: Some(manifest),
                    total_bytes,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let rec = match result {
                    Ok(rec) => rec,
                    Err(error) => {
                        let cleanup = self.delete_placeholder_pairing_effect(pairing_id.as_deref());
                        self.state = SeedState::Failed {
                            repo,
                            dest_path,
                            transfer_id,
                            stage: SeedStage::Importing,
                            remote_project: None,
                            pairing_id: None,
                            manifest: Some(manifest),
                            error,
                        };
                        return cleanup.into_iter().collect();
                    }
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
                    transfer_id: transfer_id.clone(),
                    stage: SeedStage::Finalizing,
                    placeholder_project,
                    remote_project: Some(remote_project.clone()),
                    pairing_id: None,
                    manifest: Some(manifest),
                    bytes_sent: total_bytes,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ReserveAndSetup {
                            transfer_id,
                            project: remote_project,
                            branch,
                            trust_setup: false,
                        }),
                    },
                }]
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
                    remote_project: Some(remote_project),
                    manifest,
                    total_bytes,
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
                        stage: SeedStage::Finalizing,
                        remote_project: Some(remote_project),
                        pairing_id: None,
                        manifest,
                        error,
                    };
                    return Vec::new();
                }
                self.op_gen += 1;
                let pairing = self.local_confirm_pairing_action(
                    repo.project.clone(),
                    remote_project.clone(),
                    dest_path.clone(),
                );
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    stage: SeedStage::ConfirmingLocalPairing,
                    placeholder_project,
                    remote_project: Some(remote_project),
                    pairing_id: None,
                    manifest,
                    bytes_sent: total_bytes,
                    total_bytes,
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: pairing,
                }]
            }
            SeedEvent::LocalPairingConfirmed { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    remote_project: Some(remote_project),
                    manifest,
                    stage: SeedStage::ConfirmingLocalPairing,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(err) = result {
                    self.state = SeedState::Failed {
                        repo,
                        dest_path,
                        transfer_id,
                        stage: SeedStage::ConfirmingLocalPairing,
                        remote_project: Some(remote_project),
                        pairing_id: None,
                        manifest,
                        error: format!(
                            "Copied repository to {}, but saving the pairing on This Mac failed: {err}",
                            self.ctx.host_name
                        ),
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
                if let Some(cont) = self.ctx.continuation.clone() {
                    effects.push(Effect::SeedFinishedForLaunch { context: cont });
                } else {
                    effects.push(Effect::OpenRemoteProject {
                        server_id: self.ctx.server_id.clone(),
                        worktree: WorktreeRef {
                            project: remote_project,
                            path: dest_path,
                        },
                    });
                    effects.push(Effect::Close);
                }
                effects
            }
            SeedEvent::RetryLocalPairing => {
                let SeedState::Failed {
                    repo,
                    dest_path,
                    transfer_id,
                    stage: SeedStage::ConfirmingLocalPairing,
                    remote_project: Some(remote_project),
                    manifest,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                self.op_gen += 1;
                let placeholder_project = seed_placeholder_project(&transfer_id);
                let pairing = self.local_confirm_pairing_action(
                    repo.project.clone(),
                    remote_project.clone(),
                    dest_path.clone(),
                );
                self.state = SeedState::Running {
                    repo,
                    dest_path,
                    transfer_id,
                    stage: SeedStage::ConfirmingLocalPairing,
                    placeholder_project,
                    remote_project: Some(remote_project),
                    pairing_id: None,
                    manifest,
                    bytes_sent: 0,
                    total_bytes: 0,
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: pairing,
                }]
            }
            SeedEvent::Cancel => {
                self.op_gen += 1;
                let mut effects = Vec::new();
                match &self.state {
                    SeedState::Running {
                        transfer_id,
                        remote_project,
                        pairing_id,
                        ..
                    }
                    | SeedState::Failed {
                        transfer_id,
                        remote_project,
                        pairing_id,
                        ..
                    } => {
                        if remote_project.is_none()
                            && let Some(del) =
                                self.delete_placeholder_pairing_effect(pairing_id.as_deref())
                        {
                            effects.push(del);
                        }
                        if remote_project.is_none() {
                            effects.push(Effect::CancelTransfer {
                                host: HostId::Remote(self.ctx.server_id.clone()),
                                transfer_id: transfer_id.clone(),
                            });
                        }
                    }
                    _ => {}
                }
                effects.push(Effect::Close);
                effects
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Use current files (`UseCurrentFilesMachine`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UseCurrentFilesContext {
    pub server_id: ServerId,
    pub host_name: String,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub source_store_id: String,
    pub local_project: ProjectId,
    pub local_project_name: String,
    pub local_worktree: WorktreeRef,
    pub local_branch: Option<String>,
    pub origin_url: Option<String>,
    pub origin_session: Option<chasm_model::SessionId>,
    pub prompt: String,
    pub agent: LaunchAgent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PairingStatus {
    Loading,
    /// Matching origin-URL checkout(s) on server awaiting explicit confirmation.
    Suggestions {
        items: Vec<PairingSuggestion>,
        ambiguous: bool,
    },
    /// No matching checkout on the server; offer **Create a copy on `<host>`…**.
    NoMatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendStage {
    NegotiatingBase,
    PreparingBundle,
    StagingRemote,
    Uploading,
    Importing,
}

impl SendStage {
    pub(crate) fn label(self, host: &str) -> String {
        match self {
            Self::NegotiatingBase => format!("Checking shared history with {host}…"),
            Self::PreparingBundle => "Rechecking and freezing local files…".to_owned(),
            Self::StagingRemote => format!("Reserving space on {host}…"),
            Self::Uploading => format!("Uploading snapshot to {host}…"),
            Self::Importing => format!("Importing snapshot on {host}…"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UseCurrentFilesState {
    ResolvingPairing {
        status: PairingStatus,
        error: Option<String>,
    },
    Previewing {
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        preview: Load<TransferPreview>,
        branch: String,
        branch_error: Option<String>,
        remote_branches: Load<Vec<String>>,
        prompt: String,
        /// Explicit user consent to run project setup hooks on the server for
        /// this snapshot. Always defaults to `false`.
        trust_setup: bool,
        stale_error: Option<String>,
        error: Option<String>,
    },
    Sending {
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        branch: String,
        prompt: String,
        trust_setup: bool,
        transfer_id: TransferId,
        request_id: LaunchRequestId,
        stage: SendStage,
        preview_token: Option<chasm_protocol::TransferPreviewToken>,
        manifest: Option<TransferManifest>,
        local_head: String,
        bytes_sent: u64,
        total_bytes: u64,
    },
    HandedOff {
        request_id: LaunchRequestId,
        transfer_id: TransferId,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum UseCurrentFilesEvent {
    PairingsLoaded {
        op_gen: u64,
        result: Result<Vec<RepoPairing>, String>,
    },
    SuggestionsLoaded {
        op_gen: u64,
        result: Result<(Vec<PairingSuggestion>, bool), String>,
    },
    ConfirmSuggestion {
        project: ProjectId,
        root: String,
    },
    PairingConfirmed {
        op_gen: u64,
        result: Result<RepoPairing, String>,
    },
    ToggleCommittedOnly(bool),
    ToggleTrustSetup(bool),
    RefreshPreview,
    PreviewReady {
        op_gen: u64,
        result: Result<TransferPreview, String>,
    },
    RemoteBranchesReady {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    SetBranch(String),
    SetPrompt(String),
    Send {
        transfer_id: TransferId,
        request_id: LaunchRequestId,
    },
    CandidateCommitsReady {
        op_gen: u64,
        candidates: Vec<String>,
    },
    CommonCommitsReady {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    BundlePrepared {
        op_gen: u64,
        result: Result<(Box<TransferRecord>, TransferManifest), String>,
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
        result: Result<(), String>,
    },
    Cancel,
}

#[derive(Clone, Debug)]
pub(crate) struct UseCurrentFilesMachine {
    pub ctx: UseCurrentFilesContext,
    pub state: UseCurrentFilesState,
    pub op_gen: u64,
    cached_remote_branches: Option<Vec<String>>,
}

impl UseCurrentFilesMachine {
    pub(crate) fn new(ctx: UseCurrentFilesContext) -> (Self, Vec<Effect>) {
        let query = TransferFetch::ListPairings {
            source_project: Some(ctx.local_project.clone()),
            dest_store_id: Some(ctx.dest_store_id.clone()),
            dest_channel: Some(ctx.dest_channel.clone()),
        };
        let this = Self {
            ctx,
            state: UseCurrentFilesState::ResolvingPairing {
                status: PairingStatus::Loading,
                error: None,
            },
            op_gen: 1,
            cached_remote_branches: None,
        };
        (this, vec![Effect::FetchLocal { op_gen: 1, query }])
    }

    /// Returns whether the Send button should be enabled right now.
    pub(crate) fn can_send(&self) -> bool {
        let UseCurrentFilesState::Previewing {
            preview: Load::Ready(p),
            branch,
            branch_error,
            remote_branches: Load::Ready(_),
            prompt,
            ..
        } = &self.state
        else {
            return false;
        };
        branch_error.is_none()
            && !branch.trim().is_empty()
            && !prompt.trim().is_empty()
            && p.total_bytes <= MAX_TRANSFER_BUNDLE_BYTES
    }

    #[allow(clippy::too_many_arguments)]
    fn enter_preview(
        &mut self,
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        trust_setup: bool,
        stale_error: Option<String>,
        existing_branch: Option<String>,
    ) -> Vec<Effect> {
        self.op_gen += 1;
        let branch = existing_branch.unwrap_or_else(|| {
            unique_branch_name(
                self.ctx.local_branch.as_deref().unwrap_or("task"),
                "remote",
                self.cached_remote_branches.as_deref().unwrap_or(&[]),
            )
        });
        let prompt = self.ctx.prompt.clone();
        let (remote_branches, branch_error, need_branches) =
            if let Some(list) = self.cached_remote_branches.clone() {
                let err = validate_destination_branch(&branch, &list);
                (Load::Ready(list), err, false)
            } else {
                (Load::Loading, None, true)
            };
        self.state = UseCurrentFilesState::Previewing {
            pairing_id,
            dest_project: dest_project.clone(),
            dest_root,
            mode,
            preview: Load::Loading,
            branch,
            branch_error,
            remote_branches,
            prompt,
            trust_setup,
            stale_error,
            error: None,
        };
        let mut effects = vec![Effect::FetchLocal {
            op_gen: self.op_gen,
            query: TransferFetch::Preview {
                project: self.ctx.local_project.clone(),
                worktree: self.ctx.local_worktree.path.clone(),
                mode,
            },
        }];
        if need_branches {
            effects.push(Effect::FetchRemoteBranches {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                project: dest_project,
            });
        }
        effects
    }

    #[allow(clippy::too_many_arguments)]
    fn bounce_to_preview(
        &mut self,
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        branch: String,
        prompt: String,
        trust_setup: bool,
        stale_error: Option<String>,
        error: Option<String>,
    ) -> Vec<Effect> {
        self.ctx.prompt = prompt;
        let effects = self.enter_preview(
            pairing_id,
            dest_project,
            dest_root,
            mode,
            trust_setup,
            stale_error,
            Some(branch),
        );
        if error.is_some()
            && let UseCurrentFilesState::Previewing { error: slot, .. } = &mut self.state
        {
            *slot = error;
        }
        effects
    }

    fn prepare_outgoing(&mut self, candidate_bases: Vec<String>) -> Vec<Effect> {
        let UseCurrentFilesState::Sending {
            transfer_id,
            stage: SendStage::NegotiatingBase,
            preview_token: Some(token),
            ..
        } = self.state.clone()
        else {
            return Vec::new();
        };
        self.op_gen += 1;
        if let UseCurrentFilesState::Sending { stage, .. } = &mut self.state {
            *stage = SendStage::PreparingBundle;
        }
        vec![Effect::ActLocal {
            op_gen: self.op_gen,
            action: Action::Transfer {
                action: Box::new(TransferAction::PrepareOutgoing {
                    transfer_id,
                    project: self.ctx.local_project.clone(),
                    worktree: self.ctx.local_worktree.path.clone(),
                    token,
                    force_seed: false,
                    candidate_bases,
                    departure_transfer_id: None,
                    is_return: false,
                }),
            },
        }]
    }

    pub(crate) fn apply(&mut self, event: UseCurrentFilesEvent) -> Vec<Effect> {
        match event {
            UseCurrentFilesEvent::PairingsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                match result {
                    Ok(pairings) if pairings.len() > 1 => {
                        let items = pairings
                            .into_iter()
                            .map(|p| PairingSuggestion {
                                project_id: p.dest_project_id,
                                root: p.dest_main_root,
                                origin_url: p.origin_url,
                            })
                            .collect();
                        self.state = UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::Suggestions {
                                items,
                                ambiguous: true,
                            },
                            error: None,
                        };
                        Vec::new()
                    }
                    Ok(mut pairings) if pairings.len() == 1 => {
                        let p = pairings.remove(0);
                        self.enter_preview(
                            Some(p.pairing_id),
                            p.dest_project_id,
                            p.dest_main_root,
                            TransferMode::WorkingTree {},
                            false,
                            None,
                            None,
                        )
                    }
                    Ok(_) => {
                        if let Some(origin_url) = self.ctx.origin_url.clone() {
                            self.op_gen += 1;
                            vec![Effect::FetchRemote {
                                op_gen: self.op_gen,
                                server_id: self.ctx.server_id.clone(),
                                query: TransferFetch::SuggestPairings { origin_url },
                            }]
                        } else {
                            self.state = UseCurrentFilesState::ResolvingPairing {
                                status: PairingStatus::NoMatch,
                                error: None,
                            };
                            Vec::new()
                        }
                    }
                    Err(e) => {
                        self.state = UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::NoMatch,
                            error: Some(e),
                        };
                        Vec::new()
                    }
                }
            }
            UseCurrentFilesEvent::SuggestionsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                self.state = match result {
                    Ok((items, ambiguous)) if !items.is_empty() => {
                        UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::Suggestions { items, ambiguous },
                            error: None,
                        }
                    }
                    Ok(_) => UseCurrentFilesState::ResolvingPairing {
                        status: PairingStatus::NoMatch,
                        error: None,
                    },
                    Err(e) => UseCurrentFilesState::ResolvingPairing {
                        status: PairingStatus::NoMatch,
                        error: Some(e),
                    },
                };
                Vec::new()
            }
            UseCurrentFilesEvent::ConfirmSuggestion { project, root } => {
                self.op_gen += 1;
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ConfirmPairing {
                            source_store_id: self.ctx.source_store_id.clone(),
                            source_project_id: self.ctx.local_project.clone(),
                            dest_store_id: self.ctx.dest_store_id.clone(),
                            dest_channel: self.ctx.dest_channel.clone(),
                            dest_project_id: project,
                            dest_main_root: root,
                            origin_url: self.ctx.origin_url.clone(),
                        }),
                    },
                }]
            }
            UseCurrentFilesEvent::PairingConfirmed { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                match result {
                    Ok(p) => self.enter_preview(
                        Some(p.pairing_id),
                        p.dest_project_id,
                        p.dest_main_root,
                        TransferMode::WorkingTree {},
                        false,
                        None,
                        None,
                    ),
                    Err(e) => {
                        if let UseCurrentFilesState::ResolvingPairing { error, .. } =
                            &mut self.state
                        {
                            *error = Some(e);
                        }
                        Vec::new()
                    }
                }
            }
            UseCurrentFilesEvent::ToggleCommittedOnly(committed_only) => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    branch,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let next_mode = if committed_only {
                    TransferMode::CommittedOnly {}
                } else {
                    TransferMode::WorkingTree {}
                };
                self.ctx.prompt = prompt;
                self.enter_preview(
                    pairing_id,
                    dest_project,
                    dest_root,
                    next_mode,
                    trust_setup,
                    None,
                    Some(branch),
                )
            }
            UseCurrentFilesEvent::ToggleTrustSetup(next) => {
                if let UseCurrentFilesState::Previewing { trust_setup, .. } = &mut self.state {
                    *trust_setup = next;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::RefreshPreview => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                self.ctx.prompt = prompt;
                self.enter_preview(
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    trust_setup,
                    None,
                    Some(branch),
                )
            }
            UseCurrentFilesEvent::PreviewReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Previewing { preview, .. } = &mut self.state {
                    *preview = match result {
                        Ok(p) => Load::Ready(p),
                        Err(e) => Load::Failed(e),
                    };
                }
                Vec::new()
            }
            UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Previewing {
                    remote_branches,
                    branch,
                    branch_error,
                    ..
                } = &mut self.state
                {
                    match result {
                        Ok(branches) => {
                            if branches.iter().any(|b| b == branch) {
                                *branch = unique_branch_name(
                                    self.ctx.local_branch.as_deref().unwrap_or("task"),
                                    "remote",
                                    &branches,
                                );
                            }
                            *branch_error = validate_destination_branch(branch, &branches);
                            self.cached_remote_branches = Some(branches.clone());
                            *remote_branches = Load::Ready(branches);
                        }
                        Err(e) => {
                            *remote_branches = Load::Failed(e);
                        }
                    }
                }
                Vec::new()
            }
            UseCurrentFilesEvent::SetBranch(next) => {
                if let UseCurrentFilesState::Previewing {
                    branch,
                    branch_error,
                    remote_branches,
                    error,
                    ..
                } = &mut self.state
                {
                    let existing = match remote_branches {
                        Load::Ready(list) => list.as_slice(),
                        _ => &[],
                    };
                    *branch_error = validate_destination_branch(&next, existing);
                    *branch = next;
                    *error = None;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::SetPrompt(next) => {
                self.ctx.prompt = next.clone();
                if let UseCurrentFilesState::Previewing { prompt, error, .. } = &mut self.state {
                    *prompt = next;
                    *error = None;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::Send {
                transfer_id,
                request_id,
            } => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    preview: Load::Ready(preview),
                    branch,
                    branch_error,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if branch_error.is_some() || branch.trim().is_empty() {
                    return Vec::new();
                }
                if prompt.trim().is_empty() {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some("Enter a new prompt to send with these files.".to_owned());
                    }
                    return Vec::new();
                }
                if preview.total_bytes > MAX_TRANSFER_BUNDLE_BYTES {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some(format!(
                            "Files ({}) exceed the {} transfer limit.",
                            format_bytes(preview.total_bytes),
                            format_bytes(MAX_TRANSFER_BUNDLE_BYTES)
                        ));
                    }
                    return Vec::new();
                }
                self.op_gen += 1;
                let local_head = preview.token.head.clone();
                let total_bytes = preview.total_bytes;
                let preview_token = preview.token;
                // Negotiate shared history via CommonCommits before preparing
                // the bundle so paired checkouts produce incremental bundles
                // instead of always sending full history.
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch: branch.trim().to_owned(),
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    stage: SendStage::NegotiatingBase,
                    preview_token: Some(preview_token),
                    manifest: None,
                    local_head: local_head.clone(),
                    bytes_sent: 0,
                    total_bytes,
                };
                vec![Effect::ListLocalCandidateCommits {
                    op_gen: self.op_gen,
                    path: PathBuf::from(&self.ctx.local_worktree.path),
                    fallback_head: local_head,
                }]
            }
            UseCurrentFilesEvent::CandidateCommitsReady { op_gen, candidates } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    dest_project,
                    stage: SendStage::NegotiatingBase,
                    preview_token: Some(_),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if candidates.is_empty() {
                    return self.prepare_outgoing(Vec::new());
                }
                self.op_gen += 1;
                vec![Effect::FetchRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    query: TransferFetch::CommonCommits {
                        project: dest_project,
                        candidates,
                    },
                }]
            }
            UseCurrentFilesEvent::CommonCommitsReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                // Fall back to empty candidate_bases (full seed) only when
                // negotiation fails or finds no shared commits.
                self.prepare_outgoing(result.unwrap_or_default())
            }
            UseCurrentFilesEvent::BundlePrepared { op_gen, result, .. } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(error) => {
                        let (stale, err) = if is_preview_changed_error(&error) {
                            (
                                Some(
                                    "Local files changed since preview. Review the refreshed snapshot and retry."
                                        .to_owned(),
                                ),
                                None,
                            )
                        } else {
                            (None, Some(error))
                        };
                        return self.bounce_to_preview(
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            branch,
                            prompt,
                            trust_setup,
                            stale,
                            err,
                        );
                    }
                };
                self.op_gen += 1;
                let total_bytes = manifest.bundle_bytes;
                let departure_tip = manifest.tip_oid.clone();
                let local_head = manifest.source_head.clone();
                self.state = UseCurrentFilesState::Sending {
                    pairing_id: pairing_id.clone(),
                    dest_project: dest_project.clone(),
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id: transfer_id.clone(),
                    request_id,
                    stage: SendStage::StagingRemote,
                    preview_token: None,
                    manifest: Some(manifest.clone()),
                    local_head,
                    bytes_sent: 0,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::StageBegin {
                            transfer_id,
                            direction: TransferDirection::Incoming {},
                            project: dest_project,
                            // Local pairings live on the Mac daemon, not the destination.
                            pairing_id: None,
                            manifest,
                            departure_transfer_id: None,
                            departure_tip: Some(departure_tip),
                        }),
                    },
                }]
            }
            UseCurrentFilesEvent::StageBegan { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    manifest: Some(manifest),
                    local_head,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        pairing_id,
                        dest_project,
                        dest_root,
                        mode,
                        branch,
                        prompt,
                        trust_setup,
                        None,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id: transfer_id.clone(),
                    request_id,
                    stage: SendStage::Uploading,
                    preview_token: None,
                    manifest: Some(manifest.clone()),
                    local_head,
                    bytes_sent: 0,
                    total_bytes: manifest.bundle_bytes,
                };
                vec![Effect::UploadBundle {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    transfer_id,
                    expected_bytes: manifest.bundle_bytes,
                    expected_sha256: manifest.bundle_sha256,
                    max_bytes: MAX_TRANSFER_BUNDLE_BYTES,
                }]
            }
            UseCurrentFilesEvent::UploadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Sending { bytes_sent, .. } = &mut self.state {
                    *bytes_sent = (*bytes_sent).max(bytes);
                }
                Vec::new()
            }
            UseCurrentFilesEvent::UploadFinished { op_gen, result, .. } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    manifest: Some(manifest),
                    local_head,
                    total_bytes,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        pairing_id,
                        dest_project,
                        dest_root,
                        mode,
                        branch,
                        prompt,
                        trust_setup,
                        None,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let expected_ref = format!("{INCOMING_REF_PREFIX}{}", transfer_id.0);
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project: dest_project.clone(),
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id: transfer_id.clone(),
                    request_id,
                    stage: SendStage::Importing,
                    preview_token: None,
                    manifest: Some(manifest.clone()),
                    local_head,
                    bytes_sent: total_bytes,
                    total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ImportStaged {
                            transfer_id,
                            project: dest_project,
                            expected_ref,
                            manifest,
                        }),
                    },
                }]
            }
            UseCurrentFilesEvent::Imported { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    manifest: Some(manifest),
                    local_head,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        pairing_id,
                        dest_project,
                        dest_root,
                        mode,
                        branch,
                        prompt,
                        trust_setup,
                        None,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let launch = RemoteLaunch {
                    request_id,
                    store_id: self.ctx.dest_store_id.clone(),
                    channel: self.ctx.dest_channel.clone(),
                    digest: None,
                    project: dest_project,
                    target: LaunchTarget::NewWorktree {
                        start: None,
                        base: None,
                        name: Some(branch.clone()),
                    },
                    agent: self.ctx.agent.clone(),
                    prompt,
                    attachments: Vec::new(),
                    snapshot: Some(transfer_id.0.clone()),
                    trust_setup,
                };
                let origin = TransferOrigin {
                    transfer_id: transfer_id.clone(),
                    departure_transfer_id: None,
                    departure_tip: Some(manifest.tip_oid),
                    local_project: Some(self.ctx.local_project.clone()),
                    local_branch: self.ctx.local_branch.clone(),
                    local_head_at_departure: Some(local_head),
                    return_transport_tip: None,
                };
                self.state = UseCurrentFilesState::HandedOff {
                    request_id,
                    transfer_id,
                };
                vec![
                    Effect::SubmitRemoteLaunch {
                        op_gen: self.op_gen,
                        server_id: self.ctx.server_id.clone(),
                        launch: Box::new(launch),
                        origin_host: HostId::Local,
                        origin_session: self.ctx.origin_session,
                        label: format!("{} › {branch}", self.ctx.host_name),
                        origin,
                    },
                    Effect::Close,
                ]
            }
            UseCurrentFilesEvent::Cancel => {
                self.op_gen += 1;
                let mut effects = Vec::new();
                if let UseCurrentFilesState::Sending { transfer_id, .. } = &self.state {
                    effects.push(Effect::CancelTransfer {
                        host: HostId::Remote(self.ctx.server_id.clone()),
                        transfer_id: transfer_id.clone(),
                    });
                }
                effects.push(Effect::Close);
                effects
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Bring changes back… (`BringBackMachine`)
// ---------------------------------------------------------------------------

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
            Self::StagingLocal => "Reserving space on This Mac…".to_owned(),
            Self::Downloading => format!("Downloading from {host}…"),
            Self::ImportingLocal => "Importing return bundle…".to_owned(),
            Self::CreatingWorktree => "Creating new review worktree…".to_owned(),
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
        branch: String,
        branch_error: Option<String>,
        local_branches: Load<Vec<String>>,
        error: Option<String>,
    },
    Returning {
        mode: TransferMode,
        branch: String,
        transfer_id: TransferId,
        stage: ReturnStage,
        manifest: Option<TransferManifest>,
        bytes_received: u64,
        total_bytes: u64,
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
        result: Result<(Box<TransferRecord>, TransferManifest), String>,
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

    pub(crate) fn filtered_projects(&self) -> Vec<&LocalGitProject> {
        let filter = match &self.state {
            BringBackState::PickingLocalRepo { filter, .. } => filter.trim(),
            _ => "",
        };
        if filter.is_empty() {
            return self.ctx.local_projects.iter().collect();
        }
        let needle = filter.to_ascii_lowercase();
        self.ctx
            .local_projects
            .iter()
            .filter(|p| {
                p.name.to_ascii_lowercase().contains(&needle)
                    || p.main_root.to_ascii_lowercase().contains(&needle)
            })
            .collect()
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

    pub(crate) fn can_confirm(&self) -> bool {
        self.ctx.local_project.is_some()
            && matches!(
                &self.state,
                BringBackState::Inspecting {
                    preview: Load::Ready(_),
                    branch,
                    branch_error: None,
                    local_branches: Load::Ready(_),
                    ..
                } if !branch.trim().is_empty()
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
        self.state = BringBackState::Inspecting {
            mode,
            preview: Load::Loading,
            branch,
            branch_error: None,
            local_branches: Load::Loading,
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
                self.reload_preview(mode, branch, None)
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
                if let BringBackState::Inspecting {
                    local_branches,
                    branch,
                    branch_error,
                    ..
                } = &mut self.state
                {
                    match result {
                        Ok(branches) => {
                            if branches.iter().any(|b| b == branch) {
                                *branch = unique_branch_name(
                                    self.ctx.remote_branch.as_deref().unwrap_or("remote"),
                                    "review",
                                    &branches,
                                );
                            }
                            *branch_error = validate_destination_branch(branch, &branches);
                            *local_branches = Load::Ready(branches);
                        }
                        Err(e) => {
                            *local_branches = Load::Failed(e);
                        }
                    }
                }
                Vec::new()
            }
            BringBackEvent::SetBranch(next) => {
                if let BringBackState::Inspecting {
                    branch,
                    branch_error,
                    local_branches,
                    error,
                    ..
                } = &mut self.state
                {
                    let existing = match local_branches {
                        Load::Ready(list) => list.as_slice(),
                        _ => &[],
                    };
                    *branch_error = validate_destination_branch(&next, existing);
                    *branch = next;
                    *error = None;
                }
                Vec::new()
            }
            BringBackEvent::Confirm { transfer_id } => {
                let BringBackState::Inspecting {
                    mode,
                    preview: Load::Ready(preview),
                    branch,
                    branch_error: None,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if branch.trim().is_empty() {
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
                self.state = BringBackState::Returning {
                    mode,
                    branch: branch.trim().to_owned(),
                    transfer_id: transfer_id.clone(),
                    stage: ReturnStage::PreparingRemote,
                    manifest: None,
                    bytes_received: 0,
                    total_bytes: preview.total_bytes,
                };
                vec![Effect::ActRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    action: Action::Transfer {
                        action: Box::new(TransferAction::PrepareOutgoing {
                            transfer_id,
                            project: self.ctx.remote_project.clone(),
                            worktree: self.ctx.remote_worktree.path.clone(),
                            token: preview.token,
                            force_seed: false,
                            candidate_bases,
                            departure_transfer_id,
                            is_return: true,
                        }),
                    },
                }]
            }
            BringBackEvent::Prepared { op_gen, result } => {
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
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(error) => {
                        let msg = if is_preview_changed_error(&error) {
                            "Remote files changed since preview. Review the refreshed snapshot or choose the last committed revision."
                                .to_owned()
                        } else {
                            error
                        };
                        return self.reload_preview(mode, branch, Some(msg));
                    }
                };
                self.op_gen += 1;
                let total_bytes = manifest.bundle_bytes;
                let departure_transfer_id = self.ctx.origin.as_ref().map(|o| o.transfer_id.clone());
                let departure_tip = self
                    .ctx
                    .origin
                    .as_ref()
                    .and_then(|o| o.departure_tip.clone());
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id: transfer_id.clone(),
                    stage: ReturnStage::StagingLocal,
                    manifest: Some(manifest.clone()),
                    bytes_received: 0,
                    total_bytes,
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::StageBegin {
                            transfer_id,
                            direction: TransferDirection::Return {},
                            project: local_project,
                            pairing_id: None,
                            manifest,
                            departure_transfer_id,
                            departure_tip,
                        }),
                    },
                }]
            }
            BringBackEvent::StageBegan { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    manifest: Some(manifest),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                self.op_gen += 1;
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id: transfer_id.clone(),
                    stage: ReturnStage::Downloading,
                    manifest: Some(manifest.clone()),
                    bytes_received: 0,
                    total_bytes: manifest.bundle_bytes,
                };
                vec![Effect::DownloadBundle {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    transfer_id,
                    transfer_kind: "returns".to_owned(),
                    max_bytes: MAX_TRANSFER_BUNDLE_BYTES,
                }]
            }
            BringBackEvent::DownloadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let BringBackState::Returning { bytes_received, .. } = &mut self.state {
                    *bytes_received = (*bytes_received).max(bytes);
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
                    manifest: Some(manifest),
                    total_bytes,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                self.op_gen += 1;
                let expected_ref = format!("{RETURNS_REF_PREFIX}{}", transfer_id.0);
                self.state = BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id: transfer_id.clone(),
                    stage: ReturnStage::ImportingLocal,
                    manifest: Some(manifest.clone()),
                    bytes_received: total_bytes,
                    total_bytes,
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ImportStaged {
                            transfer_id,
                            project: local_project,
                            expected_ref,
                            manifest,
                        }),
                    },
                }]
            }
            BringBackEvent::Imported { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let BringBackState::Returning {
                    mode,
                    branch,
                    transfer_id,
                    manifest,
                    total_bytes,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.reload_preview(mode, branch, Some(error));
                }
                self.op_gen += 1;
                self.state = BringBackState::Returning {
                    mode,
                    branch: branch.clone(),
                    transfer_id: transfer_id.clone(),
                    stage: ReturnStage::CreatingWorktree,
                    manifest,
                    bytes_received: total_bytes,
                    total_bytes,
                };
                let Some(local_project) = self.local_project_id().cloned() else {
                    return Vec::new();
                };
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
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
                    Effect::Toast(format!("Created review worktree {branch} on This Mac.")),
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

/// Computes the local staging bundle file path matching `chasm-daemon`'s
/// `transfers/staging/<transfer_id>.bundle` layout.
pub(crate) fn local_staging_bundle_path(
    data_dir: &std::path::Path,
    transfer_id: &TransferId,
) -> PathBuf {
    data_dir
        .join("transfers")
        .join("staging")
        .join(format!("{}.bundle", transfer_id.0))
}
