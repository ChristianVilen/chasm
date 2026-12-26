//! The loopback port on this machine that stands for a server's.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use super::loopback;

/// How far a stand-in is from the port it stands for, or a multiple of it:
/// 8101 becomes 18101. A project whose port is taken goes on to the next
/// ones, so those must stay free.
const FAR: u16 = 10_000;
/// How many ports the system picks to try when none of those is free.
const PICKS: u16 = 20;
/// Added to a port only an administrator may bind, so 80 becomes 8080.
const UNPRIVILEGED: u16 = 8000;
/// How long to look for a program answering on a port of this machine.
const PROBE: Duration = Duration::from_millis(250);

/// A port bound on this machine's loopback addresses: both, or IPv4's alone
/// on a machine without IPv6.
pub(super) struct Bound {
    pub port: u16,
    listeners: Vec<TcpListener>,
}

/// Binds `wanted`, or if it is taken here, one far from it that `theirs`
/// doesn't tell to be a server's own: a page would mean the server's by
/// that number.
pub(super) fn bind_for(wanted: u16, theirs: impl Fn(u16) -> bool) -> io::Result<Bound> {
    let base = match wanted {
        0..1024 => wanted + UNPRIVILEGED,
        _ => wanted,
    };
    let above = (1..).map_while(|n| base.checked_add(FAR.checked_mul(n)?));
    let below = (1..).map_while(|n| base.checked_sub(FAR.checked_mul(n)?));
    let far = above
        .chain(below.take_while(|p| *p >= FAR))
        .filter(|p| !theirs(*p));
    for port in std::iter::once(wanted).chain(far) {
        match bind(port) {
            Ok(bound) => return Ok(bound),
            Err(e) if unavailable(&e) => {}
            Err(e) => return Err(e),
        }
    }
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);
    for _ in 0..PICKS {
        // The system picks one for IPv4; IPv6 may have it taken.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        if theirs(port) {
            continue;
        }
        match bind(port) {
            Ok(bound) => return Ok(bound),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Whether `port` is free here to stand for a server's of the same number.
pub(super) fn free_here(port: u16) -> bool {
    bind(port).is_ok()
}

fn unavailable(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
    )
}

fn bind(port: u16) -> io::Result<Bound> {
    // macOS lets a loopback address be bound over a program that listens on
    // every address, and would then send that program's visitors here.
    if (loopback(port).iter()).any(|addr| TcpStream::connect_timeout(addr, PROBE).is_ok()) {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    let mut listeners = vec![TcpListener::bind((Ipv4Addr::LOCALHOST, port))?];
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => listeners.push(v6),
        Err(e) if unavailable(&e) => return Err(e),
        // This machine has no IPv6.
        Err(_) => {}
    }
    Ok(Bound { port, listeners })
}

/// Threads accepting on a [`Bound`] port. Dropping it frees the port.
pub(super) struct Accepting {
    stop: Arc<AtomicBool>,
    threads: Vec<(SocketAddr, thread::JoinHandle<()>)>,
}

impl Accepting {
    pub fn start(
        bound: Bound,
        on_connection: impl Fn(TcpStream) + Clone + Send + 'static,
    ) -> io::Result<Self> {
        let mut this = Self {
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        };
        for listener in bound.listeners {
            let addr = listener.local_addr()?;
            let (stop, on_connection) = (this.stop.clone(), on_connection.clone());
            let thread = thread::Builder::new()
                .name("chasm-forward".into())
                .spawn(move || accept(&listener, &stop, on_connection))?;
            this.threads.push((addr, thread));
        }
        Ok(this)
    }
}

fn accept(listener: &TcpListener, stop: &AtomicBool, on_connection: impl Fn(TcpStream)) {
    loop {
        let accepted = listener.accept();
        if stop.load(Ordering::Acquire) {
            return;
        }
        match accepted {
            Ok((socket, _)) => on_connection(socket),
            // Out of descriptors, say: others may be freed soon.
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

impl Drop for Accepting {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for (addr, thread) in self.threads.drain(..) {
            // A connection ends the wait for one.
            if TcpStream::connect_timeout(&addr, PROBE).is_ok() || thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::sync::mpsc;

    use super::*;

    /// A port free on both addresses, with the next few free too.
    fn free() -> u16 {
        loop {
            let any = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = any.local_addr().unwrap().port();
            drop(any);
            if port < 65_000 && (0..4).all(|n| bind(port + n).is_ok()) {
                return port;
            }
        }
    }

    #[test]
    fn a_free_port_keeps_its_number_on_both_addresses() {
        let port = free();
        let bound = bind_for(port, |_| false).unwrap();
        assert_eq!(bound.port, port);
        for l in &bound.listeners {
            let addr = l.local_addr().unwrap();
            assert!(addr.ip().is_loopback());
            assert_eq!(addr.port(), port);
        }
    }

    #[test]
    fn a_port_taken_on_any_address_gives_another() {
        for taken in ["127.0.0.1", "::1", "0.0.0.0", "::"] {
            let port = free();
            let ip: std::net::IpAddr = taken.parse().unwrap();
            let Ok(_theirs) = TcpListener::bind((ip, port)) else {
                assert!(ip.is_ipv6(), "{taken}");
                continue;
            };
            assert_ne!(bind_for(port, |_| false).unwrap().port, port, "{taken}");
        }
    }

    #[test]
    fn a_stand_in_isn_t_a_port_of_the_server_s() {
        let port = free();
        let ours = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let first = bind_for(port, |_| false).unwrap().port;
        // A project here or there goes on to the next ones.
        assert!(first.abs_diff(port) >= FAR, "{first} stands for {port}");
        let theirs = |p| p == first;
        let got = bind_for(port, theirs).unwrap().port;
        assert!(!theirs(got), "{got} stands for {port}");
        drop(ours);
        // The wanted one is, of course, and keeps its number.
        assert_eq!(bind_for(port, theirs).unwrap().port, port);
    }

    #[test]
    fn a_port_of_the_administrator_moves_up() {
        // Allowed to an administrator, whom the port then stays the same for.
        let port = bind_for(81, |_| false).unwrap().port;
        assert!(port == 81 || port >= 18081, "{port}");
    }

    #[test]
    fn stopping_frees_the_port() {
        let bound = bind_for(free(), |_| false).unwrap();
        let port = bound.port;
        let (tx, rx) = mpsc::channel();
        let accepting = Accepting::start(bound, move |s| tx.send(s).unwrap()).unwrap();
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        drop(rx.recv().unwrap());
        assert_eq!(client.read(&mut [0; 1]).unwrap_or(0), 0);
        drop(accepting);
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
        assert!(free_here(port));
        assert_eq!(bind_for(port, |_| false).unwrap().port, port);
    }
}
