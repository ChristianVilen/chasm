//! The crate against a real simulator and an app that logs what reaches it.
//!
//! `tests/live.sh` makes the device, installs the app and runs these, one at a
//! time. They need its environment, so an ordinary test run leaves them out.
#![cfg(target_os = "macos")]

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread::sleep;
use std::time::{Duration, Instant};

use chasm_device_capture::{
    Capture, CaptureConfig, CaptureEvent, FrameClient, Orientation as Shown,
};
use chasm_device_input::act::{self, ActError, Action, Device, End, Outcome, Query, Target};
use chasm_device_input::capability::{Availability, Capability};
use chasm_device_input::geometry::{Edge, Point, Rotation};
use chasm_device_input::input::{Contacts, Direction, InputEvent, Orientation};
use chasm_device_input::keys::{Button, Key};
use chasm_device_input::settle::{SettlePolicy, StopReason};
use chasm_device_input::simulator::{Options, Programs, Simulator, SimulatorError, TouchStream};
use chasm_device_input::tree::{Kind, Node, Scope, Taker, UiTree};
use chasm_device_input::typing::{Confirmation, KeyLayout, TypeRefusal};
use serde_json::Value;

const APP: &str = "dev.chasm.input-fixture";

struct Fixture {
    sim: Simulator,
    log: PathBuf,
    capture: Capture,
    /// Has the capture follow the screen.
    _viewer: FrameClient,
    captured: Receiver<CaptureEvent>,
    /// How the pictures are turned, as last told.
    shown: Cell<Shown>,
    helper_dir: tempfile::TempDir,
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn simctl(args: &[&str]) -> String {
    try_simctl(args).unwrap()
}

fn try_simctl(args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("xcrun");
    command.arg("simctl");
    if let Some(set) = setting("CHASM_LIVE_SET") {
        command.args(["--set", &set]);
    }
    let output = command.args(args).output().unwrap();
    if !output.status.success() {
        return Err(format!("simctl {args:?}: {output:?}"));
    }
    Ok(String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

fn udid() -> String {
    setting("CHASM_LIVE_UDID").expect("run these with tests/live.sh")
}

fn capture() -> (Capture, FrameClient, Receiver<CaptureEvent>) {
    let xcode = Command::new("xcode-select").arg("-p").output().unwrap();
    let config = CaptureConfig {
        udid: udid(),
        device_set: setting("CHASM_LIVE_SET").map(Into::into),
        developer_dir: String::from_utf8(xcode.stdout).unwrap().trim().into(),
        service: format!("dev.chasm.input-live.{}", std::process::id()),
    };
    let (events, happened) = mpsc::channel();
    let capture = Capture::start(&config, events).unwrap();
    let viewer = FrameClient::connect(&config.service, true, |_| {});
    (capture, viewer, happened)
}

/// Asks again until `found` is satisfied.
#[track_caller]
fn wait_for<T>(what: &str, limit: Duration, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(it) = found() {
            return it;
        }
        assert!(started.elapsed() < limit, "no {what} within {limit:?}");
        sleep(Duration::from_millis(30));
    }
}

/// Long enough for a Mac that is busy with other things.
const SOON: Duration = Duration::from_secs(20);
/// Long enough for what the system starts up for, such as its first alert,
/// which took a minute on a busy Mac.
const SLOW: Duration = Duration::from_secs(120);

/// Opens or closes a folding device and waits until its other screen is on.
fn unfold(sim: &Simulator, open: bool) {
    sim.set_hinge(if open { 180.0 } else { 0.0 }).unwrap();
    wait_for("other screen", SOON, || {
        let on_inner = sim.screen().ok()?.panel.width > INNER_WIDTH;
        (on_inner == open).then_some(())
    });
}

/// Between the widths of an iPhone Duo's two screens.
const INNER_WIDTH: f64 = 550.0;

impl Fixture {
    /// Opens the device with the app freshly launched on one of its screens.
    fn on(screen: &str) -> Self {
        let helper_dir = tempfile::tempdir().unwrap();
        let options = Options {
            device_set: setting("CHASM_LIVE_SET").map(Into::into),
            helper_dir: Some(helper_dir.path().to_owned()),
        };
        let sim = Simulator::open(&udid(), options).unwrap();
        if setting("CHASM_LIVE_UNFOLDED").is_some() {
            unfold(&sim, true);
        }
        let (capture, viewer, captured) = capture();
        let container = simctl(&["get_app_container", &udid(), APP, "data"]);
        let fixture = Self {
            sim,
            log: PathBuf::from(container).join("Documents/log.jsonl"),
            capture,
            _viewer: viewer,
            captured,
            shown: Cell::default(),
            helper_dir,
        };
        fixture.launch(screen);
        fixture.sim.connect().unwrap();
        fixture
    }

    fn launch(&self, screen: &str) {
        self.launch_over(screen, "");
    }

    /// Launches it with what `over` names open over the screen.
    fn launch_over(&self, screen: &str, over: &str) {
        self.launch_with(screen, &["-over", over]);
    }

    fn launch_with(&self, screen: &str, args: &[&str]) {
        let _ = std::fs::remove_file(&self.log);
        // Right after a boot the system refuses for a while.
        wait_for("launch", SLOW, || {
            let udid = udid();
            let launch = ["launch", "--terminate-running-process", &udid, APP];
            let screen = ["-screen", screen];
            try_simctl(&[&launch[..], &screen, args].concat()).ok()
        });
        wait_for("active app", SLOW, || self.events("active").pop());
        // Its accessibility comes up after it.
        wait_for("tree", SLOW, || self.sim.tree(Scope::OnScreen).ok());
    }

    fn events(&self, kind: &str) -> Vec<Value> {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["e"] == kind)
            .collect()
    }

    #[track_caller]
    fn event(&self, kind: &str) -> Value {
        wait_for(kind, SOON, || self.events(kind).pop())
    }

    /// Waits for an event of `kind` whose `field` is `value`.
    #[track_caller]
    fn event_with(&self, kind: &str, field: &str, value: impl Into<Value>) {
        let value = value.into();
        let what = format!("{kind} with {value}");
        let came = || self.events(kind).iter().any(|e| e[field] == value);
        let started = Instant::now();
        while !came() {
            if started.elapsed() > SOON {
                let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                let last: Vec<_> = log.lines().rev().take(12).collect();
                panic!("no {what} within {SOON:?}, but, the last first: {last:#?}");
            }
            sleep(Duration::from_millis(50));
        }
    }

    /// Waits until taps are computed for the way up that the pictures have.
    #[track_caller]
    fn is_turned_as_the_picture(&self, when: &str) {
        if setting("CHASM_LIVE_UNFOLDED").is_some() {
            return;
        }
        wait_for(&format!("same way up, {when}"), SOON, || {
            for event in self.captured.try_iter() {
                if let CaptureEvent::Geometry(geometry) = event {
                    self.shown.set(geometry.orientation);
                }
            }
            let shown = match self.shown.get() {
                Shown::Portrait => Rotation::Upright,
                Shown::PortraitUpsideDown => Rotation::UpsideDown,
                Shown::LandscapeRight => Rotation::Counterclockwise,
                Shown::LandscapeLeft => Rotation::Clockwise,
            };
            (self.sim.screen().ok()?.rotation == shown).then_some(())
        });
    }

    fn try_act(&self, action: &Action) -> Result<Outcome, ActError<SimulatorError>> {
        let mut acting = Acting {
            app: self,
            touches: self.sim.touches(),
            started: Instant::now(),
            programs: None,
        };
        act::act(&mut acting, action, None, SettlePolicy::default())
    }

    #[track_caller]
    fn act(&self, action: Action) -> Outcome {
        match self.try_act(&action) {
            Ok(outcome) => outcome,
            Err(error) => panic!("{action:?}: {error}"),
        }
    }

    #[track_caller]
    fn enter(&self, field: Target, text: &str, replace: bool) -> Outcome {
        self.act(typing(field, text, replace))
    }
}

/// The device as an action drives it, by the calls that the device shim makes.
struct Acting<'a> {
    app: &'a Fixture,
    touches: TouchStream,
    started: Instant,
    programs: Option<Programs>,
}

impl Device for Acting<'_> {
    type Error = SimulatorError;

    fn read_tree(&mut self) -> Result<UiTree, SimulatorError> {
        self.app.sim.tree(Scope::Everything)
    }

    fn send(&mut self, event: &InputEvent) -> Result<(), SimulatorError> {
        let sim = &self.app.sim;
        // A connection that was lost in the middle of a gesture is reported by
        // the rest of the gesture.
        if !matches!(event, InputEvent::TouchMove(_) | InputEvent::TouchUp) {
            sim.connect()?;
        }
        match event {
            InputEvent::TouchDown { contacts, edge } => self.touches.down(*contacts, *edge),
            InputEvent::TouchMove(contacts) => self.touches.move_to(*contacts),
            InputEvent::TouchUp => self.touches.up(),
            InputEvent::KeyDown(key) => sim.key(*key, true),
            InputEvent::KeyUp(key) => sim.key(*key, false),
            InputEvent::ButtonDown(button) => sim.button(*button, true),
            InputEvent::ButtonUp(button) => sim.button(*button, false),
            InputEvent::Text(text) => {
                let mut entry = sim.entry()?;
                entry.type_text(text)?;
                entry.finish()
            }
            InputEvent::SetValue { element, text } => {
                let mut entry = sim.entry()?;
                entry.set_value(*element, text)?;
                entry.finish()
            }
            InputEvent::Rotate(orientation) => sim.rotate(*orientation),
        }
    }

    fn key_layout(&mut self) -> Result<KeyLayout, SimulatorError> {
        self.app.sim.key_layout()
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn wait(&mut self, time: Duration) -> bool {
        sleep(time);
        true
    }

    fn is_at_rest(&mut self) -> bool {
        self.app.capture.is_at_rest()
    }

    fn is_turning(&mut self) -> bool {
        self.app.sim.is_turning(self.app.capture.still_for())
    }

    fn note_programs(&mut self, front: i32) {
        self.programs = Programs::beside(front);
    }

    fn has_new_program(&mut self) -> bool {
        self.programs.as_ref().is_some_and(Programs::has_new)
    }
}

fn typing(field: Target, text: &str, replace: bool) -> Action {
    Action::Type {
        field: Some(field),
        text: text.into(),
        replace,
    }
}

fn id(identifier: &str) -> Target {
    Target::Query(Query {
        identifier: Some(identifier.into()),
        ..Query::default()
    })
}

fn label(label: &str) -> Target {
    Target::Query(Query {
        label: Some(label.into()),
        ..Query::default()
    })
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn everything_is_available() {
    let app = Fixture::on("touch");
    app.act(Action::Tap(id("mark-4")));
    let capabilities = app.sim.probe();
    for capability in Capability::ALL {
        let answer = capabilities.get(capability);
        assert_eq!(answer, Some(&Availability::Available), "{capability}");
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_tap_reports_what_it_changed() {
    let app = Fixture::on("main");
    let outcome = app.act(Action::Tap(id("target-4")));
    app.event_with("tap", "id", 4);
    assert_eq!(outcome.stop, StopReason::Settled);
    assert_eq!(outcome.diff.changed.len(), 1, "{:?}", outcome.diff);
    assert_eq!(outcome.diff.changed[0].after.name(), "Taps 1");

    // The label changes twice, the second time 0.7 s later.
    let outcome = app.act(Action::Tap(id("load")));
    let status = outcome
        .tree
        .nodes
        .iter()
        .find(|n| n.identifier.as_deref() == Some("status"));
    assert_eq!(status.unwrap().name(), "Loaded 1");

    let outcome = app.act(Action::Tap(id("ticker")));
    assert_eq!(outcome.stop, StopReason::Settled);
    assert_eq!(outcome.noisy.len(), 1, "{:?}", outcome.noisy);
    let outcome = app.act(Action::Tap(id("endless")));
    assert_eq!(outcome.stop, StopReason::StillBusy);
    assert_eq!(outcome.busy.len(), 1);
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_reused_cell_is_not_tapped() {
    let app = Fixture::on("main");
    let list = app.act(Action::Tap(id("list"))).tree;
    let row = list
        .nodes
        .iter()
        .find(|n| n.name() == "Row 3")
        .unwrap()
        .clone();
    for _ in 0..3 {
        app.act(Action::Swipe(None, Direction::Up));
    }
    let result = app.try_act(&Action::Tap(Target::Element(row.element)));
    assert!(
        matches!(result, Err(ActError::Stale { .. } | ActError::OffScreen(_))),
        "{result:?}"
    );
    assert!(app.events("row").is_empty());
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn touches_arrive_as_they_are_streamed() {
    let app = Fixture::on("touch");
    let bounds = app.sim.screen().unwrap().bounds();
    let at = |i: u32| Point::new(60.0 + f64::from(i), bounds.height * 0.3);
    let mut finger = app.sim.touches();
    finger.down(Contacts::One(at(0)), None).unwrap();
    app.event_with("touch", "phase", "down");
    for i in 1..=100 {
        finger.move_to(Contacts::One(at(i))).unwrap();
        sleep(Duration::from_millis(8));
    }
    // It is still down, and the app has followed it.
    wait_for("the last move", SOON, || {
        let last = app.events("touch").pop()?;
        let x = last["points"][0][0].as_f64()?;
        (last["phase"] == "move" && (x - at(100).x).abs() < 0.1).then_some(())
    });
    finger.up().unwrap();
    app.event_with("touch", "phase", "up");
    let moves = app
        .events("touch")
        .iter()
        .filter(|e| e["phase"] == "move")
        .count();
    assert!(moves >= 30, "only {moves} moves");
    assert_eq!(finger.up(), Err(SimulatorError::NoTouch));

    // The latest touch wins, and the earlier one learns of it.
    finger.down(Contacts::One(at(0)), None).unwrap();
    app.act(Action::Pinch(Target::Point(Point::new(200.0, 300.0)), 2.0));
    assert_eq!(
        finger.move_to(Contacts::One(at(9))),
        Err(SimulatorError::TouchTaken)
    );
    let two = |e: &Value| e["points"].as_array().unwrap().len() == 2;
    assert!(app.events("touch").iter().any(two));

    // A second finger joins the first and leaves it again.
    let count = |phase: &str| {
        let events = app.events("touch");
        let of_phase = events.iter().filter(|e| e["phase"] == phase);
        // Two at nearly the same time arrive as one event.
        of_phase.filter_map(|e| e["changed"].as_u64()).sum::<u64>()
    };
    let (downs, ups) = (count("down"), count("up"));
    finger.down(Contacts::One(at(0)), None).unwrap();
    finger.move_to(Contacts::Two(at(0), at(90))).unwrap();
    wait_for("the second finger", SOON, || {
        (count("down") == downs + 2).then_some(())
    });
    finger.move_to(Contacts::One(at(0))).unwrap();
    wait_for("its end", SOON, || (count("up") == ups + 1).then_some(()));
    finger.up().unwrap();
    wait_for("both ends", SOON, || (count("up") == ups + 2).then_some(()));

    // Neither dropping a stream nor `release` leaves a finger down.
    let lifted = || {
        app.events("touch")
            .iter()
            .filter(|e| e["phase"] == "up")
            .count()
    };
    let before = lifted();
    let mut dropped = app.sim.touches();
    dropped.down(Contacts::One(at(50)), None).unwrap();
    drop(dropped);
    wait_for("the dropped touch's end", SOON, || {
        (lifted() > before).then_some(())
    });
    let mut held = app.sim.touches();
    held.down(Contacts::One(at(50)), None).unwrap();
    app.sim.release().unwrap();
    wait_for("the released touch's end", SOON, || {
        (lifted() > before + 1).then_some(())
    });
}

/// A drag as `chasm device drag` does it.
fn drag(from: Target, to: End, hold: u64) -> Action {
    Action::Drag {
        from,
        to,
        time: Duration::from_millis(500),
        hold: Duration::from_millis(hold),
        rest: Duration::from_millis(200),
    }
}

/// Long enough for iOS to pick up what is held.
const PICKS_UP: u64 = 700;

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_row_is_picked_up_and_put_in_anothers_place() {
    let app = Fixture::on("rows");
    for (screen, name) in [("rows", "Song"), ("swift-rows", "Task")] {
        let row = |n: u32| label(&format!("{name} {n}"));
        let order = |rows: [u32; 6]| rows.map(|n| format!("{name} {n}")).join(",");
        for _ in 0..3 {
            app.launch(screen);
            app.act(drag(row(2), End::Target(row(5)), PICKS_UP));
            app.event_with("order", "v", order([1, 3, 4, 5, 2, 6]));
            app.act(drag(row(2), End::Target(row(1)), PICKS_UP));
            app.event_with("order", "v", order([2, 1, 3, 4, 5, 6]));
        }
        // Without a rest it only scrolls, and doesn't fly on.
        app.launch(screen);
        app.act(drag(row(9), End::Target(row(4)), 0));
        assert!(app.events("order").is_empty());
    }
    // A row's grip has to be held as well.
    app.launch_with("rows", &["-grips", "YES"]);
    let grip = |n: u32| label(&format!("Reorder Song {n}"));
    app.act(drag(grip(2), End::Target(grip(5)), PICKS_UP));
    app.event_with("order", "v", "Song 1,Song 3,Song 4,Song 5,Song 2,Song 6");
    // Once it is still, the list went no further than the finger, which iOS
    // takes to scroll after 10 points.
    app.launch("rows");
    let place = |row: &str| {
        let tree = app.sim.tree(Scope::OnScreen).unwrap();
        let row = tree.nodes.iter().find(|n| n.name() == row);
        row.and_then(|n| n.frame).unwrap().y
    };
    let way = place("Song 9") - place("Song 4");
    let before = place("Song 12");
    app.act(drag(label("Song 9"), End::Target(label("Song 4")), 0));
    let after = wait_for("still list", SOON, || {
        let at = place("Song 12");
        sleep(Duration::from_secs(1));
        (at == place("Song 12")).then_some(at)
    });
    let went = before - after;
    assert!(went > way / 2.0 && went <= way - 10.0, "{went} of {way}");
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_slider_goes_to_a_share_of_its_track() {
    let app = Fixture::on("controls");
    for (slider, event) in [("old-slider", "volume"), ("new-slider", "brightness")] {
        for share in [0.75, 0.1, 1.0, 0.0, 0.5] {
            app.act(drag(id(slider), End::Share(share), 0));
            let value = app.events(event).pop().unwrap()["v"].as_f64().unwrap();
            let near = if share == 0.0 || share == 1.0 {
                0.0
            } else {
                1.0
            };
            assert!(
                (value - share * 100.0).abs() <= near,
                "{slider} {share}: {value}"
            );
        }
    }
    // One of five steps that tells no percentage.
    for (share, songs) in [(0.75, 30), (0.0, 0), (1.0, 40), (0.5, 20)] {
        app.act(drag(label("Songs"), End::Share(share), 0));
        app.event_with("songs", "v", songs);
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_card_is_dropped_in_another_column() {
    let app = Fixture::on("board");
    for _ in 0..3 {
        app.launch("board");
        app.act(drag(label("Paint"), End::Target(label("Saw")), PICKS_UP));
        app.event_with("dropped", "v", "Paint in Done");
        app.act(drag(label("Paint"), End::Target(label("Todo")), PICKS_UP));
        app.event_with("dropped", "v", "Paint in Todo");
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn two_taps_are_one_double_tap() {
    let app = Fixture::on("controls");
    for n in 1..=5 {
        app.act(Action::DoubleTap(label("Card")));
        app.event_with("liked", "n", n);
    }
    assert!(app.events("opened").is_empty());
    app.launch("photo");
    app.act(Action::DoubleTap(label("Photo")));
    app.event("twice");
    app.event_with("zoomed", "v", 3);
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_pinch_zooms_a_photo_and_a_map() {
    let app = Fixture::on("photo");
    for target in ["Photo", "Sign"] {
        for (scale, least, most) in [(2.0, 1.85, 2.15), (0.5, 0.45, 0.55)] {
            app.launch("photo");
            app.act(Action::Pinch(label(target), scale));
            let zoomed = app.event("zoomed")["v"].as_f64().unwrap();
            assert!(
                (least..=most).contains(&zoomed),
                "{target} {scale}: {zoomed}"
            );
        }
    }
    let span = |app: &Fixture| app.event("region")["v"].as_f64().unwrap();
    for (scale, least, most) in [(2.0, 1.5, 2.6), (0.5, 0.38, 0.7)] {
        app.launch("map");
        app.event("region");
        let before = span(&app);
        app.act(Action::Pinch(id("map"), scale));
        let zoomed = wait_for("another region", SOON, || {
            let now = before / span(&app);
            (now != 1.0).then_some(now)
        });
        assert!((least..=most).contains(&zoomed), "map {scale}: {zoomed}");
    }
}

/// Each orientation and how many quarters clockwise it turns the interface.
const ORIENTATIONS: [(Orientation, usize); 4] = [
    (Orientation::LandscapeLeft, 1),
    (Orientation::LandscapeRight, 3),
    (Orientation::PortraitUpsideDown, 2),
    (Orientation::Portrait, 0),
];

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn the_home_screen_is_driven_in_every_orientation() {
    let app = Fixture::on("touch");
    app.act(Action::Tap(id("mark-4")));
    for (orientation, _) in ORIENTATIONS {
        app.act(Action::PressButton(Button::Home));
        app.act(Action::Rotate(orientation));
        // An iPad's home screen ignores touches for about a second after a half
        // turn, without a sign of it in the tree.
        sleep(Duration::from_millis(1500));
        let opened = app.act(Action::Tap(id("Safari")));
        let home = opened.target.unwrap();
        // The system opens it in its own time.
        wait_for(&format!("Safari, {orientation:?}"), SOON, || {
            let tree = app.sim.tree(Scope::OnScreen).ok()?;
            (tree.get(home.element.number).is_none()).then_some(())
        });
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn taps_land_in_every_orientation() {
    let app = Fixture::on("touch");
    app.act(Action::Rotate(Orientation::Portrait));
    // A panel may be mounted on its side, as the inner one of an iPhone Duo.
    let upright = app.sim.screen().unwrap().rotation;
    let turned = |quarters: usize| {
        let all = [
            Rotation::Upright,
            Rotation::Clockwise,
            Rotation::UpsideDown,
            Rotation::Counterclockwise,
        ];
        let from = all.iter().position(|r| *r == upright).unwrap();
        all[(from + quarters) % 4]
    };
    let mut before = upright;
    for (orientation, quarters) in ORIENTATIONS {
        let rotation = app.act(Action::Rotate(orientation)).tree.screen.rotation;
        // An iPhone without a home button has no upside down.
        let expected =
            if orientation == Orientation::PortraitUpsideDown && rotation != turned(quarters) {
                before
            } else {
                turned(quarters)
            };
        assert_eq!(rotation, expected, "{orientation:?}");
        before = expected;
        for mark in 0..5 {
            let seen = app.events("mark").len();
            app.act(Action::Tap(id(&format!("mark-{mark}"))));
            let tapped = wait_for(&format!("tap on {mark}, {orientation:?}"), SOON, || {
                app.events("mark").get(seen).cloned()
            });
            assert_eq!(tapped["id"], mark, "{orientation:?}");
        }
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_folding_device_is_driven_on_either_screen() {
    let app = Fixture::on("touch");
    if let Err(error) = app.sim.set_hinge(0.0) {
        assert_eq!(error, SimulatorError::Unavailable("a hinge".into()));
        return;
    }
    for open in [false, true, false, true, false] {
        unfold(&app.sim, open);
        // The system ignores touches while it moves to the other screen.
        sleep(Duration::from_millis(1500));
        let seen = app.events("mark").len();
        app.act(Action::Tap(id("mark-3")));
        wait_for(&format!("tap, open: {open}"), SOON, || {
            app.events("mark").get(seen).cloned()
        });
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_arrives_exactly() {
    let app = Fixture::on("fields");
    for text in ["plain ASCII", " Größe 日本語 👩‍👩‍👧", " \"quotes\" -- it's"] {
        let typed = app.enter(id("plain"), text, false).typed;
        assert_eq!(typed, Some(Confirmation::Exact), "{text}");
    }
    app.event_with(
        "field",
        "v",
        "plain ASCII Größe 日本語 👩‍👩‍👧 \"quotes\" -- it's",
    );
    let long = "lorem ipsum ".repeat(50);
    let typed = app.enter(id("plain"), &long, true).typed;
    assert_eq!(typed, Some(Confirmation::Exact));
    app.event_with("field", "v", long);

    // A secure field takes keys or its value whole, and is never quoted.
    let secret = app.enter(id("secret"), "pA5s!w", false);
    assert_eq!(secret.typed, Some(Confirmation::LengthOnly));
    app.event_with("field", "v", "pA5s!w");
    assert!(!format!("{secret:?}").contains("pA5s!w"));
    let added = app.try_act(&typing(id("secret"), "ä", false));
    assert!(
        matches!(
            added,
            Err(ActError::Refused(TypeRefusal::SecureFieldNotEmpty))
        ),
        "{added:?}"
    );
    app.enter(id("secret"), "Größe漢", true);
    app.event_with("field", "v", "Größe漢");

    app.enter(id("number"), "42", false);
    app.event_with("field", "v", "42");
    let cleared = app.enter(id("plain"), "", true).typed;
    assert_eq!(cleared, Some(Confirmation::Exact));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_goes_only_to_the_field_at_the_point() {
    let app = Fixture::on("fields");
    // A test before it may have left it turned.
    app.act(Action::Rotate(Orientation::Portrait));
    let refuses = |point| {
        let refused = app.try_act(&typing(Target::Point(point), "lost", true));
        assert!(matches!(refused, Err(ActError::Refused(_))), "{refused:?}");
    };
    // On a key. The keyboard goes away once text is typed.
    app.act(Action::Tap(id("plain")));
    let keyboard = wait_for("the keyboard", SOON, || {
        app.sim.tree(Scope::OnScreen).ok()?.keyboard()
    });
    refuses(keyboard.center());
    assert!(app.events("field").is_empty());

    let tree = app.enter(id("plain"), "kept", false).tree;
    let place = |name: &str| {
        let named = |n: &&Node| n.identifier.as_deref() == Some(name);
        let field = tree.nodes.iter().find(named).unwrap();
        field.frame.unwrap().center()
    };
    // Below the last field, where there is none.
    let mut nowhere = place("number");
    nowhere.y += 60.0;
    refuses(nowhere);
    let secret = app.enter(Target::Point(place("secret")), "pA5s", true);
    assert_eq!(secret.typed, Some(Confirmation::LengthOnly));
    app.event_with("field", "v", "pA5s");
    let plain = app
        .events("field")
        .into_iter()
        .rfind(|e| e["id"] == "plain");
    assert_eq!(plain.unwrap()["v"], "kept");
    let again = app.enter(Target::Point(place("plain")), "new", true);
    assert_eq!(again.typed, Some(Confirmation::Exact));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_cut_inside_an_emoji_hides_nothing() {
    let app = Fixture::on("broken");
    let outcome = app.act(Action::Tap(id("broken")));
    assert_eq!(outcome.target.unwrap().name(), "Cut \u{fffd}");
    app.event("broken");
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn what_goes_on_under_a_tab_bar_is_tapped_beside_it() {
    let app = Fixture::on("tabs");
    let tree = app.sim.tree(Scope::OnScreen).unwrap();
    let bars = tree.nodes.iter().filter(|n| n.class.contains("TabBar"));
    let bars: Vec<_> = bars.filter_map(|n| n.visible).collect();
    assert!(!bars.is_empty());
    app.act(Action::Tap(id("picture")));
    let y = app.event("picture")["y"].as_f64().unwrap();
    assert!(bars.iter().all(|b| y < b.y || y > b.y + b.height), "{y}");
    let height = tree.screen.bounds().height;
    assert!((height * 0.2..height * 0.8).contains(&y), "{y} of {height}");
    // The bar's own parts are tapped where they are. An iPad may list each
    // twice, one in the other.
    let second = tree.nodes.iter().rfind(|n| n.name() == "Second").unwrap();
    app.act(Action::Tap(Target::Element(second.element)));
    let tree = app.sim.tree(Scope::OnScreen).unwrap();
    assert!(!tree.nodes.iter().any(|n| n.name() == "Picture"));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn what_the_app_opened_covers_its_screen() {
    let app = Fixture::on("shop");
    let adds = |tree: &UiTree| -> Vec<Node> {
        let adds = tree.nodes.iter().filter(|n| n.name() == "Add");
        adds.cloned().collect()
    };
    let shown = |app: &Fixture| adds(&app.sim.tree(Scope::OnScreen).unwrap());
    assert!(shown(&app).len() > 5);
    for (over, what) in [
        ("sheet", "a sheet"),
        ("half", "a sheet"),
        ("cover", "another screen"),
        ("popover", "a popover"),
        ("dialog", "an alert"),
        ("alert", "an alert"),
    ] {
        app.launch_over("shop", over);
        wait_for(over, SOON, || shown(&app).is_empty().then_some(()));
        let behind = adds(&app.sim.tree(Scope::Everything).unwrap());
        let told = behind[0].behind.clone().unwrap_or_default();
        assert!(told.starts_with(what), "{over}: {told}");
        let tapped = app.try_act(&Action::Tap(Target::Element(behind[0].element)));
        let covered = matches!(&tapped, Err(ActError::Covered { by, .. }) if *by == told);
        assert!(covered, "{over}: {tapped:?}");
        assert!(app.events("add").is_empty() && app.events("closed").is_empty());
        if !matches!(over, "dialog" | "alert") {
            app.act(Action::Tap(label("Save")));
            app.event("save");
            let disabled = app.try_act(&Action::Tap(label("Wait")));
            assert!(matches!(disabled, Err(ActError::Disabled(_))), "{over}");
        }
    }
    app.launch_over("shop", "half");
    let close = wait_for("region", SOON, || {
        let tree = app.sim.tree(Scope::OnScreen).ok()?;
        let region = |n: &&Node| n.identifier.as_deref() == Some("PopoverDismissRegion");
        tree.nodes.iter().find(region).cloned()
    });
    app.act(Action::Tap(Target::Element(close.element)));
    app.event("closed");
    // Beside this one the app can be used.
    app.launch_over("shop", "beside");
    let first = wait_for("sheet", SOON, || {
        let tree = app.sim.tree(Scope::OnScreen).ok()?;
        tree.nodes.iter().find(|n| n.name() == "Save")?;
        adds(&tree).into_iter().next()
    });
    app.act(Action::Tap(Target::Element(first.element)));
    app.event_with("add", "n", 1);
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_calendar_is_closed_by_a_tap_beside_it() {
    let app = Fixture::on("shop");
    app.launch_over("shop", "details");
    let region = |tree: &UiTree| {
        let region = |n: &&Node| n.identifier.as_deref() == Some("PopoverDismissRegion");
        tree.nodes.iter().find(region).cloned()
    };
    let shown = || app.sim.tree(Scope::OnScreen).ok();
    app.act(Action::Tap(label("Date Picker")));
    let close = wait_for("calendar", SOON, || region(&shown()?));
    app.act(Action::Tap(Target::Element(close.element)));
    wait_for("no calendar", SOON, || {
        region(&shown()?).is_none().then_some(())
    });
    assert!(app.events("date").is_empty());
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn the_keyboard_button_brings_up_the_keyboard_and_text_leaves_it() {
    let app = Fixture::on("fields");
    app.enter(id("plain"), "one", true);
    let is_up = || app.sim.tree(Scope::OnScreen).ok()?.keyboard();
    if is_up().is_some() {
        // Before iOS 27 it stays away only once a key was pressed.
        app.act(Action::PressButton(Button::Keyboard));
        wait_for("no keyboard", SOON, || is_up().is_none().then_some(()));
    }
    app.act(Action::PressButton(Button::Keyboard));
    wait_for("the keyboard", SOON, is_up);
    app.enter(id("plain"), " two", false);
    app.event_with("field", "v", "one two");
    assert!(is_up().is_some());
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_tap_waits_for_a_sheet_that_slides_in() {
    let app = Fixture::on("shop");
    for (over, moving) in [("half", "NO"), ("sheet", "NO"), ("half", "YES")] {
        app.launch_with("shop", &["-later", over, "-moving", moving]);
        let save = wait_for("sheet", SOON, || {
            let tree = app.sim.tree(Scope::OnScreen).ok()?;
            tree.nodes.into_iter().find(|n| n.name() == "Save")
        });
        app.act(Action::Tap(Target::Element(save.element)));
        app.event("save");
        assert!(app.events("closed").is_empty(), "{over}");
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn the_buttons_of_a_bar_are_back_when_its_menu_has_closed() {
    let app = Fixture::on("shop");
    let sort = button(&app.sim.tree(Scope::OnScreen).unwrap(), "Sort").unwrap();
    for way in ["By price", "By name"] {
        let menu = app.act(Action::Tap(sort.clone())).tree;
        let after = app.act(Action::Tap(button(&menu, way).unwrap())).tree;
        for name in ["Sort", "Pay"] {
            assert!(button(&after, name).is_some(), "no {name} after {way}");
        }
    }
    // Closed without a wait, the next tap has the button all the same.
    app.act(Action::Tap(sort.clone()));
    let mut touches = app.sim.touches();
    let beside = Point { x: 60.0, y: 600.0 };
    touches.down(Contacts::One(beside), None).unwrap();
    sleep(Duration::from_millis(60));
    touches.up().unwrap();
    sleep(Duration::from_millis(700));
    let menu = app.act(Action::Tap(sort)).tree;
    assert!(button(&menu, "By price").is_some());
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_picker_opens_from_its_row() {
    let app = Fixture::on("shop");
    let choose = |from: &str, to: &str| {
        let form = app.sim.tree(Scope::OnScreen).unwrap();
        let picker = button(&form, &format!("Priority, {from}")).unwrap();
        let menu = app.act(Action::Tap(picker)).tree;
        app.act(Action::Tap(button(&menu, to).unwrap()));
        app.event_with("priority", "v", to);
    };
    for (turned, other) in [
        (Orientation::Portrait, "High"),
        (Orientation::LandscapeLeft, "Low"),
    ] {
        app.launch_over("shop", "details");
        app.act(Action::Rotate(turned));
        choose("None", other);
        choose(other, "None");
    }
    app.act(Action::Rotate(Orientation::Portrait));
}

/// The button in `tree` whose name starts with `name`. iOS 26 has the items
/// of a menu a second time, as something else.
fn button(tree: &UiTree, name: &str) -> Option<Target> {
    (tree.nodes.iter())
        .find(|n| n.kind == Kind::Button && n.name().starts_with(name))
        .map(|n| Target::Element(n.element))
}

/// How long commands take, for comparing builds.
#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn how_long_an_action_takes_is_told() {
    let app = Fixture::on("shop");
    let median = |mut took: Vec<Duration>| {
        took.sort();
        took[took.len() / 2]
    };
    let still = (0..9).map(|_| {
        let tab = app.act(Action::Tap(label("Goods"))).timing;
        tab.resolve + tab.settle
    });
    eprintln!("a tap that changes nothing: {:?}", median(still.collect()));
    let open = (0..5).map(|_| {
        let sort = button(&app.sim.tree(Scope::OnScreen).unwrap(), "Sort").unwrap();
        let menu = app.act(Action::Tap(sort)).timing;
        app.act(Action::Tap(Target::Point(Point { x: 60.0, y: 600.0 })));
        menu.resolve + menu.settle
    });
    eprintln!("a menu that opens: {:?}", median(open.collect()));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn what_takes_the_keys_is_told() {
    let app = Fixture::on("login");
    let takes = |taker: Taker| {
        wait_for(&format!("{taker:?}"), SOON, || {
            let focus = app.sim.focus().ok()?;
            (focus.taker == taker && focus.process > 0).then_some(())
        });
    };
    app.act(Action::Tap(id("user")));
    takes(Taker::Field);
    let keyboard = app.sim.tree(Scope::OnScreen).unwrap().keyboard().unwrap();
    let bounds = app.sim.screen().unwrap().bounds();
    assert!(keyboard.y > bounds.height * 0.3 && keyboard.height > 100.0);

    // Entered in two steps, the first of which doesn't wait for the device.
    let mut entry = app.sim.entry().unwrap();
    entry.type_text("ab").unwrap();
    entry.type_text("c").unwrap();
    entry.finish().unwrap();
    app.event_with("login", "n", 3);
    // One that is dropped unfinished leaves nothing for the next request.
    let mut entry = app.sim.entry().unwrap();
    entry.type_text("d").unwrap();
    drop(entry);
    takes(Taker::Field);

    app.act(Action::Tap(id("password")));
    takes(Taker::SecureField);
    let field = app.sim.tree(Scope::OnScreen).unwrap();
    let field = field.focused().unwrap().element;
    let mut entry = app.sim.entry().unwrap();
    entry.set_value(field, "secret").unwrap();
    entry.finish().unwrap();
    app.event_with("login", "n", 6);
    takes(Taker::SecureField);

    app.act(Action::Tap(id("eye")));
    takes(Taker::Field);
    // Its own view for digits takes the keys and isn't told as a field.
    app.act(Action::Tap(id("code")));
    takes(Taker::Nothing);
    let mut entry = app.sim.entry().unwrap();
    entry.type_text("7").unwrap();
    entry.finish().unwrap();
    app.event_with("code", "n", 1);
    app.act(Action::PressButton(Button::Home));
    takes(Taker::Nothing);
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn the_keyboard_is_found_in_every_orientation() {
    let app = Fixture::on("login");
    app.act(Action::Tap(id("user")));
    for (typed, (orientation, _)) in ORIENTATIONS.into_iter().enumerate() {
        app.act(Action::Rotate(orientation));
        app.is_turned_as_the_picture(&format!("{orientation:?}"));
        let key = wait_for(&format!("the keyboard, {orientation:?}"), SOON, || {
            let tree = app.sim.tree(Scope::OnScreen).ok()?;
            let bounds = tree.screen.bounds();
            let keyboard = tree.keyboard()?;
            let bottom = keyboard.y + keyboard.height;
            let along_the_bottom = keyboard.y > bounds.height * 0.2
                && keyboard.width > bounds.width * 0.6
                && bottom > bounds.height * 0.9;
            let key = tree
                .nodes
                .iter()
                .find(|n| n.kind == Kind::Key && n.name().eq_ignore_ascii_case("g"))?;
            along_the_bottom.then_some(key.element)
        });
        app.act(Action::Tap(Target::Element(key)));
        app.event_with("login", "n", typed + 1);
    }
}

/// The layout is the new one from when the turn begins, whatever the picture
/// still shows.
#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_tap_during_a_turn_lands() {
    let app = Fixture::on("touch");
    let turns = [Orientation::LandscapeLeft, Orientation::LandscapeRight];
    let turns = turns.into_iter().chain([Orientation::Portrait]).cycle();
    for (n, (orientation, after)) in turns.zip([0, 30, 100, 200, 300, 500]).enumerate() {
        app.sim.connect().unwrap();
        app.sim.rotate(orientation).unwrap();
        sleep(Duration::from_millis(after));
        let seen = app.events("mark").len();
        app.act(Action::Tap(id(&format!("mark-{}", n % 5))));
        wait_for(
            &format!("mark, {orientation:?} after {after} ms"),
            SOON,
            || (app.events("mark").len() > seen).then_some(()),
        );
        assert_eq!(app.event("mark")["id"], n % 5);
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_web_page_is_read_and_driven() {
    let app = Fixture::on("web");
    // The first page after a boot takes a while.
    wait_for("the page", SLOW, || {
        let tree = app.sim.tree(Scope::OnScreen).ok()?;
        tree.nodes
            .iter()
            .any(|n| n.name() == "Press me")
            .then_some(())
    });
    // A page that has just loaded may ignore a tap, which the outcome tells.
    let first = app.act(Action::Tap(label("Press me")));
    sleep(Duration::from_secs(1));
    if app.events("web").is_empty() {
        assert!(first.unanswered);
        app.act(Action::Tap(label("Press me")));
    }
    app.event_with("web", "v", "press");
    let typed = app.enter(label("Query"), "hei höö", false).typed;
    assert_eq!(typed, Some(Confirmation::Exact));
    let secret = app.enter(label("Password"), "s3cret", false);
    assert_eq!(secret.typed, Some(Confirmation::LengthOnly));
    app.event_with("web", "v", "s3cret");
    // It has no keys, and the page is still told.
    app.enter(label("Password"), "Größe漢", true);
    app.event_with("web", "v", "Größe漢");
    let typed = app.enter(label("Query"), "new", true).typed;
    assert_eq!(typed, Some(Confirmation::Exact));
    app.event_with("web", "v", "new");
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn swiftui_and_deep_views_work_too() {
    let app = Fixture::on("main");
    app.act(Action::Tap(id("swiftui")));
    app.act(Action::Tap(id("s-add")));
    app.event_with("s-tap", "n", 1);
    app.enter(id("s-field"), "Ünï", false);
    app.event_with("s-text", "v", "Ünï");
    app.enter(id("s-secret"), "abc", false);
    app.event_with("s-secret", "v", "abc");

    app.launch("deep");
    app.act(Action::Tap(id("deep")));
    app.event("deep");
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_system_alert_is_seen_and_answered() {
    // Only a fresh app asks.
    let udid = udid();
    simctl(&["uninstall", &udid, APP]);
    let bundle = setting("CHASM_LIVE_APP").expect("run these with tests/live.sh");
    simctl(&["install", &udid, &bundle]);
    let app = Fixture::on("main");
    let has_alert = |t: &UiTree| t.nodes.iter().any(|n| n.kind == Kind::Alert);
    let shown = app.act(Action::Tap(id("ask"))).tree;
    app.event("ask");
    if !has_alert(&shown) {
        // On a slow Mac it comes after the app has been still for a while.
        wait_for("the alert", SLOW, || {
            app.sim.tree(Scope::OnScreen).ok().filter(has_alert)
        });
        sleep(SettlePolicy::default().quiet);
    }
    // The system's coordinates stay as they are when the interface turns.
    app.act(Action::Rotate(Orientation::LandscapeLeft));
    let alert = app.sim.tree(Scope::OnScreen).unwrap();
    let mut buttons = alert.nodes.iter().filter(|n| n.kind == Kind::Button);
    let answer = buttons.next_back().expect("the alert has buttons").name();
    // By name, as the system makes the alert anew when it turns.
    app.act(Action::Tap(label(answer)));
    app.event("asked");
    app.act(Action::Rotate(Orientation::Portrait));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn home_is_reached_by_button_and_gesture() {
    let app = Fixture::on("touch");
    for go_home in [
        Action::PressButton(Button::Home),
        Action::EdgeSwipe(Edge::Bottom),
    ] {
        app.launch("touch");
        app.act(Action::Tap(id("mark-4")));
        let outcome = app.act(go_home.clone());
        app.event("background");
        assert!(outcome.diff.process_changed, "{go_home:?}");
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn keys_go_down_and_up_by_themselves() {
    let app = Fixture::on("fields");
    app.enter(id("plain"), "ab", false);
    app.act(Action::Press {
        key: Key::LEFT,
        modifiers: vec![],
    });
    app.sim.key(Key::BACKSPACE, true).unwrap();
    app.sim.key(Key::BACKSPACE, false).unwrap();
    app.event_with("field", "v", "b");
}

/// Processes running the helper from this test's own directory.
fn helpers(app: &tempfile::TempDir) -> Vec<String> {
    let path = app.path().file_name().unwrap().to_str().unwrap();
    let output = Command::new("pgrep").args(["-f", path]).output().unwrap();
    let pids = String::from_utf8(output.stdout).unwrap();
    pids.lines().map(str::to_owned).collect()
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_helper_is_replaced_and_never_left_behind() {
    let app = Fixture::on("touch");
    app.act(Action::Tap(id("mark-4")));
    let before = app.sim.tree(Scope::OnScreen).unwrap();
    let old = helpers(&app.helper_dir);
    assert_eq!(old.len(), 1, "{old:?}");
    assert!(
        Command::new("kill")
            .args(["-9", &old[0]])
            .status()
            .unwrap()
            .success()
    );
    let after = app.sim.tree(Scope::OnScreen).unwrap();
    assert_ne!(helpers(&app.helper_dir), old);

    // Numbers from the first helper mean nothing to the second.
    let stale = app.try_act(&Action::Tap(Target::Element(before.nodes[0].element)));
    assert!(
        matches!(stale, Err(ActError::Stale { now: None })),
        "{stale:?}"
    );
    assert_eq!(after.nodes.len(), before.nodes.len());

    let Fixture {
        sim, helper_dir, ..
    } = app;
    drop(sim);
    wait_for("end of the helper", SOON, || {
        helpers(&helper_dir).is_empty().then_some(())
    });
}

/// A page with a sign-in form on this Mac, which leads back to the app by its
/// scheme once the form is sent. The requests that came are told.
struct Page {
    url: String,
    asked: Receiver<String>,
}

/// A field that gets the keyboard has the cursor in the middle of its text.
/// All on one line, which the keyboard leaves in view on a screen on its side,
/// and large enough that Safari doesn't zoom in on a field.
const FORM: &str = "<!doctype html><meta name=viewport content='width=device-width'>\
    <title>Test sign-in</title><style>input{width:35%;font-size:16px}</style><form action=/done>\
    <input name=user aria-label=User autocapitalize=off autocorrect=off>\
    <input name=password type=password aria-label=Password><button>Send</button></form>\
    <script>addEventListener('focusin',e=>setTimeout(()=>{let f=e.target,m=f.value.length>>1;\
    if(m){f.setSelectionRange(m,m);fetch('/middle')}},50));\
    addEventListener('input',e=>fetch('/holds-'+encodeURIComponent(e.target.value)))</script>";

impl Page {
    fn serve() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (tell, asked) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mut stream, tell) = (stream.unwrap(), tell.clone());
                std::thread::spawn(move || {
                    let mut request = [0; 4096];
                    let length = stream.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..length]);
                    let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                    let (status, body) = match path.as_str() {
                        "/" => ("200 OK", FORM),
                        path if path.starts_with("/done") => {
                            ("302 Found\r\nLocation: chasm-fixture://signed-in", "")
                        }
                        _ => ("404 Not Found", ""),
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tell.send(path);
                });
            }
        });
        Self { url, asked }
    }

    /// Fills in the form that `app` shows and sends it.
    #[track_caller]
    fn sign_in(&self, app: &Fixture, user: &str) {
        app.see("User");
        let takes = |taker| {
            wait_for(&format!("{taker:?}"), SOON, || {
                (app.sim.focus().ok()?.taker == taker).then_some(())
            });
        };
        let typed = app.enter(label("User"), user, true).typed;
        assert_eq!(typed, Some(Confirmation::Exact));
        takes(Taker::Field);
        // On its side a screen may have no room for the keyboard and the form.
        if app.sim.tree(Scope::OnScreen).unwrap().keyboard().is_some() {
            app.act(Action::Tap(label("Done")));
        }
        let secret = app.enter(label("Password"), "s3cret", true);
        assert_eq!(secret.typed, Some(Confirmation::LengthOnly));
        assert!(!format!("{secret:?}").contains("s3cret"));
        takes(Taker::SecureField);
        app.act(Action::Tap(label("Send")));
        let sent = format!("/done?user={user}&password=s3cret");
        wait_for("the form", SOON, || {
            self.asked.try_iter().any(|path| path == sent).then_some(())
        });
    }
}

impl Fixture {
    /// Waits for what is named `name` and can be touched.
    #[track_caller]
    fn see(&self, name: &str) -> Node {
        wait_for(name, SLOW, || {
            let tree = self.sim.tree(Scope::OnScreen).ok()?;
            tree.nodes.into_iter().find(|n| n.name() == name)
        })
    }

    fn opens(&self, button: &str, page: &Page) {
        self.launch_with("remote", &["-url", &page.url]);
        self.act(Action::Tap(id(button)));
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_form_in_safaris_sheet_is_filled_in_and_leads_back() {
    let page = Page::serve();
    let app = Fixture::on("remote");
    for (turned, user) in [
        (Orientation::Portrait, "ada"),
        (Orientation::LandscapeLeft, "grace"),
    ] {
        app.act(Action::Rotate(turned));
        // The first page of a new Safari leaves out the bar above it.
        let _ = try_simctl(&["terminate", &udid(), "com.apple.SafariViewService"]);
        app.launch_with("remote", &["-url", &page.url]);
        // The app's own field had the focus before, and has it no more.
        app.act(Action::Tap(id("own")));
        app.act(Action::Tap(id("safari")));
        page.sign_in(&app, user);
        app.event_with("url", "url", "chasm-fixture://signed-in");
    }
    app.act(Action::Rotate(Orientation::Portrait));
    app.opens("safari", &page);
    app.see("User");
    app.act(Action::Tap(id("Close")));
    app.event("safari-closed");
}

/// Replaces what two fields of a page hold, 20 times each, with the cursor in
/// the middle. `told` has what the page was told: `middle` when it had put the
/// cursor there, and what a field holds after each change.
#[track_caller]
fn replace_in_page(app: &Fixture, plain: &str, told: impl Fn() -> Vec<String>) {
    let long = "All work and no play. ".repeat(12);
    let texts = ["ada", long.trim_end(), "a👩‍👩‍👧 🇫🇮 👍🏽é e\u{301} b", "two words"];
    let secrets = ["s3cret", "Größe漢👍🏽", "a much longer password, 0123456789"];
    let enter = |field: &str, text: &str| {
        app.act(Action::Tap(label(field)));
        let before = told().len();
        let typed = app.enter(label(field), text, true).typed;
        wait_for(&format!("page that holds {text:?}"), SOON, || {
            told()[before..].iter().any(|now| now == text).then_some(())
        });
        typed
    };
    for i in 0..21 {
        let typed = enter(plain, texts[i % texts.len()]);
        assert_eq!(typed, Some(Confirmation::Exact), "{i}");
        let typed = enter("Password", secrets[i % secrets.len()]);
        assert_eq!(typed, Some(Confirmation::LengthOnly), "{i}");
    }
    let middles = told().iter().filter(|now| *now == "middle").count();
    assert!(
        middles >= 40,
        "only {middles} with the cursor in the middle"
    );
    assert_eq!(enter(plain, ""), Some(Confirmation::Exact));
    assert_eq!(enter("Password", ""), Some(Confirmation::LengthOnly));
}

/// The text that a page made a part of an address of.
fn decoded(part: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = part.bytes();
    while let Some(byte) = rest.next() {
        let mut digit = || char::from(rest.next().unwrap()).to_digit(16).unwrap() as u8;
        bytes.push(match byte {
            b'%' => digit() * 16 + digit(),
            _ => byte,
        });
    }
    String::from_utf8(bytes).unwrap()
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_is_replaced_in_safaris_sheet() {
    let page = Page::serve();
    let app = Fixture::on("remote");
    app.opens("safari", &page);
    app.see("User");
    let told = RefCell::new(Vec::new());
    replace_in_page(&app, "User", || {
        let mut told = told.borrow_mut();
        told.extend(page.asked.try_iter().filter_map(|path| {
            let held = path.strip_prefix("/holds-").map(decoded);
            held.or_else(|| (path == "/middle").then(|| "middle".into()))
        }));
        told.clone()
    });
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_is_replaced_in_a_web_view() {
    let app = Fixture::on("web");
    app.see("Press me");
    replace_in_page(&app, "Query", || {
        let told = app.events("web");
        told.iter()
            .map(|e| e["v"].as_str().unwrap().into())
            .collect()
    });
    for (field, old) in [("Notes", "one\ntwo\n\nthree"), ("Editor", "one two")] {
        for text in [old, "four"] {
            let typed = app.enter(label(field), text, true).typed;
            assert_eq!(typed, Some(Confirmation::Exact), "{field}");
        }
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_web_sign_in_is_asked_for_called_off_and_done() {
    let page = Page::serve();
    let app = Fixture::on("remote");
    let answer = |last: bool| {
        // iOS asks whether the app may use the site.
        let alert = wait_for("the question", SLOW, || {
            let tree = app.sim.tree(Scope::OnScreen).ok()?;
            let mut buttons = (tree.nodes.iter()).filter(|n| n.kind == Kind::Button);
            let asks = tree.nodes.iter().any(|n| n.kind == Kind::Alert);
            let button = if last {
                buttons.next_back()
            } else {
                buttons.next()
            };
            button.filter(|_| asks).cloned()
        });
        app.act(Action::Tap(Target::Element(alert.element)));
    };
    app.opens("session", &page);
    answer(false);
    app.event_with("session", "error", 1);

    app.opens("session", &page);
    answer(true);
    app.see("User");
    app.act(Action::Tap(id("Close")));
    app.event_with("session", "error", 1);

    app.opens("session", &page);
    answer(true);
    page.sign_in(&app, "ada");
    app.event_with("session", "url", "chasm-fixture://signed-in");
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn a_photo_is_picked_in_the_photo_picker() {
    let app = Fixture::on("remote");
    // One is told from the others by its width, which the app gets.
    let photo = app.helper_dir.path().join("photo.png");
    let photo = photo.to_str().unwrap();
    simctl(&["io", &udid(), "screenshot", photo]);
    let sized = Command::new("sips")
        .args(["-z", "300", "611", photo])
        .output();
    assert!(sized.unwrap().status.success());
    simctl(&["addmedia", &udid(), photo]);

    app.act(Action::Tap(id("photos")));
    let newest = wait_for("the photos", SLOW, || {
        let tree = app.sim.tree(Scope::OnScreen).ok()?;
        let photos = |n: &&Node| n.identifier.as_deref() == Some("PXGGridLayout-Info");
        let photos: Vec<_> = tree.nodes.iter().filter(photos).cloned().collect();
        (photos.len() > 6).then(|| photos.first().cloned())?
    });
    // It may ignore a tap while it still loads.
    wait_for("a photo picked", SOON, || {
        let done = |n: &Node| n.name() == "Done" && !n.disabled;
        let picked = |tree: &UiTree| tree.nodes.iter().any(done);
        if picked(&app.sim.tree(Scope::OnScreen).ok()?) {
            return Some(());
        }
        let tapped = app.act(Action::Tap(Target::Element(newest.element)));
        picked(&tapped.tree).then_some(())
    });
    app.act(Action::Tap(label("Done")));
    app.event_with("picked", "n", 1);
    app.event_with("photo", "w", 611);

    app.launch("remote");
    app.act(Action::Tap(id("photos")));
    app.see("Cancel");
    app.act(Action::Tap(id("Cancel")));
    app.event_with("picked", "n", 0);
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn an_action_is_picked_in_the_share_sheet() {
    let app = Fixture::on("remote");
    for turned in [Orientation::Portrait, Orientation::LandscapeLeft] {
        app.act(Action::Rotate(turned));
        for (action, kind) in [
            ("Make a Note", "note"),
            ("Copy", "com.apple.UIKit.activity.CopyToPasteboard"),
        ] {
            app.launch("remote");
            app.act(Action::Tap(id("share")));
            app.see(action);
            app.act(Action::Tap(label(action)));
            app.event_with("shared", "type", kind);
        }
    }
    app.act(Action::Rotate(Orientation::Portrait));
    app.launch("remote");
    app.act(Action::Tap(id("share")));
    app.see("Copy");
    app.act(Action::Tap(id("PopoverDismissRegion")));
    app.event_with("shared", "done", false);
}

/// Last by name, as it takes the longest and leaves the device booted anew.
#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn z_a_reboot_under_a_live_connection_is_survived() {
    let app = Fixture::on("touch");
    app.act(Action::Tap(id("mark-0")));
    let mut finger = app.sim.touches();
    finger
        .down(Contacts::One(Point::new(150.0, 300.0)), None)
        .unwrap();

    simctl(&["shutdown", &udid()]);
    assert!(finger.up().is_err(), "the touch ended with the device");
    let off = |r: Result<(), SimulatorError>| matches!(r, Err(SimulatorError::NotBooted { .. }));
    assert!(off(app.sim.tree(Scope::OnScreen).map(drop)));
    assert!(off(app.sim.key(Key::SPACE, true)));
    assert!(off(app.sim.screen().map(drop)));

    simctl(&["bootstatus", &udid(), "-b"]);
    app.launch("touch");
    assert!(!app.sim.is_connected());
    let unconnected = app.sim.key(Key::SPACE, true);
    assert_eq!(unconnected, Err(SimulatorError::NotConnected));
    // The system may restart its input service once while it starts up, which
    // must come out as a lost touch.
    match app.try_act(&Action::Tap(id("mark-1"))) {
        Err(ActError::Device { error, sent }) => {
            assert_eq!((error, sent), (SimulatorError::TouchLost, true));
            app.act(Action::Tap(id("mark-1")));
        }
        other => drop(other.unwrap()),
    }
    app.event_with("mark", "id", 1);
    let upright = app.sim.screen().unwrap().rotation;
    let turned = app.act(Action::Rotate(Orientation::LandscapeLeft)).tree;
    assert_ne!(turned.screen.rotation, upright);
    app.act(Action::Rotate(Orientation::Portrait));
}
