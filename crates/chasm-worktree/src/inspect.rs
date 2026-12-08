//! What removing a worktree would lose, and a [`Token`] that binds a
//! removal to what was shown.
//!
//! The working files are hashed into git objects through a copy of the
//! worktree's index, so the worktree's own index never changes: the index
//! as a tree, then every file git doesn't ignore as a second tree. Those
//! trees are the token's evidence of the files, so any write to a file
//! git would keep, even one already dirty, changes the token, and the
//! snapshot is made of the same trees. Ignored files are listed, not kept.

use std::fs;
use std::path::{Path, PathBuf};

use chasm_catalog::{Project, Tools};
use serde::{Deserialize, Serialize};

use crate::git;
use crate::procs::{self, Process};

/// Commits listed by name; the rest are only counted.
const LISTED_COMMITS: usize = 20;

/// A worktree as removing it would find it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inspection {
    /// Canonical, as git lists it.
    pub path: PathBuf,
    pub handle: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    /// The project's main worktree, which can't be removed.
    pub main: bool,
    /// Why git has it locked, if it does.
    pub locked: Option<String>,
    /// Tracked paths with staged or unstaged changes.
    pub changed: Vec<String>,
    /// Untracked paths git doesn't ignore; a directory ends in `/`.
    pub untracked: Vec<String>,
    /// Ignored paths, which a snapshot doesn't keep; a directory ends in
    /// `/`.
    pub ignored: Vec<String>,
    /// Paths with merge conflicts, which a snapshot can't keep.
    pub conflicted: Vec<String>,
    /// Commits on HEAD that no remote-tracking branch, tag or other local
    /// branch has, newest first, at most [`LISTED_COMMITS`]: those only
    /// its branch keeps, or on a detached HEAD those no branch keeps.
    pub unpushed: Vec<Commit>,
    pub unpushed_count: u64,
    pub upstream: Upstream,
    /// Processes working inside it, other than chasmd and its children.
    pub processes: Vec<Process>,
    /// Whether every process could be read.
    pub processes_complete: bool,
    pub token: Token,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub oid: String,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Upstream {
    /// HEAD is detached.
    Detached,
    /// The branch tracks nothing.
    None,
    /// The branch tracks `name`, which is gone.
    Gone { name: String },
    Tracking {
        name: String,
        ahead: u64,
        behind: u64,
    },
}

/// The evidence an inspection showed. A removal goes ahead only if the
/// worktree still matches it ([`Token::changes`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    /// The index, as a tree.
    pub index_tree: String,
    /// Every file git doesn't ignore, as a tree.
    pub work_tree: String,
    pub ignored: Vec<String>,
    /// `(pid, start_us)` of each process working inside it.
    pub processes: Vec<(i32, u64)>,
    /// How many commits on HEAD no other branch, tag or remote has.
    #[serde(default)]
    pub unpushed_count: u64,
}

impl Token {
    /// The token as the text a client passes back.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("a token serializes")
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("not an inspection token: {e}"))
    }

    /// What changed in `now` since `self` was shown, in words; nothing if
    /// the removal may go ahead. Processes and ignored paths that went
    /// away are no change.
    pub fn changes(&self, now: &Token) -> Vec<String> {
        let mut changes = Vec::new();
        if self.path != now.path {
            changes.push("it is another worktree".into());
        }
        if self.branch != now.branch {
            changes.push("its branch changed".into());
        }
        if self.head != now.head {
            changes.push("HEAD moved".into());
        }
        if self.index_tree != now.index_tree {
            changes.push("the index changed".into());
        }
        if self.work_tree != now.work_tree {
            changes.push("files changed".into());
        }
        for path in &now.ignored {
            if !self.ignored.contains(path) {
                changes.push(format!("ignored {path} appeared"));
            }
        }
        if now.unpushed_count > self.unpushed_count {
            changes.push("a commit is no longer on another branch, a tag or a remote".into());
        }
        for process in &now.processes {
            if !self.processes.contains(process) {
                changes.push(format!("process {} started in it", process.0));
            }
        }
        changes
    }
}

/// Inspects `path`, a worktree of `project`.
pub fn inspect(tools: &Tools, project: &Project, path: &Path) -> Result<Inspection, String> {
    let path = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let worktrees = chasm_catalog::list_worktrees(tools, project).map_err(|e| e.to_string())?;
    let worktree = worktrees
        .iter()
        .find(|w| w.path == path)
        .ok_or_else(|| format!("{} isn't a worktree of {}", path.display(), project.name()))?;
    let branch = worktree.branch_name().map(str::to_owned);
    let head = git::maybe(tools, &path, ["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let mut status = status(tools, &path)?;
    status.ignored.retain(|p| !leaves_nothing(&path, p));
    let (index_tree, work_tree) = trees(tools, &path, &status.conflicted)?;
    let (unpushed, unpushed_count) = match &head {
        Some(_) => unpushed(tools, &path, branch.as_deref())?,
        None => (Vec::new(), 0),
    };
    let upstream = match &branch {
        Some(branch) => upstream(tools, &path, branch)?,
        None => Upstream::Detached,
    };
    let (processes, processes_complete) = procs::working_in(&path);
    let token = Token {
        path: path.clone(),
        head: head.clone(),
        branch: branch.clone(),
        index_tree,
        work_tree,
        ignored: status.ignored.clone(),
        processes: processes.iter().map(|p| (p.pid, p.start_us)).collect(),
        unpushed_count,
    };
    Ok(Inspection {
        handle: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        main: path == project.root,
        locked: worktree.locked.clone(),
        path,
        branch,
        head,
        changed: status.changed,
        untracked: status.untracked,
        ignored: status.ignored,
        conflicted: status.conflicted,
        unpushed,
        unpushed_count,
        upstream,
        processes,
        processes_complete,
        token,
    })
}

#[derive(Default)]
struct Status {
    changed: Vec<String>,
    untracked: Vec<String>,
    ignored: Vec<String>,
    conflicted: Vec<String>,
}

fn status(tools: &Tools, path: &Path) -> Result<Status, String> {
    let out = git::run(
        tools,
        path,
        [
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=normal",
            "--ignored=traditional",
        ],
    )?;
    let mut status = Status::default();
    let mut records = out.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let text = String::from_utf8_lossy(record);
        let field = |n: usize| {
            text.splitn(n + 1, ' ')
                .nth(n)
                .unwrap_or_default()
                .to_owned()
        };
        match record[0] {
            b'1' => status.changed.push(field(8)),
            b'2' => {
                status.changed.push(field(9));
                // The rename's original path follows as its own record.
                records.next();
            }
            b'u' => status.conflicted.push(field(10)),
            b'?' => status.untracked.push(field(1)),
            b'!' => status.ignored.push(field(1)),
            _ => {}
        }
    }
    Ok(status)
}

/// The index as a tree, and every file git doesn't ignore as a tree,
/// both through a copy of the index.
fn trees(tools: &Tools, path: &Path, conflicted: &[String]) -> Result<(String, String), String> {
    if !conflicted.is_empty() {
        return Err(format!(
            "{} has merge conflicts ({}); resolve them first",
            path.display(),
            conflicted.join(", ")
        ));
    }
    crate::checkpoint::Scratch::new(tools, path)?.trees(tools)
}

/// Whether the ignored `entry` of the worktree at `root` holds nothing
/// removing it loses: a symbolic link, whose target stays, or workmux's
/// own directory of agent prompts.
fn leaves_nothing(root: &Path, entry: &str) -> bool {
    let at = root.join(entry.trim_end_matches('/'));
    if fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
        return true;
    }
    entry == ".workmux/"
        && fs::read_dir(&at).is_ok_and(|mut files| {
            files.all(|f| {
                f.is_ok_and(|f| {
                    let name = f.file_name().to_string_lossy().into_owned();
                    f.file_type().is_ok_and(|t| t.is_file())
                        && name.starts_with("PROMPT-")
                        && name.ends_with(".md")
                })
            })
        })
}

/// The commits on HEAD that no remote or tag has, nor a local branch
/// but `branch`, HEAD's.
fn unpushed(
    tools: &Tools,
    path: &Path,
    branch: Option<&str>,
) -> Result<(Vec<Commit>, u64), String> {
    let mut not = vec![
        "--not".to_owned(),
        "--remotes".to_owned(),
        "--tags".to_owned(),
    ];
    if let Some(branch) = branch {
        // A pattern for --branches leaves out refs/heads/; a branch name
        // has no glob characters.
        not.push(format!("--exclude={branch}"));
    }
    not.push("--branches".to_owned());
    let mut count = vec![
        "rev-list".to_owned(),
        "--count".to_owned(),
        "HEAD".to_owned(),
    ];
    count.extend(not.iter().cloned());
    let count = git::text(tools, path, &count)?
        .parse()
        .map_err(|e| format!("bad commit count: {e}"))?;
    if count == 0 {
        return Ok((Vec::new(), 0));
    }
    let mut log = vec![
        "log".to_owned(),
        "-z".to_owned(),
        "--format=%H%x00%s".to_owned(),
        format!("--max-count={LISTED_COMMITS}"),
        "HEAD".to_owned(),
    ];
    log.extend(not);
    let log = git::run(tools, path, &log)?;
    let fields: Vec<String> = log
        .split(|&b| b == 0)
        .map(|f| String::from_utf8_lossy(f).trim().to_owned())
        .collect();
    let commits = fields
        .chunks(2)
        .filter(|c| c.len() == 2 && !c[0].is_empty())
        .map(|c| Commit {
            oid: c[0].clone(),
            subject: c[1].clone(),
        })
        .collect();
    Ok((commits, count))
}

fn upstream(tools: &Tools, path: &Path, branch: &str) -> Result<Upstream, String> {
    let line = git::text(
        tools,
        path,
        [
            "for-each-ref",
            "--format=%(upstream:short)%00%(upstream:track,nobracket)",
            &format!("refs/heads/{branch}"),
        ],
    )?;
    let (name, track) = line.split_once('\0').unwrap_or((&line, ""));
    if name.is_empty() {
        return Ok(Upstream::None);
    }
    if track == "gone" {
        return Ok(Upstream::Gone { name: name.into() });
    }
    let count = |word: &str| {
        track
            .split(", ")
            .find_map(|part| part.strip_prefix(word)?.trim().parse().ok())
            .unwrap_or(0)
    };
    Ok(Upstream::Tracking {
        name: name.into(),
        ahead: count("ahead "),
        behind: count("behind "),
    })
}

/// Whether every entry of `tree` is in one of `kept`, by path, mode and
/// object: what is in `tree` would be recovered from them.
pub(crate) fn covered(
    tools: &Tools,
    dir: &Path,
    tree: &str,
    kept: &[&str],
) -> Result<bool, String> {
    let entries = |tree: &str| -> Result<std::collections::HashSet<Vec<u8>>, String> {
        let out = git::run(tools, dir, ["ls-tree", "-r", "-z", "--full-tree", tree])?;
        Ok(out
            .split(|&b| b == 0)
            .filter(|e| !e.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    };
    let mut known = std::collections::HashSet::new();
    for k in kept {
        known.extend(entries(k)?);
    }
    Ok(entries(tree)?.is_subset(&known))
}
