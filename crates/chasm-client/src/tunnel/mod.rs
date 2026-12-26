//! Ports of a server, opened on this machine.
//!
//! [`PortForwarder`] owns what one server's ports need: a `chasm bridge
//! --tunnel` process over SSH, started when a port is first asked for and
//! kept apart from the daemon's stream, and a loopback listener for each
//! forwarded port. [`mux`] carries the connections over that process.
//! [`serve`] is the server's end.

mod forwarder;
mod listener;
pub mod mux;

pub use forwarder::{ForwardError, Forwarded, PortForwarder, Servers};

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use mux::{Incoming, Mux, Reset, STREAM_STACK};

/// How long the server tries each loopback address of a port.
const DIAL_TIMEOUT: Duration = Duration::from_secs(2);

/// Both loopback addresses of `port`, as `localhost` may mean either.
fn loopback(port: u16) -> [SocketAddr; 2] {
    [
        (Ipv4Addr::LOCALHOST, port).into(),
        (Ipv6Addr::LOCALHOST, port).into(),
    ]
}

fn dial(port: u16) -> Result<TcpStream, Reset> {
    let mut found = Reset::Refused;
    for addr in loopback(port) {
        match TcpStream::connect_timeout(&addr, DIAL_TIMEOUT) {
            Ok(socket) => return Ok(socket),
            // An address the machine doesn't have says nothing of the port.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::AddrNotAvailable
                        | io::ErrorKind::NetworkUnreachable
                        | io::ErrorKind::HostUnreachable
                        | io::ErrorKind::Unsupported
                ) => {}
            Err(_) => found = Reset::Unreachable,
        }
    }
    Err(found)
}

/// Connects the stream a client asked for to its port on this machine's
/// loopback, on a thread of its own.
pub fn serve(incoming: Incoming) {
    let Incoming { port, stream } = incoming;
    // Without a thread, dropping the stream resets it.
    let _ = thread::Builder::new()
        .name("chasm-tunnel-down".into())
        .stack_size(STREAM_STACK)
        .spawn(move || match dial(port) {
            Ok(socket) => {
                stream.accept();
                mux::pump(socket, stream);
            }
            Err(reason) => stream.reset(reason),
        });
}

/// Feeds `mux` the frames that arrive on `from` until it closes, the
/// connection ends, or the time `deadline` gives passes.
#[cfg(unix)]
pub fn read_frames(
    from: &impl std::os::fd::AsRawFd,
    mux: &Arc<Mux>,
    deadline: impl Fn() -> Instant,
) -> io::Result<()> {
    let going = std::sync::atomic::AtomicBool::new(false);
    let until = || match mux.is_closed() {
        true => Some(Instant::now()),
        false => Some(deadline()),
    };
    while let Some(payload) = crate::bridge::polled::read_payload(
        from.as_raw_fd(),
        mux::MAX_TUNNEL_PAYLOAD,
        until,
        || mux.heard(),
        &going,
    )? {
        if let Some(incoming) = mux.receive(&payload)? {
            serve(incoming);
        }
    }
    Ok(())
}

/// Feeds `mux` the frames that arrive on `from` until the connection ends.
#[cfg(not(unix))]
pub fn read_frames<R>(from: &R, mux: &Arc<Mux>, _deadline: impl Fn() -> Instant) -> io::Result<()>
where
    for<'a> &'a R: io::Read,
{
    let mut from = from;
    while let Some(payload) =
        crate::bridge::read_bounded_payload(&mut from, mux::MAX_TUNNEL_PAYLOAD)?
    {
        if let Some(incoming) = mux.receive(&payload)? {
            serve(incoming);
        }
    }
    Ok(())
}
