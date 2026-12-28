//! The pane against a shim over a scripted device, and against one that
//! comes and goes.

use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use chasm_core::channel::Channel;
use chasm_core::ipc::{IpcListener, IpcStream};
use chasm_device_protocol::journal::{Cursor, Entry, Item, JournalReader};
use chasm_device_protocol::run::{BackendIntent, Intent, JOURNAL_DIR, Limits};
use chasm_device_protocol::{
    Edge, Event, Features, FrameService, Hello, PROTOCOL, Point as DevicePoint, Power, Role,
    Screen, TouchPhase, Welcome, read_msg, write_gated,
};
use chasm_device_shim::fake::{Effect, Rule, Script, What, When};
use chasm_protocol::DeviceSetting;
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size};

use super::link::Target;
use super::*;

const TIMEOUT: Duration = Duration::from_secs(20);
const DEVICE: &str = "fake-1";
const RUN: &str = "run-1";

fn paths() -> ChannelPaths {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let channel = format!("test-pane-{}-{n}", std::process::id());
    ChannelPaths::for_channel(Channel::parse(&channel).unwrap()).unwrap()
}

/// A run of a scripted device, served by a thread of the test's.
pub(super) struct Shim {
    pub paths: ChannelPaths,
    tmp: tempfile::TempDir,
}

impl Shim {
    pub fn start() -> Self {
        Self::serve(false, "Fake 1", [400., 800., 2.])
    }

    /// Of a device that isn't let to be used yet.
    pub fn locked(model: &str, screen: [f32; 3]) -> Self {
        Self::serve(true, model, screen)
    }

    fn serve(locked: bool, model: &str, screen: [f32; 3]) -> Self {
        Self::serve_script(locked, model, screen, Script::default())
    }

    fn serve_script(
        locked: bool,
        model: &str,
        [width, height, scale]: [f32; 3],
        change: Script,
    ) -> Self {
        let shim = Self {
            paths: paths(),
            tmp: tempfile::tempdir().unwrap(),
        };
        let now_ms = chasm_core::clock::system_ms() as u64;
        let script = Script {
            wall_ms: now_ms,
            model: model.into(),
            system: "fakeOS 1".into(),
            screen: Screen {
                width,
                height,
                scale,
                ..Screen::default()
            },
            // Nothing offers it: the tests bring their own picture.
            frames: Some(FrameService {
                name: "fi.zendit.chasm.test.no-frames".into(),
                version: 1,
            }),
            ..change
        };
        let file = shim.tmp.path().join("script.json");
        std::fs::write(&file, serde_json::to_vec(&script).unwrap()).unwrap();
        let intent = Intent {
            device_id: DEVICE.into(),
            run_id: RUN.into(),
            channel: shim.paths.channel.as_str().into(),
            backend: BackendIntent::Fake { script: file },
            limits: Limits::default(),
            user_away_ms: run::user_away_ms(),
            fresh: false,
            locked,
            about: run::About {
                since_ms: now_ms,
                ..run::About::default()
            },
        };
        let dir = run::create(&shim.paths, &intent).unwrap();
        thread::spawn(move || chasm_device_shim::run(&dir, || Ok(())).unwrap());
        shim
    }

    fn dir(&self) -> PathBuf {
        run::run_dir(&self.paths, DEVICE, RUN).unwrap()
    }

    pub fn input(&self) -> Vec<(Actor, InputEvent)> {
        let mut reader = JournalReader::open(&self.dir().join(JOURNAL_DIR), Cursor::Start).unwrap();
        std::iter::from_fn(|| reader.read_next().unwrap())
            .filter_map(|item| match item {
                Item::Record(record) => match record.entry {
                    Entry::Input { actor, event, .. } => Some((actor, event)),
                    _ => None,
                },
                Item::Gap(gap) => panic!("{gap:?}"),
            })
            .collect()
    }

    /// chasmd's connection, once the shim listens.
    pub fn daemon(&self) -> IpcStream {
        let socket = run::socket_path(&self.paths, DEVICE, RUN).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut stream = loop {
            match IpcStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(e) => assert!(std::time::Instant::now() < end, "no shim: {e}"),
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        let hello = Request::Hello(Hello {
            protocol: PROTOCOL,
            channel: self.paths.channel.as_str().into(),
            role: Role::Daemon,
            epoch: 1,
            device_id: DEVICE.into(),
            run_id: RUN.into(),
            features: Features::EMPTY,
        });
        write_gated(&mut stream, Features::EMPTY, &hello).unwrap();
        stream
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        for dir in [&self.paths.data_dir, &self.paths.runtime_dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// A run of the device that is over, from `since_ms` on for `ms`.
pub(super) fn past_run(paths: &ChannelPaths, run_id: &str, worktree: &str, since_ms: u64, ms: u64) {
    let intent = Intent {
        device_id: DEVICE.into(),
        run_id: run_id.into(),
        channel: paths.channel.as_str().into(),
        backend: BackendIntent::Fake {
            script: PathBuf::new(),
        },
        limits: Limits::default(),
        user_away_ms: run::user_away_ms(),
        fresh: false,
        locked: false,
        about: run::About {
            worktree: Some(worktree.into()),
            model: String::new(),
            system: String::new(),
            since_ms,
        },
    };
    let dir = run::create(paths, &intent).unwrap();
    let ended = run::Ended {
        cause: run::EndCause::Finished,
        wall_ms: since_ms + ms,
    };
    let ended = serde_json::to_vec(&ended).unwrap();
    std::fs::write(dir.join(run::EXIT), ended).unwrap();
}

pub(super) fn target() -> Target {
    Target {
        device_id: DEVICE.into(),
        run_id: RUN.into(),
    }
}

/// The one the pane is of.
pub(super) fn worktree() -> WorktreeRef {
    WorktreeRef {
        project: chasm_protocol::ProjectId("p".into()),
        path: "/w".into(),
    }
}

pub(super) fn mount<'a>(
    paths: &ChannelPaths,
    cx: &'a mut TestAppContext,
) -> (Entity<DevicePane>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        chasm_editor::init(cx);
        bind_keys(cx);
    });
    let (pane, cx) = cx.add_window_view(|w, cx| DevicePane::new(paths.clone(), worktree(), w, cx));
    cx.simulate_resize(size(px(420.), px(760.)));
    pane.update(cx, |pane, cx| {
        pane.set_shown(true, cx);
        pane.set_lease(Lease::Running(target()), cx);
    });
    (pane, cx)
}

/// Waits for threads of the link's and the shim's.
pub(super) fn wait(
    what: &str,
    cx: &mut VisualTestContext,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "no {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Gives the pane a picture once it is connected, of a device that is
/// recorded.
pub(super) fn go_live(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    // The shim's word that it is watched is the last until something is done,
    // and has a state that would take the place of this one.
    wait("connection", cx, |cx| {
        pane.read_with(cx, |p, _| {
            p.connection == Connection::Up && p.state.as_ref().is_some_and(|s| s.watched)
        })
    });
    pane.update(cx, |p, cx| {
        p.frames.fake(800, 1600);
        p.state.as_mut().unwrap().recording = true;
        cx.notify();
    });
    cx.run_until_parked();
    pane.read_with(cx, |p, _| assert_eq!(p.phase(), Phase::Live));
}

fn control(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Option<Actor> {
    pane.read_with(cx, |p, _| p.control().cloned())
}

#[gpui::test]
fn the_user_s_touches_and_keys_reach_the_device(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    assert_eq!((placed.shape.width, placed.shape.height), (400., 800.));

    let at = placed.to_window(DevicePoint::new(100., 200.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    // Off the pane, the finger stays at the screen's edge.
    cx.simulate_mouse_move(point(px(2000.), at.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(px(2000.), at.y), MouseButton::Left, Modifiers::none());
    wait("control", cx, |cx| control(&pane, cx) == Some(Actor::User));

    cx.simulate_keystrokes("h alt-shift-x enter");
    cx.simulate_event(KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    cx.simulate_keystrokes("cmd-a");
    // ⌘ comes up last.
    let command_up = InputEvent::Key {
        usage: 0xe3,
        phase: Press::Up,
    };
    wait("keys", cx, |_| {
        shim.input().last().is_some_and(|(_, e)| *e == command_up)
    });
    let input = shim.input();
    assert!(input.iter().all(|(actor, _)| *actor == Actor::User));
    let touches: Vec<_> = (input.iter())
        .filter_map(|(_, event)| match event {
            InputEvent::Touch { phase, at, .. } => Some((*phase, at.x.round(), at.y.round())),
            _ => None,
        })
        .collect();
    assert_eq!(
        touches,
        [
            (TouchPhase::Down, 100., 200.),
            (TouchPhase::Move, 400., 200.),
            (TouchPhase::Up, 400., 200.),
        ]
    );
    let usages: Vec<_> = (input.iter())
        .filter_map(|(_, event)| match event {
            InputEvent::Key { usage, phase } => Some((*usage, *phase == Press::Down)),
            _ => None,
        })
        .collect();
    let expected = [
        (0x28, true),
        (0x28, false),
        (0xe3, true),
        (0x04, true),
        (0x04, false),
        (0xe3, false),
    ];
    assert_eq!(usages, expected);

    pane.update(cx, |p, cx| p.hand_back(cx));
    wait("release", cx, |cx| control(&pane, cx).is_none());
}

#[gpui::test]
fn what_is_copied_on_the_device_is_on_the_mac_s_clipboard(cx: &mut TestAppContext) {
    let copies = |usage, text: &str| Rule {
        when: When::Key(usage),
        then: vec![Effect {
            after_ms: 0,
            what: What::Copy(text.into()),
        }],
    };
    // Its app copies at a press of the arrow as well, of its own accord.
    let script = Script {
        rules: vec![
            copies(0x06, "copied"),
            copies(0x1b, "cut"),
            copies(0x4f, "the app's own"),
        ],
        ..Script::default()
    };
    let shim = Shim::serve_script(false, "Fake 1", [400., 800., 2.], script);
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    cx.update(|window, cx| {
        let focus = pane.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("the Mac's".into()));
    });
    let has = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|i| i.text());
    cx.simulate_keystrokes("right");
    wait("a key", cx, |_| !shim.input().is_empty());
    cx.run_until_parked();
    assert_eq!(has(cx).as_deref(), Some("the Mac's"));
    for (keys, text) in [("cmd-c", "copied"), ("cmd-x", "cut")] {
        cx.simulate_keystrokes(keys);
        wait("a copy", cx, |cx| has(cx).as_deref() == Some(text));
    }
    pane.read_with(cx, |p, _| assert!(p.copies.is_empty()));
}

#[gpui::test]
fn a_held_key_is_let_go_of_as_command_goes_down(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    cx.update(|window, cx| {
        let focus = pane.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    // macOS tells nothing of the key coming up before ⌘ does.
    cx.simulate_event(KeyDownEvent {
        keystroke: gpui::Keystroke::parse("backspace").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_modifiers_change(Modifiers::command());
    cx.simulate_modifiers_change(Modifiers::none());
    wait("keys", cx, |_| shim.input().len() == 2);
    let backspace = |phase| InputEvent::Key { usage: 0x2a, phase };
    let events = shim.input().into_iter().map(|(_, event)| event);
    let expected = [Press::Down, Press::Up].map(backspace);
    assert!(events.eq(expected));
}

#[gpui::test]
fn command_shift_h_goes_to_the_home_screen_and_types_nothing(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    cx.update(|window, cx| {
        let focus = pane.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-shift-h");
    cx.executor().advance_clock(PRESS);
    wait("the button", cx, |_| shim.input().len() == 2);
    let home = |phase| InputEvent::Button {
        button: Button::Home,
        phase,
    };
    let events = shim.input().into_iter().map(|(_, event)| event);
    assert!(events.eq([Press::Down, Press::Up].map(home)));
}

#[gpui::test]
fn composed_text_waits_until_it_is_done(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    cx.update(|window, cx| {
        let focus = pane.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    let mut input = text::DeviceInput {
        pane: pane.downgrade(),
        at: Default::default(),
    };
    use gpui::InputHandler as _;
    cx.update(|w, cx| input.replace_and_mark_text_in_range(None, "´", None, w, cx));
    // The input method has the keys meanwhile.
    cx.simulate_keystrokes("backspace");
    assert!(pane.read_with(cx, |p, _| p.preedit.is_some()));
    assert_eq!(shim.input(), []);
    cx.update(|w, cx| input.replace_text_in_range(None, "é", w, cx));
    assert!(pane.read_with(cx, |p, _| p.preedit.is_none()));
    wait("text", cx, |cx| control(&pane, cx) == Some(Actor::User));
}

#[gpui::test]
fn a_hidden_pane_lifts_its_fingers_and_tells_the_shim(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let watched = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| p.state.as_ref().is_some_and(|s| s.watched))
    };
    wait("viewer", cx, watched);
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    cx.simulate_mouse_down(placed.screen.center(), MouseButton::Left, Modifiers::none());
    pane.update(cx, |p, cx| p.set_shown(false, cx));
    wait("hidden pane", cx, |cx| !watched(cx));
    let phases: Vec<_> = (shim.input().into_iter())
        .filter_map(|(_, event)| match event {
            InputEvent::Touch { phase, .. } => Some(phase),
            _ => None,
        })
        .collect();
    assert_eq!(phases, [TouchPhase::Down, TouchPhase::Cancel]);
    pane.update(cx, |p, cx| p.set_shown(true, cx));
    wait("viewer", cx, watched);
}

#[gpui::test]
fn a_screenshot_goes_to_the_chat_whatever_becomes_of_its_file(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let attached = Rc::new(Cell::new(None));
    let heard = attached.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &DeviceEvent, _| match event {
            DeviceEvent::Attach(_, png, name) => heard.set(Some(Ok((png.clone(), name.clone())))),
            DeviceEvent::Failed(why) => heard.set(Some(Err(why.clone()))),
            _ => {}
        })
        .detach()
    });
    let answer = |cx: &mut VisualTestContext| {
        let mut heard = None;
        wait("screenshot", cx, |_| {
            heard = attached.take();
            heard.is_some()
        });
        heard.unwrap()
    };
    pane.update(cx, |p, cx| p.screenshot(Shot::Attach(None), cx));
    let (png, name) = answer(cx).unwrap();
    let media = shim.dir().join(run::MEDIA_DIR);
    assert_eq!(std::fs::read(media.join(&name)).unwrap(), png);

    // Once it is heard of, the file may go.
    pane.update(cx, |p, cx| {
        p.shots.insert(77, Shot::Attach(None));
        p.shot(77, &name, cx);
    });
    std::fs::remove_file(media.join(&name)).unwrap();
    assert_eq!(answer(cx).unwrap().0, png);

    // One already gone is told without its path or the system's error.
    pane.update(cx, |p, cx| {
        p.shots.insert(78, Shot::Attach(None));
        p.shot(78, &name, cx);
    });
    assert_eq!(answer(cx).unwrap_err(), SHOT_LOST);
}

#[gpui::test]
fn a_screenshot_is_for_the_chat_it_was_taken_in(cx: &mut TestAppContext) {
    let chat = |n: u8| format!("{n:026}").parse::<SessionId>().unwrap();
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    pane.update(cx, |p, _| p.chat = Some((chat(1), "First".into())));
    let heard = Rc::new(Cell::new(None));
    let to = heard.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &DeviceEvent, _| {
            if let DeviceEvent::Attach(chat, ..) = event {
                to.set(Some(*chat));
            }
        })
        .detach()
    });
    // The user goes to another before the device answers.
    pane.update(cx, |p, cx| {
        p.screenshot(Shot::Attach(p.chat_id()), cx);
        p.chat = Some((chat(2), "Second".into()));
    });
    wait("screenshot", cx, |_| heard.get().is_some());
    assert_eq!(heard.get(), Some(Some(chat(1))));
}

#[gpui::test]
fn the_end_of_the_run_is_said(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    write_gated(&mut shim.daemon(), Features::EMPTY, &Request::Shutdown {}).unwrap();
    wait("end", cx, |cx| {
        pane.read_with(cx, |p, _| matches!(p.phase(), Phase::Ended { .. }))
    });
}

/// Accepts a viewer as a shim does.
fn welcome(listener: &IpcListener, instance: u32) -> BufReader<IpcStream> {
    let (mut stream, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let hello = read_msg::<Request>(&mut reader).unwrap().unwrap();
    assert!(matches!(hello, Request::Hello(_)));
    let welcome = Event::Welcome(Box::new(Welcome {
        protocol: PROTOCOL,
        build_id: "test".into(),
        device_id: DEVICE.into(),
        run_id: RUN.into(),
        instance,
        features: Features::ALL,
        next_seq: 7,
        state: DeviceState {
            power: Power::On,
            capabilities: Capabilities {
                frames: Availability::Available,
                touch: Availability::Available,
                ..Capabilities::default()
            },
            watched: true,
            ..DeviceState::default()
        },
    }));
    write_gated(&mut stream, Features::ALL, &welcome).unwrap();
    reader
}

#[gpui::test]
fn a_restarted_shim_is_found_and_gets_nothing_meant_for_the_last(cx: &mut TestAppContext) {
    let paths = paths();
    let tmp = Shim {
        paths: paths.clone(),
        tmp: tempfile::tempdir().unwrap(),
    };
    let socket = run::socket_path(&paths, DEVICE, RUN).unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = IpcListener::bind(&socket).unwrap();
    let (pane, cx) = mount(&paths, cx);
    let first = welcome(&listener, 1);
    go_live(&pane, cx);
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    cx.simulate_mouse_down(placed.screen.center(), MouseButton::Left, Modifiers::none());

    drop(first);
    drop(listener);
    std::fs::remove_file(&socket).unwrap();
    wait("loss", cx, |cx| {
        pane.read_with(cx, |p, _| p.phase() == Phase::Stale)
    });
    // The picture and the outline stay, and input goes nowhere.
    assert_eq!(pane.read_with(cx, |p, _| p.placed.get()), Some(placed));
    assert!(pane.read_with(cx, |p, _| p.frames.size().is_some()));
    cx.simulate_mouse_up(placed.screen.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(placed.screen.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(placed.screen.center(), MouseButton::Left, Modifiers::none());

    let listener = IpcListener::bind(&socket).unwrap();
    let mut second = welcome(&listener, 2);
    let first = read_msg::<Request>(&mut second).unwrap().unwrap();
    assert_eq!(first, Request::Show { visible: true });
    let tail = read_msg::<Request>(&mut second).unwrap().unwrap();
    assert!(matches!(
        tail,
        Request::Tail {
            from: Cursor::Seq(7),
            ..
        }
    ));
    go_live(&pane, cx);
    // A swipe from beyond the lower edge starts there.
    let below = placed.screen.bottom_center() + point(px(0.), px(4.));
    cx.simulate_mouse_down(below, MouseButton::Left, Modifiers::none());
    let next = read_msg::<Request>(&mut second).unwrap().unwrap();
    assert!(matches!(
        next,
        Request::Input {
            event: InputEvent::Touch {
                phase: TouchPhase::Down,
                edge: Some(Edge::Bottom),
                ..
            },
            ..
        }
    ));
    drop(tmp);
}

#[gpui::test]
fn the_user_answers_an_agent_that_asks_for_control(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let ask = chasm_protocol::DeviceAsk {
        session: "01JEB6Q9X1Y2Z3A4B5C6D7E8G0".parse().unwrap(),
        why: "check the banner".into(),
        since_ms: 1,
    };
    pane.update(cx, |p, cx| {
        p.told.ask = Some(ask);
        cx.notify();
    });
    cx.run_until_parked();
    // There is nothing to answer before the user has control.
    assert!(cx.debug_bounds("device-keep").is_none());
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_click(screen.center(), Modifiers::none());
    wait("control", cx, |cx| control(&pane, cx) == Some(Actor::User));

    let declined = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = declined.clone();
    let _heard = cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event, _| {
            if *event == super::DeviceEvent::Decline {
                count.set(count.get() + 1)
            }
        })
    });
    let click = |id, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(at, Modifiers::none());
    };
    click("device-keep", cx);
    assert_eq!(declined.get(), 1);
    assert_eq!(control(&pane, cx), Some(Actor::User));
    click("device-hand-over", cx);
    wait("release", cx, |cx| control(&pane, cx).is_none());
    assert_eq!(declined.get(), 1);
}

/// A pane whose user has control.
fn controlled<'a>(
    shim: &Shim,
    cx: &'a mut TestAppContext,
) -> (Entity<DevicePane>, &'a mut VisualTestContext) {
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_click(screen.center(), Modifiers::none());
    wait("control", cx, |cx| control(&pane, cx) == Some(Actor::User));
    // The click is over once the finger is up.
    let up = |(_, event): &(Actor, InputEvent)| {
        matches!(
            event,
            InputEvent::Touch {
                phase: TouchPhase::Up,
                ..
            }
        )
    };
    wait("the finger to lift", cx, |_| shim.input().iter().any(up));
    (pane, cx)
}

/// What an agent asks for control with.
pub(super) fn asked() -> chasm_protocol::DeviceAsk {
    chasm_protocol::DeviceAsk {
        session: "01JEB6Q9X1Y2Z3A4B5C6D7E8G0".parse().unwrap(),
        why: "check the banner that comes after signing in".into(),
        since_ms: 1,
    }
}

#[gpui::test]
fn a_locked_device_says_so_and_a_click_wakes_it(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = controlled(&shim, cx);
    let says = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("device-locked").is_some()
    };
    assert!(!says(cx));
    let touches = |shim: &Shim| {
        let touch = |(_, event): &(Actor, InputEvent)| matches!(event, InputEvent::Touch { .. });
        shim.input().iter().filter(|i| touch(i)).count()
    };
    let before = touches(&shim);
    let side_button = |cx: &mut VisualTestContext| {
        // The button pressed before it is let go of.
        cx.executor().advance_clock(PRESS);
        cx.run_until_parked();
        pane.update(cx, |p, cx| p.press_button(Button::Lock, cx));
    };
    side_button(cx);
    wait("lock", cx, says);

    // The click goes to the button that wakes it, and not to what is there.
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_click(screen.center(), Modifiers::none());
    wait("waking", cx, |cx| !says(cx));
    let home = |(_, event): &(Actor, InputEvent)| {
        matches!(
            event,
            InputEvent::Button {
                button: Button::Home,
                phase: Press::Down
            }
        )
    };
    assert_eq!(shim.input().iter().filter(|i| home(i)).count(), 1);
    assert_eq!(touches(&shim), before);

    // The side button wakes it as well.
    for locked in [true, false] {
        side_button(cx);
        wait("the side button", cx, |cx| says(cx) == locked);
    }
}

#[test]
fn a_locked_device_is_awake_once_its_screen_moves() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Many pictures show it go dark, and then its clock moves on.
    let sleeps = || {
        let mut locked = Locked::new(100);
        locked.since = start;
        for (ms, pictures) in [
            (16, 101),
            (900, 140),
            (2100, 141),
            (60_000, 142),
            (60_100, 144),
        ] {
            assert!(!locked.wakes(pictures, at(ms)), "{ms}");
        }
        locked
    };
    // Something wakes it.
    let mut locked = sleeps();
    let woke = (0..20).find(|n| locked.wakes(145 + n, at(70_000 + n * 16)));
    assert!(woke.is_some());
    // One picture a second is no wake.
    let mut locked = sleeps();
    assert!((0..60).all(|n| !locked.wakes(145 + n, at(70_000 + n * 1000))));
}

#[gpui::test]
fn the_key_beside_hand_back_hands_back(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = controlled(&shim, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-hand-back").is_some());
    let left = std::rc::Rc::new(std::cell::Cell::new(0));
    let counts = left.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &DeviceEvent, _| {
            if *event == DeviceEvent::Leave {
                counts.set(counts.get() + 1);
            }
        })
        .detach()
    });
    // Leaving what is inspected hands nothing back.
    assert!(pane.read_with(cx, |p, _| p.leaving_hands_back()));
    cx.update(|window, cx| pane.update(cx, |p, cx| p.toggle_inspecting(window, cx)));
    pane.update(cx, |p, _| assert!(p.inspecting()));
    assert!(!pane.read_with(cx, |p, _| p.leaving_hands_back()));
    cx.update(|window, cx| pane.update(cx, |p, cx| p.toggle_inspecting(window, cx)));
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-escape");
    wait("no control", cx, |cx| control(&pane, cx).is_none());
    assert_eq!(left.get(), 1);
}

/// The user asks for a link to open.
fn asks_for_link(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| pane.update(cx, |p, cx| p.ask_for_link(window, cx)));
    cx.run_until_parked();
}

fn link_text(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> String {
    pane.read_with(cx, |p, cx| p.by_hand.link.editor.read(cx).text().to_owned())
}

#[gpui::test]
fn the_field_for_a_link_has_the_keys_and_the_device_gets_none(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let copy = |text: &str, cx: &mut VisualTestContext| {
        let item = ClipboardItem::new_string(text.to_owned());
        cx.update(|_, cx| cx.write_to_clipboard(item));
    };
    let has_keys = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| pane.read(cx).focus.is_focused(window))
    };
    copy("quay://boat/cedar", cx);
    asks_for_link(&pane, cx);
    assert_eq!(link_text(&pane, cx), "quay://boat/cedar");
    // Typing takes the place of what was filled in.
    cx.simulate_input("a");
    assert_eq!(link_text(&pane, cx), "a");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("device-link").is_none());
    assert!(has_keys(cx));

    // What isn't a link isn't offered.
    copy("some words", cx);
    asks_for_link(&pane, cx);
    assert_eq!(link_text(&pane, cx), "");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("device-link").is_some(), "nothing to open");
    // A click on the device only puts the card away.
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    let at = placed.to_window(DevicePoint::new(20., 20.));
    cx.simulate_click(at, Modifiers::none());
    assert!(cx.debug_bounds("device-link").is_none());
    assert!(has_keys(cx));
    assert_eq!(shim.input(), []);
    assert_eq!(control(&pane, cx), None);
}

#[gpui::test]
fn a_link_that_could_not_be_opened_stays_with_the_reason(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    asks_for_link(&pane, cx);
    cx.simulate_input("quay://boat");
    // No chasmd answers.
    cx.simulate_keystrokes("enter");
    let failed =
        |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.by_hand.link.error.is_some());
    wait("the reason", cx, failed);
    assert_eq!(link_text(&pane, cx), "quay://boat");
    let focused = cx.update(|window, cx| {
        let editor = pane.read(cx).by_hand.link.editor.clone();
        gpui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window)
    });
    assert!(focused);
    // It goes with the device.
    pane.update(cx, |p, cx| {
        p.set_lease(Lease::Held(Card::default()), cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-link").is_none());
}

/// Drops the files of these names on the pane.
fn drops(names: &[&str], cx: &mut VisualTestContext) {
    let position = point(px(200.), px(300.));
    let paths = names.iter().map(PathBuf::from).collect::<Vec<_>>();
    cx.simulate_event(gpui::FileDropEvent::Entered {
        position,
        paths: gpui::ExternalPaths(paths.into()),
    });
    cx.simulate_event(gpui::FileDropEvent::Pending { position });
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-drop").is_some());
    cx.simulate_event(gpui::FileDropEvent::Submit { position });
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-drop").is_none());
}

#[gpui::test]
fn files_dropped_on_a_device_that_is_inspected_are_added_at_once(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let says = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            p.by_hand.says().map(|told| told.says.to_string())
        })
    };
    // Typing before a drag must not keep it from being dropped.
    cx.update(|window, cx| window.focus(&pane.read(cx).focus.clone(), cx));
    cx.simulate_keystrokes("a");
    drops(&["/nowhere/notes.txt"], cx);
    assert!(says(cx).unwrap().starts_with("notes.txt isn't"));
    drops(&["/nowhere/a.png"], cx);
    let told = |cx: &mut VisualTestContext| says(cx).is_some_and(|s| s.contains("couldn't be"));
    wait("what became of it", cx, told);

    cx.update(|window, cx| {
        pane.update(cx, |p, cx| p.toggle_inspecting(window, cx));
    });
    drops(&["/nowhere/a.png"], cx);
    let told = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            (p.by_hand.refused.told.as_ref()).is_some_and(|t| t.says.contains("couldn't be"))
        })
    };
    wait("what became of it, said in the pane", cx, told);
    assert!(pane.read_with(cx, |p, _| p.inspecting() || p.inspector.soon));
}

#[gpui::test]
fn files_dropped_while_a_device_starts_wait_for_it_each_once(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    pane.update(cx, |p, cx| {
        p.set_lease(Lease::Held(Card::busy("Starting")), cx)
    });
    let from = tempfile::tempdir().unwrap();
    let [a, b] = ["a.png", "b.png"].map(|name| {
        let at = from.path().join(name);
        std::fs::write(&at, name).unwrap();
        at.to_str().unwrap().to_owned()
    });
    let kept = || {
        let batches = super::waiting::of(&shim.paths.data_dir, &worktree());
        let files = batches.into_iter().flat_map(|batch| batch.files);
        files
            .map(|(from, _)| from.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    drops(&[&a], cx);
    wait("the first", cx, |_| kept().len() == 1);
    drops(&[&a, &b], cx);
    wait("the second", cx, |_| kept().len() == 2);
    assert_eq!(kept(), [a, b]);
    assert!(cx.debug_bounds("device-waiting").is_some());
    // Another pane of it, as after the app quit, knows of them.
    pane.update(cx, |p, cx| {
        p.by_hand.waiting.clear();
        p.read_waiting(cx);
        assert_eq!(p.by_hand.waiting.len(), 2);
    });
}

/// The user has the keys elsewhere, as in the chat.
fn look_away(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.blur(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_card_for_a_link_keeps_the_keys_from_the_device(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    asks_for_link(&pane, cx);
    // Beside the card, where a click doesn't put it away.
    let strip = cx.debug_bounds("device-strip").unwrap();
    cx.simulate_click(strip.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-link").is_some());
    cx.simulate_input("quay");
    cx.simulate_keystrokes("backspace");
    assert_eq!(link_text(&pane, cx), "qua");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-link").is_none());
    assert_eq!(shim.input(), []);
    assert_eq!(control(&pane, cx), None);
}

#[gpui::test]
fn a_press_that_closes_a_menu_is_not_one_on_the_device(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let more = cx.debug_bounds("device-more").unwrap();
    cx.simulate_click(more.center(), Modifiers::none());
    cx.run_until_parked();
    let menu = cx.debug_bounds("menu-panel").unwrap();
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    let beside = screen.bottom_left() + point(px(40.), px(-40.));
    assert!(!menu.contains(&beside));
    cx.simulate_click(beside, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("menu-panel").is_none());
    assert_eq!(shim.input(), []);
    assert_eq!(control(&pane, cx), None);
    cx.simulate_click(beside, Modifiers::none());
    wait("control", cx, |cx| control(&pane, cx) == Some(Actor::User));
}

#[gpui::test]
fn whoever_takes_control_by_the_pane_has_the_keys(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let position = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen.center());
    type Takes = fn(gpui::Point<gpui::Pixels>, &mut VisualTestContext);
    let scrolls: Takes = |position, cx| {
        for (y, touch_phase) in [
            (0., gpui::TouchPhase::Started),
            (-40., gpui::TouchPhase::Moved),
            (0., gpui::TouchPhase::Ended),
        ] {
            cx.simulate_event(gpui::ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(y))),
                touch_phase,
                ..Default::default()
            });
        }
    };
    let turns_a_wheel: Takes = |position, cx| {
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Lines(point(0., -1.)),
            ..Default::default()
        });
    };
    let goes_home: Takes = |_, cx| {
        let home = cx.debug_bounds("device-home").unwrap();
        cx.simulate_click(home.center(), Modifiers::none());
    };
    let opens_a_link: Takes = |_, cx| {
        // The button is in the card's lower right corner.
        let card = cx.debug_bounds("device-link").unwrap();
        let at = card.bottom_right() - point(px(30.), px(27.));
        cx.simulate_click(at, Modifiers::none());
    };
    for takes in [scrolls, turns_a_wheel, goes_home] {
        look_away(cx);
        takes(position, cx);
        wait("control", cx, |cx| control(&pane, cx) == Some(Actor::User));
        cx.simulate_keystrokes("shift-escape");
        wait("release", cx, |cx| control(&pane, cx).is_none());
    }

    // chasmd takes control for a link, by the word of the pane.
    asks_for_link(&pane, cx);
    cx.simulate_input("quay://boat");
    look_away(cx);
    opens_a_link(position, cx);
    pane.read_with(cx, |p, _| {
        let link = &p.by_hand.link;
        assert!(link.opening.is_some() || link.error.is_some());
    });
    let focused = cx.update(|window, cx| pane.read(cx).focus.contains_focused(window, cx));
    assert!(focused);
}

#[gpui::test]
fn all_files_that_were_not_added_are_named_when_adding_fails(cx: &mut TestAppContext) {
    let shim = Shim::start();
    shim.paths.ensure_runtime_dir().unwrap();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let photo = shim.tmp.path().join("a.png");
    std::fs::write(&photo, "").unwrap();
    // No chasmd answers.
    drops(
        &[photo.to_str().unwrap(), "/nowhere/b.png", "/nowhere/c.txt"],
        cx,
    );
    let told = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            let told = p.by_hand.says().filter(|told| told.failed);
            told.map(|told| told.says.to_string())
        })
    };
    wait("what became of them", cx, |cx| told(cx).is_some());
    let told = told(cx).unwrap();
    assert!(told.contains("b.png") && told.contains("c.txt"), "{told}");
    // Each file is told of once.
    assert!(told.contains("1 photo couldn't"), "{told}");
}

/// A chasmd that makes every setting but the text size.
fn half_a_chasmd(paths: &ChannelPaths) -> std::sync::Arc<std::sync::Mutex<Vec<DeviceSetting>>> {
    use chasm_protocol::ctl::{Request, Response};
    use chasm_protocol::{ClientMsg, DeviceVerb, ServerMsg, wire};
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let notes = asked.clone();
    paths.ensure_runtime_dir().unwrap();
    let socket = paths.socket_path(chasm_core::daemon::SOCKET).unwrap();
    let listener = IpcListener::bind(&socket).unwrap();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            while let Ok(Some(msg)) = wire::read::<ClientMsg>(&mut reader) {
                let ClientMsg::Ctl { req, request } = msg else {
                    continue;
                };
                let Request::Device(ask) = *request else {
                    panic!("{request:?}")
                };
                let DeviceVerb::Set { setting, .. } = ask.verb else {
                    panic!("{ask:?}")
                };
                let done = !matches!(setting, DeviceSetting::TextSize { .. });
                notes.lock().unwrap().push(setting);
                let report = serde_json::from_value(serde_json::json!({
                    "outcome": if done { "Done" } else { "Unsure" },
                    "message": if done { "" } else { "iOS kept the old one." },
                }));
                let response = Box::new(Response::Device(Box::new(report.unwrap())));
                wire::write(&mut stream, &ServerMsg::CtlResult { req, response }).unwrap();
            }
        }
    });
    asked
}

#[gpui::test]
fn what_can_go_back_to_the_defaults_does_and_the_rest_is_named(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let asked = half_a_chasmd(&shim.paths);
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    pane.update(cx, |p, cx| {
        p.told.settings = chasm_protocol::DeviceSettings {
            appearance: Some(chasm_protocol::DeviceAppearance::Dark),
            text_size: Some("extra-large".into()),
            location: "1,2".parse().ok(),
        };
        p.back_to_defaults(cx);
    });
    let told = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| p.by_hand.says().map(|t| t.says.to_string()))
    };
    wait("how it went", cx, |cx| told(cx).is_some());
    let last = asked.lock().unwrap().last().cloned();
    assert_eq!(last, Some(DeviceSetting::Location { to: None }));
    let told = told(cx).unwrap().to_lowercase();
    assert!(
        told.contains("text size") && !told.contains("location"),
        "{told}"
    );
}
