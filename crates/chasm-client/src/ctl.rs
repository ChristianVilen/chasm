//! `chasm ctl`'s connection to chasmd: [`chasm_protocol::ctl`] requests,
//! re-exported here, sent one at a time on a [`ClientKind::Ctl`]
//! connection, each waiting for its answer.

use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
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
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    last: FetchId,
    frame: Vec<u8>,
}

impl Session {
    /// Connects and says `Hello`; the first request follows it without
    /// waiting for the welcome.
    pub fn connect(paths: &ChannelPaths) -> io::Result<Self> {
        let path = paths.socket_path(SOCKET).map_err(io::Error::other)?;
        let stream = UnixStream::connect(path)?;
        // macOS refuses socket options once the peer has closed the connection.
        let closed = |e: io::Error| match e.kind() {
            io::ErrorKind::InvalidInput => io::Error::new(io::ErrorKind::ConnectionReset, e),
            _ => e,
        };
        stream.set_read_timeout(Some(TIMEOUT)).map_err(closed)?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(closed)?;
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
        let result = self.exchange(request);
        if result.is_err() {
            let _ = self.writer.shutdown(Shutdown::Both);
        }
        result
    }

    fn exchange(&mut self, request: &Request) -> io::Result<Response> {
        self.last = FetchId(self.last.0 + 1);
        let req = self.last;
        self.send(&ClientMsg::Ctl {
            req,
            request: Box::new(request.clone()),
        })?;
        loop {
            let Some(msg) = wire::read::<ServerMsg>(&mut self.reader).map_err(wire::io_error)?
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
