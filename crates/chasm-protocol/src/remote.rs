//! Wire types for remote server identity, durable launches, activity
//! summaries, and remote directory/checkout browsing.

use chasm_model::{ActionId, AgentMode, ApprovalMode, Attachment, Harness, InstanceId, SessionId};
use serde::{Deserialize, Serialize};

use crate::index::{DaemonPhase, ProjectId, ProjectKind, WorktreeRef};

/// Maximum number of activity rows returned by a single
/// [`FetchReq::ActivitySince`](crate::FetchReq::ActivitySince) response.
pub const MAX_REMOTE_ACTIVITY: u32 = 500;

/// Maximum number of directory entries returned by a single
/// [`FetchReq::BrowseDirectory`](crate::FetchReq::BrowseDirectory) response.
pub const MAX_DIRECTORY_ENTRIES: u32 = 500;

/// Read-only host and daemon identity metadata for bridge status checks and
/// Settings -> Servers validation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// Persistent random identity of the daemon's database.
    pub store_id: String,
    /// Installation channel name.
    pub channel: String,
    /// Daemon process instance ID; rotates on every restart.
    pub instance: InstanceId,
    /// The daemon's spoken [`PROTOCOL`](crate::PROTOCOL).
    pub protocol: u16,
    /// Diagnostic build ID.
    pub build_id: String,
    /// Build sequence number used for upgrade ordering.
    pub build_seq: u64,
    /// Hostname reported by the OS, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Platform string (for example `linux-x86_64`), when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// The home directory of the user it runs as: what `~` means there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Current daemon lifecycle phase.
    pub phase: DaemonPhase,
    /// Whether the scheduler accepts new work.
    pub scheduler_enabled: bool,
    /// Whether durable remote launch execution is implemented on this daemon.
    #[serde(default)]
    pub remote_launch: bool,
    /// Whether remote directory browsing and checkout validation are
    /// implemented on this daemon.
    #[serde(default)]
    pub remote_browse: bool,
    /// Whether optional file-copy transfers and repository pairings are
    /// implemented on this daemon.
    #[serde(default)]
    pub remote_transfer: bool,
}

/// Logical identifier for a remote launch request, distinct from the outer
/// [`ActionId`] of any single transport attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LaunchRequestId(pub ActionId);

/// Payload of [`Action::LaunchRemote`](crate::Action::LaunchRemote).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteLaunch {
    pub request_id: LaunchRequestId,
    /// Expected destination store identity.
    pub store_id: String,
    /// Expected destination channel.
    pub channel: String,
    /// Optional client-computed canonical SHA-256 hex digest of the launch
    /// content. The daemon always verifies against the decoded payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub project: ProjectId,
    pub target: LaunchTarget,
    pub agent: LaunchAgent,
    pub prompt: String,
    /// Attachments stored on the destination host. Executors must reject
    /// those named by path (`Attachment::path`) that weren't copied there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Opaque reference to a pre-staged, verified destination-side snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// Whether the user explicitly trusted project setup hooks for a
    /// snapshot-backed launch. Older payloads omitting this field default to
    /// `false` so hooks never run without explicit consent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_setup: bool,
}

/// Where a [`RemoteLaunch`] creates or opens its session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchTarget {
    /// Creates a linked worktree on the destination host.
    NewWorktree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Opens an existing checkout or folder path on the destination host.
    Existing { path: String },
}

/// Agent settings chosen for a [`RemoteLaunch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchAgent {
    pub harness: Harness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AgentMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<ApprovalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Whether the user explicitly confirmed an extra speed tier.
    #[serde(default)]
    pub confirm_tier: bool,
}

/// Durable outcome of a [`LaunchRequestId`], independent of expiring action
/// receipts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchStatus {
    /// No record exists for this request ID. Never a terminal decision on
    /// its own because a delayed submission may still be in flight.
    Missing {},
    /// Request validated and worktree reservation persisted.
    Preparing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<WorktreeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// Worktree exists and setup steps are running or waiting to resume.
    SettingUp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<WorktreeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<String>,
    },
    /// Session and first prompt were durably committed together.
    Accepted {
        session: SessionId,
        prompt: ActionId,
        worktree: WorktreeRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// Terminal refusal before acceptance.
    Refused {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left: Option<LeftWorktree>,
    },
    /// Terminal cancellation tombstone preventing any later acceptance.
    Canceled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left: Option<LeftWorktree>,
    },
}

/// The worktree a launch made before it ended without an agent. It stays,
/// as it can hold files nothing else has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftWorktree {
    pub worktree: WorktreeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// One durable remote activity event for "While away" reconnect summaries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteActivity {
    /// Monotonically increasing cursor value (`AUTOINCREMENT`, never reused).
    pub seq: u64,
    pub kind: RemoteActivityKind,
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub at_ms: i64,
}

/// Kind of a [`RemoteActivity`] event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteActivityKind {
    WorkerStarted {},
    WorkerCompleted {},
    WorkerMerged {},
}

/// One directory entry returned by
/// [`FetchReq::BrowseDirectory`](crate::FetchReq::BrowseDirectory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
}

/// Read-only validation result for
/// [`FetchReq::ValidateCheckout`](crate::FetchReq::ValidateCheckout).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckoutValidation {
    Valid {
        path: String,
        kind: ProjectKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
    },
    Missing {},
    NotDirectory {},
    Unreadable {
        message: String,
    },
    Invalid {
        message: String,
    },
}
