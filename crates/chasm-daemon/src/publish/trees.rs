//! Notices worktrees added or removed outside chasmd (`git worktree add`,
//! `workmux remove`, `rm -rf` of a checkout), and HEADs moved outside it
//! (`git checkout`, `switch`, `commit`, `pull`, `rebase`), and has the
//! project's worktrees read again.
//!
//! One watcher serves every project. Per project it watches, without
//! recursing, the repository's common git dir and its `worktrees`
//! directory, where git creates and deletes each linked worktree's entry,
//! and the directory holding each linked worktree, where a checkout
//! deleted without git disappears. Each checkout's own git dir (the common
//! one for the main checkout, its entry in `worktrees` for a linked one)
//! and its `logs` directory are watched too: git rewrites `HEAD` when the
//! checkout switches branches or detaches, and appends to `logs/HEAD`
//! whenever HEAD moves, a commit on its branch included. Only changes to
//! those entries and files count: the repository's other churn (index,
//! refs, locks) and edits inside the checkouts are ignored. A burst of
//! changes is read once, after it settles.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode, Watcher};

use super::global::GlobalMsg;

/// A burst is read once the entries stayed the same this long...
const QUIET: Duration = Duration::from_millis(300);
/// ...or this long after its first change, if they keep changing.
const SETTLE: Duration = Duration::from_secs(2);

/// What a project's watch covers, as last listed.
#[derive(PartialEq, Eq)]
pub(super) struct Project {
    root: PathBuf,
    linked: BTreeSet<PathBuf>,
    /// Its checkouts' own git dirs, whose `HEAD` it watches.
    heads: BTreeSet<PathBuf>,
    /// The directories to watch for it. Found as it is listed: looking for
    /// them while another project's watch changes could wait on its drive.
    dirs: BTreeSet<PathBuf>,
}

impl Project {
    /// What to watch of the project at `root`, whose repository is
    /// `git_dir` and which has `linked` worktrees checked out.
    pub(super) fn read(git_dir: &Path, root: &Path, linked: BTreeSet<PathBuf>) -> Self {
        let entries = git_dir.join("worktrees");
        // Every entry, the unchecked-out ones' too: cheap, and one checked
        // out again is read when its HEAD moves.
        let mut heads: BTreeSet<PathBuf> = std::fs::read_dir(&entries)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        heads.insert(git_dir.to_path_buf());
        let mut dirs = heads.clone();
        if entries.is_dir() {
            dirs.insert(entries);
        }
        dirs.extend(
            (linked.iter())
                .filter_map(|w| w.parent())
                .map(Path::to_path_buf),
        );
        // Absent until HEAD first moves, or with reflogs off; HEAD itself
        // still tells a switch.
        let logs = heads.iter().map(|head| head.join("logs"));
        dirs.extend(logs.filter(|logs| logs.is_dir()));
        Self {
            root: root.to_path_buf(),
            linked,
            heads,
            dirs,
        }
    }
}

/// Which project's root a changed path belongs to, for the watcher's
/// callback.
#[derive(Default)]
struct Owners {
    /// Project roots by common git dir.
    git_dirs: HashMap<PathBuf, PathBuf>,
    /// Project roots by linked worktree.
    linked: HashMap<PathBuf, PathBuf>,
    /// Project roots by a checkout's own git dir.
    heads: HashMap<PathBuf, PathBuf>,
}

impl Owners {
    /// The root of the project whose checkout's `HEAD` or its log `path`
    /// is, if any.
    fn head_owner(&self, path: &Path) -> Option<&PathBuf> {
        if path.file_name()? != "HEAD" {
            return None;
        }
        let dir = path.parent()?;
        (self.heads.get(dir)).or_else(|| {
            let logs = dir.file_name()? == "logs";
            logs.then(|| self.heads.get(dir.parent()?)).flatten()
        })
    }

    /// The root of the project whose worktree entries or checkouts
    /// `path` is one of, if any.
    fn owner(&self, path: &Path) -> Option<&PathBuf> {
        if let Some(root) = self.linked.get(path) {
            return Some(root);
        }
        // `<git_dir>/worktrees` itself, or an entry in it.
        [Some(path), path.parent()]
            .into_iter()
            .flatten()
            .filter(|dir| dir.file_name().is_some_and(|n| n == "worktrees"))
            .find_map(|dir| self.git_dirs.get(dir.parent()?))
    }
}

/// The watches of the projects the catalog has listed.
pub(super) struct Trees {
    changed: Sender<PathBuf>,
    owners: Arc<Mutex<Owners>>,
    projects: HashMap<PathBuf, Project>,
    /// The directories watched, for every project.
    dirs: BTreeSet<PathBuf>,
    watcher: Option<notify::RecommendedWatcher>,
}

impl Trees {
    /// Starts the watcher, and the thread that has a changed project's
    /// worktrees read again by telling `global`.
    pub(super) fn new(global: Sender<GlobalMsg>) -> Self {
        let (changed, rx) = mpsc::channel();
        thread::spawn(move || settle(&rx, &global));
        let owners = Arc::new(Mutex::new(Owners::default()));
        let watcher = {
            let (owners, changed) = (owners.clone(), changed.clone());
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let owners = owners.lock().unwrap();
                let roots: Vec<&PathBuf> = match &event {
                    // Events were lost: any project may have changed.
                    Err(_) => owners.git_dirs.values().collect(),
                    Ok(event) if event.need_rescan() => owners.git_dirs.values().collect(),
                    Ok(event) if matches!(event.kind, EventKind::Access(_)) => Vec::new(),
                    // A HEAD written or its log appended to, or a worktree
                    // entry added or removed.
                    Ok(event) => (event.paths.iter())
                        .filter_map(|p| {
                            (owners.head_owner(p))
                                .or_else(|| moves(event.kind).then(|| owners.owner(p)).flatten())
                        })
                        .collect(),
                };
                for root in roots {
                    let _ = changed.send(root.clone());
                }
            })
        };
        let watcher = watcher
            .inspect_err(|e| eprintln!("chasmd: cannot watch worktrees: {e}"))
            .ok();
        Self {
            changed,
            owners,
            projects: HashMap::new(),
            dirs: BTreeSet::new(),
            watcher,
        }
    }

    /// Watches `project`, whose repository is `git_dir`, in place of what
    /// it watched before. Git lists `registered` linked worktrees. If the
    /// watch changed, returns a check to run for what changed meanwhile.
    pub(super) fn watch(
        &mut self,
        git_dir: &Path,
        project: Project,
        registered: usize,
    ) -> Option<impl FnOnce() + Send + 'static> {
        if self.projects.get(git_dir) == Some(&project) {
            return None;
        }
        {
            let mut owners = self.owners.lock().unwrap();
            if let Some(old) = self.projects.get(git_dir) {
                for path in &old.linked {
                    owners.linked.remove(path);
                }
                for path in &old.heads {
                    owners.heads.remove(path);
                }
            }
            for path in &project.linked {
                owners.linked.insert(path.clone(), project.root.clone());
            }
            for path in &project.heads {
                owners.heads.insert(path.clone(), project.root.clone());
            }
            owners
                .git_dirs
                .insert(git_dir.to_path_buf(), project.root.clone());
        }
        let (root, linked) = (project.root.clone(), project.linked.clone());
        self.projects.insert(git_dir.to_path_buf(), project);
        // Not with `owners` locked: the watcher waits for its callback.
        self.rewatch();
        // What changed while the watcher restarted went unreported:
        // compare what is there now with what was listed.
        let changed = self.changed.clone();
        let entries = git_dir.join("worktrees");
        Some(move || {
            let gone = linked.iter().any(|w| !w.is_dir());
            let entries = std::fs::read_dir(&entries).map_or(0, Iterator::count);
            if gone || entries != registered {
                let _ = changed.send(root);
            }
        })
    }

    /// Has the watcher watch every project's directories, in one restart.
    fn rewatch(&mut self) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let dirs: BTreeSet<PathBuf> = (self.projects.values())
            .flat_map(|project| project.dirs.iter().cloned())
            .collect();
        if dirs == self.dirs {
            return;
        }
        let mut paths = watcher.paths_mut();
        for gone in self.dirs.difference(&dirs) {
            let _ = paths.remove(gone);
        }
        let mut watched = BTreeSet::new();
        for dir in &dirs {
            if self.dirs.contains(dir) || paths.add(dir, RecursiveMode::NonRecursive).is_ok() {
                watched.insert(dir.clone());
            }
        }
        if let Err(e) = paths.commit() {
            eprintln!("chasmd: cannot watch worktrees: {e}");
        }
        self.dirs = watched;
    }
}

/// Whether an event of `kind` may add or remove an entry.
fn moves(kind: EventKind) -> bool {
    !matches!(
        kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
    )
}

/// Tells `global` to reload each changed project once its changes settle.
fn settle(changed: &Receiver<PathBuf>, global: &Sender<GlobalMsg>) {
    // For each project: when it first changed, and when it last did.
    let mut pending: HashMap<PathBuf, (Instant, Instant)> = HashMap::new();
    loop {
        let due = |(first, last): &(Instant, Instant)| (*last + QUIET).min(*first + SETTLE);
        let next = pending.values().map(due).min();
        let heard = match next {
            None => changed.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => changed.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        match heard {
            Ok(root) => {
                let now = Instant::now();
                pending
                    .entry(root)
                    .and_modify(|t| t.1 = now)
                    .or_insert((now, now));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        let ready: Vec<PathBuf> = pending
            .iter()
            .filter(|(_, t)| due(t) <= now)
            .map(|(root, _)| root.clone())
            .collect();
        for root in ready {
            pending.remove(&root);
            if global.send(GlobalMsg::Reload(root)).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owns_worktree_entries_and_checkouts_only() {
        let root = PathBuf::from("/r");
        let owners = Owners {
            git_dirs: HashMap::from([(PathBuf::from("/r/.git"), root.clone())]),
            linked: HashMap::from([(PathBuf::from("/w/a"), root.clone())]),
            heads: HashMap::new(),
        };
        let owner = |p: &str| owners.owner(Path::new(p)).cloned();
        assert_eq!(owner("/r/.git/worktrees"), Some(root.clone()));
        assert_eq!(owner("/r/.git/worktrees/b"), Some(root.clone()));
        assert_eq!(owner("/w/a"), Some(root));
        assert_eq!(owner("/r/.git/index.lock"), None);
        assert_eq!(owner("/r/.git/worktrees/b/index"), None);
        assert_eq!(owner("/w/b"), None);
        assert_eq!(owner("/w/a/file"), None);
        assert_eq!(owner("/elsewhere/worktrees"), None);
    }

    #[test]
    fn owns_checkout_heads_and_their_logs_only() {
        let root = PathBuf::from("/r");
        let owners = Owners {
            heads: HashMap::from([
                (PathBuf::from("/r/.git"), root.clone()),
                (PathBuf::from("/r/.git/worktrees/b"), root.clone()),
            ]),
            ..Owners::default()
        };
        let owner = |p: &str| owners.head_owner(Path::new(p)).cloned();
        assert_eq!(owner("/r/.git/HEAD"), Some(root.clone()));
        assert_eq!(owner("/r/.git/logs/HEAD"), Some(root.clone()));
        assert_eq!(owner("/r/.git/worktrees/b/HEAD"), Some(root.clone()));
        assert_eq!(owner("/r/.git/worktrees/b/logs/HEAD"), Some(root));
        assert_eq!(owner("/r/.git/HEAD.lock"), None);
        assert_eq!(owner("/r/.git/ORIG_HEAD"), None);
        assert_eq!(owner("/r/.git/FETCH_HEAD"), None);
        assert_eq!(owner("/r/.git/index"), None);
        assert_eq!(owner("/r/.git/worktrees/b/index"), None);
        assert_eq!(owner("/r/.git/logs/refs/heads/HEAD"), None);
        assert_eq!(owner("/r/.git/worktrees/c/HEAD"), None);
    }
}
