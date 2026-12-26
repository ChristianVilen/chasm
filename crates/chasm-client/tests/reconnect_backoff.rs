#![cfg(unix)]
//! A peer that welcomes a client and then closes the connection at once
//! must not reset the reconnect backoff: each attempt waits longer, and the
//! failure is reported instead of looping silently.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::terminal::{Failure, Status, Target, Viewer};
use chasm_client::{Client, Config, ConnState, Event};
use chasm_protocol::{ClientMsg, DaemonPhase, PROTOCOL, ServerMsg, wire};
use chasm_shim_protocol as shim;

type Stamps = Arc<Mutex<Vec<Instant>>>;

fn gaps(stamps: &Stamps) -> Vec<Duration> {
    let at = stamps.lock().unwrap();
    at.windows(2).map(|w| w[1] - w[0]).collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A connector whose peer welcomes the client, stays for `stay`, then
/// closes.
fn daemon(stay: Duration, stamps: &Stamps) -> impl FnMut() -> std::io::Result<UnixStream> + use<> {
    let stamps = stamps.clone();
    move || {
        stamps.lock().unwrap().push(Instant::now());
        let (client, peer) = UnixStream::pair()?;
        thread::spawn(move || {
            let mut writer = peer.try_clone().unwrap();
            let mut reader = BufReader::new(peer);
            let Ok(Some(ClientMsg::Hello { .. })) = wire::read::<ClientMsg>(&mut reader) else {
                return;
            };
            let welcome = ServerMsg::Welcome {
                protocol: PROTOCOL,
                instance: "01ARZ3NDEKTSV4RRFFQ69G5FAW".parse().unwrap(),
                build_id: "peer".into(),
                build_seq: 1,
                projection_epoch: 1,
                phase: DaemonPhase::Ready {},
                store_id: String::new(),
            };
            if wire::write(&mut writer, &welcome).is_ok() {
                thread::sleep(stay);
            }
        });
        Ok(client)
    }
}

fn config() -> Config {
    Config {
        channel: "test".into(),
        kind: chasm_protocol::ClientKind::App,
        build_id: "b".into(),
        build_seq: 1,
    }
}

#[test]
fn welcome_then_close_backs_off_and_reports() {
    let stamps = Stamps::default();
    let (client, events) = Client::with_timing(
        config(),
        daemon(Duration::ZERO, &stamps),
        Duration::from_millis(20),
        Duration::from_millis(400),
        Duration::from_secs(30),
    );
    let mut failures = Vec::new();
    wait_for("six attempts", || {
        while let Some(event) = events.try_recv() {
            if let Event::ConnectFailed(error) = event {
                failures.push(error);
            }
        }
        stamps.lock().unwrap().len() >= 6
    });
    let gaps = gaps(&stamps);
    // Waits double from 20 ms, so the fifth is at least 320 ms. Sleeps only
    // overshoot, so an absolute bound holds however the runner schedules.
    assert!(
        gaps[4] >= Duration::from_millis(300),
        "pinned at the minimum: {gaps:?}"
    );
    assert_eq!(failures.len(), 1, "reported once: {failures:?}");
    drop(client);
}

#[test]
fn a_connection_healthy_for_the_threshold_resets_the_backoff() {
    let stamps = Stamps::default();
    let (client, events) = Client::with_timing(
        config(),
        daemon(Duration::from_millis(80), &stamps),
        Duration::from_millis(400),
        Duration::from_millis(1600),
        Duration::from_millis(40),
    );
    let mut failures = Vec::new();
    wait_for("four attempts", || {
        while let Some(event) = events.try_recv() {
            if let Event::ConnectFailed(error) = event {
                failures.push(error);
            }
        }
        stamps.lock().unwrap().len() >= 4
    });
    // Allow scheduling slack above the 480 ms stay plus wait, but stay
    // below even the first doubled wait (800 ms).
    for gap in gaps(&stamps) {
        assert!(gap < Duration::from_millis(800), "backed off: {gap:?}");
    }
    assert!(failures.is_empty(), "{failures:?}");
    drop(client);
}

#[test]
fn frame_then_drop_backs_off_and_becomes_unreachable() {
    let stamps = Stamps::default();
    let target = Target {
        channel: "test".into(),
        session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        run_id: "1".into(),
    };
    let connector = {
        let stamps = stamps.clone();
        move |target: &Target| {
            stamps.lock().unwrap().push(Instant::now());
            let (client, peer) = UnixStream::pair()?;
            let target = target.clone();
            thread::spawn(move || {
                let mut writer = peer.try_clone().unwrap();
                let mut reader = BufReader::new(peer);
                let Ok(Some(shim::Request::Hello { .. })) =
                    shim::read_msg::<shim::Request>(&mut reader)
                else {
                    return;
                };
                let ack = shim::Event::HelloAck {
                    protocol: shim::PROTOCOL,
                    kind: shim::ShimKind::Pty,
                    build_id: "peer".into(),
                    child_pid: 1,
                    pgid: 1,
                    out_start: 0,
                    out_end: 0,
                    session_id: Some(target.session_id),
                    run_id: Some(target.run_id),
                    features: shim::Features::EMPTY,
                };
                let frame = shim::Event::Frame(Box::new(full_frame()));
                let _ = shim::write_msg(&mut writer, &ack);
                let _ = shim::write_msg(&mut writer, &frame);
            });
            Ok(client)
        }
    };
    let viewer = Viewer::attach_with_timing(
        target,
        connector,
        Duration::from_secs(30),
        Duration::from_secs(2),
        || {},
    );
    wait_for("the viewer to give up", || {
        matches!(viewer.status(), Status::Failed(Failure::Unreachable(_)))
    });
    let gaps = gaps(&stamps);
    assert!(gaps.len() >= 4, "{gaps:?}");
    // Waits double from 50 ms, so the fourth is at least 400 ms.
    assert!(
        gaps[3] >= Duration::from_millis(350),
        "pinned at the minimum: {gaps:?}"
    );
}

fn full_frame() -> shim::Frame {
    shim::Frame {
        stream_gen: 1,
        rev: 1,
        full: true,
        size: (4, 2),
        cursor: shim::Cursor {
            col: 0,
            row: 0,
            shape: shim::CursorShape::Block,
            visible: true,
            blinking: false,
        },
        alt_screen: false,
        history_len: 0,
        rows: Vec::new(),
        palette: None,
        title: None,
        history_start: 0,
        history_gen: None,
        modes: None,
        palette_resets: Vec::new(),
        default_colors: None,
        links: Vec::new(),
        shift: None,
        packed: None,
    }
}

/// A connector for a chasmd that is starting until `ready` attempts were
/// made, and then answers with `after`.
fn starting(
    ready: usize,
    after: std::io::ErrorKind,
    stamps: &Stamps,
) -> impl FnMut() -> std::io::Result<UnixStream> + use<> {
    let stamps = stamps.clone();
    move || {
        let mut stamps = stamps.lock().unwrap();
        stamps.push(Instant::now());
        let kind = if stamps.len() <= ready {
            std::io::ErrorKind::WouldBlock
        } else {
            after
        };
        Err(std::io::Error::new(kind, "not up"))
    }
}

#[test]
fn a_starting_daemon_is_retried_steadily_and_told_once() {
    let stamps = Stamps::default();
    let (client, events) = Client::with_timing(
        config(),
        starting(usize::MAX, std::io::ErrorKind::WouldBlock, &stamps),
        Duration::from_millis(50),
        Duration::from_secs(60),
        Duration::from_secs(30),
    );
    // Backing off, the twentieth attempt would take minutes.
    wait_for("twenty attempts", || stamps.lock().unwrap().len() >= 20);
    let gaps = gaps(&stamps);
    assert!(
        gaps.iter().all(|gap| *gap >= chasm_client::STARTING_RETRY),
        "{gaps:?}"
    );
    let told: Vec<_> = std::iter::from_fn(|| events.try_recv()).collect();
    assert_eq!(
        told,
        [Event::State(ConnState::Connecting), Event::DaemonStarting]
    );
    drop(client);
}

#[test]
fn a_failure_after_starting_backs_off_from_the_minimum() {
    let stamps = Stamps::default();
    let (client, events) = Client::with_timing(
        config(),
        starting(8, std::io::ErrorKind::ConnectionRefused, &stamps),
        Duration::from_millis(20),
        Duration::from_secs(60),
        Duration::from_secs(30),
    );
    wait_for("the fifth failure's wait", || {
        stamps.lock().unwrap().len() >= 14
    });
    let gaps = gaps(&stamps);
    // Attempts 9 to 13 fail; waits double from 20 ms.
    assert!(gaps[12] >= Duration::from_millis(320), "{gaps:?}");
    assert!(gaps[8] < Duration::from_millis(320), "{gaps:?}");
    let failures = std::iter::from_fn(|| events.try_recv())
        .filter(|e| matches!(e, Event::ConnectFailed(_)))
        .count();
    assert_eq!(failures, 1);
    drop(client);
}
