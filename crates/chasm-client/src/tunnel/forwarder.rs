//! What forwards one server's ports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use super::listener::{Accepting, bind_for, free_here};
use super::mux::{self, Limits, Mux, Reset, STREAM_STACK};
use super::read_frames;
use crate::ssh::{BridgeEnds, SshConfig, SshError, open_tunnel};

/// How long a port may take to answer.
const ANSWER: Duration = Duration::from_secs(6);
/// How long a wake probe waits for the server.
const PROBE: Duration = Duration::from_secs(5);
/// How long the connection stays up with no port forwarded.
const IDLE: Duration = Duration::from_secs(30);
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// How many ports from one that a project listens on it may take next.
const NEXT_PORTS: u16 = 20;

/// A port of the server and the one on this machine that stands for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forwarded {
    pub remote: u16,
    pub local: u16,
}

/// Why a port couldn't be forwarded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardError {
    /// Nothing on the server listens on the port.
    NothingListens,
    /// The port didn't take the connection.
    NoAnswer,
    /// No port of this machine could be bound.
    NoLocalPort(String),
    /// The server's `chasm` can't forward ports.
    Outdated,
    /// The server couldn't be reached, and why.
    Unreachable(String),
    /// The connection is off, until resumed.
    Disconnected,
    /// The port was let go meanwhile.
    Stopped,
}

impl fmt::Display for ForwardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingListens => f.write_str("nothing listens on the port"),
            Self::NoAnswer => f.write_str("the port doesn't answer"),
            Self::NoLocalPort(e) => write!(f, "no free port on this machine: {e}"),
            Self::Outdated => f.write_str("the server's chasm can't forward ports"),
            Self::Unreachable(e) => write!(f, "can't reach the server: {e}"),
            Self::Disconnected => f.write_str("the server is disconnected"),
            Self::Stopped => f.write_str("forwarding was stopped"),
        }
    }
}

impl std::error::Error for ForwardError {}

enum Link {
    Down,
    Connecting,
    Up(Arc<Mux>),
}

struct Forward {
    local: u16,
    _accepting: Accepting,
}

struct State {
    config: SshConfig,
    forwards: BTreeMap<u16, Forward>,
    /// Ports that something on the server is known to listen on.
    listening: BTreeSet<u16>,
    link: Link,
    /// Counts the attempts to connect that failed, with the last one's
    /// error.
    failures: u64,
    failure: Option<ForwardError>,
    /// The connection's thread runs.
    running: bool,
    /// Counts the connections made.
    connections: u64,
    /// Try to connect without waiting longer.
    hurry: bool,
    /// When it last started to connect.
    tried: Option<Instant>,
    /// Calls of [`PortForwarder::open`] under way.
    opening: usize,
    suspended: bool,
    ended: bool,
}

impl State {
    fn wanted(&self) -> bool {
        !self.ended && !self.suspended && (self.opening > 0 || !self.forwards.is_empty())
    }

    /// Whether `port` is one the server is known to listen on, or follows
    /// one closely.
    fn may_use(&self, port: u16) -> bool {
        if self.ended {
            return false;
        }
        let run = port.saturating_sub(NEXT_PORTS)..=port;
        self.listening.range(run.clone()).next().is_some()
            || self.forwards.range(run).next().is_some()
    }
}

struct Inner {
    state: Mutex<State>,
    changed: Condvar,
    /// Held while a port is bound, so that two askers get the same one.
    binding: Mutex<()>,
    servers: Servers,
}

/// The servers whose ports are forwarded to this machine, so that no port
/// here stands for one server's while another server uses its number.
#[derive(Clone, Default)]
pub struct Servers(Arc<Mutex<Vec<Weak<Inner>>>>);

impl Servers {
    fn all(&self) -> Vec<Arc<Inner>> {
        let mut servers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        servers.retain(|s| s.strong_count() > 0);
        servers.iter().filter_map(Weak::upgrade).collect()
    }

    fn add(&self, server: &Arc<Inner>) {
        let mut servers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        servers.push(Arc::downgrade(server));
    }

    /// Whether a server uses `port`, or may well next: as far as is known,
    /// or as the servers connected to for their ports say.
    fn use_port(&self, port: u16) -> bool {
        let servers = self.all();
        servers.iter().any(|s| s.lock().may_use(port))
            || (servers.iter()).any(|s| s.up().is_some_and(|mux| answers(&mux, port)))
    }
}

/// Forwards one server's ports, over one connection it starts for the first
/// of them. The connection comes back by itself while any port is
/// forwarded, and the ports on this machine stay bound meanwhile. Ends with
/// [`Self::end`] or when dropped.
pub struct PortForwarder {
    inner: Arc<Inner>,
}

impl PortForwarder {
    pub fn new(config: SshConfig) -> Self {
        Self::among(config, &Servers::default())
    }

    /// Forwards the ports of one of `servers`.
    pub fn among(config: SshConfig, servers: &Servers) -> Self {
        let this = Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    config,
                    forwards: BTreeMap::new(),
                    listening: BTreeSet::new(),
                    link: Link::Down,
                    failures: 0,
                    failure: None,
                    running: false,
                    connections: 0,
                    hurry: false,
                    tried: None,
                    opening: 0,
                    suspended: false,
                    ended: false,
                }),
                changed: Condvar::new(),
                binding: Mutex::new(()),
                servers: servers.clone(),
            }),
        };
        servers.add(&this.inner);
        this
    }

    /// Learns on which ports the server's jobs listen.
    pub fn set_listening(&self, ports: BTreeSet<u16>) {
        self.inner.lock().listening = ports;
    }

    /// Forwards `remote` if something listens on it, or tells the port it
    /// is forwarded to already. Blocks while it connects.
    pub fn open(&self, remote: u16) -> Result<Forwarded, ForwardError> {
        self.inner.lock().opening += 1;
        let result = self.inner.open(remote);
        let mut state = self.inner.lock();
        state.opening -= 1;
        self.inner.changed.notify_all();
        drop(state);
        result
    }

    /// Whether this machine has the number `port` free to forward the
    /// server's under. Blocks for a moment.
    pub fn free(&self, port: u16) -> bool {
        // Finding out holds the port, which a forward must not take for
        // someone else's.
        let _one = (self.inner.binding.lock()).unwrap_or_else(|e| e.into_inner());
        free_here(port)
    }

    /// The ports forwarded, by the server's number.
    pub fn list(&self) -> Vec<Forwarded> {
        (self.inner.lock().forwards.iter())
            .map(|(&remote, f)| Forwarded {
                remote,
                local: f.local,
            })
            .collect()
    }

    /// Counts the connections made so far: while it stays the same, none
    /// that a page holds open through its port broke with one.
    pub fn connections(&self) -> u64 {
        self.inner.lock().connections
    }

    /// How the server is reached.
    pub fn config(&self) -> SshConfig {
        self.inner.lock().config.clone()
    }

    /// Stops forwarding `remote`, breaking off its connections. Returns
    /// whether it was forwarded.
    pub fn stop(&self, remote: u16) -> bool {
        let mut state = self.inner.lock();
        let forward = state.forwards.remove(&remote);
        if let Link::Up(mux) = &state.link {
            mux.reset_port(remote);
        }
        self.inner.changed.notify_all();
        // Its threads may be waiting for the lock.
        drop(state);
        forward.is_some()
    }

    /// Ends the connection, keeping the ports bound, until [`Self::resume`].
    pub fn suspend(&self) {
        let mut state = self.inner.lock();
        state.suspended = true;
        state.disconnect();
        self.inner.changed.notify_all();
    }

    pub fn resume(&self) {
        self.inner.lock().suspended = false;
        self.retry();
    }

    /// Connects now if the connection is down and wanted, instead of when
    /// the next attempt is due.
    pub fn retry(&self) {
        let mut state = self.inner.lock();
        if matches!(state.link, Link::Down) {
            state.hurry = true;
        }
        self.inner.run_if_wanted(&mut state);
        self.inner.changed.notify_all();
    }

    /// Checks soon whether the connection still works, as after sleep.
    pub fn probe(&self) {
        if let Link::Up(mux) = &self.inner.lock().link {
            mux.probe(PROBE);
        }
    }

    /// Stops forwarding every port, for good.
    pub fn end(&self) {
        let mut state = self.inner.lock();
        state.ended = true;
        state.disconnect();
        let forwards = std::mem::take(&mut state.forwards);
        self.inner.changed.notify_all();
        drop(state);
        drop(forwards);
    }
}

/// Whether something listens on `port` at the other end of `mux`.
fn answers(mux: &Arc<Mux>, port: u16) -> bool {
    (mux.open(port).and_then(|s| s.wait_opened(ANSWER))).is_ok()
}

impl Drop for PortForwarder {
    fn drop(&mut self) {
        self.end();
    }
}

impl State {
    fn disconnect(&self) {
        if let Link::Up(mux) = &self.link {
            mux.close();
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, left: Duration) -> MutexGuard<'a, State> {
        (self.changed.wait_timeout(state, left))
            .unwrap_or_else(|e| e.into_inner())
            .0
    }

    fn open(self: &Arc<Self>, remote: u16) -> Result<Forwarded, ForwardError> {
        self.check(remote)?;
        let _one = self.binding.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = self.lock().forwards.get(&remote) {
            return Ok(Forwarded {
                remote,
                local: f.local,
            });
        }
        let bound = bind_for(remote, |p| self.servers.use_port(p))
            .map_err(|e| ForwardError::NoLocalPort(e.to_string()))?;
        let local = bound.port;
        let inner = Arc::downgrade(self);
        let accepting = Accepting::start(bound, move |socket| match inner.upgrade() {
            Some(inner) => inner.connection(remote, socket),
            None => mux::break_off(&socket),
        })
        .map_err(|e| ForwardError::NoLocalPort(e.to_string()))?;
        let mut state = self.lock();
        if state.ended {
            drop(state);
            return Err(ForwardError::Stopped);
        }
        let forward = Forward {
            local,
            _accepting: accepting,
        };
        state.forwards.insert(remote, forward);
        Ok(Forwarded { remote, local })
    }

    /// The connection, if it is up.
    fn up(&self) -> Option<Arc<Mux>> {
        match &self.lock().link {
            Link::Up(mux) if !mux.is_closed() => Some(mux.clone()),
            _ => None,
        }
    }

    /// Whether `remote` takes connections.
    fn check(self: &Arc<Self>, remote: u16) -> Result<(), ForwardError> {
        // A connection that broke unnoticed, as in sleep, fails the first
        // time.
        for last in [false, true] {
            let mux = self.connected()?;
            let answer = mux.open(remote).and_then(|s| s.wait_opened(ANSWER));
            return match answer {
                Ok(()) => Ok(()),
                Err(Reset::Refused) => Err(ForwardError::NothingListens),
                Err(Reset::Lost | Reset::TimedOut) if !last => {
                    if answer == Err(Reset::TimedOut) {
                        if mux.heard_within(ANSWER) {
                            return Err(ForwardError::NoAnswer);
                        }
                        mux.close();
                    }
                    self.left(&mux);
                    continue;
                }
                Err(Reset::Lost) => Err(ForwardError::Unreachable("the connection broke".into())),
                Err(_) => Err(ForwardError::NoAnswer),
            };
        }
        unreachable!("the last attempt returns")
    }

    /// Waits until the connection's thread has let go of `mux`.
    fn left(&self, mux: &Arc<Mux>) {
        let end = Instant::now() + ANSWER;
        let mut state = self.lock();
        while matches!(&state.link, Link::Up(up) if Arc::ptr_eq(up, mux)) && Instant::now() < end {
            state = self.wait(state, Duration::from_millis(100));
        }
    }

    /// The connection, once it is up. Fails when an attempt made meanwhile
    /// does.
    fn connected(self: &Arc<Self>) -> Result<Arc<Mux>, ForwardError> {
        let mut state = self.lock();
        let failures = state.failures;
        state.hurry |= matches!(state.link, Link::Down);
        loop {
            if state.ended {
                return Err(ForwardError::Stopped);
            }
            if state.suspended {
                return Err(ForwardError::Disconnected);
            }
            if let Link::Up(mux) = &state.link
                && !mux.is_closed()
            {
                return Ok(mux.clone());
            }
            if state.failures != failures
                && let Some(failure) = &state.failure
            {
                return Err(failure.clone());
            }
            self.run_if_wanted(&mut state);
            self.changed.notify_all();
            state = self.wait(state, Duration::from_secs(1));
        }
    }

    /// A connection to the port on this machine that stands for `remote`.
    fn connection(self: &Arc<Self>, remote: u16, socket: TcpStream) {
        let mut state = self.lock();
        let stream = match &state.link {
            Link::Up(mux) => mux.open(remote).ok(),
            Link::Connecting => None,
            Link::Down => {
                // Someone wants the page: worth trying now, but a page that
                // keeps asking must not start one attempt after another.
                state.hurry |= (state.tried).is_none_or(|at| at.elapsed() >= RETRY_MIN);
                self.changed.notify_all();
                None
            }
        };
        drop(state);
        let Some(stream) = stream else {
            return mux::break_off(&socket);
        };
        // Without a thread, dropping both breaks them off.
        let _ = thread::Builder::new()
            .name("chasm-tunnel-down".into())
            .stack_size(STREAM_STACK)
            .spawn(move || mux::pump(socket, stream));
    }

    fn run_if_wanted(self: &Arc<Self>, state: &mut State) {
        if state.running || !state.wanted() {
            return;
        }
        let inner = self.clone();
        let spawned = thread::Builder::new()
            .name("chasm-tunnel".into())
            .spawn(move || inner.run());
        match spawned {
            Ok(_) => state.running = true,
            Err(e) => {
                state.failures += 1;
                state.failure = Some(ForwardError::Unreachable(e.to_string()));
            }
        }
    }

    /// Keeps the connection up while it is wanted.
    fn run(self: Arc<Self>) {
        let mut retry = RETRY_MIN;
        loop {
            let config = {
                let mut state = self.lock();
                if !state.wanted() {
                    state.running = false;
                    return;
                }
                state.link = Link::Connecting;
                state.hurry = false;
                state.tried = Some(Instant::now());
                state.config.clone()
            };
            let started = Instant::now();
            match open_tunnel(&config) {
                Ok(process) => {
                    self.carry(process, &config);
                    // One that keeps breaking soon is retried ever later.
                    if started.elapsed() > RETRY_MAX {
                        retry = RETRY_MIN;
                    }
                }
                Err(e) => {
                    let mut state = self.lock();
                    state.link = Link::Down;
                    state.failures += 1;
                    state.failure = Some(match e {
                        SshError::Outdated => ForwardError::Outdated,
                        e => ForwardError::Unreachable(e.to_string()),
                    });
                    self.changed.notify_all();
                }
            }
            let mut state = self.lock();
            let due = Instant::now() + retry;
            while state.wanted() && !state.hurry {
                let left = due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                state = self.wait(state, left);
            }
            retry = match state.hurry {
                true => RETRY_MIN,
                false => (retry * 2).min(RETRY_MAX),
            };
        }
    }

    /// Carries streams over `process` until it ends or isn't wanted.
    fn carry(self: &Arc<Self>, process: BridgeEnds, config: &SshConfig) {
        let timing = config.timing;
        let BridgeEnds {
            stdin,
            stdout,
            child,
        } = process;
        let mux = Mux::client(Limits::default());
        {
            let mut state = self.lock();
            // Suspended or ended while connecting.
            if !state.wanted() {
                state.link = Link::Down;
                return;
            }
            state.link = Link::Up(mux.clone());
            state.connections += 1;
            state.failure = None;
            self.changed.notify_all();
        }
        let writer = mux.clone();
        let writing = thread::Builder::new()
            .name("chasm-tunnel-writer".into())
            .spawn(move || {
                let _ = writer.run_writer(stdin, timing.heartbeat_interval);
                writer.close();
            });
        let idle = self.clone();
        let watched = mux.clone();
        let watching = thread::Builder::new()
            .name("chasm-tunnel-idle".into())
            .spawn(move || idle.close_when_idle(&watched));
        // A file can be read while only borrowed, which the pipe can't.
        #[cfg(not(unix))]
        let stdout = std::fs::File::from(std::os::windows::io::OwnedHandle::from(stdout));
        if writing.is_ok() && watching.is_ok() {
            let _ = read_frames(&stdout, &mux, || {
                mux.deadline(timing.heartbeat_timeout, timing.write_timeout)
            });
        }
        mux.close();
        {
            let mut state = self.lock();
            state.link = Link::Down;
            self.changed.notify_all();
        }
        // Ends the process, which frees a writer stuck on its input.
        drop(stdout);
        drop(child);
        for thread in [writing, watching].into_iter().flatten() {
            let _ = thread.join();
        }
    }

    /// Closes `mux` once no port has been forwarded for a while.
    fn close_when_idle(&self, mux: &Mux) {
        let mut since = None;
        let mut state = self.lock();
        while !mux.is_closed() {
            if state.wanted() {
                since = None;
                // Only as a fallback: what changes `wanted` wakes this.
                state = self.wait(state, Duration::from_secs(60));
                continue;
            }
            let left = IDLE.saturating_sub(since.get_or_insert_with(Instant::now).elapsed());
            if left.is_zero() || state.ended || state.suspended {
                mux.close();
                return;
            }
            state = self.wait(state, left);
        }
    }
}
