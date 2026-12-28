//! Looking back in the pane, over a story made up for it.

use chasm_device_protocol::journal::{ControlCause, Entry, GapCause, MediaEntry};
use chasm_device_protocol::{Point, TouchPhase};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

use super::super::link::Target;
use super::super::tests::{Shim, asked, go_live, mount, past_run, target, wait, worktree};
use super::super::*;
use super::reader::Found;
use super::runs::Saving;
use super::story::tests::{agent, ended, header, started, told};
use super::story::{SECOND, Story};

/// Ten seconds of video, of which an agent's touch is at the third, then a
/// password, then ten more.
fn story() -> Story {
    let touch = |phase| Entry::Input {
        actor: agent(),
        event: InputEvent::Touch {
            finger: 0,
            phase,
            at: Point::new(5., 5.),
            edge: None,
        },
        action: None,
        error: None,
    };
    let mut scribe = told(
        vec![
            (0., header()),
            (0., started("a", 0.)),
            (3., touch(TouchPhase::Down)),
            (3.1, touch(TouchPhase::Up)),
            (10., ended("a")),
            (
                10.,
                Entry::Media(MediaEntry::VideoGap {
                    cause: GapCause::Secret,
                    since: 10 * SECOND,
                }),
            ),
            (14., started("b", 14.)),
            (24., ended("b")),
        ],
        24.,
    );
    std::mem::take(&mut scribe.story)
}

fn tell(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    tell_of(pane, story(), cx);
}

fn tell_of(pane: &Entity<DevicePane>, story: Story, cx: &mut VisualTestContext) {
    pane.update(cx, |p, cx| {
        // The run's own journal has nothing to look at.
        p.timeline.stop_reading();
        p.found(Found::Story(std::sync::Arc::new(story)), cx);
    });
    cx.update(|window, cx| {
        let focus = pane.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
}

/// Opens the timeline as its button does, and where its track is.
fn open(cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    assert!(cx.debug_bounds("device-track").is_none());
    let button = cx.debug_bounds("device-look-back").expect("a button");
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    cx.debug_bounds("device-track").expect("a track")
}

fn at(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Option<f64> {
    pane.read_with(cx, |p, _| p.timeline.at.map(|t| t as f64 / SECOND as f64))
}

#[gpui::test]
fn looking_back_never_reaches_the_device(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    assert_eq!(at(&pane, cx), None);

    let live = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    // That it is recorded shows without the timeline.
    assert!(cx.debug_bounds("device-recording").is_some());
    let track = open(cx);
    // It takes room from the screen only while it is open.
    let strip = cx.debug_bounds("device-strip").unwrap();
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert!(screen.size.height < live.size.height);
    assert_eq!(at(&pane, cx), Some(24.));
    cx.simulate_click(track.center(), Modifiers::none());
    assert!(at(&pane, cx).is_some_and(|t| t < 24.));
    // Nothing moves, for the pointer to stay on what it is on.
    assert_eq!(cx.debug_bounds("device-track"), Some(track));
    assert_eq!(cx.debug_bounds("device-strip"), Some(strip));
    let now = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert_eq!(now, screen);

    cx.simulate_mouse_down(screen.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        screen.center() + point(px(40.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(screen.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_keystrokes("a enter cmd-a left right space space");
    pane.update(cx, |p, cx| {
        p.insert_text("words", cx);
        p.press_button(Button::Home, cx);
        p.rotate(Orientation::LandscapeLeft, cx);
    });
    cx.run_until_parked();

    // One key back, and then a touch is the device's again.
    cx.simulate_keystrokes("escape");
    assert_eq!(at(&pane, cx), None);
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-track").is_none());
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert_eq!(screen, live);
    assert_eq!(shim.input(), []);
    pane.read_with(cx, |p, _| assert_eq!(p.control(), None));
    cx.simulate_click(screen.center(), Modifiers::none());
    wait("a touch", cx, |_| !shim.input().is_empty());
}

#[gpui::test]
fn what_is_held_is_let_go_of_before_looking_back(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_mouse_down(screen.center(), MouseButton::Left, Modifiers::none());
    pane.update(cx, |p, cx| p.look_at(SECOND, cx));
    wait("the finger off", cx, |_| {
        matches!(
            shim.input().last(),
            Some((
                _,
                InputEvent::Touch {
                    phase: TouchPhase::Cancel,
                    ..
                }
            ))
        )
    });
}

#[gpui::test]
fn the_moment_leads_to_the_turn_of_the_agent_before_it(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let heard = said.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &DeviceEvent, _| {
            heard.borrow_mut().push(event.clone())
        })
        .detach()
    });
    pane.update(cx, |p, cx| {
        // Nobody did anything by then.
        p.look_at(SECOND, cx);
        p.show_cause(false, cx);
        p.look_at(8 * SECOND, cx);
        p.show_cause(true, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        *said.borrow(),
        [DeviceEvent::Turn {
            session: "s".into(),
            wall_ms: 1_700_000_003_000,
            files: true,
        }]
    );
}

#[gpui::test]
fn looking_back_and_inspecting_leave_each_other(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let modes = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        pane.read_with(cx, |p, _| (p.looking_back(), p.inspecting()))
    };
    let inspect = |cx: &mut VisualTestContext| {
        pane.update_in(cx, |p, window, cx| p.toggle_inspecting(window, cx))
    };

    pane.update(cx, |p, cx| p.look_at(SECOND, cx));
    assert_eq!(modes(cx), (true, false));
    inspect(cx);
    // The screen hasn't changed meanwhile, so no picture comes.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    assert_eq!(modes(cx), (false, true));
    assert!(cx.debug_bounds("device-inspect-strip").is_some());

    open(cx);
    assert_eq!(modes(cx), (true, false));
    assert!(cx.debug_bounds("device-inspect-strip").is_none());

    // From either, one key goes to the device as it is.
    cx.simulate_keystrokes("escape");
    assert_eq!(modes(cx), (false, false));
    pane.update(cx, |p, cx| p.look_at(SECOND, cx));
    inspect(cx);
    cx.simulate_keystrokes("escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    assert_eq!(modes(cx), (false, false));
    assert_eq!(shim.input(), []);
}

/// When the story begins that the tests tell.
const BEGAN: u64 = 1_700_000_000_000;

#[gpui::test]
fn a_moment_from_the_chat_is_found_in_the_run_it_was_in(cx: &mut TestAppContext) {
    let shim = Shim::start();
    past_run(&shim.paths, "first", "/w", BEGAN - 60_000, 30_000);
    past_run(&shim.paths, "second", "/w", BEGAN, 30_000);
    cx.executor().allow_parking();
    let (pane, cx) =
        cx.add_window_view(|w, cx| DevicePane::new(shim.paths.clone(), worktree(), w, cx));
    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let heard = failed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &DeviceEvent, _| {
            heard.set(heard.get() || matches!(event, DeviceEvent::Failed(_)))
        })
        .detach()
    });
    let on_show = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| p.timeline.run.as_ref().map(|r| r.run_id.clone()))
    };
    let shows = |run: &str, cx: &mut VisualTestContext| {
        wait(run, cx, |cx| on_show(cx).as_deref() == Some(run));
    };

    // The click opens the pane, which hears of its device only after it.
    pane.update(cx, |p, cx| {
        p.look_at_wall(BEGAN + 3000, cx);
        p.set_lease(Lease::Running(target()), cx);
        p.set_shown(true, cx);
    });
    shows("second", cx);
    assert!(!failed.get());
    tell(&pane, cx);
    assert_eq!(at(&pane, cx), Some(3.));

    // One from before the run on show, whose recording isn't known yet, is
    // not at the start of that run.
    pane.update(cx, |p, cx| p.go_live(cx));
    tell(&pane, cx);
    pane.update(cx, |p, cx| {
        p.timeline.kept.clear();
        p.look_at_wall(BEGAN - 50_000, cx);
        assert!(!p.looking_back());
    });
    shows("first", cx);
    assert!(!failed.get());

    // One that is nowhere is said to be, once all are known.
    pane.update(cx, |p, cx| {
        p.go_live(cx);
        p.look_at_wall(1000, cx);
    });
    wait("word of it", cx, |_| failed.get());
    pane.read_with(cx, |p, _| assert!(!p.looking_back()));
}

/// The pane of a device that is hidden is opened for it, and knows nothing
/// yet.
#[gpui::test]
fn a_pane_just_opened_looks_back_once_it_knows_on_what(cx: &mut TestAppContext) {
    let shim = Shim::start();
    past_run(&shim.paths, "older", "/w", BEGAN - 60_000, 5_000);
    past_run(&shim.paths, "last", "/w", BEGAN - 30_000, 5_000);
    cx.executor().allow_parking();
    let (pane, cx) =
        cx.add_window_view(|w, cx| DevicePane::new(shim.paths.clone(), worktree(), w, cx));
    let look = |cx: &mut VisualTestContext| {
        pane.update(cx, |p, cx| {
            p.look_back_once_known(cx);
            assert!(!p.looking_back());
        })
    };
    // Its device is closed: what it was last.
    look(cx);
    let run = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| p.timeline.run.as_ref().map(|r| r.run_id.clone()))
    };
    wait("the last run", cx, |cx| run(cx).as_deref() == Some("last"));

    // It runs: from its end, as the button does.
    pane.update(cx, |p, cx| {
        p.go_live(cx);
        p.set_lease(Lease::Running(target()), cx);
        p.set_shown(true, cx);
    });
    look(cx);
    tell(&pane, cx);
    assert_eq!(at(&pane, cx), Some(24.));
}

/// Input for a device that is shown live.
fn use_screen(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_click(screen.center(), Modifiers::none());
    cx.simulate_keystrokes("a enter");
    pane.update(cx, |p, cx| {
        p.insert_text("words", cx);
        p.press_button(Button::Home, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn another_recording_is_looked_back_on_from_the_pick_on(cx: &mut TestAppContext) {
    let shim = Shim::start();
    // Nothing can be read of it, so that reading it takes for ever.
    past_run(&shim.paths, "first", "/w", 1_700_000_000_000, 30_000);
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let kept = run::kept(&shim.paths);
    let first = kept.iter().find(|kept| kept.run_id == "first").unwrap();
    let back = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.looking_back());
    // From looking back at the device's own run, and from live.
    for from_live in [false, true] {
        pane.update(cx, |p, cx| match from_live {
            true => p.go_live(cx),
            false => p.look_at(SECOND, cx),
        });
        assert_eq!(back(cx), !from_live);
        pane.update(cx, |p, cx| p.open_kept(first, cx));
        cx.run_until_parked();
        assert!(back(cx));
        assert!(cx.debug_bounds("device-live").is_some());
        use_screen(&pane, cx);
    }
    // One key goes to the device, whose first input is what comes then.
    cx.simulate_keystrokes("escape");
    assert!(!back(cx));
    cx.run_until_parked();
    assert_eq!(shim.input(), []);
    use_screen(&pane, cx);
    wait("input", cx, |_| !shim.input().is_empty());
}

#[gpui::test]
fn a_device_that_starts_again_leaves_what_is_looked_at(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let on_show = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            let run = p.timeline.run.as_ref().unwrap().run_id.clone();
            (run, p.looking_back())
        })
    };
    let own = target().run_id;
    let next = |cx: &mut VisualTestContext| {
        pane.update(cx, |p, cx| {
            p.set_lease(Lease::Held(Card::default()), cx);
            let run_id = "run-2".into();
            p.set_lease(Lease::Running(Target { run_id, ..target() }), cx);
        });
        cx.run_until_parked();
    };
    pane.update(cx, |p, cx| p.look_at(SECOND, cx));
    next(cx);
    assert_eq!(on_show(cx), (own, true));
    assert_eq!(at(&pane, cx), Some(1.));
    pane.update(cx, |p, cx| p.go_live(cx));
    assert_eq!(on_show(cx), ("run-2".into(), false));
}

#[gpui::test]
fn an_agent_reads_of_the_user_and_not_of_itself(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    let control = |from, to| Entry::Control {
        from,
        to,
        cause: ControlCause::Asked,
    };
    let key = |actor| Entry::Input {
        actor,
        event: InputEvent::Text { text: "a".into() },
        action: None,
        error: None,
    };
    let story = told(
        vec![
            (0., header()),
            (1., control(None, Some(Actor::User))),
            (2., key(Actor::User)),
            (3., control(Some(Actor::User), None)),
            (4., key(agent())),
        ],
        5.,
    )
    .story;
    // The user reads it as before.
    let says = |t: u64| pane.read_with(cx, |p, _| p.timeline.tell(story.latest(t).unwrap()));
    assert_eq!(says(2 * SECOND), "You typed");
    let text = pane.read_with(cx, |p, _| p.describe_moment(&story, 2 * SECOND));
    for line in [
        "-1.0 The user took control\n",
        "+0.0 The user typed\n",
        "+1.0 The user handed control back\n",
        "+2.0 An agent typed (session s, turn 1.2)\n",
    ] {
        assert!(text.contains(line), "{line:?} in {text}");
    }
    assert!(!text.contains("You"), "{text}");
}

/// A run whose app crashed three seconds in, begun `ago_s` seconds ago.
fn crashed(ago_s: u64) -> Story {
    let Entry::Header(mut header) = header() else {
        panic!()
    };
    header.wall_ms = crate::sidebar::now_ms() as u64 - ago_s * 1000;
    let crash = chasm_device_protocol::journal::Crash {
        process: "Quay".into(),
        reason: "SIGSEGV".into(),
        ..Default::default()
    };
    let entries = vec![(0., Entry::Header(header)), (3., Entry::Crash(crash))];
    std::mem::take(&mut told(entries, 10.).story)
}

#[gpui::test]
fn a_crash_is_told_once_an_agent_has_its_answer(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    cx.simulate_click(screen.center(), Modifiers::none());
    let mine = |p: &DevicePane| p.control() == Some(&Actor::User);
    wait("control", cx, |cx| pane.read_with(cx, |p, _| mine(p)));
    let tell = |ask, cx: &mut VisualTestContext| {
        pane.update(cx, |p, cx| {
            let told = Told {
                ask,
                ..Told::default()
            };
            p.tell(told, cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    let says = |cx: &mut VisualTestContext| {
        ["device-ask", "device-crashed"].map(|id| cx.debug_bounds(id).is_some())
    };
    let ask = |ago_s: i64| {
        let mut ask = asked();
        ask.since_ms = crate::sidebar::now_ms() - ago_s * 1000;
        Some(ask)
    };
    // One that was no news before the question isn't after it.
    tell_of(&pane, crashed(1000), cx);
    tell(ask(100), cx);
    tell(None, cx);
    assert_eq!(says(cx), [false, false]);
    for width in [280., 420.] {
        cx.simulate_resize(gpui::size(px(width), px(760.)));
        // It crashed while the question stood, which was for long.
        tell(ask(1000), cx);
        tell_of(&pane, crashed(400), cx);
        assert_eq!(says(cx), [true, false], "{width}");
        tell(None, cx);
        assert_eq!(says(cx), [false, true], "{width}");
        for id in ["device-crashed", "device-see-crash", "device-hand-back"] {
            let strip = cx.debug_bounds("device-strip").unwrap();
            let part = cx.debug_bounds(id).unwrap();
            assert_eq!(strip.intersect(&part), part, "{id}, {width}");
        }
    }
    // Words are whole or not there, with "Hand back" beside them.
    for (width, says) in [
        (900., Some("Quay crashed")),
        (385., Some("Quay crashed")),
        (324., Some("App crashed")),
        (280., None),
        (240., None),
    ] {
        cx.simulate_resize(gpui::size(px(width), px(760.)));
        cx.run_until_parked();
        // What there is room for is known a frame later.
        pane.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let line = cx.debug_bounds("device-crashed").unwrap();
        for words in ["Quay crashed", "App crashed", "Crashed"] {
            let shown = cx.debug_bounds(words);
            assert_eq!(shown.is_some(), says == Some(words), "{words}, {width}");
            assert!(
                shown.is_none_or(|w| line.intersect(&w) == w),
                "{words}, {width}"
            );
        }
        let strip = cx.debug_bounds("device-strip").unwrap();
        let see = cx.debug_bounds("device-see-crash").unwrap();
        assert_eq!(strip.intersect(&see), see, "{width}");
    }
}

/// Opens the clip at the third second, where the agent's touch is, and where
/// its track is.
fn clip(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    let track = open(cx);
    pane.update(cx, |p, cx| p.look_at(5 * SECOND, cx));
    cx.run_until_parked();
    press("device-clip", cx);
    track
}

fn press(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn ends(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Option<(f64, f64)> {
    let secs = |t: u64| (t as f64 / SECOND as f64 * 10.).round() / 10.;
    pane.read_with(cx, |p, _| {
        let (from, until) = p.timeline.clip.as_ref()?.ends();
        Some((secs(from), secs(until)))
    })
}

#[gpui::test]
fn a_clip_is_marked_with_handles_that_show_their_picture(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let track = clip(&pane, cx);
    // The turn of the touch at the third second, with some room.
    assert_eq!(ends(&pane, cx), Some((2.5, 4.6)));
    // The playhead was past it.
    assert_eq!(at(&pane, cx), Some(2.5));

    let from = cx.debug_bounds("device-clip-from").expect("a handle");
    let until = cx.debug_bounds("device-clip-until").expect("a handle");
    let away = (until.center().x - from.center().x) / 2.;
    let to = until.center() - point(away, px(0.));
    cx.simulate_mouse_down(until.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let (start, now) = ends(&pane, cx).unwrap();
    assert!(start == 2.5 && (now - 3.5).abs() < 0.2, "{now}");
    assert!((at(&pane, cx).unwrap() - now).abs() < 0.1);
    // Never over the other.
    let left = point(track.left(), track.center().y);
    cx.simulate_mouse_move(left, MouseButton::Left, Modifiers::none());
    assert_eq!(ends(&pane, cx), Some((2.5, 3.)));
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    // Let go of, it stays.
    cx.simulate_mouse_move(left, None, Modifiers::none());
    assert_eq!(ends(&pane, cx), Some((2.5, now)));

    // The keys go by the handle moved last, also after a look elsewhere.
    let elsewhere = point(track.right() - px(2.), track.center().y);
    cx.simulate_click(elsewhere, Modifiers::none());
    assert_eq!(ends(&pane, cx), Some((2.5, now)));
    cx.simulate_keystrokes("shift-right");
    assert_eq!(ends(&pane, cx), Some((2.5, 24.)));
    assert!(at(&pane, cx).unwrap() > 23.9);
    cx.simulate_keystrokes("shift-left");
    assert_eq!(ends(&pane, cx), Some((2.5, 3.)));
    cx.simulate_keystrokes("right");
    assert_eq!(ends(&pane, cx), Some((2.5, 3.1)));

    // From the end it plays from the beginning.
    cx.simulate_keystrokes("space");
    assert_eq!(at(&pane, cx), Some(2.5));
    assert!(pane.read_with(cx, |p, _| p.timeline.plays.is_some()));
}

#[gpui::test]
fn a_handle_moves_as_far_as_the_pointer(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let before = pane.read_with(cx, |p, _| p.timeline.window);
    clip(&pane, cx);
    // Pressed beside its middle and hardly moved.
    let handle = cx.debug_bounds("device-clip-until").expect("a handle");
    let press = handle.center() + point(px(7.), px(0.));
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    let to = press - point(px(1.), px(0.));
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let after = cx.debug_bounds("device-clip-until").expect("a handle");
    let moved = f32::from(handle.center().x - after.center().x);
    assert!((moved - 1.).abs() < 0.3, "{moved}");

    // What was nearer for it isn't once it is left, also for what is live.
    pane.update(cx, |p, cx| p.go_live(cx));
    assert_eq!(pane.read_with(cx, |p, _| p.timeline.window), before);
}

#[gpui::test]
fn escape_leaves_the_clip_before_the_past(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    clip(&pane, cx);
    let long = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| {
            let plan = p.timeline.clip.as_ref()?.plan()?;
            Some(plan.long() as f64 / SECOND as f64)
        })
    };
    let short = long(cx).unwrap();
    press("device-clip-skip", cx);
    assert!(long(cx).unwrap() >= short);
    press("device-clip-taps", cx);

    let looked = at(&pane, cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(ends(&pane, cx), None);
    assert_eq!(at(&pane, cx), looked);
    cx.simulate_keystrokes("escape");
    assert_eq!(at(&pane, cx), None);
}

#[gpui::test]
fn a_save_goes_on_whatever_the_user_looks_at_until_it_is_stopped(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    clip(&pane, cx);
    let marked = ends(&pane, cx);
    let called_off = std::sync::Arc::new(AtomicBool::new(false));
    let saving = |clip| Saving {
        what: "Saving clip 0:10".into(),
        done: 0.4,
        called_off: called_off.clone(),
        marked: clip,
    };
    pane.update(cx, |p, cx| {
        let dir = p.timeline.run.as_ref().unwrap().dir.clone();
        let clip = p.timeline.leave_clip().map(|clip| (clip, dir));
        p.timeline.saving = Some(saving(clip));
        cx.notify();
    });
    cx.run_until_parked();
    // The moment looked at is told as ever, and Escape leads to the device.
    assert!(cx.debug_bounds("device-tenths").is_some());
    assert!(cx.debug_bounds("device-live").is_some());
    cx.simulate_keystrokes("escape");
    assert_eq!(at(&pane, cx), None);
    assert!(!called_off.load(Ordering::Relaxed));
    press("device-saving-stop", cx);
    assert!(called_off.load(Ordering::Relaxed));

    // What wasn't saved is marked again for one who still looks back.
    let end = |cx: &mut VisualTestContext| {
        pane.update(cx, |p, _| {
            let stopped = p.timeline.saving.take().unwrap();
            let clip = stopped.marked.clone();
            p.mark_again(stopped);
            p.timeline.saving = Some(saving(clip));
        });
        ends(&pane, cx)
    };
    assert_eq!(end(cx), None);
    pane.update(cx, |p, cx| p.look_at(5 * SECOND, cx));
    assert_eq!(end(cx), marked);
}

#[gpui::test]
fn the_saved_video_is_shown_from_its_line(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let file = std::path::PathBuf::from("/tmp/a clip.mp4");
    pane.update(cx, |p, cx| {
        let told = super::super::by_hand::Told {
            says: "Saved a clip.mp4 in Downloads".into(),
            shorter: Vec::new(),
            failed: false,
        };
        p.tell_saved(told, Some(file.clone()), cx);
    });
    cx.run_until_parked();
    crate::shell::REVEALED.take();
    press("device-saved-reveal", cx);
    assert_eq!(crate::shell::REVEALED.take(), [file]);
}
