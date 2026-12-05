//! Runs `chasm-shim --pty` over a real shell, and over this test binary as a
//! scripted terminal program, and talks to it as the UI and chasmd would.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_run::session_dir::{self, CHILD, ChildInfo, EXIT, ExitInfo, INTENT, Intent, SHIM_LOG};
use chasm_shim_protocol::{
    Effect, Event, Features, InputEvent, Key, KeyKind, Meta, Mods, PROTOCOL, Refusal, Request, Rgb,
    Role, Screen, ShimKind, read_msg, write_msg,
};
use serde::{Deserialize, Serialize};

const TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_ID: &str = "01JF0TESTPTYSESSION00000A";
const CLIENT_ENV: &str = "CHASM_PTY_TEST_CLIENT";
const SCRIPT_ENV: &str = "CHASM_PTY_TEST_SCRIPT";
const KIND: ShimKind = ShimKind::Pty;

/// A PTY shim running in a fresh session directory on its own channel.
struct Session {
    tmp: tempfile::TempDir,
    channel: String,
    socket: PathBuf,
    shim: Child,
}

impl Session {
    fn start(argv: Vec<String>, env: BTreeMap<String, String>, size: (u16, u16)) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let channel = format!("test-pty-{}-{n}", std::process::id());
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        fs::create_dir(&dir).unwrap();
        let run_id = format!("{SESSION_ID}:{channel}");
        let intent = Intent {
            session_id: SESSION_ID.into(),
            run_id: run_id.clone(),
            kind: KIND,
            run_token: session_dir::new_run_token().unwrap(),
            channel: channel.clone(),
            argv,
            cwd: Some(tmp.path().to_owned()),
            env,
            size: Some(size),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        let paths = ChannelPaths::new(
            Channel::parse(&channel).unwrap(),
            &std::env::home_dir().unwrap(),
            // SAFETY: no preconditions.
            unsafe { libc::geteuid() },
        );
        let socket = paths.shim_socket_path(SESSION_ID, &run_id).unwrap();
        let shim = Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
            .arg("--pty")
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(tmp.path().join("shim.stderr")).unwrap())
            .spawn()
            .unwrap();
        let mut session = Self {
            tmp,
            channel,
            socket,
            shim,
        };
        let deadline = Instant::now() + TIMEOUT;
        let viewer = hello(&session.channel, Role::Viewer, false);
        while !serving(&session.socket, &viewer) {
            if let Some(status) = session.shim.try_wait().unwrap() {
                panic!("shim exited with {status}: {}", session.stderr());
            }
            assert!(Instant::now() < deadline, "no socket: {}", session.stderr());
            std::thread::sleep(Duration::from_millis(20));
        }
        session
    }

    /// `/bin/sh` with a fixed prompt and no startup files.
    fn shell() -> Self {
        let env = BTreeMap::from([
            ("PS1".to_owned(), "chasm$ ".to_owned()),
            ("ENV".to_owned(), String::new()),
            ("HISTFILE".to_owned(), "/dev/null".to_owned()),
        ]);
        Self::start(vec!["/bin/sh".into()], env, (80, 24))
    }

    fn dir(&self) -> PathBuf {
        self.tmp.path().join("session")
    }

    fn stderr(&self) -> String {
        let read = |path: PathBuf| fs::read_to_string(path).unwrap_or_default();
        read(self.tmp.path().join("shim.stderr")) + &read(self.dir().join(SHIM_LOG))
    }

    fn child(&self) -> ChildInfo {
        session_dir::read_json(&self.dir(), CHILD).unwrap().unwrap()
    }

    fn connect(&self, role: Role, frames: bool) -> Client {
        Client::connect(&self.socket, &hello(&self.channel, role, frames))
    }

    fn wait_exit(&mut self) -> ExitInfo {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.shim.try_wait().unwrap() {
                assert!(status.success(), "shim: {status}: {}", self.stderr());
                return session_dir::read_json(&self.dir(), EXIT).unwrap().unwrap();
            }
            assert!(Instant::now() < deadline, "shim still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if std::thread::panicking() {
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
        if let Some(channel_dir) = self.socket.parent().and_then(Path::parent) {
            let _ = fs::remove_dir_all(channel_dir);
        }
    }
}

/// Whether the shim at `socket` answers `hello`. A shim serves only once its
/// child has exec'd; `child.json` is written before that.
fn serving(socket: &Path, hello: &Request) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    write_msg(&mut stream, hello).is_ok()
        && matches!(
            read_msg(&mut BufReader::new(&stream)),
            Ok(Some(Event::HelloAck { .. }))
        )
}

fn hello(channel: &str, role: Role, frames: bool) -> Request {
    Request::Hello {
        protocol: PROTOCOL,
        channel: channel.into(),
        epoch: 1,
        role,
        frames,
        session_id: Some(SESSION_ID.into()),
        run_id: None,
        features: Features::ALL,
    }
}

struct Client {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    screen: Option<Screen>,
    /// Every event other than frames, in order.
    events: Vec<Event>,
    frames: usize,
    /// What the shim acknowledged.
    features: Features,
}

impl Client {
    fn connect(socket: &Path, hello: &Request) -> Self {
        let stream = UnixStream::connect(socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut client = Self {
            reader: BufReader::new(stream.try_clone().unwrap()),
            stream,
            screen: None,
            events: Vec::new(),
            frames: 0,
            features: Features::EMPTY,
        };
        client.send(hello);
        let ack = client.next().expect("HelloAck");
        let Event::HelloAck {
            kind: ShimKind::Pty,
            features,
            ..
        } = ack
        else {
            panic!("{ack:?}");
        };
        client.features = features;
        client
    }

    fn send(&mut self, request: &Request) {
        write_msg(&mut self.stream, request).unwrap();
    }

    fn key(&mut self, key: Key) {
        self.send(&Request::Input(InputEvent::key(key, Mods::default(), None)));
    }

    fn type_line(&mut self, line: &str) {
        for c in line.chars() {
            self.key(Key::Char(c.to_string()));
        }
        self.key(Key::Enter);
    }

    /// The next event, applying frames to the screen. `None` once the shim
    /// closes the connection.
    fn next(&mut self) -> Option<Event> {
        let event = match read_msg(&mut self.reader) {
            Ok(event) => event?,
            Err(chasm_shim_protocol::Error::Io(e))
                if e.kind() == std::io::ErrorKind::ConnectionReset =>
            {
                return None;
            }
            Err(e) => panic!(
                "reading an event: {e}; screen: {:#?}",
                self.screen.as_ref().map(Screen::text)
            ),
        };
        if let Event::Frame(frame) = &event {
            self.frames += 1;
            match &mut self.screen {
                Some(screen) => screen.apply(frame).expect("frames follow each other"),
                None => self.screen = Screen::from_full(frame),
            }
        } else {
            self.events.push(event.clone());
        }
        Some(event)
    }

    /// Reads events until the screen shows a row satisfying `row`.
    fn until_row(&mut self, what: &str, row: impl Fn(&str) -> bool) -> String {
        loop {
            if let Some(screen) = &self.screen
                && let Some(found) = screen.text().into_iter().find(|r| row(r))
            {
                return found;
            }
            let shown = self.screen.as_ref().map(Screen::text);
            self.next()
                .unwrap_or_else(|| panic!("closed before {what}: {shown:#?}"));
        }
    }

    fn effects(&self) -> Vec<&Effect> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Effect(effect) => Some(effect),
                _ => None,
            })
            .collect()
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn viewer_input_reaches_the_shell_and_it_survives_a_killed_client() {
    let mut session = Session::shell();
    let mut viewer = session.connect(Role::Viewer, true);
    viewer.until_row("the prompt", |r| r.starts_with("chasm$"));
    // The arithmetic shows the shell ran the line, not just echoed it.
    viewer.type_line("echo hi-$((6*7))");
    viewer.until_row("the echo", |r| r == "hi-42");

    // A client process killed mid-session takes nothing down with it.
    let mut killed = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "client_process", "--ignored"])
        .env(
            CLIENT_ENV,
            format!("{}\n{}", session.socket.display(), session.channel),
        )
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    viewer.until_row("the killed client's input", |r| r == "from-killed");
    killed.kill().unwrap();
    killed.wait().unwrap();
    drop(viewer);
    assert!(alive(session.child().pid), "{}", session.stderr());

    // A new client gets the screen as it is, then keeps going.
    let mut viewer = session.connect(Role::Viewer, true);
    viewer.until_row("the earlier output", |r| r == "hi-42");
    viewer.send(&Request::Resize {
        cols: 100,
        rows: 30,
        cell_width: 0,
        cell_height: 0,
    });
    viewer.type_line("stty size");
    viewer.until_row("the new size", |r| r == "30 100");
    viewer.type_line("seq 1 60");
    viewer.until_row("the last line", |r| r == "60");
    let screen = viewer.screen.clone().unwrap();
    assert_eq!(screen.size, (100, 30));

    // Scrollback by absolute line number covers what scrolled off.
    viewer.send(&Request::GetRows {
        from_abs_line: 0,
        count: 1000,
    });
    let rows = loop {
        match viewer.next().expect("Rows") {
            Event::Rows {
                from_abs_line,
                evicted_before,
                rows,
                ..
            } => break (from_abs_line, evicted_before, rows),
            _ => continue,
        }
    };
    let (from, evicted_before, rows) = rows;
    assert_eq!(from, evicted_before);
    let text: Vec<String> = rows
        .iter()
        .map(|r| {
            r.cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    for n in ["1", "30", "60"] {
        assert!(text.iter().any(|r| r == n), "{n} missing from {text:#?}");
    }
    let history_start = viewer.screen.as_ref().unwrap().history_start;
    assert_eq!(history_start, evicted_before);

    viewer.type_line("exit 3");
    while viewer.next().is_some() {}
    assert!(
        viewer.events.iter().any(|e| matches!(
            e,
            Event::Exited {
                status: Some(3),
                ..
            }
        )),
        "{:?}",
        viewer.events
    );
    let exit = session.wait_exit();
    assert_eq!(exit.status, Some(3));
}

/// Run by the test above: connects as a viewer, types a line and waits to
/// be killed.
#[test]
#[ignore = "a helper process for another test"]
fn client_process() {
    let Ok(spec) = std::env::var(CLIENT_ENV) else {
        return;
    };
    let (socket, channel) = spec.split_once('\n').unwrap();
    let mut client = Client::connect(Path::new(socket), &hello(channel, Role::Viewer, true));
    client.type_line("echo from-killed");
    loop {
        if client.next().is_none() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
}

#[test]
fn shim_answers_queries_and_effects_reach_only_attached_clients() {
    let argv = vec![
        std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        "--exact".into(),
        "vt_script".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let env = BTreeMap::from([(SCRIPT_ENV.to_owned(), "1".to_owned())]);
    let mut session = Session::start(argv, env, (200, 30));
    let mut first = session.connect(Role::Viewer, true);
    let bg = Rgb {
        r: 0x12,
        g: 0x34,
        b: 0x56,
    };
    first.send(&Request::Input(InputEvent::Theme {
        fg: Rgb::default(),
        bg,
        cursor: Rgb::default(),
    }));
    first.until_row("the script", |r| r == "WAITING");
    first.key(Key::Char("x".into()));
    let replies = first.until_row("the replies", |r| r.starts_with("REPLIES"));
    for reply in [
        r"\u{1b}[3;1R",
        r"\u{1b}[?6c",
        r"\u{1b}]11;rgb:1212/3434/5656\u{7}",
        r"\u{1b}[?1u",
    ] {
        assert!(replies.contains(reply), "{reply} missing from {replies}");
    }
    first.until_row("the effects", |r| r == "EFFECTS-DONE");
    assert_eq!(
        first.effects(),
        [
            &Effect::Bell,
            &Effect::Clipboard("hi".into()),
            &Effect::Notify {
                title: String::new(),
                body: "note".into()
            }
        ]
    );

    // Later clients get the screen and the title, never the effects.
    let mut later = session.connect(Role::Viewer, true);
    let mut chasmd = session.connect(Role::Controller, false);
    later.until_row("the effects line", |r| r == "EFFECTS-DONE");
    later.key(Key::Char("y".into()));
    later.until_row("the second key", |r| r == "SECOND-KEY");
    later.key(Key::Char("z".into()));
    for client in [&mut first, &mut later, &mut chasmd] {
        while client.next().is_some() {}
        assert!(
            matches!(
                client.events.last(),
                Some(Event::Exited {
                    status: Some(0),
                    ..
                })
            ),
            "{:?}",
            client.events
        );
    }
    assert!(later.effects().is_empty(), "{:?}", later.events);
    assert!(chasmd.effects().is_empty(), "{:?}", chasmd.events);
    assert_eq!(chasmd.frames, 0);
    assert!(
        chasmd
            .events
            .contains(&Event::Meta(Meta::Title("vt-script".into()))),
        "{:?}",
        chasmd.events
    );
    session.wait_exit();
}

/// Run on the shim's PTY by the test above: puts the terminal in raw mode,
/// asks it questions, prints the answers, then rings, copies and notifies.
#[test]
#[ignore = "a terminal program for another test"]
fn vt_script() {
    if std::env::var(SCRIPT_ENV).is_err() {
        return;
    }
    // SAFETY: fd 0 is the PTY; `raw` is a valid termios.
    unsafe {
        let mut raw = std::mem::zeroed::<libc::termios>();
        assert_eq!(libc::tcgetattr(0, &mut raw), 0);
        libc::cfmakeraw(&mut raw);
        assert_eq!(libc::tcsetattr(0, libc::TCSANOW, &raw), 0);
    }
    let mut out = std::io::stdout().lock();
    let mut input = std::io::stdin().lock();
    let mut key = || {
        let mut byte = [0; 1];
        input.read_exact(&mut byte).unwrap();
        byte[0]
    };
    // A blank line clears the harness's own output from row 0.
    out.write_all(b"\x1b[2J\x1b[HWAITING\r\n").unwrap();
    out.flush().unwrap();
    key();
    out.write_all(b"\x1b[3;1H\x1b[6n\x1b[c\x1b]11;?\x07\x1b[>1u\x1b[?u")
        .unwrap();
    out.flush().unwrap();
    let mut replies = Vec::new();
    while !replies.ends_with(b"\x1b[?1u") {
        replies.push(key());
    }
    let replies = String::from_utf8(replies).unwrap();
    write!(out, "\x1b[5;1HREPLIES {replies:?}\r\n").unwrap();
    out.write_all(b"\x07\x1b]52;c;aGk=\x07\x1b]9;note\x07\x1b]0;vt-script\x07EFFECTS-DONE\r\n")
        .unwrap();
    out.flush().unwrap();
    key();
    out.write_all(b"SECOND-KEY\r\n").unwrap();
    out.flush().unwrap();
    key();
    std::process::exit(0);
}

/// `Hello` and `HelloAck` as a client from before feature negotiation
/// encodes and decodes them.
#[derive(Serialize)]
enum LegacyRequest {
    Hello {
        protocol: u16,
        channel: String,
        epoch: u64,
        role: Role,
        frames: bool,
        session_id: Option<String>,
        run_id: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
enum LegacyEvent {
    HelloAck { kind: ShimKind, child_pid: i32 },
}

#[test]
fn shim_negotiates_only_features_it_implements() {
    let session = Session::shell();

    // A controller from before negotiation attaches as before.
    let mut stream = UnixStream::connect(&session.socket).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let legacy = LegacyRequest::Hello {
        protocol: PROTOCOL,
        channel: session.channel.clone(),
        epoch: 1,
        role: Role::Controller,
        frames: false,
        session_id: Some(SESSION_ID.into()),
        run_id: None,
    };
    write_msg(&mut stream, &legacy).unwrap();
    let ack: LegacyEvent = read_msg(&mut BufReader::new(&stream)).unwrap().unwrap();
    let LegacyEvent::HelloAck { kind, child_pid } = ack;
    assert_eq!((kind, child_pid), (ShimKind::Pty, session.child().pid));

    // A viewer offering every feature gets none this shim lacks, and input
    // needing one is refused without reaching the shell.
    let mut viewer = session.connect(Role::Viewer, true);
    assert_eq!(viewer.features, Features::EMPTY);
    viewer.until_row("the prompt", |r| r.starts_with("chasm$"));
    viewer.send(&Request::Input(InputEvent::ImeCommit {
        text: "echo ime".into(),
    }));
    viewer.send(&Request::Input(InputEvent::Key {
        key: Key::Char("x".into()),
        mods: Mods::default(),
        text: Some("x".into()),
        kind: KeyKind::Release,
        shifted_key: None,
        base_layout_key: None,
    }));
    for _ in 0..2 {
        let refusal = loop {
            match viewer.next().expect("Refused") {
                Event::Refused { reason, .. } => break reason,
                _ => continue,
            }
        };
        assert_eq!(refusal, Refusal::Unsupported);
    }
    viewer.type_line("echo after-$((1+1))");
    viewer.until_row("the echo", |r| r == "after-2");
    let typed = viewer.screen.as_ref().unwrap().text();
    assert!(
        typed
            .iter()
            .all(|r| !r.contains("xecho") && !r.contains("ime")),
        "refused input reached the shell: {typed:#?}"
    );
}
