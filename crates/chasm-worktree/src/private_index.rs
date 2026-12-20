//! Private-index working-tree capture helpers shared between rewind
//! checkpoints ([`crate::checkpoint`]), removal inspection
//! ([`crate::inspect`]), and file transfers ([`crate::transfer`]).
//!
//! Operations here copy the real index preserving its modification time so
//! Git's stat cache remains honest, and write trees exclusively through the
//! private copy so `HEAD`, the active branch, and the real index never change.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use chasm_catalog::Tools;

use crate::git;

/// Copies an index with its modification time. git trusts an entry whose
/// file's size and mtime match it only if the index was written after
/// that mtime; a copy written now would vouch for a file changed in the
/// same instant as the index, at the same size.
pub(crate) fn copy_keeping_mtime(from: &Path, to: &Path) -> std::io::Result<()> {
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
    pub(crate) fn new_by(
        tools: &Tools,
        top: &Path,
        deadline: Option<Instant>,
    ) -> Result<Self, git::Error> {
        Self::new_inner(tools, top, deadline, false)
    }

    /// Like [`Scratch::new_by`], running Git with hooks disabled and ambient
    /// `GIT_*` repository/index environment variables stripped.
    pub(crate) fn new_no_hooks_by(
        tools: &Tools,
        top: &Path,
        deadline: Option<Instant>,
    ) -> Result<Self, git::Error> {
        Self::new_inner(tools, top, deadline, true)
    }

    fn new_inner(
        tools: &Tools,
        top: &Path,
        deadline: Option<Instant>,
        no_hooks: bool,
    ) -> Result<Self, git::Error> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let index = dir.path().join("index");
        let git_path = ["rev-parse", "--git-path", "index"];
        let base_cmd = if no_hooks {
            crate::transfer::git_no_hooks(tools, top)
        } else {
            git::command(tools, top)
        };
        let real = PathBuf::from(text(git::run_with_by(base_cmd, git_path, deadline)?));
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

    /// git at the worktree's top, through the copy, with hooks disabled and
    /// inherited repository/index environment variables stripped.
    pub(crate) fn git_no_hooks(&self, tools: &Tools) -> Command {
        let mut cmd = crate::transfer::git_no_hooks(tools, &self.top);
        cmd.env("GIT_INDEX_FILE", &self.index);
        cmd
    }

    /// The index as a tree, then every file git doesn't ignore as a tree,
    /// which leaves the copy holding those files.
    pub(crate) fn trees(&self, tools: &Tools) -> Result<(String, String), git::Error> {
        self.trees_by(tools, None)
    }

    /// [`Scratch::trees`], its git stopped at `deadline` if given.
    pub(crate) fn trees_by(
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

    /// Like [`Scratch::trees_by`], running Git with hooks disabled.
    pub(crate) fn trees_no_hooks_by(
        &self,
        tools: &Tools,
        deadline: Option<Instant>,
    ) -> Result<(String, String), git::Error> {
        let run = |args: &[&str]| git::run_with_by(self.git_no_hooks(tools), args, deadline);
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

pub(crate) fn text(out: Vec<u8>) -> String {
    String::from_utf8_lossy(&out).trim().to_owned()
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

/// Like [`conflicted`], with hooks disabled and ambient `GIT_*` stripped.
pub(crate) fn conflicted_no_hooks(tools: &Tools, top: &Path) -> Result<Vec<String>, git::Error> {
    let args = ["diff", "--name-only", "--diff-filter=U", "-z"];
    let out = git::run_with_by(crate::transfer::git_no_hooks(tools, top), args, None)?;
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The paths that differ from tree `from` to tree `to`, with how: `M`
/// changed, `D` only in `from`, `A` only in `to`.
pub(crate) fn diff(
    tools: &Tools,
    top: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<(char, String)>, git::Error> {
    diff_with(git::command(tools, top), from, to)
}

/// Like [`diff`], with hooks disabled and ambient `GIT_*` stripped.
pub(crate) fn diff_no_hooks(
    tools: &Tools,
    top: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<(char, String)>, git::Error> {
    diff_with(crate::transfer::git_no_hooks(tools, top), from, to)
}

fn diff_with(cmd: Command, from: &str, to: &str) -> Result<Vec<(char, String)>, git::Error> {
    if from == to {
        return Ok(Vec::new());
    }
    let out = git::run_with(
        cmd,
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
