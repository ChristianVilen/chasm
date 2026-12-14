//! A worktree's branch against its base, and the commits only it has:
//! what tells whether the worktree is done with.

use std::path::Path;

use chasm_catalog::{Project, Tools, Worktree};
use serde::Serialize;

use crate::{git, inspect, land, list};

/// Reflog entries read to tell whether a branch ever moved.
const REFLOG_READ: &str = "50";

/// A worktree's branch as its log reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Log {
    /// As [`list::Entry::base`].
    pub base: Option<String>,
    /// As [`list::Entry::ahead`] and [`list::Entry::behind`].
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    /// The branch has pointed at more than one commit since it was made:
    /// with nothing beyond its base, its commits landed there, rather than
    /// it never having had any.
    pub moved: bool,
    /// Tracked files changed or in conflict, and untracked files; none if
    /// the directory couldn't be read.
    pub changed: Option<usize>,
    pub untracked: Option<usize>,
    /// The commits HEAD has beyond the base, newest first, at most the
    /// limit asked for; HEAD's own when there is no base.
    pub commits: Vec<Commit>,
    /// HEAD's commit; none without one.
    pub head: Option<Commit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Commit {
    pub oid: String,
    pub subject: String,
    pub committed_ms: i64,
}

/// The log of `worktree`, a worktree of `project`, listing at most
/// `limit` of its own commits. What can't be read is left out.
pub fn log(tools: &Tools, project: &Project, worktree: &Worktree, limit: usize) -> Log {
    let path = &worktree.path;
    let branch = worktree.branch_name();
    let readable = !worktree.bare && worktree.prunable.is_none();
    let base = land::base(tools, project, worktree);
    let (ahead, behind) = match (&base, branch, readable) {
        (Some(base), Some(branch), true) => list::counts(tools, &project.root, base, branch),
        _ => (None, None),
    };
    let state = readable
        .then(|| inspect::light(tools, path, branch, worktree.locked.as_deref(), false).ok())
        .flatten();
    let head = readable.then(|| commits(tools, path, "HEAD", 1)).flatten();
    let head = head.and_then(|mut c| (!c.is_empty()).then(|| c.swap_remove(0)));
    let own = match (&base, readable, &head) {
        (Some(base), true, Some(_)) => {
            commits(tools, path, &format!("refs/heads/{base}..HEAD"), limit).unwrap_or_default()
        }
        _ => Vec::new(),
    };
    Log {
        moved: branch.is_some_and(|b| moved(tools, &project.root, b)),
        base,
        ahead,
        behind,
        changed: state.as_ref().map(|s| s.changed.len() + s.conflicted.len()),
        untracked: state.as_ref().map(|s| s.untracked.len()),
        commits: own,
        head,
    }
}

/// Up to `limit` commits of `range`, newest first; none if git couldn't
/// read them.
fn commits(tools: &Tools, dir: &Path, range: &str, limit: usize) -> Option<Vec<Commit>> {
    let limit = format!("-n{limit}");
    let out = git::maybe(
        tools,
        dir,
        [
            "log",
            "--no-color",
            "--format=%H%x00%ct%x00%s",
            &limit,
            range,
            "--",
        ],
    )
    .ok()??;
    Some(
        out.lines()
            .filter_map(|line| {
                let mut fields = line.splitn(3, '\0');
                let oid = fields.next()?.to_owned();
                let committed: i64 = fields.next()?.parse().ok()?;
                Some(Commit {
                    oid,
                    committed_ms: committed * 1000,
                    subject: fields.next().unwrap_or_default().to_owned(),
                })
            })
            .collect(),
    )
}

/// Whether `branch`'s reflog names more than one commit.
fn moved(tools: &Tools, root: &Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{branch}");
    let Ok(Some(out)) = git::maybe(
        tools,
        root,
        [
            "reflog",
            "show",
            "--format=%H",
            "-n",
            REFLOG_READ,
            reference.as_str(),
            "--",
        ],
    ) else {
        return false;
    };
    let mut oids = out.lines();
    let first = oids.next();
    oids.any(|oid| Some(oid) != first)
}
