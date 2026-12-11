//! Waits for a worktree's files to change, so a client showing its changes
//! reads them again. A worktree is watched while clients wait on it, and
//! for a while after, so a client asking again soon misses nothing.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use chasm_catalog::Tools;
use notify::{EventKind, RecursiveMode, Watcher};

/// A change is answered once the files stayed the same this long...
const QUIET: Duration = Duration::from_millis(300);
/// ...or this long after the waiter saw it, if they keep changing.
const SETTLE: Duration = Duration::from_secs(2);
/// How long a worktree stays watched with no one waiting.
const LINGER: Duration = Duration::from_secs(60);

/// A wait as its client asked it: the connection and its request.
pub(crate) type Asked = (u64, u32);

pub(crate) struct Watches {
    state: Mutex<State>,
    moved: Condvar,
}

struct State {
    /// Counts the changes seen in every worktree, from when chasmd started:
    /// a worktree watched again starts past what was answered before.
    clock: u64,
    watched: HashMap<PathBuf, Watch>,
    /// The waits asked and not yet ended.
    asked: HashSet<Asked>,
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
        let start = (chasm_core::clock::system_ms() as u64).max(1);
        Self {
            state: Mutex::new(State {
                clock: start,
                watched: HashMap::new(),
                asked: HashSet::new(),
            }),
            moved: Condvar::new(),
        }
    }
}

impl Watches {
    /// Records the wait `asked` before it starts, so an [`Watches::end`]
    /// that comes first ends it. Its asker ends it once answered.
    pub(crate) fn ask(&self, asked: Asked) {
        self.state.lock().unwrap().asked.insert(asked);
    }

    /// Ends the wait `asked`, if it still waits.
    pub(crate) fn end(&self, asked: Asked) {
        if self.state.lock().unwrap().asked.remove(&asked) {
            self.moved.notify_all();
        }
    }

    /// Waits until the files of the worktree at `top`, or what git
    /// compares them to, changed since `seen` and settled, at most `limit`,
    /// and returns its last change's count. One not watched yet counts as
    /// changed. Files `git` says are ignored don't count. Stops waiting once
    /// `asked` is ended, or soon after `gone` says no one wants the answer.
    pub(crate) fn wait(
        self: &Arc<Self>,
        tools: &Tools,
        top: &Path,
        seen: u64,
        limit: Duration,
        asked: Asked,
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
            let watcher = self.watcher(tools, top)?;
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
            let wait = if !state.asked.contains(&asked) {
                break watch.moved;
            } else if watch.moved != seen {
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
        state.asked.remove(&asked);
        let watch = state.watched.get_mut(top).expect("watched");
        watch.waiters -= 1;
        if watch.waiters == 0 {
            watch.idle_since = Instant::now();
        }
        Ok(moved)
    }

    /// The count of the last change of the worktree at `top`, watching it
    /// from now, for [`LINGER`] past the last call, if it isn't. A change
    /// counts the moment it is seen, before a waiter is answered, so
    /// what was read after the count was taken is current for as long as
    /// the count is the same.
    pub(crate) fn stamp(self: &Arc<Self>, tools: &Tools, top: &Path) -> Result<u64, String> {
        let stale = self.sweep();
        drop(stale);
        {
            let mut state = self.state.lock().unwrap();
            if let Some(watch) = state.watched.get_mut(top) {
                watch.idle_since = Instant::now();
                return Ok(watch.moved);
            }
        }
        let watcher = self.watcher(tools, top)?;
        let mut state = self.state.lock().unwrap();
        if let Some(watch) = state.watched.get(top) {
            let moved = watch.moved;
            drop(state);
            drop(watcher);
            return Ok(moved);
        }
        state.clock += 1;
        let moved = state.clock;
        state.watched.insert(
            top.to_owned(),
            Watch {
                moved,
                at: Instant::now(),
                waiters: 0,
                idle_since: Instant::now(),
                _watcher: watcher,
            },
        );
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

    fn watcher(
        self: &Arc<Self>,
        tools: &Tools,
        top: &Path,
    ) -> Result<notify::RecommendedWatcher, String> {
        let linked = linked_git_dir(top);
        let common = linked.as_ref().map(|l| l.common.clone());
        let (weak, at): (Weak<Self>, _) = (Arc::downgrade(self), top.to_owned());
        let mut ignored = Ignored::new(tools, top);
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let counts = match &event {
                    // A change it may have missed is one.
                    Err(_) => true,
                    Ok(event) if event.need_rescan() => true,
                    Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
                    Ok(event) => (event.paths.iter())
                        .filter(|p| counts(p, &at, linked.as_ref()))
                        .any(|p| !ignored.is(p)),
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

    /// Counts a change in the worktree at `top`, as its files moving does.
    pub(crate) fn changed(&self, top: &Path) {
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

/// Which paths of a worktree git ignores, asked of git once a path and
/// kept until an ignore file changes. A directory git ignores holds no
/// file it doesn't (one holding a tracked file isn't ignored).
struct Ignored {
    tools: Tools,
    top: PathBuf,
    known: HashMap<PathBuf, bool>,
}

impl Ignored {
    fn new(tools: &Tools, top: &Path) -> Self {
        Self {
            tools: tools.clone(),
            top: top.to_owned(),
            known: HashMap::new(),
        }
    }

    /// Whether git ignores `path`, a file under the worktree or in its
    /// git directories (which aren't ignored).
    fn is(&mut self, path: &Path) -> bool {
        if path.file_name().is_some_and(|n| n == ".gitignore") || path.ends_with("info/exclude") {
            // What git ignores may have changed.
            self.known.clear();
        }
        let Ok(rel) = path.strip_prefix(&self.top) else {
            return false;
        };
        if rel.starts_with(".git") || rel.as_os_str().is_empty() {
            return false;
        }
        let mut unknown = Vec::new();
        for part in rel.ancestors().filter(|a| !a.as_os_str().is_empty()) {
            match self.known.get(part) {
                Some(true) => return true,
                Some(false) => {}
                None => unknown.push(part.to_owned()),
            }
        }
        if unknown.is_empty() {
            return false;
        }
        // Can't ask: counts it.
        let Some(found) = self.ask(&unknown) else {
            return false;
        };
        for part in unknown {
            let ignored = found.contains(&part);
            self.known.insert(part, ignored);
        }
        !found.is_empty()
    }

    /// The paths of `paths` git ignores.
    fn ask(&self, paths: &[PathBuf]) -> Option<HashSet<PathBuf>> {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let mut cmd = self.tools.command(&self.tools.git);
        cmd.arg("-C")
            .arg(&self.top)
            .args(["check-ignore", "-z", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = chasm_core::spawn::spawn(&mut cmd).ok()?;
        let written = child.stdin.take().is_some_and(|mut stdin| {
            (paths.iter()).all(|path| {
                stdin.write_all(path.as_os_str().as_bytes()).is_ok()
                    && stdin.write_all(b"\0").is_ok()
            })
        });
        // Waited on even when the paths didn't all go in, so it is reaped.
        let out = child.wait_with_output().ok()?;
        // 1: none is ignored.
        if !written || !matches!(out.status.code(), Some(0 | 1)) {
            return None;
        }
        Some(
            (out.stdout.split(|b| *b == 0))
                .filter(|p| !p.is_empty())
                .map(|p| PathBuf::from(std::ffi::OsString::from_vec(p.to_vec())))
                .collect(),
        )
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
/// file but those in git's directories other than an index, HEAD, the
/// branches and `info/exclude`.
fn counts(path: &Path, top: &Path, linked: Option<&Linked>) -> bool {
    let git = |rel: &Path| {
        ["index", "HEAD", "packed-refs", "info/exclude"]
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

    use super::{Linked, Tools, Watches, counts};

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
            ("/repo/.git/info/exclude", true),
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

    /// A repository at a new temporary directory ignoring `target/` and
    /// `*.log` itself, whatever the user's global ignores.
    fn repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().canonicalize().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&top)
            .status()
            .unwrap();
        assert!(init.success());
        fs::write(top.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::create_dir_all(top.join("target/debug")).unwrap();
        (tmp, top)
    }

    fn wait_in_thread(
        watches: &Arc<Watches>,
        top: &Path,
        seen: u64,
        limit: Duration,
        asked: super::Asked,
    ) -> std::thread::JoinHandle<Result<u64, String>> {
        let (watches, top) = (watches.clone(), top.to_owned());
        watches.ask(asked);
        std::thread::spawn(move || {
            watches.wait(&Tools::inherit(), &top, seen, limit, asked, || false)
        })
    }

    /// A waiter learns of a file written in the worktree, and not of
    /// git's objects or of files git ignores.
    #[test]
    fn a_wait_ends_when_a_file_git_does_not_ignore_changes() {
        let (_tmp, top) = repo();
        let watches = Arc::new(Watches::default());
        let long = Duration::from_secs(5);
        // Not watched before: answered at once.
        let first = wait_in_thread(&watches, &top, 0, long, (1, 1))
            .join()
            .unwrap()
            .unwrap();

        let quiet = wait_in_thread(&watches, &top, first, Duration::from_millis(1500), (1, 2));
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join(".git/objects/ab"), "x").unwrap();
        for n in 0..20 {
            fs::write(top.join(format!("target/debug/out{n}")), "x").unwrap();
        }
        fs::write(top.join("debug.log"), "x").unwrap();
        fs::remove_file(top.join("debug.log")).unwrap();
        assert_eq!(
            quiet.join().unwrap().unwrap(),
            first,
            "ignored files moved it"
        );

        let waiting = wait_in_thread(&watches, &top, first, long, (1, 3));
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join("a.txt"), "a").unwrap();
        let moved = waiting.join().unwrap().unwrap();
        assert_ne!(moved, first);

        // An ignore file changing counts, and what it ignores is asked again.
        let waiting = wait_in_thread(&watches, &top, moved, long, (1, 4));
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join(".gitignore"), "").unwrap();
        let after = waiting.join().unwrap().unwrap();
        assert_ne!(after, moved);
        let waiting = wait_in_thread(&watches, &top, after, long, (1, 5));
        std::thread::sleep(Duration::from_millis(300));
        fs::write(top.join("target/debug/out0"), "y").unwrap();
        assert_ne!(
            waiting.join().unwrap().unwrap(),
            after,
            "target/ no longer ignored"
        );
    }

    /// Ending a wait answers it at once, as it was; one ended before it
    /// started doesn't wait at all.
    #[test]
    fn an_ended_wait_answers_at_once() {
        let (_tmp, top) = repo();
        let watches = Arc::new(Watches::default());
        let long = Duration::from_secs(20);
        let first = wait_in_thread(&watches, &top, 0, long, (1, 1))
            .join()
            .unwrap()
            .unwrap();

        let started = std::time::Instant::now();
        let waiting = wait_in_thread(&watches, &top, first, long, (1, 2));
        // Another client's wait isn't ended with it.
        let other = wait_in_thread(&watches, &top, first, Duration::from_secs(2), (2, 2));
        std::thread::sleep(Duration::from_millis(300));
        watches.end((1, 2));
        assert_eq!(waiting.join().unwrap().unwrap(), first);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(other.join().unwrap().unwrap(), first);
        assert!(
            started.elapsed() >= Duration::from_secs(2),
            "the other wait ended early"
        );

        watches.ask((1, 3));
        watches.end((1, 3));
        let started = std::time::Instant::now();
        let answered = watches.wait(&Tools::inherit(), &top, first, long, (1, 3), || false);
        assert_eq!(answered.unwrap(), first);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
