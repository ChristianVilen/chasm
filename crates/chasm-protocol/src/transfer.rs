//! Wire types for optional file copies, repository pairings, bounded bundle
//! transfers, reverse returns, and `Since departure` comparisons.
//!
//! Bulk bundle bytes never travel on the interactive `chasmd` command stream;
//! they move over `chasm bridge --transfer-upload` / `--transfer-download`.

use serde::{Deserialize, Serialize};

use crate::index::ProjectId;
use crate::remote::LaunchRequestId;

/// Default maximum compressed bundle size (512 MiB).
pub const MAX_TRANSFER_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum preview file entries included in a single IPC response.
pub const MAX_TRANSFER_PREVIEW_FILES: usize = 2_000;

/// Stable identifier for an immutable transfer record.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TransferId(pub String);

/// Direction/kind of a durable transfer record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferDirection {
    Incoming {},
    Outgoing {},
    Seed {},
    Return {},
}

/// Durable lifecycle state of a transfer record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferState {
    Preparing {},
    Receiving {},
    Staged {},
    Importing {},
    Imported {},
    Reserved {},
    SettingUp {},
    Completed {},
    Failed {},
    Canceled {},
}

/// What local content a transfer captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferMode {
    WorkingTree {},
    CommittedOnly {},
}

/// Structured error codes for transfer failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferErrorCode {
    NotGit {},
    UnbornHead {},
    Conflicted {},
    UnsupportedSparseCheckout {},
    NestedRepo {},
    UnsupportedSubmodule {},
    MissingLfsContent {},
    PreviewChanged {},
    ObjectFormatMismatch {},
    BundleTooLarge {},
    InsufficientSpace {},
    DigestMismatch {},
    LengthMismatch {},
    UnexpectedRef {},
    MissingPrerequisites {},
    InvalidBundle {},
    AlreadyBound {},
    BranchCollision {},
    SetupUncertain {},
    SetupModifiedFiles {},
    BaselineUnavailable {},
    Internal {},
}

/// Confirmed pairing between a source project and a destination checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoPairing {
    pub pairing_id: String,
    pub source_store_id: String,
    pub source_project_id: ProjectId,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub dest_project_id: ProjectId,
    pub dest_main_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_common_git_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Durable transfer record stored on the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRecord {
    pub transfer_id: TransferId,
    pub direction: TransferDirection,
    pub state: TransferState,
    pub project_id: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure_transfer_id: Option<TransferId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure_tip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_tip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_head: Option<String>,
    #[serde(default)]
    pub is_wip: bool,
    pub object_format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    pub expected_bytes: u64,
    pub received_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_request_id: Option<LaunchRequestId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<TransferErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Stability token returned by a transfer preview and rechecked on send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPreviewToken {
    pub worktree_top: String,
    pub head: String,
    pub index_tree: String,
    pub work_tree: String,
    pub mode: TransferMode,
    pub object_format: String,
}

/// One changed or untracked file entry in a transfer preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFileEntry {
    pub path: String,
    pub status: char,
    pub size_bytes: u64,
    #[serde(default)]
    pub untracked: bool,
    #[serde(default)]
    pub sensitive: bool,
}

/// The commits a transfer brings along since its base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferCommits {
    pub commits: u64,
    /// The files they change, as `HEAD` has them.
    pub files: Vec<TransferFileEntry>,
    pub omitted_files: u64,
}

/// Bounded preview of what a transfer will send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPreview {
    pub token: TransferPreviewToken,
    #[serde(default)]
    pub files: Vec<TransferFileEntry>,
    #[serde(default)]
    pub omitted_files: u64,
    /// What the commits since the asked base change, if it is known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed: Option<TransferCommits>,
    pub total_bytes: u64,
    pub tracked_changes: u64,
    pub deletions: u64,
    pub untracked_count: u64,
    pub ignored_count: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensitive_paths: Vec<String>,
}

/// Immutable bundle manifest exchanged over control IPC before bulk transfer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferManifest {
    pub transfer_id: TransferId,
    pub ref_name: String,
    pub tip_oid: String,
    pub source_head: String,
    pub tree_oid: String,
    #[serde(default)]
    pub is_wip: bool,
    pub object_format: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prerequisites: Vec<String>,
    #[serde(default)]
    pub is_seed: bool,
    pub bundle_bytes: u64,
    pub bundle_sha256: String,
    /// The address of the repository's `origin`, without credentials, for a
    /// new copy to have the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// Endpoint tree comparison for `Since departure`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SinceDepartureDiff {
    Available {
        departure_tip: String,
        target_tip: String,
        files: Vec<(char, String)>,
    },
    Unavailable {
        reason: String,
    },
}

/// A suggested pairing candidate matching a normalized origin URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingSuggestion {
    pub project_id: ProjectId,
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
}

/// Actions grouped under [`Action::Transfer`](crate::Action::Transfer).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferAction {
    ConfirmPairing {
        source_store_id: String,
        source_project_id: ProjectId,
        dest_store_id: String,
        dest_channel: String,
        dest_project_id: ProjectId,
        dest_main_root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_url: Option<String>,
    },
    DeletePairing {
        pairing_id: String,
    },
    PrepareOutgoing {
        transfer_id: TransferId,
        project: ProjectId,
        worktree: String,
        token: TransferPreviewToken,
        #[serde(default)]
        force_seed: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        candidate_bases: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departure_transfer_id: Option<TransferId>,
        #[serde(default)]
        is_return: bool,
    },
    StageBegin {
        transfer_id: TransferId,
        direction: TransferDirection,
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pairing_id: Option<String>,
        manifest: TransferManifest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departure_transfer_id: Option<TransferId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departure_tip: Option<String>,
    },
    ImportStaged {
        transfer_id: TransferId,
        project: ProjectId,
        expected_ref: String,
        manifest: TransferManifest,
    },
    ReserveAndSetup {
        transfer_id: TransferId,
        project: ProjectId,
        branch: String,
        #[serde(default)]
        trust_setup: bool,
    },
    CreateReturnWorktree {
        transfer_id: TransferId,
        project: ProjectId,
        branch: String,
    },
    Cancel {
        transfer_id: TransferId,
    },
    CleanupStaging {
        max_age_ms: u64,
    },
}

/// Results grouped under [`Created::Transfer`](crate::Created::Transfer).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferCreated {
    Pairing {
        pairing: RepoPairing,
    },
    Deleted {},
    Prepared {
        record: Box<TransferRecord>,
        manifest: TransferManifest,
    },
    Updated {
        record: Box<TransferRecord>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        setup_modified_files: Vec<String>,
    },
    Cleaned {
        removed_files: u64,
    },
}

/// Queries grouped under [`FetchReq::Transfer`](crate::FetchReq::Transfer).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferFetch {
    ListPairings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_project: Option<ProjectId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dest_store_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dest_channel: Option<String>,
    },
    SuggestPairings {
        origin_url: String,
    },
    Preview {
        project: ProjectId,
        worktree: String,
        mode: TransferMode,
        /// A branch or commit: with one, the preview tells the
        /// [`TransferCommits`] since the last commit `HEAD` shares with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    Status {
        transfer_id: TransferId,
    },
    CommonCommits {
        project: ProjectId,
        candidates: Vec<String>,
    },
    SinceDeparture {
        project: ProjectId,
        transfer_id: TransferId,
        target_tip: String,
    },
}

/// Responses grouped under [`FetchBody::Transfer`](crate::FetchBody::Transfer).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferFetchBody {
    Pairings {
        pairings: Vec<RepoPairing>,
    },
    Suggestions {
        suggestions: Vec<PairingSuggestion>,
        ambiguous: bool,
    },
    Preview {
        preview: TransferPreview,
    },
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<Box<TransferRecord>>,
    },
    CommonCommits {
        oids: Vec<String>,
    },
    SinceDeparture {
        diff: SinceDepartureDiff,
    },
}
