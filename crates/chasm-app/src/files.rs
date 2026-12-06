//! The files of the worktrees the composer completes `@` mentions in.
//!
//! Each worktree's list is read off the main thread, git's view of it
//! where it is a git checkout (tracked files and untracked ones it doesn't
//! ignore), and shared by every chat in it. A list in use is read again
//! once it is [`STALE`], keeping the old one until the new one is ready, so
//! files that come and go show up while the user goes on typing.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Global};

/// How old a list gets before using it reads it again.
const STALE: Duration = Duration::from_secs(5);
/// Worktrees kept; the least recently used goes first.
const KEPT: usize = 8;
/// The most paths a list holds.
const CAP: usize = 200_000;

/// A worktree's paths relative to it, `/`-separated, directories ending in
/// `/` and listed before what they hold.
pub type Paths = Arc<Vec<String>>;

#[derive(Default)]
pub struct FileIndex {
    roots: HashMap<PathBuf, Root>,
}

#[derive(Default)]
struct Root {
    paths: Option<Paths>,
    read: Option<Instant>,
    reading: bool,
    used: Option<Instant>,
}

struct GlobalFiles(Entity<FileIndex>);

impl Global for GlobalFiles {}

impl FileIndex {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalFiles>() {
            return g.0.clone();
        }
        let index = cx.new(|_| Self::default());
        cx.set_global(GlobalFiles(index.clone()));
        index
    }

    /// The paths of the worktree at `root`, if read; reads them if they
    /// aren't, or are stale. The index notifies once a read is done.
    pub fn paths(&mut self, root: &Path, cx: &mut Context<Self>) -> Option<Paths> {
        let now = Instant::now();
        if !self.roots.contains_key(root) && self.roots.len() >= KEPT {
            let oldest = self
                .roots
                .iter()
                .filter(|(_, r)| !r.reading)
                .min_by_key(|(_, r)| r.used)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.roots.remove(&oldest);
            }
        }
        let entry = self.roots.entry(root.to_owned()).or_default();
        entry.used = Some(now);
        let stale = entry.read.is_none_or(|at| now - at >= STALE);
        if stale && !entry.reading {
            entry.reading = true;
            let dir = root.to_owned();
            let old = entry.paths.clone();
            // Compared off the main thread too: only a changed list comes back.
            let task = cx.background_spawn(async move {
                let paths = list(&dir);
                (old.as_deref() != Some(&paths)).then(|| Arc::new(paths))
            });
            let root = root.to_owned();
            cx.spawn(async move |this, cx| {
                let changed = task.await;
                this.update(cx, |this, cx| {
                    let Some(entry) = this.roots.get_mut(&root) else {
                        return;
                    };
                    entry.reading = false;
                    entry.read = Some(Instant::now());
                    if let Some(paths) = changed {
                        entry.paths = Some(paths);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        entry.paths.clone()
    }
}

/// The paths under `root`: git's tracked and not ignored files where it
/// is a checkout, else every file not hidden, with their directories.
pub fn list(root: &Path) -> Vec<String> {
    let files = git_files(root).unwrap_or_else(|| walk(root));
    let mut dirs = BTreeSet::new();
    for file in &files {
        let mut end = 0;
        while let Some(i) = file[end..].find('/') {
            end += i + 1;
            dirs.insert(&file[..end]);
        }
    }
    let mut out: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    out.extend(files.iter().cloned());
    out.truncate(CAP);
    out
}

/// Git's tracked and untracked, not ignored files, less those deleted
/// from the worktree.
fn git_files(root: &Path) -> Option<Vec<String>> {
    let ls = |args: &[&str]| -> Option<Vec<String>> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["ls-files", "-z"])
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status.success().then(|| {
            out.stdout
                .split(|b| *b == 0)
                .filter(|p| !p.is_empty())
                .filter_map(|p| std::str::from_utf8(p).ok())
                .map(str::to_owned)
                .collect()
        })
    };
    let all = ls(&[
        "--cached",
        "--others",
        "--exclude-standard",
        "--deduplicate",
    ])?;
    let deleted: BTreeSet<String> = ls(&["--deleted"])?.into_iter().collect();
    let mut files: Vec<String> = all
        .into_iter()
        .filter(|f| !deleted.contains(f))
        .take(CAP)
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

/// Files under `root`, skipping hidden entries and symlinked directories.
fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = rel.join(name);
            if kind.is_dir() {
                stack.push(path);
            } else if let Some(p) = path.to_str() {
                out.push(p.to_owned());
                if out.len() >= CAP {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_checkout_lists_what_git_doesnt_ignore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        for f in [
            "src/main.rs",
            "src/deep/a b.rs",
            "target/out",
            ".gitignore",
            "new.txt",
        ] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        git(root, &["add", "src/main.rs"]);
        // Tracked, then deleted without staging it.
        std::fs::write(root.join("gone.rs"), "x").unwrap();
        git(root, &["add", "gone.rs"]);
        std::fs::remove_file(root.join("gone.rs")).unwrap();
        assert_eq!(
            list(root),
            [
                "src/",
                "src/deep/",
                ".gitignore",
                "new.txt",
                "src/deep/a b.rs",
                "src/main.rs"
            ]
        );
    }

    #[test]
    fn a_plain_directory_lists_what_isnt_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/.hidden")).unwrap();
        for f in ["a/x", "a/.hidden/y", ".z", "b"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        assert_eq!(list(root), ["a/", "a/x", "b"]);
    }
}
