//! Notices worktrees added or removed outside chasmd (`git worktree add`,
//! `workmux remove`, `rm -rf` of a checkout) and has the project's
//! worktrees read again.
//!
//! One watcher serves every project. Per project it watches, without
//! recursing, the repository's common git dir and its `worktrees`
//! directory, where git creates and deletes each linked worktree's entry,
//! and the directory holding each linked worktree, where a checkout
//! deleted without git disappears. Only changes to those entries count:
//! the repository's other churn (index, refs, locks) and edits inside the
//! checkouts are ignored. A burst of changes is read once, after it
//! settles.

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
struct Project {
    root: PathBuf,
    /// Whether its git dir has a `worktrees` directory to watch.
    entries: bool,
    linked: BTreeSet<PathBuf>,
}

/// Which project's root a changed path belongs to, for the watcher's
/// callback.
#[derive(Default)]
struct Owners {
    /// Project roots by common git dir.
    git_dirs: HashMap<PathBuf, PathBuf>,
    /// Project roots by linked worktree.
    linked: HashMap<PathBuf, PathBuf>,
}

impl Owners {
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
                    Ok(event) if !moves(event.kind) => Vec::new(),
                    Ok(event) => event.paths.iter().filter_map(|p| owners.owner(p)).collect(),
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

    /// Watches the project at `root`, whose repository is `git_dir`, in
    /// place of what it watched before. Git lists `registered` linked
    /// worktrees, of which `linked` are checked out.
    pub(super) fn watch(
        &mut self,
        git_dir: &Path,
        root: &Path,
        linked: BTreeSet<PathBuf>,
        registered: usize,
    ) {
        let entries = git_dir.join("worktrees");
        let project = Project {
            root: root.to_path_buf(),
            entries: entries.is_dir(),
            linked,
        };
        if self.projects.get(git_dir) == Some(&project) {
            return;
        }
        {
            let mut owners = self.owners.lock().unwrap();
            if let Some(old) = self.projects.get(git_dir) {
                for path in &old.linked {
                    owners.linked.remove(path);
                }
            }
            for path in &project.linked {
                owners.linked.insert(path.clone(), project.root.clone());
            }
            owners
                .git_dirs
                .insert(git_dir.to_path_buf(), project.root.clone());
        }
        let root = project.root.clone();
        let gone = project.linked.iter().any(|w| !w.is_dir());
        self.projects.insert(git_dir.to_path_buf(), project);
        // Not with `owners` locked: the watcher waits for its callback.
        self.rewatch();
        // What changed while the watcher restarted went unreported:
        // compare what is there now with what was listed.
        let entries = std::fs::read_dir(&entries).map_or(0, Iterator::count);
        if gone || entries != registered {
            let _ = self.changed.send(root);
        }
    }

    /// Has the watcher watch every project's directories, in one restart.
    fn rewatch(&mut self) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let mut dirs = BTreeSet::new();
        for (git_dir, project) in &self.projects {
            dirs.insert(git_dir.clone());
            if project.entries {
                dirs.insert(git_dir.join("worktrees"));
            }
            let parents = project.linked.iter().filter_map(|w| w.parent());
            dirs.extend(parents.map(Path::to_path_buf));
        }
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
}
