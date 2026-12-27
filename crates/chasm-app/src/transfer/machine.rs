//! Pure, sans-IO state machines for the three E.3 transfer flows:
//! - [`SeedMachine`]: **Copy from This Mac…**
//! - [`UseCurrentFilesMachine`]: **Use current files**
//! - [`BringBackMachine`]: **Bring changes back…**
//!
//! Every asynchronous reply carries an `op_gen` epoch counter. State
//! transitions increment `op_gen` whenever inputs change (switching capture
//! mode, changing source repo, refreshing after `PreviewChanged`), so late
//! responses from superseded operations are dropped unconditionally.

mod bring_back;
mod seed;
mod send;

use std::path::PathBuf;

use chasm_protocol::{
    Action, CheckoutValidation, LaunchAgent, LaunchRequestId, LaunchTarget,
    MAX_TRANSFER_BUNDLE_BYTES, PairingSuggestion, ProjectId, ProjectKind, RemoteLaunch, Repo,
    RepoPairing, RepoRoot, RootStatus, Row, TransferAction, TransferDirection, TransferFetch,
    TransferId, TransferManifest, TransferMode, TransferPreview, TransferPreviewToken,
    TransferRecord, WorktreeRef,
};

use crate::hosts::{HostId, ServerId};
use crate::remote_launch::{CurrentFiles, LaunchChoice, LaunchPlace};
use crate::transfer::failure::{Machines, explain};
use crate::transfer::origin::TransferOrigin;

pub(crate) use bring_back::*;
pub(crate) use seed::*;
pub(crate) use send::*;

/// Threshold above which initial transfers show an explicit large-size notice.
pub(crate) const LARGE_TRANSFER_BYTES: u64 = 32 * 1024 * 1024;

/// Said before sending files: the branch they go on starts at this machine's
/// commit, `unpushed` commits ahead of every remote.
pub(crate) fn publishing_notice(unpushed: u64) -> Option<String> {
    let unpushed = usize::try_from(unpushed).unwrap_or(usize::MAX);
    (unpushed > 0).then(|| {
        let commits = crate::fmt::plural(unpushed, "commit", "commits");
        format!("Pushing the new branch also publishes {commits} you haven't pushed.")
    })
}

/// Incoming ref prefix expected by `chasm-daemon` for incoming/seed imports.
pub(crate) const INCOMING_REF_PREFIX: &str = "refs/chasm/incoming/";
/// Return ref prefix expected by `chasm-daemon` for reverse-return imports.
pub(crate) const RETURNS_REF_PREFIX: &str = "refs/chasm/returns/";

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

/// Shared destination branch input, loaded branch list, and derived validation
/// error used by both `UseCurrentFilesMachine` and `BringBackMachine`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchSelection {
    pub name: String,
    pub error: Option<String>,
    pub existing: Load<Vec<String>>,
}

impl BranchSelection {
    pub(crate) fn new(name: String, existing: Load<Vec<String>>) -> Self {
        let error = match &existing {
            Load::Ready(list) => validate_destination_branch(&name, list),
            _ => None,
        };
        Self {
            name,
            error,
            existing,
        }
    }

    pub(crate) fn from_cached(
        existing_name: Option<String>,
        base: &str,
        suffix: &str,
        cached: Option<&[String]>,
    ) -> (Self, bool) {
        let name = existing_name
            .unwrap_or_else(|| unique_branch_name(base, suffix, cached.unwrap_or(&[])));
        match cached {
            Some(list) => (Self::new(name, Load::Ready(list.to_vec())), false),
            None => (
                Self {
                    name,
                    error: None,
                    existing: Load::Loading,
                },
                true,
            ),
        }
    }

    pub(crate) fn set_name(&mut self, next: String) {
        let list = match &self.existing {
            Load::Ready(list) => list.as_slice(),
            _ => &[],
        };
        self.error = validate_destination_branch(&next, list);
        self.name = next;
    }

    /// Updates the existing branch list, automatically deduplicating `self.name`
    /// if it collides with one of the loaded branches. Returns a copy of the
    /// loaded branch list on success for optional caching.
    pub(crate) fn apply_existing(
        &mut self,
        result: Result<Vec<String>, String>,
        base: &str,
        suffix: &str,
    ) -> Option<Vec<String>> {
        match result {
            Ok(branches) => {
                if branches.iter().any(|b| b == &self.name) {
                    self.name = unique_branch_name(base, suffix, &branches);
                }
                self.error = validate_destination_branch(&self.name, &branches);
                let cached = branches.clone();
                self.existing = Load::Ready(branches);
                Some(cached)
            }
            Err(e) => {
                self.existing = Load::Failed(e);
                None
            }
        }
    }

    /// What is wrong with the name, or why it can't be checked.
    pub(crate) fn why_not(&self) -> Option<&str> {
        match &self.existing {
            Load::Failed(why) => Some(why),
            _ => self.error.as_deref(),
        }
    }

    pub(crate) fn is_ready_valid(&self) -> bool {
        matches!(self.existing, Load::Ready(_))
            && self.error.is_none()
            && !self.name.trim().is_empty()
    }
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

/// This machine's Git projects among `rows`, by name. One whose folder is
/// gone has nothing to copy, and nowhere for changes to go.
pub(crate) fn local_git_projects<'a>(
    rows: impl Iterator<Item = &'a Row> + Clone,
) -> Vec<LocalGitProject> {
    let main_of = |project: &ProjectId| {
        rows.clone().find_map(|row| match row {
            Row::Worktree(w) if w.project == *project && w.main => Some(w),
            _ => None,
        })
    };
    let mut projects: Vec<_> = (rows.clone())
        .filter_map(|row| match row {
            Row::Project(p) if p.kind == ProjectKind::Git => Some(p),
            _ => None,
        })
        .map(|p| {
            let main = main_of(&p.id);
            LocalGitProject {
                project: p.id.clone(),
                name: p.name.clone(),
                main_root: main.map_or_else(|| p.root.clone(), |w| w.path.clone()),
                main_branch: main.and_then(|w| w.branch.clone()),
            }
        })
        .filter(|p| std::path::Path::new(&p.main_root).is_dir())
        .collect();
    projects.sort_by(|a, b| (&a.name, &a.main_root).cmp(&(&b.name, &b.main_root)));
    projects
}

/// Simple async load wrapper used by all three state machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

/// Explicit intent attached to every dispatched `ActLocal` / `ActRemote` effect
/// so replies are routed without inspecting action payloads or current stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActionPurpose {
    ConfirmLocalPairing,
    ConfirmRemotePairing,
    Prepare,
    Stage,
    Import,
    Finalize,
    CreateReview,
    /// Drops what a failed or cancelled transfer left; nothing waits for it.
    Discard,
}

/// Typed failure surfaced at the runner boundary so state machines never match
/// raw error substrings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TransferFailure {
    PreviewChanged(String),
    Rejected(String),
    Transport(String),
}

impl TransferFailure {
    /// The failure with a plain sentence before its own words. A changed
    /// preview has a sentence in each flow.
    pub(crate) fn explained(self, machines: &Machines<'_>) -> Self {
        match self {
            Self::Rejected(said) => Self::Rejected(explain(&said, machines)),
            Self::Transport(said) => Self::Transport(explain(&said, machines)),
            changed @ Self::PreviewChanged(_) => changed,
        }
    }

    pub(crate) fn into_message(self) -> String {
        match self {
            Self::PreviewChanged(msg) | Self::Rejected(msg) | Self::Transport(msg) => msg,
        }
    }
}

/// Normalized result payload of a dispatched transfer action.
#[derive(Clone, Debug)]
pub(crate) enum ActionOutcome {
    Pairing(RepoPairing),
    Prepared {
        record: Box<TransferRecord>,
        manifest: TransferManifest,
    },
    Updated(Box<TransferRecord>),
    Empty,
}

/// Result callback payload for asynchronous operations routed through
/// [`crate::transfer::runner::run_effects`].
#[derive(Clone, Debug)]
pub(crate) enum RunnerReply {
    Preview {
        op_gen: u64,
        result: Result<TransferPreview, String>,
    },
    RepoSize {
        op_gen: u64,
        bytes: u64,
    },
    /// The folder new projects go in on the server; `None` when unknown.
    RemoteRoot {
        op_gen: u64,
        root: Option<String>,
    },
    /// The server's home directory; `None` when it doesn't tell.
    RemoteHome {
        op_gen: u64,
        home: Option<String>,
    },
    /// What the server has at `path`.
    DestChecked {
        op_gen: u64,
        path: String,
        found: CheckoutValidation,
    },
    Pairings {
        op_gen: u64,
        result: Result<Vec<RepoPairing>, String>,
    },
    Suggestions {
        op_gen: u64,
        result: Result<(Vec<PairingSuggestion>, bool), String>,
    },
    CandidateCommits {
        op_gen: u64,
        candidates: Vec<String>,
    },
    CommonCommits {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    Branches {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    ActionCompleted {
        op_gen: u64,
        purpose: ActionPurpose,
        result: Result<ActionOutcome, TransferFailure>,
    },
    BundleProgress {
        op_gen: u64,
        bytes: u64,
    },
    BundleFinished {
        op_gen: u64,
        result: Result<(), TransferFailure>,
    },
}

fn expect_pairing(result: Result<ActionOutcome, TransferFailure>) -> Result<RepoPairing, String> {
    match result {
        Ok(ActionOutcome::Pairing(pairing)) => Ok(pairing),
        Ok(other) => Err(format!("Unexpected pairing response: {other:?}")),
        Err(err) => Err(err.into_message()),
    }
}

fn expect_prepared(
    result: Result<ActionOutcome, TransferFailure>,
) -> Result<(Box<TransferRecord>, TransferManifest), TransferFailure> {
    match result {
        Ok(ActionOutcome::Prepared { record, manifest }) => Ok((record, manifest)),
        Ok(other) => Err(TransferFailure::Transport(format!(
            "Unexpected prepare response: {other:?}"
        ))),
        Err(err) => Err(err),
    }
}

fn expect_updated(
    result: Result<ActionOutcome, TransferFailure>,
) -> Result<Box<TransferRecord>, String> {
    match result {
        Ok(ActionOutcome::Updated(record)) => Ok(record),
        Ok(other) => Err(format!("Unexpected transfer update response: {other:?}")),
        Err(err) => Err(err.into_message()),
    }
}

/// Target host for a state-machine action effect.
#[derive(Clone, Debug)]
pub(crate) enum HostTarget {
    Local,
    Remote(ServerId),
}

impl HostTarget {
    fn act(self, op_gen: u64, purpose: ActionPurpose, action: Action) -> Effect {
        match self {
            Self::Local => Effect::ActLocal {
                op_gen,
                purpose,
                action,
            },
            Self::Remote(server_id) => Effect::ActRemote {
                op_gen,
                server_id,
                purpose,
                action,
            },
        }
    }
}

/// Direction of a [`BundleTransfer`] byte copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BundleDirection {
    Upload,
    Download,
}

/// Valid transport states shared by seed, send, and reverse-return flows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BundlePhase {
    Preparing,
    Staging {
        manifest: TransferManifest,
    },
    Copying {
        manifest: TransferManifest,
        bytes_moved: u64,
        total_bytes: u64,
    },
    Importing {
        manifest: TransferManifest,
        total_bytes: u64,
    },
}

/// Shared bundle transport state machine (`Preparing -> Staging -> Copying ->
/// Importing`). Flow-specific steps (seed destination pairing/finalizing, send
/// base negotiation/launch, return review-worktree creation) stay in the
/// owning machine outside this type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BundleTransfer {
    pub transfer_id: TransferId,
    pub direction: BundleDirection,
    pub phase: BundlePhase,
}

impl BundleTransfer {
    pub(crate) fn start_prepare(
        transfer_id: TransferId,
        direction: BundleDirection,
        op_gen: u64,
        source: HostTarget,
        action: TransferAction,
    ) -> (Self, Effect) {
        let this = Self {
            transfer_id,
            direction,
            phase: BundlePhase::Preparing,
        };
        let effect = source.act(
            op_gen,
            ActionPurpose::Prepare,
            Action::Transfer {
                action: Box::new(action),
            },
        );
        (this, effect)
    }

    /// Transitions `Preparing -> Staging` once `PrepareOutgoing` succeeds.
    pub(crate) fn mark_staging(&mut self, manifest: TransferManifest) -> bool {
        if !matches!(self.phase, BundlePhase::Preparing) {
            return false;
        }
        self.phase = BundlePhase::Staging { manifest };
        true
    }

    /// Emits `StageBegin` for the manifest held in `Staging`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage_effect(
        &self,
        op_gen: u64,
        dest: HostTarget,
        direction: TransferDirection,
        project: ProjectId,
        pairing_id: Option<String>,
        departure_transfer_id: Option<TransferId>,
        departure_tip: Option<String>,
    ) -> Option<Effect> {
        let BundlePhase::Staging { manifest } = &self.phase else {
            return None;
        };
        Some(dest.act(
            op_gen,
            ActionPurpose::Stage,
            Action::Transfer {
                action: Box::new(TransferAction::StageBegin {
                    transfer_id: self.transfer_id.clone(),
                    direction,
                    project,
                    pairing_id,
                    manifest: manifest.clone(),
                    departure_transfer_id,
                    departure_tip,
                }),
            },
        ))
    }

    /// Transitions `Staging -> Copying` and emits the upload or download effect.
    pub(crate) fn advance_to_copying(
        &mut self,
        op_gen: u64,
        server_id: ServerId,
        transfer_kind: &str,
    ) -> Option<Effect> {
        let BundlePhase::Staging { manifest } = &self.phase else {
            return None;
        };
        let manifest = manifest.clone();
        let total_bytes = manifest.bundle_bytes;
        let effect = match self.direction {
            BundleDirection::Upload => Effect::UploadBundle {
                op_gen,
                server_id,
                transfer_id: self.transfer_id.clone(),
                expected_bytes: manifest.bundle_bytes,
                expected_sha256: manifest.bundle_sha256.clone(),
                max_bytes: MAX_TRANSFER_BUNDLE_BYTES,
            },
            BundleDirection::Download => Effect::DownloadBundle {
                op_gen,
                server_id,
                transfer_id: self.transfer_id.clone(),
                transfer_kind: transfer_kind.to_owned(),
                max_bytes: MAX_TRANSFER_BUNDLE_BYTES,
            },
        };
        self.phase = BundlePhase::Copying {
            manifest,
            bytes_moved: 0,
            total_bytes,
        };
        Some(effect)
    }

    pub(crate) fn record_progress(&mut self, bytes: u64) {
        if let BundlePhase::Copying { bytes_moved, .. } = &mut self.phase {
            *bytes_moved = (*bytes_moved).max(bytes);
        }
    }

    /// Transitions `Copying -> Importing` and emits `ImportStaged`.
    pub(crate) fn advance_to_importing(
        &mut self,
        op_gen: u64,
        dest: HostTarget,
        project: ProjectId,
        ref_prefix: &str,
    ) -> Option<Effect> {
        let BundlePhase::Copying {
            manifest,
            total_bytes,
            ..
        } = &self.phase
        else {
            return None;
        };
        let manifest = manifest.clone();
        let total_bytes = *total_bytes;
        let expected_ref = format!("{ref_prefix}{}", self.transfer_id.0);
        let effect = dest.act(
            op_gen,
            ActionPurpose::Import,
            Action::Transfer {
                action: Box::new(TransferAction::ImportStaged {
                    transfer_id: self.transfer_id.clone(),
                    project,
                    expected_ref,
                    manifest: manifest.clone(),
                }),
            },
        );
        self.phase = BundlePhase::Importing {
            manifest,
            total_bytes,
        };
        Some(effect)
    }

    pub(crate) fn manifest(&self) -> Option<&TransferManifest> {
        match &self.phase {
            BundlePhase::Preparing => None,
            BundlePhase::Staging { manifest }
            | BundlePhase::Copying { manifest, .. }
            | BundlePhase::Importing { manifest, .. } => Some(manifest),
        }
    }

    pub(crate) fn take_manifest(&self) -> Option<TransferManifest> {
        self.manifest().cloned()
    }

    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match &self.phase {
            BundlePhase::Copying {
                bytes_moved,
                total_bytes,
                ..
            } if *total_bytes > 0 => Some((*bytes_moved, *total_bytes)),
            _ => None,
        }
    }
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
    /// Asks the server which folder new projects go in, and which is home.
    FetchRemoteRoot {
        op_gen: u64,
        server_id: ServerId,
    },
    /// Asks the server what it has at a destination folder.
    CheckRemoteDest {
        op_gen: u64,
        server_id: ServerId,
        path: String,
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
        purpose: ActionPurpose,
        action: Action,
    },
    ActRemote {
        op_gen: u64,
        server_id: ServerId,
        purpose: ActionPurpose,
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
        choice: Option<LaunchChoice>,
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
        /// The copy's main checkout on the server.
        worktree: WorktreeRef,
        context: Box<UseCurrentFilesContext>,
    },
    OpenLocalWorktree(WorktreeRef),
    Close,
}

/// Shortens a full commit OID for compact display.
pub(crate) fn short_oid(oid: &str) -> &str {
    &oid[..oid.len().min(8)]
}

/// The folder new projects go in on a server, from its listing: its first
/// project folder that can be read, else its home directory. `None` when it
/// lists neither.
pub(crate) fn new_project_root(repos: &[Repo], roots: &[RepoRoot]) -> Option<String> {
    (roots.iter())
        .find(|r| matches!(r.status, RootStatus::Scanned { .. }))
        .map(|r| r.path.clone())
        .or_else(|| {
            (repos.iter())
                .find(|r| r.kind == ProjectKind::Home)
                .map(|r| r.path.clone())
        })
        .filter(|path| path.starts_with('/'))
}

/// The destination suggested for a copy of `repo_name` into `root`.
pub(crate) fn default_remote_dest(root: &str, repo_name: &str) -> String {
    let leaf = repo_name.trim().trim_matches('/');
    format!("{}/{leaf}", root.trim_end_matches('/'))
}

/// What to say of a destination the server has something at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DestFound {
    /// Nothing is there.
    Free,
    /// A copy may work; the server refuses it unless the folder is empty.
    Note(String),
    /// A copy can't work.
    Blocked(String),
}

/// Judges what the server `found` at the destination `path`.
pub(crate) fn judge_remote_dest(host: &str, path: &str, found: &CheckoutValidation) -> DestFound {
    const OTHER: &str = "Choose another folder.";
    match found {
        CheckoutValidation::Missing {} => DestFound::Free,
        CheckoutValidation::Valid {
            kind: ProjectKind::Home,
            ..
        } => DestFound::Blocked(format!(
            "{path} is the home folder on {host}. Choose a new subfolder."
        )),
        CheckoutValidation::Valid {
            path: real,
            kind: ProjectKind::Git,
            main: Some(main),
            ..
        } if real == main => DestFound::Blocked(format!(
            "{path} is already a Git repository on {host}. {OTHER}"
        )),
        CheckoutValidation::Valid { .. } => DestFound::Note(format!(
            "{path} already exists on {host}. The copy only works if it is empty."
        )),
        CheckoutValidation::NotDirectory {} => {
            DestFound::Blocked(format!("{path} is a file on {host}. {OTHER}"))
        }
        CheckoutValidation::Unreadable { message } | CheckoutValidation::Invalid { message } => {
            DestFound::Blocked(format!("Can't use {path} on {host}: {message}"))
        }
    }
}

/// Returns whether `path` is a safe absolute POSIX destination path.
pub(crate) fn validate_remote_dest(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Some("Enter a destination folder on the server.".to_owned());
    }
    if !trimmed.starts_with('/') {
        return Some("Start the path with / or ~/.".to_owned());
    }
    if trimmed == "/" {
        return Some("Choose a new subfolder, not /.".to_owned());
    }
    None
}

fn filter_projects<'a>(projects: &'a [LocalGitProject], filter: &str) -> Vec<&'a LocalGitProject> {
    let filter = filter.trim();
    if filter.is_empty() {
        return projects.iter().collect();
    }
    let needle = filter.to_ascii_lowercase();
    projects
        .iter()
        .filter(|p| {
            p.name.to_ascii_lowercase().contains(&needle)
                || p.main_root.to_ascii_lowercase().contains(&needle)
        })
        .collect()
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
