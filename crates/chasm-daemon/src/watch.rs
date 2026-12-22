//! Waits for a worktree's files to change, so a client showing its changes
//! reads them again. A worktree is watched while clients wait on it, and
//! for a while after, so a client asking again soon misses nothing.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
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
    // Callbacks share only the stamps and condition variable. They must
    // never own or join the watcher that calls them.
    registry: Mutex<Registry>,
    state: Arc<Mutex<State>>,
    moved: Arc<Condvar>,
}

#[derive(Default)]
struct Registry {
    watchers: HashMap<PathBuf, notify::RecommendedWatcher>,
    retry: HashSet<PathBuf>,
}

struct Member {
    top: PathBuf,
    directory: Directory,
    linked: Option<Linked>,
    tools: Tools,
}

impl Member {
    fn new(tools: &Tools, top: &Path, directory: Directory) -> Result<Self, String> {
        Ok(Self {
            top: top.to_owned(),
            directory,
            linked: linked_git_dir(top)
                .map_err(|e| format!("cannot watch {}: {e}", top.display()))?,
            tools: tools.clone(),
        })
    }

    fn common(&self) -> PathBuf {
        self.linked
            .as_ref()
            .map_or_else(|| self.top.join(".git"), |l| l.common.clone())
    }
}

fn identity(top: &Path) -> Option<Directory> {
    use chasm_core::os::file_identity;
    Some(Directory {
        top: file_identity(top).ok()?,
        git: file_identity(&top.join(".git")).ok(),
    })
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

/// A new watch advances the moved and shared counts after an observation gap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamp {
    pub moved: u64,
    pub shared: u64,
    /// A hint that a checkout's HEAD may no longer match the catalog.
    pub heads: u64,
}

struct Watch {
    member: Option<Arc<Member>>,
    shared: u64,
    heads: u64,
    /// The `clock` at its last change.
    moved: u64,
    /// When it last changed.
    at: Instant,
    waiters: usize,
    /// When the last waiter left.
    idle_since: Instant,
}

impl Default for Watches {
    fn default() -> Self {
        let start = (chasm_core::clock::system_ms() as u64).max(1);
        Self {
            registry: Mutex::default(),
            state: Arc::new(Mutex::new(State {
                clock: start,
                next_sweep: Instant::now(),
                #[cfg(test)]
                examined: 0,
                watched: HashMap::new(),
                failed: HashMap::new(),
                asked: HashSet::new(),
            })),
            moved: Arc::default(),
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
    fn acquire(&self, tools: &Tools, top: &Path, waiter: bool) -> Result<Stamp, String> {
        let mut registry = self.registry.lock().unwrap();
        self.prepare(&mut registry, tools, [top]);
        self.sample(top, waiter)
    }

    /// Register a catalog's new checkouts together so backends such as
    /// FSEvents can start a single stream with all its roots.
    pub(crate) fn diff_stamps<'a>(
        &self,
        tools: &Tools,
        paths: impl Iterator<Item = Option<&'a Path>>,
    ) -> Vec<Option<Stamp>> {
        let paths: Vec<_> = paths.collect();
        let mut registry = self.registry.lock().unwrap();
        self.prepare(&mut registry, tools, paths.iter().flatten().copied());
        paths
            .into_iter()
            .map(|p| p.and_then(|top| self.sample(top, false).ok()))
            .collect()
    }

    fn sample(&self, top: &Path, waiter: bool) -> Result<Stamp, String> {
        let mut state = self.state.lock().unwrap();
        if let Some(watch) = state.watched.get_mut(top)
            && watch.member.is_some()
        {
            watch.idle_since = Instant::now();
            watch.waiters += usize::from(waiter);
            return Ok(Stamp {
                moved: watch.moved,
                shared: watch.shared,
                heads: watch.heads,
            });
        }
        Err(state.failed.get(top).map_or_else(
            || format!("cannot watch {}", top.display()),
            |f| f.error.clone(),
        ))
    }

    fn prepare<'a>(
        &self,
        registry: &mut Registry,
        tools: &Tools,
        paths: impl IntoIterator<Item = &'a Path>,
    ) {
        let mut groups = HashMap::<PathBuf, Vec<Arc<Member>>>::new();
        for top in paths {
            let directory = identity(top);
            let mut state = self.state.lock().unwrap();
            if let Some(watch) = state.watched.get_mut(top)
                && let Some(member) = &watch.member
            {
                if Some(member.directory) == directory {
                    continue;
                }
                groups.entry(member.common()).or_default();
                watch.member = None;
                state.record(top, Change::Shared, &self.moved);
            }
            let Some(directory) = directory else { continue };
            if state
                .failed
                .get(top)
                .is_some_and(|f| f.directory == directory && Instant::now() < f.retry_at)
            {
                continue;
            }
            drop(state);
            match Member::new(tools, top, directory) {
                Ok(member) => groups
                    .entry(member.common())
                    .or_default()
                    .push(Arc::new(member)),
                Err(error) => self.fail(top, directory, error),
            }
        }
        for (common, additions) in groups {
            self.update(registry, &common, &additions);
        }
    }

    fn fail(&self, top: &Path, directory: Directory, error: String) {
        self.state.lock().unwrap().failed.insert(
            top.to_owned(),
            FailedWatch {
                directory,
                retry_at: Instant::now() + RETRY,
                error,
            },
        );
    }

    fn update(&self, registry: &mut Registry, common: &Path, additions: &[Arc<Member>]) {
        let mut members: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .watched
            .values()
            .filter_map(|w| w.member.clone())
            .filter(|m| m.common() == common)
            .collect();
        // A missing sibling must not prevent registration of a live checkout.
        members.retain(|m| {
            if identity(&m.top) == Some(m.directory) {
                return true;
            }
            let mut state = self.state.lock().unwrap();
            state.watched.get_mut(&m.top).unwrap().member = None;
            state.record(&m.top, Change::Shared, &self.moved);
            false
        });
        members.extend_from_slice(additions);
        if members.is_empty() {
            registry.watchers.remove(common);
            registry.retry.remove(common);
            return;
        }

        // Keep the old stream live until its replacement is ready. Joining
        // either stream while holding state could block its callback forever.
        let watcher = match self.watcher(common, &members) {
            Ok(watcher) => watcher,
            Err(error) => {
                if additions.len() > 1 {
                    for member in additions {
                        self.update(registry, common, std::slice::from_ref(member));
                    }
                } else {
                    if let Some(m) = additions.first() {
                        self.fail(&m.top, m.directory, error);
                    }
                    if registry.watchers.contains_key(common) {
                        registry.retry.insert(common.to_owned());
                    }
                }
                return;
            }
        };
        registry.retry.remove(common);
        let old = registry.watchers.insert(common.to_owned(), watcher);
        // A backend may discard queued events on shutdown. Advance every
        // surviving stamp after registration to cover that observation gap.
        let mut state = self.state.lock().unwrap();
        state.clock += 1;
        let moved = state.clock;
        for member in members {
            let top = &member.top;
            state.failed.remove(top);
            let watch = state.watched.entry(top.clone()).or_insert_with(|| Watch {
                member: None,
                moved,
                shared: moved,
                heads: 0,
                at: Instant::now(),
                waiters: 0,
                idle_since: Instant::now(),
            });
            watch.member = Some(member);
            watch.moved = moved;
            watch.shared = moved;
            watch.at = Instant::now();
        }
        self.moved.notify_all();
        drop(state);
        drop(old);
    }

    /// Called once per diff polling pass, even when no checkout is followed.
    pub(crate) fn cleanup(&self) {
        self.sweep();
    }

    fn sweep(&self) -> usize {
        let mut registry = self.registry.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if now < state.next_sweep {
            return 0;
        }
        state.next_sweep = now + Duration::from_secs(1);
        state.failed.retain(|_, failure| now < failure.retry_at);
        let before = state.watched.len();
        #[cfg(test)]
        {
            state.examined += before;
        }
        let mut dirty = std::mem::take(&mut registry.retry);
        state.watched.retain(|_, watch| {
            if watch.waiters > 0 || watch.idle_since.elapsed() < LINGER {
                return true;
            }
            if let Some(member) = &watch.member {
                dirty.insert(member.common());
            }
            false
        });
        let removed = before - state.watched.len();
        drop(state);
        for common in dirty {
            self.update(&mut registry, &common, &[]);
        }
        removed
    }

    fn watcher(
        &self,
        common: &Path,
        members: &[Arc<Member>],
    ) -> Result<notify::RecommendedWatcher, String> {
        let state = self.state.clone();
        let moved = self.moved.clone();
        let mut routes: Vec<_> = members
            .iter()
            .map(|m| (m.clone(), Ignored::new(&m.tools, &m.top)))
            .collect();
        let git_dir = common.to_owned();
        let process = move |event: notify::Result<notify::Event>| {
            let broadcast = event.as_ref().ok().and_then(|e| common_change(e, &git_dir));
            if broadcast == Some(Change::None) {
                return;
            }
            for (member, ignored) in &mut routes {
                let change = match (&event, broadcast) {
                    (_, Some(change)) => change,
                    (Err(_), _) => Change::Shared,
                    (Ok(event), None) => event
                        .paths
                        .iter()
                        .map(|p| match classify(p, &member.top, member.linked.as_ref()) {
                            Change::Local if ignored.is(p) => Change::None,
                            change => change,
                        })
                        .max()
                        .unwrap_or(Change::Shared),
                };
                if change >= Change::Index {
                    ignored.known.clear();
                }
                if change != Change::None {
                    let mut state = state.lock().unwrap();
                    if state
                        .watched
                        .get(&member.top)
                        .and_then(|w| w.member.as_ref())
                        .is_some_and(|m| Arc::ptr_eq(m, member))
                    {
                        state.record(&member.top, change, &moved);
                    }
                }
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
        let mut watcher = notify::recommended_watcher(handler).map_err(|e| e.to_string())?;
        let mut roots: Vec<_> = members.iter().map(|m| m.top.as_path()).collect();
        if !roots.iter().any(|root| common.starts_with(root)) {
            roots.push(common);
        }
        let mut paths = watcher.paths_mut();
        for root in roots {
            paths
                .add(root, RecursiveMode::Recursive)
                .map_err(|e| format!("cannot watch {}: {e}", root.display()))?;
        }
        paths.commit().map_err(|e| e.to_string())?;
        if let Some(m) = members
            .iter()
            .find(|m| identity(&m.top) != Some(m.directory))
        {
            return Err(format!(
                "directory changed while watching {}",
                m.top.display()
            ));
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
        self.state.lock().unwrap().record(top, change, &self.moved);
    }
}

impl State {
    fn record(&mut self, top: &Path, change: Change, moved: &Condvar) {
        self.clock += 1;
        let clock = self.clock;
        if let Some(watch) = self.watched.get_mut(top) {
            watch.moved = clock;
            if change >= Change::Shared {
                watch.shared = clock;
            }
            if change == Change::Heads {
                watch.heads = clock;
            }
            watch.at = Instant::now();
            moved.notify_all();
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
    let own = chasm_core::os::canonicalize(top.join(dir.trim()))?;
    let common = match std::fs::read_to_string(own.join("commondir")) {
        Ok(path) => chasm_core::os::canonicalize(own.join(path.trim()))?,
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
    Heads,
}

/// Classify common metadata once, especially the volume of object writes.
/// Indexes and linked metadata need the owning checkout. A rename can
/// cross roots, so classify both ends for each member.
fn common_change(event: &notify::Event, common: &Path) -> Option<Change> {
    if event.need_rescan() {
        return Some(Change::Shared);
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return Some(Change::None);
    }
    #[cfg(windows)]
    if matches!(
        event.kind,
        EventKind::Modify(notify::event::ModifyKind::Any)
    ) && !event.paths.is_empty()
        && event.paths.iter().all(|p| p.is_dir())
    {
        return Some(Change::None);
    }
    match event.paths.as_slice() {
        [] => Some(Change::Shared),
        [path] => {
            let rel = path.strip_prefix(common).ok()?;
            if rel == Path::new("index") || rel.starts_with("worktrees") || operation(rel) {
                return None;
            }
            Some(git(rel, false))
        }
        _ => None,
    }
}

/// What a stopped rebase, merge or cherry-pick keeps in a checkout's own
/// git directory.
fn operation(rel: &Path) -> bool {
    [
        "rebase-merge",
        "rebase-apply",
        "REBASE_HEAD",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
    ]
    .iter()
    .any(|name| rel.starts_with(name))
}

fn git(rel: &Path, own: bool) -> Change {
    if own && rel == Path::new("index") {
        Change::Index
    } else if own && operation(rel) {
        Change::Local
    } else if rel == Path::new("HEAD")
        || rel == Path::new("packed-refs")
        || rel.starts_with("refs/heads")
        || rel.starts_with("reftable")
    {
        Change::Heads
    } else if [
        "config",
        "config.worktree",
        "info/exclude",
        "info/attributes",
        "shallow",
    ]
    .iter()
    .any(|name| rel == Path::new(name))
        || rel.starts_with("refs")
    {
        Change::Shared
    } else {
        Change::None
    }
}

fn classify(path: &Path, top: &Path, linked: Option<&Linked>) -> Change {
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
        _ if rel
            .file_name()
            .is_some_and(|name| name == chasm_worktree::config::PROJECT_FILE) =>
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
            ("/repo/.git/worktrees/w/rebase-merge", true),
            ("/repo/.git/worktrees/w/rebase-merge/stopped-sha", true),
            ("/repo/.git/worktrees/w/rebase-apply/next", true),
            ("/repo/.git/worktrees/w/REBASE_HEAD", true),
            ("/repo/.git/rebase-merge/done", false),
            ("/repo/.git/refs/remotes/origin/w", true),
            ("/repo/.git/shallow", true),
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
        fs::create_dir(&path).unwrap();
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        fs::write(path.join(".git"), "invalid").unwrap();
        let error = watches.diff_stamp(&tools, &path).unwrap_err();
        fs::write(path.join(".git"), "gitdir: ../.git\n").unwrap();
        for _ in 0..120 {
            assert_eq!(watches.diff_stamp(&tools, &path).unwrap_err(), error);
            watches.diff_stamp(&tools, &top).unwrap();
        }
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
        fs::create_dir(&path).unwrap();
        fs::write(path.join(".git"), "invalid").unwrap();
        assert!(watches.diff_stamp(&tools, &path).is_err());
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
        watches.diff_stamp(&tools, &path).unwrap();
        let registry = watches.registry.lock().unwrap();
        assert_eq!(registry.watchers.len(), 1);
        assert!(registry.watchers.contains_key(&top.join(".git")));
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
            "/w/.chasm.yaml",
            "/repo/.git/config",
            "/repo/.git/worktrees/w/config.worktree",
            "/repo/.git/refs/remotes/origin/HEAD",
            "/repo/.git/refs/tags/v1",
        ] {
            assert_eq!(change(path), Change::Shared, "{path}");
        }
        for path in [
            "/repo/.git/worktrees/w/HEAD",
            "/repo/.git/HEAD",
            "/repo/.git/packed-refs",
            "/repo/.git/refs/heads/main",
        ] {
            assert_eq!(change(path), Change::Heads, "{path}");
        }
    }

    #[test]
    fn rescan_overrides_object_filtering() {
        let common = Path::new("/repo/.git");
        let object = notify::Event::new(notify::EventKind::Any).add_path(common.join("objects/ab"));
        assert_eq!(super::common_change(&object, common), Some(Change::None));
        let rescan = object.set_flag(notify::event::Flag::Rescan);
        assert_eq!(super::common_change(&rescan, common), Some(Change::Shared));
    }

    #[test]
    fn linked_checkouts_share_one_stream_and_route_real_changes() {
        let (_tmp, top) = repo();
        let siblings = tempfile::tempdir().unwrap();
        let linked = chasm_core::os::canonicalize(siblings.path())
            .unwrap()
            .join("linked");
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&top)
                    .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["commit", "-qm", "base", "--allow-empty"]);
        git(&[
            "worktree",
            "add",
            "-q",
            "--detach",
            siblings.path().join("linked").to_str().unwrap(),
        ]);
        let own = super::linked_git_dir(&linked).unwrap().unwrap().own;
        let watches = Arc::new(Watches::default());
        let tools = Tools::inherit();
        let sample = || {
            let stamps = watches.diff_stamps(
                &tools,
                [Some(top.as_path()), None, Some(linked.as_path())].into_iter(),
            );
            assert_eq!(stamps[1], None);
            [stamps[0].unwrap(), stamps[2].unwrap()]
        };
        let mut before = sample();
        assert_eq!(before[0], before[1]);
        assert_eq!(watches.registry.lock().unwrap().watchers.len(), 1);
        let wait = |path: &Path, seen| {
            let moved = wait_in_thread(&watches, path, seen, Duration::from_secs(5), (1, 1))
                .join()
                .unwrap()
                .unwrap();
            assert_ne!(seen, moved);
        };
        for (i, path) in [
            (1, linked.join("file")),
            (0, top.join(".git/index")),
            (1, own.join("index")),
        ] {
            if path.ends_with("index") {
                fs::write(&path, fs::read(&path).unwrap()).unwrap();
            } else {
                fs::write(&path, "edit").unwrap();
            }
            wait([&top, &linked][i], before[i].moved);
            let after = sample();
            assert_eq!(before[1 - i], after[1 - i]);
            assert_eq!(before[i].shared, after[i].shared);
            before = after;
        }
        fs::write(
            top.join(".git/refs/heads/another"),
            fs::read(own.join("HEAD")).unwrap(),
        )
        .unwrap();
        wait(&top, before[0].moved);
        let after = sample();
        for i in 0..2 {
            assert!(after[i].shared > before[i].shared);
            assert!(after[i].heads > before[i].heads);
        }

        // Expiring the main checkout leaves the common directory covered.
        let expire = |path: &Path| {
            let mut state = watches.state.lock().unwrap();
            state.next_sweep = std::time::Instant::now();
            state.watched.get_mut(path).unwrap().idle_since -= super::LINGER;
            drop(state);
            assert_eq!(watches.sweep(), 1);
        };
        expire(&top);
        let seen = watches.diff_stamp(&tools, &linked).unwrap();
        assert!(seen.shared > after[1].shared);
        fs::remove_file(top.join(".git/refs/heads/another")).unwrap();
        wait(&linked, seen.moved);
        let refreshed = sample();
        assert_eq!(watches.registry.lock().unwrap().watchers.len(), 1);
        fs::write(top.join("new"), "edit").unwrap();
        wait(&top, refreshed[0].moved);
        expire(&linked);
        expire(&top);
        assert!(watches.registry.lock().unwrap().watchers.is_empty());
    }

    #[test]
    fn watches_a_separate_git_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let top = chasm_core::os::canonicalize(tmp.path())
            .unwrap()
            .join("checkout");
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
        assert_eq!(watches.sweep(), 1);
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
        let top = chasm_core::os::canonicalize(tmp.path()).unwrap();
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

        let quiet = wait_in_thread(&watches, &top, first, Duration::from_millis(800), (1, 2));
        std::thread::sleep(Duration::from_millis(50));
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
        std::thread::sleep(Duration::from_millis(50));
        fs::write(top.join("a.txt"), "a").unwrap();
        let moved = waiting.join().unwrap().unwrap();
        assert_ne!(moved, first);

        // An ignore file changing counts, and what it ignores is asked again.
        let waiting = wait_in_thread(&watches, &top, moved, long, (1, 4));
        std::thread::sleep(Duration::from_millis(50));
        fs::write(top.join(".gitignore"), "").unwrap();
        let after = waiting.join().unwrap().unwrap();
        assert_ne!(after, moved);
        let waiting = wait_in_thread(&watches, &top, after, long, (1, 5));
        std::thread::sleep(Duration::from_millis(50));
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
        let other = wait_in_thread(&watches, &top, first, Duration::from_secs(1), (2, 2));
        std::thread::sleep(Duration::from_millis(100));
        watches.end((1, 2));
        assert_eq!(waiting.join().unwrap().unwrap(), first);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(other.join().unwrap().unwrap(), first);
        assert!(
            started.elapsed() >= Duration::from_secs(1),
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
