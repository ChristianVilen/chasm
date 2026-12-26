//! What the user sees between the click that opens a device and the first
//! touch on it, and on the way out: one state, in which nothing moves.

use std::thread;

use chasm_device_protocol::{Features, write_gated};
use chasm_protocol::{
    DeviceBaseState, DeviceLink, DevicePhase, DeviceProblem, DeviceRun, DeviceStep, DeviceWait,
    DevicesSnapshot,
};
use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};

use super::lease::{self, Asked, Told};
use super::link::Target;
use super::own_tests::{all, row};
use super::tests::{Shim, go_live, mount, target, wait};
use super::*;

const PHONE: (&str, [f32; 3]) = ("iPhone 18", [410., 890., 3.]);

/// All that has a place of its own on the way in.
const PLACED: [&str; 9] = [
    "device-inspect",
    "device-shot",
    "device-look-back",
    "device-home",
    "device-more",
    "device-shut-down",
    "device-maximise",
    "device-hide",
    "device-strip",
];

type Places = Vec<(&'static str, Option<Bounds<Pixels>>)>;

#[test]
fn words_that_wrap_leave_none_alone() {
    let together = |text| super::view::together(text).to_string();
    assert_eq!(
        together("deleted outside Chasm."),
        "deleted outside\u{a0}Chasm."
    );
    assert_eq!(together("Empty"), "Empty");
}

/// Where everything is, with the device's screen.
fn places(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Places {
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    let mut places: Places = vec![("screen", Some(placed.screen))];
    places.extend(PLACED.map(|id| (id, cx.debug_bounds(id))));
    for (id, at) in &places {
        assert!(at.is_some(), "no {id}");
    }
    places
}

fn starting(step: DeviceStep) -> DevicePhase {
    DevicePhase::Starting {
        step,
        since_ms: crate::sidebar::now_ms(),
        detail: None,
    }
}

fn run(locked: bool, link: DeviceLink) -> Option<DeviceRun> {
    let Target { run_id, .. } = target();
    Some(DeviceRun {
        id: run_id,
        profile: None,
        link,
        ask: None,
        control: None,
        locked,
    })
}

/// What chasmd says of the worktree's device, at `phase` with `run`.
fn at(model: &str, phase: DevicePhase, run: Option<DeviceRun>) -> DevicesSnapshot {
    let mut row = row(phase);
    row.id = target().device_id;
    row.model = model.into();
    row.run = run;
    all(vec![row])
}

/// Has the pane hear it, as the window tells it.
fn hear(
    pane: &Entity<DevicePane>,
    all: &DevicesSnapshot,
    asked: &Asked,
    cx: &mut VisualTestContext,
) {
    let worktree = row(DevicePhase::Ready {}).worktree;
    let lease = lease::of(all, &worktree, asked, &|w| w.path.clone());
    pane.update(cx, |p, cx| {
        p.told = Told::of(all, &worktree, asked);
        p.set_lease(lease, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

/// The words, time and button of the line under the device.
fn says(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Option<way::Says> {
    pane.read_with(cx, |p, _| p.way_says(&p.phase()))
}

/// Whether the picture can have a layer of its own.
fn is_bare(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> bool {
    pane.read_with(cx, |p, cx| p.is_bare(&p.phase(), cx))
}

#[gpui::test]
fn a_device_that_came_back_empty_says_so_until_that_is_read(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    let gone = |run: DeviceRun| {
        let mut all = at("Fake 1", DevicePhase::Ready {}, Some(run));
        all.devices[0].problem = Some(DeviceProblem {
            message: "this is a new, empty simulator".into(),
            hint: "The old one was deleted outside Chasm. Install your app again".into(),
            ..DeviceProblem::default()
        });
        all
    };
    let first = run(false, DeviceLink::Connected {}).unwrap();
    hear(&pane, &gone(first.clone()), &Asked::default(), cx);
    go_live(&pane, cx);
    pane.read_with(cx, |p, _| {
        let news = p.told.news.as_ref().unwrap();
        assert_eq!(news.message, "This is a new, empty simulator");
        assert_eq!(news.why, "The old one was deleted outside Chasm.");
        assert_eq!(news.next.as_ref().unwrap(), "Install your app again.");
    });
    let shown = |cx: &mut VisualTestContext| cx.debug_bounds("device-news");
    let news = shown(cx).expect("the news");
    // It is beside the screen, which keeps its layer.
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert!(news.top() >= screen.bottom());

    let read = cx.debug_bounds("device-news-read").unwrap().center();
    // The cross is beside the first line, and has no row of its own.
    let line = crate::style::ty::LABEL.line.to_pixels(px(16.));
    assert!(read.y < news.top() + px(10.) + line, "{news:?} {read:?}");
    cx.simulate_click(read, Modifiers::none());
    assert!(shown(cx).is_none());
    hear(&pane, &gone(first.clone()), &Asked::default(), cx);
    assert!(shown(cx).is_none());

    // What is told of another run is news again, and of none is none.
    pane.update(cx, |p, cx| {
        p.told.news.as_mut().unwrap().run = "another".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shown(cx).is_some());
    let fine = at("Fake 1", DevicePhase::Ready {}, Some(first));
    hear(&pane, &fine, &Asked::default(), cx);
    assert!(shown(cx).is_none());
}

fn opening(model: &str) -> Asked {
    Asked {
        opening: true,
        kind: Some((model.into(), "iOS 27.3".into())),
        ..Asked::default()
    }
}

/// Goes from the click to a device that is used, and checks at each state of
/// chasmd's, the shim's and the link's that the pane is as it was.
fn walk((model, screen): (&str, [f32; 3]), cx: &mut TestAppContext) {
    let shim = Shim::locked(model, screen);
    let (pane, cx) = mount(&shim.paths, cx);
    // Where one kind is all there is, its frame is there before the click.
    let mut before = all(Vec::new());
    before.bases[0].model = model.into();
    hear(&pane, &before, &Asked::default(), cx);
    let frame = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    hear(&pane, &before, &opening(model), cx);
    let first = places(&pane, cx);
    let kept = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    assert_eq!(kept.screen, frame.screen);
    let cancel = cx.debug_bounds("device-cancel").expect("a way back");
    let line = way::Says {
        says: format!("Starting {model}").into(),
        time: None,
        cancel: Some(Offer::Cancel),
    };
    let shape = pane.read_with(cx, |p, _| p.shape);
    assert_eq!([shape.width, shape.height, shape.density], screen);
    let same = |what: &str, cx: &mut VisualTestContext| {
        assert_eq!(places(&pane, cx), first, "{what}");
        assert_eq!(says(&pane, cx), Some(line.clone()), "{what}");
        assert_eq!(cx.debug_bounds("device-cancel"), Some(cancel), "{what}");
        assert!(cx.debug_bounds("device-card").is_none(), "{what}");
        assert!(cx.debug_bounds("device-recording").is_none(), "{what}");
    };
    same("asked", cx);
    let none = Asked::default();
    let wait_ = DeviceWait::Slot {};
    let mut next = at(
        model,
        DevicePhase::Queued {
            position: 1,
            wait: wait_,
        },
        None,
    );
    next.pool.booted = 0;
    hear(&pane, &next, &none, cx);
    same("about to start", cx);
    for step in [DeviceStep::Clone {}, DeviceStep::Boot {}] {
        hear(&pane, &at(model, starting(step), None), &none, cx);
        same("starting", cx);
    }
    // The shim is there, and then the link to it.
    let early = |step| at(model, starting(step), run(true, DeviceLink::Connected {}));
    hear(&pane, &early(DeviceStep::Boot {}), &none, cx);
    same("connecting", cx);
    wait("connection", cx, |cx| {
        pane.read_with(cx, |p, _| p.connection == Connection::Up)
    });
    same("connected", cx);

    // iOS shows something long before anybody may touch it.
    let [width, height, density] = screen;
    pane.update(cx, |p, cx| {
        let across = |points: f32| (points * density) as u32;
        p.frames.fake(across(width), across(height));
        cx.notify();
    });
    cx.run_until_parked();
    same("the first picture", cx);
    assert!(pane.read_with(cx, |p, _| p.way_shows()));
    assert!(!is_bare(&pane, cx));
    thread::sleep(way::FADE);
    pane.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(is_bare(&pane, cx), "something is left over the picture");
    assert!(cx.debug_bounds("device-underway").is_none());
    same("the whole picture", cx);
    let middle = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen.center());
    cx.simulate_click(middle, Modifiers::none());
    for step in [DeviceStep::Check {}, DeviceStep::Connect {}] {
        hear(&pane, &early(step), &none, cx);
        same("checking", cx);
    }
    assert_eq!(shim.input(), []);

    // chasmd's word may be there before the shim's, or after it.
    let ready = at(
        model,
        DevicePhase::Ready {},
        run(false, DeviceLink::Connected {}),
    );
    hear(&pane, &ready, &none, cx);
    same("ready", cx);
    let mut daemon = shim.daemon();
    write_gated(
        &mut daemon,
        Features::EMPTY,
        &Request::Lock { locked: false },
    )
    .unwrap();
    wait("the device", cx, |cx| {
        pane.read_with(cx, |p, _| p.phase().is_live())
    });
    assert!(is_bare(&pane, cx));
    assert_eq!(places(&pane, cx), first);
    assert_eq!(says(&pane, cx), None);
    assert!(cx.debug_bounds("device-cancel").is_none());
    // That the recorder gets ready is no news.
    assert!(cx.debug_bounds("device-recording").is_none());
    cx.simulate_click(middle, Modifiers::none());
    wait("the touch", cx, |_| shim.input().len() == 2);
}

#[gpui::test]
fn nothing_moves_from_the_click_to_a_device_that_is_used(cx: &mut TestAppContext) {
    walk(PHONE, cx);
}

#[gpui::test]
fn an_ipad_has_its_own_size_from_the_click_on(cx: &mut TestAppContext) {
    walk(("iPad Air", [820., 1180., 2.]), cx);
}

/// The pane of an open device, and chasmd's connection to its shim.
fn used<'a>(
    shim: &Shim,
    cx: &'a mut TestAppContext,
) -> (Entity<DevicePane>, &'a mut VisualTestContext) {
    let (pane, cx) = mount(&shim.paths, cx);
    let ready = at(
        PHONE.0,
        DevicePhase::Ready {},
        run(false, DeviceLink::Connected {}),
    );
    hear(&pane, &ready, &Asked::default(), cx);
    let mut daemon = shim.daemon();
    write_gated(
        &mut daemon,
        Features::EMPTY,
        &Request::Lock { locked: false },
    )
    .unwrap();
    wait("the shim", cx, |cx| {
        pane.read_with(cx, |p, _| p.state.as_ref().is_some_and(|s| !s.locked))
    });
    super::tests::go_live(&pane, cx);
    (pane, cx)
}

#[gpui::test]
fn a_device_is_used_on_while_a_new_chasmd_checks_it(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = used(&shim, cx);
    let before = places(&pane, cx);
    let connected = run(false, DeviceLink::Connected {});
    let connecting = run(false, DeviceLink::Connecting {});
    for run in [None, connecting, connected] {
        let checked = at(PHONE.0, starting(DeviceStep::Check {}), run);
        hear(&pane, &checked, &Asked::default(), cx);
        assert!(pane.read_with(cx, |p, _| p.phase().is_live()));
        assert_eq!(places(&pane, cx), before);
        assert_eq!(says(&pane, cx), None);
    }
}

#[gpui::test]
fn a_device_that_is_lost_for_a_moment_stays_as_it_is(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = used(&shim, cx);
    let before = places(&pane, cx);
    pane.update(cx, |p, cx| p.hear(News::Down, cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, _| p.phase() == Phase::Stale
        && p.is_calm(&p.phase())));
    assert_eq!(places(&pane, cx), before);
    assert!(cx.debug_bounds("device-way").is_none());
    // Only what lasts is told, and it is still the last picture.
    thread::sleep(way::CALM);
    pane.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(says(&pane, cx).unwrap().says, "Connecting again");
    assert!(cx.debug_bounds("device-way").is_some());
    assert!(cx.debug_bounds("device-card").is_none());
    assert!(cx.debug_bounds("device-underway").is_none());
    assert_eq!(places(&pane, cx), before);
}

#[gpui::test]
fn closing_a_device_moves_nothing_until_it_is_off(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = used(&shim, cx);
    let before = places(&pane, cx);
    let none = Asked::default();
    hear(
        &pane,
        &at(PHONE.0, DevicePhase::Stopping {}, None),
        &none,
        cx,
    );
    let line = says(&pane, cx).unwrap();
    assert_eq!(
        (line.says.as_ref(), line.cancel),
        ("Closing iPhone 18", None)
    );
    assert_eq!(places(&pane, cx), before);
    assert!(cx.debug_bounds("device-card").is_none());

    // Off, only the frame is left, where it was.
    hear(&pane, &at(PHONE.0, DevicePhase::Off {}, None), &none, cx);
    let screen = pane.read_with(cx, |p, _| p.placed.get().unwrap().screen);
    assert_eq!(Some(screen), before[0].1);
    assert_eq!(cx.debug_bounds("device-strip"), before[9].1);
    assert!(cx.debug_bounds("device-card").is_some());
    assert!(cx.debug_bounds("device-shut-down").is_none());
    // What is left stands together, where the last of it was.
    let bounds = |id, cx: &mut VisualTestContext| cx.debug_bounds(id).unwrap();
    let past = bounds("device-look-back", cx);
    let maximise = bounds("device-maximise", cx);
    let hide = bounds("device-hide", cx);
    assert_eq!([Some(maximise), Some(hide)], [before[7].1, before[8].1]);
    let gap = hide.left() - maximise.right();
    assert_eq!(maximise.left() - past.right(), gap);
    for id in [
        "device-inspect",
        "device-shot",
        "device-home",
        "device-more",
    ] {
        assert!(cx.debug_bounds(id).is_none(), "{id}");
    }
    // And it opens as it did the first time.
    hear(&pane, &all(Vec::new()), &opening(PHONE.0), cx);
    assert_eq!(places(&pane, cx), before);
}

#[gpui::test]
fn preparing_and_waiting_say_so_in_the_same_place(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = mount(&shim.paths, cx);
    pane.update(cx, |p, cx| p.set_lease(Lease::Held(Card::default()), cx));
    let none = Asked::default();
    let asked = Asked {
        prepares: true,
        ..opening(PHONE.0)
    };
    hear(&pane, &all(Vec::new()), &asked, cx);
    let first = places(&pane, cx);
    let cancel = cx.debug_bounds("device-cancel");
    let mut line = says(&pane, cx).unwrap();
    assert_eq!(line.says, "Preparing iPhone 18");
    let queued = |wait| at(PHONE.0, DevicePhase::Queued { position: 1, wait }, None);
    let mut prepares = queued(DeviceWait::Slot {});
    let since_ms = crate::sidebar::now_ms();
    prepares.bases[0].state = DeviceBaseState::Preparing { since_ms };
    hear(&pane, &prepares, &none, cx);
    assert_eq!(says(&pane, cx), Some(line.clone()));
    hear(&pane, &queued(DeviceWait::Memory {}), &none, cx);
    line.says = "Waiting for free memory".into();
    assert_eq!(says(&pane, cx), Some(line));
    assert_eq!(places(&pane, cx), first);
    assert_eq!(cx.debug_bounds("device-cancel"), cancel);
    assert!(cx.debug_bounds("device-card").is_none());
}

#[gpui::test]
fn a_start_that_takes_long_has_one_time_and_says_why_in_place(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = mount(&shim.paths, cx);
    pane.update(cx, |p, cx| p.set_lease(Lease::Held(Card::default()), cx));
    let ago = |step, secs: i64| {
        let phase = DevicePhase::Starting {
            step,
            since_ms: crate::sidebar::now_ms() - secs * 1000 - 200,
            detail: None,
        };
        at(PHONE.0, phase, None)
    };
    let none = Asked::default();
    hear(&pane, &ago(DeviceStep::Boot {}, 12), &none, cx);
    let line = says(&pane, cx).unwrap();
    assert_eq!(line.says, "Starting iPhone 18");
    assert_eq!(line.time.unwrap(), "12s");
    let way = cx.debug_bounds("device-way").unwrap();
    let first = places(&pane, cx);
    // A step's own time is no other one.
    hear(&pane, &ago(DeviceStep::Check {}, 0), &none, cx);
    assert_eq!(says(&pane, cx).unwrap().time.unwrap(), "12s");
    hear(&pane, &ago(DeviceStep::Boot {}, 40), &none, cx);
    assert_eq!(says(&pane, cx).unwrap().says, "iOS is still starting");
    assert_eq!(cx.debug_bounds("device-way").unwrap().origin, way.origin);
    assert_eq!(places(&pane, cx), first);
}

#[gpui::test]
fn the_first_picture_is_there_at_once_with_reduced_motion(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = mount(&shim.paths, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    wait("connection", cx, |cx| {
        pane.read_with(cx, |p, _| p.connection == Connection::Up)
    });
    pane.update(cx, |p, cx| {
        p.frames.fake(1230, 2670);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(pane.read_with(cx, |p, cx| p.faded_in(cx)), 1.);
    assert!(cx.debug_bounds("device-underway").is_none());
    cx.update(|_, cx| cx.set_reduce_motion(false));
}

#[gpui::test]
fn a_narrow_pane_keeps_the_way_back(cx: &mut TestAppContext) {
    let shim = Shim::locked(PHONE.0, PHONE.1);
    let (pane, cx) = mount(&shim.paths, cx);
    cx.simulate_resize(size(px(240.), px(500.)));
    pane.update(cx, |p, cx| p.set_lease(Lease::Held(Card::default()), cx));
    hear(
        &pane,
        &all(Vec::new()),
        &opening("iPhone 18 Pro Max with a long name"),
        cx,
    );
    let strip = cx.debug_bounds("device-strip").unwrap();
    let cancel = cx.debug_bounds("device-cancel").unwrap();
    assert!(cancel.right() <= strip.right() && cancel.left() > strip.left());
}
