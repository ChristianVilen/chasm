//! `chasm ctl`'s connection to chasmd: [`chasm_protocol::ctl`] requests,
//! re-exported here, sent one at a time on a [`ClientKind::Ctl`]
//! connection, each waiting for its answer.

use chasm_core::ipc::IpcStream;
use std::io::{self, BufReader};
use std::net::Shutdown;
use std::time::Duration;

use chasm_core::channel::ChannelPaths;
use chasm_core::daemon::SOCKET;
pub use chasm_protocol::ctl::*;
use chasm_protocol::{ClientKind, ClientMsg, FetchId, PROTOCOL, Refusal, ServerMsg, wire};

const TIMEOUT: Duration = Duration::from_secs(10);

/// chasmd refused a ctl connection's `Hello`.
#[derive(Debug)]
pub struct Refused(pub Refusal);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Refusal::Protocol {
                min, max, build_id, ..
            } => write!(
                f,
                "chasmd (build {build_id}) speaks protocol {min}..={max}, this chasm speaks \
                 {PROTOCOL}; `chasm ctl stop` replaces an older chasmd"
            ),
            reason => write!(f, "chasmd refused: {reason:?}"),
        }
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// The refusal `e` carries, if it is one.
    pub fn of(e: &io::Error) -> Option<&Refusal> {
        e.get_ref()?.downcast_ref::<Self>().map(|r| &r.0)
    }
}

/// Sends one request to the channel's chasmd. Fails with `NotFound` or
/// `ConnectionRefused` if none is running, with `UnexpectedEof`,
/// `BrokenPipe`, `ConnectionReset` or `NotConnected` if chasmd drops the
/// connection, and
/// with a [`Refused`] error if chasmd refuses the connection.
pub fn request(paths: &ChannelPaths, request: &Request) -> io::Result<Response> {
    Session::connect(paths)?.request(request)
}

/// A connection to the channel's chasmd for requests sent one after
/// another, such as the pages of a listing. Its errors are [`request`]'s.
pub struct Session {
    writer: IpcStream,
    reader: BufReader<IpcStream>,
    last: FetchId,
    frame: Vec<u8>,
}

// A notification or a partial frame must not restart the wait.
struct Wait<'a>(&'a mut BufReader<IpcStream>, std::time::Instant);
impl io::Read for Wait<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.0.buffer().is_empty()
            && let Err(e) = self.0.get_ref().set_read_timeout(Some(left))
            && e.kind() != io::ErrorKind::InvalidInput
        {
            return Err(e);
        }
        self.0.read(buf)
    }
}

impl Session {
    /// Connects and says `Hello`; the first request follows it without
    /// waiting for the welcome.
    pub fn connect(paths: &ChannelPaths) -> io::Result<Self> {
        Self::connect_with_timeout(paths, TIMEOUT)
    }

    /// Set per-operation socket timeouts before sending Hello.
    pub fn connect_with_timeout(paths: &ChannelPaths, timeout: Duration) -> io::Result<Self> {
        let path = paths
            .connection_paths()?
            .socket_path(SOCKET)
            .map_err(io::Error::other)?;
        let stream = IpcStream::connect(path)?;
        // macOS refuses socket options once the peer has closed the connection.
        let closed = |e: io::Error| match e.kind() {
            io::ErrorKind::InvalidInput => io::Error::new(io::ErrorKind::ConnectionReset, e),
            _ => e,
        };
        stream.set_read_timeout(Some(timeout)).map_err(closed)?;
        stream.set_write_timeout(Some(timeout)).map_err(closed)?;
        let mut session = Session {
            writer: stream.try_clone()?,
            reader: BufReader::new(stream),
            last: FetchId(0),
            frame: Vec::new(),
        };
        session.send(&ClientMsg::Hello {
            protocol_min: PROTOCOL,
            protocol_max: PROTOCOL,
            channel: paths.channel.to_string(),
            client: ClientKind::Ctl,
            build_id: chasm_build::BUILD_ID.to_owned(),
            build_seq: chasm_build::BUILD_SEQ,
        })?;
        Ok(session)
    }

    /// Sends `request` and waits for its response. After an error the
    /// connection may be partway through a frame: it is shut down, and
    /// later requests fail.
    pub fn request(&mut self, request: &Request) -> io::Result<Response> {
        let longer = match request {
            // chasmd waits up to 30 s for a browser call's page, and for one
            // that waits itself, that much longer.
            Request::Browser(call) => {
                let waits = call.command.wait_limit().unwrap_or_default();
                Some(Duration::from_secs(45) + waits)
            }
            // chasmd waits up to 45 s for the other machine.
            Request::Machines(_) => Some(Duration::from_secs(60)),
            Request::RunScript(_) => Some(Duration::from_secs(45)),
            // An action may wait two minutes for what it leads to, and for
            // the device before that.
            Request::Device(_) => Some(Duration::from_secs(300)),
            _ => None,
        };
        if longer.is_some() {
            self.reader.get_ref().set_read_timeout(longer)?;
        }
        let result = self.exchange(request);
        if longer.is_some() && result.is_ok() {
            self.reader.get_ref().set_read_timeout(Some(TIMEOUT))?;
        }
        if result.is_err() {
            let _ = self.writer.shutdown(Shutdown::Both);
        }
        result
    }

    /// One long fetch on this connection. A disconnect ends the request.
    pub fn secret(
        mut self,
        session: chasm_model::SessionId,
        label: chasm_protocol::secret::Label,
    ) -> io::Result<chasm_protocol::secret::Reply> {
        use chasm_protocol::{
            FetchReq,
            secret::{Request, WAIT_SECS},
        };
        let req = FetchId(1);
        self.send(&ClientMsg::Fetch {
            req,
            what: FetchReq::Secret {
                session,
                request: Request::Start(label),
            },
        })?;
        self.wait_secret(req, Duration::from_secs(WAIT_SECS))
    }
    fn wait_secret(
        &mut self,
        req: FetchId,
        budget: Duration,
    ) -> io::Result<chasm_protocol::secret::Reply> {
        use chasm_protocol::{FetchBody, secret::Reply};
        let mut reader = Wait(&mut self.reader, std::time::Instant::now() + budget);
        loop {
            let frame = match wire::read::<ServerMsg>(&mut reader).map_err(wire::io_error) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return Ok(Reply::Timeout);
                }
                other => other?,
            };
            match frame {
                Some(ServerMsg::FetchResult {
                    req: r,
                    body: Ok(FetchBody::Secret(reply)),
                }) if r == req => return Ok(reply),
                None => return Ok(Reply::Cancelled),
                Some(ServerMsg::Refused { .. } | ServerMsg::FetchResult { .. }) => {
                    return Ok(Reply::Failed);
                }
                Some(_) => continue,
            }
        }
    }

    /// One ctl request with a single deadline across all incoming frames.
    pub fn request_with_timeout(
        mut self,
        request: &Request,
        budget: Duration,
    ) -> io::Result<Response> {
        self.exchange_inner(request, Some(std::time::Instant::now() + budget))
    }

    /// Take one snapshot without reconnecting or starting chasmd.
    pub fn snapshot(
        mut self,
        topic: chasm_protocol::Topic,
        budget: Duration,
    ) -> io::Result<chasm_protocol::TopicSnapshot> {
        let sub = chasm_protocol::SubId(1);
        self.send(&ClientMsg::Subscribe { sub, topic })?;
        let mut reader = Wait(&mut self.reader, std::time::Instant::now() + budget);
        loop {
            match wire::read::<ServerMsg>(&mut reader).map_err(wire::io_error)? {
                Some(ServerMsg::Snapshot { sub: id, body, .. }) if id == sub => return Ok(body),
                Some(ServerMsg::Refused { reason }) => {
                    return Err(io::Error::other(Refused(reason)));
                }
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
                _ => {}
            }
        }
    }

    /// One fetch with a single deadline across all incoming frames.
    pub fn fetch_with_timeout(
        mut self,
        what: chasm_protocol::FetchReq,
        budget: Duration,
    ) -> io::Result<Result<chasm_protocol::FetchBody, chasm_protocol::FetchError>> {
        let req = FetchId(1);
        self.send(&ClientMsg::Fetch { req, what })?;
        let mut reader = Wait(&mut self.reader, std::time::Instant::now() + budget);
        loop {
            match wire::read::<ServerMsg>(&mut reader).map_err(wire::io_error)? {
                Some(ServerMsg::FetchResult { req: r, body }) if r == req => return Ok(body),
                Some(ServerMsg::Refused { reason }) => {
                    return Err(io::Error::other(Refused(reason)));
                }
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
                _ => {}
            }
        }
    }

    fn exchange(&mut self, request: &Request) -> io::Result<Response> {
        self.exchange_inner(request, None)
    }

    fn exchange_inner(
        &mut self,
        request: &Request,
        deadline: Option<std::time::Instant>,
    ) -> io::Result<Response> {
        self.last = FetchId(self.last.0 + 1);
        let req = self.last;
        self.send(&ClientMsg::Ctl {
            req,
            request: Box::new(request.clone()),
        })?;
        loop {
            let Some(msg) = (match deadline {
                Some(end) => wire::read::<ServerMsg>(&mut Wait(&mut self.reader, end)),
                None => wire::read::<ServerMsg>(&mut self.reader),
            })
            .map_err(wire::io_error)?
            else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "chasmd closed the connection",
                ));
            };
            match msg {
                ServerMsg::CtlResult { req: r, response } if r == req => return Ok(*response),
                ServerMsg::Refused { reason } => return Err(io::Error::other(Refused(reason))),
                _ => {}
            }
        }
    }

    fn send(&mut self, msg: &ClientMsg) -> io::Result<()> {
        wire::write_with(&mut self.writer, &mut self.frame, msg).map_err(wire::io_error)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn unrelated_messages_do_not_extend_the_secret_wait() {
        let (client, mut peer) = IpcStream::pair().unwrap();
        let mut session = Session {
            writer: client.try_clone().unwrap(),
            reader: BufReader::new(client),
            last: FetchId(1),
            frame: vec![],
        };
        let producer = std::thread::spawn(move || {
            for _ in 0..10 {
                wire::write(&mut peer, &ServerMsg::DaemonReady {}).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let result = session.wait_secret(FetchId(1), Duration::from_millis(80));
        producer.join().unwrap();
        assert!(
            matches!(result, Ok(chasm_protocol::secret::Reply::Timeout)),
            "{result:?}"
        );
    }
}
