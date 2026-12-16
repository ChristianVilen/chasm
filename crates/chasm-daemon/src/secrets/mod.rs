//! The session actor orders requests and write completions with provider
//! events. The channel registry also serializes interrupt and shutdown with
//! the final enqueue to the originating connection.
#[cfg_attr(windows, path = "store_windows.rs")]
mod store;
#[cfg(test)]
#[cfg(unix)]
mod tests;

use crate::publish::out::Conn;
use chasm_core::channel::ChannelPaths;
use chasm_model::TurnId;
use chasm_protocol::{
    FetchBody, FetchId, ServerMsg,
    secret::{Answer, Label, Pending, Reply, Request, WAIT_SECS},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, RwLock, Weak},
    time::{Duration, Instant},
};
use store::Stored;

#[derive(Clone, Copy)]
struct Deadline {
    elapsed: Instant,
    wall: i64,
}

impl Deadline {
    fn after(seconds: u64) -> Self {
        Self {
            elapsed: Instant::now() + Duration::from_secs(seconds),
            wall: chasm_core::clock::system_ms() + seconds as i64 * 1000,
        }
    }
    fn expired(self) -> bool {
        Instant::now() >= self.elapsed || chasm_core::clock::system_ms() >= self.wall
    }
}

pub(crate) struct Caller(pub Arc<Conn>, pub FetchId);
impl Caller {
    fn reply(&self, reply: Reply) -> bool {
        self.0.push_global(ServerMsg::FetchResult {
            req: self.1,
            body: Ok(FetchBody::Secret(reply)),
        })
    }
}

struct Waiting {
    id: String,
    cli: Caller,
    label: Label,
    deadline: Deadline,
    writing: bool,
}

#[derive(Default)]
struct Session {
    turn: Option<TurnId>,
    interrupted: Option<TurnId>,
    waiting: Option<Waiting>,
    files: Vec<(Deadline, Stored)>,
}

impl Session {
    fn settle(&mut self, reply: Reply) -> bool {
        self.waiting.take().is_some_and(|w| w.cli.reply(reply))
    }

    fn expire(&mut self, turn: Option<TurnId>, garbage: &mut Vec<Stored>) {
        if self.turn != turn {
            self.turn = turn;
            self.settle(Reply::Cancelled);
            garbage.extend(self.files.drain(..).map(|(_, f)| f));
        }
        if let Some(w) = &self.waiting {
            if w.cli.0.is_closed() {
                self.waiting = None;
            } else if w.deadline.expired() {
                self.settle(Reply::Timeout);
            }
        }
        garbage.extend(
            self.files
                .extract_if(.., |(d, _)| d.expired())
                .map(|(_, f)| f),
        );
    }

    fn pending(&self) -> Option<Pending> {
        self.waiting.as_ref().map(|w| Pending {
            id: w.id.clone(),
            deadline_ms: w.deadline.wall,
        })
    }
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Session>,
    stopped: bool,
    available: bool,
    retry: Vec<Stored>,
    warned: bool,
}

pub(crate) struct Registry {
    state: Mutex<State>,
    paths: ChannelPaths,
    daemon: OnceLock<Weak<crate::Shared>>,
    /// Shutdown waits for writers before sweeping files still in actor queues.
    writing: RwLock<()>,
}

pub(crate) struct Write {
    id: String,
    ui: Caller,
    expires: Deadline,
    value: Answer,
}

pub(crate) struct Written {
    registry: Arc<Registry>,
    id: String,
    ui: Option<Caller>,
    expires: Deadline,
    file: Option<Stored>,
}

impl Drop for Written {
    fn drop(&mut self) {
        if let Some(ui) = self.ui.take() {
            ui.reply(Reply::Failed);
        }
        if let Some(f) = self.file.take() {
            self.registry.cleanup(vec![f]);
        }
    }
}

impl Registry {
    pub fn new(paths: ChannelPaths) -> Arc<Self> {
        Arc::new(Self {
            paths,
            daemon: OnceLock::new(),
            writing: RwLock::new(()),
            state: Mutex::default(),
        })
    }

    /// Called only after taking the channel locks, before accepting clients.
    pub fn start(self: &Arc<Self>, daemon: Weak<crate::Shared>) {
        let _ = self.daemon.set(daemon);
        let available = store::sweep(&self.paths).is_ok();
        if !available {
            eprintln!("chasmd: secret storage unavailable, retrying cleanup");
        }
        self.state.lock().unwrap().available = available;
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            let period = if cfg!(test) {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(1)
            };
            loop {
                std::thread::sleep(period);
                let Some(registry) = weak.upgrade() else {
                    break;
                };
                if !registry.maintain() {
                    break;
                }
            }
        });
    }

    /// Expiration is independent of projection, SQLite and client traffic.
    fn maintain(&self) -> bool {
        let _guard = self.writing.read().unwrap();
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return false;
        }
        if !state.available {
            drop(state);
            if store::sweep(&self.paths).is_ok() {
                self.state.lock().unwrap().available = true;
            }
            return true;
        }
        if state.sessions.is_empty() && state.retry.is_empty() && !state.warned {
            return true;
        }
        let mut changed = Vec::new();
        let mut garbage = std::mem::take(&mut state.retry);
        state.sessions.retain(|session, s| {
            let pending = s.waiting.is_some();
            s.expire(s.turn, &mut garbage);
            if pending && s.waiting.is_none() {
                changed.push(session.clone());
            }
            s.waiting.is_some() || !s.files.is_empty() || s.interrupted.is_some()
        });
        drop(state);
        self.cleanup(garbage);
        {
            let mut state = self.state.lock().unwrap();
            if state.retry.is_empty() {
                state.warned = false;
            }
        }
        if let Some(shared) = self.daemon.get().and_then(Weak::upgrade) {
            for session in changed {
                shared.engine().control_changed(&session);
            }
        }
        true
    }

    fn cleanup(&self, files: Vec<Stored>) {
        for file in files {
            if file.remove().is_err() {
                let mut state = self.state.lock().unwrap();
                let warn = !state.warned;
                state.warned = true;
                state.retry.push(file);
                drop(state);
                if warn {
                    eprintln!("chasmd: secret cleanup failed, retrying");
                }
            }
        }
    }

    fn with<T>(
        &self,
        session: &str,
        turn: Option<TurnId>,
        f: impl FnOnce(&mut Session, bool) -> T,
    ) -> T {
        // Command commits and shim detachments also take this lock. Keep it
        // through the registry transition and the in-memory queue push.
        let shared = self.daemon.get().and_then(Weak::upgrade);
        let daemon = shared.as_ref().map(|d| d.state());
        let turn = turn.filter(|turn| {
            let Some(st) = daemon.as_ref() else {
                return cfg!(test);
            };
            let key = (session.to_owned(), turn.run.0.to_string());
            !st.stopping
                && !st.closing
                && st.conns.contains_key(&key)
                && matches!(
                    st.runs.get(&key).map(|r| &r.state),
                    Some(crate::ctl::RunState::Attached { .. })
                )
        });
        let mut garbage = Vec::new();
        let mut state = self.state.lock().unwrap();
        let enabled = state.available && !state.stopped && turn.is_some();
        let storage_busy = state.warned;
        let s = state.sessions.entry(session.to_owned()).or_default();
        s.expire(turn, &mut garbage);
        let result = f(
            s,
            enabled && s.interrupted != turn && (!storage_busy || s.waiting.is_some()),
        );
        if s.waiting.is_none() && s.files.is_empty() && s.interrupted.is_none() {
            state.sessions.remove(session);
        }
        drop(state);
        drop(daemon);
        self.cleanup(garbage);
        result
    }

    pub fn active(&self, session: &str) -> bool {
        self.state.lock().unwrap().sessions.contains_key(session)
    }

    pub fn sync(&self, session: &str, turn: Option<TurnId>) -> Option<Pending> {
        if !self.active(session) {
            return None;
        }
        self.with(session, turn, |s, _| {
            if s.interrupted != turn {
                s.interrupted = None;
            }
            s.pending()
        })
    }

    pub fn interrupt<'a>(&'a self, session: &str, turn: TurnId) -> impl FnOnce() + use<'a> {
        let mut garbage = Vec::new();
        let mut state = self.state.lock().unwrap();
        let s = state.sessions.entry(session.into()).or_default();
        if s.turn.is_none() || s.turn == Some(turn) {
            s.interrupted = Some(turn);
            s.expire(None, &mut garbage);
        }
        drop(state);
        move || self.cleanup(garbage)
    }

    pub fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return;
        }
        state.stopped = true;
        let mut garbage = std::mem::take(&mut state.retry);
        for (_, mut s) in state.sessions.drain() {
            s.expire(None, &mut garbage);
        }
        drop(state);
        self.cleanup(garbage);
        let _guard = self.writing.write().unwrap();
        if store::sweep(&self.paths).is_err() {
            eprintln!("chasmd: secret cleanup failed");
        }
    }

    pub fn fetch(
        &self,
        session: &str,
        turn: Option<TurnId>,
        caller: Caller,
        request: Request,
    ) -> Option<Write> {
        self.with(session, turn, |s, enabled| {
            if !enabled || caller.0.is_closed() {
                caller.reply(Reply::Failed);
                return None;
            }
            let matches = |id: &str| s.waiting.as_ref().is_some_and(|w| w.id == id && !w.writing);
            let result = match request {
                Request::Start(label) if label.valid() => {
                    if s.waiting.is_some() {
                        Reply::Busy
                    } else {
                        s.waiting = Some(Waiting {
                            id: ulid::Ulid::generate().to_string(),
                            cli: caller,
                            label,
                            deadline: Deadline::after(WAIT_SECS),
                            writing: false,
                        });
                        return None;
                    }
                }
                Request::Inspect { id } if s.waiting.as_ref().is_some_and(|w| w.id == id) => {
                    Reply::Metadata(s.waiting.as_ref().unwrap().label.clone())
                }
                Request::Decline { id } if matches(&id) => {
                    s.settle(Reply::Declined);
                    Reply::Settled
                }
                Request::Provide { id, answer } if matches(&id) => {
                    s.waiting.as_mut().unwrap().writing = true;
                    return Some(Write {
                        id,
                        ui: caller,
                        value: answer,
                        expires: Deadline::after(1800),
                    });
                }
                _ => Reply::Failed,
            };
            caller.reply(result);
            None
        })
    }

    pub fn write(self: &Arc<Self>, job: Write) -> Written {
        let _guard = self.writing.read().unwrap();
        let stopped = self.state.lock().unwrap().stopped;
        let file = (!stopped)
            .then(|| Stored::create(&self.paths).ok())
            .flatten()
            .and_then(|(stored, file)| {
                if Stored::write(file, job.value.bytes()).is_ok() {
                    Some(stored)
                } else {
                    self.cleanup(vec![stored]);
                    None
                }
            });
        Written {
            id: job.id,
            registry: self.clone(),
            ui: Some(job.ui),
            expires: job.expires,
            file,
        }
    }

    pub fn finish(&self, session: &str, turn: Option<TurnId>, mut done: Written) {
        self.with(session, turn, |s, enabled| {
            let mut result = Reply::Failed;
            if enabled
                && s.waiting
                    .as_ref()
                    .is_some_and(|w| w.id == done.id && w.writing)
            {
                if !done.expires.expired()
                    && let Some(file) = done.file.take()
                {
                    let path = file.path.to_string_lossy().into_owned();
                    s.files.push((done.expires, file));
                    if s.settle(Reply::Path(path)) {
                        result = Reply::Settled;
                    } else {
                        done.file = s.files.pop().map(|(_, f)| f);
                    }
                } else {
                    s.settle(Reply::Failed);
                }
            }
            done.ui.take().unwrap().reply(result);
        });
    }
}
