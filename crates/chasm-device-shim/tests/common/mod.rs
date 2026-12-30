//! A shim process over a scripted device, and a client for it.

use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chasm_core::channel::{CHANNEL_ENV, Channel, ChannelPaths};
use chasm_device_protocol::journal::{Cursor, Entry, Item, JournalReader, Kinds, Record};
use chasm_device_protocol::run::{self, BackendIntent, INTENT, Intent, Limits, SHIM_LOG};
use chasm_device_protocol::*;
use chasm_device_shim::fake::{Effect, Rule, Script, What, When};
use chasm_run::session_dir;
use chasm_shim_protocol::framing::encode_cbor_generic;
use serde::Serialize;

pub const TIMEOUT: Duration = Duration::from_secs(20);
pub const FRAMES: &str = "fi.zendit.chasm.frames.5ec2e7";
/// The middle of the element `go`.
pub const GO: (f32, f32) = (50.0, 120.0);
const DEVICE: &str = "fake-1";
const RUN: &str = "run-1";

pub fn agent() -> Actor {
    Actor::Agent {
        session: "s1".into(),
        turn: None,
    }
}

pub fn touch(finger: u8, phase: TouchPhase, x: f32, y: f32) -> InputEvent {
    InputEvent::Touch {
        finger,
        phase,
        at: Point::new(x, y),
        edge: None,
    }
}

pub fn tap(id: u128, identifier: &str) -> Act {
    Act {
        id,
        actor: agent(),
        action: Action::Tap {
            target: Target::Match(Selector::identifier(identifier)),
            hold_ms: None,
        },
        expect: None,
        limit_ms: None,
        step: None,
    }
}

fn node(id: u64, identifier: &str, y: f32, traits: u32) -> Node {
    Node {
        element: ElementRef {
            id,
            class: "View".into(),
            identifier: Some(identifier.into()),
            label: None,
        },
        frame: Rect {
            x: 0.0,
            y,
            width: 100.0,
            height: 40.0,
        },
        traits: Traits(traits),
        ..Node::default()
    }
}

/// A form with a button, which a `busy` and a `done` screen may follow.
pub fn script() -> Script {
    let mut keyboard = node(4, "keyboard", 400.0, 0);
    keyboard.element.class = "Keyboard".into();
    let form = vec![
        node(1, "go", 100.0, Traits::BUTTON),
        node(2, "field", 200.0, Traits::TEXT_FIELD),
        node(3, "password", 300.0, Traits::TEXT_FIELD | Traits::SECURE),
        keyboard,
    ];
    Script {
        model: "Fake 1".into(),
        system: "fakeOS 1".into(),
        start_ns: 1_000_000_000,
        wall_ms: 1_700_000_000_000,
        frames: Some(FrameService {
            name: FRAMES.into(),
            version: 1,
        }),
        screens: [
            ("form".to_owned(), form),
            (
                "busy".to_owned(),
                vec![node(8, "spinner", 100.0, Traits::BUSY)],
            ),
            ("done".to_owned(), vec![node(9, "finished", 100.0, 0)]),
        ]
        .into(),
        start: "form".into(),
        ..Script::default()
    }
}

pub trait ScriptExt {
    fn rule<const N: usize>(&mut self, when: When, then: [(u64, What); N]);
}

impl ScriptExt for Script {
    fn rule<const N: usize>(&mut self, when: When, then: [(u64, What); N]) {
        let then = then
            .into_iter()
            .map(|(after_ms, what)| Effect { after_ms, what })
            .collect();
        self.rules.push(Rule { when, then });
    }
}

/// Holds a scripted device up until released or dropped.
pub struct HoldFile(tempfile::NamedTempFile);

impl HoldFile {
    pub fn new() -> Self {
        Self(tempfile::NamedTempFile::new().unwrap())
    }

    pub fn path(&self) -> PathBuf {
        self.0.path().to_owned()
    }

    pub fn release(self) {}
}

/// A message this build doesn't have.
#[derive(Serialize)]
pub enum FutureRequest {
    Fold { angle: u32 },
}

/// A run of a scripted device, on a channel of its own.
pub struct Run {
    tmp: tempfile::TempDir,
    channel: String,
    shim: Child,
}

impl Run {
    pub fn start(script: Script) -> Self {
        Self::start_with(script, Limits::default())
    }

    pub fn start_with(script: Script, limits: Limits) -> Self {
        Self::start_away(script, limits, run::user_away_ms())
    }

    /// Where the user may be away for so long before control lapses.
    pub fn start_away(script: Script, limits: Limits, user_away_ms: u64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let script_path = tmp.path().join("script.json");
        fs::write(&script_path, serde_json::to_vec(&script).unwrap()).unwrap();
        let backend = BackendIntent::Fake {
            script: script_path,
        };
        Self::start_on(backend, tmp, limits, user_away_ms)
    }

    /// Where nobody may use the device before chasmd says so.
    pub fn start_locked(script: Script) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let script_path = tmp.path().join("script.json");
        fs::write(&script_path, serde_json::to_vec(&script).unwrap()).unwrap();
        let backend = BackendIntent::Fake {
            script: script_path,
        };
        Self::begin(backend, tmp, Limits::default(), run::user_away_ms(), true)
    }

    /// On a device of any kind. `tmp` becomes the run's.
    pub fn start_on(
        backend: BackendIntent,
        tmp: tempfile::TempDir,
        limits: Limits,
        user_away_ms: u64,
    ) -> Self {
        Self::begin(backend, tmp, limits, user_away_ms, false)
    }

    fn begin(
        backend: BackendIntent,
        tmp: tempfile::TempDir,
        limits: Limits,
        user_away_ms: u64,
        locked: bool,
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let channel = format!("test-device-{}-{n}", std::process::id());
        let dir = tmp.path().join("run");
        chasm_core::os::private_dir().create(&dir).unwrap();
        let intent = Intent {
            device_id: DEVICE.into(),
            run_id: RUN.into(),
            channel: channel.clone(),
            backend,
            limits,
            user_away_ms,
            fresh: false,
            locked,
            about: Default::default(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
        let shim = command(&dir, &channel).spawn().unwrap();
        let mut run = Self { tmp, channel, shim };
        run.wait_socket();
        run
    }

    pub fn dir(&self) -> PathBuf {
        self.tmp.path().join("run")
    }

    pub fn command(&self) -> Command {
        command(&self.dir(), &self.channel)
    }

    pub fn pid(&self) -> i32 {
        self.shim.id() as i32
    }

    pub fn kill(&mut self) {
        self.shim.kill().unwrap();
        self.shim.wait().unwrap();
    }

    pub fn restart(&mut self) {
        self.shim = self.command().spawn().unwrap();
        self.wait_socket();
    }

    fn paths(&self) -> ChannelPaths {
        ChannelPaths::new(
            Channel::parse(&self.channel).unwrap(),
            &std::env::home_dir().unwrap(),
            // SAFETY: no preconditions.
            unsafe { libc::geteuid() },
        )
    }

    pub fn socket(&self) -> PathBuf {
        run::socket_path(&self.paths(), DEVICE, RUN).unwrap()
    }

    /// Where the shim's crash reports go.
    pub fn crashes_dir(&self) -> PathBuf {
        self.paths().crashes_dir()
    }

    /// Waits until a connection is accepted: a killed shim's socket file is
    /// still there.
    fn wait_socket(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        while UnixStream::connect(self.socket()).is_err() {
            if let Some(status) = self.shim.try_wait().unwrap() {
                panic!("shim exited with {status}: {}", self.log());
            }
            assert!(Instant::now() < deadline, "no socket: {}", self.log());
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn wait_exit(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.shim.try_wait().unwrap() {
                assert!(status.success(), "{status}: {}", self.log());
                return;
            }
            assert!(Instant::now() < deadline, "shim still running");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir().join(SHIM_LOG)).unwrap_or_default()
    }

    pub fn hello(&self, role: Role, epoch: u64) -> Hello {
        Hello {
            protocol: PROTOCOL,
            channel: self.channel.clone(),
            role,
            epoch,
            device_id: DEVICE.into(),
            run_id: RUN.into(),
            features: Features::ALL,
        }
    }

    pub fn dial(&self, first: &Request) -> Client {
        let stream = UnixStream::connect(self.socket()).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut client = Client {
            reader: BufReader::new(stream.try_clone().unwrap()),
            stream,
        };
        client.send(first);
        client
    }

    pub fn connect(&self, role: Role, epoch: u64) -> (Client, Welcome) {
        let mut client = self.dial(&Request::Hello(self.hello(role, epoch)));
        match client.event() {
            Event::Welcome(welcome) => (client, *welcome),
            other => panic!("{other:?}"),
        }
    }

    /// The state new clients are told, once it is `ready`.
    pub fn wait_state(&self, ready: impl Fn(&DeviceState) -> bool) -> DeviceState {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let state = self.connect(Role::Viewer, 0).1.state;
            if ready(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "{state:#?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn records(&self) -> Vec<Record> {
        let dir = self.dir().join(run::JOURNAL_DIR);
        let mut reader = JournalReader::open(&dir, Cursor::Start).unwrap();
        std::iter::from_fn(|| reader.read_next().unwrap())
            .map(|item| match item {
                Item::Record(record) => *record,
                Item::Gap(gap) => panic!("{gap:?}"),
            })
            .collect()
    }

    pub fn entries(&self, kinds: Kinds) -> Vec<Entry> {
        self.records()
            .into_iter()
            .filter(|r| r.kind.intersects(kinds))
            .map(|r| r.entry)
            .collect()
    }

    pub fn wait_entries(&self, ready: impl Fn(&[Entry]) -> bool) -> Vec<Entry> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let entries = self.entries(Kinds::ALL);
            if ready(&entries) {
                return entries;
            }
            assert!(Instant::now() < deadline, "{entries:#?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until action `id` has sent the device something.
    pub fn wait_input(&self, id: u128) {
        self.wait_entries(|entries| {
            entries
                .iter()
                .any(|e| matches!(e, Entry::Input { action, .. } if *action == Some(id)))
        });
    }

    pub fn touches(&self) -> Vec<(Actor, TouchPhase)> {
        self.entries(Kinds::INPUT)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Input {
                    actor,
                    event: InputEvent::Touch { phase, .. },
                    ..
                } => Some((actor, phase)),
                _ => None,
            })
            .collect()
    }

    /// Every file of the run.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut dirs = vec![self.dir()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files
    }
}

fn command(dir: &std::path::Path, channel: &str) -> Command {
    let mut command = chasm_fake::locate::channel_command(chasm_fake::locate::own_bin(
        "CHASM_TEST_DEVICE_SHIM_BIN",
        env!("CARGO_BIN_EXE_chasm-device-shim"),
    ));
    command
        .env(CHANNEL_ENV, channel)
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(dir.with_extension("stderr")).unwrap());
    command
}

impl Drop for Run {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("shim.log:\n{}", self.log());
        }
        let _ = self.shim.kill();
        let _ = self.shim.wait();
        chasm_fake::locate::remove_channel(&self.channel);
    }
}

pub struct Client {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Client {
    pub fn send(&mut self, request: &Request) {
        write_gated(&mut self.stream, Features::ALL, request).unwrap();
    }

    pub fn try_send(&mut self, request: &Request) -> bool {
        write_gated(&mut self.stream, Features::ALL, request).is_ok()
    }

    pub fn send_raw(&mut self, message: &impl Serialize) {
        self.stream
            .write_all(&encode_cbor_generic(message).unwrap())
            .unwrap();
        self.stream.flush().unwrap();
    }

    pub fn input(&mut self, event: InputEvent) {
        self.send(&Request::Input {
            actor: Actor::User,
            event,
        });
    }

    /// The user touches the device, away from any element.
    pub fn touch(&mut self) {
        self.input(touch(0, TouchPhase::Down, 1.0, 1.0));
        self.input(touch(0, TouchPhase::Up, 1.0, 1.0));
    }

    /// The next event, or `None` once the shim closed the connection.
    pub fn next(&mut self) -> Option<Event> {
        read_msg(&mut self.reader).ok().flatten()
    }

    pub fn event(&mut self) -> Event {
        self.next().expect("the connection is open")
    }

    /// Passes over events until `pick` takes one.
    pub fn wait<T>(&mut self, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        loop {
            if let Some(picked) = pick(self.event()) {
                return picked;
            }
        }
    }

    pub fn refusal(&mut self) -> (Refusal, String) {
        self.wait(|e| match e {
            Event::Refused { reason, detail, .. } => Some((reason, detail)),
            _ => None,
        })
    }

    pub fn state(&mut self, ready: impl Fn(&DeviceState) -> bool) -> DeviceState {
        self.wait(|e| match e {
            Event::State(state) if ready(&state) => Some(*state),
            _ => None,
        })
    }

    pub fn result(&mut self, id: u128) -> ActionResult {
        self.wait(|e| match e {
            Event::ActDone { id: done, result } if done == id => Some(*result),
            Event::Refused {
                reason,
                detail,
                request: Some(RequestId::Act(refused)),
            } if refused == id => panic!("{reason:?}: {detail}"),
            _ => None,
        })
    }

    pub fn act(&mut self, act: Act) -> ActionResult {
        let id = act.id;
        self.send(&Request::Act(Box::new(act)));
        self.result(id)
    }

    pub fn closed(&mut self) -> bool {
        while self.next().is_some() {}
        self.stream.shutdown(Shutdown::Both).is_ok() || self.next().is_none()
    }
}

/// Acts once the driver is done with an action that ended before it.
pub fn retry_busy(daemon: &mut Client, act: Act) -> ActionResult {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        daemon.send(&Request::Act(Box::new(act.clone())));
        let answer = daemon.wait(|e| match e {
            Event::ActDone { id, result } if id == act.id => Some(Ok(*result)),
            Event::Refused {
                reason,
                request: Some(RequestId::Act(id)),
                ..
            } if id == act.id => Some(Err(reason)),
            _ => None,
        });
        match answer {
            Ok(result) => return result,
            Err(reason) => assert_eq!(reason, Refusal::Busy),
        }
        assert!(Instant::now() < deadline, "still busy");
        thread::sleep(Duration::from_millis(5));
    }
}
