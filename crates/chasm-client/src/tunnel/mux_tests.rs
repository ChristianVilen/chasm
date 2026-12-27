//! Two ends joined by a socket, the server's connecting to real listeners.

use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::mpsc;

use super::*;

const SOON: Duration = Duration::from_secs(10);

/// Both ends of a connection, with its threads running.
struct Joined {
    client: Arc<Mux>,
    server: Arc<Mux>,
}

impl Joined {
    fn new(client: Limits, server: Limits) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let far = listener.accept().unwrap().0;
        let joined = Self {
            client: Mux::client(client),
            server: Mux::server(server),
        };
        for (mux, socket) in [(&joined.client, near), (&joined.server, far)] {
            let (writer, to) = (mux.clone(), socket.try_clone().unwrap());
            thread::spawn(move || {
                let _ = writer.run_writer(&to, Duration::from_millis(100));
                writer.close();
                let _ = to.shutdown(Shutdown::Both);
            });
            let reader = mux.clone();
            thread::spawn(move || {
                let far_off = || Instant::now() + Duration::from_secs(60);
                let _ = crate::tunnel::read_frames(&socket, &reader, far_off);
                reader.close();
            });
        }
        joined
    }

    /// A socket whose bytes go to `port` over the connection.
    fn dial(&self, port: u16) -> TcpStream {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        near.set_read_timeout(Some(SOON)).unwrap();
        near.set_write_timeout(Some(SOON)).unwrap();
        let far = listener.accept().unwrap().0;
        let stream = self.client.open(port).unwrap();
        thread::spawn(move || pump(far, stream));
        near
    }

    fn settles_empty(&self) {
        let end = Instant::now() + SOON;
        while self.client.stream_count() + self.server.stream_count() > 0 {
            assert!(Instant::now() < end, "streams are left behind");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        self.client.close();
        self.server.close();
    }
}

fn joined() -> Joined {
    Joined::new(Limits::default(), Limits::for_server())
}

/// A server that runs `each` on every connection.
fn listen(each: impl Fn(TcpStream) + Clone + Send + 'static) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let (socket, each) = (socket.unwrap(), each.clone());
            socket.set_read_timeout(Some(SOON)).unwrap();
            thread::spawn(move || each(socket));
        }
    });
    port
}

/// What [`called`] expects first.
const CALL: &[u8] = b"it's the test";

/// Whether the test is at the other end of `socket`, having sent [`CALL`].
/// Anything on the machine may connect to a port, and a running chasmd asks
/// each new one for its page.
fn called(socket: &mut TcpStream) -> bool {
    let mut first = [0; CALL.len()];
    socket.read_exact(&mut first).is_ok() && first == CALL
}

/// Sends back what it reads, and ends when its peer does.
fn echo(mut socket: TcpStream) {
    let mut to = socket.try_clone().unwrap();
    let _ = io::copy(&mut socket, &mut to);
}

fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i * 31 + seed * 7 + i / 251) as u8)
        .collect()
}

#[test]
fn frames_round_trip_and_garbage_is_refused() {
    let frames = [
        Frame::Ping(7),
        Frame::Pong(u64::MAX),
        Frame::Open {
            stream: 1,
            port: 5173,
        },
        Frame::Opened { stream: 1 },
        Frame::Bytes {
            stream: u32::MAX,
            data: vec![9; MAX_CHUNK],
        },
        Frame::Credit {
            stream: 3,
            bytes: 70_000,
        },
        Frame::Finish { stream: 4 },
        Frame::Reset {
            stream: 5,
            reason: Reset::Refused,
        },
    ];
    for frame in frames {
        let bytes = frame.encode();
        let payload = crate::bridge::read_bounded_payload(&mut &bytes[..], MAX_TUNNEL_PAYLOAD)
            .unwrap()
            .unwrap();
        assert_eq!(Frame::decode(&payload).unwrap(), frame);
    }
    let bytes_of_none = [TAG_BYTES, 1, 0, 0, 0];
    let long_finish = [TAG_FINISH, 1, 0, 0, 0, 0];
    for bad in [&[][..], &[0x7f, 0, 0, 0, 0], &bytes_of_none, &long_finish] {
        assert!(Frame::decode(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn many_streams_carry_their_own_bytes() {
    let joined = joined();
    let port = listen(echo);
    let clients: Vec<_> = (0..60)
        .map(|n| {
            let mut socket = joined.dial(port);
            thread::spawn(move || {
                let sent = pattern(n, 200_000 + n * 1000);
                let mut to = socket.try_clone().unwrap();
                let sending = sent.clone();
                let writer = thread::spawn(move || {
                    to.write_all(&sending).unwrap();
                    to.shutdown(Shutdown::Write).unwrap();
                });
                let mut got = Vec::new();
                socket.read_to_end(&mut got).unwrap();
                writer.join().unwrap();
                assert!(got == sent, "stream {n} differs");
            })
        })
        .collect();
    for client in clients {
        client.join().unwrap();
    }
    joined.settles_empty();
}

#[test]
fn a_stream_nobody_reads_stops_at_its_window_and_holds_up_no_other() {
    let joined = joined();
    let (tx, rx) = mpsc::channel();
    let endless = listen(move |mut socket| {
        if !called(&mut socket) {
            return;
        }
        socket
            .set_write_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut sent = 0usize;
        while let Ok(n) = socket.write(&[1; 64 << 10]) {
            sent += n;
        }
        tx.send(sent).unwrap();
        // Keeps it open while the others run.
        thread::sleep(SOON);
    });
    let stalled = joined.client.open(endless).unwrap();
    stalled.wait_opened(SOON).unwrap();
    stalled.write_all(CALL).unwrap();
    let sent = rx.recv_timeout(SOON).unwrap();
    // What the tunnel holds, and the sockets' own buffers.
    assert!(sent < 16 << 20, "{sent} bytes were taken for nobody");
    let held: usize = {
        let state = joined.client.lock();
        state.streams[&stalled.id]
            .inbound
            .iter()
            .map(Vec::len)
            .sum()
    };
    assert_eq!(held, Limits::default().window);

    let port = listen(echo);
    let mut other = joined.dial(port);
    let message = pattern(1, 2 << 20);
    let mut to = other.try_clone().unwrap();
    let sending = message.clone();
    thread::spawn(move || to.write_all(&sending));
    let mut got = vec![0; message.len()];
    other.read_exact(&mut got).unwrap();
    assert!(got == message);
}

#[test]
fn small_messages_pass_a_large_download() {
    let joined = joined();
    let flood = listen(|mut socket| while socket.write_all(&[0; 64 << 10]).is_ok() {});
    let mut download = joined.dial(flood);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = vec![0; 64 << 10];
        let mut got = 0;
        while let Ok(n @ 1..) = download.read(&mut buf) {
            got += n;
            if tx.send(got).is_err() {
                return;
            }
        }
    });
    let mut socket = joined.dial(listen(echo));
    for n in 0..50u8 {
        let asked = Instant::now();
        socket.write_all(&[n]).unwrap();
        let mut back = [0];
        socket.read_exact(&mut back).unwrap();
        assert_eq!(back, [n]);
        assert!(asked.elapsed() < Duration::from_secs(2));
    }
    assert!(
        rx.try_iter().last().unwrap() > 1 << 20,
        "nothing was downloading"
    );
}

#[test]
fn each_direction_ends_on_its_own() {
    let joined = joined();
    // Answers only once the request has ended.
    let port = listen(|mut socket| {
        let mut request = Vec::new();
        socket.read_to_end(&mut request).unwrap();
        socket.write_all(&pattern(request.len(), 300_000)).unwrap();
    });
    let mut socket = joined.dial(port);
    socket.write_all(&[5; 1000]).unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    let mut got = Vec::new();
    socket.read_to_end(&mut got).unwrap();
    assert!(got == pattern(1000, 300_000));
    joined.settles_empty();
}

#[test]
fn a_connection_broken_off_breaks_off_its_other_side() {
    let joined = joined();
    let (tx, rx) = mpsc::channel();
    let port = listen(move |mut socket| {
        if !called(&mut socket) {
            return;
        }
        socket.write_all(b"hi").unwrap();
        tx.send(socket.read(&mut [0; 8])).unwrap();
    });
    let mut socket = joined.dial(port);
    socket.write_all(CALL).unwrap();
    socket.read_exact(&mut [0; 2]).unwrap();
    break_off(&socket);
    drop(socket);
    assert!(rx.recv_timeout(SOON).unwrap().is_err());

    // And from the server's side.
    let port = listen(|mut socket| {
        socket.write_all(b"part of an answer").unwrap();
        socket.read_exact(&mut [0; 1]).unwrap();
        break_off(&socket);
    });
    let mut socket = joined.dial(port);
    let mut got = [0; 17];
    socket.read_exact(&mut got).unwrap();
    socket.write_all(b"x").unwrap();
    assert!(socket.read(&mut got).is_err());
    joined.settles_empty();
}

#[test]
fn a_port_nothing_listens_on_is_refused() {
    let joined = joined();
    let port = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let stream = joined.client.open(port).unwrap();
    assert_eq!(stream.wait_opened(SOON), Err(Reset::Refused));
    drop(stream);
    joined.settles_empty();
}

#[test]
fn a_server_on_ipv6_alone_is_reached() {
    let Ok(listener) = TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)) else {
        return;
    };
    let joined = joined();
    let stream = joined
        .client
        .open(listener.local_addr().unwrap().port())
        .unwrap();
    assert_eq!(stream.wait_opened(SOON), Ok(()));
}

#[test]
fn streams_past_the_cap_are_refused_and_room_returns() {
    let few = Limits {
        streams: 3,
        ..Limits::default()
    };
    let port = listen(echo);

    // At the client.
    let near = Joined::new(few, Limits::for_server());
    let mut held: Vec<_> = (0..3).map(|_| near.client.open(port).unwrap()).collect();
    assert_eq!(near.client.open(port).err(), Some(Reset::TooMany));
    held.pop();
    let end = Instant::now() + SOON;
    while near.client.open(port).is_err() {
        assert!(Instant::now() < end, "no room returned");
        thread::sleep(Duration::from_millis(5));
    }

    // At a server that allows fewer than its client.
    let far = Joined::new(Limits::default(), few);
    let held: Vec<_> = (0..3).map(|_| far.client.open(port).unwrap()).collect();
    for stream in &held {
        stream.wait_opened(SOON).unwrap();
    }
    let extra = far.client.open(port).unwrap();
    assert_eq!(extra.wait_opened(SOON), Err(Reset::TooMany));
    // The others go on.
    held[0].write_all(b"still").unwrap();
    assert_eq!(held[0].read().unwrap().unwrap(), b"still");
}

#[test]
fn a_lost_connection_ends_its_streams_at_once() {
    let joined = joined();
    let mut socket = joined.dial(listen(echo));
    socket.write_all(b"a").unwrap();
    socket.read_exact(&mut [0; 1]).unwrap();
    let lost = Instant::now();
    joined.client.close();
    assert!(!matches!(socket.read(&mut [0; 1]), Ok(1..)));
    assert!(lost.elapsed() < Duration::from_secs(2));
    assert_eq!(joined.client.open(1).err(), Some(Reset::Lost));
}

#[test]
fn a_server_cannot_open_streams_to_its_client() {
    let client = Mux::client(Limits::default());
    let ask = Frame::Open {
        stream: 1,
        port: 22,
    }
    .encode();
    let payload = &ask[chasm_shim_protocol::framing::HEADER_LEN..];
    assert!(client.receive(payload).is_err());
}

#[test]
fn a_peer_that_ignores_its_window_ends_the_connection() {
    let server = Mux::server(Limits::default());
    let give = |frame: Frame| {
        let bytes = frame.encode();
        server.receive(&bytes[chasm_shim_protocol::framing::HEADER_LEN..])
    };
    let _stream = give(Frame::Open { stream: 1, port: 1 }).unwrap().unwrap();
    let chunk = || Frame::Bytes {
        stream: 1,
        data: vec![0; MAX_CHUNK],
    };
    for _ in 0..Limits::default().window / MAX_CHUNK {
        give(chunk()).unwrap();
    }
    assert!(give(chunk()).is_err());
}
