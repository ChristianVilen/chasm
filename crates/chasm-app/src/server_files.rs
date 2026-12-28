//! A server's files as this machine shows them: what is at a path there,
//! asked over the chat's connection, and copies of files, read over
//! connections of their own so that nothing else waits for them.
//!
//! The copies are in a private temporary directory, each under its own
//! name in a folder of its own, until Chasm quits or they are too many.
//! The app holds a lock in that directory, so that a later one can tell and
//! remove what one that crashed left ([`sweep`]).
//! What reads local files then shows them; menus and titles name the file
//! on the server ([`ServerFiles::origin`]).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chasm_client::bridge::MAX_READ_BYTES;
use chasm_client::read_file::{Facts, Listing};
use chasm_client::ssh::SshError;
use chasm_protocol::{FetchBody, FetchError, FetchReq, FileFact};
use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use tempfile::TempDir;

use crate::hosts::{HostId, HostRegistry};
use crate::remote_files::{ServerStore, reason, run_blocking};
use crate::remote_ports::Forwards;

/// How long a preview shows before a look whether its file changed.
const RECHECK: Duration = Duration::from_secs(5);
/// How many bytes of copies are kept.
const KEPT_BYTES: u64 = 256 << 20;

/// What the names of the directories with copies start with.
const PREFIX: &str = "chasm-files-";
/// The file in one that its app keeps locked.
const LOCK: &str = "lock";

/// How much of a file is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// All of it, or nothing of one larger than a server gives.
    Whole,
    /// Its first bytes, this many at most.
    Start(u64),
}

/// What a read is for. Those for one thing take turns, so that together
/// they don't crowd out the chat's connection, and none waits for a read
/// for something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum For {
    /// A file the user opened.
    Opening,
    /// An image that a chat or a document shows.
    Preview,
    /// A project's icon.
    Icon,
    /// The files `@` completes.
    List,
}

/// Why there is no file to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// As a sentence.
    pub why: String,
    /// The file itself is why, rather than the way to it.
    pub sure: bool,
}

/// A copy of a server's file, or of its start.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerCopy {
    /// Where it is on this machine.
    pub path: PathBuf,
    /// The file as it was when it was read.
    pub facts: Facts,
}

struct Kept {
    /// What the copy is in, deleted with this.
    _folder: TempDir,
    host: HostId,
    path: String,
    /// The commit or tree that has it so, if it isn't the file now.
    rev: Option<String>,
    want: Want,
    copy: ServerCopy,
    bytes: u64,
    used: Instant,
}

impl Kept {
    /// It is of the file at `path` on `host`, as `rev` has it if given.
    fn is(&self, host: &HostId, path: &str, rev: Option<&str>) -> bool {
        self.path == path && self.host == *host && self.rev.as_deref() == rev
    }
}

/// An image a view asked for with [`ServerFiles::preview`].
#[derive(Default)]
struct Preview {
    copy: Option<PathBuf>,
    failed: bool,
    asked: Option<Instant>,
    reading: Option<Task<()>>,
}

/// What there is to show of an image on a server.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    Reading,
    Failed,
    /// The copy to show.
    Ready(PathBuf),
}

/// The directory with this app's copies, deleted with this.
struct Copies {
    /// Dropped first, as Windows deletes no open file.
    _lock: File,
    dir: TempDir,
}

impl Copies {
    fn new_in(parent: &Path) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new().prefix(PREFIX).tempdir_in(parent)?;
        // Another app takes one with an unlocked lock for a dead one's, so
        // the lock gets its name once it is held.
        let new = dir.path().join("lock.new");
        let lock = File::create(&new)?;
        lock.try_lock()?;
        std::fs::rename(&new, dir.path().join(LOCK))?;
        Ok(Self { _lock: lock, dir })
    }
}

/// Removes the copies in `parent` that apps left which no longer run, as
/// after a crash. One without a lock may be a running older app's.
fn sweep(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if !(entry.file_name().to_str()).is_some_and(|name| name.starts_with(PREFIX)) {
            continue;
        }
        let lock = File::options().write(true).open(entry.path().join(LOCK));
        if lock.is_ok_and(|lock| lock.try_lock().is_ok()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Removes what apps that no longer run left, in the background.
pub fn init(cx: &App) {
    cx.background_spawn(async { sweep(&std::env::temp_dir()) })
        .detach();
}

/// The copies; it notifies when a preview arrives, changes or fails.
#[derive(Default)]
pub struct ServerFiles {
    dir: Option<Copies>,
    kept: Vec<Kept>,
    previews: HashMap<(HostId, String), Preview>,
}

struct GlobalFiles(Entity<ServerFiles>);

impl Global for GlobalFiles {}

/// Stops a read when nobody waits for it any more.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A copy being made.
struct Started {
    read: Task<Option<Result<Facts, Failure>>>,
    folder: TempDir,
    into: PathBuf,
    _stop: Stop,
}

impl Started {
    async fn copy(self) -> Result<(TempDir, ServerCopy), Failure> {
        let facts = self.read.await.ok_or_else(|| away("The server"))??;
        let path = self.into;
        Ok((self.folder, ServerCopy { path, facts }))
    }
}

/// What the reads from `server` for one thing take turns by.
fn turn(server: &HostId, what: For) -> Arc<async_lock::Mutex<()>> {
    type Turns = BTreeMap<(HostId, For), Arc<async_lock::Mutex<()>>>;
    static TURNS: Mutex<Turns> = Mutex::new(BTreeMap::new());
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    turns.entry((server.clone(), what)).or_default().clone()
}

impl ServerFiles {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalFiles>() {
            return g.0.clone();
        }
        let files = cx.new(|cx: &mut Context<Self>| {
            // Statics and globals aren't dropped as the app quits.
            cx.on_app_quit(|this: &mut Self, _| {
                this.dir.take();
                async {}
            })
            .detach();
            Self::default()
        });
        cx.set_global(GlobalFiles(files.clone()));
        files
    }

    fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<GlobalFiles>().map(|g| g.0.read(cx))
    }

    /// The server's file that `path`, on this machine, is a copy of.
    pub fn origin(path: &Path, cx: &App) -> Option<(HostId, PathBuf)> {
        (Self::try_global(cx)?.kept.iter())
            .find(|kept| kept.copy.path == path && kept.rev.is_none())
            .map(|kept| (kept.host.clone(), kept.path.clone().into()))
    }

    /// The latest whole copy of the file at `path` on `host`, if there is
    /// one.
    pub fn at_hand(host: &HostId, path: &str, cx: &App) -> Option<PathBuf> {
        (Self::try_global(cx)?.kept.iter().rev())
            .find(|k| k.is(host, path, None) && k.want == Want::Whole)
            .map(|kept| kept.copy.path.clone())
    }

    /// What is at each of `paths` on `host`.
    pub fn facts(
        &mut self,
        host: &HostId,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<FileFact>, Failure>> {
        let entry = HostRegistry::try_global(cx).and_then(|registry| {
            let entry = registry.read(cx).entry(host)?;
            Some((entry.hub().clone(), entry.display_name().to_owned()))
        });
        let Some((hub, server)) = entry else {
            return Task::ready(Err(away("The server")));
        };
        let asked = paths.len();
        let (done, answer) = async_channel::bounded(1);
        let me = cx.weak_entity();
        hub.update(cx, |hub, _| {
            hub.fetch_then(FetchReq::FileFacts { paths }, me, move |_, _, body, _| {
                let _ = done.try_send(body);
            })
        });
        cx.background_spawn(async move {
            match answer.recv().await {
                Ok(Ok(FetchBody::FileFacts { facts })) if facts.len() == asked => Ok(facts),
                Ok(Err(FetchError::Unsupported {})) => Err(outdated(&server)),
                Ok(Err(FetchError::Internal { message })) => Err(Failure {
                    why: format!("{server} can't be asked for the file: {message}"),
                    sure: false,
                }),
                _ => Err(away(&server)),
            }
        })
    }

    /// A copy of the file at `path` on `host`, one made before if the file
    /// is the same. Dropping the task stops the read.
    pub fn fetch(
        &mut self,
        host: &HostId,
        path: &str,
        want: Want,
        what: For,
        cx: &mut Context<Self>,
    ) -> Task<Result<ServerCopy, Failure>> {
        let facts = self.facts(host, vec![path.to_owned()], cx);
        let (host, path) = (host.clone(), path.to_owned());
        cx.spawn(async move |this, cx| {
            let gone = || away("The server");
            let fact = facts.await?.into_iter().next().ok_or_else(gone)?;
            let turn = turn(&host, what).lock_arc().await;
            let started = this.update(cx, |this, cx| {
                let store = ServerStore::of(&host, cx).ok_or_else(gone)?;
                let now = seen(fact, store.name())?;
                if let Some(copy) = this.reuse(&host, &path, want, now) {
                    return Ok(Err(copy));
                }
                if want == Want::Whole && now.size > MAX_READ_BYTES {
                    return Err(Failure {
                        why: format!(
                            "The file is over {} MB, the most Chasm shows from a server.",
                            MAX_READ_BYTES >> 20
                        ),
                        sure: true,
                    });
                }
                let from = path.clone();
                let started = this.start(&store, &path, turn, cx, move |server, file, stop| {
                    let (max, cut) = match want {
                        Want::Whole => (MAX_READ_BYTES, false),
                        Want::Start(max) => (max, true),
                    };
                    server.read_file(&from, max, cut, file, stop)
                });
                started.map(Ok)
            });
            let started = match started.map_err(|_| gone())?? {
                Ok(started) => started,
                Err(copy) => return Ok(copy),
            };
            let (folder, copy) = started.copy().await?;
            let kept = copy.clone();
            let _ = this.update(cx, |this, _| {
                this.keep(folder, host, path, None, want, kept)
            });
            Ok(copy)
        })
    }

    /// A copy of the file at `path` as `rev`, a commit's or tree's hash, of
    /// the repository at `root` on `host` has it. One made before serves
    /// again. Dropping the task stops the read.
    pub fn revision(
        &mut self,
        host: &HostId,
        root: &Path,
        rev: &str,
        path: &str,
        what: For,
        cx: &mut Context<Self>,
    ) -> Task<Result<ServerCopy, Failure>> {
        let there = root.join(path).to_string_lossy().into_owned();
        let root = root.to_string_lossy().into_owned();
        let (host, rev, path) = (host.clone(), rev.to_owned(), path.to_owned());
        cx.spawn(async move |this, cx| {
            let gone = || away("The server");
            let turn = turn(&host, what).lock_arc().await;
            let started = this.update(cx, |this, cx| {
                let kept = (this.kept.iter_mut()).find(|k| k.is(&host, &there, Some(&rev)));
                if let Some(kept) = kept {
                    kept.used = Instant::now();
                    return Ok(Err(kept.copy.clone()));
                }
                let store = ServerStore::of(&host, cx).ok_or_else(gone)?;
                let at = rev.clone();
                let started = this.start(&store, &there, turn, cx, move |server, file, stop| {
                    server.read_revision((&root, &at, &path), MAX_READ_BYTES, file, stop)
                });
                started.map(Ok)
            });
            let started = match started.map_err(|_| gone())?? {
                Ok(started) => started,
                Err(copy) => return Ok(copy),
            };
            let (folder, copy) = started.copy().await?;
            let kept = copy.clone();
            let _ = this.update(cx, |this, _| {
                this.keep(folder, host, there, Some(rev), Want::Whole, kept)
            });
            Ok(copy)
        })
    }

    /// Starts to copy what `read` writes, the file at `path` on the server
    /// of `store`. It has `turn` until it ends.
    fn start(
        &mut self,
        store: &ServerStore,
        path: &str,
        turn: async_lock::MutexGuardArc<()>,
        cx: &App,
        read: impl FnOnce(&dyn Forwards, &mut File, &AtomicBool) -> Result<Facts, SshError>
        + Send
        + 'static,
    ) -> Result<Started, Failure> {
        let (folder, into) = self.place(path)?;
        let forwards = store.forwards().map_err(|_| away(store.name()))?.clone();
        let stop = Stop(Arc::default());
        let (stopped, to) = (stop.0.clone(), into.clone());
        let server = store.name().to_owned();
        let read = run_blocking(
            move || {
                let _turn = turn;
                let mut file = File::create(&to).map_err(|e| unwritten(&e))?;
                read(&*forwards, &mut file, &stopped).map_err(|e| unread(&server, &e))
            },
            cx,
        );
        Ok(Started {
            read,
            folder,
            into,
            _stop: stop,
        })
    }

    /// The copy of a file that is still as `now`.
    fn reuse(&mut self, host: &HostId, path: &str, want: Want, now: Facts) -> Option<ServerCopy> {
        let kept = (self.kept.iter_mut())
            .find(|k| k.is(host, path, None) && k.want == want && k.copy.facts == now)?;
        kept.used = Instant::now();
        Some(kept.copy.clone())
    }

    /// Where the next copy goes, of the file at `path`, and the folder of
    /// its own it is in.
    fn place(&mut self, path: &str) -> Result<(TempDir, PathBuf), Failure> {
        if self.dir.is_none() {
            let copies = Copies::new_in(&std::env::temp_dir());
            self.dir = Some(copies.map_err(|e| unwritten(&e))?);
        }
        let dir = self.dir.as_ref().expect("just made").dir.path();
        let folder = tempfile::tempdir_in(dir).map_err(|e| unwritten(&e))?;
        // Windows takes the others for separators, or for a drive's.
        let name = path.rsplit(['/', '\\', ':']).next();
        let name = name.filter(|name| !matches!(*name, "" | "." | ".."));
        let into = folder.path().join(name.unwrap_or("file"));
        Ok((folder, into))
    }

    fn keep(
        &mut self,
        folder: TempDir,
        host: HostId,
        path: String,
        rev: Option<String>,
        want: Want,
        copy: ServerCopy,
    ) {
        self.kept.push(Kept {
            _folder: folder,
            bytes: match want {
                Want::Whole => copy.facts.size,
                Want::Start(max) => copy.facts.size.min(max),
            },
            host,
            path,
            rev,
            want,
            copy,
            used: Instant::now(),
        });
        while self.kept.iter().map(|k| k.bytes).sum::<u64>() > KEPT_BYTES && self.kept.len() > 1 {
            let oldest = (self.kept.iter().enumerate())
                .min_by_key(|(_, kept)| kept.used)
                .map_or(0, |(at, _)| at);
            self.kept.remove(oldest);
        }
    }

    /// The image at `path` on `host` as there is to show now, reading it
    /// if it wasn't or is due a look.
    pub fn preview(&mut self, host: &HostId, path: &str, cx: &mut Context<Self>) -> Shown {
        let key = (host.clone(), path.to_owned());
        let preview = self.previews.entry(key.clone()).or_default();
        let due = preview.asked.is_none_or(|at| at.elapsed() >= RECHECK);
        if due && preview.reading.is_none() {
            let read = self.fetch(host, path, Want::Whole, For::Preview, cx);
            let reading = cx.spawn(async move |this, cx| {
                let read = read.await;
                let _ = this.update(cx, |this, cx| {
                    let preview = this.previews.entry(key).or_default();
                    preview.reading = None;
                    preview.asked = Some(Instant::now());
                    let before = (preview.copy.clone(), preview.failed);
                    match read {
                        Ok(copy) => (preview.copy, preview.failed) = (Some(copy.path), false),
                        // What shows stays while the server is away.
                        Err(e) => {
                            preview.failed = true;
                            if e.sure {
                                preview.copy = None;
                            }
                        }
                    }
                    if before != (preview.copy.clone(), preview.failed) {
                        cx.notify();
                    }
                });
            });
            let preview = self.previews.entry((host.clone(), path.to_owned()));
            preview.or_default().reading = Some(reading);
        }
        let preview = &self.previews[&(host.clone(), path.to_owned())];
        match &preview.copy {
            Some(copy) if copy.is_file() => Shown::Ready(copy.clone()),
            _ if preview.failed => Shown::Failed,
            _ => Shown::Reading,
        }
    }

    /// The files under the folder `root` on `host`; `None` if they are as
    /// in the list whose digest is `seen`. Dropping the task stops it.
    pub fn list(
        &mut self,
        host: &HostId,
        root: &str,
        seen: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Listing>, Failure>> {
        let store = ServerStore::of(host, cx);
        let Some((server, Ok(forwards))) =
            store.map(|store| (store.name().to_owned(), store.forwards().cloned()))
        else {
            return Task::ready(Err(away("The server")));
        };
        let stop = Stop(Arc::default());
        let (stopped, turn, root) = (stop.0.clone(), turn(host, For::List), root.to_owned());
        let read = run_blocking(
            move || {
                let _turn = turn.lock_blocking();
                if stopped.load(Ordering::Acquire) {
                    return Err(away(&server));
                }
                (forwards.list_files(&root, seen.as_deref(), &stopped))
                    .map_err(|e| unread(&server, &e))
            },
            cx,
        );
        cx.background_spawn(async move {
            let _stop = stop;
            read.await.unwrap_or_else(|| Err(away("The server")))
        })
    }
}

/// The regular file that `fact` says `server` has, or what is there
/// instead.
fn seen(fact: FileFact, server: &str) -> Result<Facts, Failure> {
    let why = match fact {
        FileFact::File { bytes, modified_ms } => {
            return Ok(Facts {
                size: bytes,
                modified_ms,
            });
        }
        FileFact::Missing {} => format!("The file doesn't exist on {server}."),
        FileFact::Outside {} => {
            format!("The file is outside the folders of the projects on {server}.")
        }
        FileFact::Folder {} | FileFact::Other {} => "It isn't a file.".into(),
    };
    Err(Failure { why, sure: true })
}

fn away(server: &str) -> Failure {
    Failure {
        why: format!("{server} isn't connected."),
        sure: false,
    }
}

fn outdated(server: &str) -> Failure {
    Failure {
        why: format!(
            "Chasm on {server} is too old to show its files. Update it there and try again."
        ),
        sure: true,
    }
}

fn unwritten(e: &std::io::Error) -> Failure {
    Failure {
        why: format!("The file can't be copied to this machine: {e}."),
        sure: false,
    }
}

fn unread(server: &str, error: &SshError) -> Failure {
    if matches!(error, SshError::Outdated) {
        return outdated(server);
    }
    Failure {
        why: format!(
            "The file didn't arrive from {server}: {}.",
            reason(server, error)
        ),
        sure: false,
    }
}

#[cfg(test)]
impl ServerFiles {
    /// Makes every preview due a look, as time passing does.
    pub fn age(&mut self) {
        for preview in self.previews.values_mut() {
            preview.asked = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::hosts::{ServerId, ServerRecord};
    use crate::remote_ports::tests::FakeForwards;
    use crate::sync::SyncHub;

    struct Fixture {
        host: HostId,
        hub: Entity<SyncHub>,
        server: Arc<FakeForwards>,
        files: Entity<ServerFiles>,
    }

    fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
        let id = ServerId::parse("srv").unwrap();
        let server = Arc::new(FakeForwards::default());
        let (hub, files) = cx.update(|cx| {
            let registry = HostRegistry::init_offline(cx);
            let hub = registry.update(cx, |r, cx| {
                let record =
                    ServerRecord::new(id.clone(), "build-box", "dev@build", "store", "stable");
                let handle = r.attach_remote_offline(record, cx).unwrap();
                r.set_forwards(&id, server.clone());
                handle.hub().clone()
            });
            (hub, ServerFiles::global(cx))
        });
        let host = HostId::Remote(id);
        let fixture = Fixture {
            host,
            hub,
            server,
            files,
        };
        (fixture, cx.add_empty_window())
    }

    impl Fixture {
        fn fetch(
            &self,
            path: &str,
            want: Want,
            cx: &mut VisualTestContext,
        ) -> Result<ServerCopy, Failure> {
            let read = (self.files).update(cx, |files, cx| {
                files.fetch(&self.host, path, want, For::Opening, cx)
            });
            self.server.tell(&self.hub, cx);
            cx.foreground_executor().block_test(read)
        }

        fn reads(&self) -> usize {
            self.server.read.lock().unwrap().len()
        }
    }

    #[test]
    fn only_the_copies_of_apps_that_ended_are_swept() {
        let parent = tempfile::tempdir().unwrap();
        let running = Copies::new_in(parent.path()).unwrap();
        let crashed = Copies::new_in(parent.path()).unwrap();
        std::fs::write(crashed.dir.path().join("a.txt"), "a").unwrap();
        let Copies { _lock, dir } = crashed;
        let crashed = dir.keep();
        drop(_lock);
        // One of an older app, which may still run.
        let older = parent.path().join("chasm-files-older");
        std::fs::create_dir(&older).unwrap();
        let other = parent.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join(LOCK), "").unwrap();

        sweep(parent.path());
        assert!(!crashed.exists());
        assert!(running.dir.path().exists() && older.exists() && other.exists());
        let path = running.dir.path().to_owned();
        drop(running);
        assert!(!path.exists());
    }

    #[gpui::test]
    fn a_file_is_read_again_only_once_it_changed(cx: &mut TestAppContext) {
        let (it, cx) = fixture(cx);
        it.server.serve("/srv/app/a b.md", b"one", 1);
        let first = it.fetch("/srv/app/a b.md", Want::Whole, cx).unwrap();
        assert_eq!(std::fs::read(&first.path).unwrap(), b"one");
        assert_eq!(first.path.file_name().unwrap(), "a b.md");
        assert_eq!(it.fetch("/srv/app/a b.md", Want::Whole, cx).unwrap(), first);
        assert_eq!(it.reads(), 1);

        it.server.serve("/srv/app/a b.md", b"two", 2);
        let next = it.fetch("/srv/app/a b.md", Want::Whole, cx).unwrap();
        assert_eq!(std::fs::read(&next.path).unwrap(), b"two");
        assert_eq!(it.reads(), 2);
        cx.update(|_, cx| {
            let there = Some((it.host.clone(), PathBuf::from("/srv/app/a b.md")));
            assert_eq!(ServerFiles::origin(&next.path, cx), there);
            let at_hand = ServerFiles::at_hand(&it.host, "/srv/app/a b.md", cx);
            assert_eq!(at_hand, Some(next.path.clone()));
            assert_eq!(ServerFiles::origin(Path::new("/srv/app/a b.md"), cx), None);
        });

        let start = it.fetch("/srv/app/a b.md", Want::Start(2), cx).unwrap();
        assert_eq!(std::fs::read(&start.path).unwrap(), b"tw");
        assert_eq!(start.facts.size, 3);
    }

    #[gpui::test]
    fn no_copies_stay_once_the_app_quits(cx: &mut TestAppContext) {
        // Quitting frees the window's context, so it can't be what quits.
        let (it, window) = fixture(cx);
        it.server.serve("/srv/a", b"a", 1);
        let copy = it.fetch("/srv/a", Want::Whole, window).unwrap().path;
        let dir = copy.parent().and_then(Path::parent).unwrap();
        assert!(copy.exists() && dir.join(LOCK).exists());
        cx.quit();
        assert!(!dir.exists());
    }

    #[gpui::test]
    fn a_file_that_cant_be_shown_says_why(cx: &mut TestAppContext) {
        let (it, cx) = fixture(cx);
        let failed = |path: &str, cx: &mut VisualTestContext| {
            let failure = it.fetch(path, Want::Whole, cx).unwrap_err();
            (failure.why, failure.sure)
        };
        assert_eq!(
            failed("/srv/none", cx),
            ("The file doesn't exist on build-box.".into(), true)
        );
        it.server
            .serve("/srv/big", &vec![0; (MAX_READ_BYTES + 1) as usize], 1);
        let (why, sure) = failed("/srv/big", cx);
        assert!(sure && why.contains("over 32 MB"), "{why}");
        assert_eq!(it.reads(), 0);

        it.server.serve("/srv/a", b"a", 1);
        *it.server.refuses.lock().unwrap() = Some(|| SshError::Outdated);
        let (why, sure) = failed("/srv/a", cx);
        assert!(sure && why.contains("too old"), "{why}");
        *it.server.away.lock().unwrap() = true;
        assert_eq!(
            failed("/srv/a", cx),
            ("build-box isn't connected.".into(), false)
        );
    }

    #[gpui::test]
    fn a_preview_stays_while_the_server_is_away(cx: &mut TestAppContext) {
        let (it, cx) = fixture(cx);
        it.server.serve("/srv/a.png", b"one", 1);
        let look = |cx: &mut VisualTestContext| {
            it.files.update(cx, |files, _| files.age());
            let shown = |cx: &mut VisualTestContext| {
                (it.files).update(cx, |files, cx| files.preview(&it.host, "/srv/a.png", cx))
            };
            let before = shown(cx);
            it.server.tell(&it.hub, cx);
            (before, shown(cx))
        };
        let (before, first) = look(cx);
        assert_eq!(before, Shown::Reading);
        let Shown::Ready(copy) = &first else {
            panic!("{first:?}");
        };
        assert_eq!(std::fs::read(copy).unwrap(), b"one");
        *it.server.away.lock().unwrap() = true;
        assert_eq!(look(cx), (first.clone(), first.clone()));
        *it.server.away.lock().unwrap() = false;
        it.server.serve("/srv/a.png", b"two", 2);
        let (before, next) = look(cx);
        assert!(before == first && next != first);
        it.server.served.lock().unwrap().clear();
        assert_eq!(look(cx), (next, Shown::Failed));
    }
}
