//! Waits for a worktree's files to change, so a client showing its changes
//! reads them again. A worktree is watched while clients wait on it, and
//! for a while after, so a client asking again soon misses nothing.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};

/// A change is answered once the files stayed the same this long...
const QUIET: Duration = Duration::from_millis(300);
/// ...or this long after the waiter saw it, if they keep changing.
const SETTLE: Duration = Duration::from_secs(2);
/// How long a worktree stays watched with no one waiting.
const LINGER: Duration = Duration::from_secs(60);

pub(crate) struct Watches {
    state: Mutex<State>,
    moved: Condvar,
}

struct State {
    /// Counts the changes seen in every worktree, from when chasmd started:
    /// a worktree watched again starts past what was answered before.
    clock: u64,
    watched: HashMap<PathBuf, Watch>,
}

struct Watch {
    /// The `clock` at its last change.
    moved: u64,
    /// When it last changed.
    at: Instant,
    waiters: usize,
    /// When the last waiter left.
    idle_since: Instant,
    _watcher: notify::RecommendedWatcher,
}

impl Default for Watches {
    fn default() -> Self {
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_millis() as u64);
        Self {
            state: Mutex::new(State {
                clock: start,
                watched: HashMap::new(),
            }),
            moved: Condvar::new(),
        }
    }
}

impl Watches {
    /// Waits until the files of the worktree at `top`, or what git
    /// compares them to, changed since `seen` and settled, at most `limit`, and returns
    /// its last change's count. One not watched yet counts as changed. Stops
    /// waiting soon after `gone` says no one wants the answer.
    pub(crate) fn wait(
        self: &Arc<Self>,
        top: &Path,
        seen: u64,
        limit: Duration,
        gone: impl Fn() -> bool,
    ) -> Result<u64, String> {
        // Dropping a watcher waits for its thread, which may be waiting
        // for the lock to report a change: done unlocked.
        let stale = self.sweep();
        drop(stale);
        // Taken as it is found, so no sweep comes between.
        let mut state = self.state.lock().unwrap();
        if let Some(watch) = state.watched.get_mut(top) {
            watch.waiters += 1;
        } else {
            drop(state);
            let watcher = self.watcher(top)?;
            state = self.state.lock().unwrap();
            if let Some(watch) = state.watched.get_mut(top) {
                // Another waiter watched it meanwhile: this watcher goes,
                // unlocked.
                watch.waiters += 1;
                drop(state);
                drop(watcher);
                state = self.state.lock().unwrap();
            } else {
                state.clock += 1;
                let watch = Watch {
                    moved: state.clock,
                    at: Instant::now(),
                    waiters: 1,
                    idle_since: Instant::now(),
                    _watcher: watcher,
                };
                state.watched.insert(top.to_owned(), watch);
            }
        }
        let until = Instant::now() + limit;
        let mut first: Option<Instant> = None;
        let moved = loop {
            // Watches with a waiter aren't swept.
            let watch = &state.watched[top];
            let now = Instant::now();
            let wait = if watch.moved != seen {
                let first = *first.get_or_insert(now);
                let settled = (watch.at + QUIET).min(first + SETTLE);
                if now >= settled {
                    break watch.moved;
                }
                settled - now
            } else if now >= until || gone() {
                break watch.moved;
            } else {
                (until - now).min(Duration::from_secs(1))
            };
            state = self.moved.wait_timeout(state, wait).unwrap().0;
        };
        let watch = state.watched.get_mut(top).expect("watched");
        watch.waiters -= 1;
        if watch.waiters == 0 {
            watch.idle_since = Instant::now();
        }
        Ok(moved)
    }

    /// Takes out the watches no one waited on for [`LINGER`].
    fn sweep(&self) -> Vec<Watch> {
        let mut state = self.state.lock().unwrap();
        let stale: Vec<PathBuf> = (state.watched.iter())
            .filter(|(_, w)| w.waiters == 0 && w.idle_since.elapsed() >= LINGER)
            .map(|(top, _)| top.clone())
            .collect();
        (stale.iter())
            .filter_map(|top| state.watched.remove(top))
            .collect()
    }

    fn watcher(self: &Arc<Self>, top: &Path) -> Result<notify::RecommendedWatcher, String> {
        let linked = linked_git_dir(top);
        let common = linked.as_ref().map(|l| l.common.clone());
        let (weak, at): (Weak<Self>, _) = (Arc::downgrade(self), top.to_owned());
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let counts = match &event {
                    // A change it may have missed is one.
                    Err(_) => true,
                    Ok(event) if event.need_rescan() => true,
                    Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
                    Ok(event) => (event.paths.iter()).any(|p| counts(p, &at, linked.as_ref())),
                };
                if let (true, Some(watches)) = (counts, weak.upgrade()) {
                    watches.changed(&at);
                }
            })
            .map_err(|e| format!("cannot watch {}: {e}", top.display()))?;
        watcher
            .watch(top, RecursiveMode::Recursive)
            .map_err(|e| format!("cannot watch {}: {e}", top.display()))?;
        if let Some(common) = common {
            // Its index, HEAD and the branches: without them a commit, a
            // reset or the main checkout moving goes unseen.
            watcher
                .watch(&common, RecursiveMode::Recursive)
                .map_err(|e| format!("cannot watch {}: {e}", common.display()))?;
        }
        Ok(watcher)
    }

    fn changed(&self, top: &Path) {
        let mut state = self.state.lock().unwrap();
        state.clock += 1;
        let clock = state.clock;
        if let Some(watch) = state.watched.get_mut(top) {
            watch.moved = clock;
            watch.at = Instant::now();
            self.moved.notify_all();
        }
    }
}

/// A linked worktree's git directories.
struct Linked {
    /// Its own, with its index and HEAD.
    own: PathBuf,
    /// The repository's, with the branches, and holding `own`.
    common: PathBuf,
}

fn linked_git_dir(top: &Path) -> Option<Linked> {
    let text = std::fs::read_to_string(top.join(".git")).ok()?;
    let own = top
        .join(text.strip_prefix("gitdir:")?.trim())
        .canonicalize()
        .ok()?;
    let common = std::fs::read_to_string(own.join("commondir")).ok()?;
    let common = own.join(common.trim()).canonicalize().ok()?;
    Some(Linked { own, common })
}

/// Whether a change at `path` changes what the worktree at `top`, with
/// git directories `linked` if it is a linked worktree, compares: any
/// file but those in git's directories other than an index, HEAD and the
/// branches.
fn counts(path: &Path, top: &Path, linked: Option<&Linked>) -> bool {
    let git = |rel: &Path| {
        ["index", "HEAD", "packed-refs"]
            .iter()
            .any(|name| rel == Path::new(name))
            || rel.starts_with("refs/heads")
    };
    if let Some(linked) = linked {
        for dir in [&linked.own, &linked.common] {
            if let Ok(rel) = path.strip_prefix(dir) {
                return git(rel);
            }
        }
    }
    let Ok(rel) = path.strip_prefix(top) else {
        return false;
    };
    let mut parts = rel.components();
    match parts.next() {
        Some(Component::Normal(first)) if first == ".git" => git(parts.as_path()),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{Linked, Watches, counts};

    #[test]
    fn a_change_counts_unless_it_is_in_git_s_directories_but_an_index_head_or_branch() {
        let linked = Linked {
            own: "/repo/.git/worktrees/w".into(),
            common: "/repo/.git".into(),
        };
        for (path, expected) in [
            ("/w/src/a.rs", true),
            ("/w", true),
            ("/w/.github/x", true),
            ("/w/.git/index", true),
            ("/w/.git/HEAD", true),
            ("/w/.git/refs/heads/main", true),
            ("/w/.git/packed-refs", true),
            ("/w/.git/objects/ab/cd", false),
            ("/w/.git/index.lock", false),
            ("/w/.git", false),
            ("/repo/.git/worktrees/w/index", true),
            ("/repo/.git/worktrees/w/logs/HEAD", false),
            ("/repo/.git/HEAD", true),
            ("/repo/.git/refs/heads/feature/x", true),
            ("/repo/.git/refs/tags/v1", false),
            ("/repo/.git/objects/ab/cd", false),
            ("/elsewhere/a", false),
        ] {
            assert_eq!(
                counts(Path::new(path), Path::new("/w"), Some(&linked)),
                expected,
                "{path}"
            );
        }
    }

    /// A waiter learns of a file written in the worktree, and not of
    /// git's objects.
    #[test]
    fn a_wait_ends_when_a_file_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(top.join(".git/objects")).unwrap();
        let watches = Arc::new(Watches::default());
        // Not watched before: answered at once.
        let first = watches
            .wait(&top, 0, Duration::from_secs(5), || false)
            .unwrap();
        let waiting = {
            let (watches, top) = (watches.clone(), top.clone());
            std::thread::spawn(move || watches.wait(&top, first, Duration::from_secs(5), || false))
        };
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join("a.txt"), "a").unwrap();
        let moved = waiting.join().unwrap().unwrap();
        assert_ne!(moved, first);

        let quiet = {
            let (watches, top) = (watches.clone(), top.clone());
            std::thread::spawn(move || {
                watches.wait(&top, moved, Duration::from_millis(1500), || false)
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join(".git/objects/ab"), "x").unwrap();
        assert_eq!(quiet.join().unwrap().unwrap(), moved);
    }
}
