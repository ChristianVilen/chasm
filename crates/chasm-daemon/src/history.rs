//! Search over every harness's past sessions, chasm-started or not.
//!
//! An indexer thread keeps `history.sqlite` in the data directory up to
//! date with the harnesses' transcripts ([`chasm_history::index`]): once
//! recovery has finished, then every [`INTERVAL`], reading only what
//! changed, at utility priority. A search thread answers
//! [`FetchReq::SearchHistory`]: when searches queue up, it answers only each
//! connection's latest and fails the rest as superseded. A Claude session
//! a chasm session runs (`provider_sessions`) is found as that chasm session.
//!
//! [`FetchReq::SearchHistory`]: chasm_protocol::FetchReq::SearchHistory

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};

use chasm_core::channel::ChannelPaths;
use chasm_history::index::{self, INDEX_FILE, Index, Searcher, SyncOptions};
use chasm_history::{Adapter, Harness, Resume, Role, SessionRef};
use chasm_protocol::{
    FetchBody, FetchError, Harness as WireHarness, HistoryHit, HistoryResume, HistorySnippet,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

/// How often the indexer looks for changed transcripts.
const INTERVAL: Duration = Duration::from_secs(5);
/// Threads reading transcripts while indexing.
const READERS: usize = 2;
/// The most hits one search returns.
const MAX_LIMIT: u32 = 100;

/// Answers one search.
pub(crate) type Reply = Box<dyn FnOnce(Result<FetchBody, FetchError>) + Send>;

struct Search {
    conn: u64,
    query: String,
    limit: u32,
    reply: Reply,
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
}

pub(crate) struct History {
    paths: ChannelPaths,
    searches: Sender<Search>,
    flags: Arc<Flags>,
    indexer: Once,
}

impl History {
    /// Starts the search thread. Nothing is indexed until [`Self::index`].
    pub(crate) fn start(paths: &ChannelPaths) -> Self {
        let (searches, rx) = mpsc::channel();
        let flags = Arc::new(Flags::default());
        let worker = SearchWorker {
            index: paths.data_dir.join(INDEX_FILE),
            db: paths.data_dir.join(crate::db::DB_FILE),
            flags: flags.clone(),
            adapters: chasm_history::adapters(),
            searcher: None,
            chasm: None,
        };
        thread::Builder::new()
            .name("history-search".into())
            .spawn(move || worker.run(rx))
            .expect("spawn the history search thread");
        Self {
            paths: paths.clone(),
            searches,
            flags,
            indexer: Once::new(),
        }
    }

    /// Starts the indexer, once.
    pub(crate) fn index(&self) {
        self.indexer.call_once(|| {
            let path = self.paths.data_dir.join(INDEX_FILE);
            let flags = self.flags.clone();
            thread::Builder::new()
                .name("history-index".into())
                .spawn(move || run_indexer(path, &flags))
                .expect("spawn the history indexer");
        });
    }

    /// Searches for connection `conn`, answering through `reply`.
    pub(crate) fn search(&self, conn: u64, query: String, limit: u32, reply: Reply) {
        let search = Search {
            conn,
            query,
            limit,
            reply,
        };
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

fn run_indexer(path: PathBuf, flags: &Flags) {
    lower_priority();
    let mut index = match Index::open(&path, chasm_history::adapters()) {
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
    flags.opened.store(true, Ordering::Release);
    while !flags.stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        let synced = index.sync(SyncOptions {
            readers: READERS,
            stop: &flags.stop,
            progress: &mut |_, _| {},
        });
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
        let until = Instant::now() + INTERVAL;
        while Instant::now() < until && !flags.stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(200));
        }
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
    /// Answers each connection's latest search, in the order connections
    /// asked. What arrives meanwhile is taken in before every answer, so a
    /// search waiting its turn is replaced by a later one of its
    /// connection.
    fn run(mut self, rx: Receiver<Search>) {
        let mut order = VecDeque::new();
        let mut latest: HashMap<u64, Search> = HashMap::new();
        fn take(next: Search, order: &mut VecDeque<u64>, latest: &mut HashMap<u64, Search>) {
            let conn = next.conn;
            match latest.insert(conn, next) {
                Some(old) => (old.reply)(Err(FetchError::Superseded {})),
                None => order.push_back(conn),
            }
        }
        while let Ok(first) = rx.recv() {
            take(first, &mut order, &mut latest);
            loop {
                while let Ok(next) = rx.try_recv() {
                    take(next, &mut order, &mut latest);
                }
                let Some(conn) = order.pop_front() else {
                    break;
                };
                let search = latest.remove(&conn).expect("queued");
                let body = self.answer(&search.query, search.limit);
                (search.reply)(body);
            }
        }
    }

    fn answer(&mut self, query: &str, limit: u32) -> Result<FetchBody, FetchError> {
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
            return Ok(FetchBody::SearchHistory {
                hits: Vec::new(),
                indexing,
            });
        };
        let hits = match searcher.search(query, limit.min(MAX_LIMIT) as usize) {
            Ok(hits) => hits,
            Err(e) => {
                // Opened again next time, in case the index was rebuilt.
                self.searcher = None;
                return Err(FetchError::Internal {
                    message: format!("cannot search the history: {e}"),
                });
            }
        };
        let hits = hits.into_iter().map(|hit| self.hit(hit)).collect();
        Ok(FetchBody::SearchHistory { hits, indexing })
    }

    fn hit(&mut self, hit: index::Hit) -> HistoryHit {
        let cwd = Some(hit.cwd.clone()).filter(|c| !c.is_empty());
        let session = match hit.harness {
            Harness::Claude => self.chasm_session(&hit.native_id),
            _ => None,
        };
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
            harness: match hit.harness {
                Harness::Claude => WireHarness::Claude,
                Harness::Pi => WireHarness::Pi,
                Harness::Agy => WireHarness::Agy,
                Harness::Codex => WireHarness::Codex,
            },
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
            resume,
        }
    }

    /// The chasm session, not settled, that runs Claude session `native_id`.
    /// A settled one can't be shown, so the hit resumes in a new one.
    fn chasm_session(&mut self, native_id: &str) -> Option<chasm_model::SessionId> {
        if self.chasm.is_none() {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            self.chasm = Connection::open_with_flags(&self.db, flags)
                .and_then(|c| c.busy_timeout(Duration::from_secs(1)).map(|()| c))
                .inspect_err(|e| eprintln!("chasmd: cannot open the database to search: {e}"))
                .ok();
        }
        let found = self
            .chasm
            .as_ref()?
            .prepare_cached(
                "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 AND NOT EXISTS ( \
               SELECT 1 FROM dispositions d \
               WHERE d.session_id = p.session_id AND d.kind = 'settled')",
            )
            .and_then(|mut stmt| stmt.query_row([native_id], |r| r.get::<_, String>(0)));
        match found.optional() {
            Ok(id) => id?.parse().ok(),
            Err(e) => {
                eprintln!("chasmd: cannot look up Claude session {native_id}: {e}");
                None
            }
        }
    }
}
