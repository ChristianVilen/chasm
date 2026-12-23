//! A worktree's uncommitted changes, path by path: what they are now
//! ([`scan`]), what each path is before and after a rewrite ([`Change`]),
//! a copy of both kept under [`PREFIX`] ([`keep`]), and the rewrite itself
//! ([`put`]).
//!
//! A [`Change`] names the exact bytes of a file on both sides, as git blobs
//! no filter touched, so a file comes back as it was whatever `autocrlf`,
//! a clean filter or its mode say. [`put`] takes the paths to either side.
//! It writes a path only if it is on one of the two sides, looking again
//! right before it replaces the file, so an edit made meanwhile stops it
//! rather than being lost; run again after it was cut short, it does what
//! is left. Paths that aren't in the changes are never touched.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use chasm_catalog::Tools;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::git;

/// The refs copies are kept under, each named by the action that made it.
pub const PREFIX: &str = "refs/chasm/changes/";
const RECORD: &str = "record.json";
const GITLINK: &str = "160000";

/// A blob as an index or a tree names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// git's mode, such as `100644`.
    pub mode: String,
    pub oid: String,
}

/// What is at a path of the worktree.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum File {
    /// Nothing, or a directory of other paths.
    Absent {},
    Regular {
        /// Its bytes as they are, with no filter applied.
        oid: String,
        executable: bool,
        /// Its permissions, where the system has them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<u32>,
    },
    Link {
        /// A blob of its target.
        oid: String,
    },
    /// A submodule checked out at `commit`.
    Submodule {
        commit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// The empty directory of a submodule that isn't checked out.
    Unpopulated {},
}

/// Permissions beyond the executable bit, and the branch a submodule is
/// on, are put back but make no file another one.
impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Absent {}, Self::Absent {}) | (Self::Unpopulated {}, Self::Unpopulated {}) => {
                true
            }
            (
                Self::Regular {
                    oid, executable, ..
                },
                Self::Regular {
                    oid: o,
                    executable: e,
                    ..
                },
            ) => oid == o && executable == e,
            (Self::Link { oid }, Self::Link { oid: o }) => oid == o,
            (Self::Submodule { commit, .. }, Self::Submodule { commit: c, .. }) => commit == c,
            _ => false,
        }
    }
}

impl Eq for File {}

/// A path at one end of a [`Change`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub file: File,
    pub index: Option<Entry>,
    /// `index` only says that the file will be added (`git add -N`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub intent: bool,
}

/// A path to rewrite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub before: State,
    pub after: State,
}

/// Which end of its [`Change`]s [`put`] takes the paths to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Before,
    After,
}

impl Change {
    fn at(&self, side: Side) -> &State {
        match side {
            Side::Before => &self.before,
            Side::After => &self.after,
        }
    }
}

/// How an uncommitted path is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    /// In conflict, with no one entry in the index.
    Unmerged,
    /// A submodule at another commit than HEAD names; `dirty` if it has
    /// changes or untracked files of its own.
    Submodule {
        dirty: bool,
    },
    /// A repository inside the worktree that nothing tracks.
    Nested,
}

/// A path that differs from HEAD, in the index or in the files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirty {
    pub path: String,
    pub kind: Kind,
    /// Its name isn't UTF-8: `path` is what can be shown of it.
    pub unnamed: bool,
    /// Moves whenever the file, or its place in the index, is written.
    pub version: String,
    pub head: Option<Entry>,
    pub index: Option<Entry>,
    /// Added with `git add -N`.
    pub intent: bool,
    /// The file's mode as git takes it, if there is a file and git tracks
    /// the path.
    mode: Option<String>,
}

/// What a worktree has uncommitted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// None on a branch with no commit.
    pub head: Option<String>,
    /// None when HEAD is detached.
    pub branch: Option<String>,
    /// By path. A submodule with nothing but changes of its own is left
    /// out, as no commit here would hold them.
    pub files: Vec<Dirty>,
    /// Moves whenever HEAD, the branch or any of the files does.
    pub version: String,
}

impl Scan {
    pub fn file(&self, path: &str) -> Option<&Dirty> {
        self.files.iter().find(|f| f.path == path && !f.unnamed)
    }
}

/// Why paths weren't rewritten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PutError {
    /// These changed since, so none was rewritten.
    Moved(Vec<String>),
    /// None was rewritten, or those that were went back.
    AsWere(String),
    /// Some were, and couldn't go back: the copy kept has both sides.
    Unfinished(String),
}

impl std::fmt::Display for PutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Moved(paths) => write!(f, "{} changed since", paths.join(", ")),
            Self::AsWere(message) | Self::Unfinished(message) => f.write_str(message),
        }
    }
}

impl From<git::Error> for PutError {
    fn from(e: git::Error) -> Self {
        Self::AsWere(e.message)
    }
}

/// Reads what the worktree at `top` has uncommitted. Hashes no file.
pub fn scan(tools: &Tools, top: &Path) -> Result<Scan, git::Error> {
    let mut cmd = git::command(tools, top);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false"]);
    let out = git::run_with(
        cmd,
        [
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=none",
        ],
    )?;
    let mut scan = Scan::default();
    for record in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        if let Some(header) = record.strip_prefix(b"# ") {
            let header = String::from_utf8_lossy(header);
            match header.split_once(' ') {
                Some(("branch.oid", oid)) if oid != "(initial)" => scan.head = Some(oid.to_owned()),
                Some(("branch.head", name)) if name != "(detached)" => {
                    scan.branch = Some(name.to_owned());
                }
                _ => {}
            }
        } else if let Some(dirty) = dirty(tools, top, record)? {
            scan.files.push(dirty);
        }
    }
    // A branch can be named `(detached)`.
    if scan.branch.is_none() {
        scan.branch = branch(tools, top)?;
    }
    scan.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hash = Sha256::new();
    for part in [&scan.head, &scan.branch] {
        hash.update(part.as_deref().unwrap_or("-"));
        hash.update([0]);
    }
    for file in &scan.files {
        hash.update(&file.path);
        hash.update([0]);
        hash.update(&file.version);
        hash.update([0]);
    }
    scan.version = hex(&hash.finalize());
    Ok(scan)
}

/// The branch checked out at `top`, by its short name.
pub(crate) fn branch(tools: &Tools, top: &Path) -> Result<Option<String>, git::Error> {
    let full = git::maybe(tools, top, ["symbolic-ref", "--quiet", "HEAD"])?;
    Ok(full.and_then(|b| b.strip_prefix("refs/heads/").map(str::to_owned)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The path a `git status --porcelain=v2` record names.
fn dirty(tools: &Tools, top: &Path, record: &[u8]) -> Result<Option<Dirty>, git::Error> {
    // The fields before the path, which may hold spaces itself.
    let fields = match record[0] {
        b'1' => 8,
        b'u' => 10,
        b'?' => 1,
        _ => return Ok(None),
    };
    let mut parts = record.splitn(fields + 1, |&b| b == b' ');
    let meta: Vec<String> = (parts.by_ref().take(fields))
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    let raw = parts.next().ok_or("git status listed no path")?;
    let nested = record[0] == b'?' && raw.ends_with(b"/");
    let raw = raw.strip_suffix(b"/").unwrap_or(raw);
    let path = String::from_utf8_lossy(raw).into_owned();
    let unnamed = std::str::from_utf8(raw).is_err();
    let entry = |mode: &str, oid: &str| {
        (mode != "000000").then(|| Entry {
            mode: mode.to_owned(),
            oid: oid.to_owned(),
        })
    };
    let (head, index, mode) = match record[0] {
        b'1' => (
            entry(&meta[3], &meta[6]),
            entry(&meta[4], &meta[7]),
            (meta[5] != "000000").then(|| meta[5].clone()),
        ),
        _ => (None, None, None),
    };
    let sub = meta.get(2).filter(|_| record[0] != b'?');
    let of_sub = |at: usize| sub.is_some_and(|s| s.as_bytes().get(at).is_some_and(|b| *b != b'.'));
    let gitlink = (head.iter().chain(&index).map(|e| &e.mode))
        .chain(&mode)
        .any(|m| m == GITLINK);
    let kind = match record[0] {
        b'u' => Kind::Unmerged,
        _ if nested => Kind::Nested,
        _ if gitlink => {
            // `C` says it is at another commit than the index.
            if sub.is_some_and(|s| s.starts_with('S')) && !of_sub(1) && head == index {
                return Ok(None);
            }
            Kind::Submodule {
                dirty: of_sub(2) || of_sub(3),
            }
        }
        _ => Kind::File,
    };
    let there = match kind {
        _ if unnamed => String::new(),
        Kind::Submodule { .. } => format!("{:?}", submodule(tools, &top.join(&path))?),
        _ => stamp(top, &path),
    };
    let mut hash = Sha256::new();
    for part in meta.iter().chain([&there]) {
        hash.update(part);
        hash.update([0]);
    }
    Ok(Some(Dirty {
        kind,
        unnamed,
        version: hex(&hash.finalize()[..16]),
        intent: record[0] == b'1' && meta[1] == ".A",
        head,
        index,
        mode,
        path,
    }))
}

/// What is at `path` under `top`; nothing where something other than a
/// directory is above it.
fn found(top: &Path, path: &str) -> std::io::Result<Option<fs::Metadata>> {
    let gone = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Ok(None),
        _ => Err(e),
    };
    let mut at = top.to_owned();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        let meta = match fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(e) => return gone(e),
        };
        if parts.peek().is_none() {
            return Ok(Some(meta));
        }
        if !meta.is_dir() {
            return Ok(None);
        }
    }
    Ok(None)
}

/// Text that changes whenever the file at `path` is written, replaced or
/// has its mode changed.
fn stamp(top: &Path, path: &str) -> String {
    match found(top, path) {
        Ok(None) => "none".to_owned(),
        Ok(Some(meta)) if meta.is_dir() => "directory".to_owned(),
        Ok(Some(meta)) => {
            let modified = (meta.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|t| t.as_nanos());
            #[cfg(unix)]
            let more = {
                use std::os::unix::fs::MetadataExt;
                (meta.mode(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            };
            #[cfg(not(unix))]
            let more = meta.permissions().readonly();
            format!(
                "{:?} {} {modified:?} {more:?}",
                meta.file_type(),
                meta.len()
            )
        }
        Err(e) => format!("unreadable: {e}"),
    }
}

/// The submodule at `dir`: its commit and branch, or that it isn't checked
/// out.
fn submodule(tools: &Tools, dir: &Path) -> Result<File, git::Error> {
    if !dir.is_dir() {
        return Ok(File::Absent {});
    }
    // Without a repository of its own, git would answer for the one above.
    if fs::symlink_metadata(dir.join(".git")).is_err() {
        return Ok(File::Unpopulated {});
    }
    Ok(File::Submodule {
        commit: git::commit(tools, dir, "HEAD")?.ok_or("a submodule has no commit")?,
        branch: branch(tools, dir)?,
    })
}

/// `paths` for a git option that reads one path a line, quoted where it
/// must be.
fn lines(paths: &[String]) -> Vec<u8> {
    let mut out = String::new();
    for path in paths {
        if path.contains(['"', '\\', '\n', '\r', '\t']) {
            out.push('"');
            for c in path.chars() {
                match c {
                    '"' | '\\' => out.extend(['\\', c]),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c => out.push(c),
                }
            }
            out.push('"');
        } else {
            out.push_str(path);
        }
        out.push('\n');
    }
    out.into_bytes()
}

fn list(paths: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend_from_slice(path.as_bytes());
        out.push(0);
    }
    out
}

/// Writes the files at `paths`, absolute or under `top`, as blobs: as they
/// are, or with `clean` as `git add` would.
fn hash(
    tools: &Tools,
    top: &Path,
    paths: &[String],
    clean: bool,
) -> Result<Vec<String>, git::Error> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["hash-object", "-w", "--stdin-paths"];
    if !clean {
        args.push("--no-filters");
    }
    let out = git::run_fed(git::command(tools, top), args, &lines(paths))?;
    let oids: Vec<String> = (String::from_utf8_lossy(&out).lines())
        .map(str::to_owned)
        .collect();
    match oids.len() == paths.len() {
        true => Ok(oids),
        false => Err("git hashed another number of files than asked".into()),
    }
}

pub(crate) fn hash_bytes(tools: &Tools, top: &Path, bytes: &[u8]) -> Result<String, git::Error> {
    let args = ["hash-object", "-w", "--stdin"];
    let out = git::run_fed(git::command(tools, top), args, bytes)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// A link's target as git keeps it.
fn target(path: &Path) -> std::io::Result<Vec<u8>> {
    let target = fs::read_link(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(target.into_os_string().into_vec())
    }
    #[cfg(not(unix))]
    Ok(target.to_string_lossy().replace('\\', "/").into_bytes())
}

/// The files at `paths` under `root`, their bytes written as blobs, each
/// with the [`stamp`] it had before and after it was read.
fn read(
    tools: &Tools,
    top: &Path,
    root: &Path,
    paths: &[String],
    submodules: &HashSet<&str>,
) -> Result<HashMap<String, (File, String)>, git::Error> {
    let mut out = HashMap::new();
    let (mut regular, mut absolute) = (Vec::new(), Vec::new());
    let named = |path: &str, e: std::io::Error| git::Error::from(format!("{path}: {e}"));
    for path in paths {
        let at = root.join(path);
        let before = stamp(root, path);
        let file = if submodules.contains(path.as_str()) {
            submodule(tools, &at)?
        } else {
            match found(root, path).map_err(|e| named(path, e))? {
                None => File::Absent {},
                Some(meta) if meta.is_dir() => File::Absent {},
                Some(meta) if meta.is_symlink() => File::Link {
                    oid: hash_bytes(tools, top, &target(&at).map_err(|e| named(path, e))?)?,
                },
                Some(meta) if meta.is_file() => {
                    #[cfg(unix)]
                    let permissions = {
                        use std::os::unix::fs::PermissionsExt;
                        Some(meta.permissions().mode() & 0o7777)
                    };
                    #[cfg(not(unix))]
                    let permissions: Option<u32> = None;
                    regular.push((path.clone(), permissions, before));
                    let at = at.to_str().ok_or("the worktree's path isn't UTF-8")?;
                    absolute.push(at.to_owned());
                    continue;
                }
                Some(_) => return Err(format!("{path} isn't a file git can keep").into()),
            }
        };
        out.insert(path.clone(), (file, before));
    }
    let oids = hash(tools, top, &absolute, false)?;
    for ((path, permissions, before), oid) in regular.into_iter().zip(oids) {
        let file = File::Regular {
            oid,
            executable: permissions.is_some_and(|m| m & 0o100 != 0),
            permissions,
        };
        out.insert(path, (file, before));
    }
    for (path, (_, before)) in &out {
        if stamp(root, path) != *before {
            return Err(format!("{path} changed while it was read").into());
        }
    }
    Ok(out)
}

/// The index's entries for `paths` of the worktree at `top`. One in
/// conflict is an error.
fn indexed(
    tools: &Tools,
    top: &Path,
    paths: &HashSet<&str>,
) -> Result<HashMap<String, Entry>, git::Error> {
    let out = git::run(tools, top, ["ls-files", "--stage", "-z"])?;
    let mut found = HashMap::new();
    for record in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let Some(at) = record.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let Ok(path) = std::str::from_utf8(&record[at + 1..]) else {
            continue;
        };
        if !paths.contains(path) {
            continue;
        }
        let meta = String::from_utf8_lossy(&record[..at]);
        let mut meta = meta.split(' ');
        let (Some(mode), Some(oid), Some(stage)) = (meta.next(), meta.next(), meta.next()) else {
            return Err("git ls-files listed a malformed entry".into());
        };
        if stage != "0" {
            return Err(format!("{path} is in conflict").into());
        }
        found.insert(
            path.to_owned(),
            Entry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
            },
        );
    }
    Ok(found)
}

/// The entries of `tree`, a commit or tree, at `paths`.
pub(crate) fn entries(
    tools: &Tools,
    top: &Path,
    tree: &str,
    paths: &HashSet<&str>,
) -> Result<HashMap<String, Entry>, git::Error> {
    let out = git::run(tools, top, ["ls-tree", "-r", "-z", "--full-tree", tree])?;
    Ok(out
        .split(|&b| b == 0)
        .filter_map(|record| {
            let at = record.iter().position(|&b| b == b'\t')?;
            let path = std::str::from_utf8(&record[at + 1..]).ok()?;
            if !paths.contains(path) {
                return None;
            }
            let meta = String::from_utf8_lossy(&record[..at]).into_owned();
            let mut meta = meta.split(' ');
            let (mode, _, oid) = (meta.next()?, meta.next()?, meta.next()?);
            Some((
                path.to_owned(),
                Entry {
                    mode: mode.to_owned(),
                    oid: oid.to_owned(),
                },
            ))
        })
        .collect())
}

/// What checking out `tree` puts at each of `paths` it has, filters applied:
/// the file, and the entry.
pub(crate) fn checked_out(
    tools: &Tools,
    top: &Path,
    tree: &str,
    paths: &[String],
) -> Result<HashMap<String, (File, Entry)>, git::Error> {
    let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let entries = entries(tools, top, tree, &wanted)?;
    let mut out = HashMap::new();
    let mut blobs = Vec::new();
    for (path, entry) in &entries {
        if entry.mode != GITLINK {
            blobs.push(path.clone());
            continue;
        }
        let dir = top.join(path);
        let populated = fs::symlink_metadata(dir.join(".git")).is_ok();
        let file = match populated {
            true => File::Submodule {
                commit: entry.oid.clone(),
                branch: None,
            },
            false => File::Unpopulated {},
        };
        out.insert(path.clone(), (file, entry.clone()));
    }
    if blobs.is_empty() {
        return Ok(out);
    }
    let failed = |e: std::io::Error| git::Error::from(format!("cannot check out files: {e}"));
    let dir = tempfile::tempdir().map_err(failed)?;
    let index = dir.path().join("index");
    let files = chasm_core::os::canonicalize(dir.path())
        .map_err(failed)?
        .join("files");
    fs::create_dir(&files).map_err(failed)?;
    let git = || {
        let mut cmd = git::command(tools, top);
        cmd.env("GIT_INDEX_FILE", &index)
            // The attributes are the tree's, as in a checkout of it.
            .env("GIT_ATTR_SOURCE", tree);
        cmd
    };
    git::run_with(git(), ["read-tree", tree])?;
    let prefix = format!("--prefix={}/", files.display());
    let args = ["checkout-index", "-q", "-z", "--stdin", &prefix];
    git::run_fed(git(), args, &list(&blobs))?;
    let read = read(tools, top, &files, &blobs, &HashSet::new())?;
    for (path, (file, _)) in read {
        let entry = entries[&path].clone();
        let file = match file {
            File::Absent {} => return Err(format!("git didn't check out {path}").into()),
            File::Regular { oid, .. } => File::Regular {
                oid,
                executable: entry.mode == "100755",
                permissions: None,
            },
            other => other,
        };
        out.insert(path, (file, entry));
    }
    Ok(out)
}

/// Why the changes of some of `files` can't be kept, if any can't.
pub fn unkept<'a>(files: impl IntoIterator<Item = &'a Dirty>) -> Option<String> {
    let refused: Vec<String> = files.into_iter().filter_map(why_unkept).collect();
    (!refused.is_empty()).then(|| refused.join("; "))
}

/// Why `file`'s changes can't be kept, if they can't.
fn why_unkept(file: &Dirty) -> Option<String> {
    let path = &file.path;
    if file.unnamed {
        return Some(format!("the name of {path} isn't UTF-8"));
    }
    match file.kind {
        Kind::File => None,
        Kind::Unmerged => Some(format!("{path} is in conflict")),
        Kind::Nested => Some(format!("{path} is a repository of its own")),
        Kind::Submodule { dirty: true } => {
            Some(format!("the submodule {path} has changes of its own"))
        }
        Kind::Submodule { dirty: false } => {
            let link = |e: &Option<Entry>| e.as_ref().is_some_and(|e| e.mode == GITLINK);
            (!link(&file.head) || file.index.is_some() && !link(&file.index))
                .then(|| format!("{path} was added or replaced as a submodule"))
        }
    }
}

/// `files` of the worktree at `top` as they are now, and as HEAD, `head`,
/// has them.
pub fn to_head(
    tools: &Tools,
    top: &Path,
    head: Option<&str>,
    files: &[&Dirty],
) -> Result<Vec<Change>, String> {
    if let Some(refused) = unkept(files.iter().copied()) {
        return Err(refused);
    }
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    let submodules: HashSet<&str> = (files.iter())
        .filter(|f| matches!(f.kind, Kind::Submodule { .. }))
        .map(|f| f.path.as_str())
        .collect();
    let mut now = states(tools, top, &paths, &submodules)?;
    let mut then = match head {
        Some(head) => checked_out(tools, top, head, &paths)?,
        None => HashMap::new(),
    };
    let mut changes = Vec::new();
    for file in files {
        let mut before = now.remove(&file.path).ok_or("a path was listed twice")?;
        before.intent = file.intent;
        let after = match then.remove(&file.path) {
            Some((file, entry)) => State {
                file,
                index: Some(entry),
                intent: false,
            },
            None => State {
                file: File::Absent {},
                index: None,
                intent: false,
            },
        };
        if let (File::Submodule { .. }, File::Submodule { commit, .. }) =
            (&before.file, &after.file)
            && git::commit(tools, &top.join(&file.path), commit)?.is_none()
        {
            return Err(format!("the submodule {} lacks commit {commit}", file.path));
        }
        changes.push(Change {
            path: file.path.clone(),
            before,
            after,
        });
    }
    Ok(changes)
}

/// `paths` as the files and the index have them now.
pub(crate) fn states(
    tools: &Tools,
    top: &Path,
    paths: &[String],
    submodules: &HashSet<&str>,
) -> Result<HashMap<String, State>, git::Error> {
    let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let mut index = indexed(tools, top, &wanted)?;
    Ok(read(tools, top, top, paths, submodules)?
        .into_iter()
        .map(|(path, (file, _))| {
            let index = index.remove(&path);
            let state = State {
                file,
                index,
                intent: false,
            };
            (path, state)
        })
        .collect())
}

/// Part of a file's changes, as a patch from HEAD shows it.
pub struct HunkRef<'a> {
    pub old_start: u32,
    pub new_start: u32,
    /// Each led by ` `, `-` or `+`.
    pub lines: &'a [String],
}

/// `change`, of the file `file` from [`to_head`], ending with only `hunk`
/// taken back. `old` is the file's path in HEAD, if it was renamed.
///
/// An index that has HEAD's file keeps it, and one that has the file as it
/// is now follows it. One that has neither goes back to HEAD's: what was
/// staged can't be told apart from the part taken back.
pub fn without_hunk(
    tools: &Tools,
    top: &Path,
    head: &str,
    mut change: Change,
    old: Option<&str>,
    hunk: &HunkRef<'_>,
) -> Result<Change, String> {
    let path = change.path.clone();
    let from = old.unwrap_or(&path).to_owned();
    let head_file = checked_out(tools, top, head, std::slice::from_ref(&from))?.remove(&from);
    let (
        Some((File::Regular { oid: then, .. }, entry)),
        File::Regular {
            oid: now,
            executable,
            permissions,
        },
    ) = (head_file, &change.before.file)
    else {
        return Err(format!(
            "part of {path} can't be taken back; discard the whole file"
        ));
    };
    let mut blobs = Blobs::open(tools, top)?;
    let (then, now_bytes) = (blobs.read(&then)?, blobs.read(now)?);
    let text = reversed(&then, &now_bytes, hunk).ok_or_else(|| {
        format!("part of {path} can't be told apart in the file as it is; discard the whole file")
    })?;
    let oid = hash_bytes(tools, top, &text)?;
    change.after.file = File::Regular {
        oid,
        executable: *executable,
        permissions: *permissions,
    };
    let index = change.before.index.clone();
    let cleaned = |bytes: &[u8]| -> Result<String, git::Error> {
        let path = format!("--path={path}");
        let args = ["hash-object", "-w", &path, "--stdin"];
        let out = git::run_fed(git::command(tools, top), args, bytes)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    };
    change.after.index = match index {
        None => None,
        Some(i) if change.before.intent || i.oid == entry.oid => Some(i),
        Some(i) if i.oid == cleaned(&now_bytes)? => Some(Entry {
            oid: cleaned(&text)?,
            mode: i.mode,
        }),
        Some(i) => Some(Entry {
            oid: entry.oid,
            mode: i.mode,
        }),
    };
    change.after.intent = change.before.intent;
    Ok(change)
}

/// `now` with the lines `hunk` changed as `then` has them; `None` if
/// either file isn't what the hunk says, as where a filter rewrites more
/// than line endings.
fn reversed(then: &[u8], now: &[u8], hunk: &HunkRef<'_>) -> Option<Vec<u8>> {
    let then: Vec<&[u8]> = then.split_inclusive(|&b| b == b'\n').collect();
    let now: Vec<&[u8]> = now.split_inclusive(|&b| b == b'\n').collect();
    let side = |keep: char| -> Vec<&str> {
        (hunk.lines.iter())
            .filter(|l| l.starts_with([' ', keep]))
            .map(|l| &l[1..])
            .collect()
    };
    let (old, new) = (side('-'), side('+'));
    // A side with no lines names the line before it.
    let first = |start: u32, count: usize| (start as usize).saturating_sub(usize::from(count > 0));
    let (old_at, new_at) = (
        first(hunk.old_start, old.len()),
        first(hunk.new_start, new.len()),
    );
    let same = |file: &[&[u8]], shown: &str| {
        let [line] = file else { return false };
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\n', '\r']);
        let shown = shown.trim_end_matches('\r');
        // A long line is shown cut, ending in an ellipsis.
        line == shown || (shown.strip_suffix('…')).is_some_and(|start| line.starts_with(start))
    };
    let matches = |file: &[&[u8]], at: usize, shown: &[&str]| {
        (shown.iter().enumerate()).all(|(n, line)| {
            file.get(at + n..at + n + 1)
                .is_some_and(|found| same(found, line))
        })
    };
    if new_at > now.len() || !matches(&then, old_at, &old) || !matches(&now, new_at, &new) {
        return None;
    }
    let mut out: Vec<u8> = now[..new_at].concat();
    out.extend(then[old_at..old_at + old.len()].concat());
    out.extend(now[new_at + new.len()..].concat());
    Some(out)
}

/// Changes kept under a ref, with every byte either side needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// The full ref name.
    pub reference: String,
    pub oid: String,
    pub changes: Vec<Change>,
    /// HEAD with the changes as a tree, filters applied, if [`keep`] was
    /// asked for it.
    pub work_tree: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Recorded {
    changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_tree: Option<String>,
}

/// Keeps `changes` as `reference`, a ref under [`PREFIX`] that doesn't
/// exist yet, before anything is rewritten; with `parents`, commits it
/// keeps too. `files` are what the changes were made of, for
/// [`Kept::work_tree`].
pub fn keep(
    tools: &Tools,
    top: &Path,
    reference: &str,
    changes: Vec<Change>,
    files: Option<&[&Dirty]>,
    parents: &[&str],
    now_ms: i64,
) -> Result<Kept, git::Error> {
    let work_tree = match files {
        Some(files) => Some(work_tree(tools, top, &changes, files)?),
        None => None,
    };
    let mut blobs = BTreeSet::new();
    for state in changes.iter().flat_map(|c| [&c.before, &c.after]) {
        if let File::Regular { oid, .. } | File::Link { oid } = &state.file {
            blobs.insert(oid.as_str());
        }
        if let Some(entry) = state.index.as_ref().filter(|e| e.mode != GITLINK) {
            blobs.insert(entry.oid.as_str());
        }
    }
    let tree = |entries: String| -> Result<String, git::Error> {
        let out = git::run_fed(
            git::command(tools, top),
            ["mktree", "-z"],
            entries.as_bytes(),
        )?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    };
    let blobs = tree((blobs.iter()).fold(String::new(), |all, oid| {
        all + &format!("100644 blob {oid}\t{oid}\0")
    }))?;
    let recorded = Recorded { changes, work_tree };
    let json = serde_json::to_vec_pretty(&recorded).map_err(|e| e.to_string())?;
    let json = hash_bytes(tools, top, &json)?;
    let mut root = format!("100644 blob {json}\t{RECORD}\0040000 tree {blobs}\tblobs\0");
    if let Some(work) = &recorded.work_tree {
        root.push_str(&format!("040000 tree {work}\twork\0"));
    }
    let root = tree(root)?;
    let mut cmd = git::command(tools, top);
    let date = format!("@{} +0000", now_ms.div_euclid(1000));
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "chasm")
            .env(format!("GIT_{who}_EMAIL"), "chasm@localhost")
            .env(format!("GIT_{who}_DATE"), &date);
    }
    let mut args = vec!["commit-tree", &root, "-m", "chasm: uncommitted changes"];
    let mut seen = HashSet::new();
    for parent in parents.iter().filter(|p| seen.insert(**p)) {
        args.extend(["-p", parent]);
    }
    let oid = String::from_utf8_lossy(&git::run_with(cmd, args)?)
        .trim()
        .to_owned();
    // The empty old value makes it create-only.
    git::run(tools, top, ["update-ref", reference, &oid, ""])?;
    let kept = Kept {
        reference: reference.to_owned(),
        oid,
        changes: recorded.changes,
        work_tree: recorded.work_tree,
    };
    for (path, commit) in moved_submodules(&kept.changes) {
        let args = ["update-ref", reference, commit];
        git::run(tools, &top.join(path), args)?;
    }
    Ok(kept)
}

/// The submodules `changes` check out at another commit, with the one they
/// are at, which nothing else may keep.
fn moved_submodules(changes: &[Change]) -> impl Iterator<Item = (&str, &str)> {
    changes.iter().filter_map(|c| match &c.before.file {
        File::Submodule { commit, .. } => Some((c.path.as_str(), commit.as_str())),
        _ => None,
    })
}

/// HEAD with `changes`' files as they were before, as `git add` would take
/// them. Submodules stay as HEAD has them.
fn work_tree(
    tools: &Tools,
    top: &Path,
    changes: &[Change],
    files: &[&Dirty],
) -> Result<String, git::Error> {
    let modes: HashMap<&str, Option<&String>> = (files.iter())
        .map(|f| (f.path.as_str(), f.mode.as_ref()))
        .collect();
    let (mut gone, mut added) = (Vec::new(), Vec::new());
    let (mut regular, mut regular_modes) = (Vec::new(), Vec::new());
    for change in changes {
        match &change.before.file {
            File::Absent {} => gone.push(format!(
                "0 0000000000000000000000000000000000000000\t{}\0",
                change.path
            )),
            File::Link { oid } => added.push(format!("120000 {oid}\t{}\0", change.path)),
            File::Regular { executable, .. } => {
                let mode = match (
                    modes.get(change.path.as_str()).copied().flatten(),
                    executable,
                ) {
                    (Some(mode), _) => mode.clone(),
                    (None, true) => "100755".to_owned(),
                    (None, false) => "100644".to_owned(),
                };
                regular.push(change.path.clone());
                regular_modes.push(mode);
            }
            File::Submodule { .. } | File::Unpopulated {} => {}
        }
    }
    let oids = hash(tools, top, &regular, true)?;
    for ((path, mode), oid) in regular.iter().zip(regular_modes).zip(oids) {
        added.push(format!("{mode} {oid}\t{path}\0"));
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let index = dir.path().join("index");
    let git = || {
        let mut cmd = git::command(tools, top);
        cmd.env("GIT_INDEX_FILE", &index);
        cmd
    };
    if git::commit(tools, top, "HEAD")?.is_some() {
        git::run_with(git(), ["read-tree", "HEAD"])?;
    }
    // What goes first makes room for a file where a directory was.
    let input = gone.concat() + &added.concat();
    let args = ["update-index", "-z", "--index-info"];
    git::run_fed(git(), args, input.as_bytes())?;
    Ok(
        String::from_utf8_lossy(&git::run_with(git(), ["write-tree"])?)
            .trim()
            .to_owned(),
    )
}

/// Keeps every file of the worktree at `top` that git doesn't ignore, as
/// `git add` takes it, as the tree of a commit on HEAD, `reference`, which
/// doesn't exist yet. It works during a conflict, where [`keep`] can't.
pub fn keep_files(
    tools: &Tools,
    top: &Path,
    reference: &str,
    now_ms: i64,
) -> Result<(), git::Error> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let index = dir.path().join("index");
    let git = || {
        let mut cmd = git::command(tools, top);
        cmd.env("GIT_INDEX_FILE", &index);
        cmd
    };
    git::run_with(git(), ["read-tree", "HEAD"])?;
    git::run_with(git(), ["add", "--all", "--", ":/"])?;
    let text = |out: Vec<u8>| String::from_utf8_lossy(&out).trim().to_owned();
    let tree = text(git::run_with(git(), ["write-tree"])?);
    let mut cmd = git::command(tools, top);
    let date = format!("@{} +0000", now_ms.div_euclid(1000));
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "chasm")
            .env(format!("GIT_{who}_EMAIL"), "chasm@localhost")
            .env(format!("GIT_{who}_DATE"), &date);
    }
    let args = ["commit-tree", &tree, "-p", "HEAD", "-m", "chasm: files"];
    let oid = text(git::run_with(cmd, args)?);
    git::run(tools, top, ["update-ref", reference, &oid, ""]).map(drop)
}

/// The changes `reference` keeps, if it exists.
pub fn load(tools: &Tools, top: &Path, reference: &str) -> Result<Option<Kept>, git::Error> {
    let Some(oid) = git::commit(tools, top, reference)? else {
        return Ok(None);
    };
    let json = git::run(tools, top, ["cat-file", "blob", &format!("{oid}:{RECORD}")])?;
    let Recorded { changes, work_tree } =
        serde_json::from_slice(&json).map_err(|e| format!("{reference}: {e}"))?;
    Ok(Some(Kept {
        reference: reference.to_owned(),
        oid,
        changes,
        work_tree,
    }))
}

/// Forgets what `reference` keeps, in the repository `dir` is in and in
/// its submodules checked out under `dir`.
pub fn forget(tools: &Tools, dir: &Path, reference: &str) -> Result<(), git::Error> {
    // One of [`keep_files`] has no record.
    if let Ok(Some(kept)) = load(tools, dir, reference) {
        for (path, _) in moved_submodules(&kept.changes) {
            let sub = dir.join(path);
            if sub.join(".git").exists() {
                git::run(tools, &sub, ["update-ref", "-d", reference])?;
            }
        }
    }
    git::run(tools, dir, ["update-ref", "-d", reference]).map(drop)
}

/// `git cat-file --batch`, reading blobs one after another.
struct Blobs {
    child: Child,
    ask: Option<ChildStdin>,
    answer: BufReader<ChildStdout>,
}

impl Blobs {
    fn open(tools: &Tools, top: &Path) -> Result<Self, git::Error> {
        let mut cmd = git::command(tools, top);
        cmd.args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = chasm_core::spawn::spawn(&mut cmd)
            .map_err(|e| git::Error::not_started(format!("cannot run git: {e}"), &e))?;
        let ask = child.stdin.take();
        let answer = BufReader::new(child.stdout.take().expect("piped"));
        Ok(Self { child, ask, answer })
    }

    fn copy(&mut self, oid: &str, to: &mut dyn Write) -> std::io::Result<()> {
        let ask = self.ask.as_mut().expect("open until dropped");
        writeln!(ask, "{oid}")?;
        ask.flush()?;
        let mut header = String::new();
        self.answer.read_line(&mut header)?;
        let size: u64 = (header.trim_end().rsplit_once(' '))
            .filter(|(start, _)| start.ends_with(" blob"))
            .and_then(|(_, size)| size.parse().ok())
            .ok_or_else(|| std::io::Error::other(format!("git has no blob {oid}")))?;
        let copied = std::io::copy(&mut (&mut self.answer).take(size), to)?;
        if copied != size {
            return Err(std::io::Error::other(format!("git cut blob {oid} short")));
        }
        self.answer.read_exact(&mut [0])
    }

    fn read(&mut self, oid: &str) -> Result<Vec<u8>, git::Error> {
        let mut out = Vec::new();
        self.copy(oid, &mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        // It ends at the end of its input.
        self.ask.take();
        let _ = self.child.wait();
    }
}

/// Takes the paths of `kept` to `side`. Refuses without writing if one is
/// on neither side; a failure on the way takes them back.
pub fn put(tools: &Tools, top: &Path, kept: &Kept, side: Side) -> Result<(), PutError> {
    let mut started = false;
    let Err(e) = rewrite(tools, top, kept, side, &mut started) else {
        return Ok(());
    };
    if !started {
        return Err(e);
    }
    let other = match side {
        Side::Before => Side::After,
        Side::After => Side::Before,
    };
    let e = match e {
        PutError::Moved(paths) => format!("{} changed meanwhile", paths.join(", ")),
        e => e.to_string(),
    };
    match rewrite(tools, top, kept, other, &mut started) {
        Ok(()) => Err(PutError::AsWere(format!("{e}; the files are as they were"))),
        Err(back) => Err(PutError::Unfinished(format!(
            "{e}; putting the files back failed too: {back}; both are kept in {}",
            kept.reference
        ))),
    }
}

/// [`put`] for a rewrite that was cut short: finishes the paths still on
/// one of the two sides, and returns those written by someone since, which
/// it leaves.
pub fn put_rest(
    tools: &Tools,
    top: &Path,
    kept: &Kept,
    side: Side,
) -> Result<Vec<String>, PutError> {
    let mut rest = kept.clone();
    let mut left = Vec::new();
    loop {
        match rewrite(tools, top, &rest, side, &mut false) {
            Ok(()) => return Ok(left),
            Err(PutError::Moved(paths)) => {
                rest.changes.retain(|c| !paths.contains(&c.path));
                left.extend(paths);
            }
            Err(e) => return Err(e),
        }
    }
}

/// [`put`] without going back. Sets `started` before the first write.
fn rewrite(
    tools: &Tools,
    top: &Path,
    kept: &Kept,
    side: Side,
    started: &mut bool,
) -> Result<(), PutError> {
    let changes = &kept.changes;
    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let submodules: HashSet<&str> = (changes.iter())
        .filter(|c| {
            [&c.before, &c.after]
                .iter()
                .any(|s| matches!(s.file, File::Submodule { .. } | File::Unpopulated {}))
        })
        .map(|c| c.path.as_str())
        .collect();
    clear_leftovers(top, changes);
    let index = indexed(tools, top, &wanted)?;
    let now = read(tools, top, top, &paths, &submodules)?;
    let moved: Vec<String> = (changes.iter())
        .filter(|c| {
            let (file, entry) = (&now[&c.path].0, index.get(&c.path));
            let on = |f: fn(&Change, &File, Option<&Entry>) -> bool| f(c, file, entry);
            !on(|c, f, _| *f == c.before.file || *f == c.after.file)
                || !on(|c, _, i| i == c.before.index.as_ref() || i == c.after.index.as_ref())
        })
        .map(|c| c.path.clone())
        .collect();
    if !moved.is_empty() {
        return Err(PutError::Moved(moved));
    }
    let todo: Vec<&Change> = (changes.iter())
        .filter(|c| now[&c.path].0 != c.at(side).file)
        .collect();
    let (gone, written): (Vec<&Change>, Vec<&Change>) =
        (todo.into_iter()).partition(|c| c.at(side).file == File::Absent {});
    let leaving: HashSet<&str> = gone.iter().map(|c| c.path.as_str()).collect();
    for change in &written {
        in_the_way(top, &change.path, &leaving, &submodules)?;
    }
    for change in &gone {
        if let File::Submodule { .. } = now[&change.path].0 {
            return Err(PutError::AsWere(format!(
                "{} is a repository of its own",
                change.path
            )));
        }
    }
    let failed = |path: &str| {
        let path = path.to_owned();
        move |e: std::io::Error| PutError::AsWere(format!("cannot write {path}: {e}"))
    };
    let mut blobs = Blobs::open(tools, top)?;
    *started = true;
    for change in &gone {
        let path = &change.path;
        if stamp(top, path) != now[path].1 {
            return Err(PutError::Moved(vec![path.clone()]));
        }
        let at = top.join(path);
        match now[path].0 {
            File::Unpopulated {} => fs::remove_dir(&at),
            _ => fs::remove_file(&at),
        }
        .map_err(failed(path))?;
        // git doesn't keep a directory with nothing in it.
        for dir in at.ancestors().skip(1).take_while(|d| *d != top) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
        }
    }
    for (n, change) in written.iter().enumerate() {
        let path = &change.path;
        let at = top.join(path);
        if let Some(parent) = at.parent() {
            fs::create_dir_all(parent).map_err(failed(path))?;
        }
        let new = beside(top, path);
        match &change.at(side).file {
            File::Absent {} => unreachable!("partitioned"),
            File::Unpopulated {} => {
                fs::create_dir_all(&at).map_err(failed(path))?;
                continue;
            }
            File::Submodule { commit, branch } => {
                check_out_submodule(tools, &at, commit, branch.as_deref())?;
                continue;
            }
            File::Regular {
                oid,
                executable,
                permissions,
            } => write_file(&mut blobs, &new, oid, *executable, *permissions)
                .map_err(failed(path))?,
            File::Link { oid } => link(&blobs.read(oid)?, &new).map_err(failed(path))?,
        }
        // Empty directories may be left where the file goes.
        if fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
            remove_empty(&at).map_err(failed(path))?;
        }
        // Nothing there loses nothing, as where another path that names
        // the same file went just now.
        let there = stamp(top, path);
        if there != "none" && there != now[path].1 {
            let _ = fs::remove_file(&new);
            return Err(PutError::Moved(vec![path.clone()]));
        }
        fs::rename(&new, &at).map_err(failed(path))?;
        if n == 0 {
            let which = kept.reference.rsplit_once('-').map_or("", |(_, w)| w);
            crate::halfway(&format!("put-{side:?}-{which}"));
        }
    }
    write_index(tools, top, changes, side, &index)?;
    Ok(())
}

/// Fails if a file other than those `leaving` is where `path` goes: in a
/// directory at it, or in place of one above it.
fn in_the_way(
    top: &Path,
    path: &str,
    leaving: &HashSet<&str>,
    submodules: &HashSet<&str>,
) -> Result<(), PutError> {
    let blocked = |other: &str| Err(PutError::AsWere(format!("{other} is in the way of {path}")));
    for (at, _) in path.match_indices('/') {
        let above = &path[..at];
        let there = fs::symlink_metadata(top.join(above));
        if there.is_ok_and(|m| !m.is_dir()) && !leaving.contains(above) {
            return blocked(above);
        }
    }
    let dir = top.join(path);
    if submodules.contains(path) || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Ok(());
    }
    let mut dirs = vec![path.to_owned()];
    while let Some(dir) = dirs.pop() {
        let read = fs::read_dir(top.join(&dir))
            .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
            .map_err(|e| PutError::AsWere(format!("cannot read {dir}: {e}")))?;
        for entry in read {
            let under = format!("{dir}/{}", entry.file_name().to_string_lossy());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(under);
            } else if !leaving.contains(under.as_str()) {
                return blocked(&under);
            }
        }
    }
    Ok(())
}

fn remove_empty(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty(&entry.path())?;
        }
    }
    // Fails for one that holds a file.
    fs::remove_dir(dir)
}

/// Where the new file of `path` is written before it takes its place: in
/// the same directory, by a name only that path gives.
fn beside(top: &Path, path: &str) -> PathBuf {
    let name = format!(".chasm-{}.tmp", hex(&Sha256::digest(path)[..8]));
    top.join(path).with_file_name(name)
}

/// Removes the files a rewrite of `changes` cut short left.
fn clear_leftovers(top: &Path, changes: &[Change]) {
    for change in changes {
        let _ = fs::remove_file(beside(top, &change.path));
    }
}

fn write_file(
    blobs: &mut Blobs,
    at: &Path,
    oid: &str,
    executable: bool,
    permissions: Option<u32>,
) -> std::io::Result<()> {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(match (permissions, executable) {
            (Some(mode), _) => mode & 0o777,
            (None, true) => 0o777,
            (None, false) => 0o666,
        });
    }
    #[cfg(not(unix))]
    let _ = executable;
    let mut file = options.open(at)?;
    blobs.copy(oid, &mut file)?;
    #[cfg(unix)]
    if let Some(mode) = permissions {
        use std::os::unix::fs::PermissionsExt;
        // Whatever the umask took.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = permissions;
    Ok(())
}

fn link(target: &[u8], at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at)
    }
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(String::from_utf8_lossy(target).as_ref(), at)
}

/// Checks out `commit` in the submodule at `dir`: on `branch` if that is
/// still there.
fn check_out_submodule(
    tools: &Tools,
    dir: &Path,
    commit: &str,
    branch: Option<&str>,
) -> Result<(), PutError> {
    let on = match branch {
        Some(b) => git::commit(tools, dir, &format!("refs/heads/{b}"))?.as_deref() == Some(commit),
        None => false,
    };
    // Neither overwrites a change in it.
    let args = match branch.filter(|_| on) {
        Some(branch) => vec!["checkout", "-q", "--no-overwrite-ignore", branch, "--"],
        None => vec![
            "checkout",
            "-q",
            "--no-overwrite-ignore",
            "--detach",
            commit,
            "--",
        ],
    };
    git::run_leased(tools, dir, args)?;
    Ok(())
}

/// Gives the index of the worktree at `top` the entries `changes` have on
/// `side`; `now` are those it has.
fn write_index(
    tools: &Tools,
    top: &Path,
    changes: &[Change],
    side: Side,
    now: &HashMap<String, Entry>,
) -> Result<(), PutError> {
    let wanted: HashSet<&str> = changes.iter().map(|c| c.path.as_str()).collect();
    let again = indexed(tools, top, &wanted)?;
    let moved: Vec<String> = (wanted.iter())
        .filter(|p| again.get(**p) != now.get(**p))
        .map(|p| (*p).to_owned())
        .collect();
    if !moved.is_empty() {
        return Err(PutError::Moved(moved));
    }
    let (mut gone, mut set, mut intended) = (String::new(), String::new(), Vec::new());
    for change in changes {
        let to = change.at(side);
        if to.intent {
            intended.push(change.path.clone());
        }
        match &to.index {
            // An entry is written again with its file: git takes a file of
            // another size than the entry last saw for changed, unread.
            index
                if now.get(&change.path) == index.as_ref()
                    && !to.intent
                    && change.before.file == change.after.file => {}
            Some(entry) if !to.intent => {
                set.push_str(&format!("{} {}\t{}\0", entry.mode, entry.oid, change.path));
            }
            _ if now.contains_key(&change.path) => gone.push_str(&format!(
                "0 0000000000000000000000000000000000000000\t{}\0",
                change.path
            )),
            _ => {}
        }
    }
    let input = gone + &set;
    if !input.is_empty() {
        let args = ["update-index", "-z", "--index-info"];
        git::unlocked(|| git::run_fed(git::leased(tools, top), args, input.as_bytes()))?;
    }
    if !intended.is_empty() {
        let args = [
            "add",
            "--intent-to-add",
            "--force",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        git::unlocked(|| {
            let mut cmd = git::leased(tools, top);
            cmd.env("GIT_LITERAL_PATHSPECS", "1");
            git::run_fed(cmd, args, &list(&intended))
        })?;
    }
    // Fills in the stat data, so status doesn't hash the files. It fails
    // where a file differs from the index, which is no error here.
    let _ = git::run_leased(tools, top, ["update-index", "-q", "--refresh"]);
    Ok(())
}

/// Whether the worktree at `top` has exactly the uncommitted changes of
/// `changes` on their [`Side::After`], and which paths differ if not.
pub fn differs(
    tools: &Tools,
    top: &Path,
    scan: &Scan,
    changes: &[Change],
) -> Result<Vec<String>, git::Error> {
    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    let known: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let mut out: Vec<String> = (scan.files.iter())
        .filter(|f| !set_aside_leaves(f) && !known.contains(f.path.as_str()))
        .map(|f| f.path.clone())
        .collect();
    if let Some(f) = scan.files.iter().find(|f| f.kind == Kind::Unmerged) {
        return Ok(vec![f.path.clone()]);
    }
    let now: BTreeMap<_, _> = states(tools, top, &paths, &HashSet::new())?
        .into_iter()
        .collect();
    for change in changes {
        let now = &now[&change.path];
        if now.file != change.after.file || now.index != change.after.index {
            out.push(change.path.clone());
        }
    }
    Ok(out)
}

/// Whether setting changes aside leaves `file` where it is: git rebases
/// under a submodule at another commit and an untracked repository.
pub fn set_aside_leaves(file: &Dirty) -> bool {
    match file.kind {
        Kind::Submodule { .. } => file.head == file.index,
        Kind::Nested => true,
        Kind::File | Kind::Unmerged => false,
    }
}

#[cfg(test)]
mod tests;
