//! The connection to a device's shim, on threads of its own: neither a shim
//! that is slow to read nor one that is gone holds up the window.

use std::collections::VecDeque;
use std::io::BufReader;
use std::net::Shutdown;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use chasm_core::channel::ChannelPaths;
use chasm_core::ipc::IpcStream;
use chasm_device_protocol::journal::{Cursor, EndReason, Entry, Kinds};
use chasm_device_protocol::{
    Actor, Button, DeviceState, Event, Features, FrameService, Hello, InputEvent, PROTOCOL, Point,
    Press, Refusal, Request, RequestId, Role, TouchPhase, TypedText, Welcome, read_msg, run,
    write_gated,
};

/// How often to look for a shim that isn't there: soon at first, since a
/// restarted one is back within a moment, then rarely.
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_LAST: Duration = Duration::from_secs(2);
/// How long a shim may take to answer the first message.
const HELLO: Duration = Duration::from_secs(10);
/// How many requests may wait for a shim that doesn't read them. Input past
/// it is dropped with the connection, not done late.
const MAX_WAITING: usize = 4096;

/// The run of a device to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub device_id: String,
    pub run_id: String,
}

/// An agent's finger on the device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AgentTouch {
    pub finger: u8,
    pub phase: TouchPhase,
    pub at: Point,
}

#[derive(Debug)]
pub(super) enum News {
    /// Connected, to this shim or the one after it.
    Up(Box<Welcome>),
    State(Box<DeviceState>),
    Frames(Option<FrameService>),
    AgentTouches(Vec<AgentTouch>),
    /// Buttons of the device went down, whoever pressed them.
    Pressed(Vec<Button>),
    Screenshot {
        req: u64,
        file: String,
    },
    /// What the user copied on the device.
    Copied {
        req: u64,
        text: TypedText,
    },
    /// A request was refused; the connection goes on.
    Refused {
        req: Option<u64>,
        reason: Refusal,
        detail: String,
    },
    /// The shim is gone. It is looked for again.
    Down,
    /// The run is over.
    Ended(EndReason),
    /// The shim won't have this app, which trying again doesn't change.
    Unfit(String),
}

pub(super) struct Link {
    shared: Arc<Shared>,
}

struct Shared {
    out: Mutex<Out>,
    changed: Condvar,
}

#[derive(Default)]
struct Out {
    waiting: VecDeque<Request>,
    visible: bool,
    /// The connection now, for closing it. Requests are taken only while
    /// there is one, so that none reaches a shim it wasn't meant for.
    stream: Option<IpcStream>,
    /// Counts connections, so that a writer stops with its own.
    connection: u64,
    closed: bool,
}

impl Link {
    /// Connects to the shim that serves `target`, now or once there is one,
    /// until dropped.
    pub fn open(
        paths: &ChannelPaths,
        target: &Target,
        visible: bool,
    ) -> Result<(Self, Receiver<News>), String> {
        let socket = run::socket_path(paths, &target.device_id, &target.run_id)
            .map_err(|e| e.to_string())?;
        let hello = Hello {
            protocol: PROTOCOL,
            channel: paths.channel.as_str().to_owned(),
            role: Role::Viewer,
            epoch: 0,
            device_id: target.device_id.clone(),
            run_id: target.run_id.clone(),
            features: Features::ALL,
        };
        let shared = Arc::new(Shared {
            out: Mutex::new(Out {
                visible,
                ..Out::default()
            }),
            changed: Condvar::new(),
        });
        let (news, heard) = async_channel::unbounded();
        let reader = Reader {
            shared: shared.clone(),
            socket,
            hello,
            news,
        };
        thread::Builder::new()
            .name("device-link".into())
            .spawn(move || reader.run())
            .map_err(|e| e.to_string())?;
        Ok((Self { shared }, heard))
    }

    /// Sends `request` if connected. Whether it was.
    pub fn send(&self, request: Request) -> bool {
        let mut out = self.shared.lock();
        if out.stream.is_none() {
            return false;
        }
        if out.waiting.len() >= MAX_WAITING {
            out.hang_up();
        } else if !merge(&mut out.waiting, &request) {
            out.waiting.push_back(request);
        }
        drop(out);
        self.shared.changed.notify_all();
        true
    }

    /// Whether the device can be seen now. While no viewer shows it, the
    /// shim makes no picture.
    pub fn show(&self, visible: bool) {
        let changed = std::mem::replace(&mut self.shared.lock().visible, visible) != visible;
        if changed {
            self.send(Request::Show { visible });
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let mut out = self.shared.lock();
        out.closed = true;
        out.hang_up();
        drop(out);
        self.shared.changed.notify_all();
    }
}

/// Puts a finger's move in the place of the one before it that hasn't been
/// sent. Only the last request may be: order is kept.
fn merge(waiting: &mut VecDeque<Request>, request: &Request) -> bool {
    let moved = |request: &Request| match request {
        Request::Input {
            event:
                InputEvent::Touch {
                    finger,
                    phase: TouchPhase::Move,
                    ..
                },
            ..
        } => Some(*finger),
        _ => None,
    };
    let Some(finger) = moved(request) else {
        return false;
    };
    match waiting.back_mut() {
        Some(last) if moved(last) == Some(finger) => {
            *last = request.clone();
            true
        }
        _ => false,
    }
}

impl Out {
    fn hang_up(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        self.waiting.clear();
        self.connection += 1;
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Out> {
        self.out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes what is sent until `connection` ends.
    fn write(&self, connection: u64, mut stream: IpcStream, features: Features) {
        loop {
            let mut out = self.lock();
            let request = loop {
                if out.connection != connection {
                    return;
                }
                match out.waiting.pop_front() {
                    Some(request) => break request,
                    None => {
                        out = self
                            .changed
                            .wait(out)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
            };
            drop(out);
            if let Err(e) = write_gated(&mut stream, features, &request)
                && e.is_fatal()
            {
                // The reader finds the end of it and connects again.
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
        }
    }
}

struct Reader {
    shared: Arc<Shared>,
    socket: PathBuf,
    hello: Hello,
    news: Sender<News>,
}

/// Why a connection ended.
enum End {
    /// Nothing listens, or it went away.
    Lost,
    /// For good.
    Over,
}

impl Reader {
    fn run(self) {
        let mut retry = RETRY_FIRST;
        loop {
            let mut up = false;
            let end = self.connection(&mut up);
            self.shared.lock().hang_up();
            self.shared.changed.notify_all();
            if matches!(end, End::Over) {
                return;
            }
            if up {
                retry = RETRY_FIRST;
                if !self.tell(News::Down) {
                    return;
                }
            }
            let out = self.shared.lock();
            let (out, _) = self
                .shared
                .changed
                .wait_timeout_while(out, retry, |out| !out.closed)
                .unwrap_or_else(PoisonError::into_inner);
            if out.closed {
                return;
            }
            retry = (retry * 2).min(RETRY_LAST);
        }
    }

    /// Whether anyone still listens.
    fn tell(&self, news: News) -> bool {
        self.news.try_send(news).is_ok()
    }

    fn connection(&self, up: &mut bool) -> End {
        let Ok(mut stream) = IpcStream::connect(&self.socket) else {
            return End::Lost;
        };
        let _ = stream.set_read_timeout(Some(HELLO));
        let hello = Request::Hello(self.hello.clone());
        if write_gated(&mut stream, Features::EMPTY, &hello).is_err() {
            return End::Lost;
        }
        let (Ok(read_half), Ok(write_half)) = (stream.try_clone(), stream.try_clone()) else {
            return End::Lost;
        };
        let mut reader = BufReader::new(read_half);
        let welcome = match read_msg::<Event>(&mut reader) {
            Ok(Some(Event::Welcome(welcome))) => welcome,
            Ok(Some(Event::Refused { reason, detail, .. })) => {
                let why = match reason {
                    Refusal::UnsupportedProtocol => {
                        "The device was started by another version of Chasm.".to_owned()
                    }
                    _ if detail.is_empty() => format!("The device refused: {reason:?}"),
                    _ => format!("The device refused: {detail}"),
                };
                self.tell(News::Unfit(why));
                return End::Over;
            }
            _ => return End::Lost,
        };
        let _ = stream.set_read_timeout(None);
        let features = welcome.features;
        // Sent by the writer, which starts with nothing else waiting.
        let tail = Request::Tail {
            from: Cursor::Seq(welcome.next_seq),
            kinds: Kinds::INPUT,
        };
        let mut out = self.shared.lock();
        if out.closed {
            return End::Over;
        }
        let visible = out.visible;
        out.waiting.push_back(Request::Show { visible });
        out.waiting.push_back(tail);
        out.stream = Some(stream);
        out.connection += 1;
        let connection = out.connection;
        drop(out);
        let shared = self.shared.clone();
        let writer = thread::Builder::new()
            .name("device-input".into())
            .spawn(move || shared.write(connection, write_half, features));
        if writer.is_err() {
            return End::Lost;
        }
        *up = true;
        if !self.tell(News::Up(welcome)) {
            return End::Over;
        }
        loop {
            match read_msg::<Event>(&mut reader) {
                Ok(Some(event)) => match self.hear(event) {
                    Some(end) => return end,
                    None => continue,
                },
                // An event of a later shim's that this build doesn't know.
                Err(e) if !e.is_fatal() => continue,
                Ok(None) | Err(_) => return End::Lost,
            }
        }
    }

    fn hear(&self, event: Event) -> Option<End> {
        let news = match event {
            Event::State(state) => News::State(state),
            Event::Frames { service } => News::Frames(service),
            Event::Screenshot { req, file } => News::Screenshot { req, file },
            Event::Copied { req, text } => News::Copied { req, text },
            Event::Tailed(chunk) => {
                let records = chunk.records().unwrap_or_default();
                let pressed: Vec<_> = records.iter().filter_map(pressed).collect();
                if !pressed.is_empty() && !self.tell(News::Pressed(pressed)) {
                    return Some(End::Over);
                }
                let touches = agent_touches(records);
                if touches.is_empty() {
                    return None;
                }
                News::AgentTouches(touches)
            }
            Event::Refused {
                reason,
                request,
                detail,
            } => News::Refused {
                req: match request {
                    Some(RequestId::Req(req)) => Some(req),
                    _ => None,
                },
                reason,
                detail,
            },
            Event::Ended { reason } => {
                self.tell(News::Ended(reason));
                return Some(End::Over);
            }
            Event::Welcome(_) | Event::ActDone { .. } | Event::Tree { .. } => {
                return None;
            }
        };
        (!self.tell(news)).then_some(End::Over)
    }
}

/// The button that `record` says went down.
fn pressed(record: &chasm_device_protocol::journal::Record) -> Option<Button> {
    match record.entry {
        Entry::Input {
            event:
                InputEvent::Button {
                    button,
                    phase: Press::Down,
                },
            error: None,
            ..
        } => Some(button),
        _ => None,
    }
}

fn agent_touches(records: Vec<chasm_device_protocol::journal::Record>) -> Vec<AgentTouch> {
    records
        .into_iter()
        .filter_map(|record| match record.entry {
            Entry::Input {
                actor: Actor::Agent { .. },
                event:
                    InputEvent::Touch {
                        finger, phase, at, ..
                    },
                error: None,
                ..
            } => Some(AgentTouch { finger, phase, at }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(finger: u8, phase: TouchPhase, x: f32) -> Request {
        Request::Input {
            actor: Actor::User,
            event: InputEvent::Touch {
                finger,
                phase,
                at: Point::new(x, 0.),
                edge: None,
            },
        }
    }

    #[test]
    fn only_the_last_unsent_move_of_a_finger_is_replaced() {
        use TouchPhase::*;
        let mut waiting = VecDeque::new();
        for request in [
            touch(0, Down, 1.),
            touch(0, Move, 2.),
            touch(0, Move, 3.),
            touch(1, Move, 4.),
            touch(0, Move, 5.),
            touch(0, Up, 6.),
            touch(0, Down, 7.),
            touch(0, Move, 8.),
        ] {
            if !merge(&mut waiting, &request) {
                waiting.push_back(request);
            }
        }
        assert_eq!(
            Vec::from(waiting),
            [
                touch(0, Down, 1.),
                touch(0, Move, 3.),
                touch(1, Move, 4.),
                touch(0, Move, 5.),
                touch(0, Up, 6.),
                touch(0, Down, 7.),
                touch(0, Move, 8.),
            ]
        );
    }
}
