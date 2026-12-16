//! The TCP ports a process listens on, read from its file descriptors:
//! only those bound to a loopback or wildcard address, which a browser on
//! this machine reaches as `localhost`.

use std::net::IpAddr;
#[cfg(unix)]
use std::net::{Ipv4Addr, Ipv6Addr};

/// A listening socket of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Listener {
    pub port: u16,
    /// The address it is bound to: loopback, or unspecified for every
    /// interface.
    pub addr: IpAddr,
}

/// Bound where `localhost` reaches it: the loopback address, or every
/// address.
#[cfg(unix)]
pub(crate) fn local(addr: IpAddr) -> bool {
    addr == IpAddr::V4(Ipv4Addr::LOCALHOST)
        || addr == IpAddr::V6(Ipv6Addr::LOCALHOST)
        || addr.is_unspecified()
}

/// Reads processes' listening ports, reusing what it can.
#[derive(Default)]
pub struct ListenReader(crate::os::ListenReader);

impl ListenReader {
    /// Starts a sweep over the processes: what was shared between reads of
    /// earlier ones (a network namespace's socket tables) is read afresh.
    pub fn begin_sweep(&mut self) {
        self.0.begin_sweep();
    }

    /// The ports `pid` listens on, each once, in order; `None` if its
    /// descriptors can't be read: it is gone or not this user's.
    pub fn listeners(&mut self, pid: i32) -> Option<Vec<Listener>> {
        let mut out = self.0.listeners(pid)?;
        out.sort();
        out.dedup();
        Some(out)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::net::TcpListener;

    use super::*;

    fn mine(addr: &str) -> (TcpListener, u16) {
        let l = TcpListener::bind(addr).unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    fn listed(port: u16) -> Vec<Listener> {
        let me = std::process::id() as i32;
        let all = ListenReader::default().listeners(me).unwrap();
        all.into_iter().filter(|l| l.port == port).collect()
    }

    #[test]
    fn finds_this_process_s_loopback_and_wildcard_listeners() {
        let (_a, v4) = mine("127.0.0.1:0");
        let (_b, v6) = mine("[::1]:0");
        let (_c, any) = mine("0.0.0.0:0");
        assert_eq!(
            listed(v4),
            [Listener {
                port: v4,
                addr: Ipv4Addr::LOCALHOST.into()
            }]
        );
        assert_eq!(
            listed(v6),
            [Listener {
                port: v6,
                addr: Ipv6Addr::LOCALHOST.into()
            }]
        );
        assert_eq!(
            listed(any),
            [Listener {
                port: any,
                addr: Ipv4Addr::UNSPECIFIED.into()
            }]
        );
    }

    #[test]
    fn a_connected_socket_is_no_listener() {
        let (l, port) = mine("127.0.0.1:0");
        let _out = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _in = l.accept().unwrap();
        // The listener once, not the two ends of the connection.
        assert_eq!(listed(port).len(), 1);
    }

    #[test]
    fn a_gone_process_has_none() {
        assert_eq!(ListenReader::default().listeners(i32::MAX), None);
    }
}
