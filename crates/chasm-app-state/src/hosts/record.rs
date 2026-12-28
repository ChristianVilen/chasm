//! The registrations of servers, as [`super::SERVERS_FILE`] keeps them.

use std::collections::BTreeSet;

use super::*;

/// The causes for attention of a server's agents, by their IDs.
pub type Causes = BTreeSet<String>;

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

    #[cfg(any(test, feature = "test-support"))]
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
pub(super) struct ServersFile {
    path: PathBuf,
    /// When loading failed (malformed/unsupported JSON), writes are refused
    /// until resolved so the user's file is never clobbered.
    pub(super) corrupt_error: Option<String>,
}

impl ServersFile {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(SERVERS_FILE),
            corrupt_error: None,
        }
    }

    pub(super) fn load(&mut self) -> Vec<ServerRecord> {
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

    pub(super) fn save(&self, records: &[ServerRecord]) -> Result<(), String> {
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

pub(super) fn parse_servers_json(text: &str) -> Result<Vec<ServerRecord>, String> {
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
