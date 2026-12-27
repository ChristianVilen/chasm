//! What the user sees between the click that opens a device and the first
//! touch on it, and on the way out: one state, in which nothing moves.

use std::thread;

use chasm_device_protocol::{Features, write_gated};
use chasm_protocol::{
    DeviceLink, DevicePhase, DeviceProblem, DeviceRun, DeviceStep, DevicesSnapshot,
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
