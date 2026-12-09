//! A project's worktrees with their base and state, for listing.

use chasm_catalog::{Project, Tools, Worktree};
use serde::Serialize;

use crate::{create, git, inspect, land};

/// One worktree as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub path: String,
    /// The directory name, which addresses it.
    pub handle: String,
    /// None on a detached HEAD.
    pub branch: Option<String>,
    pub main: bool,
    /// The branch it merges into: its recorded base, else the main branch;
    /// the main worktree has none.
    pub base: Option<String>,
    /// Tracked files changed or in conflict, and untracked files; none if
    /// the directory couldn't be read.
    pub changed: Option<usize>,
    pub untracked: Option<usize>,
    /// Commits it has that its base lacks, and the base has that it lacks.
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}

/// The project's worktrees, main first. What can't be read of one is left
/// out of its entry.
pub fn list(tools: &Tools, project: &Project, worktrees: &[Worktree]) -> Vec<Entry> {
    let root = &project.root;
    worktrees
        .iter()
        .map(|w| {
            let main = &w.path == root;
            let branch = w.branch_name().map(str::to_owned);
            let readable = !w.bare && w.prunable.is_none();
            let base = match (&branch, main) {
                (Some(branch), false) => {
                    create::config(tools, project, if readable { &w.path } else { root })
                        .and_then(|config| {
                            land::target_branch(tools, project, &config, branch, None)
                        })
                        .ok()
                }
                _ => None,
            };
            let state = readable
                .then(|| {
                    inspect::light(
                        tools,
                        &w.path,
                        branch.as_deref(),
                        w.locked.as_deref(),
                        false,
                    )
                    .ok()
                })
                .flatten();
            let (ahead, behind) = match (&base, &branch, readable) {
                (Some(base), Some(branch), true) => counts(tools, root, base, branch),
                _ => (None, None),
            };
            Entry {
                path: w.path.display().to_string(),
                handle: w
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                branch,
                main,
                base,
                changed: state.as_ref().map(|s| s.changed.len() + s.conflicted.len()),
                untracked: state.as_ref().map(|s| s.untracked.len()),
                ahead,
                behind,
            }
        })
        .collect()
}

/// Commits `branch` has beyond `base`, and `base` beyond `branch`.
fn counts(
    tools: &Tools,
    root: &std::path::Path,
    base: &str,
    branch: &str,
) -> (Option<u64>, Option<u64>) {
    let range = format!("refs/heads/{base}...refs/heads/{branch}");
    let Ok(Some(out)) = git::maybe(
        tools,
        root,
        ["rev-list", "--left-right", "--count", range.as_str()],
    ) else {
        return (None, None);
    };
    let mut n = out.split_whitespace().map(|n| n.parse::<u64>().ok());
    let behind = n.next().flatten();
    let ahead = n.next().flatten();
    (ahead, behind)
}
