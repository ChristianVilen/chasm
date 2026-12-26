//! The files of the worktrees, for the composer's `@` mentions, the file
//! picker and the search of their text.
//!
//! Each worktree's list is read off the main thread, git's view of it
//! where it is a git checkout (tracked files and untracked ones it doesn't
//! ignore), and shared by every chat in it. A list in use is read again
//! once it is [`STALE`], keeping the old one until the new one is ready, so
//! files that come and go show up while the user goes on typing. Only the
//! composer and the picker ask for changes from `git status`. Transcript
//! links use names.
//!
//! A server's worktree is listed there and the list brought here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Global, Task};

pub use chasm_core::files::{CAP, Changed, changed, list};

use crate::hosts::{HostId, HostRegistry};
use crate::server_files::ServerFiles;

/// How old a list gets before using it reads it again.
const STALE: Duration = Duration::from_secs(5);
/// How old a server's list gets, which takes longer to read.
const SERVER_STALE: Duration = Duration::from_secs(20);
/// Worktrees kept; the least recently used goes first.
const KEPT: usize = 8;
/// What a worktree holds.
pub type Paths = Arc<Listing>;

#[derive(Debug, Default, PartialEq)]
struct Packed {
    /// Worktree-relative paths packed end to end, sorted for citation lookups.
    names: String,
    /// Each path starts at the previous path's end, or byte zero.
    ends: Vec<usize>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    packed: Arc<Packed>,
    /// Its files changed since the last commit, still there, the latest
    /// changed first.
    pub changed: Vec<Changed>,
    /// Only listed paths with a change, by index in `ends`.
    changes: HashMap<usize, usize>,
}

impl Listing {
    pub fn new(mut paths: Vec<String>, changed: Vec<Changed>) -> Self {
        paths.sort_unstable();
        let mut names = String::with_capacity(paths.iter().map(String::len).sum());
        let mut ends = Vec::with_capacity(paths.len());
        for path in paths {
            names.push_str(&path);
            ends.push(names.len());
        }
        Self::with_changes(Arc::new(Packed { names, ends }), changed)
    }

    fn with_changes(packed: Arc<Packed>, changed: Vec<Changed>) -> Self {
        let mut listing = Self {
            packed,
            changed,
            changes: HashMap::new(),
        };
        for (i, change) in listing.changed.iter().enumerate() {
            if let Some(index) = listing.index(&change.path) {
                listing.changes.insert(index, i);
            }
        }
        listing
    }

    fn path(&self, i: usize) -> &str {
        let Packed { names, ends } = self.packed.as_ref();
        let start = if i == 0 { 0 } else { ends[i - 1] };
        &names[start..ends[i]]
    }

    fn index(&self, path: &str) -> Option<usize> {
        let mut search = 0..self.packed.ends.len();
        while !search.is_empty() {
            let mid = search.start.midpoint(search.end);
            match self.path(mid).cmp(path) {
                std::cmp::Ordering::Less => search.start = mid + 1,
                std::cmp::Ordering::Greater => search.end = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &str> {
        (0..self.packed.ends.len()).map(|i| self.path(i))
    }

    /// Whether `path`, relative to the worktree, is one of its paths.
    pub fn contains(&self, path: &str) -> bool {
        self.index(path).is_some()
    }

    /// How `path` changed, if it did.
    pub fn change(&self, path: &str) -> Option<&Changed> {
        let index = self.index(path)?;
        self.changes.get(&index).map(|&i| &self.changed[i])
    }
}

#[derive(Default)]
pub struct FileIndex {
    roots: HashMap<PathBuf, Root>,
    server_roots: HashMap<(HostId, String), ServerRoot>,
}

/// A worktree on a server, whose list the server makes.
#[derive(Default)]
struct ServerRoot {
    paths: Option<Paths>,
    /// Tells the server which list this is.
    digest: Option<String>,
    read: Option<Instant>,
    /// When a read last failed.
    failed: Option<Instant>,
    reading: Option<Task<()>>,
    used: Option<Instant>,
}

#[derive(Default)]
struct Root {
    paths: Option<Paths>,
    read: Option<Instant>,
    reading: bool,
    /// The last read included the composer's changed files.
    with_changes: bool,
    /// A completion request arrived while a read was in progress.
    requested_changes: bool,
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

    /// The composer's paths, with the most recently changed files.
    pub fn paths(&mut self, root: &Path, cx: &mut Context<Self>) -> Option<Paths> {
        self.read(root, true, cx)
    }

    /// The names of the files in the worktree at `root` on `host`, and the
    /// same with what git says changed, which can come later.
    pub fn on(
        &mut self,
        host: &HostId,
        root: &Path,
        cx: &mut Context<Self>,
    ) -> (Option<Paths>, Option<Paths>) {
        if host.is_local() {
            return (self.citations(root, cx), self.paths(root, cx));
        }
        let listed = self.server_paths(host, &root.to_string_lossy(), cx);
        (listed.clone(), listed)
    }

    /// The composer's paths in the worktree at `root` on the server `host`.
    pub fn server_paths(
        &mut self,
        host: &HostId,
        root: &str,
        cx: &mut Context<Self>,
    ) -> Option<Paths> {
        let key = (host.clone(), root.to_owned());
        if !self.server_roots.contains_key(&key) && self.server_roots.len() >= KEPT {
            let oldest = (self.server_roots.iter())
                .min_by_key(|(_, r)| r.used)
                .map(|(k, _)| k.clone());
            oldest.and_then(|oldest| self.server_roots.remove(&oldest));
        }
        let entry = self.server_roots.entry(key.clone()).or_default();
        entry.used = Some(Instant::now());
        let old = |at: Option<Instant>, age| at.is_none_or(|at| at.elapsed() >= age);
        let due = old(entry.read, SERVER_STALE) && old(entry.failed, STALE);
        let ready = HostRegistry::try_global(cx)
            .is_some_and(|r| (r.read(cx).entry(host)).is_some_and(|h| h.status(cx).is_ready()));
        if due && ready && entry.reading.is_none() {
            let digest = entry.digest.clone();
            let listing =
                ServerFiles::global(cx).update(cx, |files, cx| files.list(host, root, digest, cx));
            entry.reading = Some(cx.spawn(async move |this, cx| {
                let listed = match listing.await {
                    Ok(None) => Ok(None),
                    Ok(Some(listed)) => {
                        let packing = cx.background_spawn(async move {
                            (
                                listed.digest,
                                Arc::new(Listing::new(listed.files, listed.changed)),
                            )
                        });
                        Ok(Some(packing.await))
                    }
                    Err(e) => Err(e),
                };
                let _ = this.update(cx, |this, cx| {
                    let Some(entry) = this.server_roots.get_mut(&key) else {
                        return;
                    };
                    entry.reading = None;
                    match listed {
                        Ok(listed) => {
                            entry.read = Some(Instant::now());
                            if let Some((digest, paths)) = listed {
                                (entry.digest, entry.paths) = (Some(digest), Some(paths));
                                cx.notify();
                            }
                        }
                        Err(_) => entry.failed = Some(Instant::now()),
                    }
                });
            }));
        }
        entry.paths.clone()
    }

    /// Only the names are needed to resolve citations.
    pub fn citations(&mut self, root: &Path, cx: &mut Context<Self>) -> Option<Paths> {
        self.read(root, false, cx)
    }

    fn read(&mut self, root: &Path, with_changes: bool, cx: &mut Context<Self>) -> Option<Paths> {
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
        if entry.reading {
            entry.requested_changes |= with_changes;
        } else if stale || (with_changes && !entry.with_changes) {
            entry.reading = true;
            let dir = root.to_owned();
            let old = entry.paths.clone();
            // Compared off the main thread too: only a changed list comes back.
            let task = cx.background_spawn(async move {
                let listing = match &old {
                    Some(old) if !stale => Listing::with_changes(old.packed.clone(), changed(&dir)),
                    _ => Listing::new(
                        list(&dir),
                        if with_changes {
                            changed(&dir)
                        } else {
                            Vec::new()
                        },
                    ),
                };
                let same = old.is_some_and(|old| {
                    old.packed == listing.packed
                        && (!with_changes || old.changed == listing.changed)
                });
                (!same).then(|| Arc::new(listing))
            });
            let root = root.to_owned();
            cx.spawn(async move |this, cx| {
                let changed = task.await;
                this.update(cx, |this, cx| {
                    let Some(entry) = this.roots.get_mut(&root) else {
                        return;
                    };
                    entry.reading = false;
                    if stale {
                        entry.read = Some(Instant::now());
                    }
                    let upgraded = with_changes && !entry.with_changes;
                    entry.with_changes = with_changes;
                    let requested = std::mem::take(&mut entry.requested_changes);
                    if changed.is_some() || upgraded {
                        cx.notify();
                    }
                    if let Some(paths) = changed {
                        entry.paths = Some(paths);
                    }
                    if requested && !with_changes {
                        this.paths(&root, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        if with_changes && !entry.with_changes {
            return None;
        }
        entry.paths.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_paths_iterate_and_resolve_at_utf8_boundaries() {
        let empty = Listing::default();
        assert_eq!(empty.iter().len(), 0);
        assert!(!empty.contains("a"));

        let paths = ["a", "a/", "a/é", "a/猫", "z"];
        let listing = Listing::new(paths.iter().rev().map(|p| p.to_string()).collect(), vec![]);
        assert!(listing.iter().eq(paths));
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(listing.index(path), Some(i));
        }
        for missing in ["", "a/aa", "a/猫.txt", "zz"] {
            assert!(!listing.contains(missing));
        }
    }

    #[test]
    fn changes_only_resolve_for_listed_paths_and_keep_status_order() {
        let changed = |path: &str, added| Changed {
            path: path.into(),
            added,
            modified: None,
        };
        let listing = Listing::new(
            vec!["src/猫".into(), "src/".into()],
            vec![
                changed("missing", true),
                changed("src/猫", true),
                changed("src/猫", false),
            ],
        );
        assert_eq!(listing.changed[0].path, "missing");
        assert_eq!(listing.change("src/猫"), Some(&listing.changed[2]));
        assert_eq!(listing.change("missing"), None);
        assert_eq!(listing.change("src/"), None);
        assert!(!listing.contains("src"));
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[gpui::test]
    fn completion_during_a_citation_read_adds_status_to_the_same_names(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        std::fs::write(root.join("new.txt"), "new").unwrap();
        let index = cx.new(|_| FileIndex::default());
        index.update(cx, |index, cx| {
            assert!(index.citations(root, cx).is_none());
            assert!(index.paths(root, cx).is_none());
        });
        cx.run_until_parked();
        let paths = index.update(cx, |index, cx| index.paths(root, cx).unwrap());
        assert!(paths.change("new.txt").unwrap().added);

        std::fs::write(root.join("second.txt"), "next").unwrap();
        index.update(cx, |index, cx| {
            let entry = index.roots.get_mut(root).unwrap();
            entry.read = Some(Instant::now() - STALE);
            assert!(Arc::ptr_eq(&index.citations(root, cx).unwrap(), &paths));
        });
        cx.run_until_parked();
        let citations = index.update(cx, |index, cx| {
            let names = index.citations(root, cx).unwrap();
            assert!(names.contains("second.txt"));
            assert!(names.changed.is_empty());
            assert!(index.paths(root, cx).is_none());
            names
        });
        cx.run_until_parked();
        let complete = index.update(cx, |index, cx| index.paths(root, cx).unwrap());
        assert!(Arc::ptr_eq(&citations.packed, &complete.packed));
        assert!(complete.change("second.txt").unwrap().added);
    }
}
