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
pub(crate) const RETRY: Duration = Duration::from_secs(30);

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
    next_sweep: Instant,
    #[cfg(test)]
    examined: usize,
    watched: HashMap<PathBuf, Watch>,
    failed: HashMap<PathBuf, FailedWatch>,
    /// The waits asked and not yet ended.
    asked: HashSet<Asked>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Directory {
    top: (u64, u64),
    git: Option<(u64, u64)>,
}

struct FailedWatch {
    directory: Directory,
    retry_at: Instant,
    error: String,
}

/// A new watch advances both counts, including after an observation gap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamp {
    pub moved: u64,
    pub shared: u64,
}

struct Watch {
    directory: Directory,
    shared: u64,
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
                next_sweep: Instant::now(),
                #[cfg(test)]
                examined: 0,
                watched: HashMap::new(),
                failed: HashMap::new(),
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
        self.cleanup();
        self.acquire(tools, top, true)?;
        let mut state = self.state.lock().unwrap();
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
        self.cleanup();
        self.diff_stamp(tools, top).map(|s| s.moved)
    }

    pub(crate) fn diff_stamp(self: &Arc<Self>, tools: &Tools, top: &Path) -> Result<Stamp, String> {
        self.acquire(tools, top, false)
    }

    /// Pin a waiter's watch before releasing the lock. A deleted and
    /// recreated directory needs a new native watch even at the same path.
    fn acquire(self: &Arc<Self>, tools: &Tools, top: &Path, waiter: bool) -> Result<Stamp, String> {
        self.acquire_with(top, waiter, || self.watcher(tools, top))
    }

    fn acquire_with(
        &self,
        top: &Path,
        waiter: bool,
        mut register: impl FnMut() -> Result<notify::RecommendedWatcher, String>,
    ) -> Result<Stamp, String> {
        use chasm_core::os::file_identity;
        let identity = || {
            file_identity(top)
                .map(|top_id| Directory {
                    top: top_id,
                    git: file_identity(&top.join(".git")).ok(),
                })
                .map_err(|e| format!("cannot watch {}: {e}", top.display()))
        };
        let directory = identity()?;
        let mut replacement = None;
        loop {
            let mut state = self.state.lock().unwrap();
            if let Some(watch) = state.watched.get_mut(top)
                && watch.directory == directory
            {
                watch.idle_since = Instant::now();
                watch.waiters += usize::from(waiter);
                return Ok(Stamp {
                    moved: watch.moved,
                    shared: watch.shared,
                });
            }
            if let Some(watcher) = replacement {
                state.failed.remove(top);
                state.clock += 1;
                let moved = state.clock;
                let waiters = state.watched.get(top).map_or(0, |w| w.waiters) + usize::from(waiter);
                let old = state.watched.insert(
                    top.to_owned(),
                    Watch {
                        directory,
                        moved,
                        shared: moved,
                        at: Instant::now(),
                        waiters,
                        idle_since: Instant::now(),
                        _watcher: watcher,
                    },
                );
                self.moved.notify_all();
                // Dropping a watcher joins a thread that may need the lock.
                drop(state);
                drop(old);
                return Ok(Stamp {
                    moved,
                    shared: moved,
                });
            }
            if let Some(failure) = state.failed.get(top)
                && failure.directory == directory
                && Instant::now() < failure.retry_at
            {
                return Err(failure.error.clone());
            }
            drop(state);
            let result = register();
            if identity()? != directory {
                return Err(format!(
                    "directory changed while watching {}",
                    top.display()
                ));
            }
            replacement = Some(result.inspect_err(|error| {
                self.state.lock().unwrap().failed.insert(
                    top.to_owned(),
                    FailedWatch {
                        directory,
                        retry_at: Instant::now() + RETRY,
                        error: error.clone(),
                    },
                );
            })?);
        }
    }

    /// Called once per diff polling pass, even when no checkout is followed.
    pub(crate) fn cleanup(&self) {
        drop(self.sweep());
    }

    /// Takes out the watches no one waited on for [`LINGER`].
    fn sweep(&self) -> Vec<Watch> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if now < state.next_sweep {
            return Vec::new();
        }
        // Polling every checkout pays for at most one scan per second.
        state.next_sweep = now + Duration::from_secs(1);
        state.failed.retain(|_, failure| now < failure.retry_at);
        #[cfg(test)]
        {
            state.examined += state.watched.len();
        }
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
        let linked =
            linked_git_dir(top).map_err(|e| format!("cannot watch {}: {e}", top.display()))?;
        let common = linked.as_ref().map(|l| l.common.clone());
        let (weak, at): (Weak<Self>, _) = (Arc::downgrade(self), top.to_owned());
        let mut ignored = Ignored::new(tools, top);
        let process = move |event: notify::Result<notify::Event>| {
            let change = match event {
                Err(_) => Change::Shared,
                Ok(event) if event.need_rescan() => Change::Shared,
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => Change::None,
                Ok(event) if event.paths.is_empty() => Change::Shared,
                #[cfg(windows)]
                Ok(event)
                    if matches!(
                        event.kind,
                        EventKind::Modify(notify::event::ModifyKind::Any)
                    ) && event.paths.iter().all(|p| p.is_dir()) =>
                {
                    Change::None
                }
                Ok(event) => event
                    .paths
                    .iter()
                    .map(|p| match classify(p, &at, linked.as_ref()) {
                        Change::Local if ignored.is(p) => Change::None,
                        change => change,
                    })
                    .max()
                    .unwrap_or(Change::Shared),
            };
            if change >= Change::Index {
                // A force-added path may no longer be ignored.
                ignored.known.clear();
            }
            if change != Change::None
                && let Some(watches) = weak.upgrade()
            {
                watches.record(&at, change);
            }
        };
        #[cfg(unix)]
        let handler = process;
        // Windows delivers changes in an I/O completion callback. Running
        // git there can block further completions, including pipe reads.
        #[cfg(windows)]
        let handler = {
            let mut process = process;
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for event in receive {
                    process(event);
                }
            });
            move |event| {
                let _ = send.send(event);
            }
        };
        let mut watcher = notify::recommended_watcher(handler)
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
        self.record(top, Change::Shared);
    }

    /// Wake the checkout's Changes panel without invalidating sibling stats.
    pub(crate) fn target_retry(&self, top: &Path) {
        self.record(top, Change::Local);
    }

    fn record(&self, top: &Path, change: Change) {
        let mut state = self.state.lock().unwrap();
        state.clock += 1;
        let clock = state.clock;
        if let Some(watch) = state.watched.get_mut(top) {
            watch.moved = clock;
            if change == Change::Shared {
                watch.shared = clock;
            }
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
        #[cfg(unix)]
        use std::os::unix::ffi::OsStringExt;
        let mut cmd = self.tools.command(&self.tools.git);
        #[cfg(windows)]
        cmd.current_dir(&self.top);
        #[cfg(unix)]
        cmd.arg("-C").arg(&self.top);
        cmd.args(["check-ignore", "-z", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = chasm_core::spawn::spawn(&mut cmd).ok()?;
        let written = child.stdin.take().is_some_and(|mut stdin| {
            (paths.iter()).all(|path| {
                stdin.write_all(path.as_os_str().as_encoded_bytes()).is_ok()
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
                .map(|p| {
                    #[cfg(unix)]
                    {
                        PathBuf::from(std::ffi::OsString::from_vec(p.to_vec()))
                    }
                    #[cfg(windows)]
                    {
                        PathBuf::from(String::from_utf8_lossy(p).as_ref())
                    }
                })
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

fn linked_git_dir(top: &Path) -> std::io::Result<Option<Linked>> {
    let dot_git = top.join(".git");
    if dot_git.is_dir() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(dot_git)?;
    let dir = text
        .strip_prefix("gitdir:")
        .ok_or_else(|| std::io::Error::other("invalid gitfile"))?;
    let own = top.join(dir.trim()).canonicalize()?;
    let common = match std::fs::read_to_string(own.join("commondir")) {
        Ok(path) => own.join(path.trim()).canonicalize()?,
        // A separate git directory or a submodule has no commondir.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && own.join("objects").is_dir() => {
            own.clone()
        }
        Err(e) => return Err(e),
    };
    Ok(Some(Linked { own, common }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    None,
    Local,
    Index,
    Shared,
}

/// Only an index belongs exclusively to its checkout. Linked watchers
/// also see the main checkout's index through the common directory.
fn classify(path: &Path, top: &Path, linked: Option<&Linked>) -> Change {
    let git = |rel: &Path, own: bool| {
        if own && rel == Path::new("index") {
            Change::Index
        } else if [
            "HEAD",
            "packed-refs",
            "config",
            "config.worktree",
            "info/exclude",
            "info/attributes",
            "shallow",
        ]
        .iter()
        .any(|name| rel == Path::new(name))
            || rel.starts_with("refs")
            || rel.starts_with("reftable")
        {
            Change::Shared
        } else {
            Change::None
        }
    };
    if let Some(linked) = linked {
        if let Ok(rel) = path.strip_prefix(&linked.own) {
            return git(rel, true);
        }
        if let Ok(rel) = path.strip_prefix(&linked.common) {
            return git(rel, false);
        }
    }
    let Ok(rel) = path.strip_prefix(top) else {
        return Change::None;
    };
    let mut parts = rel.components();
    match parts.next() {
        Some(Component::Normal(first)) if first == ".git" => git(parts.as_path(), true),
        _ if [".workmux.yaml", ".workmux.yml"]
            .iter()
            .any(|name| rel == Path::new(name)) =>
        {
            Change::Shared
        }
        _ => Change::Local,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{Change, Linked, Tools, Watches, classify};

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
            ("/repo/.git/refs/tags/v1", true),
            ("/repo/.git/info/exclude", true),
            ("/repo/.git/objects/ab/cd", false),
            ("/elsewhere/a", false),
        ] {
            assert_eq!(
                classify(Path::new(path), Path::new("/w"), Some(&linked)) != Change::None,
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn failed_registration_backs_off_per_directory() {
        let (_tmp, top) = repo();
        let path = top.join("checkout");
        fs::create_dir_all(path.join(".git")).unwrap();
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        let mut attempts = 0;
        for _ in 0..120 {
            let result = watches.acquire_with(&path, false, || {
                attempts += 1;
                Err("recursive watch failed".into())
            });
            assert_eq!(result.unwrap_err(), "recursive watch failed");
            watches.diff_stamp(&tools, &top).unwrap();
        }
        assert_eq!(attempts, 1);
        watches
            .state
            .lock()
            .unwrap()
            .failed
            .get_mut(&path)
            .unwrap()
            .retry_at -= super::RETRY;
        let first = watches.diff_stamp(&tools, &path).unwrap();
        fs::rename(&path, top.join("old")).unwrap();
        fs::create_dir_all(path.join(".git")).unwrap();
        assert!(
            watches
                .acquire_with(&path, false, || Err("failed".into()))
                .is_err()
        );
        fs::rename(&path, top.join("another")).unwrap();
        fs::create_dir_all(path.join(".git")).unwrap();
        assert!(watches.diff_stamp(&tools, &path).unwrap().shared > first.shared);
    }

    #[test]
    fn watches_rebound_git_metadata() {
        let (_tmp, top) = repo();
        let path = top.join("checkout");
        fs::create_dir_all(path.join(".git")).unwrap();
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        watches.diff_stamp(&tools, &path).unwrap();
        fs::rename(path.join(".git"), top.join("old")).unwrap();
        fs::write(path.join(".git"), "gitdir: ../.git\n").unwrap();
        let mut registered = false;
        watches
            .acquire_with(&path, false, || {
                registered = true;
                watches.watcher(&tools, &path)
            })
            .unwrap();
        assert!(registered);
    }

    #[test]
    fn watches_a_recreated_checkout() {
        let (_tmp, top) = repo();
        let path = top.join("checkout");
        fs::create_dir_all(path.join(".git")).unwrap();
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        let first = watches.stamp(&tools, &path).unwrap();
        fs::rename(&path, top.join("old")).unwrap();
        assert!(watches.stamp(&tools, &path).is_err());
        fs::create_dir_all(path.join(".git")).unwrap();
        let seen = watches.stamp(&tools, &path).unwrap();
        assert!(watches.diff_stamp(&tools, &path).unwrap().shared > first);
        fs::write(path.join("new"), "edit").unwrap();
        let moved = wait_in_thread(&watches, &path, seen, Duration::from_secs(2), (1, 1))
            .join()
            .unwrap()
            .unwrap();
        assert_ne!(seen, moved);
    }

    #[test]
    fn tracks_edits_after_force_adding_an_ignored_file() {
        let (_tmp, top) = repo();
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        let path = top.join("a.log");
        let first = watches.stamp(&tools, &top).unwrap();
        fs::write(&path, "ignored").unwrap();
        fs::write(top.join("barrier"), "barrier").unwrap();
        let wait = |seen| {
            wait_in_thread(&watches, &top, seen, Duration::from_secs(2), (1, 1))
                .join()
                .unwrap()
                .unwrap()
        };
        let before = wait(first);
        assert!(
            std::process::Command::new("git")
                .current_dir(&top)
                .args(["add", "-f", "a.log"])
                .status()
                .unwrap()
                .success()
        );
        let staged = wait(before);
        assert_ne!(before, staged);
        fs::write(&path, "tracked").unwrap();
        assert_ne!(staged, wait(staged));
    }

    #[test]
    fn only_checkout_files_and_its_own_index_are_local() {
        let linked = Linked {
            own: "/repo/.git/worktrees/w".into(),
            common: "/repo/.git".into(),
        };
        let change = |path: &str| classify(Path::new(path), Path::new("/w"), Some(&linked));
        assert_eq!(change("/w/src/lib.rs"), Change::Local);
        assert_eq!(change("/repo/.git/worktrees/w/index"), Change::Index);
        assert_eq!(change("/repo/.git/index"), Change::None);
        for path in [
            "/w/.workmux.yml",
            "/w/.workmux.yaml",
            "/repo/.git/config",
            "/repo/.git/worktrees/w/config.worktree",
            "/repo/.git/worktrees/w/HEAD",
            "/repo/.git/HEAD",
            "/repo/.git/packed-refs",
            "/repo/.git/refs/remotes/origin/HEAD",
            "/repo/.git/refs/heads/main",
        ] {
            assert_eq!(change(path), Change::Shared, "{path}");
        }
    }

    #[test]
    fn watches_a_separate_git_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().canonicalize().unwrap().join("checkout");
        let external = top.with_file_name("git");
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "--separate-git-dir"])
                .current_dir(tmp.path())
                .args(["git", "checkout"])
                .status()
                .unwrap()
                .success()
        );
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        let first = watches.diff_stamp(&tools, &top).unwrap();
        fs::write(external.join("config"), "[core]\n").unwrap();
        watches.ask((1, 1));
        watches
            .wait(
                &tools,
                &top,
                first.moved,
                Duration::from_secs(2),
                (1, 1),
                || false,
            )
            .unwrap();
        assert_ne!(
            first.shared,
            watches.diff_stamp(&tools, &top).unwrap().shared
        );
    }

    #[test]
    fn idle_poll_scans_once_and_lingers_past_waiters() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = Tools::inherit();
        let watches = Arc::new(Watches::default());
        let mut paths = Vec::new();
        for n in [8, 32] {
            while paths.len() < n {
                let path = tmp.path().join(paths.len().to_string());
                fs::create_dir_all(path.join(".git")).unwrap();
                watches.stamp(&tools, &path).unwrap();
                paths.push(path);
            }
            {
                let mut state = watches.state.lock().unwrap();
                state.next_sweep = std::time::Instant::now();
                state.examined = 0;
            }
            watches.cleanup();
            for path in &paths {
                watches.state.lock().unwrap().next_sweep = std::time::Instant::now();
                watches.diff_stamp(&tools, path).unwrap();
            }
            assert_eq!(watches.state.lock().unwrap().examined, n);
        }
        let first = watches.diff_stamp(&tools, &paths[0]).unwrap();
        {
            let mut state = watches.state.lock().unwrap();
            state.next_sweep = std::time::Instant::now();
            for path in &paths[..2] {
                state.watched.get_mut(path).unwrap().idle_since -= super::LINGER;
            }
            state.watched.get_mut(&paths[1]).unwrap().waiters = 1;
        }
        assert_eq!(watches.sweep().len(), 1);
        assert!(
            watches
                .state
                .lock()
                .unwrap()
                .watched
                .contains_key(&paths[1])
        );
        assert!(watches.diff_stamp(&tools, &paths[0]).unwrap().shared > first.shared);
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
