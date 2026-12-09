//! Search over every harness's past sessions, chasm-started or not.
//!
//! An indexer thread keeps `history.sqlite` in the data directory up to
//! date with the harnesses' transcripts ([`chasm_history::index`]): once
//! recovery has finished, then every [`INTERVAL`], reading only what
//! changed, at utility priority. A search thread answers
//! [`FetchReq::SearchHistory`], [`FetchReq::BrowseHistory`] and
//! [`FetchReq::HistoryMessages`] and [`FetchReq::HistoryDeletion`]: when
//! requests queue up, it answers only each connection's latest of each
//! kind and fails the rest as superseded. A harness's session a chasm
//! session runs (`provider_sessions`) is found as that chasm session.
//! Deleting a session ([`crate::history_delete`]) moves its files and
//! forgets it on the indexer thread, between syncs ([`History::delete`]).
//!
//! Before each sync the indexer reads on in the logs of
//! `history.hidden_sources`, hiding the sessions other tools started
//! ([`chasm_history::index::hidden`]), and keeps the harness sessions chasm
//! runs (`provider_sessions`) from ever being hidden.
//!
//! [`FetchReq::SearchHistory`]: chasm_protocol::FetchReq::SearchHistory
//! [`FetchReq::BrowseHistory`]: chasm_protocol::FetchReq::BrowseHistory
//! [`FetchReq::HistoryMessages`]: chasm_protocol::FetchReq::HistoryMessages
//! [`FetchReq::HistoryDeletion`]: chasm_protocol::FetchReq::HistoryDeletion

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use chasm_config::HiddenSource;
use chasm_core::channel::ChannelPaths;
use chasm_history::index::{self, INDEX_FILE, Index, Searcher, SyncOptions, SyncStats};
use chasm_history::{Adapter, Harness, Resume, Role, SessionRef, Stores};
use chasm_protocol::{
    FetchBody, FetchError, FetchReq, HistoryCursor, HistoryHit, HistoryMessage, HistoryResume,
    HistorySnippet, HistoryTool,
};
use rusqlite::{Connection, OpenFlags};

use crate::history_owners::Owners;
use crate::profile::Profile;

/// How often the indexer looks for changed transcripts.
const INTERVAL: Duration = Duration::from_secs(5);
/// Threads reading transcripts while indexing.
const READERS: usize = 2;
/// The most hits one search or browse returns.
const MAX_LIMIT: u32 = 100;
/// The most messages one `HistoryMessages` returns: 32 KiB each at most,
/// well inside a frame.
const MAX_MESSAGES: u32 = 100;

/// Why History can't fork `harness`'s sessions of `profile` (the default
/// profile's when unknown) into a chasm session; `None` when it can.
fn no_fork(harness: chasm_model::Harness, profile: Option<&str>) -> Option<String> {
    let name = harness.display_name();
    if crate::harness::driver(harness).is_err() {
        return Some(format!("chasm doesn't run {name} sessions yet"));
    }
    let config = crate::profile::current_config();
    let profile = match profile {
        Some(id) => Profile::resolve(&config, id),
        None => Profile::default_of(&config),
    };
    let profile = match profile {
        Ok(profile) => profile,
        Err(reason) => return Some(reason),
    };
    match crate::harness::startable(harness, &profile) {
        Err(unavailable) => Some(unavailable.reason),
        Ok(driver) if !driver.forks_whole() => Some(format!("{name} sessions can't be forked")),
        Ok(_) => None,
    }
}

/// Answers one search.
pub(crate) type Reply = Box<dyn FnOnce(Result<FetchBody, FetchError>) + Send>;

struct Search {
    conn: u64,
    req: FetchReq,
    reply: Reply,
}

impl Search {
    /// Requests of one kind from one connection supersede each other.
    fn key(&self) -> (u64, std::mem::Discriminant<FetchReq>) {
        (self.conn, std::mem::discriminant(&self.req))
    }
}

/// What the indexer and the search thread share.
#[derive(Default)]
struct Flags {
    /// The index file has its schema; searches may open it.
    opened: AtomicBool,
    /// The first sync has finished.
    indexed: AtomicBool,
    /// The index can't be opened: searches fail rather than wait.
    failed: AtomicBool,
    stop: AtomicBool,
    /// Set with `stop`, and when a [`Command`] is sent: a sync stops at
    /// its next commit so the command runs.
    interrupt: AtomicBool,
}

/// What the indexer thread does between syncs.
/// Work on the index between syncs.
type Command = Box<dyn FnOnce(&mut Index) + Send>;

pub(crate) struct History {
    paths: ChannelPaths,
    searches: Sender<Search>,
    flags: Arc<Flags>,
    indexer: Once,
    commands: Sender<Command>,
    /// The indexer's end of `commands`, until it starts.
    inbox: Mutex<Option<Receiver<Command>>>,
    /// The directories Claude, Pi and Codex sessions are listed from.
    stores: Stores,
}

impl History {
    /// Starts the search thread. Nothing is indexed until [`Self::index`].
    pub(crate) fn start(paths: &ChannelPaths) -> Self {
        let (searches, rx) = mpsc::channel();
        let flags = Arc::new(Flags::default());
        let stores = Stores::new(chasm_history::adapters::env_stores());
        let worker = SearchWorker {
            index: paths.data_dir.join(INDEX_FILE),
            db: paths.data_dir.join(crate::db::DB_FILE),
            flags: flags.clone(),
            adapters: chasm_history::adapters_with(stores.clone()),
            searcher: None,
            chasm: None,
        };
        thread::Builder::new()
            .name("history-search".into())
            .spawn(move || worker.run(rx))
            .expect("spawn the history search thread");
        let (commands, inbox) = mpsc::channel();
        Self {
            paths: paths.clone(),
            searches,
            flags,
            indexer: Once::new(),
            commands,
            inbox: Mutex::new(Some(inbox)),
            stores,
        }
    }

    /// Starts the indexer, once. `hidden` gives the sources of sessions to
    /// hide in force, and `owners` the directories to list sessions from
    /// and whose sessions are whose, before each sync; `None` once chasmd
    /// is going away.
    pub(crate) fn index(
        &self,
        hidden: impl Fn() -> Option<Vec<HiddenSource>> + Send + 'static,
        owners: impl Fn() -> Option<Owners> + Send + 'static,
    ) {
        self.indexer.call_once(|| {
            let stores = self.stores.clone();
            let path = self.paths.data_dir.join(INDEX_FILE);
            let db = self.paths.data_dir.join(crate::db::DB_FILE);
            let flags = self.flags.clone();
            let inbox = self.inbox.lock().unwrap().take().expect("started once");
            thread::Builder::new()
                .name("history-index".into())
                .spawn(move || {
                    let mut hide = Hide {
                        sources: Box::new(hidden),
                        db,
                        chasm: None,
                        kept: HashSet::new(),
                    };
                    let mut owners = || {
                        let owners = owners()?;
                        stores.set(owners.stores.clone());
                        Some(owners)
                    };
                    let adapters = chasm_history::adapters_with(stores.clone());
                    run_indexer(path, adapters, &flags, &inbox, &mut hide, &mut owners)
                })
                .expect("spawn the history indexer");
        });
    }

    /// Runs `work` on the indexer thread once its sync in flight has
    /// committed, so what `work` changes no sync reads back. Waits for the
    /// indexer to start; fails, with `work` not run, if it can't.
    pub(crate) fn between_syncs<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Index) -> R + Send + 'static,
    ) -> Result<R, String> {
        let (reply, answer) = mpsc::channel();
        let command: Command = Box::new(move |index| {
            let _ = reply.send(work(index));
        });
        // Before sending, so a sync that starts after the command is taken
        // doesn't wait for one.
        self.flags.interrupt.store(true, Ordering::Relaxed);
        self.commands
            .send(command)
            .map_err(|_| "chasmd cannot open the history index".to_owned())?;
        answer
            .recv()
            .map_err(|_| "chasmd cannot open the history index".to_owned())
    }

    /// Answers connection `conn`'s `SearchHistory`, `BrowseHistory` or
    /// `HistoryMessages` through `reply`.
    pub(crate) fn search(&self, conn: u64, req: FetchReq, reply: Reply) {
        let search = Search { conn, req, reply };
        if let Err(mpsc::SendError(search)) = self.searches.send(search) {
            (search.reply)(Err(FetchError::Internal {
                message: "the history search thread has stopped".into(),
            }));
        }
    }
}

impl Drop for History {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        self.flags.interrupt.store(true, Ordering::Relaxed);
    }
}

/// Runs below the threads serving clients and agents.
fn lower_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes only the calling thread's QoS class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// What the indexer hides, and what it never does.
struct Hide {
    sources: Box<dyn Fn() -> Option<Vec<HiddenSource>> + Send>,
    /// chasm.sqlite, opened read-only once it is there.
    db: PathBuf,
    chasm: Option<Connection>,
    /// The sessions kept so far.
    kept: HashSet<(Harness, String)>,
}

impl Hide {
    /// Reads on in the hidden-session sources, and keeps the harness sessions
    /// chasm took on since the last call.
    fn sync(&mut self, index: &mut Index) {
        if self.chasm.is_none() {
            self.chasm = open_chasm(&self.db);
        }
        if let Some(chasm) = &self.chasm {
            match chasm_runs(chasm) {
                Ok(runs) => {
                    let new: Vec<_> = runs.difference(&self.kept).cloned().collect();
                    match index.keep(&new) {
                        Ok(_) => self.kept.extend(new),
                        Err(e) => {
                            eprintln!("chasmd: cannot keep chasm's sessions in the history: {e}")
                        }
                    }
                }
                Err(e) => {
                    eprintln!("chasmd: cannot read the sessions chasm runs: {e}");
                    self.chasm = None;
                }
            }
        }
        let Some(sources) = (self.sources)() else {
            return;
        };
        if let Err(e) = index.sync_hidden(&sources) {
            eprintln!("chasmd: cannot read the hidden-session sources: {e}");
        }
    }
}

/// Every harness session a chasm session has run.
fn chasm_runs(chasm: &Connection) -> rusqlite::Result<HashSet<(Harness, String)>> {
    let mut stmt = chasm.prepare_cached(
        "SELECT coalesce(s.harness, ?1), p.provider_session_id \
         FROM provider_sessions p JOIN sessions s ON s.session_id = p.session_id",
    )?;
    let rows = stmt.query_map([Harness::Claude.as_str()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = HashSet::new();
    for row in rows {
        let (harness, id) = row?;
        if let Some(harness) = Harness::parse(&harness) {
            out.insert((harness, id));
        }
    }
    Ok(out)
}

fn run_indexer(
    path: PathBuf,
    adapters: Vec<Box<dyn Adapter>>,
    flags: &Flags,
    inbox: &Receiver<Command>,
    hide: &mut Hide,
    owners: &mut dyn FnMut() -> Option<Owners>,
) {
    lower_priority();
    let mut index = match Index::open(&path, adapters) {
        Ok(index) => index,
        Err(e) => {
            eprintln!(
                "chasmd: cannot open the history index {}: {e}",
                path.display()
            );
            flags.failed.store(true, Ordering::Release);
            return;
        }
    };
    // Before any search: what was logged meanwhile stays hidden.
    hide.sync(&mut index);
    // What the sessions' profiles were last told from.
    let mut attributed: Option<Owners> = None;
    flags.opened.store(true, Ordering::Release);
    while !flags.stop.load(Ordering::Relaxed) {
        // Before the sync: a session a tool started meanwhile is hidden
        // before its transcript is listed.
        hide.sync(&mut index);
        let owners = owners();
        let started = Instant::now();
        let synced = index.sync(SyncOptions {
            readers: READERS,
            stop: &flags.interrupt,
            progress: &mut |_, _| {},
        });
        // Only when what it reads or the index changed: an idle sync
        // reads no session.
        let changed = synced.as_ref().map_or(true, SyncStats::changed);
        if let Some(owners) = owners
            && (changed || attributed.as_ref() != Some(&owners))
        {
            match index.attribute(|s| owners.owner(s)) {
                Ok(_) => attributed = Some(owners),
                Err(e) => eprintln!("chasmd: cannot tell the history's sessions' profiles: {e}"),
            }
        }
        // Cut short for a command, the sync goes on once it has run.
        let interrupted = flags.interrupt.swap(false, Ordering::Relaxed);
        if !interrupted || flags.indexed.load(Ordering::Relaxed) {
            match synced {
                Ok(s) if !flags.indexed.load(Ordering::Relaxed) => eprintln!(
                    "chasmd: indexed the history in {:.1?}: {} files, {} read, {} failed",
                    started.elapsed(),
                    s.files,
                    s.appended + s.replaced,
                    s.failed
                ),
                Ok(_) => {}
                Err(e) => eprintln!("chasmd: cannot index the history: {e}"),
            }
            flags.indexed.store(true, Ordering::Release);
        }
        let until = if interrupted {
            Instant::now()
        } else {
            Instant::now() + INTERVAL
        };
        loop {
            while let Ok(command) = inbox.try_recv() {
                command(&mut index);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || flags.stop.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(command) = inbox.recv_timeout(left.min(Duration::from_millis(200))) {
                command(&mut index);
            }
        }
    }
}

/// chasm.sqlite at `path`, read-only.
fn open_chasm(path: &Path) -> Option<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags)
        .and_then(|c| c.busy_timeout(Duration::from_secs(1)).map(|()| c))
        .inspect_err(|e| eprintln!("chasmd: cannot open the database to search: {e}"))
        .ok()
}

/// What the index answered, before hits are told how they continue.
enum Answer {
    /// Hits, and for a browse where the next page starts.
    Search(Vec<index::Hit>, Option<Option<HistoryCursor>>),
    Messages(Option<index::Messages>),
}

/// The index's filter for a browse's.
fn browse_filter(filter: chasm_protocol::HistoryFilter) -> index::Filter {
    index::Filter {
        harness: filter.harness,
        since_ms: filter.since_ms,
        until_ms: filter.until_ms,
        scope: filter.scope.map(|scope| index::Scope {
            roots: (scope.include.into_iter().map(|r| (r, true)))
                .chain(scope.exclude.into_iter().map(|r| (r, false)))
                .collect(),
            exact: scope.exact,
            others: scope.others,
        }),
        hidden: filter.hidden,
        profile: filter.profile,
    }
}

struct SearchWorker {
    index: PathBuf,
    db: PathBuf,
    flags: Arc<Flags>,
    adapters: Vec<Box<dyn Adapter>>,
    searcher: Option<Searcher>,
    /// chasm.sqlite, read-only.
    chasm: Option<Connection>,
}

impl SearchWorker {
    /// Answers each connection's latest request of each kind, in the
    /// order they were asked. What arrives meanwhile is taken in before
    /// every answer, so a request waiting its turn is replaced by a later
    /// one of its kind and connection.
    fn run(mut self, rx: Receiver<Search>) {
        type Key = (u64, std::mem::Discriminant<FetchReq>);
        let mut order = VecDeque::new();
        let mut latest: HashMap<Key, Search> = HashMap::new();
        fn take(next: Search, order: &mut VecDeque<Key>, latest: &mut HashMap<Key, Search>) {
            let key = next.key();
            match latest.insert(key, next) {
                Some(old) => (old.reply)(Err(FetchError::Superseded {})),
                None => order.push_back(key),
            }
        }
        while let Ok(first) = rx.recv() {
            take(first, &mut order, &mut latest);
            loop {
                while let Ok(next) = rx.try_recv() {
                    take(next, &mut order, &mut latest);
                }
                let Some(key) = order.pop_front() else {
                    break;
                };
                let search = latest.remove(&key).expect("queued");
                let body = self.answer(search.req);
                (search.reply)(body);
            }
        }
    }

    fn answer(&mut self, req: FetchReq) -> Result<FetchBody, FetchError> {
        let indexing = !self.flags.indexed.load(Ordering::Acquire);
        if self.searcher.is_none() && self.flags.opened.load(Ordering::Acquire) {
            self.searcher = Searcher::open(&self.index)
                .inspect_err(|e| eprintln!("chasmd: cannot open the history index: {e}"))
                .ok();
        }
        let Some(searcher) = &self.searcher else {
            if self.flags.failed.load(Ordering::Acquire) {
                return Err(FetchError::Internal {
                    message: "chasmd cannot open the history index".into(),
                });
            }
            // Nothing is indexed yet.
            return match req {
                FetchReq::HistoryMessages { .. } | FetchReq::HistoryDeletion { .. } => {
                    Err(FetchError::NotFound {})
                }
                FetchReq::BrowseHistory { .. } => Ok(FetchBody::BrowseHistory {
                    hits: Vec::new(),
                    next: None,
                    indexing,
                }),
                _ => Ok(FetchBody::SearchHistory {
                    hits: Vec::new(),
                    indexing,
                }),
            };
        };
        if let FetchReq::HistoryDeletion { harness, native_id } = &req {
            if self.chasm.is_none() {
                self.chasm = open_chasm(&self.db);
            }
            let Some(chasm) = &self.chasm else {
                return Err(FetchError::Internal {
                    message: "chasmd cannot open its database".into(),
                });
            };
            let planned =
                crate::history_delete::plan(searcher, chasm, &self.adapters, *harness, native_id);
            return match planned {
                Ok(Some(plan)) => Ok(FetchBody::HistoryDeletion {
                    deletion: plan.deletion(),
                }),
                Ok(None) => Err(FetchError::NotFound {}),
                Err(e) => {
                    self.searcher = None;
                    self.chasm = None;
                    Err(FetchError::Internal {
                        message: format!("cannot read the history: {e}"),
                    })
                }
            };
        }
        let asked = match &req {
            FetchReq::SearchHistory { profile, .. } => profile.as_ref(),
            FetchReq::BrowseHistory { filter, .. } => filter.profile.as_ref(),
            _ => None,
        };
        // Only a profile config.yaml sets shows its sessions.
        if asked.is_some_and(|p| {
            !crate::ownership::known(&crate::profile::current_config()).contains(p)
        }) {
            return Err(FetchError::NotFound {});
        }
        let answered = match req {
            FetchReq::SearchHistory {
                query,
                limit,
                profile,
            } => searcher
                .search_in(&query, profile.as_deref(), limit.min(MAX_LIMIT) as usize)
                .map(|hits| Answer::Search(hits, None)),
            FetchReq::BrowseHistory {
                query,
                filter,
                after,
                limit,
            } => searcher
                .browse(
                    &query,
                    &browse_filter(filter),
                    after.map(|a| index::Position {
                        last_ms: a.last_ms,
                        id: a.id,
                    }),
                    limit.clamp(1, MAX_LIMIT) as usize,
                )
                .map(|page| {
                    let next = page.next.map(|n| HistoryCursor {
                        last_ms: n.last_ms,
                        id: n.id,
                    });
                    Answer::Search(page.hits, Some(next))
                }),
            FetchReq::HistoryMessages {
                harness,
                native_id,
                before,
                limit,
            } => searcher
                .messages_page(
                    harness,
                    &native_id,
                    before,
                    limit.clamp(1, MAX_MESSAGES) as usize,
                )
                .map(Answer::Messages),
            other => {
                return Err(FetchError::Internal {
                    message: format!("not a history request: {other:?}"),
                });
            }
        };
        let answered = match answered {
            Ok(answered) => answered,
            Err(e) => {
                // Opened again next time, in case the index was rebuilt.
                self.searcher = None;
                return Err(FetchError::Internal {
                    message: format!("cannot read the history: {e}"),
                });
            }
        };
        Ok(match answered {
            Answer::Search(hits, page) => {
                let mut forks = HashMap::new();
                let hits = (hits.into_iter())
                    .map(|hit| {
                        let no_fork = (forks.entry((hit.harness, hit.profile.clone())))
                            .or_insert_with(|| no_fork(hit.harness, hit.profile.as_deref()))
                            .clone();
                        HistoryHit {
                            no_fork,
                            ..self.hit(hit)
                        }
                    })
                    .collect();
                match page {
                    None => FetchBody::SearchHistory { hits, indexing },
                    Some(next) => FetchBody::BrowseHistory {
                        hits,
                        next,
                        indexing,
                    },
                }
            }
            Answer::Messages(None) => return Err(FetchError::NotFound {}),
            Answer::Messages(Some(page)) => FetchBody::HistoryMessages {
                messages: page
                    .messages
                    .into_iter()
                    .filter_map(|m| {
                        let (text, tool) = match m.role {
                            // A call that doesn't read is left out.
                            Role::Tool => {
                                let call: chasm_history::ToolCall =
                                    serde_json::from_str(&m.text).ok()?;
                                let tool = HistoryTool {
                                    tool: call.tool,
                                    name: call.name,
                                    input: call.input,
                                };
                                (String::new(), Some(tool))
                            }
                            Role::User | Role::Assistant => (m.text, None),
                        };
                        Some(HistoryMessage {
                            id: m.id,
                            user: m.role == Role::User,
                            at_ms: m.at_ms,
                            text,
                            tool,
                        })
                    })
                    .collect(),
                earlier: page.earlier,
            },
        })
    }

    fn hit(&mut self, hit: index::Hit) -> HistoryHit {
        let cwd = Some(hit.cwd.clone()).filter(|c| !c.is_empty());
        let session = self.chasm_session(hit.harness, &hit.native_id);
        let resume = self
            .adapters
            .iter()
            .find(|a| a.harness() == hit.harness)
            .map(|a| {
                a.resume(&SessionRef {
                    native_id: &hit.native_id,
                    cwd: cwd.as_deref(),
                    path: &hit.path,
                })
            });
        let resume = match resume {
            Some(Resume::Command { argv }) => HistoryResume::Command {
                command: chasm_history::shell_command(&argv),
            },
            Some(Resume::Claude { native_id }) => HistoryResume::Claude { native_id },
            None => HistoryResume::Claude {
                native_id: hit.native_id.clone(),
            },
        };
        let ranges = |m: Vec<(usize, usize)>| -> Vec<(u32, u32)> {
            m.into_iter().map(|(s, e)| (s as u32, e as u32)).collect()
        };
        HistoryHit {
            harness: hit.harness,
            native_id: hit.native_id,
            title: hit.title,
            title_matches: ranges(hit.title_matches),
            cwd,
            last_ms: hit.last_ms,
            snippet: hit.snippet.map(|s| HistorySnippet {
                user: s.role == Role::User,
                text: s.text,
                matches: ranges(s.matches),
            }),
            session,
            path: hit.path.to_string_lossy().into_owned(),
            profile: hit.profile,
            resume,
            no_fork: None,
        }
    }

    /// The chasm session, not settled, that runs `harness`'s session
    /// `native_id` ([`crate::command::owner_of_provider_session`]). A
    /// settled one can't be shown, so the hit resumes as the harness's
    /// adapter says.
    fn chasm_session(&mut self, harness: Harness, native_id: &str) -> Option<chasm_model::SessionId> {
        if self.chasm.is_none() {
            self.chasm = open_chasm(&self.db);
        }
        let found =
            crate::command::owner_of_provider_session(self.chasm.as_ref()?, harness, native_id);
        match found {
            Ok(id) => id,
            Err(e) => {
                eprintln!("chasmd: cannot look up {harness:?} session {native_id}: {e}");
                None
            }
        }
    }
}
