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
    /// What the branch merges into, which its commits are listed since.
    pub base: Option<String>,
    pub origin_url: Option<String>,
    pub origin_session: Option<chasm_model::SessionId>,
    pub prompt: String,
    /// What is attached to the chat's draft, as this machine has it.
    pub attachments: Vec<chasm_model::Attachment>,
    pub agent: LaunchAgent,
    /// The server's project and what was sent there by the launch this one
    /// tries again. It goes by itself if the files are still the same.
    pub again: Option<(ProjectId, CurrentFiles)>,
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

/// Active send phase for [`UseCurrentFilesMachine`]. Keeps `preview_token`
/// strictly inside `NegotiatingBase` and `manifest`/progress strictly inside
/// [`BundleTransfer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendPhase {
    NegotiatingBase { preview_token: TransferPreviewToken },
    Transfer(BundleTransfer),
}

impl SendPhase {
    pub(crate) fn stage(&self) -> SendStage {
        match self {
            Self::NegotiatingBase { .. } => SendStage::NegotiatingBase,
            Self::Transfer(transfer) => match transfer.phase {
                BundlePhase::Preparing => SendStage::PreparingBundle,
                BundlePhase::Staging { .. } => SendStage::StagingRemote,
                BundlePhase::Copying { .. } => SendStage::Uploading,
                BundlePhase::Importing { .. } => SendStage::Importing,
            },
        }
    }

    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::NegotiatingBase { .. } => None,
            Self::Transfer(transfer) => transfer.progress(),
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
        branch: BranchSelection,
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
        local_head: String,
        phase: SendPhase,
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
        result: Result<(Box<TransferRecord>, TransferManifest), TransferFailure>,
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
    /// What the user sent.
    sent: Option<CurrentFiles>,
}

/// What a preview of the files to send starts from.
struct PreviewSetup {
    pairing_id: Option<String>,
    dest_project: ProjectId,
    dest_root: String,
    mode: TransferMode,
    trust_setup: bool,
    stale_error: Option<String>,
    /// The branch named already, if any.
    branch: Option<String>,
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
            sent: None,
        };
        (this, vec![Effect::FetchLocal { op_gen: 1, query }])
    }

    pub(crate) fn handle_reply(&mut self, reply: RunnerReply) -> Vec<Effect> {
        let event = match reply {
            RunnerReply::Pairings { op_gen, result } => {
                UseCurrentFilesEvent::PairingsLoaded { op_gen, result }
            }
            RunnerReply::Suggestions { op_gen, result } => {
                UseCurrentFilesEvent::SuggestionsLoaded { op_gen, result }
            }
            RunnerReply::Preview { op_gen, result } => {
                UseCurrentFilesEvent::PreviewReady { op_gen, result }
            }
            RunnerReply::Branches { op_gen, result } => {
                UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result }
            }
            RunnerReply::CandidateCommits { op_gen, candidates } => {
                UseCurrentFilesEvent::CandidateCommitsReady { op_gen, candidates }
            }
            RunnerReply::CommonCommits { op_gen, result } => {
                UseCurrentFilesEvent::CommonCommitsReady { op_gen, result }
            }
            RunnerReply::ActionCompleted {
                op_gen,
                purpose,
                result,
            } => match purpose {
                ActionPurpose::ConfirmLocalPairing => UseCurrentFilesEvent::PairingConfirmed {
                    op_gen,
                    result: expect_pairing(result),
                },
                ActionPurpose::Prepare => UseCurrentFilesEvent::BundlePrepared {
                    op_gen,
                    result: expect_prepared(result),
                },
                ActionPurpose::Stage => UseCurrentFilesEvent::StageBegan {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::Import => UseCurrentFilesEvent::Imported {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::ConfirmRemotePairing
                | ActionPurpose::Finalize
                | ActionPurpose::CreateReview
                | ActionPurpose::Discard => return Vec::new(),
            },
            RunnerReply::BundleProgress { op_gen, bytes } => {
                UseCurrentFilesEvent::UploadProgress { op_gen, bytes }
            }
            RunnerReply::BundleFinished { op_gen, result } => {
                UseCurrentFilesEvent::UploadFinished {
                    op_gen,
                    result: result.map_err(TransferFailure::into_message),
                }
            }
            _ => return Vec::new(),
        };
        self.apply(event)
    }

    /// Asks the server again what it didn't answer while it was away.
    pub(crate) fn server_back(&mut self) -> Vec<Effect> {
        match &mut self.state {
            UseCurrentFilesState::ResolvingPairing {
                status: status @ PairingStatus::NoMatch,
                error: error @ Some(_),
            } => {
                let Some(origin_url) = self.ctx.origin_url.clone() else {
                    return Vec::new();
                };
                *status = PairingStatus::Loading;
                *error = None;
                self.op_gen += 1;
                vec![Effect::FetchRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    query: TransferFetch::SuggestPairings { origin_url },
                }]
            }
            UseCurrentFilesState::Previewing {
                dest_project,
                branch,
                ..
            } if matches!(branch.existing, Load::Failed(_)) => {
                branch.existing = Load::Loading;
                vec![Effect::FetchRemoteBranches {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    project: dest_project.clone(),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Returns whether the Send button should be enabled right now.
    pub(crate) fn can_send(&self) -> bool {
        let UseCurrentFilesState::Previewing {
            preview: Load::Ready(p),
            branch,
            prompt,
            ..
        } = &self.state
        else {
            return false;
        };
        branch.is_ready_valid()
            && self.says_something(prompt)
            && p.total_bytes <= MAX_TRANSFER_BUNDLE_BYTES
    }

    /// Whether there is anything to start an agent with.
    fn says_something(&self, prompt: &str) -> bool {
        !prompt.trim().is_empty() || !self.ctx.attachments.is_empty()
    }

    /// Whether the files of a launch tried again are being checked, so that
    /// there is nothing for the user to fill in yet.
    pub(crate) fn checking_again(&self) -> bool {
        self.ctx.again.is_some() && matches!(self.state, UseCurrentFilesState::Previewing { .. })
    }

    /// Whether a launch tried again can go: its files are as they were.
    pub(crate) fn sends_again(&self) -> bool {
        let UseCurrentFilesState::Previewing { branch, .. } = &self.state else {
            return false;
        };
        self.checking_again() && !matches!(branch.existing, Load::Loading) && self.can_send()
    }

    /// Leaves a launch tried again to the user once it can't go by itself.
    fn settle_again(&mut self) {
        let Some((_, files)) = &self.ctx.again else {
            return;
        };
        let UseCurrentFilesState::Previewing {
            preview,
            branch,
            stale_error,
            ..
        } = &mut self.state
        else {
            return;
        };
        if matches!(preview, Load::Loading) || matches!(branch.existing, Load::Loading) {
            return;
        }
        let changed = matches!(preview, Load::Ready(p) if p.token != files.token);
        if changed {
            *stale_error =
                Some("The files changed since the last try. Check them, then send.".to_owned());
        }
        if changed || !self.can_send() {
            self.ctx.again = None;
        }
    }

    /// Shows the files to send to `dest_project`, as they were chosen for
    /// the launch this one tries again, if it does.
    fn first_preview(
        &mut self,
        pairing_id: String,
        dest_project: ProjectId,
        dest_root: String,
    ) -> Vec<Effect> {
        // What was chosen for one project says nothing about another.
        self.ctx
            .again
            .take_if(|(project, _)| *project != dest_project);
        let (mode, trust_setup, branch) = match &self.ctx.again {
            Some((_, f)) => (f.token.mode, f.trust_setup, Some(f.branch.clone())),
            None => (TransferMode::WorkingTree {}, false, None),
        };
        self.enter_preview(PreviewSetup {
            pairing_id: Some(pairing_id),
            dest_project,
            dest_root,
            mode,
            trust_setup,
            stale_error: None,
            branch,
        })
    }

    fn enter_preview(&mut self, setup: PreviewSetup) -> Vec<Effect> {
        let PreviewSetup {
            pairing_id,
            dest_project,
            dest_root,
            mode,
            trust_setup,
            stale_error,
            branch,
        } = setup;
        self.op_gen += 1;
        let (branch, need_branches) = BranchSelection::from_cached(
            branch,
            self.ctx.local_branch.as_deref().unwrap_or("task"),
            "remote",
            self.cached_remote_branches.as_deref(),
        );
        let prompt = self.ctx.prompt.clone();
        self.state = UseCurrentFilesState::Previewing {
            pairing_id,
            dest_project: dest_project.clone(),
            dest_root,
            mode,
            preview: Load::Loading,
            branch,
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
                base: self.ctx.base.clone(),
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

    /// Back to the preview with what was sent, and why it wasn't.
    fn bounce_to_preview(
        &mut self,
        setup: PreviewSetup,
        prompt: String,
        error: Option<String>,
    ) -> Vec<Effect> {
        self.ctx.prompt = prompt;
        let effects = self.enter_preview(setup);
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
            phase: SendPhase::NegotiatingBase { preview_token },
            ..
        } = self.state.clone()
        else {
            return Vec::new();
        };
        self.op_gen += 1;
        let (transfer, effect) = BundleTransfer::start_prepare(
            transfer_id.clone(),
            BundleDirection::Upload,
            self.op_gen,
            HostTarget::Local,
            TransferAction::PrepareOutgoing {
                transfer_id,
                project: self.ctx.local_project.clone(),
                worktree: self.ctx.local_worktree.path.clone(),
                token: preview_token,
                force_seed: false,
                candidate_bases,
                departure_transfer_id: None,
                is_return: false,
            },
        );
        if let UseCurrentFilesState::Sending { phase, .. } = &mut self.state {
            *phase = SendPhase::Transfer(transfer);
        }
        vec![effect]
    }

    pub(crate) fn apply(&mut self, event: UseCurrentFilesEvent) -> Vec<Effect> {
        match event {
            UseCurrentFilesEvent::PairingsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let again = self.ctx.again.as_ref().map(|(project, _)| project);
                let result = result.map(|mut pairings| {
                    match (pairings.iter()).position(|p| Some(&p.dest_project_id) == again) {
                        Some(at) => vec![pairings.swap_remove(at)],
                        None => pairings,
                    }
                });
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
                        self.first_preview(p.pairing_id, p.dest_project_id, p.dest_main_root)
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
                    purpose: ActionPurpose::ConfirmLocalPairing,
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
                    Ok(p) => self.first_preview(p.pairing_id, p.dest_project_id, p.dest_main_root),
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
                self.enter_preview(PreviewSetup {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode: next_mode,
                    trust_setup,
                    stale_error: None,
                    branch: Some(branch.name),
                })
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
                self.enter_preview(PreviewSetup {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    trust_setup,
                    stale_error: None,
                    branch: Some(branch.name),
                })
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
                self.settle_again();
                Vec::new()
            }
            UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Previewing { branch, .. } = &mut self.state {
                    let base = self.ctx.local_branch.as_deref().unwrap_or("task");
                    let named = branch.name.clone();
                    let own = !named.starts_with(&unique_branch_name(base, "remote", &[]));
                    // A failed launch can leave its branch on the server.
                    let (base, suffix) = match &self.ctx.again {
                        Some(_) if own => (named.as_str(), "2"),
                        _ => (base, "remote"),
                    };
                    if let Some(cached) = branch.apply_existing(result, base, suffix) {
                        self.cached_remote_branches = Some(cached);
                    }
                }
                self.settle_again();
                Vec::new()
            }
            UseCurrentFilesEvent::SetBranch(next) => {
                // The field reports text set by the sheet as an edit too.
                if let UseCurrentFilesState::Previewing { branch, error, .. } = &mut self.state
                    && branch.name != next
                {
                    branch.set_name(next);
                    *error = None;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::SetPrompt(next) => {
                self.ctx.prompt = next.clone();
                if let UseCurrentFilesState::Previewing { prompt, error, .. } = &mut self.state
                    && *prompt != next
                {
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
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if branch.error.is_some() || branch.name.trim().is_empty() {
                    return Vec::new();
                }
                if !self.says_something(&prompt) {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some("Enter a new prompt to send with these files.".to_owned());
                    }
                    return Vec::new();
                }
                if preview.total_bytes > MAX_TRANSFER_BUNDLE_BYTES {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some(format!(
                            "Files ({}) exceed the {} transfer limit.",
                            crate::fmt::bytes(preview.total_bytes),
                            crate::fmt::bytes(MAX_TRANSFER_BUNDLE_BYTES)
                        ));
                    }
                    return Vec::new();
                }
                self.op_gen += 1;
                self.ctx.again = None;
                self.sent = Some(CurrentFiles {
                    token: preview.token.clone(),
                    branch: branch.name.trim().to_owned(),
                    trust_setup,
                });
                let local_head = preview.token.head.clone();
                // Negotiate shared history via CommonCommits before preparing
                // the bundle so paired checkouts produce incremental bundles
                // instead of always sending full history.
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch: branch.name.trim().to_owned(),
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head: local_head.clone(),
                    phase: SendPhase::NegotiatingBase {
                        preview_token: preview.token,
                    },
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
                    phase: SendPhase::NegotiatingBase { .. },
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
            UseCurrentFilesEvent::BundlePrepared { op_gen, result } => {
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
                    phase: SendPhase::Transfer(mut transfer),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(failure) => {
                        let (stale, err) = match failure {
                            TransferFailure::PreviewChanged(_) => (
                                Some(
                                    "The files changed meanwhile. Check them, then send them."
                                        .to_owned(),
                                ),
                                None,
                            ),
                            other => (None, Some(other.into_message())),
                        };
                        return self.bounce_to_preview(
                            PreviewSetup {
                                pairing_id,
                                dest_project,
                                dest_root,
                                mode,
                                trust_setup,
                                stale_error: stale,
                                branch: Some(branch),
                            },
                            prompt,
                            err,
                        );
                    }
                };
                let departure_tip = manifest.tip_oid.clone();
                let local_head = manifest.source_head.clone();
                if !transfer.mark_staging(manifest) {
                    return Vec::new();
                }
                self.op_gen += 1;
                let Some(effect) = transfer.stage_effect(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    TransferDirection::Incoming {},
                    dest_project.clone(),
                    // Local pairings live on the Mac daemon, not the destination.
                    None,
                    None,
                    Some(departure_tip),
                ) else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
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
                    local_head,
                    phase: SendPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let Some(effect) =
                    transfer.advance_to_copying(self.op_gen, self.ctx.server_id.clone(), "")
                else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
            }
            UseCurrentFilesEvent::UploadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Sending {
                    phase: SendPhase::Transfer(transfer),
                    ..
                } = &mut self.state
                {
                    transfer.record_progress(bytes);
                }
                Vec::new()
            }
            UseCurrentFilesEvent::UploadFinished { op_gen, result } => {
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
                    local_head,
                    phase: SendPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let Some(effect) = transfer.advance_to_importing(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    dest_project.clone(),
                    INCOMING_REF_PREFIX,
                ) else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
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
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                let Some(manifest) = transfer.take_manifest() else {
                    return Vec::new();
                };
                self.op_gen += 1;
                let project = dest_project.clone();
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
                    attachments: self.ctx.attachments.clone(),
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
                        choice: self.sent.take().map(|files| LaunchChoice {
                            project,
                            project_name: self.ctx.local_project_name.clone(),
                            place: LaunchPlace::CurrentFiles(files),
                        }),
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
