#![cfg(unix)]
//! Runs [`Viewer`] against a real `chasm-shim --pty` running `/bin/sh`,
//! directly and through a proxy that can drop a frame, hold input and cut
//! the connection.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::terminal::{Failure, Refused, SendError, Status, Target, Viewer};
use chasm_core::channel::{CHANNEL_ENV, Channel, ChannelPaths};
use chasm_model::{RunSeq, TerminalId};
use chasm_run::session_dir::{self, CHILD, ChildInfo, EXIT, INTENT, Intent, SHIM_LOG};
use chasm_shim_protocol::{
    Event, Features, InputEvent, Key, Mods, PROTOCOL, Refusal, Request, Role, ShimKind, read_msg,
    write_msg,
};

const TIMEOUT: Duration = Duration::from_secs(20);
const RUN: RunSeq = RunSeq(1);
const CONTROLLER_ENV: &str = "CHASM_TERMINAL_TEST_CONTROLLER";

fn terminal() -> TerminalId {
    "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
}

fn shim_bin() -> PathBuf {
    chasm_fake::locate::cargo_bin("chasm-shim", "chasm-shim", "CHASM_TEST_SHIM_BIN")
}

/// A PTY shim running `/bin/sh` in a fresh run directory on its own
/// channel, whose data directory is a temporary one.
struct Shell {
    tmp: tempfile::TempDir,
    paths: ChannelPaths,
    shim: Child,
}

impl Shell {
    fn start() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let channel = format!("test-term-{}-{n}", std::process::id());
        let tmp = tempfile::tempdir().unwrap();
        let mut paths = ChannelPaths::new(
            Channel::parse(&channel).unwrap(),
            &std::env::home_dir().unwrap(),
            // SAFETY: no preconditions.
            unsafe { libc::geteuid() },
        );
        paths.data_dir = tmp.path().join("data");
        let dir = chasm_run::run_dir(&paths, &terminal().to_string(), &RUN.to_string());
        fs::create_dir_all(&dir).unwrap();
        let env = BTreeMap::from([
            ("PS1".to_owned(), "chasm$ ".to_owned()),
            ("ENV".to_owned(), String::new()),
            ("HISTFILE".to_owned(), "/dev/null".to_owned()),
        ]);
        let intent = Intent {
            session_id: terminal().to_string(),
            run_id: RUN.to_string(),
            kind: ShimKind::Pty,
            run_token: session_dir::new_run_token().unwrap(),
            channel: channel.clone(),
            argv: vec!["/bin/sh".into()],
            cwd: Some(tmp.path().to_owned()),
            env,
            size: Some((80, 24)),
            sync_markers: Vec::new(),
            redact: Vec::new(),
            scrollback: None,
            direnv_keys: Vec::new(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        let shim = chasm_fake::locate::channel_command(shim_bin())
            .env(CHANNEL_ENV, &channel)
            .arg("--pty")
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(tmp.path().join("shim.stderr")).unwrap())
            .spawn()
            .unwrap();
        let shell = Self { tmp, paths, shim };
        let deadline = Instant::now() + TIMEOUT;
        while !shell.socket().exists() {
            assert!(Instant::now() < deadline, "no socket: {}", shell.stderr());
            thread::sleep(Duration::from_millis(20));
        }
        shell
    }

    fn dir(&self) -> PathBuf {
        chasm_run::run_dir(&self.paths, &terminal().to_string(), &RUN.to_string())
    }

    fn socket(&self) -> PathBuf {
        let target = self.target();
        self.paths
            .shim_socket_path(&target.session_id, &target.run_id)
            .unwrap()
    }

    fn target(&self) -> Target {
        Target::new(&self.paths, terminal(), RUN)
    }

    fn stderr(&self) -> String {
        let read = |path: PathBuf| fs::read_to_string(path).unwrap_or_default();
        read(self.tmp.path().join("shim.stderr")) + &read(self.dir().join(SHIM_LOG))
    }

    fn child(&self) -> ChildInfo {
        session_dir::read_json(&self.dir(), CHILD).unwrap().unwrap()
    }

    fn open(&self) -> Viewer {
        Viewer::open(self.paths.clone(), terminal(), RUN, || {})
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("shim stderr:\n{}", self.stderr());
        }
        if let Ok(Some(child)) = session_dir::read_json::<ChildInfo>(&self.dir(), CHILD)
            && !self.dir().join(EXIT).exists()
        {
            // SAFETY: no preconditions.
            unsafe { libc::kill(-child.pgid, libc::SIGKILL) };
        }
        let _ = self.shim.kill();
        let _ = self.shim.wait();
        chasm_fake::locate::remove_channel(self.paths.channel.as_str());
    }
}

/// Waits until `done` holds, taking updates as they come.
fn until(viewer: &Viewer, what: &str, done: impl Fn(&Viewer) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(viewer) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}\n{:#?}",
            viewer.status(),
            viewer.screen().map(|s| s.text())
        );
        viewer.wait(Duration::from_millis(50));
        viewer.take_updates();
    }
}

fn until_row(viewer: &Viewer, row: &str) {
    until(viewer, row, |v| {
        v.with_screen(|s| s.is_some_and(|s| s.text().iter().any(|r| r == row)))
    });
}

fn ready(viewer: &Viewer) -> (u64, i32) {
    until(viewer, "a verified connection", |v| {
        matches!(v.status(), Status::Ready(_))
    });
    match viewer.status() {
        Status::Ready(attached) => (attached.conn, attached.child_pid),
        _ => unreachable!(),
    }
}

/// Types `line` and Enter, as a paste so the queue takes it whole.
fn type_line(viewer: &Viewer, line: &str) {
    viewer.input(InputEvent::Paste(line.into())).unwrap();
    viewer
        .input(InputEvent::key(Key::Enter, Mods::default(), None))
        .unwrap();
}

#[test]
fn types_detaches_and_reattaches_to_the_same_child() {
    let shell = Shell::start();
    let viewer = shell.open();
    // Sized before attaching, as a pane is on its first layout. The only
    // display claims the size unfocused, without owning the terminal.
    viewer.resize(90, 28, 0, 0).ok();
    let (conn, pid) = ready(&viewer);
    assert_eq!(pid, shell.child().pid);
    until(&viewer, "the prompt", |v| {
        v.with_screen(|s| s.is_some_and(|s| s.row_text(0).starts_with("chasm$")))
    });
    type_line(&viewer, "stty size");
    until_row(&viewer, "28 90");
    assert!(matches!(viewer.status(), Status::Ready(a) if a.owned == Some(false)));
    // The arithmetic shows the shell ran the line, not just echoed it.
    type_line(&viewer, "echo hi-$((6*7))");
    until_row(&viewer, "hi-42");

    // chasmd's controller connection dies with its process; the viewer's
    // connection doesn't notice.
    let mut controller = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "controller_process", "--ignored", "--nocapture"])
        .env(
            CONTROLLER_ENV,
            format!(
                "{}\n{}",
                shell.socket().display(),
                shell.paths.channel.as_str()
            ),
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stdout = BufReader::new(controller.stdout.take().unwrap());
    // libtest may print the test's name on the same line first.
    while !line.contains("controller attached") {
        line.clear();
        assert_ne!(stdout.read_line(&mut line).unwrap(), 0, "controller exited");
    }
    controller.kill().unwrap();
    controller.wait().unwrap();
    type_line(&viewer, "echo after-$((1+1))");
    until_row(&viewer, "after-2");
    assert!(matches!(viewer.status(), Status::Ready(a) if a.conn == conn));

    // Detach, then attach again: the same child, its screen as it was.
    drop(viewer);
    let viewer = shell.open();
    let (_, again) = ready(&viewer);
    assert_eq!(again, pid);
    until_row(&viewer, "hi-42");
    // Size belongs to the focused viewer. The resize goes out ahead of
    // the focus, so it applies when ownership arrives and it is resent.
    viewer.input(InputEvent::Focus(true)).unwrap();
    viewer.resize(100, 30, 0, 0).unwrap();
    until(
        &viewer,
        "ownership",
        |v| matches!(v.status(), Status::Ready(a) if a.owned == Some(true)),
    );
    type_line(&viewer, "stty size");
    until_row(&viewer, "30 100");

    // Scrollback.
    type_line(&viewer, "seq 1 60");
    until_row(&viewer, "60");
    viewer.get_rows(0, 1000).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let page = loop {
        assert!(Instant::now() < deadline, "no history page");
        viewer.wait(Duration::from_millis(50));
        if let Some(page) = viewer.take_updates().pages.pop() {
            break page;
        }
    };
    let text: Vec<String> = page
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect::<String>())
        .map(|r| r.trim_end().to_owned())
        .collect();
    assert!(text.iter().any(|r| r == "1"), "{text:#?}");

    type_line(&viewer, "exit 3");
    until(&viewer, "the exit", |v| {
        matches!(v.status(), Status::Exited { .. })
    });
    assert_eq!(
        viewer.status(),
        Status::Exited {
            status: Some(3),
            signal: None
        }
    );
    assert_eq!(
        viewer.input(InputEvent::Paste("x".into())),
        Err(SendError::Exited)
    );
}

/// Run by the test above as chasmd would be: holds a controller connection
/// until killed.
#[test]
#[ignore = "a helper process for another test"]
fn controller_process() {
    let Ok(spec) = std::env::var(CONTROLLER_ENV) else {
        return;
    };
    let (socket, channel) = spec.split_once('\n').unwrap();
    let mut stream = UnixStream::connect(socket).unwrap();
    let hello = Request::Hello {
        protocol: PROTOCOL,
        channel: channel.into(),
        epoch: 1,
        role: Role::Controller,
        frames: false,
        session_id: Some(terminal().to_string()),
        run_id: Some(RUN.to_string()),
        features: Features::EMPTY,
    };
    write_msg(&mut stream, &hello).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let ack: Option<Event> = read_msg(&mut reader).unwrap();
    assert!(matches!(ack, Some(Event::HelloAck { .. })), "{ack:?}");
    println!("controller attached");
    while let Ok(Some(_)) = read_msg::<Event>(&mut reader) {}
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn wrong_channel_terminal_or_run_fail_before_input() {
    let shell = Shell::start();
    let socket = shell.socket();
    let right = shell.target();
    let cases = [
        (
            Target {
                channel: "other".into(),
                ..right.clone()
            },
            Refusal::WrongChannel,
        ),
        (
            Target {
                session_id: "01BX5ZZKBKACTAV9WEVGEMMVRZ".into(),
                ..right.clone()
            },
            Refusal::WrongSession,
        ),
        (
            Target {
                run_id: "2".into(),
                ..right.clone()
            },
            Refusal::WrongSession,
        ),
    ];
    for (target, reason) in cases {
        let socket = socket.clone();
        let viewer = Viewer::attach(
            target,
            move |_: &Target| UnixStream::connect(&socket),
            || {},
        );
        until(&viewer, "the refusal", |v| {
            matches!(v.status(), Status::Failed(_))
        });
        match viewer.status() {
            Status::Failed(Failure::Refused(Refused { reason: r, .. })) => assert_eq!(r, reason),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            viewer.input(InputEvent::Paste("x".into())),
            Err(SendError::NotReady)
        );
    }
}

/// What the proxy does and saw.
#[derive(Default)]
struct ProxyState {
    /// Requests from the viewer, by proxied connection.
    requests: Vec<(usize, Request)>,
    /// Drop the next delta frame on its way to the viewer.
    drop_delta: bool,
    /// Full frames passed to the viewer, by connection.
    fulls: Vec<usize>,
    /// Lose input on its way to the shim, without a word.
    lose_input: bool,
    /// Lose everything on its way to the viewer, likewise.
    lose_events: bool,
    /// Take no new connection.
    away: bool,
    /// The viewer's end of each connection, until it is cut.
    viewer_side: Vec<Option<UnixStream>>,
}

/// Stands between the viewer and the shim, one pair of threads per
/// connection.
#[derive(Clone)]
struct Proxy {
    socket: PathBuf,
    state: Arc<Mutex<ProxyState>>,
}

impl Proxy {
    fn connect(&self) -> std::io::Result<UnixStream> {
        if self.state().away {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        let shim = UnixStream::connect(&self.socket)?;
        let (ours, theirs) = UnixStream::pair()?;
        let n = {
            let mut st = self.state.lock().unwrap();
            st.viewer_side.push(Some(ours.try_clone()?));
            st.viewer_side.len()
        };
        let state = self.state.clone();
        let (mut from_viewer, mut to_shim) = (BufReader::new(ours.try_clone()?), shim.try_clone()?);
        thread::spawn(move || {
            while let Ok(Some(request)) = read_msg::<Request>(&mut from_viewer) {
                let mut st = state.lock().unwrap();
                let lose = st.lose_input
                    && matches!(request, Request::Input(_) | Request::NumberedInput { .. });
                st.requests.push((n, request.clone()));
                drop(st);
                if !lose && write_msg(&mut to_shim, &request).is_err() {
                    break;
                }
            }
            let _ = to_shim.shutdown(std::net::Shutdown::Both);
        });
        let state = self.state.clone();
        let (mut from_shim, mut to_viewer) = (BufReader::new(shim), ours);
        thread::spawn(move || {
            while let Ok(Some(event)) = read_msg::<Event>(&mut from_shim) {
                if state.lock().unwrap().lose_events {
                    continue;
                }
                if let Event::Frame(frame) = &event {
                    let mut st = state.lock().unwrap();
                    if frame.full {
                        st.fulls.push(n);
                    } else if std::mem::take(&mut st.drop_delta) {
                        continue;
                    }
                }
                if write_msg(&mut to_viewer, &event).is_err() {
                    break;
                }
            }
            let _ = to_viewer.shutdown(std::net::Shutdown::Both);
        });
        Ok(theirs)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ProxyState> {
        self.state.lock().unwrap()
    }

    /// Ends the current connection; the next one works. This end is closed
    /// too: macOS sometimes doesn't wake a reader for a shutdown alone.
    fn cut(&self) {
        let mut st = self.state();
        (st.lose_input, st.lose_events) = (false, false);
        if let Some(current) = st.viewer_side.last_mut().unwrap().take() {
            let _ = current.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Waits until the viewer has sent `input`.
    fn until_sent(&self, input: &InputEvent) {
        let deadline = Instant::now() + TIMEOUT;
        let sent = |(_, r): &(usize, Request)| match r {
            Request::Input(i) | Request::NumberedInput { input: i, .. } => i == input,
            _ => false,
        };
        while !self.state().requests.iter().any(sent) {
            assert!(Instant::now() < deadline, "{input:?} wasn't sent");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_lost_frame_resyncs() {
    let shell = Shell::start();
    let proxy = Proxy {
        socket: shell.socket(),
        state: Arc::default(),
    };
    let connect = proxy.clone();
    let viewer = Viewer::attach(shell.target(), move |_: &Target| connect.connect(), || {});
    ready(&viewer);
    until(&viewer, "the prompt", |v| {
        v.with_screen(|s| s.is_some_and(|s| s.row_text(0).starts_with("chasm$")))
    });

    // A delta goes missing: the next one doesn't follow, and the viewer
    // asks for a full frame, which brings the screen up to date.
    proxy.state().drop_delta = true;
    type_line(&viewer, "echo gap-$((2*3))");
    until(&viewer, "a dropped delta", |_| !proxy.state().drop_delta);
    type_line(&viewer, "echo gap-$((2*4))");
    until_row(&viewer, "gap-6");
    until_row(&viewer, "gap-8");
    {
        let st = proxy.state();
        assert!(
            st.requests
                .iter()
                .any(|(n, r)| *n == 1 && *r == Request::Attach { from_offset: 0 }),
            "no resync asked for"
        );
        assert_eq!(st.fulls, vec![1, 1]);
    }
}

/// Lines typed into `cat` over a connection that goes silent and is cut, at
/// every point: `cat` gets each once and in order.
#[test]
fn what_is_typed_over_a_failing_connection_arrives_once_and_in_order() {
    let shell = Shell::start();
    let proxy = Proxy {
        socket: shell.socket(),
        state: Arc::default(),
    };
    let connect = proxy.clone();
    let viewer = Viewer::attach_with_timing(
        shell.target(),
        move |_: &Target| connect.connect(),
        Duration::ZERO,
        TIMEOUT,
        || {},
    );
    ready(&viewer);
    let got = shell.tmp.path().join("got");
    let arrived = || fs::read_to_string(&got).unwrap_or_default();
    let until_arrived = |line: &str| {
        let line = format!("{line}\n");
        until(&viewer, &line, |_| arrived().ends_with(&line));
    };
    let on = |conn: u64| {
        until(
            &viewer,
            "the next connection",
            |v| matches!(v.status(), Status::Ready(a) if a.conn >= conn),
        );
    };
    type_line(&viewer, "exec cat > got");
    // Before that, the shell's line editor has the terminal.
    until(&viewer, "cat", |_| got.exists());
    type_line(&viewer, "L1 connected");
    until_arrived("L1 connected");

    // Lost on the way to the shim, then more while there is no connection.
    proxy.state().lose_input = true;
    type_line(&viewer, "L2 lost");
    proxy.until_sent(&InputEvent::Paste("L2 lost".into()));
    proxy.state().away = true;
    proxy.cut();
    until(&viewer, "the drop", |v| v.status() == Status::Connecting);
    type_line(&viewer, "L3 cut off");
    proxy.state().away = false;
    until_arrived("L3 cut off");

    // The shim took it, but the viewer didn't hear so.
    proxy.state().lose_events = true;
    type_line(&viewer, "L4 taken");
    until_arrived("L4 taken");
    proxy.cut();
    type_line(&viewer, "L5 after");
    until_arrived("L5 after");

    // Twice in a row: once before the shim got it, once after.
    on(3);
    proxy.state().lose_input = true;
    type_line(&viewer, "L6 lost twice");
    proxy.until_sent(&InputEvent::Paste("L6 lost twice".into()));
    proxy.cut();
    on(4);
    proxy.state().lose_events = true;
    type_line(&viewer, "L7 taken");
    proxy.cut();
    until_arrived("L7 taken");

    // Wherever the cut happens to fall.
    let mut want = [
        "L1 connected",
        "L2 lost",
        "L3 cut off",
        "L4 taken",
        "L5 after",
    ]
    .map(str::to_owned)
    .to_vec();
    want.extend(["L6 lost twice".to_owned(), "L7 taken".to_owned()]);
    for n in 8..40 {
        want.push(format!("L{n}"));
        type_line(&viewer, want.last().unwrap());
        thread::sleep(Duration::from_millis(n % 5));
        proxy.cut();
        if n % 3 == 0 {
            thread::sleep(Duration::from_millis(60));
        }
    }
    until_arrived("L39");
    let ctrl_d = InputEvent::key(Key::Char("d".into()), Mods(Mods::CTRL), None);
    viewer.input(ctrl_d).unwrap();
    until(&viewer, "the exit", |v| {
        matches!(v.status(), Status::Exited { .. })
    });
    assert_eq!(arrived().lines().collect::<Vec<_>>(), want);
}

#[test]
fn paused_frames_hold_the_screen_but_not_input_or_the_last_frame() {
    let shell = Shell::start();
    let viewer = shell.open();
    ready(&viewer);
    until(&viewer, "the prompt", |v| {
        v.with_screen(|s| s.is_some_and(|s| s.row_text(0).starts_with("chasm$")))
    });
    let shows = |row: &str| {
        viewer.take_updates();
        viewer.with_screen(|s| s.is_some_and(|s| s.text().iter().any(|r| r == row)))
    };

    // Paused, input still runs, but its output isn't shown...
    viewer.set_frames(false).unwrap();
    type_line(&viewer, "echo paused-$((6*7))");
    thread::sleep(Duration::from_millis(500));
    assert!(!shows("paused-42"), "a paused viewer got a frame");
    // ...until frames start again, on the same connection.
    viewer.set_frames(true).unwrap();
    until_row(&viewer, "paused-42");

    // The run's last frame comes ahead of its exit, paused or not.
    viewer.set_frames(false).unwrap();
    type_line(&viewer, "echo last-$((2+3)); exit 4");
    until(&viewer, "the exit", |v| {
        matches!(v.status(), Status::Exited { .. })
    });
    assert!(shows("last-5"), "the last frame didn't come");
    assert_eq!(
        viewer.take_updates().status,
        Status::Exited {
            status: Some(4),
            signal: None
        }
    );
}

/// A viewer opened after the shim is gone reads how the child exited,
/// and the screen it left, from its run directory, instead of failing to
/// reach the shim.
#[test]
fn a_viewer_after_the_shim_is_gone_sees_the_exit() {
    let mut shell = Shell::start();
    let viewer = shell.open();
    ready(&viewer);
    type_line(&viewer, "echo left-$((6 * 7)); exit 37");
    until(&viewer, "the exit", |v| {
        matches!(v.status(), Status::Exited { .. })
    });
    drop(viewer);
    shell.shim.wait().unwrap();
    let started = Instant::now();
    let late = shell.open();
    until(&late, "the recorded exit", |v| {
        matches!(v.status(), Status::Exited { .. } | Status::Failed(_))
    });
    assert_eq!(
        late.status(),
        Status::Exited {
            status: Some(37),
            signal: None
        }
    );
    let rows = late.with_screen(|s| s.map(|s| s.text()).unwrap_or_default());
    assert!(rows.iter().any(|r| r == "left-42"), "{rows:#?}");
    assert!(started.elapsed() < chasm_client::terminal::OUTAGE_LIMIT);
}

#[test]
fn read_captures_screen_and_scrollback_without_disturbing_an_attached_viewer() {
    let mut shell = Shell::start();
    let viewer = shell.open();
    // Claim size unfocused first, then take focus ownership.
    viewer.resize(96, 20, 0, 0).ok();
    let (conn, _) = ready(&viewer);
    until(&viewer, "the prompt", |v| {
        v.with_screen(|s| s.is_some_and(|s| s.row_text(0).starts_with("chasm$")))
    });
    type_line(&viewer, "stty size");
    until_row(&viewer, "20 96");

    // Reading while the viewer holds an unfocused claim leaves size intact.
    let snap = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 0).unwrap();
    assert_eq!(snap.size, (96, 20));
    assert!(!snap.alt_screen);
    assert!(snap.plain_text().contains("20 96"), "{}", snap.plain_text());

    // Take focus ownership and track SIGWINCH in the shell.
    viewer.set_focus(true).unwrap();
    until(
        &viewer,
        "ownership",
        |v| matches!(v.status(), Status::Ready(a) if a.owned == Some(true)),
    );
    type_line(&viewer, "winch=0; trap 'winch=$((winch+1))' WINCH");
    type_line(
        &viewer,
        "i=1; while [ $i -le 1200 ]; do echo \"line-$i\"; i=$((i+1)); done",
    );
    until_row(&viewer, "line-1200");

    // Screen only (--lines 0).
    let screen_only =
        chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 0).unwrap();
    assert_eq!(screen_only.size, (96, 20));
    assert!(screen_only.scrollback.is_empty());
    assert!(
        screen_only.history_len >= 1180,
        "{}",
        screen_only.history_len
    );
    let screen_text = screen_only.plain_text();
    assert!(screen_text.contains("line-1200"), "{screen_text}");
    assert!(!screen_text.contains("line-1\n"), "{screen_text}");

    // Last 50 scrollback rows + screen.
    let tail = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 50).unwrap();
    assert_eq!(tail.scrollback.len(), 50);
    let tail_text = tail.plain_text();
    assert!(tail_text.contains("line-1150"), "{tail_text}");
    assert!(tail_text.contains("line-1200"), "{tail_text}");
    assert!(!tail_text.contains("line-100\n"), "{tail_text}");

    // Multi-page scrollback (> 1000 rows).
    let all = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 2000).unwrap();
    assert_eq!(all.scrollback.len() as u64, all.history_len);
    let all_text = all.plain_text();
    assert!(all_text.contains("line-1\n"), "{all_text}");
    assert!(all_text.contains("line-1200"), "{all_text}");
    // No duplicate lines across pages or the scrollback/viewport seam.
    let line_1000_count = all_text.lines().filter(|&l| l == "line-1000").count();
    assert_eq!(line_1000_count, 1);

    // The attached viewer kept its connection, ownership and size, and the
    // shell never received SIGWINCH.
    assert!(matches!(
        viewer.status(),
        Status::Ready(a) if a.conn == conn && a.owned == Some(true)
    ));
    type_line(&viewer, "echo \"winch=$winch size=$(stty size)\"");
    until_row(&viewer, "winch=0 size=20 96");

    // Soft-wrapped line spanning more than one row joins back into one line.
    let long = format!("wrap-{}-end", "x".repeat(120));
    type_line(&viewer, &format!("echo {long}"));
    until_row(&viewer, &long[96..]);
    let wrapped = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 20).unwrap();
    assert!(
        wrapped.plain_text().lines().any(|l| l == long),
        "{}",
        wrapped.plain_text()
    );

    // Alternate screen: only the visible alternate screen is returned.
    type_line(&viewer, r"printf '\033[?1049h\033[HALT-ONLY\n'");
    until_row(&viewer, "ALT-ONLY");
    let alt = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 200).unwrap();
    assert!(alt.alt_screen);
    assert!(alt.scrollback.is_empty());
    let alt_text = alt.plain_text();
    assert!(alt_text.contains("ALT-ONLY"), "{alt_text}");
    assert!(!alt_text.contains("line-1200"), "{alt_text}");
    type_line(&viewer, r"printf '\033[?1049l'");

    // Exited terminal: reads the saved last frame once the shim is gone.
    type_line(&viewer, "echo saved-final; exit 0");
    until(&viewer, "the exit", |v| {
        matches!(v.status(), Status::Exited { .. })
    });
    drop(viewer);
    shell.shim.wait().unwrap();
    let exited = chasm_client::terminal::read(shell.paths.clone(), terminal(), RUN, 200).unwrap();
    assert!(exited.scrollback.is_empty());
    assert!(
        exited.plain_text().contains("saved-final"),
        "{}",
        exited.plain_text()
    );
}
