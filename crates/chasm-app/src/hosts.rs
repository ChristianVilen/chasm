//! Multi-host registry and persistent remote server registrations.
//!
//! Every daemon the app talks to—the mandatory [`HostId::Local`] daemon and
//! zero or more [`HostId::Remote`] servers—owns its own [`SyncHub`],
//! [`Actions`], drafts, leases, connection/identity state, and workspace state.
//! Views capture a [`HostHandle`] when opened and keep routing through it even
//! after focus moves to another host.
//!
//! Remote registrations persist in [`SERVERS_FILE`] inside the local channel's
//! data directory, written atomically. Missing files mean zero remotes and are
//! not created during local-only startup. Malformed or unsupported files leave
//! local startup working and are never overwritten automatically.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::remote_launch::LaunchChoice;
use chasm_client::ssh::{
    AliasOutcome, AliasRegistry, HostIdentity, SshConfig, SshConnector, SshHandle, SshOptions,
    SshTransport,
};
use chasm_client::tunnel::PortForwarder;
use chasm_client::{ConnState, Connector, IdentityMismatch, Incompatible};
use chasm_core::channel::ChannelPaths;
use chasm_model::ActionId;
use chasm_protocol::{LaunchRequestId, MachineCall, Refusal, Topic};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription, Window};
use serde_json::{Value, json};

use crate::actions::Actions;
use crate::reconnect::Causes;
use crate::remote_ports::Forwards;
use crate::servers::{ServerRunner, SshServerRunner};
use crate::sync::{Lease, SyncHub};

mod known;
mod relay;
mod remote_update;
mod uninstall;

pub(crate) use remote_update::is_outdated;
pub use remote_update::{RemoteUpdate, RemoteUpdatePhase, UpdateHint};
pub use uninstall::Uninstall;

/// File name in the local channel's data directory.
pub const SERVERS_FILE: &str = "servers.json";
/// On-disk schema version for [`SERVERS_FILE`].
const SERVERS_VERSION: u32 = 1;
/// Shared deadline when saving drafts across all hosts before closing.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

/// Stable local identifier for a registered remote server entry, independent
/// of its display name or SSH alias.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerId(String);

impl ServerId {
    /// Generates a new stable server registration identifier.
    pub fn generate() -> Self {
        Self(chasm_client::new_action_id().0.to_string())
    }

    /// Parses a non-empty persisted server identifier.
    pub fn parse(raw: impl Into<String>) -> Result<Self, String> {
        let raw = raw.into();
        if raw.trim().is_empty() || raw.chars().any(char::is_control) {
            return Err(format!("invalid server id {raw:?}"));
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identifies the daemon owning a session, project, worktree, draft, or view.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostId {
    Local,
    Remote(ServerId),
}

impl serde::Serialize for HostId {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for HostId {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Self::parse(&<String as serde::Deserialize>::deserialize(from)?)
            .map_err(serde::de::Error::custom)
    }
}

impl HostId {
    /// Parses what [`Display`](fmt::Display) writes.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw == "local" {
            return Ok(Self::Local);
        }
        let id = (raw.strip_prefix("remote:")).ok_or_else(|| format!("invalid host {raw:?}"))?;
        ServerId::parse(id).map(Self::Remote)
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn remote_id(&self) -> Option<&ServerId> {
        match self {
            Self::Local => None,
            Self::Remote(id) => Some(id),
        }
    }

    /// Qualifies a native daemon identifier with this host.
    pub fn bind<T>(&self, value: T) -> Hosted<T> {
        Hosted {
            host: self.clone(),
            value,
        }
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Remote(id) => write!(f, "remote:{id}"),
        }
    }
}

/// A native daemon identifier qualified by its owning [`HostId`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hosted<T> {
    pub host: HostId,
    pub value: T,
}

impl<T> Hosted<T> {
    pub fn new(host: HostId, value: T) -> Self {
        Self { host, value }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Hosted<U> {
        Hosted {
            host: self.host,
            value: f(self.value),
        }
    }
}

/// Minimal persisted metadata for an uncertain or in-flight remote launch so
/// reconnects can query the original [`LaunchRequestId`] against the pinned
/// server store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLaunch {
    pub request_id: LaunchRequestId,
    pub project: String,
    pub branch: Option<String>,
    pub created_at_ms: i64,
    pub label: Option<String>,
    /// Optional originating draft session host/id so reconnect or restart can
    /// associate the outcome back with the draft without storing prompt text
    /// inside `servers.json`.
    pub origin_host: Option<HostId>,
    pub origin_session: Option<chasm_model::SessionId>,
    /// Durable intent flag when the user requested cancellation before the
    /// destination confirmed a terminal decision.
    pub cancel_requested: bool,
    /// Where the user chose to run it, so that it can be tried again.
    pub choice: Option<LaunchChoice>,
}

impl PendingLaunch {
    fn to_json(&self) -> Value {
        let mut obj = json!({
            "request_id": self.request_id.0.to_string(),
            "project": self.project,
            "created_at_ms": self.created_at_ms,
        });
        if let Some(branch) = &self.branch {
            obj["branch"] = json!(branch);
        }
        if let Some(label) = &self.label {
            obj["label"] = json!(label);
        }
        if let Some(origin_host) = &self.origin_host {
            obj["origin_host"] = json!(origin_host.to_string());
        }
        if let Some(origin_session) = self.origin_session {
            obj["origin_session"] = json!(origin_session.to_string());
        }
        if self.cancel_requested {
            obj["cancel_requested"] = json!(true);
        }
        if let Some(choice) = &self.choice {
            obj["choice"] = json!(choice);
        }
        obj
    }

    fn from_json(item: &Value) -> Result<Self, String> {
        let raw_id = item
            .get("request_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "pending launch missing request_id".to_owned())?;
        let action_id: ActionId = raw_id
            .parse()
            .map_err(|e| format!("invalid pending launch request_id {raw_id:?}: {e}"))?;
        let request_id = LaunchRequestId(action_id);
        let project = item
            .get("project")
            .and_then(Value::as_str)
            .ok_or_else(|| "pending launch missing project".to_owned())?
            .to_owned();
        let created_at_ms = match item.get("created_at_ms") {
            None | Some(Value::Null) => 0,
            Some(Value::Number(n)) => n
                .as_i64()
                .ok_or_else(|| "pending launch created_at_ms must be an integer".to_owned())?,
            Some(_) => {
                return Err("pending launch created_at_ms must be an integer".to_owned());
            }
        };
        let branch = match item.get("branch") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err("pending launch branch must be a string".to_owned()),
        };
        let label = match item.get("label") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err("pending launch label must be a string".to_owned()),
        };
        let origin_host = match item.get("origin_host") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(HostId::parse(s)?),
            Some(_) => {
                return Err("pending launch origin_host must be a string".to_owned());
            }
        };
        let origin_session = match item.get("origin_session") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(
                s.parse::<chasm_model::SessionId>()
                    .map_err(|e| format!("invalid pending launch origin_session {s:?}: {e}"))?,
            ),
            Some(_) => {
                return Err("pending launch origin_session must be a string".to_owned());
            }
        };
        let cancel_requested = match item.get("cancel_requested") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err("pending launch cancel_requested must be a boolean".to_owned());
            }
        };
        Ok(Self {
            request_id,
            project,
            branch,
            created_at_ms,
            label,
            origin_host,
            origin_session,
            cancel_requested,
            // Another build's choice may not be known here.
            choice: (item.get("choice"))
                .and_then(|choice| serde_json::from_value(choice.clone()).ok()),
        })
    }
}

/// A launch that ended without an agent, kept until its draft goes
/// somewhere: the draft's next Send tries it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedLaunch {
    pub launch: PendingLaunch,
    /// Why it failed; `None` when the user canceled it.
    pub reason: Option<String>,
    /// The worktree it left on the server.
    pub left: Option<chasm_protocol::LeftWorktree>,
}

impl FailedLaunch {
    fn to_json(&self) -> Value {
        let mut obj = self.launch.to_json();
        if let Some(reason) = &self.reason {
            obj["reason"] = json!(reason);
        }
        if let Some(left) = &self.left {
            obj["left"] = json!(left);
        }
        obj
    }

    fn from_json(item: &Value) -> Result<Self, String> {
        Ok(Self {
            launch: PendingLaunch::from_json(item)?,
            reason: (item.get("reason").and_then(Value::as_str)).map(str::to_owned),
            left: (item.get("left")).and_then(|left| serde_json::from_value(left.clone()).ok()),
        })
    }
}

/// Persistent desktop registration record for a remote server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerRecord {
    pub id: ServerId,
    pub display_name: String,
    pub destination: String,
    /// Pinned daemon database identity; replays are refused on mismatch.
    pub store_id: String,
    /// Pinned daemon channel name.
    pub channel: String,
    /// Optional absolute path to the remote `chasm` binary discovered during
    /// preflight when non-interactive SSH omits `~/.local/bin` from `PATH`.
    pub remote_bin: Option<String>,
    /// User explicitly chose Disconnect; stays offline across restarts until
    /// an explicit Reconnect.
    pub explicitly_disconnected: bool,
    /// Wall-clock unix milliseconds when the client last synced with this host.
    pub last_synced_ms: Option<i64>,
    /// Per-client cursor over durable remote activity events.
    pub last_activity_seq: u64,
    /// The causes for attention the app last knew of; `None` before it was
    /// ever connected.
    pub known_causes: Option<Causes>,
    /// Pending remote launches whose terminal outcomes are not yet confirmed.
    pub pending_launches: Vec<PendingLaunch>,
    /// The last launch of each draft that ended without an agent.
    pub failed_launches: Vec<FailedLaunch>,
}

impl ServerRecord {
    pub fn new(
        id: ServerId,
        display_name: impl Into<String>,
        destination: impl Into<String>,
        store_id: impl Into<String>,
        channel: impl Into<String>,
    ) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            destination: destination.into(),
            store_id: store_id.into(),
            channel: channel.into(),
            remote_bin: None,
            explicitly_disconnected: false,
            last_synced_ms: None,
            last_activity_seq: 0,
            known_causes: None,
            pending_launches: Vec::new(),
            failed_launches: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn host_id(&self) -> HostId {
        HostId::Remote(self.id.clone())
    }

    pub fn identity(&self) -> Option<HostIdentity> {
        (!self.store_id.is_empty() && !self.channel.is_empty()).then(|| HostIdentity {
            store_id: self.store_id.clone(),
            channel: self.channel.clone(),
        })
    }

    pub fn ssh_config(&self) -> SshConfig {
        let mut opts = SshOptions::new(self.destination.clone());
        if let Some(bin) = &self.remote_bin {
            opts.remote_bin = bin.clone();
        }
        let mut cfg = SshConfig::new(SshTransport::Ssh(opts), self.channel.clone());
        if !self.store_id.is_empty() {
            cfg = cfg.with_pinned_store_id(self.store_id.clone());
        }
        cfg
    }

    fn to_json(&self) -> Value {
        let launches: Vec<Value> = (self.pending_launches.iter())
            .map(PendingLaunch::to_json)
            .collect();
        let mut v = json!({
            "id": self.id.as_str(),
            "display_name": self.display_name,
            "destination": self.destination,
            "store_id": self.store_id,
            "channel": self.channel,
            "explicitly_disconnected": self.explicitly_disconnected,
            "last_activity_seq": self.last_activity_seq,
        });
        if let Some(ts) = self.last_synced_ms {
            v["last_synced_ms"] = json!(ts);
        }
        if let Some(causes) = &self.known_causes {
            v["known_causes"] = json!(causes);
        }
        if let Some(bin) = &self.remote_bin {
            v["remote_bin"] = json!(bin);
        }
        if !launches.is_empty() {
            v["pending_launches"] = json!(launches);
        }
        if !self.failed_launches.is_empty() {
            let failed: Vec<Value> = (self.failed_launches.iter())
                .map(FailedLaunch::to_json)
                .collect();
            v["failed_launches"] = json!(failed);
        }
        v
    }

    fn from_json(v: &Value) -> Result<Self, String> {
        let req_str = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("missing string field {key:?}"))
        };
        let id = ServerId::parse(req_str("id")?)?;
        let display_name = req_str("display_name")?;
        let destination = req_str("destination")?;
        let store_id = req_str("store_id")?;
        chasm_client::bridge::validate_store_id(&store_id)
            .map_err(|e| format!("invalid store_id: {e}"))?;
        let channel = req_str("channel")?;
        chasm_core::channel::Channel::parse(&channel)
            .map_err(|e| format!("invalid channel {channel:?}: {e}"))?;
        let remote_bin = match v.get("remote_bin") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.is_empty() || s.chars().any(char::is_control) {
                    return Err("remote_bin must be a non-empty path".to_owned());
                }
                Some(s.clone())
            }
            Some(_) => return Err("remote_bin must be a string".to_owned()),
        };
        let explicitly_disconnected = match v.get("explicitly_disconnected") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err("explicitly_disconnected must be a boolean".to_owned()),
        };
        let last_synced_ms = match v.get("last_synced_ms") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => Some(
                n.as_i64()
                    .ok_or_else(|| "last_synced_ms must be an integer".to_owned())?,
            ),
            Some(_) => return Err("last_synced_ms must be an integer".to_owned()),
        };
        let last_activity_seq = match v.get("last_activity_seq") {
            None | Some(Value::Null) => 0,
            Some(Value::Number(n)) => n
                .as_u64()
                .ok_or_else(|| "last_activity_seq must be a non-negative integer".to_owned())?,
            Some(_) => return Err("last_activity_seq must be a non-negative integer".to_owned()),
        };
        let known_causes = (v.get("known_causes").and_then(Value::as_array)).map(|causes| {
            // Earlier versions wrote each with its session, which its ID
            // names as well.
            (causes.iter())
                .filter_map(|cause| cause.get(1).unwrap_or(cause).as_str())
                .map(str::to_owned)
                .collect()
        });
        let mut pending_launches = Vec::new();
        let mut seen_launches = HashSet::new();
        if let Some(items) = v.get("pending_launches") {
            let arr = items
                .as_array()
                .ok_or_else(|| "pending_launches must be an array".to_owned())?;
            for item in arr {
                let launch = PendingLaunch::from_json(item)?;
                if !seen_launches.insert(launch.request_id) {
                    return Err(format!(
                        "duplicate pending launch request_id {}",
                        launch.request_id.0
                    ));
                }
                pending_launches.push(launch);
            }
        }
        let failed_launches = (v.get("failed_launches").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .filter_map(|item| FailedLaunch::from_json(item).ok())
            .collect();
        Ok(Self {
            id,
            display_name,
            destination,
            store_id,
            channel,
            remote_bin,
            explicitly_disconnected,
            last_synced_ms,
            last_activity_seq,
            known_causes,
            pending_launches,
            failed_launches,
        })
    }
}

/// Versioned disk format for [`SERVERS_FILE`].
struct ServersFile {
    path: PathBuf,
    /// When loading failed (malformed/unsupported JSON), writes are refused
    /// until resolved so the user's file is never clobbered.
    corrupt_error: Option<String>,
}

impl ServersFile {
    fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(SERVERS_FILE),
            corrupt_error: None,
        }
    }

    fn load(&mut self) -> Vec<ServerRecord> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.corrupt_error = None;
                return Vec::new();
            }
            Err(err) => {
                let msg = format!("couldn't read {}: {err}", self.path.display());
                eprintln!("chasm-app: {msg}");
                self.corrupt_error = Some(msg);
                return Vec::new();
            }
        };
        match parse_servers_json(&text) {
            Ok(records) => {
                self.corrupt_error = None;
                records
            }
            Err(err) => {
                let msg = format!("couldn't parse {}: {err}", self.path.display());
                eprintln!("chasm-app: {msg}");
                self.corrupt_error = Some(msg);
                Vec::new()
            }
        }
    }

    fn save(&self, records: &[ServerRecord]) -> Result<(), String> {
        if let Some(err) = &self.corrupt_error {
            return Err(format!(
                "refusing to overwrite unreadable servers file: {err}"
            ));
        }
        let dir = self
            .path
            .parent()
            .ok_or_else(|| format!("invalid servers file path {}", self.path.display()))?;
        let text = format_servers_json(records);
        chasm_run::session_dir::write_atomic(dir, SERVERS_FILE, text.as_bytes())
            .map_err(|err| format!("couldn't save {}: {err}", self.path.display()))
    }
}

fn format_servers_json(records: &[ServerRecord]) -> String {
    let servers: Vec<Value> = records.iter().map(ServerRecord::to_json).collect();
    let doc = json!({
        "version": SERVERS_VERSION,
        "servers": servers,
    });
    format!("{doc:#}\n")
}

fn parse_servers_json(text: &str) -> Result<Vec<ServerRecord>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing numeric version".to_owned())?;
    if version != u64::from(SERVERS_VERSION) {
        return Err(format!("unsupported version {version}"));
    }
    let items = value
        .get("servers")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing servers array".to_owned())?;
    let mut records = Vec::with_capacity(items.len());
    let mut seen_ids = HashSet::new();
    let mut aliases = AliasRegistry::new();
    for item in items {
        let record = ServerRecord::from_json(item)?;
        if !seen_ids.insert(record.id.clone()) {
            return Err(format!("duplicate server id {}", record.id));
        }
        if let Some(identity) = record.identity()
            && let AliasOutcome::Duplicate { existing_alias } =
                aliases.register(record.destination.clone(), identity.clone())
        {
            return Err(format!(
                "duplicate server identity ({}, {}) for {} (already registered as {existing_alias})",
                identity.store_id, identity.channel, record.destination
            ));
        }
        records.push(record);
    }
    Ok(records)
}

/// Clonable capability binding a view or callback to exactly one host's
/// [`SyncHub`] and [`Actions`].
#[derive(Clone)]
pub struct HostHandle {
    id: HostId,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    revoked: Arc<AtomicBool>,
}

impl HostHandle {
    pub fn id(&self) -> &HostId {
        &self.id
    }

    pub fn hub(&self) -> &Entity<SyncHub> {
        &self.hub
    }

    pub fn actions(&self) -> &Entity<Actions> {
        &self.actions
    }

    /// Returns `true` after a remote host entry has been removed from the
    /// registry so stale async callbacks can drop without mutating anything.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
}

/// Why the server `name` can't be used while its status is
/// [`HostStatus::InUse`], and what to do about it.
pub fn in_use_text(name: &str) -> String {
    format!(
        "Chasm on another computer or in another window is connected to {name}. Disconnect it \
         there, then reconnect."
    )
}

/// Effective connection and identity status for one host entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostStatus {
    ExplicitlyDisconnected,
    IdentityMismatch(IdentityMismatch),
    /// Another app, on this computer or another one, is connected to the
    /// host's chasmd, which takes one at a time.
    InUse,
    Incompatible(Incompatible),
    CrashLoop {
        detail: String,
    },
    Ready,
    Synchronizing,
    Connecting,
    Unavailable,
}

impl HostStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    pub fn from_hub(hub: &SyncHub) -> Self {
        Self::from_state(hub.state())
    }

    pub fn from_state(state: &crate::sync::state::SyncState) -> Self {
        if state.explicitly_disconnected() {
            return Self::ExplicitlyDisconnected;
        }
        if let Some(mismatch) = state.identity_mismatch() {
            return Self::IdentityMismatch(mismatch.clone());
        }
        match state.conn() {
            ConnState::Incompatible(Incompatible::Refused(Refusal::UiLocked {})) => Self::InUse,
            ConnState::Incompatible(reason) => Self::Incompatible(reason.clone()),
            ConnState::CrashLoop { detail } => Self::CrashLoop {
                detail: detail.clone(),
            },
            ConnState::Ready if state.daemon_ready() => Self::Ready,
            // Each automatic attempt would otherwise read as a change.
            ConnState::Connecting | ConnState::Negotiating if state.lost() => Self::Unavailable,
            ConnState::Ready | ConnState::Synchronizing | ConnState::Negotiating => {
                Self::Synchronizing
            }
            ConnState::Connecting => Self::Connecting,
            ConnState::Disconnected if state.locked() && !state.lost() => Self::Connecting,
            ConnState::Disconnected => Self::Unavailable,
        }
    }
}

/// One registered host daemon and all application-lifetime resources it owns.
pub struct HostEntry {
    handle: HostHandle,
    channel: String,
    record: Option<ServerRecord>,
    ssh: Option<SshHandle>,
    config_error: Option<String>,
    last_connection: u64,
    last_status: HostStatus,
    /// Why connecting failed, as last told.
    last_error: Option<String>,
    /// The record's `known_causes` changed since they were written.
    causes_unsaved: bool,
    /// When its connection last ended in this run; Unix milliseconds.
    went_ms: Option<i64>,
    remote_update: RemoteUpdate,
    uninstall: Uninstall,
    /// Opens the server's ports on this machine; `None` for this one.
    forwards: Option<Arc<dyn Forwards>>,
    /// Keeps the machine's `Index` for calls on it, also with no window open.
    /// `None` in tests that don't ask for it: without a snapshot it would
    /// keep their hubs from acting.
    _index: Option<Lease>,
    _subs: Vec<Subscription>,
}

impl HostEntry {
    /// Until when what the app shows of a server that is away was known to
    /// be so.
    pub fn known_until(&self) -> Option<i64> {
        self.went_ms
            .or_else(|| self.record.as_ref()?.last_synced_ms)
    }

    pub fn handle(&self) -> HostHandle {
        self.handle.clone()
    }

    pub fn hub(&self) -> &Entity<SyncHub> {
        &self.handle.hub
    }

    pub fn record(&self) -> Option<&ServerRecord> {
        self.record.as_ref()
    }

    /// Why the server can't be connected to while its status is
    /// [`HostStatus::Unavailable`], if that is known.
    pub fn offline_reason(&self, cx: &App) -> Option<String> {
        if self.status(cx) != HostStatus::Unavailable {
            return None;
        }
        (self.config_error.as_deref())
            .or_else(|| self.handle.hub.read(cx).state().error())
            .map(str::to_owned)
    }

    pub fn status(&self, cx: &App) -> HostStatus {
        HostStatus::from_hub(self.handle.hub.read(cx))
    }

    /// What opens the server's ports on this machine.
    pub fn forwards(&self) -> Option<Arc<dyn Forwards>> {
        self.forwards.clone()
    }

    /// What the registry is doing about the server's version.
    pub fn remote_update(&self) -> &RemoteUpdate {
        &self.remote_update
    }

    /// Where uninstalling Chasm from the server is.
    pub fn uninstall(&self) -> &Uninstall {
        &self.uninstall
    }

    fn end_forwards(&self) {
        if let Some(forwards) = &self.forwards {
            forwards.end();
        }
    }

    pub fn display_name(&self) -> &str {
        match &self.record {
            Some(record) => &record.display_name,
            None => local_display_name(),
        }
    }
}

/// The platform-appropriate display name for the local machine.
pub fn local_display_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "This Mac"
    } else {
        "This machine"
    }
}

/// [`local_display_name`] within a sentence.
pub fn local_name_in_text() -> &'static str {
    if cfg!(target_os = "macos") {
        "this Mac"
    } else {
        "this machine"
    }
}

/// Change events emitted by [`HostRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostChange {
    Added(HostId),
    Removed(HostId),
    Updated(HostId),
    Replaced(HostId),
    Reconnected { host: HostId, connection: u64 },
}

impl EventEmitter<HostChange> for HostRegistry {}

struct GlobalHosts(Entity<HostRegistry>);

impl Global for GlobalHosts {}

/// Manages the mandatory [`HostId::Local`] entry and zero or more attached
/// [`HostId::Remote`] server entries.
pub struct HostRegistry {
    local: HostEntry,
    remotes: BTreeMap<ServerId, HostEntry>,
    store: Option<ServersFile>,
    /// Tracks pinned `(store_id, channel)` identities so aliases resolving to
    /// the same store are deduplicated.
    aliases: AliasRegistry,
    /// Reaches servers over SSH to update them; `None` updates nothing.
    server_runner: Option<Arc<dyn ServerRunner>>,
    /// The last remote update operation started, so a result of one the
    /// registry no longer awaits is dropped.
    next_update_op: u64,
    /// What machines were asked to do and haven't answered.
    asked: relay::AllAsked,
    #[cfg(test)]
    offline: bool,
}

impl HostRegistry {
    /// Starts the local daemon connection, loads saved remote servers from
    /// `paths.data_dir/servers.json`, attaches each remote entry (paused if
    /// `explicitly_disconnected`), and installs the registry as a GPUI global.
    pub fn init(paths: ChannelPaths, cx: &mut App) -> Entity<Self> {
        let local_channel = paths.channel.to_string();
        let local_hub = SyncHub::start_local(paths.clone(), cx);
        let local_actions = Actions::start(HostId::Local, local_hub.clone(), cx);
        let mut store = ServersFile::new(&paths.data_dir);
        let saved = store.load();
        let registry = cx.new(|cx| {
            let local = build_entry(
                HostId::Local,
                local_channel,
                local_hub,
                local_actions,
                None,
                None,
                None,
                cx,
            );
            let mut this = Self {
                local,
                remotes: BTreeMap::new(),
                store: Some(store),
                aliases: AliasRegistry::new(),
                server_runner: Some(Arc::new(SshServerRunner::new(paths.data_dir.clone()))),
                next_update_op: 0,
                asked: Default::default(),
                #[cfg(test)]
                offline: false,
            };
            for record in saved {
                this.attach_saved_remote(record, cx);
            }
            // When each server was last heard from is kept in memory only.
            cx.on_app_quit(|this: &mut Self, _| {
                let _ = this.persist();
                async {}
            })
            .detach();
            this
        });
        cx.set_global(GlobalHosts(registry.clone()));
        registry
    }

    /// Installs an offline local-only registry with no disk persistence, for
    /// deterministic GPUI tests.
    #[cfg(test)]
    pub fn init_offline(cx: &mut App) -> Entity<Self> {
        Self::init_offline_in(None, cx)
    }

    /// Installs an offline local-only registry backed by `store_dir`, for
    /// deterministic restart/recovery tests. Saved remotes stay offline with
    /// no background SSH threads.
    #[cfg(test)]
    pub fn init_offline_in_dir(store_dir: &Path, cx: &mut App) -> Entity<Self> {
        let hub = SyncHub::new_offline(HostId::Local, "test".to_owned(), cx);
        let actions = Actions::start(HostId::Local, hub.clone(), cx);
        let mut store = ServersFile::new(store_dir);
        let saved = store.load();
        let registry = cx.new(|cx| {
            let local = build_entry(
                HostId::Local,
                "test".to_owned(),
                hub,
                actions,
                None,
                None,
                None,
                cx,
            );
            let mut this = Self {
                local,
                remotes: BTreeMap::new(),
                store: Some(store),
                aliases: AliasRegistry::new(),
                server_runner: None,
                next_update_op: 0,
                asked: Default::default(),
                offline: true,
            };
            for record in saved {
                let _ = this.attach_remote_offline(record, cx);
            }
            this
        });
        cx.set_global(GlobalHosts(registry.clone()));
        registry
    }

    /// Installs an offline local-only registry backed by `store_dir` with no
    /// background sync threads, for deterministic persistence tests.
    #[cfg(test)]
    pub(crate) fn init_offline_in(store_dir: Option<&Path>, cx: &mut App) -> Entity<Self> {
        let hub = SyncHub::new_offline(HostId::Local, "test".to_owned(), cx);
        let actions = Actions::start(HostId::Local, hub.clone(), cx);
        let mut store = store_dir.map(ServersFile::new);
        let saved = store.as_mut().map(ServersFile::load).unwrap_or_default();
        let registry = cx.new(|cx| {
            let local = build_entry(
                HostId::Local,
                "test".to_owned(),
                hub,
                actions,
                None,
                None,
                None,
                cx,
            );
            let mut this = Self {
                local,
                remotes: BTreeMap::new(),
                store,
                aliases: AliasRegistry::new(),
                server_runner: None,
                next_update_op: 0,
                asked: Default::default(),
                offline: true,
            };
            for record in saved {
                let _ = this.attach_remote_offline(record, cx);
            }
            this
        });
        cx.set_global(GlobalHosts(registry.clone()));
        registry
    }

    /// Installs a registry using a caller-supplied local connector (no
    /// `servers.json` persistence unless backed by `store_dir`), for isolated
    /// multi-daemon tests.
    #[cfg(test)]
    pub fn init_with_connector(
        channel: String,
        connector: impl Connector,
        store_dir: Option<&Path>,
        cx: &mut App,
    ) -> Entity<Self> {
        let hub =
            SyncHub::start_with_connector(HostId::Local, channel.clone(), connector, false, cx);
        let actions = Actions::start(HostId::Local, hub.clone(), cx);
        let mut store = store_dir.map(ServersFile::new);
        let saved = store.as_mut().map(ServersFile::load).unwrap_or_default();
        let registry = cx.new(|cx| {
            let local = build_entry(HostId::Local, channel, hub, actions, None, None, None, cx);
            let mut this = Self {
                local,
                remotes: BTreeMap::new(),
                store,
                aliases: AliasRegistry::new(),
                server_runner: None,
                next_update_op: 0,
                asked: Default::default(),
                offline: false,
            };
            for record in saved {
                this.attach_saved_remote(record, cx);
            }
            this
        });
        cx.set_global(GlobalHosts(registry.clone()));
        registry
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalHosts>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalHosts>().map(|g| g.0.clone())
    }

    pub fn local(&self) -> HostHandle {
        self.local.handle()
    }

    pub fn get(&self, id: &HostId) -> Option<HostHandle> {
        self.entry(id).map(HostEntry::handle)
    }

    pub fn entry(&self, id: &HostId) -> Option<&HostEntry> {
        match id {
            HostId::Local => Some(&self.local),
            HostId::Remote(server_id) => self.remotes.get(server_id),
        }
    }

    /// Returns all host handles with [`HostId::Local`] first.
    pub fn handles(&self) -> Vec<HostHandle> {
        let mut out = Vec::with_capacity(1 + self.remotes.len());
        out.push(self.local.handle());
        out.extend(self.remotes.values().map(HostEntry::handle));
        out
    }

    /// Returns all host IDs with [`HostId::Local`] first.
    pub fn host_ids(&self) -> Vec<HostId> {
        let mut out = Vec::with_capacity(1 + self.remotes.len());
        out.push(HostId::Local);
        out.extend(self.remotes.keys().cloned().map(HostId::Remote));
        out
    }

    pub fn remotes(&self) -> impl Iterator<Item = (&ServerId, &HostEntry)> {
        self.remotes.iter()
    }

    #[cfg(test)]
    pub fn remote_count(&self) -> usize {
        self.remotes.len()
    }

    pub fn is_multi_host(&self) -> bool {
        !self.remotes.is_empty()
    }

    pub fn host_display_name<'a>(&'a self, id: &'a HostId) -> &'a str {
        if let Some(entry) = self.entry(id) {
            entry.display_name()
        } else {
            match id {
                HostId::Local => local_display_name(),
                HostId::Remote(srv) => srv.as_str(),
            }
        }
    }

    /// Updates the persisted `last_activity_seq` without emitting a
    /// `HostChange::Updated` redraw storm when only the cursor advanced.
    pub fn set_activity_cursor_quiet(&mut self, id: &ServerId, seq: u64) -> Result<(), String> {
        self.update_record(id, |rec| {
            rec.last_activity_seq = seq;
            Ok(true)
        })?;
        Ok(())
    }

    /// Records the latest fresh sync timestamp in memory without rewriting
    /// `servers.json` on every delta; persisted on reconnect and on quit.
    pub fn note_synced_in_memory(&mut self, id: &ServerId, timestamp_ms: i64) {
        if let Some(record) = self.remotes.get_mut(id).and_then(|e| e.record.as_mut()) {
            record.last_synced_ms = Some(timestamp_ms);
        }
    }

    /// Notes the causes for attention the app knows of now, in memory, and
    /// returns those it knew before.
    pub fn note_causes(&mut self, id: &ServerId, causes: Causes) -> Option<Causes> {
        let entry = self.remotes.get_mut(id)?;
        let known = &mut entry.record.as_mut()?.known_causes;
        let before = known.replace(causes);
        entry.causes_unsaved |= before != *known;
        before
    }

    /// Writes what the app knows of a server it is connected to: the causes
    /// noted, and its activity up to `seq`. An app that is killed has only
    /// what was written.
    pub fn save_known(&mut self, id: &ServerId, seq: Option<u64>) {
        let Some(entry) = self.remotes.get_mut(id) else {
            return;
        };
        let Some(record) = &mut entry.record else {
            return;
        };
        let seq = seq.unwrap_or(0).max(record.last_activity_seq);
        if !entry.causes_unsaved && seq == record.last_activity_seq {
            return;
        }
        record.last_activity_seq = seq;
        let failed = self.persist().is_err();
        if let Some(entry) = self.remotes.get_mut(id) {
            entry.causes_unsaved = failed;
        }
    }

    /// Returns `Some("on <host>")` when multi-host mode is active or `id` is
    /// remote, and `None` in local-only mode so zero-remote UI stays unchanged.
    pub fn host_suffix(&self, id: &HostId) -> Option<String> {
        if self.is_multi_host() || !id.is_local() {
            Some(format!("on {}", self.host_display_name(id)))
        } else {
            None
        }
    }

    #[cfg(test)]
    pub fn pending_launches_for(&self, id: &ServerId) -> &[PendingLaunch] {
        self.remotes
            .get(id)
            .and_then(|e| e.record.as_ref())
            .map_or(&[], |r| r.pending_launches.as_slice())
    }

    #[allow(dead_code)]
    pub fn load_error(&self) -> Option<&str> {
        self.store.as_ref()?.corrupt_error.as_deref()
    }

    /// Attaches a persisted remote server record using [`SshConnector`]. If
    /// the connector config is invalid, the entry stays dormant and reports
    /// `config_error` without blocking other hosts or discarding the record.
    fn attach_saved_remote(&mut self, record: ServerRecord, cx: &mut Context<Self>) {
        let id = record.id.clone();
        let host_id = HostId::Remote(id.clone());
        let channel = record.channel.clone();
        let paused = record.explicitly_disconnected;
        if let Some(identity) = record.identity() {
            let _ = self.aliases.register(record.destination.clone(), identity);
        }
        let (hub, ssh, config_error) = match SshConnector::new(record.ssh_config()) {
            Ok(connector) => {
                let ssh = connector.handle();
                let hub = SyncHub::start_with_connector(
                    host_id.clone(),
                    channel.clone(),
                    connector,
                    paused,
                    cx,
                );
                if paused {
                    hub.update(cx, |h, cx| h.set_explicitly_disconnected(true, cx));
                }
                (hub, Some(ssh), None)
            }
            Err(err) => {
                let hub = SyncHub::new_offline(host_id.clone(), channel.clone(), cx);
                if paused {
                    hub.update(cx, |h, cx| h.set_explicitly_disconnected(true, cx));
                }
                (hub, None, Some(err))
            }
        };
        let actions = Actions::start(host_id.clone(), hub.clone(), cx);
        let entry = build_entry(
            host_id,
            channel,
            hub,
            actions,
            Some(record),
            ssh,
            config_error,
            cx,
        );
        self.remotes.insert(id, entry);
    }

    /// Registers and attaches a new remote server via [`SshConnector`],
    /// rejecting duplicate IDs, unpinned identities, or duplicate pinned
    /// `(store_id, channel)` identities.
    pub fn attach_remote_ssh(
        &mut self,
        record: ServerRecord,
        cx: &mut Context<Self>,
    ) -> Result<HostHandle, String> {
        chasm_client::bridge::validate_store_id(&record.store_id)
            .map_err(|e| format!("remote server requires a pinned store_id: {e}"))?;
        self.check_unique(&record)?;
        let connector = SshConnector::new(record.ssh_config())?;
        let ssh = connector.handle();
        self.insert_remote(record, Some(ssh), connector, cx)
    }

    /// Attaches an offline remote server entry with no background thread, for
    /// deterministic GPUI tests.
    #[cfg(test)]
    pub fn attach_remote_offline(
        &mut self,
        record: ServerRecord,
        cx: &mut Context<Self>,
    ) -> Result<HostHandle, String> {
        self.check_unique(&record)?;
        let id = record.id.clone();
        let host_id = HostId::Remote(id.clone());
        let channel = record.channel.clone();
        let paused = record.explicitly_disconnected;
        if let Some(identity) = record.identity() {
            let _ = self.aliases.register(record.destination.clone(), identity);
        }
        let hub = SyncHub::new_offline(host_id.clone(), channel.clone(), cx);
        if paused {
            hub.update(cx, |h, cx| h.set_explicitly_disconnected(true, cx));
        }
        let actions = Actions::start(host_id.clone(), hub.clone(), cx);
        let entry = build_entry(
            host_id.clone(),
            channel,
            hub,
            actions,
            Some(record),
            None,
            None,
            cx,
        );
        let handle = entry.handle();
        self.remotes.insert(id, entry);
        self.persist()?;
        cx.emit(HostChange::Added(host_id));
        cx.notify();
        Ok(handle)
    }

    fn check_unique(&self, record: &ServerRecord) -> Result<(), String> {
        if self.remotes.contains_key(&record.id) {
            return Err(format!("server {} is already registered", record.id));
        }
        if let Some(identity) = record.identity()
            && let Some(existing) = self.aliases.canonical_alias(&identity)
        {
            return Err(format!(
                "server identity ({}, {}) is already registered as {existing}",
                identity.store_id, identity.channel
            ));
        }
        Ok(())
    }

    fn insert_remote(
        &mut self,
        record: ServerRecord,
        ssh: Option<SshHandle>,
        connector: impl Connector,
        cx: &mut Context<Self>,
    ) -> Result<HostHandle, String> {
        let id = record.id.clone();
        let host_id = HostId::Remote(id.clone());
        let channel = record.channel.clone();
        let paused = record.explicitly_disconnected;
        let hub =
            SyncHub::start_with_connector(host_id.clone(), channel.clone(), connector, paused, cx);
        if paused {
            hub.update(cx, |h, cx| h.set_explicitly_disconnected(true, cx));
        }
        let actions = Actions::start(host_id.clone(), hub.clone(), cx);
        let entry = build_entry(
            host_id.clone(),
            channel,
            hub,
            actions,
            Some(record.clone()),
            ssh,
            None,
            cx,
        );
        let handle = entry.handle();
        if let Some(identity) = record.identity() {
            let _ = self.aliases.register(record.destination.clone(), identity);
        }
        self.remotes.insert(id.clone(), entry);
        if let Err(err) = self.persist() {
            self.remotes.remove(&id);
            self.rebuild_aliases();
            return Err(err);
        }
        cx.emit(HostChange::Added(host_id));
        cx.notify();
        Ok(handle)
    }

    /// Removes a remote registration, revoking its handle and pausing its
    /// transport. Local entries cannot be removed. Refuses while unresolved
    /// `pending_launches` exist so uncertain remote launches can still be
    /// reconciled after reconnect. Persists before mutating live state so a
    /// failed write never desynchronizes memory from disk.
    pub fn remove_remote(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<Option<ServerRecord>, String> {
        self.remove_remote_inner(id, false, cx)
    }

    /// Explicitly forgets a remote registration and abandons any unresolved
    /// `pending_launches` tied to its old store. Only call after deliberate
    /// user confirmation (e.g. a wiped or permanently decommissioned server).
    pub fn remove_remote_force(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<Option<ServerRecord>, String> {
        self.remove_remote_inner(id, true, cx)
    }

    fn remove_remote_inner(
        &mut self,
        id: &ServerId,
        abandon_pending_launches: bool,
        cx: &mut Context<Self>,
    ) -> Result<Option<ServerRecord>, String> {
        let Some(entry) = self.remotes.get(id) else {
            return Ok(None);
        };
        if !abandon_pending_launches
            && let Some(record) = &entry.record
            && !record.pending_launches.is_empty()
        {
            let count = record.pending_launches.len();
            let noun = if count == 1 { "launch" } else { "launches" };
            return Err(format!(
                "Can't forget {}: {count} pending {noun} must be resolved first.",
                record.display_name
            ));
        }
        let candidate = self.candidate_records(|r| r.id != *id, |_, _| {});
        self.persist_records(&candidate)?;
        let entry = self.remotes.remove(id).expect("checked contains_key");
        entry.handle.revoke();
        entry.end_forwards();
        entry.hub().update(cx, |hub, cx| {
            hub.set_explicitly_disconnected(true, cx);
            hub.pause();
        });
        self.asked_lost(&HostId::Remote(id.clone()), cx);
        self.rebuild_aliases();
        cx.emit(HostChange::Removed(HostId::Remote(id.clone())));
        cx.notify();
        Ok(entry.record)
    }

    /// Looks up a registered remote server by its pinned `(store_id, channel)`.
    pub fn find_by_identity(&self, identity: &HostIdentity) -> Option<(&ServerId, &HostEntry)> {
        self.remotes.iter().find(|(_, entry)| {
            entry.record().and_then(ServerRecord::identity).as_ref() == Some(identity)
        })
    }

    /// Renames a registered remote server without changing its pinned identity
    /// or SSH destination.
    pub fn rename_remote(
        &mut self,
        id: &ServerId,
        display_name: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed = display_name.trim();
        if trimmed.is_empty() {
            return Err("Display name must not be empty.".to_owned());
        }
        if !self.remotes.contains_key(id) {
            return Err(format!("unknown server {id}"));
        }
        let candidate = self.candidate_records(
            |_| true,
            |rid, rec| {
                if rid == id {
                    rec.display_name = trimmed.to_owned();
                }
            },
        );
        self.persist_records(&candidate)?;
        if let Some(record) = self.remotes.get_mut(id).and_then(|e| e.record.as_mut()) {
            record.display_name = trimmed.to_owned();
        }
        cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
        cx.notify();
        Ok(())
    }

    /// Explicitly re-pairs an existing server registration to a newly
    /// verified `store_id` (and optional remote binary path), replacing its
    /// SSH connector and resuming connection. Refuses while unresolved
    /// `pending_launches` belong to the old store identity.
    pub fn re_pair_remote(
        &mut self,
        id: &ServerId,
        new_store_id: String,
        new_remote_bin: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.re_pair_remote_inner(id, new_store_id, new_remote_bin, false, cx)
    }

    /// Explicitly re-pairs an existing server registration to a newly
    /// verified `store_id`, abandoning unresolved `pending_launches` from the
    /// old store. Only call after deliberate user confirmation.
    pub fn re_pair_remote_force(
        &mut self,
        id: &ServerId,
        new_store_id: String,
        new_remote_bin: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.re_pair_remote_inner(id, new_store_id, new_remote_bin, true, cx)
    }

    fn re_pair_remote_inner(
        &mut self,
        id: &ServerId,
        new_store_id: String,
        new_remote_bin: Option<String>,
        abandon_pending_launches: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        chasm_client::bridge::validate_store_id(&new_store_id)
            .map_err(|e| format!("invalid store_id: {e}"))?;
        let Some(existing) = self.remotes.get(id).and_then(|e| e.record.clone()) else {
            return Err(format!("unknown server {id}"));
        };
        if !abandon_pending_launches && !existing.pending_launches.is_empty() {
            let count = existing.pending_launches.len();
            let launches = if count == 1 {
                "launch belongs"
            } else {
                "launches belong"
            };
            return Err(format!(
                "Can't re-pair {}: {count} pending {launches} to the previous store identity.",
                existing.display_name
            ));
        }
        let new_identity = HostIdentity {
            store_id: new_store_id.clone(),
            channel: existing.channel.clone(),
        };
        if let Some((other_id, other_entry)) = self.find_by_identity(&new_identity)
            && other_id != id
        {
            return Err(format!(
                "that server identity is already registered as {}",
                other_entry.display_name()
            ));
        }
        let mut updated = existing;
        if updated.store_id != new_store_id {
            updated.failed_launches.clear();
        }
        updated.store_id = new_store_id;
        if abandon_pending_launches {
            updated.pending_launches.clear();
        }
        if new_remote_bin.is_some() {
            updated.remote_bin = new_remote_bin;
        }
        updated.last_activity_seq = 0;
        updated.last_synced_ms = None;
        updated.known_causes = None;
        updated.explicitly_disconnected = false;
        let connector = SshConnector::new(updated.ssh_config())?;
        let ssh = connector.handle();
        let candidate = self.candidate_records(
            |_| true,
            |rid, rec| {
                if rid == id {
                    *rec = updated.clone();
                }
            },
        );
        self.persist_records(&candidate)?;
        let old = self.remotes.remove(id).expect("checked contains_key");
        old.handle.revoke();
        // Another store may be another machine.
        old.end_forwards();
        old.hub().update(cx, |h, cx| {
            h.set_explicitly_disconnected(true, cx);
            h.pause();
        });
        let host_id = HostId::Remote(id.clone());
        #[cfg(test)]
        let hub = if self.offline {
            SyncHub::new_offline(host_id.clone(), updated.channel.clone(), cx)
        } else {
            SyncHub::start_with_connector(
                host_id.clone(),
                updated.channel.clone(),
                connector,
                false,
                cx,
            )
        };
        #[cfg(not(test))]
        let hub = SyncHub::start_with_connector(
            host_id.clone(),
            updated.channel.clone(),
            connector,
            false,
            cx,
        );
        let actions = Actions::start(host_id.clone(), hub.clone(), cx);
        let entry = build_entry(
            host_id.clone(),
            updated.channel.clone(),
            hub,
            actions,
            Some(updated),
            Some(ssh),
            None,
            cx,
        );
        self.remotes.insert(id.clone(), entry);
        self.asked_lost(&HostId::Remote(id.clone()), cx);
        self.rebuild_aliases();
        cx.emit(HostChange::Replaced(host_id));
        cx.notify();
        Ok(())
    }

    /// Explicitly disconnects a remote server and persists the choice so it
    /// stays offline across sleep, network changes, and restarts.
    pub fn disconnect_remote(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.update_record(id, |rec| {
            rec.explicitly_disconnected = true;
            Ok(true)
        })?;
        let hub = self
            .remotes
            .get(id)
            .expect("checked by update_record")
            .hub()
            .clone();
        hub.update(cx, |h, cx| {
            h.set_explicitly_disconnected(true, cx);
            h.pause();
        });
        if let Some(forwards) = self.remotes.get(id).and_then(HostEntry::forwards) {
            forwards.suspend();
        }
        cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
        cx.notify();
        Ok(())
    }

    /// Clears an explicit disconnect on a remote server and resumes connecting,
    /// or interrupts reconnect backoff immediately when the host dropped
    /// unexpectedly.
    pub fn reconnect_remote(
        &mut self,
        id: &ServerId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let was_explicit = self.update_record(id, |rec| {
            if !rec.explicitly_disconnected {
                return Ok(false);
            }
            rec.explicitly_disconnected = false;
            Ok(true)
        })?;
        let hub = self
            .remotes
            .get(id)
            .expect("checked by update_record")
            .hub()
            .clone();
        hub.update(cx, |h, cx| {
            h.set_explicitly_disconnected(false, cx);
            if was_explicit {
                h.resume();
            } else {
                h.retry(cx);
            }
        });
        // Ports open again once the server is known to be the right one.
        if hub.read(cx).state().identity_mismatch().is_none()
            && let Some(forwards) = self.remotes.get(id).and_then(HostEntry::forwards)
        {
            forwards.resume();
        }
        cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
        cx.notify();
        Ok(())
    }

    /// Persists a pending remote launch ID before sending the launch request.
    pub fn record_pending_launch(
        &mut self,
        id: &ServerId,
        launch: PendingLaunch,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.update_record(id, |rec| {
            if rec
                .pending_launches
                .iter()
                .any(|l| l.request_id == launch.request_id)
            {
                return Err(format!(
                    "pending launch {} already recorded",
                    launch.request_id.0
                ));
            }
            rec.pending_launches.push(launch);
            Ok(true)
        })?;
        cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
        cx.notify();
        Ok(())
    }

    /// Removes a resolved pending remote launch ID and persists the update.
    pub fn resolve_pending_launch(
        &mut self,
        id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.update_record(id, |rec| {
            let before = rec.pending_launches.len();
            rec.pending_launches.retain(|l| l.request_id != request_id);
            Ok(rec.pending_launches.len() != before)
        })? {
            cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
            cx.notify();
        }
        Ok(())
    }

    /// Keeps a pending launch that ended without an agent, `reason` saying
    /// why unless the user canceled it, in place of its draft's last one.
    pub fn fail_pending_launch(
        &mut self,
        id: &ServerId,
        request_id: LaunchRequestId,
        reason: Option<String>,
        left: Option<chasm_protocol::LeftWorktree>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.update_record(id, |rec| {
            let pending = &mut rec.pending_launches;
            let Some(at) = pending.iter().position(|l| l.request_id == request_id) else {
                return Ok(false);
            };
            let launch = pending.remove(at);
            if launch.origin_session.is_some() {
                rec.failed_launches.retain(|f| {
                    f.launch.origin_session != launch.origin_session
                        || f.launch.origin_host != launch.origin_host
                });
                rec.failed_launches.push(FailedLaunch {
                    launch,
                    reason,
                    left,
                });
            }
            Ok(true)
        })? {
            cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
            cx.notify();
        }
        Ok(())
    }

    /// Drops a failed launch that is no longer to be tried again.
    pub fn forget_failed_launch(
        &mut self,
        id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.update_record(id, |rec| {
            let before = rec.failed_launches.len();
            (rec.failed_launches).retain(|f| f.launch.request_id != request_id);
            Ok(rec.failed_launches.len() != before)
        })? {
            cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
            cx.notify();
        }
        Ok(())
    }

    /// Marks a persisted pending launch as having a pending user cancellation
    /// so reconnects dispatch `CancelLaunch` even across app restarts.
    pub fn mark_pending_launch_cancel(
        &mut self,
        id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.update_record(id, |rec| {
            let Some(existing) = rec
                .pending_launches
                .iter_mut()
                .find(|l| l.request_id == request_id)
            else {
                return Ok(false);
            };
            if existing.cancel_requested {
                return Ok(false);
            }
            existing.cancel_requested = true;
            Ok(true)
        })? {
            cx.emit(HostChange::Updated(HostId::Remote(id.clone())));
            cx.notify();
        }
        Ok(())
    }

    /// Returns a verified [`SshConfig`] for opening a separate remote terminal
    /// stream to `id`. Returns `None` when revoked, explicitly disconnected,
    /// identity-mismatched, or missing a pinned `store_id`.
    pub fn remote_terminal_config(&self, id: &ServerId, cx: &App) -> Option<SshConfig> {
        let entry = self.remotes.get(id)?;
        if entry.handle.is_revoked() {
            return None;
        }
        let record = entry.record.as_ref()?;
        if record.explicitly_disconnected {
            return None;
        }
        let hub = entry.handle.hub.read(cx);
        if hub.state().explicitly_disconnected() || hub.state().identity_mismatch().is_some() {
            return None;
        }
        if record.store_id.is_empty() || record.channel.is_empty() {
            return None;
        }
        Some(record.ssh_config())
    }

    /// Puts `forwards` in place of what opens the server's ports.
    #[cfg(test)]
    pub fn set_forwards(&mut self, id: &ServerId, forwards: Arc<dyn Forwards>) {
        self.remotes.get_mut(id).expect("a server").forwards = Some(forwards);
    }

    /// Sends bridge-level wake probes on all connected remote SSH handles.
    pub fn probe_wake_all(&self) {
        for entry in self.remotes.values() {
            if entry
                .record
                .as_ref()
                .is_some_and(|r| r.explicitly_disconnected)
            {
                continue;
            }
            if let Some(ssh) = &entry.ssh {
                ssh.probe_wake();
            }
            if let Some(forwards) = &entry.forwards {
                forwards.probe();
            }
        }
    }

    /// Flushes unsaved drafts on every remote host and returns whether any
    /// remote host still has unsaved edits or in-flight attachment imports.
    /// Used by self-restart, since [`crate::kept`] only persists local drafts.
    pub fn save_remote_drafts(cx: &mut App) -> bool {
        let Some(registry) = Self::try_global(cx) else {
            return false;
        };
        let handles = registry.read(cx).handles();
        let mut pending = false;
        for host in handles.iter().filter(|h| !h.id().is_local()) {
            pending |= host.actions.update(cx, |a, cx| {
                let unsaved = a.unsaved_count() > 0 || a.any_importing();
                if unsaved {
                    a.flush_all_drafts(cx);
                }
                unsaved
            });
        }
        pending
    }

    /// Coordinates window close across all registered hosts in two phases:
    /// 1. Flush drafts on every host concurrently and wait until all connected
    ///    hosts settle (or `CLOSE_WAIT` expires) without discarding blank tabs.
    /// 2. Check aggregate unsaved counts across every host. If any host holds
    ///    close, surface one visible warning and return without discarding any
    ///    host's untouched tabs. Only when closing is approved dispatch
    ///    `DiscardUntouched` to connected non-revoked hosts.
    pub fn window_should_close(window: &mut Window, cx: &mut App) -> bool {
        let Some(registry) = Self::try_global(cx) else {
            return true;
        };
        let mut entries: Vec<(HostHandle, String)> = {
            let r = registry.read(cx);
            r.handles()
                .into_iter()
                .map(|h| {
                    let name = r
                        .entry(h.id())
                        .map_or_else(|| h.id().to_string(), |e| e.display_name().to_owned());
                    (h, name)
                })
                .collect()
        };
        let all_handles: Vec<HostHandle> = entries.iter().map(|(h, _)| h.clone()).collect();
        // A local chasmd that refused the app takes no drafts: save local
        // drafts and typed content to disk for the next process, leaving only
        // remote hosts (if any) to flush or hold.
        let superseded = SyncHub::try_global(cx).is_some_and(|h| h.read(cx).state().superseded());
        if superseded {
            let views = crate::shell::typed_in(window, cx);
            match crate::kept::save_closing(views, cx) {
                Ok(()) => entries.retain(|(h, _)| !h.id().is_local()),
                Err(err) => eprintln!("chasm-app: keep unsaved drafts: {err}"),
            }
        }
        if entries.is_empty() {
            return true;
        }
        if entries.len() == 1 && entries[0].0.id().is_local() {
            return Actions::window_should_close_for(&entries[0].0.actions, window, cx);
        }
        let mut any_connected = false;
        let mut any_closing = false;
        for (h, _) in &entries {
            h.actions.update(cx, |a, cx| {
                if a.is_closing() {
                    any_closing = true;
                } else {
                    a.flush_all_drafts(cx);
                    if a.is_connected(cx) {
                        any_connected = true;
                    }
                }
            });
        }
        if any_closing {
            return false;
        }
        if !any_connected {
            let approved = Self::decide_close(&entries, &all_handles, cx);
            if approved {
                crate::shell::leave_typed(window, cx);
            }
            return approved;
        }
        let handle = window.window_handle();
        for (h, _) in &entries {
            h.actions.update(cx, |a, _| a.set_closing(true));
        }
        cx.spawn(async move |cx| {
            let deadline = Instant::now() + CLOSE_WAIT;
            // Phase 1: wait for drafts/imports to settle without discarding tabs.
            while Instant::now() < deadline {
                let all_settled = cx.update(|cx| {
                    entries.iter().all(|(h, _)| {
                        h.is_revoked()
                            || h.actions
                                .read_with(cx, |a, cx| !a.is_connected(cx) || a.is_settled())
                    })
                });
                if all_settled {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
            // Phase 2: decide across all hosts before any host discards tabs.
            let approved = cx.update(|cx| Self::decide_close(&entries, &all_handles, cx));
            if approved {
                // Phase 3: dispatch DiscardUntouched to connected non-revoked hosts.
                while Instant::now() < deadline {
                    let all_discarded = cx.update(|cx| {
                        let mut done = true;
                        for (h, _) in &entries {
                            if !h.is_revoked() {
                                done &= h.actions.update(cx, |a, cx| a.send_discard_untouched(cx));
                            }
                        }
                        done
                    });
                    if all_discarded {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
            }
            cx.update(|cx| {
                for (h, _) in &entries {
                    h.actions.update(cx, |a, cx| {
                        a.finish_closing();
                        cx.notify();
                    });
                }
            });
            if approved {
                let _ = handle.update(cx, |_, window, cx| {
                    crate::shell::leave_typed(window, cx);
                    window.remove_window();
                });
            }
        })
        .detach();
        false
    }

    fn decide_close(
        entries: &[(HostHandle, String)],
        notify_handles: &[HostHandle],
        cx: &mut App,
    ) -> bool {
        let mut total_unsaved = 0usize;
        let mut affected = Vec::new();
        let mut any_held = false;
        let mut any_unreachable = false;
        for (h, name) in entries {
            if h.is_revoked() {
                continue;
            }
            let (unsaved, held, connected) = h.actions.read_with(cx, |a, cx| {
                (a.unsaved_count(), a.has_close_hold(), a.is_connected(cx))
            });
            if unsaved > 0 {
                total_unsaved += unsaved;
                affected.push(name.clone());
                if !connected {
                    any_unreachable = true;
                }
            }
            any_held |= held;
        }
        if total_unsaved == 0 || any_held {
            return true;
        }
        let drafts = match total_unsaved {
            1 => "A draft isn't".to_owned(),
            n => format!("{n} drafts aren't"),
        };
        let why = if any_unreachable {
            "saved: unreachable"
        } else {
            "saved yet"
        };
        let hosts = affected.join(", ");
        let msg = format!("{drafts} {why} ({hosts}). Close again to discard, or wait.");
        for h in notify_handles {
            if !h.is_revoked() {
                h.actions
                    .update(cx, |a, cx| a.set_close_hold(Some(msg.clone()), cx));
            }
        }
        crate::app_window::held(cx);
        false
    }

    /// Transactionally edits one remote server's persisted record: clones once,
    /// applies `edit`, persists the resulting candidate set if `edit` returns
    /// `Ok(true)`, and commits that exact persisted record into `self.remotes`.
    /// Leaves live state untouched if persistence fails or `edit` returns
    /// `Ok(false)` / `Err(_)`.
    fn update_record(
        &mut self,
        id: &ServerId,
        edit: impl FnOnce(&mut ServerRecord) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let Some(entry) = self.remotes.get(id) else {
            return Err(format!("unknown server {id}"));
        };
        let Some(mut updated) = entry.record.clone() else {
            return Err(format!("missing registration record for {id}"));
        };
        if !edit(&mut updated)? {
            return Ok(false);
        }
        let candidate: Vec<ServerRecord> = self
            .remotes
            .iter()
            .filter_map(|(rid, e)| {
                if rid == id {
                    Some(updated.clone())
                } else {
                    e.record.clone()
                }
            })
            .collect();
        self.persist_records(&candidate)?;
        if let Some(entry) = self.remotes.get_mut(id) {
            entry.record = Some(updated);
        }
        Ok(true)
    }

    fn candidate_records(
        &self,
        keep: impl Fn(&ServerRecord) -> bool,
        mut edit: impl FnMut(&ServerId, &mut ServerRecord),
    ) -> Vec<ServerRecord> {
        self.remotes
            .iter()
            .filter_map(|(id, entry)| {
                let mut rec = entry.record.clone()?;
                if !keep(&rec) {
                    return None;
                }
                edit(id, &mut rec);
                Some(rec)
            })
            .collect()
    }

    fn persist_records(&self, records: &[ServerRecord]) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        store.save(records)
    }

    fn persist(&self) -> Result<(), String> {
        let records: Vec<ServerRecord> = self
            .remotes
            .values()
            .filter_map(|e| e.record.clone())
            .collect();
        self.persist_records(&records)
    }

    fn rebuild_aliases(&mut self) {
        self.aliases = AliasRegistry::new();
        for entry in self.remotes.values() {
            if let Some(record) = &entry.record
                && let Some(identity) = record.identity()
            {
                let _ = self.aliases.register(record.destination.clone(), identity);
            }
        }
    }

    fn hub_observed(&mut self, host: &HostId, cx: &mut Context<Self>) {
        let Some(entry) = (match host {
            HostId::Local => Some(&mut self.local),
            HostId::Remote(id) => self.remotes.get_mut(id),
        }) else {
            return;
        };
        let explicit = entry
            .record
            .as_ref()
            .is_some_and(|r| r.explicitly_disconnected);
        let (status, connection, error, connected) = {
            let hub = entry.hub().read(cx);
            let state = hub.state();
            let error = state.error().map(str::to_owned);
            (
                HostStatus::from_hub(hub),
                state.connection(),
                error,
                state.connected(),
            )
        };
        let error_changed = error != entry.last_error;
        entry.last_error = error;
        let reconnected =
            !explicit && connection != entry.last_connection && connection > 0 && status.is_ready();
        let status_changed = status != entry.last_status;
        let previous = std::mem::replace(&mut entry.last_status, status.clone());
        if previous.is_ready() && !status.is_ready() {
            entry.went_ms = Some(crate::sidebar::now_ms());
        }
        if status_changed && let Some(forwards) = &entry.forwards {
            let mismatch = |status: &HostStatus| matches!(status, HostStatus::IdentityMismatch(_));
            if mismatch(&status) {
                forwards.suspend();
            } else if mismatch(&previous) && !explicit {
                forwards.resume();
            }
        }
        if reconnected {
            entry.last_connection = connection;
            // The server is back: its ports needn't wait their turn.
            if let Some(forwards) = &entry.forwards {
                forwards.retry();
            }
            if let Some(record) = &mut entry.record {
                record.last_synced_ms = Some(chasm_core::clock::now_ms());
                let _ = self.persist();
            }
            cx.emit(HostChange::Reconnected {
                host: host.clone(),
                connection,
            });
            cx.notify();
        } else if status_changed || error_changed {
            cx.emit(HostChange::Updated(host.clone()));
            cx.notify();
        }
        // A connection replaced at once leaves the status as it was.
        if (status_changed || reconnected)
            && let HostId::Remote(id) = host
        {
            self.remote_status_changed(id, &previous, &status, cx);
        }
        if !connected {
            self.asked_lost(host, cx);
        }
    }
}

/// The servers whose ports are forwarded to this machine.
#[derive(Default)]
struct Forwarding(chasm_client::tunnel::Servers);

impl Global for Forwarding {}

#[allow(clippy::too_many_arguments)]
fn build_entry(
    host_id: HostId,
    channel: String,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    record: Option<ServerRecord>,
    ssh: Option<SshHandle>,
    config_error: Option<String>,
    cx: &mut Context<HostRegistry>,
) -> HostEntry {
    let last_status = HostStatus::from_hub(hub.read(cx));
    let last_connection = hub.read(cx).state().connection();
    let forwards = record.as_ref().map(|record| {
        let servers = &cx.default_global::<Forwarding>().0;
        let forwards = PortForwarder::among(record.ssh_config(), servers);
        if record.explicitly_disconnected {
            forwards.suspend();
        }
        Arc::new(forwards) as Arc<dyn Forwards>
    });
    let observe_id = host_id.clone();
    let sub = cx.observe(&hub, move |this, _, cx| {
        this.hub_observed(&observe_id, cx);
    });
    let from = host_id.clone();
    let called = cx.subscribe(&hub, move |this, _, call: &MachineCall, cx| {
        this.relay(&from, call, cx);
    });
    let index = (!cfg!(test)).then(|| hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx)));
    HostEntry {
        handle: HostHandle {
            id: host_id,
            hub,
            actions,
            revoked: Arc::new(AtomicBool::new(false)),
        },
        channel,
        record,
        ssh,
        config_error,
        last_connection,
        last_status,
        last_error: None,
        causes_unsaved: false,
        went_ms: None,
        remote_update: RemoteUpdate::default(),
        uninstall: Uninstall::default(),
        forwards,
        _index: index,
        _subs: vec![sub, called],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_record(id: &str, name: &str, dest: &str, store: &str, channel: &str) -> ServerRecord {
        ServerRecord::new(ServerId::parse(id).unwrap(), name, dest, store, channel)
    }

    #[test]
    fn servers_file_missing_returns_empty_without_creating_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ServersFile::new(dir.path());
        assert!(store.load().is_empty());
        assert!(store.corrupt_error.is_none());
        assert!(!dir.path().join(SERVERS_FILE).exists());
    }

    #[test]
    fn servers_file_round_trips_records_and_pending_launches() {
        let dir = tempfile::tempdir().unwrap();
        let store = ServersFile::new(dir.path());
        let launch_id = LaunchRequestId(chasm_client::new_action_id());
        let mut rec = make_record("srv-1", "Build", "build.local", "store-a", "stable");
        rec.explicitly_disconnected = true;
        rec.last_synced_ms = Some(1_700_000_000_000);
        rec.last_activity_seq = 42;
        rec.known_causes = Some(["turn".into()].into());
        rec.pending_launches.push(PendingLaunch {
            request_id: launch_id,
            project: "proj-1".into(),
            branch: Some("feat/remote".into()),
            created_at_ms: 1_700_000_000_123,
            label: Some("Fix CSV".into()),
            origin_host: Some(HostId::Local),
            origin_session: Some(format!("{:026}", 7).parse().unwrap()),
            cancel_requested: true,
            choice: None,
        });
        store.save(std::slice::from_ref(&rec)).unwrap();

        let mut reloaded = ServersFile::new(dir.path());
        let loaded = reloaded.load();
        assert_eq!(loaded, vec![rec]);
        assert!(reloaded.corrupt_error.is_none());
    }

    #[test]
    fn servers_file_corrupt_json_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SERVERS_FILE);
        let garbage = "{not valid json";
        std::fs::write(&path, garbage).unwrap();

        let mut store = ServersFile::new(dir.path());
        assert!(store.load().is_empty());
        assert!(store.corrupt_error.is_some());
        assert!(store.save(&[]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), garbage);
    }

    #[test]
    fn servers_file_rejects_duplicate_ids_and_deduplicates_identities() {
        let dup_id = json!({
            "version": 1,
            "servers": [
                { "id": "a", "display_name": "One", "destination": "one", "store_id": "s1", "channel": "stable" },
                { "id": "a", "display_name": "Two", "destination": "two", "store_id": "s2", "channel": "stable" }
            ]
        })
        .to_string();
        assert!(parse_servers_json(&dup_id).is_err());

        let dup_identity = json!({
            "version": 1,
            "servers": [
                { "id": "a", "display_name": "Alias1", "destination": "build-1", "store_id": "same", "channel": "stable" },
                { "id": "b", "display_name": "Alias2", "destination": "build-2", "store_id": "same", "channel": "stable" }
            ]
        })
        .to_string();
        assert!(parse_servers_json(&dup_identity).is_err());

        let missing_store = json!({
            "version": 1,
            "servers": [
                { "id": "a", "display_name": "NoStore", "destination": "build-1", "channel": "stable" }
            ]
        })
        .to_string();
        assert!(parse_servers_json(&missing_store).is_err());

        let bad_disconnect = json!({
            "version": 1,
            "servers": [
                { "id": "a", "display_name": "BadFlag", "destination": "build-1", "store_id": "s1", "channel": "stable", "explicitly_disconnected": "yes" }
            ]
        })
        .to_string();
        assert!(parse_servers_json(&bad_disconnect).is_err());
    }

    #[gpui::test]
    fn transactional_persistence_leaves_memory_intact_on_corrupt_file(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SERVERS_FILE);
        let reg = cx.update(|cx| {
            let hub = SyncHub::new_offline(HostId::Local, "test".into(), cx);
            let actions = Actions::start(HostId::Local, hub.clone(), cx);
            let mut store = ServersFile::new(dir.path());
            let _ = store.load();
            cx.new(|cx| {
                let local = build_entry(
                    HostId::Local,
                    "test".into(),
                    hub,
                    actions,
                    None,
                    None,
                    None,
                    cx,
                );
                HostRegistry {
                    local,
                    remotes: BTreeMap::new(),
                    store: Some(store),
                    aliases: AliasRegistry::new(),
                    server_runner: None,
                    next_update_op: 0,
                    asked: Default::default(),
                    offline: true,
                }
            })
        });
        let rec = make_record("srv-tx", "Build", "build", "store-tx", "stable");
        let srv_id = rec.id.clone();
        let handle = reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());

        // Corrupt the on-disk file and reload the store's error state.
        let garbage = "{corrupt";
        std::fs::write(&path, garbage).unwrap();
        reg.update(cx, |r, _| {
            if let Some(store) = &mut r.store {
                let _ = store.load();
            }
        });

        reg.update(cx, |r, cx| {
            assert!(r.disconnect_remote(&srv_id, cx).is_err());
            assert!(r.set_activity_cursor_quiet(&srv_id, 99).is_err());
            assert!(r.remove_remote(&srv_id, cx).is_err());
        });
        assert!(!handle.is_revoked());
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);
        assert!(!reg.read_with(cx, |r, _| {
            r.entry(&HostId::Remote(srv_id.clone()))
                .unwrap()
                .record()
                .unwrap()
                .explicitly_disconnected
        }));
        assert_eq!(
            reg.read_with(cx, |r, _| {
                r.entry(&HostId::Remote(srv_id))
                    .unwrap()
                    .record()
                    .unwrap()
                    .last_activity_seq
            }),
            0
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), garbage);
    }

    #[gpui::test]
    fn registry_persists_disconnect_pending_launches_and_identity_mismatch(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let reg = cx.update(|cx| {
            let hub = SyncHub::new_offline(HostId::Local, "test".into(), cx);
            let actions = Actions::start(HostId::Local, hub.clone(), cx);
            let mut store = ServersFile::new(dir.path());
            let _ = store.load();
            cx.new(|cx| {
                let local = build_entry(
                    HostId::Local,
                    "test".into(),
                    hub,
                    actions,
                    None,
                    None,
                    None,
                    cx,
                );
                HostRegistry {
                    local,
                    remotes: BTreeMap::new(),
                    store: Some(store),
                    aliases: AliasRegistry::new(),
                    server_runner: None,
                    next_update_op: 0,
                    asked: Default::default(),
                    offline: true,
                }
            })
        });

        let rec = make_record("srv-build", "Build", "build", "store-build", "stable");
        let srv_id = rec.id.clone();
        let handle = reg.update(cx, |reg, cx| reg.attach_remote_offline(rec, cx).unwrap());
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);

        // Duplicate pinned identity is rejected.
        let dup = make_record("srv-other", "Other", "build-alias", "store-build", "stable");
        reg.update(cx, |reg, cx| {
            assert!(reg.attach_remote_offline(dup, cx).is_err());
        });

        // Explicit disconnect flips hub state immediately and persists.
        reg.update(cx, |reg, cx| reg.disconnect_remote(&srv_id, cx).unwrap());
        cx.run_until_parked();
        assert_eq!(
            reg.read_with(cx, |r, cx| r
                .entry(&HostId::Remote(srv_id.clone()))
                .unwrap()
                .status(cx)),
            HostStatus::ExplicitlyDisconnected
        );
        let reloaded = ServersFile::new(dir.path()).load();
        assert!(reloaded[0].explicitly_disconnected);

        // Pending launch persists and resolves cleanly.
        let launch_id = LaunchRequestId(chasm_client::new_action_id());
        reg.update(cx, |reg, cx| {
            reg.record_pending_launch(
                &srv_id,
                PendingLaunch {
                    request_id: launch_id,
                    project: "p1".into(),
                    branch: Some("fix".into()),
                    created_at_ms: 100,
                    label: None,
                    origin_host: None,
                    origin_session: None,
                    cancel_requested: false,
                    choice: None,
                },
                cx,
            )
            .unwrap();
        });
        assert_eq!(
            ServersFile::new(dir.path()).load()[0]
                .pending_launches
                .len(),
            1
        );
        reg.update(cx, |reg, cx| {
            reg.resolve_pending_launch(&srv_id, launch_id, cx).unwrap();
        });
        assert!(
            ServersFile::new(dir.path()).load()[0]
                .pending_launches
                .is_empty()
        );

        // Identity mismatch surfaces as HostStatus::IdentityMismatch.
        reg.update(cx, |reg, cx| reg.reconnect_remote(&srv_id, cx).unwrap());
        handle.hub().update(cx, |hub, cx| {
            hub.apply_events(
                vec![chasm_client::Event::IdentityChanged(
                    IdentityMismatch::StoreChanged {
                        expected: "store-build".into(),
                        actual: "store-evil".into(),
                    },
                )],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            reg.read_with(cx, |r, cx| r
                .entry(&HostId::Remote(srv_id.clone()))
                .unwrap()
                .status(cx)),
            HostStatus::IdentityMismatch(_)
        ));
        assert!(!handle.hub().read_with(cx, |h, _| h.state().can_act()));

        // Removing revokes handle.
        reg.update(cx, |reg, cx| reg.remove_remote(&srv_id, cx).unwrap());
        assert!(handle.is_revoked());
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
    }

    mod multi_daemon {
        use super::*;
        use std::io::BufReader;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::thread;

        use chasm_core::channel::{Channel, ChannelPaths};
        use chasm_core::ipc::IpcStream;
        use chasm_model::{InstanceId, RequestId, SessionId};
        use chasm_protocol::layout::{
            Binding, LayoutRev, Node, Window as LayoutWindow, WorkspaceSelection, WorktreeLayout,
        };
        use chasm_protocol::{
            ActResult, Action, ClientMsg, DaemonPhase, DraftRev, FetchError, ProjectId, Row,
            ServerMsg, SessionStatus, Topic, TopicSnapshot, WorktreeRef, wire,
        };

        struct FakeDaemonState {
            store_id: String,
            session_id: SessionId,
            project_id: ProjectId,
            worktree_path: String,
            title: String,
            actions: Vec<(ActionId, Action)>,
            drop_next_send: bool,
            dropped_once: bool,
            connections: usize,
        }

        struct FakeDaemon {
            state: Arc<Mutex<FakeDaemonState>>,
            online: Arc<AtomicBool>,
            stop: Arc<AtomicBool>,
            attempts: Arc<AtomicUsize>,
        }

        impl FakeDaemon {
            fn new(
                store_id: &str,
                session_id: SessionId,
                project_id: ProjectId,
                worktree_path: &str,
                title: &str,
                online: bool,
            ) -> Self {
                Self {
                    state: Arc::new(Mutex::new(FakeDaemonState {
                        store_id: store_id.to_owned(),
                        session_id,
                        project_id,
                        worktree_path: worktree_path.to_owned(),
                        title: title.to_owned(),
                        actions: Vec::new(),
                        drop_next_send: false,
                        dropped_once: false,
                        connections: 0,
                    })),
                    online: Arc::new(AtomicBool::new(online)),
                    stop: Arc::new(AtomicBool::new(false)),
                    attempts: Arc::new(AtomicUsize::new(0)),
                }
            }

            fn connector(&self) -> impl Connector {
                let state = self.state.clone();
                let online = self.online.clone();
                let stop = self.stop.clone();
                let attempts = self.attempts.clone();
                move || {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    if !online.load(Ordering::Acquire) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionRefused,
                            "daemon unavailable",
                        ));
                    }
                    let (client, server) = IpcStream::pair()?;
                    let state = state.clone();
                    let stop = stop.clone();
                    thread::spawn(move || serve_fake_daemon(server, state, stop));
                    Ok(client)
                }
            }

            fn actions(&self) -> Vec<(ActionId, Action)> {
                self.state.lock().unwrap().actions.clone()
            }

            fn set_drop_next_send(&self, drop: bool) {
                self.state.lock().unwrap().drop_next_send = drop;
            }
        }

        impl Drop for FakeDaemon {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Release);
            }
        }

        fn seed_index_rows(state: &FakeDaemonState) -> Vec<Row> {
            use crate::sidebar::model::tests as st;
            let project_row = st::project(&state.project_id.0, "Shared", &state.worktree_path);
            let worktree_row = st::worktree(
                &state.project_id.0,
                &state.worktree_path,
                Some("main"),
                true,
            );
            let mut session_row = st::session(
                1,
                &state.worktree_path,
                Some(&state.project_id.0),
                SessionStatus::Idle {},
            );
            if let Row::Session(ref mut s) = session_row {
                s.id = state.session_id;
                s.title = Some(state.title.clone());
            }
            vec![project_row, worktree_row, session_row]
        }

        fn serve_fake_daemon(
            stream: IpcStream,
            state: Arc<Mutex<FakeDaemonState>>,
            stop: Arc<AtomicBool>,
        ) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let Ok(mut writer) = stream.try_clone() else {
                return;
            };
            let mut reader = BufReader::new(stream);
            let mut welcomed = false;
            while !stop.load(Ordering::Acquire) {
                let msg = match wire::read::<ClientMsg>(&mut reader) {
                    Ok(Some(m)) => m,
                    Ok(None) => return,
                    Err(wire::Error::Io(ref e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => return,
                };
                match msg {
                    ClientMsg::Hello { .. } if !welcomed => {
                        welcomed = true;
                        let store_id = {
                            let mut st = state.lock().unwrap();
                            st.connections += 1;
                            st.store_id.clone()
                        };
                        let welcome = ServerMsg::Welcome {
                            protocol: chasm_protocol::PROTOCOL,
                            instance: InstanceId(chasm_client::new_action_id().0),
                            build_id: chasm_build::BUILD_ID.to_owned(),
                            build_seq: chasm_build::BUILD_SEQ,
                            projection_epoch: 1,
                            phase: DaemonPhase::Ready {},
                            store_id,
                        };
                        if wire::write(&mut writer, &welcome).is_err() {
                            return;
                        }
                        if wire::write(&mut writer, &ServerMsg::DaemonReady {}).is_err() {
                            return;
                        }
                    }
                    ClientMsg::Subscribe { sub, topic } => {
                        let body = {
                            let st = state.lock().unwrap();
                            match topic {
                                Topic::Index {} => TopicSnapshot::Index {
                                    rows: seed_index_rows(&st),
                                },
                                Topic::Workspace {} => {
                                    let wt_ref = WorktreeRef {
                                        project: st.project_id.clone(),
                                        path: st.worktree_path.clone(),
                                    };
                                    let mut layout =
                                        WorktreeLayout::new(wt_ref.clone(), LayoutRev(1));
                                    let win_id =
                                        chasm_model::WindowId(chasm_client::new_action_id().0);
                                    let pane_id =
                                        chasm_model::PaneId(chasm_client::new_action_id().0);
                                    layout.windows.push(LayoutWindow {
                                        id: win_id,
                                        name: None,
                                        root: Node::leaf(
                                            pane_id,
                                            Binding::Agent {
                                                session: st.session_id,
                                            },
                                        ),
                                        selected: pane_id,
                                        zoomed: false,
                                    });
                                    layout.active = Some(win_id);
                                    TopicSnapshot::Workspace {
                                        sidebar_projects: vec![st.project_id.clone()],
                                        rows: vec![
                                            Row::WorkspaceSelection(WorkspaceSelection {
                                                worktree: Some(wt_ref),
                                                rev: LayoutRev(1),
                                            }),
                                            Row::WorktreeLayout(layout),
                                        ],
                                        ui_state: None,
                                        display: None,
                                        profile: None,
                                        config: None,
                                    }
                                }
                                Topic::Jobs {} => TopicSnapshot::Jobs {
                                    snapshot: Box::new(chasm_protocol::JobsSnapshot {
                                        sampled_at_ms: 0,
                                        host: chasm_protocol::Host::default(),
                                        daemon_footprint: None,
                                        jobs: Vec::new(),
                                        removed: Vec::new(),
                                    }),
                                },
                                _ => continue,
                            }
                        };
                        if wire::write(&mut writer, &ServerMsg::Snapshot { sub, seq: 0, body })
                            .is_err()
                        {
                            return;
                        }
                    }
                    ClientMsg::Fetch { req, .. } => {
                        let _ = wire::write(
                            &mut writer,
                            &ServerMsg::FetchResult {
                                req,
                                body: Err(FetchError::NotFound {}),
                            },
                        );
                    }
                    ClientMsg::Act { action_id, action } => {
                        let (should_drop, draft_rev) = {
                            let mut st = state.lock().unwrap();
                            st.actions.push((action_id, action.clone()));
                            let drop_now = if matches!(action, Action::Send { .. })
                                && st.drop_next_send
                                && !st.dropped_once
                            {
                                st.drop_next_send = false;
                                st.dropped_once = true;
                                true
                            } else {
                                false
                            };
                            let rev =
                                matches!(action, Action::SetDraft { .. }).then_some(DraftRev(2));
                            (drop_now, rev)
                        };
                        if should_drop {
                            // Simulate lost response after server accepted the send.
                            return;
                        }
                        let _ = wire::write(
                            &mut writer,
                            &ServerMsg::Ack {
                                action_id,
                                result: ActResult::Done {
                                    created: None,
                                    draft_rev,
                                },
                            },
                        );
                    }
                    ClientMsg::Hello { .. }
                    | ClientMsg::Unsubscribe { .. }
                    | ClientMsg::LoadOlder { .. }
                    | ClientMsg::ShutdownForUpgrade { .. }
                    | ClientMsg::Ctl { .. }
                    | ClientMsg::Focused {}
                    | ClientMsg::StatusFocus { .. }
                    | ClientMsg::WatchJobs { .. }
                    | ClientMsg::Showing { .. }
                    | ClientMsg::MachineReply { .. }
                    | ClientMsg::BrowserReply { .. } => {}
                }
            }
        }

        fn shared_ids() -> (SessionId, ProjectId, &'static str, &'static str) {
            (
                "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap(),
                ProjectId("shared-project".into()),
                "/shared/worktree",
                "Shared task",
            )
        }

        #[test]
        fn real_wire_lost_send_replays_once_on_original_daemon_only() {
            let (session_id, project_id, path, title) = shared_ids();
            let daemon_a =
                FakeDaemon::new("store-a", session_id, project_id.clone(), path, title, true);
            let daemon_b = FakeDaemon::new("store-b", session_id, project_id, path, title, true);
            let cfg = |ch: &str| chasm_client::Config {
                channel: ch.to_owned(),
                kind: chasm_protocol::ClientKind::App,
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
            };
            let (client_a, events_a) =
                chasm_client::Client::start(cfg("test-a"), daemon_a.connector());
            let (_client_b, events_b) =
                chasm_client::Client::start(cfg("test-b"), daemon_b.connector());

            let wait_ready = |events: &chasm_client::Events| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    if let Ok(chasm_client::Event::State(ConnState::Ready)) =
                        events.recv_timeout(Duration::from_millis(50))
                    {
                        return;
                    }
                }
                panic!("daemon did not reach Ready");
            };
            wait_ready(&events_a);
            wait_ready(&events_b);

            // Drop socket after accepting Send before writing Ack.
            daemon_a.set_drop_next_send(true);
            let send_id = client_a.act(Action::Send {
                session: session_id,
                text: "hello host A".into(),
                attachments: Vec::new(),
                mode: chasm_protocol::SendMode::Queue,
                consumes_draft_rev: None,
                from: None,
                no_report: false,
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut acked = false;
            while Instant::now() < deadline {
                if let Ok(chasm_client::Event::Ack { action_id, .. }) =
                    events_a.recv_timeout(Duration::from_millis(50))
                    && action_id == send_id
                {
                    acked = true;
                    break;
                }
            }
            assert!(acked, "replayed send was never acknowledged by daemon A");
            let sends_a: Vec<_> = daemon_a
                .actions()
                .into_iter()
                .filter(|(_, a)| matches!(a, Action::Send { .. }))
                .collect();
            assert!(sends_a.len() >= 2, "expected initial attempt plus replay");
            let unique_a: HashSet<_> = sends_a.into_iter().map(|(id, _)| id).collect();
            assert_eq!(unique_a.len(), 1, "send must keep one logical ActionId");
            assert!(unique_a.contains(&send_id));
            assert!(
                daemon_b.actions().is_empty(),
                "daemon B must never receive daemon A's replayed send"
            );
        }

        #[test]
        fn real_wire_unavailable_daemon_does_not_block_other_host() {
            let (session_id, project_id, path, title) = shared_ids();
            let cfg = |ch: &str| chasm_client::Config {
                channel: ch.to_owned(),
                kind: chasm_protocol::ClientKind::App,
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
            };
            // Case 1: daemon A down, daemon B up.
            let a_down = FakeDaemon::new(
                "store-a",
                session_id,
                project_id.clone(),
                path,
                title,
                false,
            );
            let b_up =
                FakeDaemon::new("store-b", session_id, project_id.clone(), path, title, true);
            let (_ca, ea) = chasm_client::Client::start(cfg("test-a"), a_down.connector());
            let (cb, eb) = chasm_client::Client::start(cfg("test-b"), b_up.connector());
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut b_ready = false;
            while Instant::now() < deadline {
                if let Ok(chasm_client::Event::State(ConnState::Ready)) =
                    eb.recv_timeout(Duration::from_millis(50))
                {
                    b_ready = true;
                    break;
                }
            }
            assert!(b_ready, "daemon B must reach Ready while daemon A is down");
            let _ = ea.recv_timeout(Duration::from_millis(50));
            let b_act = cb.act(Action::SetUiState {
                ui_state: "{}".into(),
                profile: None,
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(chasm_client::Event::Ack { action_id, .. }) =
                    eb.recv_timeout(Duration::from_millis(50))
                    && action_id == b_act
                {
                    break;
                }
            }
            assert!(a_down.actions().is_empty());
            assert!(b_up.actions().iter().any(|(id, _)| *id == b_act));

            // Case 2: daemon A up, daemon B down.
            let a_up =
                FakeDaemon::new("store-a", session_id, project_id.clone(), path, title, true);
            let b_down = FakeDaemon::new("store-b", session_id, project_id, path, title, false);
            let (ca2, ea2) = chasm_client::Client::start(cfg("test-a"), a_up.connector());
            let (_cb2, _eb2) = chasm_client::Client::start(cfg("test-b"), b_down.connector());
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut a_ready = false;
            while Instant::now() < deadline {
                if let Ok(chasm_client::Event::State(ConnState::Ready)) =
                    ea2.recv_timeout(Duration::from_millis(50))
                {
                    a_ready = true;
                    break;
                }
            }
            assert!(a_ready, "daemon A must reach Ready while daemon B is down");
            let a_act = ca2.act(Action::SetUiState {
                ui_state: "{}".into(),
                profile: None,
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(chasm_client::Event::Ack { action_id, .. }) =
                    ea2.recv_timeout(Duration::from_millis(50))
                    && action_id == a_act
                {
                    break;
                }
            }
            assert!(b_down.actions().is_empty());
            assert!(a_up.actions().iter().any(|(id, _)| *id == a_act));
        }

        #[gpui::test]
        fn two_hosts_with_identical_ids_isolate_approval_draft_and_readiness(
            cx: &mut gpui::TestAppContext,
        ) {
            let (session_id, project_id, path, title) = shared_ids();
            let dir = tempfile::tempdir().unwrap();
            let channel = Channel::parse("test").unwrap();
            let paths = ChannelPaths::new(channel, dir.path(), 0);

            let registry = cx.update(|cx| {
                chasm_editor::init(cx);
                crate::chat::composer::init(cx);
                HostRegistry::init_offline(cx)
            });
            let remote_rec = make_record("srv-b", "Build B", "build-b", "store-b", "test");
            let remote_id = remote_rec.host_id();
            let handle_b = registry.update(cx, |reg, cx| {
                reg.attach_remote_offline(remote_rec, cx).unwrap()
            });
            let handle_a = registry.read_with(cx, |r, _| r.local());

            let (root, vcx) =
                cx.add_window_view(|window, cx| crate::shell::Root::new(paths, window, cx));

            let make_ready = |hub: &Entity<SyncHub>,
                              store_id: &str,
                              vcx: &mut gpui::VisualTestContext| {
                hub.update(vcx, |hub, cx| {
                    hub.apply_events(
                        vec![
                            chasm_client::Event::Welcome {
                                instance: InstanceId(chasm_client::new_action_id().0),
                                build_id: chasm_build::BUILD_ID.to_owned(),
                                build_seq: chasm_build::BUILD_SEQ,
                                projection_epoch: 1,
                                phase: DaemonPhase::Ready {},
                                store_id: store_id.to_owned(),
                            },
                            chasm_client::Event::State(ConnState::Ready),
                            chasm_client::Event::DaemonReady,
                        ],
                        cx,
                    );
                });
                for round in 0..3 {
                    let stale = hub.update(vcx, |hub, _| hub.stale());
                    if stale.is_empty() {
                        break;
                    }
                    let mut events = Vec::new();
                    for (i, (handle, topic)) in stale.into_iter().enumerate() {
                        let sub = chasm_protocol::SubId((round * 16 + i + 1) as u32);
                        let st = FakeDaemonState {
                            store_id: store_id.to_owned(),
                            session_id,
                            project_id: project_id.clone(),
                            worktree_path: path.to_owned(),
                            title: title.to_owned(),
                            actions: Vec::new(),
                            drop_next_send: false,
                            dropped_once: false,
                            connections: 1,
                        };
                        let wt_ref = WorktreeRef {
                            project: project_id.clone(),
                            path: path.to_owned(),
                        };
                        let body = match topic {
                            Topic::Index {} => TopicSnapshot::Index {
                                rows: seed_index_rows(&st),
                            },
                            Topic::Workspace {} => {
                                let mut layout = WorktreeLayout::new(wt_ref.clone(), LayoutRev(1));
                                let win_id = chasm_model::WindowId(chasm_client::new_action_id().0);
                                let pane_id = chasm_model::PaneId(chasm_client::new_action_id().0);
                                layout.windows.push(LayoutWindow {
                                    id: win_id,
                                    name: None,
                                    root: Node::leaf(
                                        pane_id,
                                        Binding::Agent {
                                            session: session_id,
                                        },
                                    ),
                                    selected: pane_id,
                                    zoomed: false,
                                });
                                layout.active = Some(win_id);
                                TopicSnapshot::Workspace {
                                    sidebar_projects: vec![project_id.clone()],
                                    rows: vec![
                                        Row::WorkspaceSelection(WorkspaceSelection {
                                            worktree: Some(wt_ref),
                                            rev: LayoutRev(1),
                                        }),
                                        Row::WorktreeLayout(layout),
                                    ],
                                    ui_state: None,
                                    display: None,
                                    profile: None,
                                    config: None,
                                }
                            }
                            Topic::Jobs {} => TopicSnapshot::Jobs {
                                snapshot: Box::new(chasm_protocol::JobsSnapshot {
                                    sampled_at_ms: 0,
                                    host: chasm_protocol::Host::default(),
                                    daemon_footprint: None,
                                    jobs: Vec::new(),
                                    removed: Vec::new(),
                                }),
                            },
                            Topic::Live { .. } => TopicSnapshot::Live {
                                live: Box::new(crate::chat::tests::live(1, "")),
                            },
                            Topic::Timeline { .. } => TopicSnapshot::Timeline {
                                rows: Vec::new(),
                                len: 0,
                                older: None,
                            },
                            Topic::StatusBar {} => TopicSnapshot::StatusBar { rows: Vec::new() },
                            Topic::Devices {} => TopicSnapshot::Devices {
                                snapshot: Default::default(),
                            },
                            Topic::PullReview { .. } => TopicSnapshot::PullReview {
                                review: Default::default(),
                            },
                        };
                        events.push(chasm_client::Event::Resubscribed { handle, sub });
                        events.push(chasm_client::Event::Topic {
                            handle,
                            msg: ServerMsg::Snapshot { sub, seq: 0, body },
                        });
                    }
                    hub.update(vcx, |hub, cx| hub.apply_events(events, cx));
                    vcx.run_until_parked();
                }
            };

            // Bring B up while A is still offline: B works independently.
            make_ready(handle_b.hub(), "store-b", vcx);
            assert!(!handle_a.hub().read_with(vcx, |h, _| h.state().can_act()));
            assert!(handle_b.hub().read_with(vcx, |h, _| h.state().can_act()));

            // Now bring A up too with identical native IDs, path, and title.
            make_ready(handle_a.hub(), "store-a", vcx);
            assert!(handle_a.hub().read_with(vcx, |h, _| h.state().can_act()));

            // 1. Approval on Host A while switching focus to Host B.
            let req_id = RequestId {
                run: chasm_model::RunSeq(1),
                provider: "req-1".into(),
            };
            let approve_id = vcx.update(|window, cx| {
                let id = handle_a.actions().update(cx, |a, cx| {
                    a.act(
                        crate::actions::Busy::Request(session_id, req_id.clone()),
                        Action::Approve {
                            session: session_id,
                            request: req_id,
                            mode: None,
                            from: None,
                            chat: None,
                        },
                        cx,
                    )
                    .unwrap()
                });
                root.update(cx, |r, cx| {
                    assert!(r.activate_host(remote_id.clone(), window, cx));
                });
                id
            });
            vcx.run_until_parked();
            assert_eq!(
                handle_a.hub().read_with(vcx, |h, _| h
                    .acted()
                    .iter()
                    .filter(|(id, _)| *id == approve_id)
                    .count()),
                1
            );
            let leaked_approves_b: Vec<_> = handle_b.hub().read_with(vcx, |h, _| {
                h.acted()
                    .iter()
                    .filter(|(id, a)| *id == approve_id || matches!(a, Action::Approve { .. }))
                    .cloned()
                    .collect()
            });
            assert!(
                leaked_approves_b.is_empty(),
                "Host B must never receive Host A's approval: {leaked_approves_b:?}"
            );

            // 2. Delayed draft save on Host A fires while focus is on Host B.
            vcx.update(|window, cx| {
                root.update(cx, |r, cx| {
                    assert!(r.activate_host(HostId::Local, window, cx));
                });
                handle_a.actions().update(cx, |a, cx| {
                    a.live_draft(
                        session_id,
                        &chasm_protocol::Draft {
                            text: String::new(),
                            attachments: Vec::new(),
                            rev: DraftRev(1),
                        },
                        cx,
                    );
                    a.edited(session_id, "draft only for host A", cx);
                });
                root.update(cx, |r, cx| {
                    assert!(r.activate_host(remote_id.clone(), window, cx));
                });
            });
            thread::sleep(crate::actions::draft::SAVE_DELAY + Duration::from_millis(25));
            vcx.executor()
                .advance_clock(crate::actions::draft::SAVE_DELAY + Duration::from_millis(50));
            vcx.run_until_parked();
            let draft_saves_a = handle_a.hub().read_with(vcx, |h, _| {
                h.acted()
                    .iter()
                    .filter(|(_, a)| {
                        matches!(a, Action::SetDraft { text, .. } if text == "draft only for host A")
                    })
                    .count()
            });
            assert_eq!(draft_saves_a, 1);
            let leaked_drafts_b: Vec<_> = handle_b.hub().read_with(vcx, |h, _| {
                h.acted()
                    .iter()
                    .filter(|(_, a)| matches!(a, Action::SetDraft { .. }))
                    .cloned()
                    .collect()
            });
            assert!(
                leaked_drafts_b.is_empty(),
                "Host B must never receive Host A's delayed draft save: {leaked_drafts_b:?}"
            );

            // 2b. Reverse direction: delayed draft save on Host B fires while focus is on Host A.
            vcx.update(|window, cx| {
                handle_b.actions().update(cx, |a, cx| {
                    a.live_draft(
                        session_id,
                        &chasm_protocol::Draft {
                            text: String::new(),
                            attachments: Vec::new(),
                            rev: DraftRev(1),
                        },
                        cx,
                    );
                    a.edited(session_id, "draft only for host B", cx);
                });
                root.update(cx, |r, cx| {
                    assert!(r.activate_host(HostId::Local, window, cx));
                });
            });
            thread::sleep(crate::actions::draft::SAVE_DELAY + Duration::from_millis(25));
            vcx.executor()
                .advance_clock(crate::actions::draft::SAVE_DELAY + Duration::from_millis(50));
            vcx.run_until_parked();
            let draft_saves_b = handle_b.hub().read_with(vcx, |h, _| {
                h.acted()
                    .iter()
                    .filter(|(_, a)| {
                        matches!(a, Action::SetDraft { text, .. } if text == "draft only for host B")
                    })
                    .count()
            });
            assert_eq!(draft_saves_b, 1);
            let leaked_to_a: Vec<_> = handle_a.hub().read_with(vcx, |h, _| {
                h.acted()
                    .iter()
                    .filter(|(_, a)| {
                        matches!(a, Action::SetDraft { text, .. } if text == "draft only for host B")
                    })
                    .cloned()
                    .collect()
            });
            assert!(
                leaked_to_a.is_empty(),
                "Host A must never receive Host B's delayed draft save: {leaked_to_a:?}"
            );

            // 2c. Window close holds when unreachable hosts have unsaved
            // edits, surfacing a visible notice on the local host without
            // discarding local tabs.
            vcx.update(|window, cx| {
                for hub in [handle_a.hub(), handle_b.hub()] {
                    hub.update(cx, |h, cx| {
                        h.apply_events(
                            vec![chasm_client::Event::State(ConnState::Disconnected)],
                            cx,
                        );
                    });
                }
                let allowed = HostRegistry::window_should_close(window, cx);
                assert!(!allowed, "unsaved remote draft must hold close once");
                let held = handle_a
                    .actions()
                    .read(cx)
                    .close_held()
                    .expect("hold notice must be visible on local host");
                assert!(
                    held.contains("Build B"),
                    "hold notice must name remote host: {held}"
                );
            });
            // Switch back to Host B for step 3.
            vcx.update(|window, cx| {
                root.update(cx, |r, cx| {
                    assert!(r.activate_host(remote_id.clone(), window, cx));
                });
            });

            // 3. Disconnecting Host A leaves Host B fully usable (including its
            // newly mounted ChatView once its Live/Timeline snapshots arrive).
            make_ready(handle_b.hub(), "store-b", vcx);
            registry.update(vcx, |reg, cx| {
                reg.local().hub().update(cx, |h, cx| {
                    h.set_explicitly_disconnected(true, cx);
                });
                cx.notify();
            });
            assert!(!handle_a.hub().read_with(vcx, |h, _| h.state().can_act()));
            assert!(handle_b.hub().read_with(vcx, |h, _| h.state().can_act()));
        }

        #[gpui::test]
        fn local_only_mode_keeps_workspace_and_creates_no_servers_file(
            cx: &mut gpui::TestAppContext,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let channel = Channel::parse("test").unwrap();
            let paths = ChannelPaths::new(channel, dir.path(), 0);
            let reg = cx.update(|cx| {
                chasm_editor::init(cx);
                crate::chat::composer::init(cx);
                HostRegistry::init_with_connector(
                    "test".into(),
                    || Err(std::io::Error::other("offline")),
                    Some(dir.path()),
                    cx,
                )
            });
            assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
            assert!(!dir.path().join(SERVERS_FILE).exists());
            let (root, vcx) =
                cx.add_window_view(|window, cx| crate::shell::Root::new(paths, window, cx));
            vcx.update(|_, cx| {
                let r = root.read(cx);
                assert_eq!(r.active_host(), &HostId::Local);
                assert_eq!(r.shell().entity_id(), r.active_shell().entity_id());
            });
        }
    }

    #[gpui::test]
    fn remove_remote_refuses_while_pending_launches_exist_and_succeeds_after_resolution(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let reg = cx.update(|cx| HostRegistry::init_offline_in(Some(dir.path()), cx));
        let srv_id = ServerId::parse("srv-guard").unwrap();
        let mut rec = make_record("srv-guard", "Build", "build.local", "store-g", "stable");
        let launch_id = LaunchRequestId(chasm_client::new_action_id());
        rec.pending_launches.push(PendingLaunch {
            request_id: launch_id,
            project: "proj".into(),
            branch: Some("feat/x".into()),
            created_at_ms: 1000,
            label: Some("CSV import".into()),
            origin_host: None,
            origin_session: None,
            cancel_requested: false,
            choice: None,
        });
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        let err = reg
            .update(cx, |r, cx| r.remove_remote(&srv_id, cx))
            .unwrap_err();
        assert!(err.contains("pending launch"), "unexpected err: {err}");
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);

        reg.update(cx, |r, cx| {
            r.resolve_pending_launch(&srv_id, launch_id, cx).unwrap();
            assert!(r.remove_remote(&srv_id, cx).unwrap().is_some());
        });
        assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
    }

    #[gpui::test]
    fn remove_remote_force_and_re_pair_remote_force_abandon_pending_launches(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let reg = cx.update(|cx| HostRegistry::init_offline_in(Some(dir.path()), cx));
        let srv_a = ServerId::parse("srv-force-a").unwrap();
        let srv_b = ServerId::parse("srv-force-b").unwrap();
        let launch_a = LaunchRequestId(chasm_client::new_action_id());
        let launch_b = LaunchRequestId(chasm_client::new_action_id());

        let mut rec_a = make_record("srv-force-a", "Wiped A", "a.local", "store-a", "stable");
        rec_a.pending_launches.push(PendingLaunch {
            request_id: launch_a,
            project: "proj".into(),
            branch: Some("feat/a".into()),
            created_at_ms: 1000,
            label: None,
            origin_host: None,
            origin_session: None,
            cancel_requested: false,
            choice: None,
        });
        let mut rec_b = make_record("srv-force-b", "Wiped B", "b.local", "store-b", "stable");
        rec_b.pending_launches.push(PendingLaunch {
            request_id: launch_b,
            project: "proj".into(),
            branch: Some("feat/b".into()),
            created_at_ms: 1000,
            label: None,
            origin_host: None,
            origin_session: None,
            cancel_requested: false,
            choice: None,
        });
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec_a, cx).unwrap();
            r.attach_remote_offline(rec_b, cx).unwrap();
        });

        // Default forget refuses; force forget removes.
        assert!(reg.update(cx, |r, cx| r.remove_remote(&srv_a, cx)).is_err());
        assert!(
            reg.update(cx, |r, cx| r.remove_remote_force(&srv_a, cx))
                .unwrap()
                .is_some()
        );
        assert!(reg.read_with(cx, |r, _| r.entry(&HostId::Remote(srv_a.clone())).is_none()));

        // Default re-pair refuses; force re-pair replaces store_id and clears pending launches.
        assert!(
            reg.update(cx, |r, cx| {
                r.re_pair_remote(&srv_b, "store-b-new".into(), None, cx)
            })
            .is_err()
        );
        reg.update(cx, |r, cx| {
            r.re_pair_remote_force(&srv_b, "store-b-new".into(), None, cx)
                .unwrap();
        });
        let updated = reg.read_with(cx, |r, _| {
            r.entry(&HostId::Remote(srv_b.clone()))
                .and_then(|e| e.record().cloned())
                .unwrap()
        });
        assert_eq!(updated.store_id, "store-b-new");
        assert!(updated.pending_launches.is_empty());
    }

    #[test]
    fn explicit_disconnect_ignores_late_welcome_and_state_events() {
        use crate::sync::state::SyncState;
        use chasm_client::Event;
        use chasm_protocol::DaemonPhase;

        let mut state = SyncState::default();
        assert!(state.set_explicitly_disconnected(true));
        let conn_before = state.connection();
        state.apply(Event::State(ConnState::Ready));
        state.apply(crate::sync::state::tests::welcome(DaemonPhase::Ready {}));
        state.apply(Event::DaemonReady);
        assert_eq!(state.connection(), conn_before);
        assert!(!state.connected());
        assert!(!state.can_act());
        assert!(state.explicitly_disconnected());
    }

    #[test]
    fn local_display_name_matches_platform() {
        if cfg!(target_os = "macos") {
            assert_eq!(local_display_name(), "This Mac");
        } else {
            assert_eq!(local_display_name(), "This machine");
        }
    }

    #[gpui::test]
    fn unknown_remote_host_display_name_never_falls_back_to_local(cx: &mut gpui::TestAppContext) {
        let reg = cx.update(HostRegistry::init_offline);
        let unknown = HostId::Remote(ServerId::parse("srv-missing").unwrap());
        let name = reg.read_with(cx, |r, _| r.host_display_name(&unknown).to_owned());
        assert_eq!(name, "srv-missing");
    }

    #[gpui::test]
    fn closing_superseded_window_with_remote_server_keeps_local_drafts(
        cx: &mut gpui::TestAppContext,
    ) {
        use chasm_client::{ConnState, Event, Incompatible};
        use chasm_core::channel::Channel;
        use chasm_protocol::{Draft, DraftRev, Refusal};

        let dir = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
        let (reg, remote) = cx.update(|cx| {
            chasm_editor::init(cx);
            crate::chat::composer::init(cx);
            crate::shell::init(cx);
            let reg = HostRegistry::init_offline(cx);
            let rec = make_record("srv-close", "Build", "build.lan", "store-b", "stable");
            let remote = reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
            crate::kept::init(dir.path(), cx);
            (reg, remote)
        });
        let (_root, vcx) =
            cx.add_window_view(|window, cx| crate::shell::Root::new(paths, window, cx));
        vcx.run_until_parked();

        let local = reg.read_with(vcx, |r, _| r.local());
        let local_session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T010".parse().unwrap();
        let remote_session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T011".parse().unwrap();
        let empty = Draft {
            text: String::new(),
            attachments: Vec::new(),
            rev: DraftRev(1),
        };
        let superseded = ConnState::Incompatible(Incompatible::Refused(Refusal::Protocol {
            min: chasm_protocol::PROTOCOL + 1,
            max: chasm_protocol::PROTOCOL + 1,
            build_id: "new".into(),
            build_seq: chasm_build::BUILD_SEQ + 1,
        }));

        // Local daemon is superseded with an unsaved draft; remote has no
        // unsaved drafts. Closing saves local drafts to disk and closes.
        vcx.update(|window, cx| {
            local.hub().update(cx, |h, cx| {
                h.apply_events(vec![Event::State(superseded.clone())], cx);
            });
            local.actions().update(cx, |a, cx| {
                a.live_draft(local_session, &empty, cx);
                a.edited(local_session, "keep me on disk", cx);
            });
            assert!(HostRegistry::window_should_close(window, cx));
        });
        assert!(
            dir.path().join(crate::kept::FILE).is_file(),
            "local drafts must be written to kept file when closing with a remote configured"
        );

        // If the remote server ALSO has an unsaved draft (while unreachable),
        // closing saves local drafts to disk and holds with a notice visible
        // on BOTH local and remote shells.
        vcx.update(|window, cx| {
            remote.actions().update(cx, |a, cx| {
                a.live_draft(remote_session, &empty, cx);
                a.edited(remote_session, "unsaved remote edit", cx);
            });
            assert!(!HostRegistry::window_should_close(window, cx));
            let local_hold = local
                .actions()
                .read(cx)
                .close_held()
                .expect("hold notice must also be visible on local shell");
            let remote_hold = remote
                .actions()
                .read(cx)
                .close_held()
                .expect("hold notice must be visible on remote shell");
            assert!(local_hold.contains("Build"), "{local_hold}");
            assert_eq!(local_hold, remote_hold);
        });
    }
}
