//! Whether a port serves a web page: a `GET /` as a browser would send
//! it, reading only the response's head. A page, or a redirect to one,
//! opens in the browser; anything else that answers is copied instead.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use memchr::memmem;

/// How long a probe may take in all.
const DEADLINE: Duration = Duration::from_millis(1_000);
/// The most of a response's head read.
const HEAD_MAX: usize = 4096;
/// The blank line ending an HTTP response's headers.
static HEAD_END: LazyLock<memmem::Finder<'static>> =
    LazyLock::new(|| memmem::Finder::new(b"\r\n\r\n"));

/// What a probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The connection could not be attributed to this listener.
    Unowned,
    /// A web page or a redirect.
    Web,
    /// It answered, but not with a page.
    Other,
    /// Nothing to go by: no answer in time or a server error
    /// that may pass, as a dev server's while it starts.
    Unsure,
}

/// Where to reach a listener bound to `addr`: itself, or loopback of its
/// family for a wildcard.
pub fn target(addr: IpAddr, port: u16) -> SocketAddr {
    let ip = match addr {
        IpAddr::V4(a) if a.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(a) if a.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        a => a,
    };
    SocketAddr::new(ip, port)
}

/// Asks `to` for `/`, as `localhost`.
#[cfg(test)]
fn probe(to: SocketAddr) -> Answer {
    checked(to, |_| true)
}

pub fn checked(to: SocketAddr, owns: impl FnOnce(&TcpStream) -> bool) -> Answer {
    let started = Instant::now();
    let left = || DEADLINE.saturating_sub(started.elapsed());
    let Ok(mut stream) = TcpStream::connect_timeout(&to, DEADLINE) else {
        return Answer::Unowned;
    };
    if !owns(&stream) {
        return Answer::Unowned;
    }
    let request = format!(
        "GET / HTTP/1.1\r\nHost: localhost:{}\r\nAccept: text/html,*/*;q=0.1\r\n\
         User-Agent: chasm\r\nConnection: close\r\n\r\n",
        to.port()
    );
    if stream
        .set_write_timeout(Some(left().max(Duration::from_millis(1))))
        .is_err()
        || stream.write_all(request.as_bytes()).is_err()
    {
        return Answer::Unsure;
    }
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let mut ended = false;
    loop {
        let rest = left();
        if rest.is_zero() || stream.set_read_timeout(Some(rest)).is_err() {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                ended = true;
                break;
            }
            Ok(n) => head.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        if head.len() >= HEAD_MAX || HEAD_END.find(&head).is_some() {
            break;
        }
    }
    // A head cut short in time says nothing yet of its type.
    let whole = ended || head.len() >= HEAD_MAX || HEAD_END.find(&head).is_some();
    if head.starts_with(b"HTTP/") && !whole {
        return Answer::Unsure;
    }
    classify(&head)
}

/// What a response's head says of the port.
pub fn classify(head: &[u8]) -> Answer {
    if head.is_empty() {
        return Answer::Unsure;
    }
    let head = &head[..head.len().min(HEAD_MAX)];
    // The head alone: a body's lines are no headers.
    let head = match HEAD_END.find(head) {
        Some(end) => &head[..end],
        None => head,
    };
    let text = String::from_utf8_lossy(head);
    let status = text.split("\r\n").next().unwrap_or_default();
    let code = match status.strip_prefix("HTTP/") {
        Some(rest) => rest
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse::<u16>().ok()),
        // Something else spoke first: no web server.
        None => return Answer::Other,
    };
    let Some(code) = code else {
        return Answer::Other;
    };
    let header = |name: &str| {
        text.split("\r\n").skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_owned())
        })
    };
    let html = header("content-type").is_some_and(|t| {
        let media = t.split(';').next().unwrap_or_default().trim();
        media.eq_ignore_ascii_case("text/html")
            || media.eq_ignore_ascii_case("application/xhtml+xml")
    });
    match code {
        301 | 302 | 303 | 307 | 308 if header("location").is_some() => Answer::Web,
        200..=299 | 401 | 403 if html => Answer::Web,
        502..=504 => Answer::Unsure,
        _ => Answer::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn a_page_or_a_redirect_is_web() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n";
        assert_eq!(classify(ok), Answer::Web);
        let moved = b"HTTP/1.1 302 Found\r\nLocation: /login\r\n\r\n";
        assert_eq!(classify(moved), Answer::Web);
        let locked = b"HTTP/1.0 401 Unauthorized\r\ncontent-type: TEXT/HTML\r\n\r\n";
        assert_eq!(classify(locked), Answer::Web);
    }

    #[test]
    fn json_text_and_other_protocols_are_not() {
        let json = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n";
        assert_eq!(classify(json), Answer::Other);
        let missing = b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\n\r\n";
        assert_eq!(classify(missing), Answer::Other);
        let cached = b"HTTP/1.1 304 Not Modified\r\nLocation: /\r\n\r\n";
        assert_eq!(classify(cached), Answer::Other);
        assert_eq!(classify(b"SSH-2.0-OpenSSH_9.6\r\n"), Answer::Other);
    }

    #[test]
    fn the_body_is_not_read_as_headers() {
        let text =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nContent-Type: text/html\r\n";
        assert_eq!(classify(text), Answer::Other);
    }

    #[test]
    fn a_head_cut_short_is_unsure() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n");
            thread::sleep(DEADLINE * 2);
        });
        assert_eq!(probe(at), Answer::Unsure);
    }

    #[test]
    fn silence_and_a_gateway_error_are_unsure() {
        assert_eq!(classify(b""), Answer::Unsure);
        let starting = b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/html\r\n\r\n";
        assert_eq!(classify(starting), Answer::Unsure);
    }

    fn serve(reply: &'static [u8]) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(reply);
        });
        at
    }

    #[test]
    fn probes_a_listener() {
        let page = serve(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html>");
        assert_eq!(probe(page), Answer::Web);
        let api = serve(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{}");
        assert_eq!(probe(api), Answer::Other);
    }

    #[test]
    fn a_silent_listener_is_unsure_within_the_deadline() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let started = Instant::now();
        assert_eq!(probe(l.local_addr().unwrap()), Answer::Unsure);
        assert!(started.elapsed() < DEADLINE + Duration::from_millis(500));
    }

    #[test]
    fn a_wildcard_is_reached_on_loopback() {
        let any = target(Ipv6Addr::UNSPECIFIED.into(), 80);
        assert_eq!(any, "[::1]:80".parse().unwrap());
        let one = target(Ipv4Addr::new(127, 0, 0, 2).into(), 80);
        assert_eq!(one, "127.0.0.2:80".parse().unwrap());
    }
}
