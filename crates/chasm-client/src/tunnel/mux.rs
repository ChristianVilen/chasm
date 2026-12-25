//! Many TCP streams over one bridge connection.
//!
//! Each end keeps a [`Mux`]. A thread that owns the connection's input feeds
//! it frames ([`Mux::receive`]), another writes what [`Mux::run_writer`]
//! produces, and [`pump`] copies between a [`MuxStream`] and a socket.
//!
//! What waits in memory is bounded by [`Limits`]:
//!
//! - A stream's sender may have at most `window` bytes on their way that the
//!   other end's socket hasn't taken. The receiver returns credit as its
//!   socket takes them, so a stream nobody reads stops at its window and
//!   holds up no other stream.
//! - A stream keeps at most `queue` bytes waiting for the connection.
//!   Streams with data waiting take turns, a chunk each, so a large download
//!   can't starve a small message.
//! - Control frames are kept as each stream's state rather than queued, and
//!   go before data.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::bridge::{HeartbeatState, TAG_PING, TAG_PONG, encode_bounded_frame};

/// Frame tag asking the server to connect a stream to a port.
const TAG_OPEN: u8 = 0x20;
/// Frame tag telling that a stream's port answered.
const TAG_OPENED: u8 = 0x21;
/// Frame tag carrying a stream's bytes.
const TAG_BYTES: u8 = 0x22;
/// Frame tag letting the other end send that many more bytes.
const TAG_CREDIT: u8 = 0x23;
/// Frame tag telling that no more bytes follow in this direction.
const TAG_FINISH: u8 = 0x24;
/// Frame tag ending a stream in both directions at once.
const TAG_RESET: u8 = 0x25;

/// Most bytes in one frame, and so how long a stream's turn lasts.
pub const MAX_CHUNK: usize = 16 << 10;
/// Most payload bytes of a tunnel frame: tag, stream and chunk.
pub const MAX_TUNNEL_PAYLOAD: u32 = MAX_CHUNK as u32 + 5;
/// Resets waiting for streams that were never accepted. A peer that makes
/// more is broken, and the connection ends.
const MAX_REFUSALS: usize = 1024;
/// How long a write to a socket waits before it looks whether the stream
/// was reset meanwhile.
const WRITE_SLICE: Duration = Duration::from_millis(250);

/// Bounds on what one connection carries and keeps in memory. Both ends
/// must use the same `window`.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Streams open at once.
    pub streams: usize,
    /// Bytes a stream may have sent that the other end's socket hasn't
    /// taken.
    pub window: usize,
    /// Bytes a stream may have waiting for the connection.
    pub queue: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            streams: 128,
            window: 512 << 10,
            queue: 64 << 10,
        }
    }
}

impl Limits {
    /// The server's: it may still be letting go of streams the client
    /// already replaced.
    pub fn for_server() -> Self {
        let limits = Self::default();
        Self {
            streams: limits.streams * 2,
            ..limits
        }
    }
}

/// Why a stream ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    /// Either socket broke off, or its owner let go.
    Aborted,
    /// Nothing listens on the port.
    Refused,
    /// As many streams are open as may be.
    TooMany,
    /// The server couldn't connect to the port for another reason.
    Unreachable,
    /// The connection to the server ended.
    Lost,
    /// The port didn't answer in time.
    TimedOut,
}

impl Reset {
    fn code(self) -> u8 {
        match self {
            Self::Aborted | Self::Lost | Self::TimedOut => 0,
            Self::Refused => 1,
            Self::TooMany => 2,
            Self::Unreachable => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Refused,
            2 => Self::TooMany,
            3 => Self::Unreachable,
            _ => Self::Aborted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Frame {
    Ping(u64),
    Pong(u64),
    Open { stream: u32, port: u16 },
    Opened { stream: u32 },
    Bytes { stream: u32, data: Vec<u8> },
    Credit { stream: u32, bytes: u32 },
    Finish { stream: u32 },
    Reset { stream: u32, reason: Reset },
}

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

impl Frame {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        let mut head = |tag: u8, stream: u32| {
            out.push(tag);
            out.extend_from_slice(&stream.to_le_bytes());
        };
        match self {
            Self::Ping(seq) | Self::Pong(seq) => {
                out.push(if matches!(self, Self::Ping(_)) {
                    TAG_PING
                } else {
                    TAG_PONG
                });
                out.extend_from_slice(&seq.to_le_bytes());
            }
            Self::Open { stream, port } => {
                head(TAG_OPEN, *stream);
                out.extend_from_slice(&port.to_le_bytes());
            }
            Self::Opened { stream } => head(TAG_OPENED, *stream),
            Self::Bytes { stream, data } => {
                head(TAG_BYTES, *stream);
                out.extend_from_slice(data);
            }
            Self::Credit { stream, bytes } => {
                head(TAG_CREDIT, *stream);
                out.extend_from_slice(&bytes.to_le_bytes());
            }
            Self::Finish { stream } => head(TAG_FINISH, *stream),
            Self::Reset { stream, reason } => {
                head(TAG_RESET, *stream);
                out.push(reason.code());
            }
        }
        encode_bounded_frame(&out, MAX_TUNNEL_PAYLOAD).expect("a tunnel frame fits its bound")
    }

    fn decode(payload: &[u8]) -> io::Result<Self> {
        let short = || invalid("tunnel frame has the wrong length");
        let (&tag, rest) = payload.split_first().ok_or_else(short)?;
        if matches!(tag, TAG_PING | TAG_PONG) {
            let seq = u64::from_le_bytes(rest.try_into().map_err(|_| short())?);
            return Ok(match tag {
                TAG_PING => Self::Ping(seq),
                _ => Self::Pong(seq),
            });
        }
        let (stream, rest) = rest.split_first_chunk::<4>().ok_or_else(short)?;
        let stream = u32::from_le_bytes(*stream);
        let empty = |frame| rest.is_empty().then_some(frame).ok_or_else(short);
        match tag {
            TAG_OPEN => Ok(Self::Open {
                stream,
                port: u16::from_le_bytes(rest.try_into().map_err(|_| short())?),
            }),
            TAG_OPENED => empty(Self::Opened { stream }),
            TAG_BYTES if rest.is_empty() => Err(short()),
            TAG_BYTES => Ok(Self::Bytes {
                stream,
                data: rest.to_vec(),
            }),
            TAG_CREDIT => Ok(Self::Credit {
                stream,
                bytes: u32::from_le_bytes(rest.try_into().map_err(|_| short())?),
            }),
            TAG_FINISH => empty(Self::Finish { stream }),
            TAG_RESET => match rest {
                [code] => Ok(Self::Reset {
                    stream,
                    reason: Reset::from_code(*code),
                }),
                _ => Err(short()),
            },
            other => Err(invalid(format!("unknown tunnel frame tag {other:#04x}"))),
        }
    }
}

struct Stream {
    port: u16,
    /// Wakes the threads copying this stream.
    wake: Arc<Condvar>,
    /// Handles to it that still exist, 0 or 1.
    held: bool,
    /// The other end's port answered, or this end accepted.
    opened: bool,
    reset: Option<Reset>,

    // Control frames it owes the other end.
    send_open: bool,
    send_opened: bool,
    send_reset: Option<Reset>,
    /// Bytes the socket took that the other end isn't told of yet.
    owed: usize,
    /// It is in [`State::signals`].
    signalled: bool,

    // Bytes going out.
    out: VecDeque<Vec<u8>>,
    out_bytes: usize,
    /// How many more bytes the other end takes.
    credit: usize,
    finish: Finish,
    /// It is in [`State::ready`].
    ready: bool,

    // Bytes coming in.
    inbound: VecDeque<Vec<u8>>,
    /// How many more bytes the other end may send.
    allowance: usize,
    peer_finished: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    No,
    Wanted,
    Sent,
}

impl Stream {
    fn new(port: u16, limits: Limits) -> Self {
        Self {
            port,
            wake: Arc::new(Condvar::new()),
            held: true,
            opened: false,
            reset: None,
            send_open: false,
            send_opened: false,
            send_reset: None,
            owed: 0,
            signalled: false,
            out: VecDeque::new(),
            out_bytes: 0,
            credit: limits.window,
            finish: Finish::No,
            ready: false,
            inbound: VecDeque::new(),
            allowance: limits.window,
            peer_finished: false,
        }
    }

    fn end(&mut self, reason: Reset) {
        self.reset.get_or_insert(reason);
        self.out.clear();
        self.out_bytes = 0;
        self.inbound.clear();
        self.wake.notify_all();
    }

    fn done(&self) -> bool {
        !self.held
            && self.send_reset.is_none()
            && (self.reset.is_some() || (self.finish == Finish::Sent && self.peer_finished))
    }
}

struct State {
    streams: HashMap<u32, Stream>,
    /// The newest stream's number; the client counts up from 1.
    last: u32,
    /// Streams owing a control frame, each once.
    signals: VecDeque<u32>,
    /// Streams with bytes or their end to send, each once, in turn.
    ready: VecDeque<u32>,
    /// Resets for streams never accepted.
    refusals: VecDeque<(u32, Reset)>,
    pong: Option<u64>,
    ping: Option<u64>,
    closed: bool,
}

/// One end of a tunnel's connection.
pub struct Mux {
    state: Mutex<State>,
    /// Wakes the writer.
    writer: Condvar,
    limits: Limits,
    /// Whether the other end may open streams. Only a server's client may:
    /// a server must not reach this machine's ports.
    serves: bool,
    heartbeat: HeartbeatState,
}

/// A stream the client asked for, to connect to `port`.
pub struct Incoming {
    pub port: u16,
    pub stream: MuxStream,
}

impl Mux {
    /// The end that opens streams.
    pub fn client(limits: Limits) -> Arc<Self> {
        Self::new(limits, false)
    }

    /// The end that connects them to its ports.
    pub fn server(limits: Limits) -> Arc<Self> {
        Self::new(limits, true)
    }

    fn new(limits: Limits, serves: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                streams: HashMap::new(),
                last: 0,
                signals: VecDeque::new(),
                ready: VecDeque::new(),
                refusals: VecDeque::new(),
                pong: None,
                ping: None,
                closed: false,
            }),
            writer: Condvar::new(),
            limits,
            serves,
            heartbeat: HeartbeatState::new(),
        })
    }

    /// Whether the other end was heard within the last `time`.
    pub fn heard_within(&self, time: Duration) -> bool {
        !self.heartbeat.heartbeat_expired(time)
    }

    /// Whether one write has been stuck for `timeout`.
    pub fn stalled(&self, timeout: Duration) -> bool {
        self.heartbeat.write_stalled(timeout)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks the other end for a stream to `port`. Bytes may be written at
    /// once; [`MuxStream::wait_opened`] tells whether the port answered.
    pub fn open(self: &Arc<Self>, port: u16) -> Result<MuxStream, Reset> {
        let mut state = self.lock();
        if state.closed {
            return Err(Reset::Lost);
        }
        if state.streams.len() >= self.limits.streams {
            return Err(Reset::TooMany);
        }
        let Some(id) = state.last.checked_add(1) else {
            return Err(Reset::TooMany);
        };
        state.last = id;
        let mut stream = Stream::new(port, self.limits);
        stream.send_open = true;
        let wake = stream.wake.clone();
        state.streams.insert(id, stream);
        self.signal(&mut state, id);
        Ok(MuxStream {
            mux: self.clone(),
            id,
            wake,
        })
    }

    /// Takes a frame's payload from the connection. Returns the stream it
    /// asks for, if it does. After an error the connection can't go on.
    pub fn receive(self: &Arc<Self>, payload: &[u8]) -> io::Result<Option<Incoming>> {
        let frame = Frame::decode(payload)?;
        self.heartbeat.note_peer_activity();
        let mut state = self.lock();
        match frame {
            Frame::Ping(seq) => {
                state.pong = Some(seq);
                self.writer.notify_one();
            }
            Frame::Pong(seq) => self.heartbeat.note_pong(seq),
            Frame::Open { stream: id, port } => {
                if !self.serves {
                    return Err(invalid("a server asked for a port of this machine"));
                }
                if id <= state.last {
                    return Err(invalid(format!("tunnel stream {id} opened twice")));
                }
                state.last = id;
                if state.streams.len() >= self.limits.streams {
                    if state.refusals.len() >= MAX_REFUSALS {
                        return Err(invalid("too many tunnel streams refused"));
                    }
                    state.refusals.push_back((id, Reset::TooMany));
                    self.writer.notify_one();
                    return Ok(None);
                }
                let stream = Stream::new(port, self.limits);
                let wake = stream.wake.clone();
                state.streams.insert(id, stream);
                return Ok(Some(Incoming {
                    port,
                    stream: MuxStream {
                        mux: self.clone(),
                        id,
                        wake,
                    },
                }));
            }
            Frame::Opened { stream } => {
                if let Some(s) = state.streams.get_mut(&stream) {
                    s.opened = true;
                    s.wake.notify_all();
                }
            }
            // Frames of a stream already gone were on their way when it
            // ended.
            Frame::Bytes { stream, data } => {
                if let Some(s) = state.streams.get_mut(&stream)
                    && s.reset.is_none()
                {
                    if data.len() > s.allowance || s.peer_finished {
                        return Err(invalid(format!(
                            "tunnel stream {stream} sent more than it may"
                        )));
                    }
                    s.allowance -= data.len();
                    s.inbound.push_back(data);
                    s.wake.notify_all();
                }
            }
            Frame::Credit { stream, bytes } => {
                if let Some(s) = state.streams.get_mut(&stream) {
                    s.credit = s.credit.saturating_add(bytes as usize);
                    if s.credit > self.limits.window {
                        return Err(invalid(format!("tunnel stream {stream} got excess credit")));
                    }
                    s.wake.notify_all();
                }
            }
            Frame::Finish { stream } => {
                if let Some(s) = state.streams.get_mut(&stream) {
                    s.peer_finished = true;
                    s.wake.notify_all();
                    sweep(&mut state, stream);
                }
            }
            Frame::Reset { stream, reason } => {
                if let Some(s) = state.streams.get_mut(&stream) {
                    s.end(reason);
                    sweep(&mut state, stream);
                }
            }
        }
        Ok(None)
    }

    /// Writes frames until the connection closes or a write fails.
    pub fn run_writer(&self, mut to: impl Write, ping_every: Duration) -> io::Result<()> {
        let ping_every = ping_every.max(Duration::from_millis(25));
        let mut pinged = Instant::now();
        while let Some(frame) = self.next_frame(&mut pinged, ping_every) {
            let bytes = frame.encode();
            self.heartbeat.mark_write_start();
            let wrote = to.write_all(&bytes).and_then(|()| to.flush());
            self.heartbeat.mark_write_end();
            wrote?;
        }
        Ok(())
    }

    fn next_frame(&self, pinged: &mut Instant, ping_every: Duration) -> Option<Frame> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(frame) = self.take_frame(&mut state) {
                return Some(frame);
            }
            let wait = ping_every.saturating_sub(pinged.elapsed());
            if wait.is_zero() {
                *pinged = Instant::now();
                return Some(Frame::Ping(self.heartbeat.next_ping_seq()));
            }
            state = (self.writer.wait_timeout(state, wait))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn take_frame(&self, state: &mut State) -> Option<Frame> {
        if let Some(seq) = state.pong.take() {
            return Some(Frame::Pong(seq));
        }
        if let Some(seq) = state.ping.take() {
            return Some(Frame::Ping(seq));
        }
        if let Some((stream, reason)) = state.refusals.pop_front() {
            return Some(Frame::Reset { stream, reason });
        }
        while let Some(id) = state.signals.pop_front() {
            let Some(s) = state.streams.get_mut(&id) else {
                continue;
            };
            s.signalled = false;
            if let Some(frame) = self.take_signal(id, s) {
                if s.send_opened || s.send_reset.is_some() || self.credit_due(s) {
                    s.signalled = true;
                    state.signals.push_back(id);
                }
                sweep(state, id);
                return Some(frame);
            }
        }
        while let Some(id) = state.ready.pop_front() {
            let Some(s) = state.streams.get_mut(&id) else {
                continue;
            };
            s.ready = false;
            if s.reset.is_some() {
                continue;
            }
            let frame = match s.out.pop_front() {
                Some(data) => {
                    s.out_bytes -= data.len();
                    s.wake.notify_all();
                    Frame::Bytes { stream: id, data }
                }
                None if s.finish == Finish::Wanted => {
                    s.finish = Finish::Sent;
                    Frame::Finish { stream: id }
                }
                None => continue,
            };
            if !s.out.is_empty() || s.finish == Finish::Wanted {
                s.ready = true;
                state.ready.push_back(id);
            }
            sweep(state, id);
            return Some(frame);
        }
        None
    }

    fn take_signal(&self, id: u32, s: &mut Stream) -> Option<Frame> {
        // The other end must hear of a stream before its reset.
        if std::mem::take(&mut s.send_open) {
            return Some(Frame::Open {
                stream: id,
                port: s.port,
            });
        }
        if let Some(reason) = s.send_reset.take() {
            return Some(Frame::Reset { stream: id, reason });
        }
        if s.reset.is_some() {
            return None;
        }
        if std::mem::take(&mut s.send_opened) {
            return Some(Frame::Opened { stream: id });
        }
        if self.credit_due(s) {
            let bytes = std::mem::take(&mut s.owed);
            s.allowance += bytes;
            return Some(Frame::Credit {
                stream: id,
                bytes: bytes as u32,
            });
        }
        None
    }

    /// Credit goes back in large steps. The sender can't be left waiting:
    /// with none left, the whole window is owed once its bytes are taken.
    fn credit_due(&self, s: &Stream) -> bool {
        s.reset.is_none() && !s.peer_finished && s.owed > 0 && s.owed >= self.limits.window / 4
    }

    fn signal(&self, state: &mut State, id: u32) {
        if let Some(s) = state.streams.get_mut(&id)
            && !s.signalled
        {
            s.signalled = true;
            state.signals.push_back(id);
            self.writer.notify_one();
        }
    }

    fn make_ready(&self, state: &mut State, id: u32) {
        if let Some(s) = state.streams.get_mut(&id)
            && !s.ready
        {
            s.ready = true;
            state.ready.push_back(id);
            self.writer.notify_one();
        }
    }

    fn reset(&self, id: u32, reason: Reset) {
        let mut state = self.lock();
        if let Some(s) = state.streams.get_mut(&id)
            && s.reset.is_none()
        {
            s.end(reason);
            s.send_reset = Some(reason);
            self.signal(&mut state, id);
        }
    }

    /// Ends every stream to `port`.
    pub fn reset_port(&self, port: u16) {
        let ids: Vec<u32> = (self.lock().streams.iter())
            .filter(|(_, s)| s.port == port)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.reset(id, Reset::Aborted);
        }
    }

    /// Asks for an answer now, and has [`Self::deadline`] pass if none comes
    /// within `timeout`.
    pub fn probe(&self, timeout: Duration) {
        let seq = self.heartbeat.arm_wake_probe(timeout);
        self.lock().ping = Some(seq);
        self.writer.notify_one();
    }

    /// When the connection counts as lost unless the other end is heard
    /// before. It is past once a write has stalled for `write_timeout`.
    pub fn deadline(&self, timeout: Duration, write_timeout: Duration) -> Instant {
        if self.heartbeat.write_stalled(write_timeout) {
            return Instant::now();
        }
        self.heartbeat.deadline(timeout)
    }

    /// Ends the connection and every stream on it.
    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        for s in state.streams.values_mut() {
            s.end(Reset::Lost);
        }
        self.writer.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    #[cfg(test)]
    pub(crate) fn stream_count(&self) -> usize {
        self.lock().streams.len()
    }
}

/// Forgets the stream once both ends are through with it.
fn sweep(state: &mut State, id: u32) {
    if state.streams.get(&id).is_some_and(Stream::done) {
        state.streams.remove(&id);
    }
}

/// One stream of a [`Mux`]. Dropping it before both directions ended resets
/// it.
pub struct MuxStream {
    mux: Arc<Mux>,
    id: u32,
    wake: Arc<Condvar>,
}

impl MuxStream {
    /// Runs `check` on the stream now and as it changes, until it returns
    /// something, the stream is reset, or `deadline` passes.
    fn wait<T>(
        &self,
        deadline: Option<Instant>,
        mut check: impl FnMut(&Mux, &mut State) -> Option<T>,
    ) -> Result<T, Reset> {
        let mut state = self.mux.lock();
        loop {
            match state.streams.get(&self.id) {
                None => return Err(Reset::Lost),
                Some(s) => {
                    if let Some(reason) = s.reset {
                        return Err(reason);
                    }
                }
            }
            if let Some(found) = check(&self.mux, &mut state) {
                return Ok(found);
            }
            state = match deadline {
                None => self.wake.wait(state).unwrap_or_else(|e| e.into_inner()),
                Some(end) => {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(Reset::TimedOut);
                    }
                    (self.wake.wait_timeout(state, left))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
        }
    }

    /// Waits until the port answered.
    pub fn wait_opened(&self, timeout: Duration) -> Result<(), Reset> {
        let id = self.id;
        self.wait(Some(Instant::now() + timeout), |_, state| {
            state.streams.get(&id)?.opened.then_some(())
        })
    }

    /// Tells the other end that the port answered.
    pub fn accept(&self) {
        let mut state = self.mux.lock();
        if let Some(s) = state.streams.get_mut(&self.id) {
            s.opened = true;
            s.send_opened = true;
            self.mux.signal(&mut state, self.id);
        }
    }

    /// Sends some of `data`, waiting while the other end takes no more.
    /// Returns how much.
    pub fn write(&self, data: &[u8]) -> Result<usize, Reset> {
        if data.is_empty() {
            return Ok(0);
        }
        let id = self.id;
        self.wait(None, |mux, state| {
            let s = state.streams.get_mut(&id)?;
            let room = mux.limits.queue.saturating_sub(s.out_bytes);
            let n = data.len().min(MAX_CHUNK).min(s.credit).min(room);
            if n == 0 {
                return None;
            }
            s.credit -= n;
            s.out_bytes += n;
            s.out.push_back(data[..n].to_vec());
            mux.make_ready(state, id);
            Some(n)
        })
    }

    pub fn write_all(&self, mut data: &[u8]) -> Result<(), Reset> {
        while !data.is_empty() {
            let n = self.write(data)?;
            data = &data[n..];
        }
        Ok(())
    }

    /// Ends this direction once what was written is sent.
    pub fn finish(&self) {
        let mut state = self.mux.lock();
        if let Some(s) = state.streams.get_mut(&self.id)
            && s.finish == Finish::No
        {
            s.finish = Finish::Wanted;
            s.wake.notify_all();
            self.mux.make_ready(&mut state, self.id);
        }
    }

    /// Waits until this direction ended too, or the stream is reset.
    fn wait_finished(&self) -> Result<(), Reset> {
        let id = self.id;
        self.wait(None, |_, state| {
            (state.streams.get(&id)?.finish != Finish::No).then_some(())
        })
    }

    /// The next bytes; `None` once the other end finished. They count as
    /// taken only when passed to [`Self::took`].
    pub fn read(&self) -> Result<Option<Vec<u8>>, Reset> {
        let id = self.id;
        self.wait(None, |_, state| {
            let s = state.streams.get_mut(&id)?;
            match s.inbound.pop_front() {
                Some(data) => Some(Some(data)),
                None => s.peer_finished.then_some(None),
            }
        })
    }

    /// Lets the other end send `bytes` more.
    pub fn took(&self, bytes: usize) {
        let mut state = self.mux.lock();
        if let Some(s) = state.streams.get_mut(&self.id) {
            s.owed += bytes;
            if self.mux.credit_due(s) {
                self.mux.signal(&mut state, self.id);
            }
        }
    }

    pub fn reset(&self, reason: Reset) {
        self.mux.reset(self.id, reason);
    }

    fn reset_reason(&self) -> Option<Reset> {
        match self.mux.lock().streams.get(&self.id) {
            Some(s) => s.reset,
            None => Some(Reset::Lost),
        }
    }
}

impl Drop for MuxStream {
    fn drop(&mut self) {
        let mut state = self.mux.lock();
        let closed = state.closed;
        let Some(s) = state.streams.get_mut(&self.id) else {
            return;
        };
        s.held = false;
        // What was written still goes out if the other end is done too.
        let through = s.finish != Finish::No && s.peer_finished && s.inbound.is_empty();
        if s.reset.is_none() && !through {
            s.end(Reset::Aborted);
            s.send_reset = Some(Reset::Aborted);
            self.mux.signal(&mut state, self.id);
        } else if closed {
            s.send_reset = None;
        }
        sweep(&mut state, self.id);
    }
}

/// Copies between `socket` and `stream` until both directions ended or
/// either breaks off, which breaks off the other. Blocks.
pub fn pump(socket: TcpStream, stream: MuxStream) {
    let _ = socket.set_nodelay(true);
    let _ = socket.set_read_timeout(None);
    let _ = socket.set_write_timeout(Some(WRITE_SLICE));
    let Ok(reader) = socket.try_clone() else {
        return break_off(&socket);
    };
    let stream = Arc::new(stream);
    let outgoing = stream.clone();
    let up = thread::Builder::new()
        .name("chasm-tunnel-up".into())
        .stack_size(STREAM_STACK)
        .spawn(move || send_from(reader, &outgoing));
    let Ok(up) = up else {
        stream.reset(Reset::Unreachable);
        return break_off(&socket);
    };
    if (receive_into(&socket, &stream).and_then(|()| stream.wait_finished())).is_err() {
        stream.reset(Reset::Aborted);
        // Also ends the other thread's read.
        break_off(&socket);
    }
    let _ = up.join();
}

/// Stack of the threads that copy one stream.
pub const STREAM_STACK: usize = 128 << 10;

fn send_from(mut socket: TcpStream, stream: &MuxStream) {
    let mut buf = vec![0u8; MAX_CHUNK];
    loop {
        match socket.read(&mut buf) {
            Ok(0) => return stream.finish(),
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return stream.reset(Reset::Aborted),
        }
    }
}

fn receive_into(mut socket: &TcpStream, stream: &MuxStream) -> Result<(), Reset> {
    while let Some(data) = stream.read()? {
        let mut left = &data[..];
        while !left.is_empty() {
            match socket.write(left) {
                Ok(0) => return Err(Reset::Aborted),
                Ok(n) => left = &left[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if let Some(reason) = stream.reset_reason() {
                        return Err(reason);
                    }
                }
                Err(_) => return Err(Reset::Aborted),
            }
        }
        stream.took(data.len());
    }
    // Fails if the socket broke off, which its reader notices.
    let _ = socket.shutdown(Shutdown::Write);
    Ok(())
}

/// Ends `socket` so its peer sees a broken connection, where the platform
/// allows it, rather than the orderly end of a response cut short.
pub fn break_off(socket: &TcpStream) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd as _;
        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: the descriptor is open for as long as `socket` is
        // borrowed, and the option's value is a `linger` of the size given.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                std::ptr::from_ref(&linger).cast(),
                size_of::<libc::linger>() as libc::socklen_t,
            );
        }
        // Wakes a thread reading it; closing it then sends the reset.
        let _ = socket.shutdown(Shutdown::Read);
    }
    #[cfg(not(unix))]
    let _ = socket.shutdown(Shutdown::Both);
}

#[cfg(test)]
#[path = "mux_tests.rs"]
mod tests;
