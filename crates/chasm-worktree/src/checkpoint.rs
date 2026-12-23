//! Checkpoints of a worktree's files, kept as commits under
//! `refs/chasm/checkpoints/` in its repository, and putting the files back
//! to one.
//!
//! A checkpoint is shaped like a removal [`snapshot`](crate::snapshot): a
//! commit of every file git doesn't ignore, whose parents are HEAD, if
//! there is one, and a commit of the index. It is written through a copy
//! of the index, so HEAD, the branch and the worktree's own index never
//! change. Ignored files are neither kept nor touched by a restore.
//!
//! [`restore`] first keeps the current files in a checkpoint of their
//! own, then writes the checkpoint's files over the worktree through a
//! copy of the index holding the current ones, which rewrites and deletes
//! exactly the paths that differ, files created since included, and last
//! puts back the checkpoint's index alone. HEAD stays where it is.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use chasm_catalog::Tools;
use serde::{Deserialize, Serialize};

use crate::git;

pub const PREFIX: &str = "refs/chasm/checkpoints/";
const FORMAT: &str = "1";

/// A checkpoint as its ref names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// The full ref name.
    pub reference: String,
    pub oid: String,
    /// HEAD then; `None` on a branch with no commit yet.
    pub head: Option<String>,
    pub index_tree: String,
    pub work_tree: String,
}

/// Why a directory can't be checkpointed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unavailable {
    /// It isn't inside a git worktree.
    NotGit,
    /// The index has merge conflicts, which a tree can't hold.
    Conflicted { paths: Vec<String> },
    Failed {
        message: String,
        /// Git was cut short from outside ([`git::Error::cut_short`]).
        cut_short: bool,
    },
    /// Writing the files failed and putting them back did too: they are
    /// neither as they were nor as asked, and the copy kept holds them.
    Unfinished { message: String },
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NotGit => f.write_str("the directory isn't in a git repository"),
            Unavailable::Conflicted { paths } => {
                write!(f, "merge conflicts in {}", paths.join(", "))
            }
            Unavailable::Failed { message, .. } | Unavailable::Unfinished { message } => {
                f.write_str(message)
            }
        }
    }
}

impl Unavailable {
    /// Whether git was cut short from outside ([`git::Error::cut_short`]):
    /// run again, it may succeed.
    pub fn cut_short(&self) -> bool {
        matches!(
            self,
            Unavailable::Failed {
                cut_short: true,
                ..
            }
        )
    }
}

impl From<git::Error> for Unavailable {
    fn from(e: git::Error) -> Self {
        Unavailable::Failed {
            message: e.message,
            cut_short: e.cut_short,
        }
    }
}

/// The top of the worktree `dir` is in, or `None` outside one.
pub fn top(tools: &Tools, dir: &Path) -> Result<Option<PathBuf>, git::Error> {
    top_by(tools, dir, None)
}

/// [`top`], its git stopped at `deadline` if given.
pub fn top_by(
    tools: &Tools,
    dir: &Path,
    deadline: Option<Instant>,
) -> Result<Option<PathBuf>, git::Error> {
    // Outside a repository git exits 128; any other failure is an error.
    let ask = |args: &[&str]| git::text_in_repository_by(tools, dir, args, deadline);
    let inside = "--is-inside-work-tree";
    match ask(&["rev-parse", inside, "--show-toplevel"]) {
        Ok(Some(out)) => Ok(out.strip_prefix("true\n").map(PathBuf::from)),
        Ok(None) => Ok(None),
        // A bare one or a `.git` directory has no top to show, and says
        // false.
        Err(e) => match ask(&["rev-parse", inside])? {
            Some(yes) if yes == "true" => Err(e),
            _ => Ok(None),
        },
    }
}

/// Copies an index with its modification time. git trusts an entry whose
/// file's size and mtime match it only if the index was written after
/// that mtime; a copy written now would vouch for a file changed in the
/// same instant as the index, at the same size.
fn copy_keeping_mtime(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::copy(from, to)?;
    let modified = fs::metadata(from)?.modified()?;
    fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(modified)
}

/// A copy of a worktree's index, to write trees through without touching
/// the index itself.
pub(crate) struct Scratch {
    _dir: tempfile::TempDir,
    index: PathBuf,
    top: PathBuf,
}

impl Scratch {
    /// A copy of the index of the worktree at `top`.
    pub(crate) fn new(tools: &Tools, top: &Path) -> Result<Self, git::Error> {
        Self::new_by(tools, top, None)
    }

    /// [`Scratch::new`], its git stopped at `deadline` if given.
    fn new_by(tools: &Tools, top: &Path, deadline: Option<Instant>) -> Result<Self, git::Error> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let index = dir.path().join("index");
        let git_path = ["rev-parse", "--git-path", "index"];
        let real = PathBuf::from(git::text_by(tools, top, git_path, deadline)?);
        let real = if real.is_absolute() {
            real
        } else {
            top.join(real)
        };
        match copy_keeping_mtime(&real, &index) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot copy {}: {e}", real.display()).into()),
        }
        Ok(Self {
            _dir: dir,
            index,
            top: top.to_owned(),
        })
    }

    /// git at the worktree's top, through the copy.
    pub(crate) fn git(&self, tools: &Tools) -> Command {
        let mut cmd = git::leased(tools, &self.top);
        cmd.env("GIT_INDEX_FILE", &self.index);
        cmd
    }

    /// The index as a tree, then every file git doesn't ignore as a tree,
    /// which leaves the copy holding those files.
    pub(crate) fn trees(&self, tools: &Tools) -> Result<(String, String), git::Error> {
        self.trees_by(tools, None)
    }

    /// [`Scratch::trees`], its git stopped at `deadline` if given.
    fn trees_by(
        &self,
        tools: &Tools,
        deadline: Option<Instant>,
    ) -> Result<(String, String), git::Error> {
        let run = |args: &[&str]| git::run_with_by(self.git(tools), args, deadline);
        let index_tree = text(run(&["write-tree"])?);
        run(&["add", "-A", "--", "."])?;
        let work_tree = text(run(&["write-tree"])?);
        Ok((index_tree, work_tree))
    }

    /// For a checkout that never finished: HEAD as the index, then the
    /// files there over HEAD as a tree, so a file never written is no
    /// change.
    pub(crate) fn trees_over_head(&self, tools: &Tools) -> Result<OverHead, git::Error> {
        git::run_with(self.git(tools), ["read-tree", "HEAD"])?;
        let index_tree = text(git::run_with(self.git(tools), ["write-tree"])?);
        git::run_with(self.git(tools), ["add", "--ignore-removal", "--", "."])?;
        let work_tree = text(git::run_with(self.git(tools), ["write-tree"])?);
        let out = git::run_with(
            self.git(tools),
            [
                "diff-index",
                "--cached",
                "--no-renames",
                "--name-status",
                "-z",
                "HEAD",
            ],
        )?;
        let fields: Vec<String> = String::from_utf8_lossy(&out)
            .split('\0')
            .map(str::to_owned)
            .collect();
        let (mut changed, mut added) = (Vec::new(), Vec::new());
        for pair in fields.chunks(2).filter(|p| p.len() == 2) {
            match pair[0].as_str() {
                "A" => added.push(pair[1].clone()),
                "" => {}
                _ => changed.push(pair[1].clone()),
            }
        }
        Ok(OverHead {
            trees: (index_tree, work_tree),
            changed,
            added,
        })
    }
}

/// A worktree's files laid over HEAD.
pub(crate) struct OverHead {
    /// HEAD's tree as the index, then the files over it.
    pub trees: (String, String),
    /// Paths that differ from HEAD.
    pub changed: Vec<String>,
    /// Paths HEAD hasn't.
    pub added: Vec<String>,
}

fn text(out: Vec<u8>) -> String {
    String::from_utf8_lossy(&out).trim().to_owned()
}

/// The ignored files and directories under `top` that putting `tree` in
/// place would write over: a checkpoint keeps only what git doesn't
/// ignore, so they couldn't be put back.
pub(crate) fn overwritten_ignored(
    tools: &Tools,
    top: &Path,
    tree: &str,
) -> Result<Vec<String>, git::Error> {
    let split = |out: Vec<u8>| -> Vec<String> {
        String::from_utf8_lossy(&out)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let ignored = split(git::run(
        tools,
        top,
        [
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?);
    if ignored.is_empty() {
        return Ok(Vec::new());
    }
    let paths: std::collections::BTreeSet<String> = split(git::run(
        tools,
        top,
        ["ls-tree", "-r", "-z", "--name-only", tree],
    )?)
    .into_iter()
    .collect();
    Ok(ignored
        .into_iter()
        .filter(|entry| {
            let path = entry.trim_end_matches('/');
            let under = format!("{path}/");
            // The tree writes over the entry where it has a file at its
            // path, below it, or at a directory above it, whose files
            // replace the directory the entry is in.
            let above = path
                .match_indices('/')
                .any(|(at, _)| paths.contains(&path[..at]));
            above
                || paths.contains(path)
                || paths
                    .range(under.clone()..)
                    .next()
                    .is_some_and(|p| p.starts_with(&under))
        })
        .collect())
}

/// Refuses putting `tree` in place at `top` if it would write over files
/// git ignores.
fn keeps_ignored(tools: &Tools, top: &Path, tree: &str) -> Result<(), Unavailable> {
    let ignored = overwritten_ignored(tools, top, tree)?;
    if ignored.is_empty() {
        return Ok(());
    }
    Err(Unavailable::Failed {
        message: format!(
            "it would overwrite files git ignores, which can't be kept to undo it: {}",
            ignored.join(", ")
        ),
        cut_short: false,
    })
}

/// Paths with merge conflicts in the worktree at `top`.
pub(crate) fn conflicted(
    tools: &Tools,
    top: &Path,
    deadline: Option<Instant>,
) -> Result<Vec<String>, git::Error> {
    let args = ["diff", "--name-only", "--diff-filter=U", "-z"];
    let out = git::run_with_by(git::command(tools, top), args, deadline)?;
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Checkpoints the worktree `dir` is in as `reference`, a ref under
/// [`PREFIX`], in place of any checkpoint it named: the files are as they
/// are now.
pub fn capture(
    tools: &Tools,
    dir: &Path,
    reference: &str,
    now_ms: i64,
) -> Result<Checkpoint, Unavailable> {
    let checkpoint = snapshot(tools, dir, reference, now_ms)?;
    publish(tools, dir, &checkpoint)?;
    Ok(checkpoint)
}

/// The checkpoint [`capture`] takes, before `reference` names it.
pub fn snapshot(
    tools: &Tools,
    dir: &Path,
    reference: &str,
    now_ms: i64,
) -> Result<Checkpoint, Unavailable> {
    let top = top(tools, dir)?.ok_or(Unavailable::NotGit)?;
    snapshot_in(tools, &top, reference, now_ms, None)
}

/// [`snapshot`] of the worktree at `top`, its git stopped at `deadline` if
/// given.
pub fn snapshot_in(
    tools: &Tools,
    top: &Path,
    reference: &str,
    now_ms: i64,
    deadline: Option<Instant>,
) -> Result<Checkpoint, Unavailable> {
    let scratch = Scratch::new_by(tools, top, deadline)?;
    // Each looks at every file, so neither waits for the other. Looking
    // for conflicts also has git note in the index which files with a new
    // time are unchanged, which spares the next checkpoint reading them.
    let (trees, conflicted) = std::thread::scope(|s| {
        let conflicted = s.spawn(|| conflicted(tools, top, deadline));
        let trees = scratch.trees_by(tools, deadline);
        (trees, conflicted.join().expect("git's output is read"))
    });
    let paths = conflicted?;
    if !paths.is_empty() {
        return Err(Unavailable::Conflicted { paths });
    }
    let (index_tree, work_tree) = trees?;
    let checkpoint = commit(
        tools,
        top,
        reference,
        (index_tree, work_tree),
        now_ms,
        Ref::Leave,
        deadline,
    )?;
    Ok(checkpoint)
}

/// Points `checkpoint`'s reference at it, in place of what it named.
pub fn publish(tools: &Tools, dir: &Path, checkpoint: &Checkpoint) -> Result<(), git::Error> {
    publish_by(tools, dir, checkpoint, None)
}

/// [`publish`], its git stopped at `deadline` if given.
pub fn publish_by(
    tools: &Tools,
    dir: &Path,
    checkpoint: &Checkpoint,
    deadline: Option<Instant>,
) -> Result<(), git::Error> {
    let args = ["update-ref", &checkpoint.reference, &checkpoint.oid];
    git::run_with_by(git::command(tools, dir), args, deadline).map(drop)
}

/// Deletes `checkpoint`'s reference if it still names it, leaving one a
/// later capture put in its place.
pub fn unpublish(tools: &Tools, dir: &Path, checkpoint: &Checkpoint) -> Result<(), git::Error> {
    git::run(
        tools,
        dir,
        ["update-ref", "-d", &checkpoint.reference, &checkpoint.oid],
    )
    .map(drop)
}

/// What [`commit`] does with its reference.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ref {
    Leave,
    /// Points it at the commit unless it names one already, which wins.
    Create,
}

/// Commits the trees, for `reference` to name as `update` says.
fn commit(
    tools: &Tools,
    top: &Path,
    reference: &str,
    (index_tree, work_tree): (String, String),
    now_ms: i64,
    update: Ref,
    deadline: Option<Instant>,
) -> Result<Checkpoint, git::Error> {
    let head = git::commit_by(tools, top, "HEAD", deadline)?;
    let commit = |tree: &str, parents: &[&str], message: &str| -> Result<String, git::Error> {
        let mut cmd = git::command(tools, top);
        let date = format!("@{} +0000", now_ms.div_euclid(1000));
        cmd.env("GIT_AUTHOR_NAME", "chasm")
            .env("GIT_AUTHOR_EMAIL", "chasm@localhost")
            .env("GIT_COMMITTER_NAME", "chasm")
            .env("GIT_COMMITTER_EMAIL", "chasm@localhost")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
        let mut args = vec!["commit-tree".to_owned(), tree.to_owned()];
        for p in parents {
            args.push("-p".into());
            args.push((*p).to_owned());
        }
        args.push("-m".into());
        args.push(message.to_owned());
        Ok(text(git::run_with_by(cmd, args, deadline)?))
    };
    let head_parent: Vec<&str> = head.as_deref().into_iter().collect();
    let index = commit(&index_tree, &head_parent, "chasm: checkpoint index")?;
    let mut parents = head_parent;
    parents.push(&index);
    let message = format!(
        "chasm: checkpoint\n\nChasm-Checkpoint: {FORMAT}\nChasm-Index-Tree: {index_tree}\n"
    );
    let oid = commit(&work_tree, &parents, &message)?;
    if update == Ref::Create
        && let Err(e) = git::run_with_by(
            git::command(tools, top),
            ["update-ref", reference, &oid, ""],
            deadline,
        )
    {
        // The empty old value made it create-only:
        // Another capture of the same reference won.
        return load_by(tools, top, reference, deadline)?.ok_or(e);
    }
    Ok(Checkpoint {
        reference: reference.to_owned(),
        oid,
        head,
        index_tree,
        work_tree,
    })
}

/// The checkpoint `reference` names, if it names one.
pub fn load(tools: &Tools, dir: &Path, reference: &str) -> Result<Option<Checkpoint>, git::Error> {
    load_by(tools, dir, reference, None)
}

/// [`load`], its git stopped at `deadline` if given.
pub fn load_by(
    tools: &Tools,
    dir: &Path,
    reference: &str,
    deadline: Option<Instant>,
) -> Result<Option<Checkpoint>, git::Error> {
    let Some(oid) = git::commit_by(tools, dir, reference, deadline)? else {
        return Ok(None);
    };
    let show = ["show", "-s", "--format=%T%x00%P%x00%B", &oid];
    let out = git::text_by(tools, dir, show, deadline)?;
    let mut fields = out.splitn(3, '\0');
    let work_tree = fields.next().unwrap_or_default().to_owned();
    let parents: Vec<&str> = fields.next().unwrap_or_default().split(' ').collect();
    let body = fields.next().unwrap_or_default();
    let trailer = |key: &str| {
        body.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(": "))
            .map(str::to_owned)
    };
    if trailer("Chasm-Checkpoint").as_deref() != Some(FORMAT) {
        return Err(format!("{reference} isn't a chasm checkpoint").into());
    }
    let index_tree = trailer("Chasm-Index-Tree").ok_or("a checkpoint without its index")?;
    let head = match parents.as_slice() {
        [head, _index] => Some((*head).to_owned()),
        _ => None,
    };
    Ok(Some(Checkpoint {
        reference: reference.to_owned(),
        oid,
        head,
        index_tree,
        work_tree,
    }))
}

/// What restoring a checkpoint would change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// `(status, path)`: `M` rewritten or only staged differently, `D`
    /// deleted (made since), `A` written back (deleted since), relative to
    /// the worktree's top, in path order.
    pub paths: Vec<(char, String)>,
    /// Commits HEAD has gained since the checkpoint; they stay.
    pub commits_since: u64,
    /// HEAD is no longer on the checkpoint's line: moved back or to
    /// another branch. Its commits stay too.
    pub head_elsewhere: bool,
}

/// What restoring `checkpoint` in the worktree `dir` is in would change,
/// or why it can't be restored.
pub fn preview(tools: &Tools, dir: &Path, checkpoint: &Checkpoint) -> Result<Preview, Unavailable> {
    let top = top(tools, dir)?.ok_or(Unavailable::NotGit)?;
    let paths = conflicted(tools, &top, None)?;
    if !paths.is_empty() {
        return Err(Unavailable::Conflicted { paths });
    }
    keeps_ignored(tools, &top, &checkpoint.work_tree)?;
    let scratch = Scratch::new(tools, &top)?;
    let now = scratch.trees(tools)?;
    let changed = changed(tools, &top, (&now.0, &now.1), checkpoint)?;
    let head = git::commit(tools, &top, "HEAD")?;
    let (commits_since, head_elsewhere) = match (&checkpoint.head, &head) {
        (Some(then), Some(now)) if then != now => {
            let on_line =
                git::maybe(tools, &top, ["merge-base", "--is-ancestor", then, now])?.is_some();
            let count = git::text(
                tools,
                &top,
                ["rev-list", "--count", &format!("{then}..{now}")],
            )?
            .parse()
            .unwrap_or(0);
            (count, !on_line)
        }
        (None, Some(now)) => (
            git::text(tools, &top, ["rev-list", "--count", now])?
                .parse()
                .unwrap_or(0),
            false,
        ),
        (Some(_), None) => (0, true),
        _ => (0, false),
    };
    Ok(Preview {
        paths: changed,
        commits_since,
        head_elsewhere,
    })
}

/// The paths putting `to` in place of `from`, a checkpoint of the same
/// worktree, changes, as [`Preview::paths`] has them.
pub fn changes(
    tools: &Tools,
    dir: &Path,
    from: &Checkpoint,
    to: &Checkpoint,
) -> Result<Vec<(char, String)>, git::Error> {
    changed(tools, dir, (&from.index_tree, &from.work_tree), to)
}

/// The paths putting `to` in place of the index and work trees `from`
/// changes. A path only staged differently changes too, as the index goes
/// back as well; the file's own change, if any, is the one given.
fn changed(
    tools: &Tools,
    top: &Path,
    from: (&str, &str),
    to: &Checkpoint,
) -> Result<Vec<(char, String)>, git::Error> {
    let mut changed: std::collections::BTreeMap<String, char> =
        (diff(tools, top, from.1, &to.work_tree)?.into_iter())
            .map(|(status, path)| (path, status))
            .collect();
    for (_, path) in diff(tools, top, from.0, &to.index_tree)? {
        changed.entry(path).or_insert('M');
    }
    Ok(changed
        .into_iter()
        .map(|(path, status)| (status, path))
        .collect())
}

/// The paths that differ from tree `from` to tree `to`, with how: `M`
/// changed, `D` only in `from`, `A` only in `to`.
fn diff(
    tools: &Tools,
    top: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<(char, String)>, git::Error> {
    if from == to {
        return Ok(Vec::new());
    }
    let out = git::run(
        tools,
        top,
        [
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-status",
            from,
            to,
        ],
    )?;
    let out = String::from_utf8_lossy(&out);
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    let mut changed = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        changed.push((status.chars().next().unwrap_or('M'), path.to_owned()));
    }
    Ok(changed)
}

/// Puts the files of the worktree `dir` is in back to `checkpoint`,
/// keeping what they were in the checkpoint `undo` first, which is
/// returned. On a failure the files are put back to `undo`.
pub fn restore(
    tools: &Tools,
    dir: &Path,
    checkpoint: &Checkpoint,
    undo: &str,
    now_ms: i64,
) -> Result<Checkpoint, Unavailable> {
    let top = top(tools, dir)?.ok_or(Unavailable::NotGit)?;
    let paths = conflicted(tools, &top, None)?;
    if !paths.is_empty() {
        return Err(Unavailable::Conflicted { paths });
    }
    keeps_ignored(tools, &top, &checkpoint.work_tree)?;
    let scratch = Scratch::new(tools, &top)?;
    let (index_tree, work_tree) = scratch.trees(tools)?;
    let kept = match load(tools, &top, undo)? {
        Some(kept) => kept,
        None => commit(
            tools,
            &top,
            undo,
            (index_tree, work_tree),
            now_ms,
            Ref::Create,
            None,
        )?,
    };
    if let Err(e) = put(tools, &top, &scratch, checkpoint) {
        // The copy may hold the half-written state; start from a fresh one.
        let back = Scratch::new(tools, &top).and_then(|s| {
            s.trees(tools)?;
            put(tools, &top, &s, &kept)
        });
        return Err(match back {
            Ok(()) => Unavailable::Failed {
                message: format!("{e}; the files are as they were"),
                cut_short: e.cut_short,
            },
            Err(b) => Unavailable::Unfinished {
                message: format!(
                    "{e}; putting the files back failed too: {b}; they are kept in {undo}"
                ),
            },
        });
    }
    Ok(kept)
}

/// Puts the files of the worktree `dir` is in back to `checkpoint`
/// without keeping what they are: for going back to a copy [`restore`]
/// kept, after it was cut short.
pub fn put_back(tools: &Tools, dir: &Path, checkpoint: &Checkpoint) -> Result<(), git::Error> {
    let top = top(tools, dir)?.ok_or("the directory isn't in a git repository")?;
    let ignored = overwritten_ignored(tools, &top, &checkpoint.work_tree)?;
    if !ignored.is_empty() {
        return Err(format!(
            "it would overwrite files git ignores: {}",
            ignored.join(", ")
        )
        .into());
    }
    let scratch = Scratch::new(tools, &top)?;
    scratch.trees(tools)?;
    put(tools, &top, &scratch, checkpoint)
}

/// Writes `checkpoint`'s files through `scratch`, which holds the
/// worktree's current files, then its index over the worktree's.
fn put(
    tools: &Tools,
    top: &Path,
    scratch: &Scratch,
    checkpoint: &Checkpoint,
) -> Result<(), git::Error> {
    git::run_with(
        scratch.git(tools),
        ["read-tree", "--reset", "-u", &checkpoint.work_tree],
    )?;
    git::run_with(
        git::leased(tools, top),
        ["read-tree", "--reset", &checkpoint.index_tree],
    )?;
    // Fills in the stat data, so status doesn't hash every file.
    git::run_with(git::leased(tools, top), ["update-index", "-q", "--refresh"]).ok();
    Ok(())
}

/// The refs under `prefix` (which starts with [`PREFIX`]) in the
/// repository `dir` is in, with their commit times in ms.
pub fn list(tools: &Tools, dir: &Path, prefix: &str) -> Result<Vec<(String, i64)>, git::Error> {
    let out = git::text(
        tools,
        dir,
        [
            "for-each-ref",
            "--format=%(refname) %(committerdate:unix)",
            prefix,
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let (name, secs) = line.rsplit_once(' ')?;
            Some((name.to_owned(), secs.parse::<i64>().ok()? * 1000))
        })
        .collect())
}

/// HEAD as each checkpoint under `prefixes` recorded it, by the
/// checkpoint's full ref name; `None` for one taken on a branch with no
/// commit yet.
pub fn heads(
    tools: &Tools,
    dir: &Path,
    prefixes: &[String],
    deadline: Option<Instant>,
) -> Result<HashMap<String, Option<String>>, git::Error> {
    if prefixes.is_empty() {
        return Ok(HashMap::new());
    }
    let args = ["for-each-ref", "--format=%(refname) %(parent)"];
    let args = args.into_iter().chain(prefixes.iter().map(String::as_str));
    let out = git::text_by(tools, dir, args, deadline)?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let name = fields.next()?.to_owned();
            // The last parent is the index's commit; HEAD is before it.
            let first = fields.next()?;
            Some((name, fields.next().map(|_| first.to_owned())))
        })
        .collect())
}

/// Deletes `refs` in the repository `dir` is in, in one transaction; a
/// ref already gone is no error.
pub fn delete(tools: &Tools, dir: &Path, refs: &[String]) -> Result<(), git::Error> {
    if refs.is_empty() {
        return Ok(());
    }
    use std::io::Write;
    let mut cmd = git::command(tools, dir);
    cmd.args(["update-ref", "--stdin", "-z"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = chasm_core::spawn::spawn(&mut cmd)
        .map_err(|e| git::Error::not_started(format!("cannot run git: {e}"), &e))?;
    let mut input = Vec::new();
    for reference in refs {
        // An empty old value would demand the ref be missing; none
        // deletes whatever it names.
        input.extend_from_slice(b"delete ");
        input.extend_from_slice(reference.as_bytes());
        input.push(0);
        input.push(0);
    }
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(&input)
        .map_err(|e| git::Error::of(format!("cannot write to git: {e}")))?;
    let out = child
        .wait_with_output()
        .map_err(|e| git::Error::not_started(format!("cannot run git: {e}"), &e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(git::Error::ended(
            format!(
                "git update-ref --stdin failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            out.status,
        ))
    }
}

#[cfg(test)]
mod tests;
