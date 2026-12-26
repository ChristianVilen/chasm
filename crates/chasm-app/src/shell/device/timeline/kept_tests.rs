//! What the screen shows from one picture to the next.

use std::sync::Arc;
use std::time::Duration;

use chasm_device_protocol::journal::{Entry, GapCause, MediaEntry};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::super::kept::Picture;
use super::super::tests::{Shim, go_live, mount};
use super::super::*;
use super::Past;
use super::reader::Found;
use super::story::tests::{ended, header, started, told};
use super::story::{Place, SECOND, Story};

/// Three videos of ten seconds, with a password between the last two.
fn story() -> Story {
    let secret = Entry::Media(MediaEntry::VideoGap {
        cause: GapCause::Secret,
        since: 20 * SECOND,
    });
    let mut scribe = told(
        vec![
            (0., header()),
            (0., started("a", 0.)),
            (10., ended("a")),
            (10., started("b", 10.)),
            (20., ended("b")),
            (20., secret),
            (24., started("c", 24.)),
            (34., ended("c")),
        ],
        34.,
    );
    std::mem::take(&mut scribe.story)
}

fn live(cx: &mut TestAppContext) -> (Shim, Entity<DevicePane>, &mut VisualTestContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    pane.update(cx, |p, cx| {
        p.timeline.stop_reading();
        p.found(Found::Story(Arc::new(story())), cx);
    });
    cx.run_until_parked();
    (shim, pane, cx)
}

fn look(pane: &Entity<DevicePane>, second: u64, cx: &mut VisualTestContext) {
    pane.update(cx, |p, cx| p.look_at(second * SECOND, cx));
    cx.run_until_parked();
}

/// The decoder has the picture that is looked at, of a device on its side.
fn decode(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    decode_at(pane, 0, cx);
}

/// The decoder has the picture so many `before` the one that is looked at.
fn decode_at(pane: &Entity<DevicePane>, before: usize, cx: &mut VisualTestContext) {
    pane.update(cx, |p, cx| {
        let story = p.timeline.story.clone();
        let Place::Picture { film, number } = story.place(p.timeline.at.unwrap()) else {
            panic!("no picture there");
        };
        p.timeline.playback.decoded(Past {
            index: story.films[film].index.clone(),
            number: number - before,
            width: 1600,
            height: 800,
            exact: before == 0,
        });
        cx.notify();
    });
    cx.run_until_parked();
}

/// What is on the screen, and whether that is drawn on its side.
fn screen(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> (&'static str, bool) {
    pane.read_with(cx, |p, _| {
        let shape = p.placed.get().unwrap().shape;
        let picture = match p.kept.as_ref().map(|kept| &kept.picture) {
            Some(Picture::Live(_)) => "live",
            Some(Picture::Past(_)) => "past",
            Some(Picture::Black) => "black",
            None if !p.looking_back() => "live",
            None if p.timeline.shown().is_some() => "past",
            None => "black",
        };
        (picture, shape.width > shape.height)
    })
}

#[gpui::test]
fn the_device_stays_on_the_screen_until_the_past_is_decoded(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    look(&pane, 30, cx);
    assert_eq!(screen(&pane, cx), ("live", false));
    decode(&pane, cx);
    assert_eq!(screen(&pane, cx), ("past", true));
}

#[gpui::test]
fn a_picture_that_stands_in_shows_only_under_a_hand(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    look(&pane, 30, cx);
    // The key frame, seconds older, comes before the picture itself.
    decode_at(&pane, 5, cx);
    assert_eq!(screen(&pane, cx).0, "live");
    decode(&pane, cx);
    assert_eq!(screen(&pane, cx).0, "past");
    let number = |cx: &mut VisualTestContext| {
        pane.read_with(cx, |p, _| p.timeline.playback.shown().unwrap().1)
    };
    let exact = number(cx);
    look(&pane, 31, cx);
    decode_at(&pane, 5, cx);
    assert_eq!(number(cx), exact);

    let track = pane.read_with(cx, |p, _| p.timeline.track.get().unwrap());
    let at = |part: f32| gpui::point(track.left() + track.size.width * part, track.center().y);
    cx.simulate_mouse_down(at(0.9), gpui::MouseButton::Left, Default::default());
    cx.run_until_parked();
    decode_at(&pane, 5, cx);
    assert_eq!(number(cx), exact, "a click is no hand that moves");
    cx.simulate_mouse_move(at(0.95), gpui::MouseButton::Left, Default::default());
    cx.run_until_parked();
    decode_at(&pane, 5, cx);
    assert_ne!(number(cx), exact);
}

#[gpui::test]
fn nothing_stays_over_what_was_kept_out(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    // The password lies between now and then.
    look(&pane, 15, cx);
    assert_eq!(screen(&pane, cx).0, "black");
    decode(&pane, cx);
    look(&pane, 30, cx);
    assert_eq!(screen(&pane, cx).0, "black");
    // And while it was typed there is no picture at all.
    decode(&pane, cx);
    look(&pane, 22, cx);
    assert_eq!(screen(&pane, cx).0, "black");
}

#[gpui::test]
fn a_picture_stays_until_that_of_the_next_video_is_decoded(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    look(&pane, 5, cx);
    decode(&pane, cx);
    look(&pane, 15, cx);
    assert_eq!(screen(&pane, cx), ("past", true));
    // It isn't the one that is looked at.
    pane.read_with(cx, |p, _| {
        let (path, _) = p.timeline.playback.shown().unwrap();
        assert_eq!(path, p.timeline.story.films[0].index.path());
    });
    // Nor does it go while nobody sees the pane.
    pane.update(cx, |p, cx| {
        p.set_shown(false, cx);
        p.set_shown(true, cx);
    });
    cx.run_until_parked();
    assert_eq!(screen(&pane, cx), ("past", true));
}

#[gpui::test]
fn the_past_stays_until_there_is_a_picture_of_now(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    for changed in [true, false] {
        look(&pane, 30, cx);
        decode(&pane, cx);
        pane.update(cx, |p, cx| p.go_live(cx));
        cx.run_until_parked();
        // The device's last picture is of before.
        assert_eq!(screen(&pane, cx), ("past", true));
        if changed {
            pane.update(cx, |p, cx| {
                p.frames.fake(800, 1600);
                cx.notify();
            });
            cx.run_until_parked();
        } else {
            // It is still the one of now if none comes.
            cx.executor().advance_clock(Duration::from_millis(150));
            cx.run_until_parked();
        }
        assert_eq!(screen(&pane, cx), ("live", false), "{changed}");
    }
}

#[gpui::test]
fn what_is_inspected_is_the_screen_of_now(cx: &mut TestAppContext) {
    let (_shim, pane, cx) = live(cx);
    look(&pane, 30, cx);
    decode(&pane, cx);
    cx.update(|window, cx| pane.update(cx, |p, cx| p.toggle_inspecting(window, cx)));
    cx.run_until_parked();
    pane.read_with(cx, |p, _| assert!(!p.inspecting()));
    pane.update(cx, |p, cx| {
        p.frames.fake(810, 1620);
        cx.notify();
    });
    cx.run_until_parked();
    pane.read_with(cx, |p, _| {
        assert!(p.inspecting());
        assert_eq!(p.inspector.size(), Some((810, 1620)));
    });
}
