//! An agent looks at and acts on its worktree's device, through chasmd and
//! a real shim that follows a script.

use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chasm_client::{TopicHandle, View};
use chasm_device_protocol::journal::{Cursor, Entry, Item, JournalReader};
use chasm_device_protocol::{
    Actor, Appearance, Doing, Event, Features, Hello, InputEvent, Point, Refusal, Request, Role,
    Side, StepPart, TouchPhase, read_msg, run, write_gated,
};
use chasm_model::{SessionId, TurnState};
use chasm_protocol::{
    Action, DeviceAppearance, DeviceCall, DeviceCommand, DeviceExpect, DeviceInput, DeviceLink,
    DeviceOutcome, DevicePermission, DevicePhase, DeviceReport, DeviceRow, DeviceSetting,
    DeviceSide, DeviceStep, DeviceText, DeviceUse, DeviceVerb, Topic, ctl,
};
use serde_json::{Value, json};

use crate::devices::pretend;
use crate::moves::{send, session, story, to_path};
use crate::support::app::App;
use crate::support::wait_until;
use crate::worktrees::{Fixture, created, done, mid_turn};

fn node(id: u32, kind: &str, name: &str, label: &str, y: i32, traits: u32) -> Value {
    json!({
        "id": id, "class": "V", "kind": kind, "identifier": name, "label": label,
        "frame": {"x": 0.0, "y": f64::from(y), "width": 400.0, "height": 40.0}, "traits": traits,
    })
}

fn rule(when: Value, then: &[Value]) -> Value {
    json!({"when": when, "then": then})
}

/// A login, then a list of which the last row is further down.
fn app_script() -> Value {
    let show = |s: &str| json!({"what": {"Show": s}});
    let error = json!({"what": {"Log": {
        "level": "Error", "process": "App", "message": "token hunter2horse is\u{1b}[31m stale",
    }}});
    let list = |rows: &[&str], base: u32| {
        let mut nodes = vec![
            node(20, "Text", "title", "Inbox", 60, 0),
            node(21, "Table", "list", "", 100, 1 << 7),
        ];
        nodes[1]["frame"]["height"] = json!(600.0);
        for (i, row) in rows.iter().enumerate() {
            let i = i as u32;
            nodes.push(node(base + i, "Cell", row, row, 100 + 40 * i as i32, 0));
        }
        nodes
    };
    json!({
        "model": "iPhone 18", "system": "iOS 27.3", "start": "login",
        "screen": {"width": 400.0, "height": 800.0, "scale": 3.0},
        "screens": {
            "login": [
                node(1, "Text", "welcome", "Welcome to your Inbox", 60, 0),
                node(2, "TextField", "token", "Token", 100, 1 << 1),
                node(3, "Button", "signin", "Sign in", 160, 1),
                node(4, "Button", "help", "Help", 220, 1),
            ],
            "list": list(&["Ada", "Ben"], 30),
            "more": list(&["Cem", "Zoë"], 40),
        },
        "rules": [
            rule(json!({"Tap": "signin"}), &[error, show("list")]),
            rule(json!({"Drag": {"on": "list", "to": "Top"}}), &[show("more")]),
        ],
    })
}

struct World {
    pub fx: Fixture,
    pub app: App,
    devices: TopicHandle,
    pub agent: SessionId,
}

impl World {
    fn new() -> Self {
        Self::with(&["### respond"; 4])
    }

    fn with(scripts: &[&str]) -> Self {
        Self::showing(&app_script(), scripts)
    }

    fn showing(shown: &Value, scripts: &[&str]) -> Self {
        let mut fx = Fixture::with_scripts(30_000, scripts);
        (fx.live.os_vars).push(("CHASM_DEVICE_AWAY_MS", "300".into()));
        pretend(&mut fx.live, Some("enabled: true"), &shown.to_string());
        let mut app = App::new(&fx.live);
        let devices = app.subscribe(Topic::Devices {});
        let agent = session(&fx, &mut app);
        let mut world = Self {
            fx,
            app,
            devices,
            agent,
        };
        world.open();
        world
    }

    fn command(&mut self, from: Option<SessionId>, command: DeviceCommand) {
        let worktree = self.row().map(|r| r.worktree);
        done(&self.app.act(Action::Device(DeviceCall {
            worktree: worktree.filter(|_| from.is_none()),
            from,
            command,
        })));
    }

    fn open(&mut self) {
        self.command(Some(self.agent), DeviceCommand::Open { base: None });
        self.wait("the device", |r| {
            let link = r.run.as_ref().map(|r| &r.link);
            r.phase == DevicePhase::Ready {} && link == Some(&DeviceLink::Connected {})
        });
    }

    fn row(&self) -> Option<DeviceRow> {
        match &self.app.store.get(self.devices)?.view {
            View::Devices(devices) => devices.devices.first().cloned(),
            _ => None,
        }
    }

    fn wait(&mut self, what: &str, ready: impl Fn(&DeviceRow) -> bool) -> DeviceRow {
        let devices = self.devices;
        self.app.wait(what, |app| {
            matches!(&app.store.get(devices).unwrap().view,
                View::Devices(d) if d.devices.first().is_some_and(&ready))
        });
        self.row().unwrap()
    }

    fn ask(&self, verb: DeviceVerb) -> DeviceReport {
        let request = ctl::Request::Device(Box::new(DeviceUse {
            worktree: None,
            from: Some(self.agent),
            by_hand: false,
            verb,
        }));
        match self.fx.live.ctl(request) {
            ctl::Response::Device(report) => *report,
            other => panic!("{other:?}"),
        }
    }

    fn look(&self) -> DeviceReport {
        self.ask(DeviceVerb::Look {
            of: None,
            all: false,
            source: false,
        })
    }

    fn act(&self, input: DeviceInput, expect: Option<&str>) -> DeviceReport {
        self.ask(DeviceVerb::Act {
            input,
            expect: expect.map(|t| DeviceExpect::Appears(t.into())),
            limit_ms: Some(2000),
        })
    }

    fn tap(&self, on: &str, expect: Option<&str>) -> DeviceReport {
        let on = on.to_owned();
        self.act(
            DeviceInput::Tap {
                on,
                hold_ms: None,
                twice: false,
            },
            expect,
        )
    }

    fn run_dir(&self) -> PathBuf {
        let row = self.row().unwrap();
        run::run_dir(&self.fx.live.env.paths, &row.id, &row.run.unwrap().id).unwrap()
    }

    /// The app's connection, by which the user touches the device.
    fn user(&self) -> (UnixStream, BufReader<UnixStream>) {
        let row = self.row().unwrap();
        let run = row.run.unwrap().id;
        let paths = &self.fx.live.env.paths;
        let socket = run::socket_path(paths, &row.id, &run).unwrap();
        let mut stream = UnixStream::connect(socket).unwrap();
        let hello = Request::Hello(Hello {
            protocol: chasm_device_protocol::PROTOCOL,
            channel: paths.channel.to_string(),
            role: Role::Viewer,
            epoch: 0,
            device_id: row.id,
            run_id: run,
            features: Features::EMPTY,
        });
        write_gated(&mut stream, Features::EMPTY, &hello).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let welcome = read_msg::<Event>(&mut reader).unwrap();
        assert!(matches!(welcome, Some(Event::Welcome(_))), "{welcome:?}");
        let show = Request::Show { visible: true };
        write_gated(&mut stream, Features::EMPTY, &show).unwrap();
        (stream, reader)
    }
}

/// The user touches the device, away from any element.
fn touch(user: &mut UnixStream) {
    for phase in [TouchPhase::Down, TouchPhase::Up] {
        let event = InputEvent::Touch {
            finger: 0,
            phase,
            at: Point::new(1.0, 1.0),
            edge: None,
        };
        let actor = Actor::User;
        write_gated(user, Features::EMPTY, &Request::Input { actor, event }).unwrap();
    }
}

/// Whether the user has control.
fn in_control(r: &DeviceRow) -> bool {
    let control = r.run.as_ref().and_then(|r| r.control.clone());
    control == Some(chasm_protocol::DeviceControl::User {})
}

fn ids(report: &DeviceReport) -> Vec<&str> {
    let screen = report.screen.as_ref().expect("a screen");
    screen.elements.iter().map(|e| e.id.as_str()).collect()
}

fn files(dir: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            all.extend(files(&entry.path()));
        } else if entry.file_type().unwrap().is_file() {
            all.extend(fs::read(entry.path()).unwrap());
        }
    }
    all
}

#[test]
fn an_agent_logs_in_and_finds_a_row_without_its_secret_being_told() {
    let w = World::new();
    // A reference it was never shown touches nothing.
    let unseen = w.tap("e3", None);
    assert_eq!(unseen.outcome, DeviceOutcome::NotDone, "{unseen:?}");
    assert_eq!(ids(&unseen), ["e1", "e2", "e3", "e4"]);

    let secret = "hunter2horse";
    let typed = w.act(
        DeviceInput::Type {
            into: "token".into(),
            text: DeviceText(secret.into()),
            append: false,
            secret: true,
        },
        None,
    );
    assert_eq!(typed.outcome, DeviceOutcome::Done, "{typed:?}");
    let changed = &typed.changes.as_ref().unwrap().changed;
    assert_eq!(changed[0].id, "e2");

    // "Inbox" is on the screen before; the title that comes is news.
    let tapped = w.tap("sign in", Some("inbox"));
    assert_eq!(tapped.outcome, DeviceOutcome::Done, "{tapped:?}");
    assert_eq!(tapped.expected.as_ref().unwrap().held, Some(true));
    assert_eq!(ids(&tapped), ["e20", "e21", "e30", "e31"]);
    assert_eq!(tapped.errors.len(), 1);
    assert!(tapped.errors[0].contains("stale"), "{:?}", tapped.errors);
    assert!(!tapped.errors[0].contains('\u{1b}'));

    let logs = w.ask(DeviceVerb::Logs {
        since: None,
        find: Some("TOKEN".into()),
        lines: 10,
    });
    assert_eq!(logs.logs.as_ref().unwrap().lines.len(), 1, "{logs:?}");

    let scrolled = w.act(
        DeviceInput::Scroll {
            to: DeviceSide::Down,
            on: None,
            until: Some("zoë".into()),
        },
        None,
    );
    assert_eq!(scrolled.outcome, DeviceOutcome::Done, "{scrolled:?}");

    // What scrolled away isn't tapped where it was.
    let gone = w.tap("e30", None);
    assert_eq!(gone.outcome, DeviceOutcome::NotDone, "{gone:?}");
    // Nothing answers this one, and nothing new says so either.
    let nothing = w.tap("Zoë", Some("zoë"));
    assert_eq!(nothing.outcome, DeviceOutcome::Unmet, "{nothing:?}");
    let nothing = w.tap("Zoë", None);
    assert_eq!(nothing.outcome, DeviceOutcome::Unsure, "{nothing:?}");

    for told in [&typed, &tapped, &logs, &scrolled] {
        assert!(!format!("{told:?}").contains(secret), "{told:?}");
    }
    let kept = files(&w.run_dir());
    let has = |text: &str| kept.windows(text.len()).any(|k| k == text.as_bytes());
    assert!(has("Sign in"));
    assert!(!has(secret));
    assert!(has(&w.agent.to_string()), "who acted is recorded");
}

#[test]
fn a_secret_where_a_text_is_cut_leaves_no_beginning() {
    let mut script = app_script();
    // A label is told to 120 characters, or to 2000 by itself.
    let label = |chars: usize| format!("{} hunter2horse", "x".repeat(chars - 5));
    script["screens"]["login"][0]["label"] = json!(label(120));
    script["screens"]["login"][3]["label"] = json!(label(2000));
    let w = World::showing(&script, &["### respond"]);
    let typed = w.act(
        DeviceInput::Type {
            into: "token".into(),
            text: DeviceText("hunter2horse".into()),
            append: false,
            secret: true,
        },
        None,
    );
    assert_eq!(typed.outcome, DeviceOutcome::Done, "{typed:?}");
    let look = |of: Option<&str>, all| {
        w.ask(DeviceVerb::Look {
            of: of.map(str::to_owned),
            all,
            source: false,
        })
    };
    let parts = w.ask(DeviceVerb::Inspect {});
    for told in [
        look(None, false),
        look(None, true),
        look(Some("e4"), false),
        parts,
    ] {
        assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
        assert!(!format!("{told:?}").contains("hunt"), "{told:?}");
    }
    // It is still what its reference stands for.
    let tapped = w.tap("e4", None);
    assert_eq!(tapped.outcome, DeviceOutcome::Unsure, "{tapped:?}");
}

/// A todo that is a button made of a text and an icon, which a tap changes
/// after `after_ms`, and an empty field with a hint.
fn todo_script(after_ms: u32) -> Value {
    let screen = |icon: &str| {
        let mut nodes = vec![
            node(60, "Table", "list", "", 100, 1 << 7),
            node(61, "Button", "todo", "", 100, 1),
            node(62, "Text", "title", "Buy milk", 100, 0),
            node(63, "Image", "icon", icon, 100, 0),
            node(64, "TextField", "new", "", 200, 1 << 1),
        ];
        for (at, parent) in [(1, 0), (2, 1), (3, 1), (4, 0)] {
            nodes[at]["parent"] = json!(parent);
        }
        for at in [1, 4] {
            nodes[at].as_object_mut().unwrap().remove("label");
        }
        // What is tapped is the button.
        for at in [0, 2, 3] {
            nodes[at]["frame"]["width"] = json!(1.0);
        }
        nodes[4]["placeholder"] = json!("New todo");
        nodes
    };
    let show = |s: &str| json!({"after_ms": after_ms, "what": {"Show": s}});
    let mut script = app_script();
    script["start"] = json!("done");
    script["screens"] = json!({"done": screen("Selected"), "open": screen("Circle")});
    script["rules"] = json!([rule(json!({"Tap": "todo"}), &[show("open")])]);
    script
}

#[test]
fn what_a_line_shows_can_be_expected() {
    // At once, and long after the screen is still.
    for after_ms in [0, 1200] {
        let w = World::showing(&todo_script(after_ms), &["### respond"]);
        let look = w.look();
        let line = |r: &DeviceReport| r.screen.as_ref().unwrap().elements[1].text.clone();
        assert_eq!(line(&look), "Buy milk, Selected");
        let hint = w.act(DeviceInput::Wait {}, Some("New todo"));
        assert_eq!(hint.outcome, DeviceOutcome::Done, "{hint:?}");

        let told = w.tap("Buy milk", Some("Buy milk, Circle"));
        assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
        assert_eq!(told.expected.as_ref().unwrap().held, Some(true));
        let changed = &told.changes.as_ref().unwrap().changed;
        assert_eq!(changed[0].text, "Buy milk, Circle");
        // The text by itself was there before, and is no news.
        let same = w.tap("Buy milk", Some("Buy milk"));
        assert_eq!(same.outcome, DeviceOutcome::Unmet, "{same:?}");
    }
}

#[test]
fn an_answer_has_the_buttons_that_a_closing_menu_hides() {
    let row = node(60, "Text", "row", "Buy bread", 100, 0);
    let sort = node(61, "Button", "sort", "Sort", 300, 1);
    let show = |s: &str, after_ms: u32| json!({"after_ms": after_ms, "what": {"Show": s}});
    let mut script = app_script();
    script["screens"] = json!({
        "menu": [node(62, "Button", "price", "Price", 200, 1)],
        "folds": [row],
        "all": [row, sort],
    });
    script["start"] = json!("menu");
    script["closing"] = json!(["folds"]);
    let then = [show("folds", 0), show("all", 1300)];
    script["rules"] = json!([rule(json!({"Tap": "price"}), &then)]);
    let w = World::showing(&script, &["### respond"]);
    w.look();
    let told = w.tap("Price", Some("Buy bread"));
    assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
    let shown = told.screen.as_ref().unwrap().elements.iter();
    assert_eq!(
        shown.map(|e| &e.text).collect::<Vec<_>>(),
        ["Buy bread", "Sort"]
    );
}

#[test]
fn what_a_line_showed_can_be_expected_to_go() {
    let w = World::showing(&todo_script(1200), &["### respond"]);
    let gone = |text: &str| {
        w.ask(DeviceVerb::Act {
            input: DeviceInput::Tap {
                on: "Buy milk".into(),
                hold_ms: None,
                twice: false,
            },
            expect: Some(DeviceExpect::Disappears(text.into())),
            limit_ms: Some(2000),
        })
    };
    let never = gone("Buy milk, Circle");
    assert_eq!(never.outcome, DeviceOutcome::NotDone, "{never:?}");
    let told = gone("Buy milk, Selected");
    assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
    let still = gone("New todo");
    assert_eq!(still.outcome, DeviceOutcome::Unmet, "{still:?}");
}

#[test]
fn a_crash_is_what_an_action_is_told_as() {
    let mut script = app_script();
    let crash = |bundle: Value| {
        json!({"what": {"Crash": {
            "process": "App", "bundle": bundle, "reason": "EXC_BREAKPOINT (SIGTRAP)",
            "frames": ["Cart.add(_:) (Cart.swift:31)", "main (main.swift:4)"],
            "file": "/reports/App.ips", "report": "{\"app_name\":\"App\"}",
        }}})
    };
    let rules = script["rules"].as_array_mut().unwrap();
    rules.push(rule(json!({"Tap": "help"}), &[crash(json!("fake.app"))]));
    rules.push(rule(
        json!({"Tap": "welcome"}),
        &[crash(json!("other.app"))],
    ));
    let w = World::showing(&script, &["### respond"]);
    w.look();
    let died = w.tap("e4", None);
    assert_eq!(died.outcome, DeviceOutcome::Crashed, "{died:?}");
    assert_eq!(
        died.message,
        "App crashed: EXC_BREAKPOINT (SIGTRAP) at Cart.add(_:) (Cart.swift:31)."
    );
    assert!(died.errors.is_empty(), "it is told once: {died:?}");
    assert!(!w.look().message.contains("crashed"), "and only then");
    let logs = |find: &str| {
        w.ask(DeviceVerb::Logs {
            since: Some(0),
            find: Some(find.into()),
            lines: 100,
        })
        .logs
        .unwrap()
        .lines
    };
    // All of it, whichever part is looked for.
    let whole = [
        "EXC_BREAKPOINT (SIGTRAP)",
        "at Cart.add(_:) (Cart.swift:31)",
        "at main (main.swift:4)",
        "report: /reports/App.ips",
    ];
    for find in ["crash", "cart.swift"] {
        let lines = logs(find);
        let said: Vec<_> = lines.iter().map(|l| l.message.as_str()).collect();
        assert_eq!(said, whole);
        assert!(lines.iter().all(|l| l.level == "crash"));
    }
    // Of an app that wasn't in front, the action isn't the cause.
    let other = w.tap("e1", None);
    assert_ne!(other.outcome, DeviceOutcome::Crashed, "{other:?}");
    let told = "App crashed since your last command: EXC_BREAKPOINT (SIGTRAP) at ";
    assert!(other.message.starts_with(told), "{other:?}");
}

#[test]
fn what_the_system_asks_of_a_link_ends_the_wait_for_what_it_shows() {
    let mut script = app_script();
    script["start"] = json!("asks");
    script["apps"] = json!({"asks": "com.apple.springboard"});
    script["screens"]["asks"] = json!([
        node(50, "Alert", "alert", "Open in “Notes”?", 300, 0),
        node(51, "Button", "cancel", "Cancel", 360, 1),
        node(52, "Button", "open", "Open", 360, 1),
    ]);
    let w = World::showing(&script, &["### respond"]);
    let begun = Instant::now();
    let limit = Duration::from_secs(50);
    let told = w.ask(DeviceVerb::Act {
        input: DeviceInput::OpenUrl {
            url: "notes://1".into(),
        },
        expect: Some(DeviceExpect::Appears("Inbox".into())),
        limit_ms: Some(limit.as_millis() as u32),
    });
    assert!(begun.elapsed() < limit / 2, "{told:?}");
    assert_eq!(told.outcome, DeviceOutcome::Unmet, "{told:?}");
    assert!(
        told.message.starts_with("iOS asks \"Open in “Notes”?\"."),
        "{told:?}"
    );
    assert!(told.next.contains("--expect \"Inbox\""), "{told:?}");
    assert_eq!(told.expected.unwrap().held, Some(false));
}

/// `test.Old` is in front, and what `when` leads to is only there after a
/// while, with a bare window first.
fn slow_to_front(when: Value, comes: bool) -> World {
    let mut script = app_script();
    script["start"] = json!("old");
    script["apps"] = json!({"old": "test.Old", "bare": "test.App", "login": "test.App"});
    script["screens"]["old"] = json!([node(50, "Text", "old", "Welcome to the old one", 60, 0)]);
    script["screens"]["bare"] = json!([node(60, "Window", "window", "", 0, 0)]);
    let show = |s: &str, ms: u32| json!({"after_ms": ms, "what": {"Show": s}});
    let then = match comes {
        true => vec![show("bare", 1000), show("login", 1700)],
        false => vec![],
    };
    script["rules"] = json!([rule(when, &then)]);
    let mut w = World::showing(&script, &["### respond"]);
    for app in ["/build/App.app", "/build/Old.app"] {
        let app = app.into();
        w.command(Some(w.agent), DeviceCommand::Install { app });
    }
    w
}

fn launch_app() -> DeviceInput {
    DeviceInput::Launch {
        bundle: "test.App".into(),
        args: Vec::new(),
        env: Default::default(),
    }
}

#[test]
fn a_launch_tells_the_first_screen_of_the_new_app_and_never_the_one_before() {
    let launched = json!({"Launched": "test.App"});
    let w = slow_to_front(launched.clone(), true);
    let told = w.act(launch_app(), None);
    assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
    let screen = format!("{:?}", told.screen.unwrap());
    assert!(screen.contains("Sign in") && !screen.contains("old one"));

    let w = slow_to_front(launched, false);
    for expect in [None, Some("Welcome")] {
        let told = w.act(launch_app(), expect);
        let as_told = match expect {
            None => DeviceOutcome::Unsure,
            Some(_) => DeviceOutcome::Unmet,
        };
        assert_eq!(told.outcome, as_told, "{told:?}");
        assert!(told.message.contains("isn't there yet"), "{told:?}");
        assert!(told.message.contains("test.Old is still in front"));
        assert!(told.screen.is_none() && told.changes.is_none(), "{told:?}");
    }
    assert!(w.act(DeviceInput::Wait {}, None).screen.is_some());
}

#[test]
fn a_link_into_another_app_tells_the_screen_of_that_one() {
    let link = |url: &str| DeviceInput::OpenUrl { url: url.into() };
    let w = slow_to_front(json!({"Opened": "app://1"}), true);
    // The app in front opens this one itself.
    let own = w.act(link("old://1"), None);
    assert_eq!(own.outcome, DeviceOutcome::Done, "{own:?}");
    assert!(format!("{own:?}").contains("old one"), "{own:?}");
    // Nothing tells whether the one in front takes a link of the web, so
    // what it says already proves nothing.
    let web = w.act(link("https://example.com"), Some("Welcome"));
    assert_ne!(web.outcome, DeviceOutcome::Done, "{web:?}");
    let told = w.act(link("app://1"), Some("Welcome"));
    assert_eq!(told.outcome, DeviceOutcome::Done, "{told:?}");
    let screen = format!("{:?}", told.screen.unwrap());
    assert!(screen.contains("Sign in") && !screen.contains("old one"));
}

#[test]
fn an_app_that_is_not_there_is_answered_with_what_is() {
    let w = World::with(&["### respond"]);
    let told = w.act(
        DeviceInput::Launch {
            bundle: "com.example.Nope".into(),
            args: Vec::new(),
            env: Default::default(),
        },
        None,
    );
    assert_eq!(told.outcome, DeviceOutcome::NotDone, "{told:?}");
    let none = "Nothing was done: com.example.Nope isn't installed on the device.";
    assert_eq!(told.message, none);
    assert!(told.next.contains("chasm device install"), "{told:?}");
}

#[test]
fn while_the_user_has_control_an_agent_asks_and_is_told_their_answer() {
    let mut w = World::new();
    w.look();
    let (mut user, reader) = w.user();
    touch(&mut user);
    w.wait("the user to have control", in_control);
    let refused = w.tap("e3", None);
    assert_eq!(refused.outcome, DeviceOutcome::NotInControl, "{refused:?}");
    assert!(refused.next.contains("chasm device ask"));
    assert_eq!(w.look().outcome, DeviceOutcome::Done, "it may still look");

    let ask = || DeviceVerb::Ask {
        why: "one\nmore tap".into(),
    };
    assert_eq!(w.ask(ask()).outcome, DeviceOutcome::Done);
    let asked = w.wait("the request", |r| {
        r.run.as_ref().is_some_and(|r| r.ask.is_some())
    });
    let shown = asked.run.unwrap().ask.unwrap();
    assert_eq!(
        (shown.session, shown.why.as_str()),
        (w.agent, "one more tap")
    );

    let told = |w: &World, text: &str| {
        let session = w.agent;
        wait_until("the answer", || {
            story(&w.fx, session).iter().any(|s| s.contains(text))
        });
    };
    w.command(None, DeviceCommand::DeclineAsk {});
    told(&w, "keeps control");
    let asking = |r: &DeviceRow| r.run.as_ref().is_some_and(|r| r.ask.is_some());
    w.wait("the request to go", |r| !asking(r));

    // The next one outlives chasmd, and the user hands control over.
    assert_eq!(w.ask(ask()).outcome, DeviceOutcome::Done);
    w.fx.live.kill9();
    w.fx.live.start();
    w.app = App::new(&w.fx.live);
    w.devices = w.app.subscribe(Topic::Devices {});
    w.wait("the request again", |r| asking(r) && in_control(r));
    w.wait("it to be ready", |r| r.phase == DevicePhase::Ready {});
    let actor = Actor::User;
    write_gated(&mut user, Features::EMPTY, &Request::Release { actor }).unwrap();
    told(&w, "handed you control");
    w.wait("the request to go", |r| !asking(r));
    // This chasmd has shown the agent nothing yet.
    assert!(w.look().message.is_empty());

    // They come back, and quit the app without a word.
    touch(&mut user);
    w.wait("the user to have control", in_control);
    assert_eq!(w.ask(ask()).outcome, DeviceOutcome::Done);
    w.wait("the request", asking);
    drop((user, reader));
    told(&w, "no longer at the device");
    let blind = w.tap("e3", None);
    assert_eq!(blind.outcome, DeviceOutcome::NotDone, "{blind:?}");
    assert!(blind.message.contains("user used the device"));
    assert!(w.look().message.is_empty(), "it is told once");
    assert_eq!(w.tap("e3", None).outcome, DeviceOutcome::Done);
}

/// The shim says who has control, so a chasmd that just started doesn't
/// know yet.
#[test]
fn what_the_user_holds_no_agent_closes_or_changes_over_a_restart_of_chasmd_too() {
    let mut w = World::new();
    let app = w.fx.dir.join("App.app").display().to_string();
    let install = || DeviceCommand::Install { app: app.clone() };
    w.command(Some(w.agent), install());
    let (mut user, _reader) = w.user();
    touch(&mut user);
    let before = w.wait("the user to have control", in_control);
    let bundle = || "test.App".to_owned();
    for restarted in [false, true] {
        for command in [
            DeviceCommand::Close { delete: false },
            DeviceCommand::Close { delete: true },
            install(),
            DeviceCommand::ResetApp { bundle: bundle() },
        ] {
            if restarted {
                w.fx.live.kill9();
                w.fx.live.start();
                w.app = App::new(&w.fx.live);
                w.devices = w.app.subscribe(Topic::Devices {});
            }
            let refused = w.app.act(Action::Device(DeviceCall {
                worktree: None,
                from: Some(w.agent),
                command: command.clone(),
            }));
            let told = format!("{refused:?}");
            assert!(told.contains("the user has control"), "{command:?}: {told}");
        }
    }
    let after = w.wait("the user to have control still", in_control);
    assert_eq!(after.run.unwrap().id, before.run.unwrap().id);
    // The user closes it, whoever has it.
    w.command(None, DeviceCommand::Close { delete: false });
    w.wait("it to be off", |r| r.phase == DevicePhase::Off {});
}

#[test]
fn a_device_is_let_go_once_it_shows_something_to_use() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("bare");
    let mut script = app_script();
    script["bare_while"] = json!(bare);
    let mut w = World::showing(&script, &["### respond"; 4]);
    w.command(None, DeviceCommand::Close { delete: false });
    w.wait("it to be off", |r| r.phase == DevicePhase::Off {});
    fs::write(&bare, "").unwrap();
    w.command(None, DeviceCommand::Open { base: None });
    let connects = |r: &DeviceRow| {
        let step = DeviceStep::Connect {};
        matches!(&r.phase, DevicePhase::Starting { step: at, .. } if *at == step)
    };
    // Booted and checked, it still shows the logo.
    let locked = |r: &DeviceRow| r.run.as_ref().is_some_and(|r| r.locked);
    w.wait("only its interface to be missing", |r| {
        connects(r) && locked(r)
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let row = w.row().unwrap();
    assert!(connects(&row) && locked(&row), "{row:?}");
    assert_ne!(w.look().outcome, DeviceOutcome::Done);
    // Until then the user may watch it, but not use it either.
    let (mut user, mut events) = w.user();
    touch(&mut user);
    let refusal = loop {
        match read_msg::<Event>(&mut events).unwrap().unwrap() {
            Event::Refused { reason, .. } => break reason,
            Event::State(state) => assert_eq!(state.control, None),
            _ => {}
        }
    };
    assert_eq!(refusal, Refusal::Busy);
    fs::remove_file(&bare).unwrap();
    w.wait("it to be ready", |r| r.phase == DevicePhase::Ready {});
    assert_eq!(w.look().outcome, DeviceOutcome::Done);
    touch(&mut user);
    w.wait("the user to have control", in_control);
}

#[test]
fn a_session_that_moves_lets_go_of_the_device() {
    let mut w = World::new();
    created(&w.app.act(w.fx.create("other", false)));
    // The user leased it, so that it stays when the agent goes.
    w.command(None, DeviceCommand::Open { base: None });
    w.look();
    assert_eq!(w.tap("Help", None).outcome, DeviceOutcome::Unsure);
    w.wait("the agent to have control", |r| {
        r.run.as_ref().is_some_and(|r| r.control.is_some())
    });
    let to = w.fx.path("other");
    created(&w.app.act(to_path(w.agent, &to)));
    w.wait("its control to end", |r| {
        r.run.as_ref().is_some_and(|r| r.control.is_none())
    });
    let there = w.look();
    assert_eq!(there.outcome, DeviceOutcome::NoDevice, "{there:?}");
    send(&mut w.app, w.agent, "goes on");
}

#[test]
fn what_an_agent_does_is_recorded_with_its_turn() {
    let mut w = World::with(&[&mid_turn()]);
    let id = w.agent.to_string();
    send(&mut w.app, w.agent, "one");
    wait_until("the turn", || {
        matches!(w.fx.live.live_state(&id).turn, TurnState::Running { .. })
    });
    assert_eq!(w.tap("Sign in", None).outcome, DeviceOutcome::Done);
    let journal = w.run_dir().join(run::JOURNAL_DIR);
    let mut reader = JournalReader::open(&journal, Cursor::Start).unwrap();
    let acted: Vec<String> = std::iter::from_fn(|| reader.read_next().unwrap())
        .filter_map(|item| match item {
            Item::Record(record) => Some(format!("{:?}", record.entry)),
            Item::Gap(_) => None,
        })
        .filter(|entry| entry.contains(&id))
        .collect();
    assert!(!acted.is_empty());
    let turn = r#"turn: Some("1.1")"#;
    assert!(acted.iter().all(|a| a.contains(turn)), "{acted:?}");
}

/// A photo or a video, for as far as its name tells.
fn media(w: &World, name: &str) -> String {
    let file = w.fx.live.env.paths.data_dir.join(name);
    fs::write(&file, "x").unwrap();
    file.display().to_string()
}

impl World {
    fn set(&self, setting: DeviceSetting) -> DeviceReport {
        self.ask(DeviceVerb::Set {
            setting,
            expect: None,
            limit_ms: Some(2000),
        })
    }

    /// The user does it, as in the pane.
    fn user_sets(&self, setting: DeviceSetting) -> DeviceReport {
        self.by_hand(DeviceVerb::Set {
            setting,
            expect: None,
            limit_ms: None,
        })
    }

    fn by_hand(&self, verb: DeviceVerb) -> DeviceReport {
        let request = ctl::Request::Device(Box::new(DeviceUse {
            worktree: self.row().map(|r| r.worktree),
            from: None,
            by_hand: true,
            verb,
        }));
        match self.fx.live.ctl(request) {
            ctl::Response::Device(report) => *report,
            other => panic!("{other:?}"),
        }
    }

    fn unusual(&self) -> String {
        self.look().settings.expect("the settings").unusual()
    }
}

fn appearance(to: DeviceAppearance) -> DeviceSetting {
    DeviceSetting::Appearance { to }
}

#[test]
fn what_is_set_is_told_to_whoever_comes_next_and_stays_over_a_close() {
    let mut w = World::new();
    assert_eq!(w.unusual(), "");
    let done = w.set(appearance(DeviceAppearance::Dark));
    assert_eq!(done.outcome, DeviceOutcome::Done, "{done:?}");
    assert!(done.changes.is_none() && done.screen.is_none());
    let to = "accessibility-large".to_owned();
    assert_eq!(
        w.set(DeviceSetting::TextSize { to }).outcome,
        DeviceOutcome::Done
    );
    let to = "-33.8688,151.2093".parse().ok();
    assert_eq!(
        w.set(DeviceSetting::Location { to }).outcome,
        DeviceOutcome::Done
    );
    let all = "dark, text accessibility-large, location -33.8688,151.2093";
    let look = w.look();
    assert_eq!(look.settings.unwrap().unusual(), all);
    assert_eq!(look.message, "", "the agent knows what it did");
    w.wait("its row to say it", |r| r.settings.unusual() == all);

    w.command(Some(w.agent), DeviceCommand::Close { delete: false });
    w.wait("it to be off", |r| r.phase == DevicePhase::Off {});
    w.open();
    assert_eq!(w.unusual(), all);
}

#[test]
fn what_the_user_sets_is_told_to_the_agent_and_takes_nothing_from_it() {
    let w = World::new();
    w.look();
    assert_eq!(w.tap("Sign in", None).outcome, DeviceOutcome::Done);
    let done = w.user_sets(appearance(DeviceAppearance::Dark));
    assert_eq!(done.outcome, DeviceOutcome::Done, "{done:?}");
    assert!(!in_control(&w.row().unwrap()));
    // Its next action is done, and says so once.
    let next = w.tap("Ada", None);
    assert!(
        next.message
            .contains("The user set the appearance to dark since your last command."),
        "{next:?}"
    );
    assert_ne!(next.outcome, DeviceOutcome::NotDone);
    assert!(!w.tap("Ada", None).message.contains("The user"));
}

#[test]
fn while_the_user_has_control_an_agent_reads_the_settings_and_changes_none() {
    let mut w = World::new();
    w.command(
        Some(w.agent),
        DeviceCommand::Install {
            app: "/build/App.app".into(),
        },
    );
    let (mut user, _reader) = w.user();
    touch(&mut user);
    w.wait("the user to have control", in_control);
    let bundle = || "test.App".to_owned();
    for setting in [
        appearance(DeviceAppearance::Dark),
        DeviceSetting::Location { to: None },
        DeviceSetting::Quit { bundle: bundle() },
    ] {
        let refused = w.set(setting);
        assert_eq!(refused.outcome, DeviceOutcome::NotInControl, "{refused:?}");
    }
    let read = w.ask(DeviceVerb::Settings {});
    assert_eq!(read.settings.unwrap().unusual(), "");
    let data = w.ask(DeviceVerb::Data { bundle: bundle() });
    let folders = data.data.unwrap();
    assert!(folders.running && folders.folder.ends_with("/data/test.App"));
    assert!(data.next.contains("chasm device quit test.App"));
    assert_eq!(folders.groups.len(), 1);
}

#[test]
fn an_app_that_ios_ended_for_a_permission_did_not_crash() {
    let mut w = World::new();
    let app = "/build/App.app".into();
    w.command(Some(w.agent), DeviceCommand::Install { app });
    let permit = |service: &str, bundle: &str, to| {
        w.set(DeviceSetting::Permission {
            service: service.into(),
            bundle: bundle.into(),
            to,
        })
    };
    let allowed = permit("photos", "test.App", DevicePermission::Allow);
    assert_eq!(allowed.outcome, DeviceOutcome::Done, "{allowed:?}");
    assert_eq!(allowed.message, "test.App is allowed photos.");
    let denied = permit("photos", "test.App", DevicePermission::Deny);
    assert_eq!(denied.outcome, DeviceOutcome::Done, "{denied:?}");
    assert!(denied.message.contains("iOS ended the app for it"));
    assert!(denied.next.contains("chasm device launch test.App"));
    let silent = permit("motion", "test.App", DevicePermission::Allow);
    assert!(silent.message.contains("no NSMotionUsageDescription"));
    for (service, bundle) in [
        ("photos", "test.Other"),
        ("photo", "test.App"),
        ("notifications", "test.App"),
        ("photos", "-x"),
    ] {
        let wrong = permit(service, bundle, DevicePermission::Allow);
        assert_eq!(wrong.outcome, DeviceOutcome::NotDone, "{wrong:?}");
    }
    let quit = |bundle: &str| {
        let bundle = bundle.into();
        w.set(DeviceSetting::Quit { bundle })
    };
    assert!(quit("test.App").message.contains("isn't running"));
    assert_eq!(quit("test.Other").outcome, DeviceOutcome::NotDone);
    let journal = w.run_dir().join(run::JOURNAL_DIR);
    let mut reader = JournalReader::open(&journal, Cursor::Start).unwrap();
    while let Some(item) = reader.read_next().unwrap() {
        if let Item::Record(record) = item {
            assert!(!matches!(record.entry, Entry::Crash(_)));
        }
    }
}

#[test]
fn photos_are_done_once_they_are_in_the_library() {
    let w = World::new();
    let add = |names: &[&str]| {
        let files = names.iter().map(|n| media(&w, n)).collect();
        w.set(DeviceSetting::AddPhotos { files })
    };
    let done = add(&["a.png", "b.jpg", "c.mov"]);
    assert_eq!(done.outcome, DeviceOutcome::Done, "{done:?}");
    assert!(done.message.starts_with("Added 2 photos and 1 video"));
    let wrong = add(&["a.png", "me.vcf"]);
    assert_eq!(wrong.outcome, DeviceOutcome::NotDone, "{wrong:?}");
    assert!(wrong.message.contains("me.vcf isn't a photo or a video"));
    let files = vec!["/nowhere/a.png".to_owned()];
    let missing = w.set(DeviceSetting::AddPhotos { files });
    assert!(missing.message.contains("isn't a file"), "{missing:?}");
    // Which didn't come is told by name, those of a name there already too.
    let half = add(&["a.png", "broken.png", "d.jpg"]);
    assert_eq!(half.outcome, DeviceOutcome::Unsure, "{half:?}");
    assert_eq!(half.left_out, ["broken.png"]);
    assert!(half.message.contains("Missing: broken.png."), "{half:?}");
}

fn by_hand(input: DeviceInput) -> DeviceVerb {
    DeviceVerb::Act {
        input,
        expect: None,
        limit_ms: None,
    }
}

#[test]
fn a_link_the_user_opens_takes_control_from_an_agent_and_keeps_it() {
    let mut w = World::new();
    assert_eq!(w.tap("Sign in", None).outcome, DeviceOutcome::Done);
    let row = w.wait("the agent to have control", |r| {
        r.run.as_ref().is_some_and(|run| run.control.is_some())
    });
    assert!(!in_control(&row));
    let url = "app://list".to_owned();
    let opened = w.by_hand(by_hand(DeviceInput::OpenUrl { url }));
    assert_eq!(opened.outcome, DeviceOutcome::Done, "{opened:?}");
    w.wait("the user to have control", in_control);
    let refused = w.tap("Ada", None);
    assert_eq!(refused.outcome, DeviceOutcome::NotInControl, "{refused:?}");
}

#[test]
fn the_app_launched_last_is_launched_again_after_a_close_too() {
    let mut w = World::new();
    let relaunch = || by_hand(DeviceInput::Relaunch {});
    let none = w.by_hand(relaunch());
    assert_eq!(none.outcome, DeviceOutcome::NotDone, "{none:?}");
    assert!(!in_control(&w.row().unwrap()), "nothing was done");
    let app = "/build/App.app".into();
    w.command(Some(w.agent), DeviceCommand::Install { app });
    w.act(
        DeviceInput::Launch {
            bundle: "test.App".into(),
            args: vec!["-token=hunter2horse".into()],
            env: Default::default(),
        },
        None,
    );
    let row = w.wait("the app to be known", |r| r.launched.is_some());
    assert_eq!(row.launched.as_deref(), Some("App"));
    let again = w.by_hand(relaunch());
    assert_eq!(again.outcome, DeviceOutcome::Done, "{again:?}");
    w.wait("the user to have control", in_control);
    let steps = steps_of(&w);
    let launch = StepPart::Began {
        doing: Doing::Launch { app: "App".into() },
    };
    assert_eq!(steps.last().unwrap().0[0], launch);

    w.command(None, DeviceCommand::Close { delete: false });
    let off = w.wait("it to be off", |r| r.phase == DevicePhase::Off {});
    assert_eq!(off.launched.as_deref(), Some("App"));
    w.open();
    let again = w.by_hand(relaunch());
    assert_eq!(again.outcome, DeviceOutcome::Done, "{again:?}");
}

#[test]
fn a_link_too_long_for_a_device_is_refused_whoever_opens_it() {
    let w = World::new();
    let url = format!("app://{}", "x".repeat(chasm_protocol::DEVICE_LINK_MAX));
    let input = || DeviceInput::OpenUrl { url: url.clone() };
    for told in [w.act(input(), None), w.by_hand(by_hand(input()))] {
        assert_eq!(told.outcome, DeviceOutcome::NotDone, "{told:?}");
        assert!(told.message.contains("too long"), "{told:?}");
    }
}

#[test]
fn what_the_user_waits_for_after_a_setting_leaves_the_device_to_the_agent() {
    let mut w = World::new();
    let request = ctl::Request::Device(Box::new(DeviceUse {
        worktree: Some(w.wait("a row", |_| true).worktree),
        from: None,
        by_hand: false,
        verb: DeviceVerb::Set {
            setting: appearance(DeviceAppearance::Dark),
            expect: Some(DeviceExpect::Appears("Nowhere".into())),
            limit_ms: Some(300),
        },
    }));
    match w.fx.live.ctl(request) {
        ctl::Response::Device(report) => assert_eq!(report.outcome, DeviceOutcome::Unmet),
        other => panic!("{other:?}"),
    }
    let next = w.set(appearance(DeviceAppearance::Light));
    assert_eq!(next.outcome, DeviceOutcome::Done, "{next:?}");
}

#[test]
fn a_setting_is_a_step_and_waits_only_for_what_is_expected() {
    let w = World::new();
    w.set(appearance(DeviceAppearance::Dark));
    let expect = |text: &str| {
        w.ask(DeviceVerb::Set {
            setting: appearance(DeviceAppearance::Light),
            expect: Some(DeviceExpect::Appears(text.into())),
            limit_ms: Some(300),
        })
    };
    let unmet = expect("Welcome");
    assert_eq!(unmet.outcome, DeviceOutcome::Unmet, "{unmet:?}");
    assert!(unmet.message.starts_with("The appearance is light."));
    assert!(unmet.message.contains("It was on the screen before"));
    // The answer comes before the end of the step is written.
    let mut steps = steps_of(&w);
    wait_until("the last step's end", || {
        steps = steps_of(&w);
        (steps.last()).is_some_and(|(p, _)| matches!(p.last(), Some(StepPart::Ended { .. })))
    });
    let ended = |met| StepPart::Ended {
        met,
        not_done: None,
        unsure: None,
    };
    let began = |to| StepPart::Began {
        doing: Doing::Appearance { to },
    };
    assert_eq!(
        steps[0],
        (vec![began(Appearance::Dark), ended(None)], 0),
        "no action"
    );
    assert_eq!(steps[1].0[0], began(Appearance::Light));
    assert_eq!(steps[1].0.last(), Some(&ended(Some(false))));
}

/// What the run's journal has of steps, each with how many actions it took.
fn steps_of(w: &World) -> Vec<(Vec<StepPart>, usize)> {
    let journal = w.run_dir().join(run::JOURNAL_DIR);
    let mut reader = JournalReader::open(&journal, Cursor::Start).unwrap();
    let mut steps: Vec<(u128, Vec<StepPart>, usize)> = Vec::new();
    while let Some(Item::Record(record)) = reader.read_next().unwrap() {
        match record.entry {
            Entry::Step(step) => match steps.iter_mut().find(|(id, ..)| *id == step.id) {
                Some((_, parts, _)) => parts.push(step.part),
                None => steps.push((step.id, vec![step.part], 0)),
            },
            Entry::ActionStarted { step, .. } => {
                let of = steps.iter_mut().find(|(id, ..)| Some(*id) == step);
                of.expect("an action of a step that began").2 += 1;
            }
            _ => {}
        }
    }
    steps.into_iter().map(|(_, p, n)| (p, n)).collect()
}

#[test]
fn each_command_is_a_step_that_people_can_follow() {
    let w = World::with(&["### respond"]);
    let awaits = |text: &str| {
        let text = text.to_owned();
        let gone = false;
        StepPart::Awaits {
            expected: chasm_device_protocol::Expected { text, gone },
        }
    };
    let began = |doing| StepPart::Began { doing };
    let ended = |met, why: Option<&str>| StepPart::Ended {
        met,
        not_done: why.map(Into::into),
        unsure: None,
    };
    let on = |on: &str| {
        began(Doing::Tap {
            on: Some(on.into()),
            hold: false,
            twice: false,
        })
    };
    // Whoever watches takes nothing from an action's time or its answer.
    let _user = w.user();
    let nope = w.tap("Nope", None);
    assert_eq!(nope.outcome, DeviceOutcome::NotDone);
    // By its reference it is called what the screen calls it.
    let done = w.tap("e3", Some("Inbox"));
    assert_eq!(done.outcome, DeviceOutcome::Done, "{done:?}");
    let input = DeviceInput::Scroll {
        to: DeviceSide::Down,
        on: None,
        until: Some("Zoë".into()),
    };
    assert_eq!(w.act(input, None).outcome, DeviceOutcome::Done);
    let unmet = w.act(DeviceInput::Wait {}, Some("Dan"));
    assert_eq!(unmet.outcome, DeviceOutcome::Unmet);
    // The answer comes before the end of the step is written.
    let mut steps = steps_of(&w);
    wait_until("the last step's end", || {
        steps = steps_of(&w);
        (steps.last()).is_some_and(|(p, _)| matches!(p.last(), Some(StepPart::Ended { .. })))
    });
    let parts: Vec<_> = steps.iter().map(|(parts, _)| parts.clone()).collect();
    assert_eq!(
        parts,
        [
            vec![
                on("Nope"),
                ended(None, Some("Nothing on the screen says \"Nope\"")),
            ],
            vec![on("Sign in"), awaits("Inbox"), ended(Some(true), None)],
            vec![
                began(Doing::Scroll {
                    to: Side::Down,
                    until: Some("Zoë".into()),
                }),
                ended(Some(true), None),
            ],
            vec![
                began(Doing::Wait {}),
                awaits("Dan"),
                ended(Some(false), None),
            ],
        ]
    );
    assert_eq!(steps[0].1, 0);
    assert!(steps[1..].iter().all(|(_, actions)| *actions > 0));
}

/// A slider, a list whose rows a finger picks up, and a map.
fn gestures_script() -> Value {
    let show = |s: &str| json!({"what": {"Show": s}});
    let screen = |rows: &[(u32, &str, i32)], volume: &str| {
        let mut nodes = vec![
            node(1, "Text", "title", "Volume", 40, 0),
            node(2, "Slider", "volume", "Volume", 80, 0),
            node(3, "Other", "map", "Map", 140, 0),
            node(4, "Table", "list", "", 200, 1 << 7),
            // Its name for the app's code is what the map is called.
            node(5, "Button", "MAP", "Chart", 750, 1),
        ];
        nodes[1]["value"] = json!(volume);
        nodes[3]["frame"]["height"] = json!(500.0);
        for (id, row, y) in rows {
            let mut row = node(*id, "Cell", row, row, *y, 0);
            row["parent"] = json!(3);
            nodes.push(row);
        }
        nodes
    };
    let rows = [(10, "Ada", 200), (11, "Ben", 240), (12, "Cem", 280)];
    let further = [(11, "Ben", 200), (12, "Cem", 240), (13, "Dan", 280)];
    let moved = [(11, "Ben", 200), (10, "Ada", 240), (12, "Cem", 280)];
    let mut zoomed = screen(&rows, "20%");
    zoomed.push(node(20, "Text", "street", "Hut Lane", 740, 0));
    json!({
        "model": "iPhone 18", "system": "iOS 27.3", "start": "list",
        "screen": {"width": 400.0, "height": 800.0, "scale": 3.0},
        "screens": {
            "list": screen(&rows, "20%"),
            "further": screen(&further, "20%"),
            "moved": screen(&moved, "20%"),
            "loud": screen(&rows, "74%"),
            "zoomed": zoomed,
            "quiet": [node(1, "Text", "title", "Settings", 40, 0)],
            // Nothing says "Map" there, but the tab still has it as its name.
            "chart": [node(5, "Button", "MAP", "Chart", 750, 1)],
        },
        "rules": [
            rule(json!({"Drag": {"on": "volume", "to": "Right"}}), &[show("loud")]),
            rule(json!({"Drop": {"on": "Ada", "onto": "Ben"}}), &[show("moved")]),
            rule(json!({"Drag": {"on": "Cem", "to": "Top"}}), &[show("further")]),
            rule(json!({"Drag": {"on": "Dan", "to": "Bottom"}}), &[show("loud")]),
            rule(json!({"Tap": "Dan"}), &[show("list")]),
            rule(json!({"Tap": "street"}), &[show("quiet")]),
            rule(json!({"Pinch": {"on": "map", "out": true}}), &[show("zoomed")]),
            rule(json!({"DoubleTap": "map"}), &[show("zoomed")]),
            rule(json!({"Tap": "MAP"}), &[show("chart")]),
        ],
    })
}

#[test]
fn a_drag_a_double_tap_and_a_pinch_say_what_they_did() {
    let drag = |from: &str, to: &str, hold_ms| DeviceInput::Drag {
        from: from.into(),
        to: to.into(),
        hold_ms,
    };
    let pinch = |percent| DeviceInput::Pinch {
        on: "Map".into(),
        percent,
    };
    let twice = DeviceInput::Tap {
        on: "Map".into(),
        hold_ms: None,
        twice: true,
    };
    let w = World::showing(&gestures_script(), &["### respond"]);
    let _user = w.user();

    // Refused with nothing touched.
    let refused = w.act(drag("Ada", "75%", None), None);
    assert_eq!(refused.outcome, DeviceOutcome::NotDone, "{refused:?}");
    assert!(
        refused.message.contains("\"Ada\" isn't a slider"),
        "{refused:?}"
    );
    let refused = w.act(drag("Ada", "Zoë", None), None);
    assert_eq!(refused.outcome, DeviceOutcome::NotDone, "{refused:?}");

    let moved = w.act(drag("Ada", "Ben", Some(700)), None);
    assert_eq!(moved.outcome, DeviceOutcome::Done, "{moved:?}");
    assert_eq!(moved.message, "Done.");
    let told = moved.changes.expect("what moved").moved;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].element.text, "Ada");
    assert_eq!(told[0].after.as_deref(), Some("Ben"));
    // A pinch that shows nothing is as open as a tap that doesn't.
    let nothing = w.act(pinch(50), None);
    assert_eq!(nothing.outcome, DeviceOutcome::Unsure, "{nothing:?}");
    let zoomed = w.act(pinch(200), Some("Hut Lane"));
    assert_eq!(zoomed.outcome, DeviceOutcome::Done, "{zoomed:?}");
    let set = w.act(drag("volume", "75%", None), None);
    assert_eq!(set.outcome, DeviceOutcome::Done, "{set:?}");
    assert_eq!(set.message, "Done. It is at 74% now.");

    let scrolled = w.act(drag("Cem", "Ada", None), None);
    assert_eq!(scrolled.outcome, DeviceOutcome::Done, "{scrolled:?}");
    assert!(scrolled.message.contains("only scrolled"), "{scrolled:?}");
    assert!(scrolled.next.contains("--hold 700"), "{scrolled:?}");
    // One that rested first is told that this didn't help.
    let held = w.act(drag("Dan", "200,780", Some(700)), None);
    assert!(held.message.contains("only scrolled"), "{held:?}");
    assert!(held.next.contains("wasn't picked up"), "{held:?}");
    assert!(!held.next.contains("--hold"), "{held:?}");
    // It is where it was asked to be, so nothing had to answer.
    let same = w.act(drag("volume", "74%", None), None);
    assert_eq!(same.outcome, DeviceOutcome::Done, "{same:?}");
    assert_eq!(same.message, "Done. It is at 74% now.");
    let zoomed = w.act(twice, Some("Hut Lane"));
    assert_eq!(zoomed.outcome, DeviceOutcome::Done, "{zoomed:?}");

    let told: Vec<_> = steps_of(&w)
        .into_iter()
        .filter_map(|(parts, _)| match parts.into_iter().next() {
            Some(StepPart::Began { doing }) => Some(doing),
            _ => None,
        })
        .collect();
    let some = |text: &str| Some(text.to_owned());
    let (from, to) = (some("Ada"), some("Ben"));
    assert_eq!(told[2], Doing::Drag { from, to });
    assert_eq!(
        told[4],
        Doing::Pinch {
            on: some("Map"),
            out: true
        }
    );
    let (from, to) = (some("volume"), some("75%"));
    assert_eq!(told[5], Doing::Drag { from, to });
    assert_eq!(
        told[9],
        Doing::Tap {
            on: some("Map"),
            hold: false,
            twice: true
        }
    );

    // A slider that was shown and is gone is no other thing.
    let look = w.act(drag("Hut Lane", "e99", None), None);
    assert_eq!(look.outcome, DeviceOutcome::NotDone, "{look:?}");
    let away = DeviceInput::Tap {
        on: "Hut Lane".into(),
        hold_ms: None,
        twice: false,
    };
    assert_eq!(w.act(away, None).outcome, DeviceOutcome::Done);
    let gone = w.act(drag("e2", "75%", None), None);
    assert_eq!(gone.outcome, DeviceOutcome::NotDone, "{gone:?}");
    assert!(!gone.message.contains("isn't a slider"), "{gone:?}");
}

#[test]
fn an_identifier_that_stays_is_neither_news_nor_a_text_that_is_left() {
    let w = World::showing(&gestures_script(), &["### respond"]);
    let _user = w.user();
    let same = w.tap("Chart", Some("Map"));
    assert_eq!(same.expected.unwrap().held, Some(false));
    let w = World::showing(&gestures_script(), &["### respond"]);
    let _user = w.user();
    let gone = w.ask(DeviceVerb::Act {
        input: DeviceInput::Tap {
            on: "Chart".into(),
            hold_ms: None,
            twice: false,
        },
        expect: Some(DeviceExpect::Disappears("Map".into())),
        limit_ms: Some(2000),
    });
    assert_eq!(gone.expected.unwrap().held, Some(true));
}

#[test]
fn what_was_there_before_is_met_by_an_expectation_once_it_moved() {
    let w = World::showing(&gestures_script(), &["### respond"]);
    let _user = w.user();
    let drag = |from: &str, to: &str, hold_ms| DeviceInput::Drag {
        from: from.into(),
        to: to.into(),
        hold_ms,
    };
    let moved = w.act(drag("Ada", "Ben", Some(700)), Some("Ada"));
    assert_eq!(moved.outcome, DeviceOutcome::Done, "{moved:?}");
    assert_eq!(moved.expected.unwrap().held, Some(true));

    let same = w.act(drag("Volume", "20%", None), None);
    assert_eq!(same.outcome, DeviceOutcome::Done, "{same:?}");
    // People aren't told that nothing answered it, either.
    let mut last = None;
    wait_until("the end of the step", || {
        last = steps_of(&w)
            .pop()
            .and_then(|(parts, _)| parts.last().cloned());
        matches!(last, Some(StepPart::Ended { .. }))
    });
    let end = StepPart::Ended {
        met: Some(true),
        not_done: None,
        unsure: None,
    };
    assert_eq!(last, Some(end));
}

/// The user does it with the CLI.
fn in_terminal(w: &World, verb: DeviceVerb) -> DeviceReport {
    let request = ctl::Request::Device(Box::new(DeviceUse {
        worktree: w.row().map(|r| r.worktree),
        from: None,
        by_hand: false,
        verb,
    }));
    match w.fx.live.ctl(request) {
        ctl::Response::Device(report) => *report,
        other => panic!("{other:?}"),
    }
}

/// The end of the last step, once it is written.
fn last_end(w: &World, steps: usize) -> StepPart {
    let mut end = None;
    wait_until("the last step's end", || {
        let all = steps_of(w);
        let last = all.last().filter(|_| all.len() == steps);
        end = last.and_then(|(parts, _)| parts.last().cloned());
        matches!(end, Some(StepPart::Ended { .. }))
    });
    end.unwrap()
}

/// A device that stands still in the next wait after a tap on Help, while
/// the file is there. Later the home screen comes.
fn holding() -> (World, tempfile::NamedTempFile) {
    let file = tempfile::NamedTempFile::new().unwrap();
    let hold = json!({"after_ms": 2000, "what": {"Hold": file.path()}});
    let home = json!({"after_ms": 8000, "what": {"Show": "home"}});
    let mut script = app_script();
    script["apps"] = json!({"home": "com.apple.springboard"});
    script["screens"]["home"] = json!([node(70, "Button", "maps", "Maps", 60, 1)]);
    let rules = script["rules"].as_array_mut().unwrap();
    rules.push(rule(json!({"Tap": "help"}), &[hold, home]));
    (World::showing(&script, &["### respond"]), file)
}

#[test]
fn a_setting_whose_wait_was_cut_off_was_made_all_the_same() {
    let (w, _hold) = holding();
    w.look();
    w.tap("Help", None);
    let (mut user, _reader) = w.user();
    let told = std::thread::scope(|s| {
        let told = s.spawn(|| {
            w.ask(DeviceVerb::Set {
                setting: appearance(DeviceAppearance::Dark),
                expect: Some(DeviceExpect::Appears("Nowhere".into())),
                limit_ms: Some(20_000),
            })
        });
        wait_until("it to wait", || {
            steps_of(&w).last().is_some_and(|(_, actions)| *actions > 1)
        });
        touch(&mut user);
        told.join().unwrap()
    });
    assert_eq!(told.outcome, DeviceOutcome::Unsure, "{told:?}");
    assert!(told.message.starts_with("The appearance is dark."));
    assert!(!told.message.contains("othing was done"), "{told:?}");
    let StepPart::Ended {
        not_done: None,
        unsure: Some(why),
        ..
    } = last_end(&w, 2)
    else {
        panic!("{:?}", steps_of(&w));
    };
    assert!(!why.contains("dark"), "{why}");
}

#[test]
fn a_step_says_why_a_file_was_refused_and_not_where_it_is() {
    let w = World::new();
    let files = vec![media(&w, "me.vcf")];
    let refused = w.set(DeviceSetting::AddPhotos { files });
    assert!(refused.message.contains("me.vcf"), "{refused:?}");
    let StepPart::Ended {
        not_done: Some(why),
        ..
    } = last_end(&w, 1)
    else {
        panic!("{:?}", steps_of(&w));
    };
    assert_eq!(why, "A file isn't a photo or a video");
    // What came in only in part is told as that.
    let files = ["a.png", "broken.png"].map(|n| media(&w, n)).into();
    w.set(DeviceSetting::AddPhotos { files });
    let StepPart::Ended {
        not_done: None,
        unsure: Some(why),
        ..
    } = last_end(&w, 2)
    else {
        panic!("{:?}", steps_of(&w));
    };
    assert_eq!(why, "Only 1 of 2 photos came into the library");
}

#[test]
fn an_app_that_another_command_ended_did_not_crash() {
    let (mut w, hold) = holding();
    let app = || "/build/App.app".to_owned();
    w.command(Some(w.agent), DeviceCommand::Install { app: app() });
    w.look();
    w.tap("Help", None);
    let bundle = || "test.App".to_owned();
    let quits = DeviceVerb::Set {
        setting: DeviceSetting::Quit { bundle: bundle() },
        expect: None,
        limit_ms: None,
    };
    let told = std::thread::scope(|s| {
        let told = s.spawn(|| {
            let (args, env) = Default::default();
            let bundle = bundle();
            w.ask(DeviceVerb::Act {
                input: DeviceInput::Launch { bundle, args, env },
                expect: Some(DeviceExpect::Appears("Nowhere".into())),
                limit_ms: Some(20_000),
            })
        });
        wait_until("it to wait", || {
            steps_of(&w).last().is_some_and(|(_, actions)| *actions > 1)
        });
        let quit = in_terminal(&w, quits);
        assert_eq!(quit.outcome, DeviceOutcome::Done, "{quit:?}");
        drop(hold);
        told.join().unwrap()
    });
    assert_eq!(told.outcome, DeviceOutcome::Unmet, "{told:?}");
    assert!(told.message.contains("test.App was ended"), "{told:?}");
}

#[test]
fn an_old_crash_is_no_reason_why_the_users_setting_failed() {
    let mut script = app_script();
    let crash = json!({"what": {"Crash": {
        "process": "App", "bundle": "other.app", "reason": "EXC_BREAKPOINT (SIGTRAP)",
        "frames": [], "report": "{}",
    }}});
    let rules = script["rules"].as_array_mut().unwrap();
    rules.push(rule(json!({"Tap": "help"}), &[crash]));
    let w = World::showing(&script, &["### respond"]);
    w.user_sets(appearance(DeviceAppearance::Dark));
    w.tap("Help", None);
    let to = "huge".to_owned();
    let failed = w.user_sets(DeviceSetting::TextSize { to });
    assert_eq!(failed.outcome, DeviceOutcome::NotDone, "{failed:?}");
    assert!(!failed.message.contains("crashed"), "{failed:?}");
}

#[test]
fn a_source_is_not_looked_for_where_an_element_may_not_be() {
    let mut script = app_script();
    let remote = &mut script["screens"]["login"][3];
    remote["frame"] = json!({"x": 0.0, "y": 0.0, "width": 0.0, "height": 0.0});
    remote["traits"] = json!(1 | 1 << 9);
    let w = World::showing(&script, &["### respond"]);
    w.look();
    let of = "Help".to_owned();
    let told = w.ask(DeviceVerb::Source { of });
    assert_eq!(told.outcome, DeviceOutcome::NotDone, "{told:?}");
    assert!(told.message.contains("isn't known"), "{told:?}");
    assert!(told.message.starts_with("Where \"Help\" is on the screen"));
}

#[test]
fn a_link_is_recorded_without_its_secrets() {
    let w = World::new();
    let url = "myapp://ada:hunter2horse@login/in?token=hunter3horse#hunter4horse".to_owned();
    let input = || DeviceInput::OpenUrl { url: url.clone() };
    let told = [w.act(input(), None), w.by_hand(by_hand(input()))];
    last_end(&w, 2);
    let kept = files(&w.run_dir());
    let has = |text: &str| kept.windows(text.len()).any(|k| k == text.as_bytes());
    assert!(has("myapp://login/in"));
    for secret in ["hunter2horse", "hunter3horse", "hunter4horse"] {
        assert!(!has(secret), "{secret}");
        assert!(!format!("{told:?}").contains(secret), "{told:?}");
    }
}

/// What the screen does once the user has taken a drag over.
#[derive(Clone, Copy, Debug, PartialEq)]
enum After {
    Nothing,
    /// What was lifted takes a moment to find its place.
    Drops,
    KeepsChanging,
    /// It keeps changing, and the user opens a link in the pane.
    OpensLink,
}

fn is_down(journal: &Path) -> bool {
    let mut reader = JournalReader::open(journal, Cursor::Start).unwrap();
    std::iter::from_fn(|| reader.read_next().unwrap())
        .any(|item| format!("{item:?}").contains("finger is down"))
}

#[test]
fn a_drag_the_user_cuts_off_is_told_by_where_the_screen_comes_to_rest() {
    let all = [
        After::Nothing,
        After::Drops,
        After::KeepsChanging,
        After::OpensLink,
    ];
    for after in all {
        let holds = tempfile::NamedTempFile::new().unwrap();
        let held = json!({"what": {"Log": {
            "level": "Error", "process": "App", "message": "finger is down",
        }}});
        let hold = json!({"what": {"Hold": holds.path()}});
        let show = |s: &str| json!({"what": {"Show": s}});
        let mut script = gestures_script();
        let rules = script["rules"].as_array_mut().unwrap();
        rules.push(rule(json!({"Down": "Ada"}), &[held, hold]));
        // What the user touches to have the screen change.
        rules.push(rule(json!({"Down": "title"}), &[show("moved")]));
        rules.push(rule(json!({"Down": "volume"}), &[show("list")]));
        let w = World::showing(&script, &["### respond"]);
        let (mut user, _reader) = w.user();
        w.look();
        let journal = w.run_dir().join(run::JOURNAL_DIR);
        let answered = Arc::new(AtomicBool::new(false));
        let done = answered.clone();
        let takes_over = std::thread::spawn(move || {
            wait_until("the finger to be down", || is_down(&journal));
            let mut touch_at = |y| {
                for phase in [TouchPhase::Down, TouchPhase::Up] {
                    let event = InputEvent::Touch {
                        finger: 0,
                        phase,
                        at: Point::new(1.0, y),
                        edge: None,
                    };
                    let actor = Actor::User;
                    let input = Request::Input { actor, event };
                    write_gated(&mut user, Features::EMPTY, &input).unwrap();
                }
            };
            // Where nothing is, which takes over and changes nothing.
            touch_at(1.0);
            let pause = || std::thread::sleep(Duration::from_millis(200));
            match after {
                After::Nothing => {}
                After::Drops => {
                    pause();
                    touch_at(41.0);
                }
                After::KeepsChanging | After::OpensLink => {
                    for y in [41.0, 81.0].into_iter().cycle() {
                        if done.load(Ordering::SeqCst) {
                            break;
                        }
                        touch_at(y);
                        pause();
                    }
                }
            }
            user
        });
        let drag = DeviceInput::Drag {
            from: "Ada".into(),
            to: "Ben".into(),
            hold_ms: Some(700),
        };
        let cut = std::thread::scope(|scope| {
            if after == After::OpensLink {
                scope.spawn(|| {
                    let journal = w.run_dir().join(run::JOURNAL_DIR);
                    wait_until("the finger to be down", || is_down(&journal));
                    let url = "myapp://login".to_owned();
                    w.by_hand(by_hand(DeviceInput::OpenUrl { url }))
                });
            }
            w.act(drag, None)
        });
        answered.store(true, Ordering::SeqCst);
        takes_over.join().unwrap();
        assert_eq!(cut.outcome, DeviceOutcome::NotInControl, "{cut:?}");
        assert!(cut.message.contains("Part of it was done"), "{cut:?}");
        let unknown = cut.message.contains("Where it ended isn't known");
        let changes = matches!(after, After::KeepsChanging | After::OpensLink);
        assert_eq!(unknown, changes, "{cut:?}");
        // The user's own command doesn't wait for the screen to rest.
        let gave_way = cut.message.contains("went on with something else");
        assert_eq!(gave_way, after == After::OpensLink, "{cut:?}");
        let moved: Option<Vec<_>> = (cut.changes.as_ref())
            .map(|c| c.moved.iter().map(|m| m.element.text.as_str()).collect());
        let expected = match after {
            After::Nothing => Some(vec![]),
            After::Drops => Some(vec!["Ada"]),
            After::KeepsChanging | After::OpensLink => None,
        };
        assert_eq!(moved, expected, "{after:?}: {cut:?}");
    }
}
