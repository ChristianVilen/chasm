//! Lists as last read, kept in [`FILE`] under the channel's data directory
//! so a list is known before its first probe after chasmd starts.
//!
//! A record is written only when a probe reads something other than what
//! it holds, by one writer at a time. At most [`MAX_RECORDS`] are kept,
//! the most recently read first, but always the latest of each harness in
//! each profile. A record names its profile's [`fingerprint`]: one whose
//! profile or harness directories changed since is never used. A file that
//! can't be read or isn't of [`VERSION`] is taken for an empty one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chasm_model::{AgentCommand, Harness, ModelOption};
use serde::{Deserialize, Serialize};

use super::Started;
use crate::profile::Profile;

/// The file the records are kept in.
pub(crate) const FILE: &str = "command-catalogs.json";
/// The records' format. Format 1 lists Claude's models by the IDs they
/// resolve to, not as Claude names them; its Claude records are read
/// without their models.
const VERSION: u32 = 2;
/// The most records kept.
pub(crate) const MAX_RECORDS: usize = 48;

/// What a record is kept under: its harness, directory and profile id.
pub(crate) type RecordKey = (Harness, PathBuf, String);

/// A list as a probe last read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub harness: Harness,
    pub cwd: PathBuf,
    pub profile: String,
    /// The profile's [`fingerprint`] when it was read.
    pub fingerprint: u64,
    /// The common git directory of the project holding `cwd`, if any.
    #[serde(default)]
    pub project: Option<PathBuf>,
    /// When it was read, in milliseconds since the Unix epoch.
    pub read_at: u64,
    #[serde(default)]
    pub commands: Vec<AgentCommand>,
    #[serde(default)]
    pub models: Vec<ModelOption>,
    #[serde(default)]
    pub started: Vec<Started>,
}

impl Record {
    pub fn key(&self) -> RecordKey {
        (self.harness, self.cwd.clone(), self.profile.clone())
    }

    /// Whether `other` lists what this does.
    fn same_lists(&self, other: &Record) -> bool {
        self.fingerprint == other.fingerprint
            && self.project == other.project
            && self.commands == other.commands
            && self.models == other.models
            && self.started == other.started
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    records: Vec<Record>,
}

/// The records, and where they are written.
#[derive(Default)]
pub(crate) struct Kept {
    /// `None` keeps them in memory only.
    path: Option<PathBuf>,
    state: Mutex<State>,
    /// Held while a write takes its records and writes them, so the file
    /// ends with the last.
    writing: Mutex<()>,
}

#[derive(Default)]
struct State {
    records: HashMap<RecordKey, Record>,
    /// The file was read: until then nothing is written over it.
    loaded: bool,
    /// The records hold something the file doesn't.
    dirty: bool,
}

impl Kept {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            ..Self::default()
        }
    }

    /// Reads the file, keeping records stored since over those it holds,
    /// and writes them if any were.
    pub fn load(&self) {
        let records = self.path.as_deref().map(read).unwrap_or_default();
        let dirty = {
            let mut state = self.state.lock().unwrap();
            for record in records {
                state.records.entry(record.key()).or_insert(record);
            }
            prune(&mut state.records);
            state.loaded = true;
            state.dirty
        };
        if dirty {
            self.write();
        }
    }

    pub fn loaded(&self) -> bool {
        self.state.lock().unwrap().loaded
    }

    /// The records of `harness` in profile `profile` as it is now.
    pub fn of(&self, harness: Harness, profile: &str, fingerprint: u64) -> Vec<Record> {
        let state = self.state.lock().unwrap();
        (state.records.values())
            .filter(|r| r.harness == harness && r.profile == profile)
            .filter(|r| r.fingerprint == fingerprint)
            .cloned()
            .collect()
    }

    /// Keeps `record`, writing the file if it lists something its key's
    /// record didn't, or an earlier write failed.
    pub fn store(&self, record: Record) {
        {
            let mut state = self.state.lock().unwrap();
            let key = record.key();
            match state.records.get_mut(&key) {
                Some(kept) if kept.same_lists(&record) => kept.read_at = record.read_at,
                _ => {
                    state.records.insert(key, record);
                    prune(&mut state.records);
                    state.dirty = true;
                }
            }
            if !state.loaded || !state.dirty {
                return;
            }
        }
        self.write();
    }

    fn write(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let _writing = self.writing.lock().unwrap();
        let bytes = {
            let mut state = self.state.lock().unwrap();
            state.dirty = false;
            let mut records: Vec<&Record> = state.records.values().collect();
            records.sort_by(|a, b| (b.read_at, &a.cwd).cmp(&(a.read_at, &b.cwd)));
            #[derive(Serialize)]
            struct Out<'a> {
                version: u32,
                records: Vec<&'a Record>,
            }
            serde_json::to_vec(&Out {
                version: VERSION,
                records,
            })
        };
        let written = match (bytes, path.parent(), path.file_name()) {
            (Ok(bytes), Some(dir), Some(name)) => {
                let name = name.to_string_lossy();
                chasm_run::session_dir::write_ephemeral(dir, &name, &bytes)
            }
            (Err(e), ..) => Err(std::io::Error::other(e)),
            _ => Err(std::io::Error::other("no file name")),
        };
        if let Err(e) = written {
            eprintln!(
                "chasmd: cannot keep command lists in {}: {e}",
                path.display()
            );
            self.state.lock().unwrap().dirty = true;
        }
    }
}

/// Keeps the latest record of each harness in each profile, then the most
/// recently read others, up to [`MAX_RECORDS`] in all.
fn prune(records: &mut HashMap<RecordKey, Record>) {
    if records.len() <= MAX_RECORDS {
        return;
    }
    let mut order: Vec<(u64, RecordKey)> =
        (records.values()).map(|r| (r.read_at, r.key())).collect();
    order.sort_by(|a, b| b.cmp(a));
    let mut kept = HashSet::new();
    let mut groups = HashSet::new();
    for (_, key) in &order {
        if groups.insert((key.0, key.2.clone())) {
            kept.insert(key.clone());
        }
    }
    for (_, key) in &order {
        if kept.len() >= MAX_RECORDS {
            break;
        }
        kept.insert(key.clone());
    }
    records.retain(|key, _| kept.contains(key));
}

fn read(path: &Path) -> Vec<Record> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("chasmd: cannot read {}: {e}", path.display());
            return Vec::new();
        }
    };
    match serde_json::from_slice::<Stored>(&bytes) {
        Ok(stored) if stored.version == VERSION => stored.records,
        Ok(mut stored) if stored.version == 1 => {
            for record in &mut stored.records {
                if record.harness == Harness::Claude {
                    record.models.clear();
                }
            }
            stored.records
        }
        Ok(_) => Vec::new(),
        Err(e) => {
            eprintln!("chasmd: ignoring {}: {e}", path.display());
            Vec::new()
        }
    }
}

/// What a list read in `profile` depends on of it: its id, the variables
/// it sets on the harness, which name its accounts, and where the
/// harnesses keep their files. Only a hash is kept, the same in every
/// build.
pub(crate) fn fingerprint(profile: &Profile) -> u64 {
    let mut env: BTreeMap<String, String> = profile.overlay();
    env.extend(profile.harness_env());
    let mut text = profile.id.clone();
    for (key, value) in env {
        text.push('\0');
        text.push_str(&key);
        text.push('=');
        text.push_str(&value);
    }
    // FNV-1a.
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    chasm_core::clock::now_ms().max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_1_claude_records_lose_their_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let record = |harness| Record {
            harness,
            cwd: "/p".into(),
            profile: "default".into(),
            fingerprint: 1,
            project: None,
            read_at: 1,
            commands: Vec::new(),
            models: vec![ModelOption {
                id: "opus".into(),
                name: "claude-opus-5-5".into(),
                ..Default::default()
            }],
            started: Vec::new(),
        };
        let stored = Stored {
            version: 1,
            records: vec![record(Harness::Claude), record(Harness::Codex)],
        };
        std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let read = read(&path);
        let models = |h| read.iter().find(|r| r.harness == h).unwrap().models.len();
        assert_eq!(models(Harness::Claude), 0);
        assert_eq!(models(Harness::Codex), 1);
    }
}
