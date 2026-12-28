//! A project's worktrees with their base and state, for listing.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use chasm_catalog::github::FORK_REMOTE;
use chasm_catalog::{Project, Target, Tools, Worktree, upstream};
use serde::Serialize;

use crate::{git, inspect, land};

/// The names of the project's local branches, sorted: what a new worktree
/// can start from.
pub fn branches(tools: &Tools, project: &Project) -> Result<Vec<String>, String> {
    git::local_branches(tools, &project.root).map_err(|e| e.to_string())
}

/// A revision by its short name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// `<branch>`, `<remote>/<branch>` or `<tag>`.
    pub name: String,
    pub kind: RevisionKind,
    /// The first line of its commit's message, or of an annotated tag's.
    pub subject: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionKind {
    Branch,
    Remote,
    Tag,
}

/// What a branch can start from or be rebased onto by name: the local
/// branches, then every remote's as last fetched, then the tags, the
/// latest of each first.
pub fn revisions(tools: &Tools, project: &Project) -> Result<Vec<Revision>, String> {
    let format = "--format=%(refname)%00%(symref)%00%(contents:subject)";
    let args = ["for-each-ref", "--sort=-creatordate", format];
    let refs = git::text(
        tools,
        &project.root,
        args.into_iter()
            .chain(["refs/heads", "refs/remotes", "refs/tags"]),
    )?;
    let mut out: Vec<Revision> = (refs.lines())
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\0');
            let (full, symref) = (fields.next()?, fields.next()?);
            let subject = fields.next()?.to_owned();
            // `<remote>/HEAD` points at a branch rather than being one.
            if !symref.is_empty() {
                return None;
            }
            let (name, kind) = [
                ("refs/heads/", RevisionKind::Branch),
                ("refs/remotes/", RevisionKind::Remote),
                ("refs/tags/", RevisionKind::Tag),
            ]
            .into_iter()
            .find_map(|(prefix, kind)| Some((full.strip_prefix(prefix)?, kind)))?;
            let name = name.to_owned();
            Some(Revision {
                name,
                kind,
                subject,
            })
        })
        .filter(|r| !(r.kind == RevisionKind::Remote && r.name.starts_with(FORK_REMOTE)))
        .collect();
    out.sort_by_key(|r| r.kind as u8);
    Ok(out)
}

/// A branch a new worktree can check out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// `<branch>`, or `<remote>/<branch>` for a remote's.
    pub name: String,
    pub remote: Option<String>,
    /// Its latest commit's; empty and none if it isn't fetched yet.
    pub author: String,
    pub at_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkouts {
    pub branches: Vec<Checkout>,
    /// The remotes that were asked and didn't answer.
    pub unreachable: Vec<String>,
}

/// How long each remote has to say which branches it has.
const LIST_TIMEOUT: Duration = Duration::from_secs(15);
/// The most branches of remotes listed.
const REMOTE_BRANCHES: usize = 5_000;

/// The branches a new worktree can check out, those not fetched yet first,
/// then the latest commit's first: the local ones, and those of remotes
/// no local one has the name of. A remote's are as last fetched, unless
/// `ask` has it say which it has now. Nothing is fetched. The remotes
/// added for pull requests' forks don't count.
pub fn checkouts(tools: &Tools, project: &Project, ask: bool) -> Result<Checkouts, String> {
    let root = &project.root;
    let remotes = git::text(tools, root, ["remote"])?;
    let remotes: Vec<&str> = (remotes.lines())
        .filter(|r| !r.starts_with(FORK_REMOTE))
        .collect();
    let heads: Vec<Result<BTreeSet<String>, String>> = if ask {
        std::thread::scope(|scope| {
            let asked: Vec<_> = (remotes.iter())
                .map(|remote| scope.spawn(|| remote_heads(tools, root, remote)))
                .collect();
            (asked.into_iter())
                .map(|a| a.join().unwrap_or_else(|_| Err("asking it failed".into())))
                .collect()
        })
    } else {
        Vec::new()
    };
    let format = "--format=%(refname)%00%(symref)%00%(committerdate:unix)%00%(authorname)";
    let args = ["for-each-ref", "--sort=-committerdate", format];
    let refs = git::text(
        tools,
        root,
        args.into_iter().chain(["refs/heads", "refs/remotes"]),
    )?;
    let refs: Vec<[&str; 4]> = (refs.lines())
        .filter_map(|l| l.split('\0').collect::<Vec<_>>().try_into().ok())
        .collect();
    let local: BTreeSet<&str> = (refs.iter())
        .filter_map(|[name, ..]| name.strip_prefix("refs/heads/"))
        .collect();
    let mut fetched = Vec::new();
    let mut known = BTreeSet::new();
    let mut of_remotes = 0;
    for [full, symref, at, author] in refs {
        let (name, remote) = if let Some(name) = full.strip_prefix("refs/heads/") {
            (name, None)
        } else {
            let Some(name) = full.strip_prefix("refs/remotes/") else {
                continue;
            };
            let found = (remotes.iter().enumerate())
                .find_map(|(i, r)| Some((i, *r, name.strip_prefix(r)?.strip_prefix('/')?)));
            let Some((i, remote, branch)) = found else {
                continue;
            };
            // `<remote>/HEAD` points at a branch rather than being one.
            if !symref.is_empty() || local.contains(branch) {
                continue;
            }
            known.insert(name);
            // Deleted there since it was fetched.
            if matches!(heads.get(i), Some(Ok(now)) if !now.contains(branch)) {
                continue;
            }
            of_remotes += 1;
            if of_remotes > REMOTE_BRANCHES {
                continue;
            }
            (name, Some(remote.to_owned()))
        };
        fetched.push(Checkout {
            name: name.to_owned(),
            remote,
            author: author.to_owned(),
            at_ms: at.parse::<i64>().ok().map(|s| s * 1000),
        });
    }
    let mut out = Checkouts::default();
    for (remote, heads) in remotes.iter().zip(heads) {
        let Ok(heads) = heads else {
            out.unreachable.push((*remote).to_owned());
            continue;
        };
        for branch in heads.iter().filter(|b| !local.contains(b.as_str())) {
            let name = format!("{remote}/{branch}");
            if !known.contains(name.as_str()) && out.branches.len() < REMOTE_BRANCHES {
                out.branches.push(Checkout {
                    name,
                    remote: Some((*remote).to_owned()),
                    author: String::new(),
                    at_ms: None,
                });
            }
        }
    }
    out.branches.extend(fetched);
    Ok(out)
}

/// The names of the branches `remote` has now.
fn remote_heads(tools: &Tools, root: &Path, remote: &str) -> Result<BTreeSet<String>, String> {
    let deadline = Instant::now() + LIST_TIMEOUT;
    let listed = git::ls_remote(tools, root, remote, "refs/heads/*", deadline)?;
    Ok((listed.iter())
        .filter_map(|name| name.strip_prefix("refs/heads/"))
        .map(str::to_owned)
        .collect())
}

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
    /// or the short hash of the commit it started from, if that is neither
    /// a branch nor part of main. The main worktree has none.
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
            let base = land::base(tools, project, w);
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
                base: base.map(|b| b.name().to_owned()),
                changed: state.as_ref().map(|s| s.changed.len() + s.conflicted.len()),
                untracked: state.as_ref().map(|s| s.untracked.len()),
                ahead,
                behind,
            }
        })
        .collect()
}

/// Commits `branch` has beyond `base` and what else isn't its own, and
/// `base` beyond `branch`: none for a commit it started from, which gets no
/// more.
pub(crate) fn counts(
    tools: &Tools,
    root: &std::path::Path,
    base: &Target,
    branch: &str,
) -> (Option<u64>, Option<u64>) {
    let base = match base {
        Target::Branch(name) => name,
        Target::Commit { .. } => {
            let branch = format!("refs/heads/{branch}");
            let own = land::commits_not_in(tools, root, &branch, base.revisions());
            return (own, Some(0));
        }
    };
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
    let by = Instant::now() + Duration::from_secs(60);
    match upstream::not_own(tools, root, base, by) {
        Ok(theirs) if !theirs.is_empty() && ahead != Some(0) => {
            let (base, branch) = (format!("refs/heads/{base}"), format!("refs/heads/{branch}"));
            let mut args = vec!["rev-list", "--count", &branch, "--not", &base];
            args.extend(theirs.iter().map(String::as_str));
            let own = git::text(tools, root, args).ok();
            (own.and_then(|n| n.parse().ok()), behind)
        }
        _ => (ahead, behind),
    }
}
