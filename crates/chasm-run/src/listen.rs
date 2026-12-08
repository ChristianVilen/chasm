//! The TCP ports a process listens on, read from its file descriptors
//! with `proc_pidinfo`: only those bound to a loopback or wildcard
//! address, which a browser on this Mac reaches as `localhost`.

use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A listening socket of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Listener {
    pub port: u16,
    /// The address it is bound to: loopback, or unspecified for every
    /// interface.
    pub addr: IpAddr,
}

/// `PROC_PIDFDSOCKETINFO`'s flavor of `proc_pidfdinfo`, and the size of
/// the `socket_fdinfo` it fills, from `<sys/proc_info.h>`.
const PROC_PIDFDSOCKETINFO: i32 = 3;
const SOCKET_FDINFO: usize = 792;
const PROX_FDTYPE_SOCKET: u32 = 2;
const SOCKINFO_TCP: i32 = 2;
const TSI_S_LISTEN: i32 = 1;
const INI_IPV4: u8 = 0x1;
const INI_IPV6: u8 = 0x2;

/// Where `socket_fdinfo`'s fields sit: its `socket_info` after the
/// 24-byte `proc_fileinfo`, and the `tcp_sockinfo` in its union.
mod at {
    const PSI: usize = 24;
    pub const KIND: usize = PSI + 232;
    const PROTO: usize = PSI + 240;
    pub const LPORT: usize = PROTO + 4;
    pub const VFLAG: usize = PROTO + 24;
    /// The local address: an `in6_addr`, or an IPv4 one in its last 4
    /// bytes.
    pub const LADDR: usize = PROTO + 48;
    pub const STATE: usize = PROTO + 80;
}

#[repr(C, align(8))]
struct SocketFdInfo([u8; SOCKET_FDINFO]);

impl SocketFdInfo {
    fn bytes<const N: usize>(&self, at: usize) -> [u8; N] {
        self.0[at..at + N].try_into().expect("in bounds")
    }

    fn i32(&self, at: usize) -> i32 {
        i32::from_ne_bytes(self.bytes(at))
    }

    /// The listener it describes, if it is a TCP socket listening on a
    /// loopback or wildcard address.
    fn listener(&self) -> Option<Listener> {
        if self.i32(at::KIND) != SOCKINFO_TCP || self.i32(at::STATE) != TSI_S_LISTEN {
            return None;
        }
        // A network-order port, widened to an int.
        let port = u16::from_be(self.i32(at::LPORT) as u16);
        let flags = self.0[at::VFLAG];
        let six: [u8; 16] = self.bytes(at::LADDR);
        let addr = if flags & INI_IPV6 != 0 {
            let v6 = Ipv6Addr::from(six);
            match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            }
        } else if flags & INI_IPV4 != 0 {
            IpAddr::V4(Ipv4Addr::from(self.bytes::<4>(at::LADDR + 12)))
        } else {
            return None;
        };
        (port != 0 && local(addr)).then_some(Listener { port, addr })
    }
}

/// Bound where `localhost` reaches it: the loopback address, or every
/// address.
fn local(addr: IpAddr) -> bool {
    addr == IpAddr::V4(Ipv4Addr::LOCALHOST)
        || addr == IpAddr::V6(Ipv6Addr::LOCALHOST)
        || addr.is_unspecified()
}

/// Reads processes' listening ports, reusing one buffer.
#[derive(Default)]
pub struct ListenReader {
    fds: Vec<libc::proc_fdinfo>,
}

impl ListenReader {
    /// The ports `pid` listens on, each once, in order; `None` if its
    /// descriptors can't be read: it is gone or not this user's.
    pub fn listeners(&mut self, pid: i32) -> Option<Vec<Listener>> {
        let entry = size_of::<libc::proc_fdinfo>();
        // A first call says how many there are, plus room the kernel adds.
        // SAFETY: a null buffer asks for the size.
        let want =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if want <= 0 {
            return None;
        }
        // Room for some opened since; a full buffer may have left some
        // out, so it grows and reads again.
        let mut room = want as usize / entry + 16;
        let mut n = 0;
        for _ in 0..3 {
            if self.fds.len() < room {
                self.fds.resize(
                    room,
                    libc::proc_fdinfo {
                        proc_fd: 0,
                        proc_fdtype: 0,
                    },
                );
            }
            let bytes = i32::try_from(self.fds.len() * entry).ok()?;
            // SAFETY: `fds` holds `bytes` bytes of entries.
            n = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDLISTFDS,
                    0,
                    self.fds.as_mut_ptr().cast(),
                    bytes,
                )
            };
            if n <= 0 {
                return None;
            }
            if (n as usize) < self.fds.len() * entry {
                break;
            }
            room = self.fds.len() * 2;
        }
        let mut out = Vec::new();
        let mut info = SocketFdInfo([0; SOCKET_FDINFO]);
        for fd in &self.fds[..n as usize / entry] {
            if fd.proc_fdtype != PROX_FDTYPE_SOCKET {
                continue;
            }
            // SAFETY: `info` is valid for its size.
            let got = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    info.0.as_mut_ptr().cast(),
                    SOCKET_FDINFO as i32,
                )
            };
            // A descriptor closed since is no listener.
            if got <= 0 || got as usize != SOCKET_FDINFO {
                continue;
            }
            if let Some(l) = info.listener() {
                out.push(l);
            }
        }
        out.sort();
        out.dedup();
        Some(out)
    }
}

#[cfg(test)]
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
