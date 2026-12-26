//! Where the files of a worktree copied from another machine came from, for
//! the changes since they left.

use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_protocol::{ChangeScope, ProjectKind, Row};
use gpui::App;

use crate::hosts::HostRegistry;
use crate::transfer::TransferOrigin;

/// Where the worktree's files came from, and how far the branch they left
/// has moved on.
#[derive(Clone, Debug, Default)]
pub(super) struct Departure {
    origin: Option<TransferOrigin>,
    /// Counts reads of `local_divergence`, so an older one is dropped.
    epoch: u64,
    local_divergence: Option<String>,
}

impl Departure {
    pub(super) fn origin(&self) -> Option<&TransferOrigin> {
        self.origin.as_ref()
    }

    /// The changes since the files left, if what they were then is known:
    /// nothing, such as `main`, stands in for it.
    pub(super) fn scope(&self) -> Option<ChangeScope> {
        let commit = self.origin.as_ref()?.departure_tip.clone()?;
        Some(ChangeScope::From { commit })
    }

    pub(super) fn local_divergence(&self) -> Option<&str> {
        self.local_divergence.as_deref()
    }

    /// The worktree shown is another, whose files came from `origin`.
    pub(super) fn set_origin(&mut self, origin: Option<TransferOrigin>) {
        self.origin = origin;
        self.epoch += 1;
        self.local_divergence = None;
    }

    /// Begins a read of the divergence, whose answer is to have the epoch
    /// returned.
    pub(super) fn begin(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    pub(super) fn set_local_divergence(&mut self, message: Option<String>) {
        self.local_divergence = message;
    }

    /// Takes the divergence read in `epoch` unless it is an older one's.
    /// Returns whether it was taken.
    pub(super) fn apply_local_divergence(&mut self, epoch: u64, message: String) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.local_divergence = Some(message);
        true
    }
}

/// Resolves the local repository root recorded in `origin.local_project` from
/// the local host's index (never a remote host).
pub(super) fn local_repo_root_for_origin(origin: &TransferOrigin, cx: &App) -> Option<PathBuf> {
    let local_project = origin.local_project.as_ref()?;
    let reg = HostRegistry::try_global(cx)?;
    let local_index = reg.read(cx).local().hub().read(cx).index()?;
    local_index.values().find_map(|r| match r {
        Row::Project(p) if p.id == *local_project && p.kind == ProjectKind::Git => {
            Some(PathBuf::from(&p.root))
        }
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BranchDivergence {
    InvalidCommitId,
    MissingDepartureCommit,
    MissingBranch(String),
    UnresolvedRef,
    GitCheckFailed,
    UnexpectedOutput,
    InSync,
    Diverged {
        current_oid: String,
        ahead: u64,
        behind: u64,
    },
}

fn query_local_branch_divergence(
    repo_root: &Path,
    branch: Option<&str>,
    departure_head: &str,
) -> BranchDivergence {
    let is_hex = (departure_head.len() == 40 || departure_head.len() == 64)
        && departure_head.bytes().all(|b| b.is_ascii_hexdigit());
    if !is_hex {
        return BranchDivergence::InvalidCommitId;
    }
    let git_out = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo_root)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    if git_out(&["cat-file", "-e", &format!("{departure_head}^{{commit}}")]).is_none() {
        return BranchDivergence::MissingDepartureCommit;
    }
    let target_oid = match branch.filter(|b| !b.is_empty() && !b.starts_with('-')) {
        Some(b) => {
            let r = format!("refs/heads/{b}");
            match git_out(&["rev-parse", "--verify", "--quiet", &r]) {
                Some(oid) => oid,
                None => return BranchDivergence::MissingBranch(b.to_owned()),
            }
        }
        None => match git_out(&["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Some(oid) => oid,
            None => return BranchDivergence::UnresolvedRef,
        },
    };
    let range = format!("{departure_head}...{target_oid}");
    let Some(counts) = git_out(&["rev-list", "--left-right", "--count", &range]) else {
        return BranchDivergence::GitCheckFailed;
    };
    let mut parts = counts.split_whitespace();
    let (Some(behind), Some(ahead)) = (
        parts.next().and_then(|s| s.parse::<u64>().ok()),
        parts.next().and_then(|s| s.parse::<u64>().ok()),
    ) else {
        return BranchDivergence::UnexpectedOutput;
    };
    if behind == 0 && ahead == 0 {
        BranchDivergence::InSync
    } else {
        BranchDivergence::Diverged {
            current_oid: target_oid,
            ahead,
            behind,
        }
    }
}

fn format_branch_divergence(label: &str, departure_head: &str, result: BranchDivergence) -> String {
    let short: String = departure_head.chars().take(8).collect();
    match result {
        BranchDivergence::InvalidCommitId => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: invalid commit id)."
        ),
        BranchDivergence::MissingDepartureCommit => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: departure commit not found locally)."
        ),
        BranchDivergence::MissingBranch(b) => format!(
            "Departed from {b} at {short} (local branch divergence unavailable: local branch {b} no longer exists)."
        ),
        BranchDivergence::UnresolvedRef => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: could not resolve {label})."
        ),
        BranchDivergence::GitCheckFailed => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: git check failed)."
        ),
        BranchDivergence::UnexpectedOutput => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: unexpected git output)."
        ),
        BranchDivergence::InSync => {
            format!("Local {label} is still at {short} (no divergence since departure).")
        }
        BranchDivergence::Diverged {
            current_oid,
            ahead,
            behind,
        } => {
            let cur_short: String = current_oid.chars().take(8).collect();
            let commit_word = if ahead == 1 { "commit" } else { "commits" };
            let at_suffix = if cur_short.is_empty() {
                String::new()
            } else {
                format!(" ({cur_short})")
            };
            format!(
                "Local {label}{at_suffix} is {ahead} {commit_word} ahead and {behind} behind departure {short}."
            )
        }
    }
}

/// Computes actual ahead/behind divergence between `departure_head` and the
/// local repository's current branch (or `HEAD` when no branch is recorded).
pub(super) fn local_branch_divergence(
    repo_root: &Path,
    branch: Option<&str>,
    departure_head: &str,
) -> String {
    let label = branch.unwrap_or("HEAD");
    let result = query_local_branch_divergence(repo_root, branch, departure_head);
    format_branch_divergence(label, departure_head, result)
}
