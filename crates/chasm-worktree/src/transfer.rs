//! Optional file copy capture, bounded Git bundles, hook-free private-ref
//! import, reverse-return review worktrees, and endpoint `Since departure`
//! diffs.
//!
//! Unlike local rewind checkpoints ([`crate::checkpoint`]), an outgoing WIP
//! commit has **one** parent (`HEAD`) and a tree matching the reviewed working
//! files, labeled with a `Chasm-Transfer-WIP: <transfer_id>` trailer.
//! Staged-only index content is never written into a parent, trailer, ref, or
//! bundle; staging distinctions stay on the sending machine.
//!
//! All mutating and import Git invocations run with hooks disabled
//! (`-c core.hooksPath=/dev/null`), strict fsck enabled, replace objects
//! disabled, and inherited `GIT_DIR`/`GIT_INDEX_FILE`/`GIT_WORK_TREE`/
//! `GIT_COMMON_DIR` stripped so a malicious hook or ambient environment cannot
//! execute or redirect writes.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chasm_catalog::Tools;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::git;
use crate::private_index::{IndexPolicy, Scratch, conflicted, diff, text};

/// Private ref namespace for prepared outgoing snapshots.
pub const OUTGOING_PREFIX: &str = "refs/chasm/outgoing/";
/// Private ref namespace for verified incoming snapshots.
pub const INCOMING_PREFIX: &str = "refs/chasm/incoming/";
/// Private ref namespace for verified return snapshots.
pub const RETURNS_PREFIX: &str = "refs/chasm/returns/";
/// Commit trailer marking a single-parent working-files transfer commit.
pub const WIP_TRAILER: &str = "Chasm-Transfer-WIP";
/// Default compressed bundle size cap (512 MiB).
pub const DEFAULT_MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum bundle header bytes inspected before refusing a malformed file.
const MAX_BUNDLE_HEADER_BYTES: u64 = 1024 * 1024;

/// What local content a transfer captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferMode {
    /// Committed `HEAD` plus tracked edits, deletions, and non-ignored
    /// untracked files.
    WorkingTree,
    /// `HEAD` commit only (including unpushed commits); working-tree edits
    /// stay home.
    CommittedOnly,
}

/// Errors returned by transfer capture, bundling, import, and return helpers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferError {
    NotGit,
    UnbornHead,
    Conflicted { paths: Vec<String> },
    UnsupportedSparseCheckout,
    NestedRepo { paths: Vec<String> },
    UnsupportedSubmodule { paths: Vec<String> },
    MissingLfsContent { paths: Vec<String> },
    HeadChanged { expected: String, actual: String },
    WorktreeChanged,
    ObjectFormatMismatch { expected: String, actual: String },
    BundleTooLarge { bytes: u64, max_bytes: u64 },
    DigestMismatch { expected: String, actual: String },
    LengthMismatch { expected: u64, actual: u64 },
    UnexpectedRef { expected: String, actual: String },
    MissingPrerequisites { oids: Vec<String> },
    InvalidBundle { message: String },
    RefAlreadyExists { ref_name: String },
    BranchAlreadyExists { branch: String },
    InvalidTransferId { transfer_id: String },
    BaselineUnavailable { reason: String },
    Failed { message: String },
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotGit => f.write_str("directory is not inside a git worktree"),
            Self::UnbornHead => {
                f.write_str("branch has no commits yet; create an initial commit first")
            }
            Self::Conflicted { paths } => {
                write!(f, "unresolved merge conflicts in {}", paths.join(", "))
            }
            Self::UnsupportedSparseCheckout => {
                f.write_str("sparse checkouts are not supported for file transfers")
            }
            Self::NestedRepo { paths } => {
                write!(f, "nested git repositories found at {}", paths.join(", "))
            }
            Self::UnsupportedSubmodule { paths } => {
                write!(f, "unsupported submodules found at {}", paths.join(", "))
            }
            Self::MissingLfsContent { paths } => {
                write!(f, "missing Git LFS content for {}", paths.join(", "))
            }
            Self::HeadChanged { expected, actual } => {
                write!(f, "HEAD changed since preview ({expected} -> {actual})")
            }
            Self::WorktreeChanged => {
                f.write_str("working tree or index changed since preview; preview again")
            }
            Self::ObjectFormatMismatch { expected, actual } => {
                write!(
                    f,
                    "repository object format mismatch (expected {expected}, got {actual})"
                )
            }
            Self::BundleTooLarge { bytes, max_bytes } => {
                write!(f, "bundle size {bytes} bytes exceeds limit {max_bytes}")
            }
            Self::DigestMismatch { expected, actual } => {
                write!(
                    f,
                    "bundle SHA-256 mismatch (expected {expected}, got {actual})"
                )
            }
            Self::LengthMismatch { expected, actual } => {
                write!(
                    f,
                    "bundle byte length mismatch (expected {expected}, got {actual})"
                )
            }
            Self::UnexpectedRef { expected, actual } => {
                write!(f, "bundle advertised {actual}, expected only {expected}")
            }
            Self::MissingPrerequisites { oids } => {
                write!(f, "missing bundle prerequisites: {}", oids.join(", "))
            }
            Self::InvalidBundle { message } => write!(f, "invalid bundle: {message}"),
            Self::RefAlreadyExists { ref_name } => {
                write!(f, "ref {ref_name} already exists with a different commit")
            }
            Self::BranchAlreadyExists { branch } => {
                write!(f, "branch {branch} already exists")
            }
            Self::InvalidTransferId { transfer_id } => {
                write!(f, "invalid transfer id {transfer_id:?}")
            }
            Self::BaselineUnavailable { reason } => {
                write!(f, "since-departure baseline unavailable: {reason}")
            }
            Self::Failed { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for TransferError {}

impl From<git::Error> for TransferError {
    fn from(e: git::Error) -> Self {
        Self::Failed { message: e.message }
    }
}

/// Cryptographic stability token captured during [`preview`] and re-verified
/// during [`freeze_outgoing`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewToken {
    pub worktree_top: PathBuf,
    pub head: String,
    pub index_tree: String,
    pub work_tree: String,
    pub mode: TransferMode,
    pub object_format: String,
}

/// One changed or untracked path included in a transfer preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFileChange {
    pub path: String,
    /// Git status character: `A`, `M`, `D`, `T`.
    pub status: char,
    pub size_bytes: u64,
    pub untracked: bool,
    pub sensitive: bool,
}

/// Preview of what a transfer would send, with stability token and warnings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPreview {
    pub token: PreviewToken,
    pub changes: Vec<TransferFileChange>,
    pub total_bytes: u64,
    pub tracked_changes: u64,
    pub deletions: u64,
    pub untracked_count: u64,
    pub ignored_count: u64,
    pub sensitive_paths: Vec<String>,
}

/// Immutable outgoing snapshot pointing at a single private ref.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingSnapshot {
    pub transfer_id: String,
    pub ref_name: String,
    pub source_head: String,
    pub tip_oid: String,
    pub tree_oid: String,
    pub is_wip: bool,
    pub object_format: String,
}

/// Metadata describing a bounded Git bundle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub transfer_id: String,
    pub ref_name: String,
    pub tip_oid: String,
    pub source_head: String,
    pub tree_oid: String,
    pub is_wip: bool,
    pub object_format: String,
    pub prerequisites: Vec<String>,
    pub is_seed: bool,
    pub bundle_bytes: u64,
    pub bundle_sha256: String,
    /// The address a seeded repository's `origin` gets, without credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// Result of importing a verified bundle into a private ref.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedTransfer {
    pub transfer_id: String,
    pub dest_ref: String,
    pub tip_oid: String,
    pub source_head: String,
    pub tree_oid: String,
    pub is_wip: bool,
}

/// Outcome of comparing a departure tip's tree against a target commit/tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SinceDepartureResult {
    Available {
        departure_tip: String,
        target_tip: String,
        files: Vec<(char, String)>,
    },
    Unavailable {
        reason: String,
    },
}

/// Validates a transfer identifier so it is safe as both a Git ref component
/// and a staging filename.
pub fn validate_transfer_id(id: &str) -> Result<(), TransferError> {
    chasm_core::remote::validate_transfer_id(id).map_err(|_| TransferError::InvalidTransferId {
        transfer_id: id.to_owned(),
    })
}

/// Normalizes a Git remote URL for pairing suggestions, stripping credentials
/// and trailing `.git` suffixes.
pub fn normalize_origin_url(url: &str) -> Option<String> {
    chasm_core::remote::normalize_origin_url(url)
}

/// Builds a Git [`Command`] with hooks disabled, strict fsck enabled,
/// replace objects disabled, interactive prompts off, and inherited Git
/// repository/index environment variables stripped.
pub(crate) fn git_no_hooks(tools: &Tools, dir: &Path) -> Command {
    let mut cmd = git::no_hooks(tools, dir);
    cmd.args(["-c", "protocol.file.allow=always"]);
    cmd
}

fn no_hooks_bytes(tools: &Tools, dir: &Path, args: &[&str]) -> Result<Vec<u8>, git::Error> {
    git::run_with(git_no_hooks(tools, dir), args)
}

fn no_hooks_text(tools: &Tools, dir: &Path, args: &[&str]) -> Result<String, git::Error> {
    no_hooks_bytes(tools, dir, args).map(text)
}

fn no_hooks_maybe(tools: &Tools, dir: &Path, args: &[&str]) -> Result<Option<String>, git::Error> {
    let mut cmd = git_no_hooks(tools, dir);
    cmd.args(args);
    let out = chasm_core::spawn::output(&mut cmd)
        .map_err(|e| git::Error::not_started(format!("cannot run git: {e}"), &e))?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) => Ok(None),
        _ => Err(git::Error::ended(
            format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            out.status,
        )),
    }
}

/// Returns the repository's object format (`sha1` or `sha256`).
pub fn object_format(tools: &Tools, dir: &Path) -> Result<String, TransferError> {
    let fmt = no_hooks_text(tools, dir, &["rev-parse", "--show-object-format"])?;
    if fmt.is_empty() {
        Ok("sha1".to_owned())
    } else {
        Ok(fmt)
    }
}

/// Returns the normalized origin URL of the repository at `dir`, if set.
pub fn origin_url(tools: &Tools, dir: &Path) -> Option<String> {
    normalize_origin_url(&raw_origin(tools, dir)?)
}

/// The address `origin` has in the config of the repository at `dir`, which
/// can hold credentials.
fn raw_origin(tools: &Tools, dir: &Path) -> Option<String> {
    no_hooks_maybe(tools, dir, &["config", "--get", "remote.origin.url"])
        .ok()
        .flatten()
}

/// Captures a preview of `dir` for transfer and returns its stability token,
/// file breakdown, size estimate, sensitive-path flags, and warnings.
pub fn preview(
    tools: &Tools,
    dir: &Path,
    mode: TransferMode,
) -> Result<TransferPreview, TransferError> {
    let top = resolve_worktree_top(tools, dir)?;
    let obj_fmt = object_format(tools, &top)?;
    let head = resolve_head(tools, &top)?;
    let (index_tree, work_tree) = preflight_and_capture(tools, &top, mode)?;
    // Recheck HEAD didn't move during capture.
    let head_after = resolve_head(tools, &top)?;
    if head_after != head {
        return Err(TransferError::HeadChanged {
            expected: head,
            actual: head_after,
        });
    }

    let head_tree = no_hooks_text(tools, &top, &["rev-parse", &format!("{head}^{{tree}}")])?;
    let untracked_set: BTreeSet<String> = if mode == TransferMode::WorkingTree {
        list_nul(
            tools,
            &top,
            &["ls-files", "-z", "--others", "--exclude-standard"],
        )?
        .into_iter()
        .collect()
    } else {
        BTreeSet::new()
    };
    let ignored_entries = list_nul(
        tools,
        &top,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    let ignored_count = ignored_entries.len() as u64;

    let mut changes = Vec::new();
    let mut tracked_changes = 0u64;
    let mut deletions = 0u64;
    let mut untracked_count = 0u64;
    let mut total_bytes = 0u64;
    let mut sensitive_paths = Vec::new();

    if mode == TransferMode::WorkingTree && work_tree != head_tree {
        let diff_entries = diff(tools, &top, &head_tree, &work_tree, IndexPolicy::Transfer)?;
        let size_paths: Vec<String> = diff_entries
            .iter()
            .filter(|(st, _)| *st != 'D')
            .map(|(_, p)| p.clone())
            .collect();
        let sizes = tree_blob_sizes(tools, &top, &work_tree, &size_paths)?;
        for (status, path) in diff_entries {
            let untracked = untracked_set.contains(&path);
            let sensitive = is_sensitive_path(&path);
            let size_bytes = if status == 'D' {
                deletions += 1;
                0
            } else {
                if untracked {
                    untracked_count += 1;
                } else {
                    tracked_changes += 1;
                }
                *sizes.get(&path).unwrap_or(&0)
            };
            total_bytes = total_bytes.saturating_add(size_bytes);
            if sensitive {
                sensitive_paths.push(path.clone());
            }
            changes.push(TransferFileChange {
                path,
                status,
                size_bytes,
                untracked,
                sensitive,
            });
        }
    }

    let token = PreviewToken {
        worktree_top: top,
        head,
        index_tree,
        work_tree: if mode == TransferMode::CommittedOnly {
            head_tree
        } else {
            work_tree
        },
        mode,
        object_format: obj_fmt,
    };

    Ok(TransferPreview {
        token,
        changes,
        total_bytes,
        tracked_changes,
        deletions,
        untracked_count,
        ignored_count,
        sensitive_paths,
    })
}

/// The commits of a worktree since a base, and what they change together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commits {
    pub commits: u64,
    pub changes: Vec<TransferFileChange>,
}

/// What `head` has since the last commit it shares with `base`, a branch or
/// commit; `None` if `base` isn't known here or shares none.
pub fn commits_since(
    tools: &Tools,
    dir: &Path,
    base: &str,
    head: &str,
) -> Result<Option<Commits>, TransferError> {
    let top = resolve_worktree_top(tools, dir)?;
    let base = format!("{base}^{{commit}}");
    let base = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &base,
    ];
    let Some(base) = no_hooks_maybe(tools, &top, &base)? else {
        return Ok(None);
    };
    let Some(fork) = no_hooks_maybe(tools, &top, &["merge-base", &base, head])? else {
        return Ok(None);
    };
    let range = format!("{fork}..{head}");
    let commits = no_hooks_text(tools, &top, &["rev-list", "--count", &range])?;
    let entries = diff(tools, &top, &fork, head, IndexPolicy::Transfer)?;
    let kept = entries.iter().filter(|(status, _)| *status != 'D');
    let kept: Vec<String> = kept.map(|(_, path)| path.clone()).collect();
    let sizes = tree_blob_sizes(tools, &top, head, &kept)?;
    let changes = entries
        .into_iter()
        .map(|(status, path)| TransferFileChange {
            size_bytes: sizes.get(&path).copied().unwrap_or(0),
            sensitive: is_sensitive_path(&path),
            untracked: false,
            status,
            path,
        });
    Ok(Some(Commits {
        commits: commits.trim().parse().unwrap_or(0),
        changes: changes.collect(),
    }))
}

/// Re-verifies the worktree against `expected` and freezes the outgoing object
/// under `refs/chasm/outgoing/<transfer_id>`.
///
/// For `WorkingTree` with edits, writes ONE single-parent commit whose parent
/// is `HEAD` and whose tree equals the reviewed working files, labeled with a
/// `Chasm-Transfer-WIP: <transfer_id>` trailer. Staged-only index content is
/// never attached as a parent or trailer. Local `HEAD`, branch, and index are
/// never modified.
pub fn freeze_outgoing(
    tools: &Tools,
    dir: &Path,
    transfer_id: &str,
    expected: &PreviewToken,
    now_ms: i64,
) -> Result<OutgoingSnapshot, TransferError> {
    freeze_into_ref(
        tools,
        dir,
        transfer_id,
        &format!("{OUTGOING_PREFIX}{transfer_id}"),
        expected,
        now_ms,
    )
}

/// Like [`freeze_outgoing`], writing into `refs/chasm/returns/<transfer_id>`.
pub fn freeze_return(
    tools: &Tools,
    dir: &Path,
    transfer_id: &str,
    expected: &PreviewToken,
    now_ms: i64,
) -> Result<OutgoingSnapshot, TransferError> {
    freeze_into_ref(
        tools,
        dir,
        transfer_id,
        &format!("{RETURNS_PREFIX}{transfer_id}"),
        expected,
        now_ms,
    )
}

fn freeze_into_ref(
    tools: &Tools,
    dir: &Path,
    transfer_id: &str,
    ref_name: &str,
    expected: &PreviewToken,
    now_ms: i64,
) -> Result<OutgoingSnapshot, TransferError> {
    validate_transfer_id(transfer_id)?;
    let top = resolve_worktree_top(tools, dir)?;
    if top != expected.worktree_top {
        return Err(TransferError::WorktreeChanged);
    }
    let obj_fmt = object_format(tools, &top)?;
    if obj_fmt != expected.object_format {
        return Err(TransferError::ObjectFormatMismatch {
            expected: expected.object_format.clone(),
            actual: obj_fmt,
        });
    }
    let head = resolve_head(tools, &top)?;
    if head != expected.head {
        return Err(TransferError::HeadChanged {
            expected: expected.head.clone(),
            actual: head,
        });
    }
    let (index_tree, work_tree) = preflight_and_capture(tools, &top, expected.mode)?;
    if resolve_head(tools, &top)? != expected.head {
        return Err(TransferError::HeadChanged {
            expected: expected.head.clone(),
            actual: resolve_head(tools, &top)?,
        });
    }
    let head_tree = no_hooks_text(tools, &top, &["rev-parse", &format!("{head}^{{tree}}")])?;
    if expected.mode == TransferMode::WorkingTree
        && (index_tree != expected.index_tree || work_tree != expected.work_tree)
    {
        return Err(TransferError::WorktreeChanged);
    }

    let (tree_oid, tip_oid, is_wip) = match expected.mode {
        TransferMode::CommittedOnly => (head_tree, head.clone(), false),
        TransferMode::WorkingTree if work_tree == head_tree => (head_tree, head.clone(), false),
        TransferMode::WorkingTree => {
            // Check if this ref already exists from an earlier retry with matching tree/parent.
            if let Some(existing_oid) =
                no_hooks_maybe(tools, &top, &["rev-parse", "--verify", "--quiet", ref_name])?
            {
                let (e_tree, e_parents, e_wip) = inspect_commit(tools, &top, &existing_oid)?;
                if e_tree == work_tree
                    && e_parents.len() == 1
                    && e_parents[0] == head
                    && e_wip.as_deref() == Some(transfer_id)
                {
                    return Ok(OutgoingSnapshot {
                        transfer_id: transfer_id.to_owned(),
                        ref_name: ref_name.to_owned(),
                        source_head: head,
                        tip_oid: existing_oid,
                        tree_oid: work_tree,
                        is_wip: true,
                        object_format: obj_fmt,
                    });
                }
                return Err(TransferError::RefAlreadyExists {
                    ref_name: ref_name.to_owned(),
                });
            }
            // Write ONE ordinary single-parent commit containing ONLY the reviewed
            // working tree. Never record index_tree in parents or trailers.
            let date = format!("@{} +0000", now_ms.div_euclid(1000));
            let message = format!("Chasm working files\n\n{WIP_TRAILER}: {transfer_id}\n");
            let mut cmd = git_no_hooks(tools, &top);
            cmd.env("GIT_AUTHOR_NAME", "chasm")
                .env("GIT_AUTHOR_EMAIL", "chasm@localhost")
                .env("GIT_COMMITTER_NAME", "chasm")
                .env("GIT_COMMITTER_EMAIL", "chasm@localhost")
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date)
                .args(["commit-tree", &work_tree, "-p", &head, "-m", &message]);
            let oid = text(git::run_with(cmd, std::iter::empty::<&str>())?);
            (work_tree, oid, true)
        }
    };

    // Create-only ref update; if already present with the exact same OID, treat as idempotent.
    if let Some(existing_oid) =
        no_hooks_maybe(tools, &top, &["rev-parse", "--verify", "--quiet", ref_name])?
    {
        if existing_oid != tip_oid {
            return Err(TransferError::RefAlreadyExists {
                ref_name: ref_name.to_owned(),
            });
        }
    } else {
        no_hooks_bytes(tools, &top, &["update-ref", ref_name, &tip_oid, ""])?;
    }

    Ok(OutgoingSnapshot {
        transfer_id: transfer_id.to_owned(),
        ref_name: ref_name.to_owned(),
        source_head: head,
        tip_oid,
        tree_oid,
        is_wip,
        object_format: obj_fmt,
    })
}

/// Creates a bounded Git bundle containing only `snapshot.ref_name`, excluding
/// verified ancestor commits from `candidate_bases` unless `force_seed` is set.
///
/// Streams Git's stdout through a counting and SHA-256 hashing writer, killing
/// Git immediately if `max_bytes` is exceeded, and renames the completed bundle
/// atomically into `dest_path`.
pub fn create_bundle(
    tools: &Tools,
    dir: &Path,
    snapshot: &OutgoingSnapshot,
    candidate_bases: &[String],
    dest_path: &Path,
    max_bytes: u64,
    force_seed: bool,
) -> Result<BundleManifest, TransferError> {
    let top = resolve_worktree_top(tools, dir)?;
    // Verify the outgoing ref still points at the frozen tip.
    let actual_tip = no_hooks_maybe(
        tools,
        &top,
        &["rev-parse", "--verify", "--quiet", &snapshot.ref_name],
    )?
    .ok_or_else(|| TransferError::Failed {
        message: format!("outgoing ref {} is missing", snapshot.ref_name),
    })?;
    if actual_tip != snapshot.tip_oid {
        return Err(TransferError::RefAlreadyExists {
            ref_name: snapshot.ref_name.clone(),
        });
    }

    let mut prerequisites = Vec::new();
    if !force_seed {
        let existing = existing_commit_oids(
            tools,
            &top,
            candidate_bases,
            Some(snapshot.tip_oid.as_str()),
        )?;
        for cand in existing {
            // Only exclude commits that are strict ancestors of the outgoing tip.
            let is_anc = no_hooks_maybe(
                tools,
                &top,
                &["merge-base", "--is-ancestor", &cand, &snapshot.tip_oid],
            )?
            .is_some();
            if is_anc {
                prerequisites.push(cand);
            }
        }
    }

    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| TransferError::Failed {
            message: format!("cannot create bundle directory {}: {e}", parent.display()),
        })?;
    }
    let part_path = dest_path.with_extension("part");
    let mut cmd = git_no_hooks(tools, &top);
    cmd.arg("bundle")
        .arg("create")
        .arg("-")
        .arg(&snapshot.ref_name);
    for prereq in &prerequisites {
        cmd.arg(format!("^{prereq}"));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = chasm_core::spawn::spawn(&mut cmd).map_err(|e| TransferError::Failed {
        message: format!("cannot start git bundle create: {e}"),
    })?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.by_ref().take(64 * 1024).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).trim().to_owned()
    });

    let mut file = File::create(&part_path).map_err(|e| {
        let _ = child.kill();
        let _ = child.wait();
        TransferError::Failed {
            message: format!("cannot create {}: {e}", part_path.display()),
        }
    })?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut buf = [0u8; 64 * 1024];
    let write_res: Result<(), TransferError> = loop {
        match stdout.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                written = written.saturating_add(n as u64);
                if written > max_bytes {
                    let _ = child.kill();
                    break Err(TransferError::BundleTooLarge {
                        bytes: written,
                        max_bytes,
                    });
                }
                if let Err(e) = file.write_all(&buf[..n]) {
                    let _ = child.kill();
                    break Err(TransferError::Failed {
                        message: format!("cannot write bundle {}: {e}", part_path.display()),
                    });
                }
                hasher.update(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = child.kill();
                break Err(TransferError::Failed {
                    message: format!("cannot read git bundle stdout: {e}"),
                });
            }
        }
    };
    // `git bundle` starts `git pack-objects`, which outlives it and holds
    // stderr open for as long as what it writes has a reader.
    drop(stdout);
    let status = child.wait().map_err(|e| TransferError::Failed {
        message: format!("cannot wait on git bundle create: {e}"),
    })?;
    let err_text = stderr_thread.join().unwrap_or_default();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }
    if !status.success() {
        let _ = fs::remove_file(&part_path);
        return Err(TransferError::Failed {
            message: format!("git bundle create failed: {err_text}"),
        });
    }
    if written == 0 {
        let _ = fs::remove_file(&part_path);
        return Err(TransferError::InvalidBundle {
            message: "git bundle create produced empty output".into(),
        });
    }
    file.sync_all().map_err(|e| {
        let _ = fs::remove_file(&part_path);
        TransferError::Failed {
            message: format!("cannot sync {}: {e}", part_path.display()),
        }
    })?;
    drop(file);

    let sha256 = hex_lower(&hasher.finalize());
    let mut manifest =
        finalize_bundle(&part_path, dest_path, snapshot, force_seed, written, sha256)?;
    if manifest.is_seed {
        manifest.origin =
            raw_origin(tools, &top).and_then(|url| chasm_core::remote::portable_origin(&url));
    }
    Ok(manifest)
}

/// Validates a finished temporary bundle header before atomically publishing
/// `part_path` to `dest_path`, deriving `prerequisites` and `is_seed` from the
/// actual bundle header. Cleans up `part_path` on any error.
fn finalize_bundle(
    part_path: &Path,
    dest_path: &Path,
    snapshot: &OutgoingSnapshot,
    force_seed: bool,
    written: u64,
    sha256: String,
) -> Result<BundleManifest, TransferError> {
    let header = match parse_bundle_header(part_path) {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(part_path);
            return Err(e);
        }
    };
    if let Err(e) = validate_header_ref(&header, &snapshot.ref_name, &snapshot.tip_oid) {
        let _ = fs::remove_file(part_path);
        return Err(e);
    }
    let mut actual_prereqs = header.prerequisites;
    actual_prereqs.sort();
    actual_prereqs.dedup();
    if force_seed && !actual_prereqs.is_empty() {
        let _ = fs::remove_file(part_path);
        return Err(TransferError::InvalidBundle {
            message: format!(
                "forced seed bundle unexpectedly contains prerequisites: {actual_prereqs:?}"
            ),
        });
    }
    let is_seed = actual_prereqs.is_empty();

    fs::rename(part_path, dest_path).map_err(|e| {
        let _ = fs::remove_file(part_path);
        TransferError::Failed {
            message: format!("cannot rename bundle to {}: {e}", dest_path.display()),
        }
    })?;
    sync_parent_dir(dest_path);

    Ok(BundleManifest {
        transfer_id: snapshot.transfer_id.clone(),
        ref_name: snapshot.ref_name.clone(),
        tip_oid: snapshot.tip_oid.clone(),
        source_head: snapshot.source_head.clone(),
        tree_oid: snapshot.tree_oid.clone(),
        is_wip: snapshot.is_wip,
        object_format: snapshot.object_format.clone(),
        prerequisites: actual_prereqs,
        is_seed,
        bundle_bytes: written,
        bundle_sha256: sha256,
        origin: None,
    })
}

/// Verifies a staged bundle file's exact byte length and SHA-256 digest.
pub fn verify_bundle_file(
    bundle_path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), TransferError> {
    let meta = fs::symlink_metadata(bundle_path).map_err(|e| TransferError::Failed {
        message: format!("cannot stat bundle {}: {e}", bundle_path.display()),
    })?;
    if !meta.is_file() {
        return Err(TransferError::InvalidBundle {
            message: format!("{} is not a regular file", bundle_path.display()),
        });
    }
    if meta.len() != expected_bytes {
        return Err(TransferError::LengthMismatch {
            expected: expected_bytes,
            actual: meta.len(),
        });
    }
    let mut file = File::open(bundle_path).map_err(|e| TransferError::Failed {
        message: format!("cannot open bundle {}: {e}", bundle_path.display()),
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| TransferError::Failed {
            message: format!("cannot read bundle {}: {e}", bundle_path.display()),
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    if total != expected_bytes {
        return Err(TransferError::LengthMismatch {
            expected: expected_bytes,
            actual: total,
        });
    }
    let actual_sha = hex_lower(&hasher.finalize());
    if actual_sha != expected_sha256.to_ascii_lowercase() {
        return Err(TransferError::DigestMismatch {
            expected: expected_sha256.to_owned(),
            actual: actual_sha,
        });
    }
    Ok(())
}

/// Whether a bundle is being verified for import into an existing repository
/// or for seeding a brand-new repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BundleRequirement {
    ExistingRepository,
    NewRepository,
}

fn validate_header_ref(
    header: &BundleHeader,
    expected_ref: &str,
    expected_tip: &str,
) -> Result<(), TransferError> {
    if header.refs.len() != 1 {
        return Err(TransferError::UnexpectedRef {
            expected: expected_ref.to_owned(),
            actual: format!("{} refs", header.refs.len()),
        });
    }
    let (ref_oid, advertised_ref) = &header.refs[0];
    if advertised_ref != expected_ref || ref_oid != expected_tip {
        return Err(TransferError::UnexpectedRef {
            expected: format!("{expected_tip} {expected_ref}"),
            actual: format!("{ref_oid} {advertised_ref}"),
        });
    }
    Ok(())
}

/// Centralizes transfer ID, bundle size/SHA-256, single-ref tip, normalized
/// prerequisites, and seed consistency checks before unbundling.
fn verify_bundle(
    bundle_path: &Path,
    expected: &BundleManifest,
    requirement: BundleRequirement,
) -> Result<BundleHeader, TransferError> {
    validate_transfer_id(&expected.transfer_id)?;
    if requirement == BundleRequirement::NewRepository {
        if !expected.is_seed || !expected.prerequisites.is_empty() {
            return Err(TransferError::InvalidBundle {
                message: "seed repository requires a full seed bundle with zero prerequisites"
                    .into(),
            });
        }
        if expected.is_wip {
            return Err(TransferError::InvalidBundle {
                message: "seed repository requires a committed snapshot (WIP commits cannot become the primary branch)".into(),
            });
        }
        if expected.tip_oid != expected.source_head {
            return Err(TransferError::InvalidBundle {
                message: "non-WIP seed commit tip must equal source_head".into(),
            });
        }
        if expected.object_format != "sha1" && expected.object_format != "sha256" {
            return Err(TransferError::InvalidBundle {
                message: format!("unsupported object format {:?}", expected.object_format),
            });
        }
    }
    verify_bundle_file(bundle_path, expected.bundle_bytes, &expected.bundle_sha256)?;
    let header = parse_bundle_header(bundle_path)?;
    validate_header_ref(&header, &expected.ref_name, &expected.tip_oid)?;

    let mut actual_prereqs = header.prerequisites.clone();
    actual_prereqs.sort();
    actual_prereqs.dedup();
    let mut expected_prereqs = expected.prerequisites.clone();
    expected_prereqs.sort();
    expected_prereqs.dedup();
    if actual_prereqs != expected_prereqs {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "bundle prerequisites mismatch (expected {expected_prereqs:?}, got {actual_prereqs:?})"
            ),
        });
    }
    if expected.is_seed != actual_prereqs.is_empty() {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "bundle seed flag ({}) disagrees with prerequisite count ({})",
                expected.is_seed,
                actual_prereqs.len()
            ),
        });
    }
    if requirement == BundleRequirement::NewRepository && !actual_prereqs.is_empty() {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "seed bundle must have zero prerequisites, got {:?}",
                actual_prereqs
            ),
        });
    }
    Ok(header)
}

/// Verifies bundle length, SHA-256, object format, single advertised ref,
/// expected OID, prerequisites, and WIP commit invariants, then imports into
/// `dest_ref` (strictly under [`INCOMING_PREFIX`] or [`RETURNS_PREFIX`]) with
/// Git hooks disabled. Never touches `refs/heads/*`, `refs/remotes/*`, `HEAD`,
/// or any checkout.
pub fn verify_and_import_bundle(
    tools: &Tools,
    repo_dir: &Path,
    bundle_path: &Path,
    expected: &BundleManifest,
    dest_ref: &str,
) -> Result<ImportedTransfer, TransferError> {
    if !dest_ref.starts_with(INCOMING_PREFIX) && !dest_ref.starts_with(RETURNS_PREFIX) {
        return Err(TransferError::UnexpectedRef {
            expected: format!("{INCOMING_PREFIX}<id> or {RETURNS_PREFIX}<id>"),
            actual: dest_ref.to_owned(),
        });
    }
    let header = verify_bundle(bundle_path, expected, BundleRequirement::ExistingRepository)?;

    let obj_fmt = object_format(tools, repo_dir)?;
    if obj_fmt != expected.object_format {
        return Err(TransferError::ObjectFormatMismatch {
            expected: expected.object_format.clone(),
            actual: obj_fmt,
        });
    }

    // Ensure every prerequisite advertised by the bundle exists locally.
    let existing_prereqs: BTreeSet<String> =
        existing_commit_oids(tools, repo_dir, &header.prerequisites, None)?
            .into_iter()
            .map(|o| o.to_ascii_lowercase())
            .collect();
    let missing: Vec<String> = header
        .prerequisites
        .iter()
        .filter(|p| !existing_prereqs.contains(&p.to_ascii_lowercase()))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(TransferError::MissingPrerequisites { oids: missing });
    }

    let bundle_str = bundle_path
        .to_str()
        .ok_or_else(|| TransferError::InvalidBundle {
            message: "bundle path is not valid UTF-8".into(),
        })?;

    // Run `git bundle verify` with hooks disabled.
    let mut verify_cmd = git_no_hooks(tools, repo_dir);
    verify_cmd.args(["bundle", "verify", bundle_str]);
    let verify_out =
        chasm_core::spawn::output(&mut verify_cmd).map_err(|e| TransferError::Failed {
            message: format!("cannot run git bundle verify: {e}"),
        })?;
    if !verify_out.status.success() {
        let stderr = String::from_utf8_lossy(&verify_out.stderr);
        if stderr.contains("prerequisite commit") || stderr.contains("does not have") {
            let mut oids: Vec<String> = stderr
                .split_whitespace()
                .filter(|t| is_hex_oid(t))
                .map(str::to_owned)
                .collect();
            if oids.is_empty() {
                oids.clone_from(&header.prerequisites);
            }
            return Err(TransferError::MissingPrerequisites { oids });
        }
        return Err(TransferError::InvalidBundle {
            message: format!("git bundle verify failed: {}", stderr.trim()),
        });
    }

    // Verify expected destination ref is either absent or already at tip_oid.
    if let Some(existing) = no_hooks_maybe(
        tools,
        repo_dir,
        &["rev-parse", "--verify", "--quiet", dest_ref],
    )? && existing != expected.tip_oid
    {
        return Err(TransferError::RefAlreadyExists {
            ref_name: dest_ref.to_owned(),
        });
    }

    // Unbundle objects without writing any ref or FETCH_HEAD.
    let mut unbundle_cmd = git_no_hooks(tools, repo_dir);
    unbundle_cmd.args(["bundle", "unbundle", bundle_str]);
    let unbundle_out =
        chasm_core::spawn::output(&mut unbundle_cmd).map_err(|e| TransferError::Failed {
            message: format!("cannot run git bundle unbundle: {e}"),
        })?;
    if !unbundle_out.status.success() {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "git bundle unbundle failed: {}",
                String::from_utf8_lossy(&unbundle_out.stderr).trim()
            ),
        });
    }

    // Verify the imported commit's tree, parent count, and WIP trailer invariants.
    let (tree_oid, parents, wip_trailer) = inspect_commit(tools, repo_dir, &expected.tip_oid)?;
    if tree_oid != expected.tree_oid {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "imported commit tree mismatch (expected {}, got {tree_oid})",
                expected.tree_oid
            ),
        });
    }
    if expected.is_wip {
        if parents.len() != 1 || parents[0] != expected.source_head {
            return Err(TransferError::InvalidBundle {
                message: format!(
                    "WIP commit must have single parent {}, got {:?}",
                    expected.source_head, parents
                ),
            });
        }
        if wip_trailer.as_deref() != Some(expected.transfer_id.as_str()) {
            return Err(TransferError::InvalidBundle {
                message: format!(
                    "WIP commit missing matching {WIP_TRAILER}: {} trailer",
                    expected.transfer_id
                ),
            });
        }
    } else if expected.tip_oid != expected.source_head {
        return Err(TransferError::InvalidBundle {
            message: "non-WIP commit tip must equal source_head".into(),
        });
    }

    // Create-only atomic publication into the private incoming/return ref.
    // Reject symbolic refs or racing updates pointing at a different OID.
    if let Err(err) = no_hooks_bytes(
        tools,
        repo_dir,
        &["update-ref", "--no-deref", dest_ref, &expected.tip_oid, ""],
    ) {
        let existing = no_hooks_maybe(
            tools,
            repo_dir,
            &["rev-parse", "--verify", "--quiet", dest_ref],
        )?;
        if existing.as_deref() != Some(expected.tip_oid.as_str()) {
            return Err(match existing {
                Some(_) => TransferError::RefAlreadyExists {
                    ref_name: dest_ref.to_owned(),
                },
                None => TransferError::from(err),
            });
        }
    }

    Ok(ImportedTransfer {
        transfer_id: expected.transfer_id.clone(),
        dest_ref: dest_ref.to_owned(),
        tip_oid: expected.tip_oid.clone(),
        source_head: expected.source_head.clone(),
        tree_oid,
        is_wip: expected.is_wip,
    })
}

/// Initializes a brand-new, non-bare Git repository at `dest_dir` directly from
/// a verified seed bundle (`expected.is_seed == true`, `expected.is_wip == false`,
/// zero prerequisites), without creating an unrelated empty initial commit.
///
/// Builds and verifies the repository inside an exclusively created sibling
/// staging directory, then publishes it into `dest_dir` only if `dest_dir`
/// does not exist or is empty. A failure can never remove another process's
/// repository or unrelated files.
pub fn seed_repository_from_bundle(
    tools: &Tools,
    dest_dir: &Path,
    branch: &str,
    bundle_path: &Path,
    expected: &BundleManifest,
) -> Result<ImportedTransfer, TransferError> {
    if !dest_dir.is_absolute() {
        return Err(TransferError::Failed {
            message: format!("destination path {} must be absolute", dest_dir.display()),
        });
    }
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(TransferError::Failed {
            message: format!("invalid seed branch name {branch:?}"),
        });
    }
    let parent = dest_dir.parent().ok_or_else(|| TransferError::Failed {
        message: format!("destination {} has no parent directory", dest_dir.display()),
    })?;

    verify_bundle(bundle_path, expected, BundleRequirement::NewRepository)?;

    // Refuse immediately if destination already holds anything or is not a dir.
    match fs::symlink_metadata(dest_dir) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(TransferError::Failed {
                    message: format!(
                        "destination {} already exists and is not a directory",
                        dest_dir.display()
                    ),
                });
            }
            let mut entries = fs::read_dir(dest_dir).map_err(|e| TransferError::Failed {
                message: format!("cannot read destination {}: {e}", dest_dir.display()),
            })?;
            if entries.next().is_some() {
                return Err(TransferError::Failed {
                    message: format!(
                        "destination {} already exists and is not empty",
                        dest_dir.display()
                    ),
                });
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(TransferError::Failed {
                message: format!("cannot inspect destination {}: {e}", dest_dir.display()),
            });
        }
    }

    fs::create_dir_all(parent).map_err(|e| TransferError::Failed {
        message: format!("cannot create parent directory {}: {e}", parent.display()),
    })?;

    // Validate the branch name before initializing any repository.
    no_hooks_bytes(tools, parent, &["check-ref-format", "--branch", branch])?;

    // Build and verify the entire repository inside a uniquely owned sibling
    // temp dir; failures only ever delete this staging dir.
    let staging_dir = tempfile::Builder::new()
        .prefix(".chasm-seed-")
        .tempdir_in(parent)
        .map_err(|e| TransferError::Failed {
            message: format!("cannot create seed staging directory: {e}"),
        })?;
    let stage = staging_dir.path();
    let obj_arg = format!("--object-format={}", expected.object_format);
    no_hooks_bytes(tools, stage, &["init", "-q", &obj_arg, "-b", branch])?;

    let bundle_str = bundle_path
        .to_str()
        .ok_or_else(|| TransferError::InvalidBundle {
            message: "bundle path is not valid UTF-8".into(),
        })?;

    let mut verify_cmd = git_no_hooks(tools, stage);
    verify_cmd.args(["bundle", "verify", bundle_str]);
    let verify_out =
        chasm_core::spawn::output(&mut verify_cmd).map_err(|e| TransferError::Failed {
            message: format!("cannot run git bundle verify: {e}"),
        })?;
    if !verify_out.status.success() {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "git bundle verify failed: {}",
                String::from_utf8_lossy(&verify_out.stderr).trim()
            ),
        });
    }

    let mut unbundle_cmd = git_no_hooks(tools, stage);
    unbundle_cmd.args(["bundle", "unbundle", bundle_str]);
    let unbundle_out =
        chasm_core::spawn::output(&mut unbundle_cmd).map_err(|e| TransferError::Failed {
            message: format!("cannot run git bundle unbundle: {e}"),
        })?;
    if !unbundle_out.status.success() {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "git bundle unbundle failed: {}",
                String::from_utf8_lossy(&unbundle_out.stderr).trim()
            ),
        });
    }

    let (tree_oid, _parents, _wip_trailer) = inspect_commit(tools, stage, &expected.tip_oid)?;
    if tree_oid != expected.tree_oid {
        return Err(TransferError::InvalidBundle {
            message: format!(
                "imported commit tree mismatch (expected {}, got {tree_oid})",
                expected.tree_oid
            ),
        });
    }

    let dest_ref = format!("refs/heads/{branch}");
    no_hooks_bytes(
        tools,
        stage,
        &["update-ref", "--no-deref", &dest_ref, &expected.tip_oid, ""],
    )?;
    no_hooks_bytes(tools, stage, &["symbolic-ref", "HEAD", &dest_ref])?;
    no_hooks_bytes(tools, stage, &["read-tree", "--reset", "-u", &dest_ref])?;

    let origin = expected.origin.as_deref();
    if let Some(url) = origin.and_then(chasm_core::remote::portable_origin) {
        no_hooks_bytes(tools, stage, &["remote", "add", "origin", &url])?;
    }

    // Publish atomically: `rename` onto a non-existent path or an empty dir
    // succeeds, and fails without overwriting if another process populated it.
    let staged_path = staging_dir.keep();
    if let Err(e) = fs::rename(&staged_path, dest_dir) {
        let _ = fs::remove_dir_all(&staged_path);
        return Err(TransferError::Failed {
            message: format!(
                "cannot publish seeded repository to {}: {e}",
                dest_dir.display()
            ),
        });
    }

    Ok(ImportedTransfer {
        transfer_id: expected.transfer_id.clone(),
        dest_ref,
        tip_oid: expected.tip_oid.clone(),
        source_head: expected.source_head.clone(),
        tree_oid,
        is_wip: false,
    })
}

/// Creates a **new** linked review worktree on a unique branch from an
/// imported return ref or commit. Never overwrites or resets an existing
/// branch or checkout.
///
/// When `is_wip` is true, verifies the commit has a single parent (`result_head`)
/// and a `Chasm-Transfer-WIP` trailer, creates the worktree at `result_head`,
/// and materializes the WIP commit's tree as uncommitted changes over
/// `result_head`.
pub fn create_review_worktree(
    tools: &Tools,
    repo_dir: &Path,
    worktree_path: &Path,
    branch: &str,
    ref_or_tip: &str,
    is_wip: bool,
) -> Result<(String, Option<String>), TransferError> {
    no_hooks_bytes(tools, repo_dir, &["check-ref-format", "--branch", branch])?;
    if no_hooks_maybe(
        tools,
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )?
    .is_some()
    {
        return Err(TransferError::BranchAlreadyExists {
            branch: branch.to_owned(),
        });
    }
    if worktree_path.exists() {
        return Err(TransferError::Failed {
            message: format!(
                "review worktree path {} already exists",
                worktree_path.display()
            ),
        });
    }
    let tip = no_hooks_maybe(
        tools,
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{ref_or_tip}^{{commit}}"),
        ],
    )?
    .ok_or_else(|| TransferError::Failed {
        message: format!("return ref or commit {ref_or_tip} not found"),
    })?;

    if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent).map_err(|e| TransferError::Failed {
            message: format!("cannot create {}: {e}", parent.display()),
        })?;
    }
    let wt_str = worktree_path
        .to_str()
        .ok_or_else(|| TransferError::Failed {
            message: "worktree path is not valid UTF-8".into(),
        })?;

    if is_wip {
        let (work_tree, parents, wip_trailer) = inspect_commit(tools, repo_dir, &tip)?;
        if parents.len() != 1 || wip_trailer.is_none() {
            return Err(TransferError::InvalidBundle {
                message: "dirty return tip must be a single-parent WIP commit".into(),
            });
        }
        let result_head = parents[0].clone();
        no_hooks_bytes(
            tools,
            repo_dir,
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                branch,
                wt_str,
                &result_head,
            ],
        )?;
        // Materialize dirty working tree over result_head as uncommitted edits.
        if let Err(e) = no_hooks_bytes(
            tools,
            worktree_path,
            &["read-tree", "--reset", "-u", &work_tree],
        )
        .and_then(|_| {
            no_hooks_bytes(
                tools,
                worktree_path,
                &["read-tree", "--reset", &result_head],
            )
        }) {
            return Err(TransferError::Failed {
                message: format!("created review worktree but failed to materialize edits: {e}"),
            });
        }
        let _ = no_hooks_bytes(tools, worktree_path, &["update-index", "-q", "--refresh"]);
        Ok((result_head, Some(work_tree)))
    } else {
        no_hooks_bytes(
            tools,
            repo_dir,
            &["worktree", "add", "--no-track", "-b", branch, wt_str, &tip],
        )?;
        Ok((tip, None))
    }
}

/// Verifies that an already-created review worktree belongs to `expected_git_dir`,
/// checks out `branch` at the expected commit for `immutable_tip` (its single
/// parent when `is_wip` is true), and guarantees the working tree matches the
/// returned content.
///
/// For an interrupted dirty (`is_wip`) return whose checkout is still clean at
/// `result_head` (crashed between `worktree add` and `read-tree`), finishes
/// materializing the WIP tree as uncommitted edits before returning. Refuses
/// diverged or unrelated checkouts instead of silently losing edits.
pub fn check_or_finish_review_worktree(
    tools: &Tools,
    expected_git_dir: &Path,
    wt_path: &Path,
    branch: &str,
    immutable_tip: &str,
    is_wip: bool,
) -> Result<String, TransferError> {
    let catalog =
        chasm_catalog::Catalog::load(tools, wt_path).map_err(|e| TransferError::Failed {
            message: format!("cannot verify review worktree {}: {e}", wt_path.display()),
        })?;
    let cat_git =
        chasm_core::os::canonicalize(&catalog.project.git_dir).unwrap_or(catalog.project.git_dir);
    let exp_git = chasm_core::os::canonicalize(expected_git_dir)
        .unwrap_or_else(|_| expected_git_dir.to_path_buf());
    if cat_git != exp_git {
        return Err(TransferError::Failed {
            message: format!(
                "reserved return worktree {} belongs to another repository",
                wt_path.display()
            ),
        });
    }
    let actual_branch = no_hooks_maybe(
        tools,
        wt_path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )?;
    if actual_branch.as_deref() != Some(branch) {
        return Err(TransferError::Failed {
            message: format!(
                "reserved return worktree {} is on {:?}, expected {branch:?}",
                wt_path.display(),
                actual_branch
            ),
        });
    }
    if is_wip {
        let (work_tree, parents, wip_trailer) = inspect_commit(tools, wt_path, immutable_tip)?;
        if parents.len() != 1 || wip_trailer.is_none() {
            return Err(TransferError::InvalidBundle {
                message: "dirty return tip must be a single-parent WIP commit".into(),
            });
        }
        let result_head = parents[0].clone();
        let actual_head = no_hooks_maybe(
            tools,
            wt_path,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
        )?;
        if actual_head.as_deref() != Some(result_head.as_str()) {
            return Err(TransferError::Failed {
                message: format!(
                    "reserved return worktree {} HEAD {:?} does not match expected {result_head}",
                    wt_path.display(),
                    actual_head
                ),
            });
        }
        let status = no_hooks_text(tools, wt_path, &["status", "--porcelain=v1", "-uall"])?;
        if status.trim().is_empty() {
            // Crashed right after `git worktree add` before materializing edits:
            // finish applying the WIP tree cleanly as uncommitted changes.
            no_hooks_bytes(tools, wt_path, &["read-tree", "--reset", "-u", &work_tree])?;
            no_hooks_bytes(tools, wt_path, &["read-tree", "--reset", &result_head])?;
            let _ = no_hooks_bytes(tools, wt_path, &["update-index", "-q", "--refresh"]);
            return Ok(result_head);
        }
        // Check whether the working tree already matches `work_tree` using a
        // private index (never touches the user's index).
        let idx_dir = tempfile::tempdir().map_err(|e| TransferError::Failed {
            message: format!("cannot create temp index dir: {e}"),
        })?;
        let idx_path = idx_dir.path().join("index");
        let mut add_cmd = git_no_hooks(tools, wt_path);
        add_cmd.env("GIT_INDEX_FILE", &idx_path);
        add_cmd.args(["add", "-A"]);
        let add_out =
            chasm_core::spawn::output(&mut add_cmd).map_err(|e| TransferError::Failed {
                message: format!("cannot inspect review worktree contents: {e}"),
            })?;
        if !add_out.status.success() {
            return Err(TransferError::Failed {
                message: format!(
                    "cannot inspect review worktree contents: {}",
                    String::from_utf8_lossy(&add_out.stderr).trim()
                ),
            });
        }
        let mut tree_cmd = git_no_hooks(tools, wt_path);
        tree_cmd.env("GIT_INDEX_FILE", &idx_path);
        tree_cmd.arg("write-tree");
        let tree_out =
            chasm_core::spawn::output(&mut tree_cmd).map_err(|e| TransferError::Failed {
                message: format!("cannot compute review worktree tree: {e}"),
            })?;
        if !tree_out.status.success() {
            return Err(TransferError::Failed {
                message: format!(
                    "cannot compute review worktree tree: {}",
                    String::from_utf8_lossy(&tree_out.stderr).trim()
                ),
            });
        }
        let actual_tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();
        if actual_tree != work_tree {
            return Err(TransferError::Failed {
                message: format!(
                    "reserved return worktree {} contents diverged from transported snapshot",
                    wt_path.display()
                ),
            });
        }
        // If crashed between the two `read-tree` calls, reset index back to
        // `result_head` so edits remain unstaged.
        let _ = no_hooks_bytes(tools, wt_path, &["read-tree", "--reset", &result_head]);
        let _ = no_hooks_bytes(tools, wt_path, &["update-index", "-q", "--refresh"]);
        Ok(result_head)
    } else {
        let actual_head = no_hooks_maybe(
            tools,
            wt_path,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
        )?;
        if actual_head.as_deref() != Some(immutable_tip) {
            return Err(TransferError::Failed {
                message: format!(
                    "reserved return worktree {} HEAD {:?} does not match expected {immutable_tip}",
                    wt_path.display(),
                    actual_head
                ),
            });
        }
        let status = no_hooks_text(tools, wt_path, &["status", "--porcelain=v1", "-uall"])?;
        if !status.trim().is_empty() {
            return Err(TransferError::Failed {
                message: format!(
                    "reserved return worktree {} is not clean",
                    wt_path.display()
                ),
            });
        }
        Ok(immutable_tip.to_owned())
    }
}

/// Filters `candidates` to commit OIDs that exist locally in `repo_dir`,
/// validating OID syntax and deduplicating while preserving input order.
pub fn common_commits(
    tools: &Tools,
    repo_dir: &Path,
    candidates: &[String],
) -> Result<Vec<String>, TransferError> {
    existing_commit_oids(tools, repo_dir, candidates, None)
}

/// Checks commit existence and type for `candidates` in a single
/// `git cat-file --batch-check` invocation, validating OID syntax and
/// deduplicating while preserving input order.
fn existing_commit_oids(
    tools: &Tools,
    repo_dir: &Path,
    candidates: &[String],
    exclude: Option<&str>,
) -> Result<Vec<String>, TransferError> {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    for raw in candidates {
        let oid = raw.trim();
        if !is_hex_oid(oid) {
            continue;
        }
        if exclude.is_some_and(|ex| oid.eq_ignore_ascii_case(ex)) {
            continue;
        }
        if seen.insert(oid.to_ascii_lowercase()) {
            ordered.push(oid.to_owned());
        }
    }
    if ordered.is_empty() {
        return Ok(Vec::new());
    }
    let mut cmd = git_no_hooks(tools, repo_dir);
    cmd.args(["cat-file", "--batch-check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = chasm_core::spawn::spawn(&mut cmd).map_err(|e| TransferError::Failed {
        message: format!("cannot run git cat-file --batch-check: {e}"),
    })?;
    let stdin_bytes: Vec<u8> = ordered
        .iter()
        .flat_map(|oid| oid.as_bytes().iter().copied().chain(std::iter::once(b'\n')))
        .collect();
    let mut stdin = child.stdin.take().expect("piped stdin");
    let (write_res, out) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(&stdin_bytes));
        let out = child.wait_with_output();
        (writer.join(), out)
    });
    let out = out.map_err(|e| TransferError::Failed {
        message: format!("cannot wait on git cat-file --batch-check: {e}"),
    })?;
    if !out.status.success() {
        return Err(TransferError::Failed {
            message: format!(
                "git cat-file --batch-check failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    if let Ok(Err(e)) = write_res
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(TransferError::Failed {
            message: format!("cannot write OIDs to git cat-file --batch-check: {e}"),
        });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut found = Vec::new();
    for (oid, line) in ordered.iter().zip(stdout.lines()) {
        let mut parts = line.split_whitespace();
        if let (Some(resolved), Some("commit")) = (parts.next(), parts.next())
            && resolved.eq_ignore_ascii_case(oid)
        {
            found.push(oid.clone());
        }
    }
    Ok(found)
}

/// Compares `departure_tip^{tree}` directly against `target_tip^{tree}`.
/// Returns [`SinceDepartureResult::Unavailable`] if either commit is missing
/// — never substitutes `main` or a merge-base.
pub fn since_departure(
    tools: &Tools,
    repo_dir: &Path,
    departure_tip: &str,
    target_tip: &str,
) -> Result<SinceDepartureResult, TransferError> {
    if !is_hex_oid(departure_tip) {
        return Ok(SinceDepartureResult::Unavailable {
            reason: format!("invalid departure tip {departure_tip:?}"),
        });
    }
    if !is_hex_oid(target_tip) {
        return Ok(SinceDepartureResult::Unavailable {
            reason: format!("invalid target tip {target_tip:?}"),
        });
    }
    let dep_tree = match no_hooks_maybe(
        tools,
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{departure_tip}^{{tree}}"),
        ],
    )? {
        Some(t) => t,
        None => {
            return Ok(SinceDepartureResult::Unavailable {
                reason: format!(
                    "departure baseline commit {departure_tip} is not available in this repository"
                ),
            });
        }
    };
    let tgt_tree = match no_hooks_maybe(
        tools,
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{target_tip}^{{tree}}"),
        ],
    )? {
        Some(t) => t,
        None => {
            return Ok(SinceDepartureResult::Unavailable {
                reason: format!("target commit {target_tip} is not available in this repository"),
            });
        }
    };
    let files = diff(tools, repo_dir, &dep_tree, &tgt_tree, IndexPolicy::Transfer)?;
    Ok(SinceDepartureResult::Available {
        departure_tip: departure_tip.to_owned(),
        target_tip: target_tip.to_owned(),
        files,
    })
}

/// Rechecks branch name, `HEAD` commit, and tracked/index cleanliness after
/// trusted worktree setup runs. Returns the list of modified tracked/staged
/// paths if setup altered the checkout.
pub fn check_post_setup_clean(
    tools: &Tools,
    worktree_path: &Path,
    expected_branch: &str,
    expected_tip: &str,
) -> Result<Vec<String>, TransferError> {
    let branch = no_hooks_maybe(
        tools,
        worktree_path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )?;
    if branch.as_deref() != Some(expected_branch) {
        return Err(TransferError::Failed {
            message: format!(
                "setup changed branch to {:?} (expected {expected_branch:?})",
                branch
            ),
        });
    }
    let head = resolve_head(tools, worktree_path)?;
    if head != expected_tip {
        return Err(TransferError::HeadChanged {
            expected: expected_tip.to_owned(),
            actual: head,
        });
    }
    // Union staged-vs-HEAD and working-vs-index so a staged edit reverted on
    // disk cannot cancel out and appear clean.
    let mut modified: BTreeSet<String> = list_nul(
        tools,
        worktree_path,
        &["diff", "--cached", "--name-only", "-z", "HEAD"],
    )?
    .into_iter()
    .collect();
    for path in list_nul(tools, worktree_path, &["diff", "--name-only", "-z"])? {
        modified.insert(path);
    }
    Ok(modified.into_iter().collect())
}

/// Parses a Git bundle header (version 2 or 3) to extract its prerequisites
/// and advertised refs without trusting any arbitrary ref name or oversized header.
struct BundleHeader {
    prerequisites: Vec<String>,
    refs: Vec<(String, String)>,
}

fn parse_bundle_header(bundle_path: &Path) -> Result<BundleHeader, TransferError> {
    let mut file = File::open(bundle_path).map_err(|e| TransferError::Failed {
        message: format!("cannot open bundle {}: {e}", bundle_path.display()),
    })?;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while (buf.len() as u64) < MAX_BUNDLE_HEADER_BYTES {
        let n = file.read(&mut byte).map_err(|e| TransferError::Failed {
            message: format!("cannot read bundle header: {e}"),
        })?;
        if n == 0 {
            break;
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\n\n") {
            break;
        }
    }
    if (buf.len() as u64) >= MAX_BUNDLE_HEADER_BYTES {
        return Err(TransferError::InvalidBundle {
            message: "bundle header exceeds maximum size".into(),
        });
    }
    let text = std::str::from_utf8(&buf).map_err(|_| TransferError::InvalidBundle {
        message: "bundle header is not valid UTF-8".into(),
    })?;
    let mut lines = text.lines();
    let magic = lines.next().unwrap_or_default();
    if magic != "# v2 git bundle" && magic != "# v3 git bundle" {
        return Err(TransferError::InvalidBundle {
            message: format!("unsupported bundle header {magic:?}"),
        });
    }
    let mut prerequisites = Vec::new();
    let mut refs = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if line.starts_with('@') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('-') {
            let oid = rest.split_whitespace().next().unwrap_or_default();
            if !is_hex_oid(oid) {
                return Err(TransferError::InvalidBundle {
                    message: format!("invalid prerequisite OID {oid:?}"),
                });
            }
            prerequisites.push(oid.to_owned());
        } else if let Some((oid, ref_name)) = line.split_once(' ') {
            if !is_hex_oid(oid) || ref_name.is_empty() {
                return Err(TransferError::InvalidBundle {
                    message: format!("invalid bundle ref line {line:?}"),
                });
            }
            refs.push((oid.to_owned(), ref_name.to_owned()));
        } else {
            return Err(TransferError::InvalidBundle {
                message: format!("malformed bundle header line {line:?}"),
            });
        }
    }
    Ok(BundleHeader {
        prerequisites,
        refs,
    })
}

fn resolve_worktree_top(tools: &Tools, dir: &Path) -> Result<PathBuf, TransferError> {
    let inside = no_hooks_maybe(tools, dir, &["rev-parse", "--is-inside-work-tree"]);
    match inside {
        Ok(Some(v)) if v == "true" => {}
        _ => return Err(TransferError::NotGit),
    }
    let top = no_hooks_text(tools, dir, &["rev-parse", "--show-toplevel"])?;
    Ok(chasm_core::os::canonicalize(&top).unwrap_or_else(|_| PathBuf::from(top)))
}

fn resolve_head(tools: &Tools, top: &Path) -> Result<String, TransferError> {
    no_hooks_maybe(
        tools,
        top,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    )?
    .ok_or(TransferError::UnbornHead)
}

fn preflight_and_capture(
    tools: &Tools,
    top: &Path,
    mode: TransferMode,
) -> Result<(String, String), TransferError> {
    let conflicts = conflicted(tools, top, None, IndexPolicy::Transfer)?;
    if !conflicts.is_empty() {
        return Err(TransferError::Conflicted { paths: conflicts });
    }
    check_sparse_checkout(tools, top)?;
    check_submodules_and_nested_repos(tools, top)?;
    if mode == TransferMode::CommittedOnly {
        let head_tree = no_hooks_text(tools, top, &["rev-parse", "HEAD^{tree}"])?;
        let gitlinks = tree_gitlinks(tools, top, &head_tree)?;
        if !gitlinks.is_empty() {
            return Err(TransferError::UnsupportedSubmodule { paths: gitlinks });
        }
        check_lfs_content(tools, top, &head_tree)?;
        return Ok((head_tree.clone(), head_tree));
    }
    let scratch = Scratch::new_by(tools, top, None, IndexPolicy::Transfer)?;
    let (index_tree, work_tree) = scratch.trees_by(tools, None)?;
    // Inspect captured tree for gitlinks (mode 160000) as a second line of defense.
    let gitlinks = tree_gitlinks(tools, top, &work_tree)?;
    if !gitlinks.is_empty() {
        return Err(TransferError::UnsupportedSubmodule { paths: gitlinks });
    }
    check_lfs_content(tools, top, &work_tree)?;
    Ok((index_tree, work_tree))
}

fn check_sparse_checkout(tools: &Tools, top: &Path) -> Result<(), TransferError> {
    let enabled = no_hooks_maybe(tools, top, &["config", "--bool", "core.sparseCheckout"])
        .ok()
        .flatten();
    if enabled.as_deref() == Some("true") {
        return Err(TransferError::UnsupportedSparseCheckout);
    }
    // Reject both skip-worktree ('S'/'s') and assume-unchanged (lowercase tag)
    // entries because a private index copy preserves them and `git add -A` can
    // retain stale staged-only blobs instead of refreshing from disk.
    let out = no_hooks_bytes(tools, top, &["ls-files", "-v", "-z"])?;
    for entry in String::from_utf8_lossy(&out).split('\0') {
        if let Some(tag) = entry.as_bytes().first()
            && (*tag == b'S' || tag.is_ascii_lowercase())
        {
            return Err(TransferError::UnsupportedSparseCheckout);
        }
    }
    Ok(())
}

fn check_submodules_and_nested_repos(tools: &Tools, top: &Path) -> Result<(), TransferError> {
    let gitmodules = top.join(".gitmodules");
    if gitmodules.exists() {
        let mut paths = Vec::new();
        if let Ok(text) = fs::read_to_string(&gitmodules) {
            for line in text.lines() {
                if let Some(val) = line
                    .trim()
                    .strip_prefix("path")
                    .and_then(|s| s.trim_start().strip_prefix('='))
                {
                    let p = val.trim();
                    if !p.is_empty() {
                        paths.push(p.to_owned());
                    }
                }
            }
        }
        if paths.is_empty() {
            paths.push(".gitmodules".into());
        }
        return Err(TransferError::UnsupportedSubmodule { paths });
    }
    // Check staged gitlinks (mode 160000).
    let staged = no_hooks_bytes(tools, top, &["ls-files", "--stage", "-z"])?;
    let mut submodules = Vec::new();
    for entry in String::from_utf8_lossy(&staged).split('\0') {
        if entry.starts_with("160000 ")
            && let Some((_, path)) = entry.split_once('\t')
        {
            submodules.push(path.to_owned());
        }
    }
    if !submodules.is_empty() {
        return Err(TransferError::UnsupportedSubmodule { paths: submodules });
    }
    // Walk untracked files/dirs for nested `.git` entries.
    let untracked = list_nul(
        tools,
        top,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    let mut nested = Vec::new();
    for rel in untracked {
        let full = top.join(&rel);
        if full.is_dir() && full.join(".git").exists() {
            nested.push(rel.trim_end_matches('/').to_owned());
        }
    }
    // Also check nested directories under non-ignored paths for embedded `.git`.
    if nested.is_empty() {
        let all_others = list_nul(
            tools,
            top,
            &["ls-files", "-z", "--others", "--exclude-standard"],
        )?;
        let mut seen = BTreeSet::new();
        for rel in all_others {
            let p = Path::new(&rel);
            for anc in p.ancestors() {
                if anc == Path::new("") {
                    break;
                }
                let anc_str = anc.to_string_lossy().into_owned();
                if seen.insert(anc_str.clone()) && top.join(anc).join(".git").exists() {
                    nested.push(anc_str);
                }
            }
        }
    }
    if !nested.is_empty() {
        nested.sort();
        nested.dedup();
        return Err(TransferError::NestedRepo { paths: nested });
    }
    Ok(())
}

fn tree_gitlinks(tools: &Tools, top: &Path, tree: &str) -> Result<Vec<String>, TransferError> {
    let out = no_hooks_bytes(tools, top, &["ls-tree", "-r", "-z", tree])?;
    let mut paths = Vec::new();
    for entry in String::from_utf8_lossy(&out).split('\0') {
        if entry.starts_with("160000 ")
            && let Some((_, path)) = entry.split_once('\t')
        {
            paths.push(path.to_owned());
        }
    }
    Ok(paths)
}

fn check_lfs_content(tools: &Tools, top: &Path, work_tree: &str) -> Result<(), TransferError> {
    let paths = list_nul(
        tools,
        top,
        &["ls-tree", "-r", "-z", "--name-only", work_tree],
    )?;
    if paths.is_empty() {
        return Ok(());
    }
    let mut cmd = git_no_hooks(tools, top);
    cmd.args(["check-attr", "-z", "--stdin", "filter"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = chasm_core::spawn::spawn(&mut cmd).map_err(|e| TransferError::Failed {
        message: format!("cannot run git check-attr: {e}"),
    })?;
    // Write stdin on a scoped thread while wait_with_output() drains stdout/stderr
    // so large repositories cannot deadlock on full pipe buffers.
    let stdin_bytes: Vec<u8> = paths
        .iter()
        .flat_map(|p| p.as_bytes().iter().copied().chain(std::iter::once(0)))
        .collect();
    let mut stdin = child.stdin.take().expect("piped stdin");
    let (write_res, out) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(&stdin_bytes));
        let out = child.wait_with_output();
        (writer.join(), out)
    });
    let out = out.map_err(|e| TransferError::Failed {
        message: format!("cannot wait on git check-attr: {e}"),
    })?;
    if !out.status.success() {
        return Err(TransferError::Failed {
            message: format!(
                "git check-attr failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    if let Ok(Err(e)) = write_res
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(TransferError::Failed {
            message: format!("cannot write paths to git check-attr: {e}"),
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let fields: Vec<&str> = text.split('\0').collect();
    let git_dir_raw = no_hooks_text(
        tools,
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let lfs_root = Path::new(&git_dir_raw).join("lfs").join("objects");
    let mut missing = Vec::new();
    for chunk in fields.chunks(3) {
        if chunk.len() == 3 && chunk[1] == "filter" && chunk[2] == "lfs" {
            let rel = chunk[0];
            let disk = top.join(rel);
            let Ok(meta) = fs::metadata(&disk) else {
                continue;
            };
            if meta.len() > 1024 {
                continue;
            }
            let Ok(content) = fs::read_to_string(&disk) else {
                continue;
            };
            if let Some(oid) = parse_lfs_pointer_oid(&content) {
                if oid.len() >= 4 {
                    let obj = lfs_root.join(&oid[..2]).join(&oid[2..4]).join(&oid);
                    if !obj.is_file() {
                        missing.push(rel.to_owned());
                    }
                } else {
                    missing.push(rel.to_owned());
                }
            }
        }
    }
    if !missing.is_empty() {
        return Err(TransferError::MissingLfsContent { paths: missing });
    }
    Ok(())
}

fn parse_lfs_pointer_oid(content: &str) -> Option<String> {
    if !content.starts_with("version https://git-lfs.github.com/spec/v1") {
        return None;
    }
    for line in content.lines() {
        if let Some(oid) = line.strip_prefix("oid sha256:") {
            let oid = oid.trim();
            if oid.len() == 64 && oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(oid.to_ascii_lowercase());
            }
        }
    }
    None
}

fn tree_blob_sizes(
    tools: &Tools,
    top: &Path,
    tree: &str,
    paths: &[String],
) -> Result<std::collections::HashMap<String, u64>, TransferError> {
    let mut map = std::collections::HashMap::new();
    if paths.is_empty() {
        return Ok(map);
    }
    let wanted: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    // `ls-tree -r -l -z` avoids stdin piping altogether (no pipe deadlock) and
    // preserves filenames containing newlines safely.
    let out = no_hooks_bytes(tools, top, &["ls-tree", "-r", "-l", "-z", tree])?;
    for entry in String::from_utf8_lossy(&out).split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        if !wanted.contains(path) {
            continue;
        }
        let mut fields = meta.split_whitespace();
        let _mode = fields.next();
        let kind = fields.next();
        let _oid = fields.next();
        let size = fields.next();
        if kind == Some("blob")
            && let Some(sz) = size.and_then(|s| s.parse::<u64>().ok())
        {
            map.insert(path.to_owned(), sz);
        }
    }
    Ok(map)
}

fn inspect_commit(
    tools: &Tools,
    dir: &Path,
    oid: &str,
) -> Result<(String, Vec<String>, Option<String>), TransferError> {
    let obj_type = no_hooks_text(tools, dir, &["cat-file", "-t", oid])?;
    if obj_type != "commit" {
        return Err(TransferError::InvalidBundle {
            message: format!("expected commit object for {oid}, got {obj_type}"),
        });
    }
    let raw = no_hooks_text(tools, dir, &["show", "-s", "--format=%T%x00%P%x00%B", oid])?;
    let mut parts = raw.splitn(3, '\0');
    let tree = parts.next().unwrap_or_default().trim().to_owned();
    let parents: Vec<String> = parts
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let body = parts.next().unwrap_or_default();
    if body
        .lines()
        .any(|l| l.starts_with("Chasm-Index-Tree:") || l.starts_with("Chasm-Transfer-Index-Tree:"))
    {
        return Err(TransferError::InvalidBundle {
            message: "transfer commit unexpectedly contains local index-tree trailer".into(),
        });
    }
    let trailer = no_hooks_text(
        tools,
        dir,
        &[
            "show",
            "-s",
            "--format=%(trailers:key=Chasm-Transfer-WIP,valueonly)",
            oid,
        ],
    )?;
    let trailer = (!trailer.is_empty()).then_some(trailer);
    Ok((tree, parents, trailer))
}

fn list_nul(tools: &Tools, dir: &Path, args: &[&str]) -> Result<Vec<String>, TransferError> {
    let out = no_hooks_bytes(tools, dir, args)?;
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect())
}

fn is_sensitive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    file_name == ".env"
        || file_name.starts_with(".env.")
        || file_name.ends_with(".pem")
        || file_name.ends_with(".key")
        || file_name.ends_with(".p12")
        || file_name.ends_with(".pfx")
        || file_name.starts_with("id_rsa")
        || file_name.starts_with("id_ed25519")
        || file_name.contains("secret")
        || file_name.contains("credential")
}

fn is_hex_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
}

#[cfg(test)]
mod tests;
