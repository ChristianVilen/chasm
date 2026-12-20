//! Durable client-side index mapping `(HostId, WorktreeRef)` to its
//! [`TransferOrigin`] provenance record (`<data_dir>/transfer-origins.json`).
//!
//! Because `chasm-protocol` does not list transfers by worktree or carry a
//! `transfer_id` on `WorktreeRow`, this lightweight atomic JSON file lets
//! `ChangesView` know whether a remote task or returned local review worktree
//! originated from a local file-copy snapshot—across tab switches and app
//! restarts—without altering `chasm-protocol` or daemon migrations.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_protocol::{LaunchRequestId, ProjectId, TransferId, WorktreeRef};
use gpui::{App, BorrowAppContext as _, Global};
use serde_json::{Value, json};

use crate::hosts::{HostId, ServerId};

const ORIGINS_FILE: &str = "transfer-origins.json";
const ORIGINS_VERSION: u64 = 1;

/// Provenance recorded when a worktree was created from a file-copy snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransferOrigin {
    /// Transfer record ID owned by the host holding this worktree.
    pub transfer_id: TransferId,
    /// When this is a returned local review worktree, the departure transfer ID
    /// from the original Mac → server copy (if any).
    pub departure_transfer_id: Option<TransferId>,
    /// Commit OID captured at departure. `None` when the departure baseline is
    /// unavailable (must be surfaced explicitly; never compared against `main`).
    pub departure_tip: Option<String>,
    /// Source local project ID, when known.
    pub local_project: Option<ProjectId>,
    /// Source local branch name at departure, when known.
    pub local_branch: Option<String>,
    /// Source local `HEAD` OID at departure, used to report divergence from
    /// today's local branch separately from `Since departure`.
    pub local_head_at_departure: Option<String>,
    /// For returned local review worktrees, the immutable imported transport
    /// tip (which captures uncommitted remote edits materialized on disk).
    pub return_transport_tip: Option<String>,
}

impl TransferOrigin {
    fn to_json(&self) -> Value {
        json!({
            "transfer_id": self.transfer_id.0,
            "departure_transfer_id": self.departure_transfer_id.as_ref().map(|t| t.0.as_str()),
            "departure_tip": self.departure_tip.as_deref(),
            "local_project": self.local_project.as_ref().map(|p| p.0.as_str()),
            "local_branch": self.local_branch.as_deref(),
            "local_head_at_departure": self.local_head_at_departure.as_deref(),
            "return_transport_tip": self.return_transport_tip.as_deref(),
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let transfer_id = obj.get("transfer_id")?.as_str()?.to_owned();
        let opt_str = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            transfer_id: TransferId(transfer_id),
            departure_transfer_id: opt_str("departure_transfer_id").map(TransferId),
            departure_tip: opt_str("departure_tip"),
            local_project: opt_str("local_project").map(ProjectId),
            local_branch: opt_str("local_branch"),
            local_head_at_departure: opt_str("local_head_at_departure"),
            return_transport_tip: opt_str("return_transport_tip"),
        })
    }
}

fn encode_host(host: &HostId) -> String {
    match host {
        HostId::Local => "local".to_owned(),
        HostId::Remote(id) => format!("remote:{id}"),
    }
}

fn decode_host(raw: &str) -> Option<HostId> {
    if raw == "local" {
        return Some(HostId::Local);
    }
    let id = raw.strip_prefix("remote:")?;
    ServerId::parse(id.to_owned()).ok().map(HostId::Remote)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OriginKey {
    host: String,
    project: String,
    worktree: String,
}

impl OriginKey {
    fn new(host: &HostId, wt: &WorktreeRef) -> Self {
        Self {
            host: encode_host(host),
            project: wt.project.0.clone(),
            worktree: wt.path.clone(),
        }
    }
}

/// In-memory + atomic-file provenance index installed as a GPUI global.
#[derive(Clone, Debug, Default)]
pub(crate) struct TransferOriginStore {
    path: Option<PathBuf>,
    entries: BTreeMap<OriginKey, TransferOrigin>,
    pending_launches: BTreeMap<String, (String, TransferOrigin)>,
}

impl Global for TransferOriginStore {}

impl TransferOriginStore {
    /// Installs the global store backed by `data_dir/transfer-origins.json`.
    pub(crate) fn init(data_dir: &Path, cx: &mut App) {
        let store = Self::load(data_dir.join(ORIGINS_FILE));
        cx.set_global(store);
    }

    pub(crate) fn try_get(host: &HostId, wt: &WorktreeRef, cx: &App) -> Option<TransferOrigin> {
        cx.try_global::<Self>()?.get(host, wt).cloned()
    }

    pub(crate) fn update_if_present(cx: &mut App, f: impl FnOnce(&mut Self)) {
        if cx.has_global::<Self>() {
            cx.update_global::<Self, _>(|store, _| f(store));
        }
    }

    pub(crate) fn load(path: PathBuf) -> Self {
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self {
                path: Some(path),
                ..Self::default()
            };
        };
        let Ok(root) = serde_json::from_str::<Value>(&raw) else {
            // Corrupt JSON degrades gracefully without overwriting user data.
            return Self {
                path: Some(path),
                ..Self::default()
            };
        };
        let mut entries = BTreeMap::new();
        if let Some(arr) = root.get("entries").and_then(Value::as_array) {
            for item in arr {
                let Some(host) = item.get("host").and_then(Value::as_str) else {
                    continue;
                };
                if decode_host(host).is_none() {
                    continue;
                }
                let Some(project) = item.get("project").and_then(Value::as_str) else {
                    continue;
                };
                let Some(worktree) = item.get("worktree").and_then(Value::as_str) else {
                    continue;
                };
                let Some(origin) = item.get("origin").and_then(TransferOrigin::from_json) else {
                    continue;
                };
                entries.insert(
                    OriginKey {
                        host: host.to_owned(),
                        project: project.to_owned(),
                        worktree: worktree.to_owned(),
                    },
                    origin,
                );
            }
        }
        let mut pending_launches = BTreeMap::new();
        if let Some(arr) = root.get("pending_launches").and_then(Value::as_array) {
            for item in arr {
                let Some(request_id) = item.get("request_id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(host) = item.get("host").and_then(Value::as_str) else {
                    continue;
                };
                if decode_host(host).is_none() {
                    continue;
                }
                let Some(origin) = item.get("origin").and_then(TransferOrigin::from_json) else {
                    continue;
                };
                pending_launches.insert(request_id.to_owned(), (host.to_owned(), origin));
            }
        }
        Self {
            path: Some(path),
            entries,
            pending_launches,
        }
    }

    pub(crate) fn get(&self, host: &HostId, wt: &WorktreeRef) -> Option<&TransferOrigin> {
        self.entries.get(&OriginKey::new(host, wt))
    }

    pub(crate) fn record(&mut self, host: &HostId, wt: &WorktreeRef, origin: TransferOrigin) {
        self.entries.insert(OriginKey::new(host, wt), origin);
        let _ = self.save();
    }

    pub(crate) fn record_pending_launch(
        &mut self,
        request_id: LaunchRequestId,
        host: &HostId,
        origin: TransferOrigin,
    ) {
        self.pending_launches
            .insert(request_id.0.to_string(), (encode_host(host), origin));
        let _ = self.save();
    }

    pub(crate) fn settle_launch(
        &mut self,
        request_id: LaunchRequestId,
        host: &HostId,
        wt: &WorktreeRef,
    ) -> bool {
        let key = request_id.0.to_string();
        let Some((recorded_host, origin)) = self.pending_launches.remove(&key) else {
            return false;
        };
        if recorded_host != encode_host(host) {
            return false;
        }
        self.entries.insert(OriginKey::new(host, wt), origin);
        let _ = self.save();
        true
    }

    pub(crate) fn drop_pending_launch(&mut self, request_id: LaunchRequestId) {
        if self
            .pending_launches
            .remove(&request_id.0.to_string())
            .is_some()
        {
            let _ = self.save();
        }
    }

    pub(crate) fn remove_host(&mut self, host: &HostId) {
        let encoded = encode_host(host);
        let before = self.entries.len() + self.pending_launches.len();
        self.entries.retain(|k, _| k.host != encoded);
        self.pending_launches.retain(|_, (h, _)| h != &encoded);
        if self.entries.len() + self.pending_launches.len() != before {
            let _ = self.save();
        }
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create origins dir: {e}"))?;
        }
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|(k, v)| {
                json!({
                    "host": k.host,
                    "project": k.project,
                    "worktree": k.worktree,
                    "origin": v.to_json(),
                })
            })
            .collect();
        let pending: Vec<Value> = self
            .pending_launches
            .iter()
            .map(|(req, (host, origin))| {
                json!({
                    "request_id": req,
                    "host": host,
                    "origin": origin.to_json(),
                })
            })
            .collect();
        let doc = json!({
            "version": ORIGINS_VERSION,
            "entries": entries,
            "pending_launches": pending,
        });
        let bytes =
            serde_json::to_vec_pretty(&doc).map_err(|e| format!("serialize origins: {e}"))?;
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        fs::write(&tmp, bytes).map_err(|e| format!("write origins temp: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("replace origins file: {e}"))?;
        Ok(())
    }
}

/// Normalizes a Git remote URL for pairing suggestions, stripping embedded
/// credentials (`user[:pass]@`) and trailing `.git` suffixes before any URL
/// crosses the host boundary. Matches `chasm_worktree::transfer::normalize_origin_url`.
pub(crate) fn normalize_origin_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains("://")
        && let Some((left, path)) = trimmed.split_once(':')
        && !left.contains('/')
        && !path.is_empty()
    {
        let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
        let path = path.trim_start_matches('/').trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if !host.is_empty() && !path.is_empty() {
            return Some(format!("{}/{}", host.to_ascii_lowercase(), path));
        }
        return None;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            let path = rest.trim_end_matches('/');
            let path = path.strip_suffix(".git").unwrap_or(path);
            return (!path.is_empty()).then(|| format!("file://{path}"));
        }
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if !host_port.is_empty() && !path.is_empty() {
            return Some(format!("{}/{}", host_port.to_ascii_lowercase(), path));
        }
    }
    None
}

/// Reads and normalizes `[remote "origin"] url = ...` directly from the local
/// repository's git config without spawning a subprocess, handling linked
/// worktree `.git` files and `commondir`. Credentials are ALWAYS stripped
/// before returning.
pub(crate) fn read_local_origin_url(worktree_path: &Path) -> Option<String> {
    let dot_git = worktree_path.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let text = fs::read_to_string(&dot_git).ok()?;
        let raw = text.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            worktree_path.join(p)
        }
    } else {
        return None;
    };
    let common_dir = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| {
            let p = PathBuf::from(s.trim());
            if p.is_absolute() { p } else { git_dir.join(p) }
        })
        .unwrap_or(git_dir);
    let config = fs::read_to_string(common_dir.join("config")).ok()?;
    let mut in_origin = false;
    for line in config.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_origin = t == "[remote \"origin\"]";
            continue;
        }
        if in_origin
            && let Some((k, v)) = t.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            let url = v.trim();
            if !url.is_empty() {
                return normalize_origin_url(url);
            }
        }
    }
    None
}
