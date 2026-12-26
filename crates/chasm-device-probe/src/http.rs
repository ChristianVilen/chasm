//! As much HTTP and WebSocket as Metro takes, over the Mac's own loopback.

use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;

/// The most taken as one answer.
const MAX: u64 = 64 << 20;
const CONNECT: Duration = Duration::from_millis(500);

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// Metro listens on either loopback address, by its version and settings.
fn connect(port: u16, limit: Duration) -> io::Result<TcpStream> {
    let stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), CONNECT)
            .or_else(|_| {
                TcpStream::connect_timeout(&SocketAddr::from((Ipv6Addr::LOCALHOST, port)), CONNECT)
            })?;
    stream.set_read_timeout(Some(limit))?;
    stream.set_write_timeout(Some(limit))?;
    Ok(stream)
}

fn line(from: &mut impl io::BufRead) -> io::Result<String> {
    let mut text = String::new();
    from.take(16 << 10).read_line(&mut text)?;
    Ok(text.trim_end().to_owned())
}

/// A response's status and its headers, whose names are in lower case.
fn head(from: &mut impl io::BufRead) -> io::Result<(u16, Vec<(String, String)>)> {
    let status = line(from)?;
    let status = status.split(' ').nth(1).and_then(|s| s.parse().ok());
    let status = status.ok_or_else(|| bad("no HTTP"))?;
    let mut headers = Vec::new();
    loop {
        let text = line(from)?;
        if text.is_empty() {
            return Ok((status, headers));
        }
        if headers.len() > 100 {
            return Err(bad("too many headers"));
        }
        if let Some((name, value)) = text.split_once(':') {
            headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
}

/// Asks for `path`, with `body` as JSON if there is one, and gives what a
/// successful answer holds.
pub(crate) fn ask(
    port: u16,
    path: &str,
    body: Option<&str>,
    limit: Duration,
) -> io::Result<Vec<u8>> {
    let mut stream = connect(port, limit)?;
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    answer(BufReader::new(stream))
}

fn answer(mut from: impl io::BufRead) -> io::Result<Vec<u8>> {
    let (status, headers) = head(&mut from)?;
    if status != 200 {
        return Err(bad("refused"));
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };
    let mut body = Vec::new();
    if header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        loop {
            let size = line(&mut from)?;
            let size = size.split(';').next().unwrap_or_default();
            let size = u64::from_str_radix(size.trim(), 16).map_err(|_| bad("no chunk"))?;
            if size == 0 {
                return Ok(body);
            }
            if body.len() as u64 + size > MAX {
                return Err(bad("too long"));
            }
            let there = (&mut from).take(size).read_to_end(&mut body)?;
            if there as u64 != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            line(&mut from)?;
        }
    }
    let size = header("content-length").and_then(|v| v.parse::<u64>().ok());
    let there = from
        .take(size.unwrap_or(MAX).min(MAX))
        .read_to_end(&mut body)?;
    match size {
        Some(size) if size != there as u64 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Ok(body),
    }
}

/// A WebSocket that takes text.
pub(crate) struct Socket(BufReader<TcpStream>);

impl Socket {
    pub fn open(port: u16, path: &str, limit: Duration) -> io::Result<Self> {
        let mut stream = connect(port, limit)?;
        let key = base64::engine::general_purpose::STANDARD.encode(noise().to_le_bytes());
        // Metro takes debuggers only from its own pages.
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n\
             Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {key}\r\n\r\n"
        )?;
        let mut stream = BufReader::new(stream);
        match head(&mut stream)?.0 {
            101 => Ok(Self(stream)),
            _ => Err(bad("refused")),
        }
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        self.frame(1, text.as_bytes())
    }

    fn frame(&mut self, kind: u8, bytes: &[u8]) -> io::Result<()> {
        let mask = (noise() as u32).to_le_bytes();
        let mut out = vec![0x80 | kind];
        match bytes.len() {
            n @ 0..126 => out.push(0x80 | n as u8),
            n @ 126..0x1_0000 => {
                out.push(0x80 | 126);
                out.extend((n as u16).to_be_bytes());
            }
            n => {
                out.push(0x80 | 127);
                out.extend((n as u64).to_be_bytes());
            }
        }
        out.extend(mask);
        out.extend(bytes.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        self.0.get_mut().write_all(&out)
    }

    /// The next message.
    pub fn receive(&mut self) -> io::Result<String> {
        let mut message = Vec::new();
        loop {
            let (last, kind, bytes) = read_frame(&mut self.0, MAX - message.len() as u64)?;
            match kind {
                0..=2 => {
                    message.extend(bytes);
                    if last {
                        return String::from_utf8(message).map_err(|_| bad("no text"));
                    }
                }
                8 => return Err(io::ErrorKind::ConnectionAborted.into()),
                9 => self.frame(10, &bytes)?,
                _ => {}
            }
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // A clean end, as the status 1000.
        let _ = self.frame(8, &1000u16.to_be_bytes());
    }
}

fn read_frame(from: &mut impl Read, most: u64) -> io::Result<(bool, u8, Vec<u8>)> {
    let mut start = [0; 2];
    from.read_exact(&mut start)?;
    let size = match start[1] & 0x7f {
        126 => {
            let mut size = [0; 2];
            from.read_exact(&mut size)?;
            u64::from(u16::from_be_bytes(size))
        }
        127 => {
            let mut size = [0; 8];
            from.read_exact(&mut size)?;
            u64::from_be_bytes(size)
        }
        size => u64::from(size),
    };
    if size > most || start[1] & 0x80 != 0 {
        return Err(bad("no frame of a server's"));
    }
    let mut bytes = vec![0; size as usize];
    from.read_exact(&mut bytes)?;
    Ok((start[0] & 0x80 != 0, start[0] & 0xf, bytes))
}

/// Numbers that differ, for the masks and the key of the protocol. They
/// keep proxies from being fooled and are no secret.
fn noise() -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(1, |d| d.as_nanos());
    now.wrapping_mul(0x2545_f491_4f6c_dd1d_9e37_79b9_7f4a_7c15)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_whole() {
        let body = |text: &str| {
            let text = answer(text.as_bytes()).ok()?;
            Some(String::from_utf8(text).unwrap())
        };
        let ok = "HTTP/1.1 200 OK\r\n";
        assert_eq!(
            body(&format!("{ok}Content-Length: 2\r\n\r\nabc")).unwrap(),
            "ab"
        );
        assert_eq!(body(&format!("{ok}\r\nabc")).unwrap(), "abc");
        assert_eq!(body(&format!("{ok}Content-Length: 5\r\n\r\nabc")), None);
        let chunks = "Transfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1;x\r\nc\r\n0\r\n\r\n";
        assert_eq!(body(&format!("{ok}{chunks}")).unwrap(), "abc");
        assert_eq!(body("HTTP/1.1 404 No\r\n\r\nabc"), None);
        assert_eq!(body("SSH-2.0\r\n"), None);
    }

    #[test]
    fn frames_are_read_and_bounded() {
        let frame = |bytes: &[u8], most| read_frame(&mut &*bytes, most).ok();
        assert_eq!(frame(b"\x81\x02hi", 10), Some((true, 1, b"hi".to_vec())));
        assert_eq!(
            frame(b"\x01\x7e\x00\x01x", 10),
            Some((false, 1, b"x".to_vec()))
        );
        assert_eq!(
            frame(b"\x81\x7f\xff\xff\xff\xff\xff\xff\xff\xffx", 10),
            None
        );
        assert_eq!(frame(b"\x81\x82hi", 10), None);
    }
}
