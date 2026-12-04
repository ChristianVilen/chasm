//! chasmd: the restartable controller of a channel's shims.
//!
//! chasmd holds no state that matters only in memory. Every start, whether
//! after an upgrade, a crash or `kill -9`, runs the same path:
//!
//! 1. take `chasmd.lock` ([`singleton`]); a second chasmd on the channel stops
//!    here;
//! 2. migrate `chasm.sqlite` and raise the epoch ([`db`]);
//! 3. publish `chasmd.sock` and answer [`ctl`] requests;
//! 4. scan every run, attach to live shims with the new epoch, fold and
//!    reconcile the outbox ([`recovery`]);
//! 5. enable the scheduler, once nothing recovery requires is outstanding:
//!    no scan or database error and no blocked run.

pub mod ctl;
pub mod db;
pub mod fold;
pub mod outbox;
pub mod recovery;
pub mod seal;
pub mod singleton;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use chasm_core::channel::ChannelPaths;
use chasm_shim_protocol::{read_msg, write_msg};
use rusqlite::Connection;

use crate::ctl::{OutboxEntry, Phase, RunState, RunStatus, Status};
use crate::singleton::{DaemonLock, SocketGuard};

#[derive(Debug)]
pub enum StartError {
    /// Another chasmd holds the channel's lock.
    AlreadyRunning,
    Other(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("another chasmd is running on this channel"),
            Self::Other(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for StartError {}

/// A started chasmd. Dropping it closes its shim connections, leaving the
/// shims running, and unlinks `chasmd.sock` if it is still ours.
pub struct Daemon {
    shared: Arc<Shared>,
    // Fields drop in order: the socket goes before the lock, so whoever
    // finds the lock free also finds no stale socket of ours.
    socket: SocketGuard,
    _lock: DaemonLock,
}

/// State shared by recovery, shim connections and the ctl server.
pub struct Shared {
    pub paths: ChannelPaths,
    pub epoch: u64,
    db: Mutex<Connection>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The startup scan has finished.
    recovered: bool,
    /// What recovery or a shim connection couldn't do, which a restart has
    /// to retry.
    errors: Vec<String>,
    /// By `(session_id, run_id)`.
    runs: BTreeMap<(String, String), RunStatus>,
    /// Pending `req_id`s the shim will acknowledge.
    awaiting: HashSet<u128>,
    /// Controller connections by `(session_id, run_id)`, closed when the
    /// daemon stops.
    conns: HashMap<(String, String), UnixStream>,
    /// Set when the daemon stops; nothing acts on a run after that.
    closing: bool,
    /// Set once `Shutdown` is accepted.
    stopping: bool,
}

impl State {
    /// What keeps the scheduler off. Empty once recovery has finished with
    /// no errors and no run is blocked.
    fn blockers(&self) -> Vec<String> {
        let mut blockers = Vec::new();
        if !self.recovered {
            blockers.push("recovery is running".to_owned());
        }
        blockers.extend(self.errors.iter().cloned());
        for run in self.runs.values() {
            if run.state == RunState::Blocked {
                blockers.push(format!(
                    "run {} of session {} is blocked: {}",
                    run.run_id, run.session_id, run.detail
                ));
            }
        }
        blockers
    }
}

impl Daemon {
    /// Steps 1 to 3 of the startup path: the lock, the epoch and the socket.
    pub fn start(paths: ChannelPaths) -> Result<Self, StartError> {
        let other =
            |what: &str, e: &dyn std::fmt::Display| StartError::Other(format!("{what}: {e}"));
        fs::create_dir_all(&paths.data_dir)
            .map_err(|e| other("cannot create the data directory", &e))?;
        let lock = DaemonLock::try_acquire(&paths.data_dir)
            .map_err(|e| other("cannot lock chasmd.lock", &e))?
            .ok_or(StartError::AlreadyRunning)?;
        let conn = db::open(&paths.data_dir.join(db::DB_FILE))
            .map_err(|e| other("cannot open the database", &e))?;
        let epoch = db::bump_epoch(&conn).map_err(|e| other("cannot raise the epoch", &e))?;
        let socket = SocketGuard::publish(&paths, &lock)
            .map_err(|e| other("cannot publish chasmd.sock", &e))?;
        let shared = Arc::new(Shared {
            paths,
            epoch,
            db: Mutex::new(conn),
            state: Mutex::new(State::default()),
        });
        Ok(Self {
            shared,
            socket,
            _lock: lock,
        })
    }

    pub fn epoch(&self) -> u64 {
        self.shared.epoch
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Steps 4 and 5: recovers every run. Returns what keeps the scheduler
    /// off; it is enabled once that is empty, which may be later, when a
    /// background attach succeeds.
    pub fn recover(&self) -> Vec<String> {
        let errors = recovery::recover_all(&self.shared);
        let mut st = self.shared.state();
        st.errors.extend(errors);
        st.recovered = true;
        st.blockers()
    }

    pub fn status(&self) -> Status {
        self.shared.status()
    }

    /// Answers ctl requests on `chasmd.sock` in the background. `Shutdown`
    /// sends on `shutdown`.
    pub fn serve_ctl(&self, shutdown: Sender<()>) -> io::Result<()> {
        let listener = self.socket.listener.try_clone()?;
        let shared = self.shared.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                let shutdown = shutdown.clone();
                thread::spawn(move || serve_ctl_conn(&shared, stream, &shutdown));
            }
        });
        Ok(())
    }
}

fn serve_ctl_conn(shared: &Shared, stream: UnixStream, shutdown: &Sender<()>) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    while let Ok(Some(request)) = read_msg::<ctl::Request>(&mut reader) {
        let response = match request {
            ctl::Request::Status => ctl::Response::Status(shared.status()),
            ctl::Request::Shutdown => {
                shared.state().stopping = true;
                ctl::Response::ShuttingDown
            }
        };
        let stop = response == ctl::Response::ShuttingDown;
        if write_msg(&mut writer, &response).is_err() {
            return;
        }
        if stop {
            let _ = shutdown.send(());
            return;
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let mut st = self.shared.state();
        st.closing = true;
        for conn in st.conns.values() {
            let _ = conn.shutdown(Shutdown::Both);
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap()
    }

    /// Runs `f` on the database. For tests and tools that seed or inspect
    /// it while the daemon runs.
    pub fn with_db<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        f(&self.db())
    }

    pub fn status(&self) -> Status {
        let rows = outbox::summaries(&self.db());
        let st = self.state();
        let mut blockers = st.blockers();
        if let Err(e) = &rows {
            blockers.push(format!("cannot list the outbox: {e}"));
        }
        let ready = blockers.is_empty() && !st.stopping;
        Status {
            pid: std::process::id(),
            channel: self.paths.channel.to_string(),
            epoch: self.epoch,
            phase: if ready {
                Phase::Ready
            } else {
                Phase::Recovering
            },
            scheduler_enabled: ready,
            build_id: Some(chasm_build::BUILD_ID.to_owned()),
            blockers,
            stopping: st.stopping,
            runs: st.runs.values().cloned().collect(),
            outbox: rows
                .unwrap_or_default()
                .into_iter()
                .map(|row| OutboxEntry {
                    awaiting_ack: row.status == outbox::Status::Pending
                        && st.awaiting.contains(&row.req_id),
                    intent_id: row.intent_id,
                    session_id: row.session_id,
                    run_id: row.run_id,
                    status: row.status,
                })
                .collect(),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
