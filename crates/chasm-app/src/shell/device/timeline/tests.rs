//! Looking back in the pane, over a story made up for it.

use chasm_device_protocol::journal::{ActionNote, ControlCause, Entry, GapCause, MediaEntry};
use chasm_device_protocol::{Aim, Doing, Expected, Point, Screen, Step, StepPart, TouchPhase};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

use super::super::follow::Shape;
use super::super::link::Target;
use super::super::tests::{
    Shim, asked, go_live, mount, past_run, past_run_of, target, wait, worktree,
};
use super::super::*;
use super::reader::Found;
use super::story::tests::{agent, ended, header, on, started, story_of, told};
use super::story::{Place, SECOND, Story, Why};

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
fn an_agent_s_finger_is_marked_again_after_looking_back(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let step = |part| {
        Entry::Step(Step {
            id: 1,
            actor: agent(),
            part,
        })
    };
    let doing = Doing::Tap {
        on: None,
        hold: false,
    };
    let done = [
        step(StepPart::Began { doing }),
        Entry::ActionStarted {
            id: 2,
            actor: agent(),
            action: ActionNote::Tap { target: None },
            step: Some(1),
        },
        Entry::Input {
            actor: agent(),
            event: InputEvent::Touch {
                finger: 0,
                phase: TouchPhase::Down,
                at: Point::new(30., 40.),
                edge: None,
            },
            action: Some(2),
            error: None,
        },
    ];
    let marked = |p: &DevicePane| !p.following.shapes(false).0.is_empty();
    pane.update(cx, |p, cx| {
        p.hear(News::Done(done.to_vec()), cx);
        assert!(marked(p));
        p.look_at(SECOND, cx);
        p.go_live(cx);
        assert!(marked(p));
        // What is done while it is hidden is known once it shows again.
        p.set_shown(false, cx);
        let ended = StepPart::Ended {
            met: None,
            not_done: None,
        };
        p.hear(News::Done(vec![step(ended)]), cx);
        p.set_shown(true, cx);
        assert!(p.following.deeds.last_of(&agent()).unwrap().ended.is_some());
    });
}

#[gpui::test]
fn what_was_done_shows_again_at_its_time(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let step = |id, part| {
        Entry::Step(Step {
            id,
            actor: agent(),
            part,
        })
    };
    let ended = |met| StepPart::Ended {
        met,
        not_done: None,
    };
    let on = Some("Add".to_owned());
    let element = |label: &str| chasm_device_protocol::ElementRef {
        label: Some(label.into()),
        ..Default::default()
    };
    let touch = |phase| Entry::Input {
        actor: agent(),
        event: InputEvent::Touch {
            finger: 0,
            phase,
            at: Point::new(30., 40.),
            edge: None,
        },
        action: Some(2),
        error: None,
    };
    let frame = chasm_device_protocol::Rect {
        x: 20.,
        y: 30.,
        width: 20.,
        height: 20.,
    };
    let expected = Expected {
        text: "Oat milk".into(),
        gone: false,
    };
    let mut scribe = told(
        vec![
            (0., header()),
            (0., started("a", 0.)),
            (
                2.,
                step(
                    1,
                    StepPart::Began {
                        doing: Doing::Tap { on, hold: false },
                    },
                ),
            ),
            (
                2.1,
                Entry::ActionStarted {
                    id: 2,
                    actor: agent(),
                    action: ActionNote::Tap { target: None },
                    step: Some(1),
                },
            ),
            (
                2.2,
                Entry::Aimed {
                    action: 2,
                    aim: Aim {
                        element: Some(element("Add")),
                        frame: Some(frame),
                        at: Point::new(30., 40.),
                        hold_ms: None,
                    },
                },
            ),
            (2.5, touch(TouchPhase::Down)),
            (2.6, touch(TouchPhase::Up)),
            (3., step(1, ended(None))),
            (
                6.,
                step(
                    3,
                    StepPart::Began {
                        doing: Doing::Wait {},
                    },
                ),
            ),
            (6., step(3, StepPart::Awaits { expected })),
            (8., step(3, ended(Some(false)))),
            (10., super::story::tests::ended("a")),
        ],
        10.,
    );
    tell_of(&pane, std::mem::take(&mut scribe.story), cx);
    let shapes = |cx: &mut VisualTestContext, tenths: u64| {
        pane.update(cx, |p, cx| {
            p.look_at(tenths * SECOND / 10, cx);
            p.past_shapes(cx)
        })
    };
    let outline = |shapes: &[Shape]| (shapes.iter()).any(|s| matches!(s, Shape::Outline { .. }));
    let finger = |shapes: &[Shape]| (shapes.iter()).any(|s| matches!(s, Shape::Finger { .. }));
    let rest = |shapes: &[Shape]| (shapes.iter()).any(|s| matches!(s, Shape::Rest { .. }));
    assert_eq!(shapes(cx, 19), []);
    // Stepping stops where it begins, and sees what it is about to touch.
    let first = shapes(cx, 20);
    assert!(outline(&first) && !finger(&first), "{first:?}");
    assert!(finger(&shapes(cx, 25)));
    // Then it is where it was, until its last deed.
    let between = shapes(cx, 50);
    assert!(rest(&between) && !finger(&between), "{between:?}");
    assert!(!rest(&shapes(cx, 90)));

    let said = pane.read_with(cx, |p, _| p.timeline.said_at(6 * SECOND).1);
    assert_eq!(
        said,
        "“Oat milk” didn't appear after an agent waited for it"
    );
    let failed = pane.read_with(cx, |p, _| {
        let moments = &p.timeline.story.moments;
        moments
            .iter()
            .filter(|m| m.failed())
            .map(|m| m.t)
            .collect::<Vec<_>>()
    });
    assert_eq!(failed, [6 * SECOND]);
}

#[gpui::test]
fn keys_step_by_picture_and_by_moment(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    pane.update(cx, |p, cx| p.look_at(5 * SECOND, cx));
    cx.simulate_keystrokes("right");
    assert_eq!(at(&pane, cx), Some(5.1));
    cx.simulate_keystrokes("left left");
    assert_eq!(at(&pane, cx), Some(4.9));
    cx.simulate_keystrokes("shift-left");
    assert_eq!(at(&pane, cx), Some(3.));
    cx.simulate_keystrokes("home");
    assert_eq!(at(&pane, cx), Some(0.));
    cx.simulate_keystrokes("end");
    assert_eq!(at(&pane, cx), Some(24.));
}

#[gpui::test]
fn a_password_is_a_gap_that_says_so(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let said = |t: u64, cx: &mut VisualTestContext| {
        pane.update(cx, |p, cx| p.look_at(t * SECOND, cx));
        cx.run_until_parked();
        pane.read_with(cx, |p, _| p.gap_says())
    };
    // Before it there is a picture, which nothing is said over. The file is
    // made up, so where there is a decoder it may have failed by now.
    let before = said(9, cx);
    pane.read_with(cx, |p, _| {
        let place = p.timeline.story.place(9 * SECOND);
        assert!(matches!(place, Place::Picture { .. }));
        assert!(p.timeline.playback.is_asked());
        assert_eq!(
            before,
            p.timeline.playback.failed.clone().map(|f| (f, false))
        );
    });

    let (says, kept_out) = said(12, cx).expect("a card");
    assert_eq!(says, Why::Secret.says());
    assert!(kept_out);
    assert!(cx.debug_bounds("device-gap").is_some());
    pane.read_with(cx, |p, _| {
        assert_eq!(p.timeline.playback.size(), None);
        assert!(!p.timeline.playback.is_asked());
    });
}

#[gpui::test]
fn the_track_says_why_a_part_looks_unlike_the_rest(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    let track = open(cx);
    cx.simulate_mouse_move(track.center(), None, Modifiers::none());
    cx.run_until_parked();
    // The password, from 10 s to 14 s of 24.
    let gap = cx.debug_bounds("device-stretch-0").expect("a stretch");
    let part = |x: gpui::Pixels| (x - track.left()) / track.size.width;
    assert!((part(gap.left()) - 10. / 24.).abs() < 0.02, "{gap:?}");
    assert!((part(gap.right()) - 14. / 24.).abs() < 0.02, "{gap:?}");
    // It is in nobody's way.
    cx.simulate_click(gap.center(), Modifiers::none());
    assert!((at(&pane, cx).unwrap() - 12.).abs() < 0.5);
}

#[gpui::test]
fn a_quiet_hour_is_gone_over_at_once(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    // Two bursts, and a clock that changes every minute between them.
    let hour = 3600.;
    let mut pictures: Vec<f64> = (0..=40).map(|n| f64::from(n) / 4.).collect();
    pictures.extend((1..60).map(|n| f64::from(n) * 60.));
    pictures.extend((0..=40).map(|n| hour + f64::from(n) / 4.));
    let story = story_of(&pictures, Vec::new(), hour + 10.);
    tell_of(&pane, story, cx);
    let track = open(cx);
    cx.simulate_mouse_move(track.center(), None, Modifiers::none());
    cx.run_until_parked();
    let quiet = cx.debug_bounds("device-stretch-0").expect("a stretch");
    assert!(cx.debug_bounds("device-stretch-1").is_none());
    assert!(quiet.size.width < px(20.), "{quiet:?}");

    // It says one thing wherever the pointer is in it.
    let mut said = Vec::new();
    for part in [0.1, 0.5, 0.9] {
        let x = quiet.left() + quiet.size.width * part;
        cx.simulate_mouse_move(point(x, track.center().y), None, Modifiers::none());
        said.push(pane.read_with(cx, |p, _| p.timeline.said_at(p.timeline.hover.unwrap())));
    }
    assert!(said[0].1.contains("Nothing happened for 1 h"), "{said:?}");
    assert!(said.iter().all(|s| *s == said[0]), "{said:?}");

    // A click shows the screen as it was then, by the clock's picture.
    cx.simulate_click(quiet.center(), Modifiers::none());
    let shown = at(&pane, cx).unwrap();
    assert!((60. ..hour).contains(&shown), "{shown}");
    pane.read_with(cx, |p, _| {
        let place = p.timeline.story.place(p.timeline.at.unwrap());
        assert!(matches!(place, Place::Picture { number, .. } if number > 40));
    });

    // A step from there or from beside it goes to where something happens.
    let near = |is: Option<f64>, t: f64| assert!((is.unwrap() - t).abs() < 0.01, "{is:?}");
    cx.simulate_keystrokes("right");
    near(at(&pane, cx), hour);
    cx.simulate_keystrokes("left");
    near(at(&pane, cx), 10.);
    cx.simulate_keystrokes("right");
    near(at(&pane, cx), hour);

    // A drag has one time in it, and those of the bursts beside it.
    let y = track.center().y;
    let left = MouseButton::Left;
    cx.simulate_mouse_down(point(quiet.left() - px(3.), y), left, Modifiers::none());
    assert!(at(&pane, cx).unwrap() < 11.);
    cx.simulate_mouse_move(point(quiet.left() + px(2.), y), left, Modifiers::none());
    assert_eq!(at(&pane, cx), Some(shown));
    cx.simulate_mouse_move(point(quiet.right() + px(3.), y), left, Modifiers::none());
    assert!(at(&pane, cx).unwrap() > hour - 1.);
    cx.simulate_mouse_up(point(quiet.right() + px(3.), y), left, Modifiers::none());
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
fn recordings_are_listed_under_the_device_they_are_of(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let pad = ("iPad Pro 11-inch (M5)", "iOS 27.3");
    let runs = [
        ("one", ("iPhone 17", "iOS 26.5")),
        ("two", pad),
        ("three", pad),
        ("four", ("iPhone 17", "iOS 27.3")),
        ("five", ("", "")),
    ];
    for (at, (run_id, kind)) in runs.into_iter().enumerate() {
        let since = BEGAN - 600_000 + at as u64 * 60_000;
        past_run_of(&shim.paths, run_id, kind, "/w", since, 5_000);
    }
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    pane.update(cx, |p, cx| {
        p.timeline.kept = run::kept(&shim.paths);
        assert_eq!(
            p.runs_under(),
            [
                "Recordings of this worktree",
                "Unknown device",
                "iPhone 17 · iOS 27.3",
                "iPad Pro 11-inch (M5)",
                "iPhone 17 · iOS 26.5",
            ]
        );
        // The header goes by the recording that is open, and the device.
        let own = p.kind();
        assert_eq!(p.shown_kind(), own);
        let kept = p.timeline.kept.clone();
        let two = kept.iter().find(|kept| kept.run_id == "two").unwrap();
        p.open_kept(two, cx);
        assert_eq!(p.shown_kind(), (pad.0.into(), pad.1.into()));
        p.go_live(cx);
        assert_eq!(p.shown_kind(), own);
    });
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
fn the_time_holds_its_tenths_back_while_it_runs(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    pane.update(cx, |p, cx| p.look_at(5 * SECOND, cx));
    let places = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let says = cx.debug_bounds("device-moment").unwrap();
        (cx.debug_bounds("device-tenths").is_some(), says.left())
    };
    let (tenths, left) = places(cx);
    assert!(tenths);
    cx.simulate_keystrokes("space");
    assert!(pane.read_with(cx, |p, _| p.timeline.is_playing()));
    assert_eq!(places(cx), (false, left));
    cx.simulate_keystrokes("space");
    assert_eq!(places(cx), (true, left));
}

#[gpui::test]
fn who_acted_is_known_of_the_run_on_show(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    pane.update(cx, |p, cx| {
        assert!(p.timeline.sessions().eq(["s"]));
        p.watch(None, cx);
        assert_eq!(p.timeline.sessions().count(), 0);
    });
}

#[gpui::test]
fn a_picture_looked_at_has_the_shape_of_the_screen_it_was_on(cx: &mut TestAppContext) {
    use chasm_device_capture::Orientation as Turned;

    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    // A device that is unfolded after ten seconds, and turned.
    let lit = |id, width, height| {
        let mut device = on();
        device.model = "iPhone Duo".into();
        device.screen = Some(Screen {
            id,
            width,
            height,
            scale: 3.,
            ..Screen::default()
        });
        Entry::Device(device)
    };
    let video = |file: &str, screen, t0: u64, orientation| {
        Entry::Media(MediaEntry::VideoStarted {
            file: file.into(),
            screen,
            t0: t0 * SECOND,
            width: 0,
            height: 0,
            orientation,
        })
    };
    let mut scribe = told(
        vec![
            (0., header()),
            (0., lit(1, 466., 678.)),
            (0., video("outer", 1, 0, Orientation::Portrait)),
            (10., ended("outer")),
            (10., lit(3, 669., 951.)),
            (10., video("inner", 3, 10, Orientation::LandscapeRight)),
            (20., ended("inner")),
        ],
        20.,
    );
    let story = std::mem::take(&mut scribe.story);
    pane.update(cx, |p, cx| {
        p.timeline.stop_reading();
        p.found(Found::Story(std::sync::Arc::new(story)), cx);
        for (t, width, screen, orientation) in [
            (15, 951., 3, Turned::LandscapeRight),
            (5, 466., 1, Turned::Portrait),
        ] {
            p.look_at(t * SECOND, cx);
            assert_eq!(p.past_shape().width, width);
            let seen = Seen {
                model: "iPhone Duo".into(),
                screen,
                orientation: Some(orientation),
            };
            assert_eq!(p.past_seen(), seen);
        }
    });
}

#[gpui::test]
fn before_its_first_picture_a_device_has_the_shape_it_had_then(cx: &mut TestAppContext) {
    use chasm_device_capture::Orientation as Turned;

    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let lit = |orientation| {
        let mut device = on();
        device.screen = Some(Screen {
            id: 1,
            width: 834.,
            height: 1210.,
            scale: 2.,
            orientation,
        });
        Entry::Device(device)
    };
    let video = |file: &str, t0: u64, orientation| {
        Entry::Media(MediaEntry::VideoStarted {
            file: file.into(),
            screen: 1,
            t0: t0 * SECOND,
            width: 0,
            height: 0,
            orientation,
        })
    };
    // Its recorder was ready after five seconds, and it was turned later.
    let mut scribe = told(
        vec![
            (0., header()),
            (0., lit(Orientation::Portrait)),
            (5., video("upright", 5, Orientation::Portrait)),
            (10., ended("upright")),
            (10., lit(Orientation::LandscapeLeft)),
            (10., video("turned", 10, Orientation::LandscapeLeft)),
            (20., ended("turned")),
        ],
        20.,
    );
    let story = std::mem::take(&mut scribe.story);
    pane.update(cx, |p, cx| {
        p.timeline.stop_reading();
        p.found(Found::Story(std::sync::Arc::new(story)), cx);
        for (t, width, orientation) in [
            (1, 834., Turned::Portrait),
            (15, 1210., Turned::LandscapeLeft),
        ] {
            p.look_at(t * SECOND, cx);
            assert_eq!(p.past_shape().width, width, "at {t} s");
            assert_eq!(p.past_seen().orientation, Some(orientation));
        }
    });
}

#[gpui::test]
fn what_leads_from_a_moment_fits_a_narrow_pane(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    // With what led to it beside them, and without.
    for t in [5, 3] {
        for width in [240., 270., 290., 310., 420.] {
            cx.simulate_resize(gpui::size(px(width), px(760.)));
            pane.update(cx, |p, cx| p.look_at(t * SECOND, cx));
            cx.run_until_parked();
            let strip = cx.debug_bounds("device-strip").unwrap();
            for id in ["device-send-moment", "device-to-turn", "device-to-files"] {
                let button = cx.debug_bounds(id).unwrap();
                let whole = strip.intersect(&button) == button;
                assert!(
                    whole,
                    "{id} at {t} s, {width} wide: {button:?} of {strip:?}"
                );
            }
        }
    }
}

#[gpui::test]
fn what_led_to_a_moment_is_said_only_where_it_fits(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    // An agent's touch, and then a crash, which is looked at.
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
    let crash = chasm_device_protocol::journal::Crash {
        process: "Quay".into(),
        ..Default::default()
    };
    let entries = vec![
        (0., header()),
        (1., touch(TouchPhase::Down)),
        (1.1, touch(TouchPhase::Up)),
        (3., Entry::Crash(crash)),
    ];
    tell_of(&pane, std::mem::take(&mut told(entries, 10.).story), cx);
    let crash = pane.read_with(cx, |p, _| {
        let story = &p.timeline.story;
        story.latest(story.end).unwrap().t
    });
    for (width, said) in [
        (240., false),
        (340., false),
        (400., false),
        (440., true),
        (700., true),
    ] {
        cx.simulate_resize(gpui::size(px(width), px(760.)));
        pane.update(cx, |p, cx| p.look_at(crash, cx));
        cx.run_until_parked();
        // What there is room for is known a frame later.
        pane.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("device-to-turn").is_some());
        let strip = cx.debug_bounds("device-strip").unwrap();
        let cause = cx.debug_bounds("device-cause");
        // What has no room is a line further down, where it is cut off.
        let line = cx.debug_bounds("device-send-moment").unwrap();
        let shown = cause.filter(|cause| cause.center().y < line.bottom());
        assert_eq!(shown.is_some(), said, "{width}: {cause:?}");
        assert!(
            shown.is_none_or(|c| strip.intersect(&c) == c && c.size.width > px(80.)),
            "{width}: {cause:?}"
        );
    }
}

#[gpui::test]
fn the_way_out_leads_to_live_only_where_something_is(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    pane.update(cx, |p, cx| p.look_at(SECOND, cx));
    cx.run_until_parked();
    let out = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.way_out().0);
    assert_eq!(out(cx), "Back to live");
    // Closed, it is still looked back on.
    let closed = super::super::lease::Card::default();
    pane.update(cx, |p, cx| p.set_lease(Lease::Held(closed), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, _| p.looking_back()));
    assert_eq!(out(cx), "Done");
    let live = cx.debug_bounds("device-live").unwrap();
    cx.simulate_click(live.center(), Modifiers::none());
    assert!(!pane.read_with(cx, |p, _| p.looking_back()));
}

#[gpui::test]
fn the_end_looked_at_stays_beside_the_break_as_the_run_goes_on(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    // Used for ten seconds, and left alone since.
    let pictures: Vec<f64> = (0..=40).map(|n| f64::from(n) / 4.).collect();
    let until = |end: f64| story_of(&pictures, Vec::new(), end);
    tell_of(&pane, until(60.), cx);
    open(cx);
    assert_eq!(at(&pane, cx), Some(60.));
    for end in [60.2, 61., 63., 90.] {
        tell_of(&pane, until(end), cx);
        assert_eq!(at(&pane, cx), Some(60.));
        pane.read_with(cx, |p, _| {
            let axis = &p.timeline.axis;
            let laid = axis.lay(p.timeline.view(), 400.);
            let playhead = laid.place(60 * SECOND);
            let (_, right, quiet) = laid.breaks().next().unwrap();
            assert_eq!((quiet.since, quiet.until), (10 * SECOND, 60 * SECOND));
            assert!(playhead > right, "{end}: {playhead} is in the break");
            assert_eq!(axis.quiet_at(60 * SECOND), None);
        });
    }
    // Back and there again it is the new end that counts.
    cx.simulate_keystrokes("escape");
    open(cx);
    assert_eq!(at(&pane, cx), Some(90.));
    pane.read_with(cx, |p, _| {
        assert_eq!(p.timeline.axis, p.timeline.story.axis.clone().into())
    });
}

#[gpui::test]
fn the_rows_keep_their_height_from_moment_to_moment(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    tell(&pane, cx);
    // By its width in design pixels: whether what is said has its own row.
    for (width, two) in [(340., true), (446., true), (640., true), (680., false)] {
        for zoom in [1., 0.85] {
            cx.update(|window, _| window.set_rem_size(gpui::px(16. * zoom)));
            cx.simulate_resize(gpui::size(px(width * zoom), px(760.)));
            let tracks = [1, 3, 5].map(|t| {
                pane.update(cx, |p, cx| p.look_at(t * SECOND, cx));
                cx.run_until_parked();
                // What there is room for is known a frame later.
                pane.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let says = cx.debug_bounds("device-moment").unwrap();
                let live = cx.debug_bounds("device-live").unwrap();
                assert_eq!(says.bottom() <= live.top(), two, "{width}");
                cx.debug_bounds("device-timeline").unwrap()
            });
            let first = tracks[0];
            assert!(tracks.iter().all(|at| *at == first), "{width}");
        }
    }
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
fn a_crash_is_told_under_the_device_until_it_is_looked_at(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let says = |cx: &mut VisualTestContext| cx.debug_bounds("device-crashed").is_some();
    // One of long ago is no news.
    tell_of(&pane, crashed(3600), cx);
    assert!(!says(cx));

    let before = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    tell_of(&pane, crashed(10), cx);
    assert!(says(cx));
    for width in [280., 340., 420.] {
        cx.simulate_resize(gpui::size(px(width), px(760.)));
        cx.run_until_parked();
        // What there is room for is known a frame later.
        pane.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let strip = cx.debug_bounds("device-strip").unwrap();
        for id in ["device-crashed", "device-see-crash"] {
            let part = cx.debug_bounds(id).unwrap();
            assert_eq!(strip.intersect(&part), part, "{id}, {width}");
        }
        let line = cx.debug_bounds("device-crashed").unwrap();
        let words = cx.debug_bounds("Quay crashed").unwrap();
        assert_eq!(line.intersect(&words), words, "{width}");
    }
    let now = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert_eq!(now, before);
    let see = cx.debug_bounds("device-see-crash").unwrap();
    cx.simulate_click(see.center(), Modifiers::none());
    assert_eq!(at(&pane, cx), Some(3.));
    // Known from then on.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(at(&pane, cx), None);
    assert!(!says(cx));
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
