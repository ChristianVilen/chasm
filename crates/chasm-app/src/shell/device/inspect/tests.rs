//! Inspecting, against a shim over a scripted device.

use chasm_client::{ConnState, Event};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_device_protocol::{Button, InputEvent, Point as DevicePoint};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ActResult, Action, DevicePart, DeviceSource, SendMode, SourceCertainty};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

use super::super::tests::{Shim, go_live, mount, wait};
use super::*;
use crate::actions::Actions;
use crate::chat::attachments;
use crate::sync::SyncHub;

fn part(name: &str, parent: Option<u32>, frame: [f32; 4], line: u32) -> DevicePart {
    DevicePart {
        name: name.into(),
        parent,
        frame,
        draws: true,
        source: Some(DeviceSource {
            at: DevicePlace {
                file: "App/Rows.swift".into(),
                line: Some(line),
                ..DevicePlace::default()
            },
            certainty: SourceCertainty::Line,
            view: None,
            declared: None,
            callers: Vec::new(),
            uses: Vec::new(),
            edited: false,
        }),
        ..DevicePart::default()
    }
}

fn screen() -> Box<DeviceInspection> {
    Box::new(DeviceInspection {
        app: Some("dev.app".into()),
        size: [400, 800],
        parts: vec![
            part("List", None, [0., 0., 400., 800.], 4),
            part("Row", Some(0), [0., 100., 400., 60.], 9),
            part("Label", Some(1), [20., 110., 100., 20.], 12),
        ],
        ..DeviceInspection::default()
    })
}

/// Holds the screen, and answers for the app.
fn inspect(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) {
    pane.update_in(cx, |p, window, cx| p.toggle_inspecting(window, cx));
    pane.update(cx, |p, cx| {
        p.told_screen(p.inspector.asked, Ok(screen()), cx);
        assert!(p.inspector.on.as_ref().unwrap().screen().is_some());
    });
    cx.run_until_parked();
}

fn click(pane: &Entity<DevicePane>, x: f32, y: f32, cx: &mut VisualTestContext) {
    let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
    let at = placed.to_window(DevicePoint::new(x, y));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}

fn chosen(pane: &Entity<DevicePane>, cx: &mut VisualTestContext) -> Option<usize> {
    pane.read_with(cx, |p, _| {
        let on = p.inspector.on.as_ref()?;
        on.chosen.as_ref().map(|c| c.part)
    })
}

#[gpui::test]
fn pointing_never_reaches_the_device(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    inspect(&pane, cx);

    click(&pane, 30., 120., cx);
    assert_eq!(chosen(&pane, cx), Some(2));
    pane.read_with(cx, |p, _| {
        assert_eq!(p.inspector.on.as_ref().unwrap().hovered, Some(2))
    });
    // The note's field has the keys.
    cx.simulate_keystrokes("f i x");
    pane.read_with(cx, |p, cx| {
        assert_eq!(p.inspector.note.editor.read(cx).text(), "fix");
    });
    // What it is in is a click away, and the text stays.
    let around = cx.debug_bounds("device-around-0").unwrap().center();
    cx.simulate_click(around, Modifiers::none());
    assert_eq!(chosen(&pane, cx), Some(1));

    cx.simulate_keystrokes("escape");
    assert_eq!(chosen(&pane, cx), None);
    cx.simulate_keystrokes("a cmd-z");
    pane.update(cx, |p, cx| p.press_button(Button::Home, cx));
    pane.read_with(cx, |p, _| assert!(p.inspecting()));
    cx.simulate_keystrokes("escape");
    pane.read_with(cx, |p, cx| {
        assert!(!p.inspecting());
        assert_eq!(p.inspector.note.editor.read(cx).text(), "");
    });

    // The first to reach the device is what the user does to it afterwards.
    click(&pane, 200., 700., cx);
    wait("a touch", cx, |_| !shim.input().is_empty());
    let (_, first) = shim.input().remove(0);
    assert!(matches!(first, InputEvent::Touch { .. }), "{first:?}");
}

#[gpui::test]
fn a_screen_that_moved_is_read_again(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    inspect(&pane, cx);
    pane.update(cx, |p, cx| {
        // Scrolls on for as long as it is read, or only blinks somewhere.
        for (scrolls, reads) in [(true, TRIES), (false, 2)] {
            p.read_screen(1, None, cx);
            for read in 1..=reads {
                assert!(p.inspector.on.as_ref().unwrap().is_reading(), "{read}");
                let mut screen = screen();
                if scrolls {
                    screen.parts[1].frame[1] += f32::from(read);
                }
                p.frames.fake(800, 1600);
                p.told_screen(p.inspector.asked, Ok(screen), cx);
            }
            let on = p.inspector.on.as_ref().unwrap();
            assert_eq!((on.moving, on.is_reading()), (scrolls, false));
        }
        // An answer to what was asked before is nobody's.
        p.read_screen(1, None, cx);
        p.told_screen(p.inspector.asked - 1, Ok(screen()), cx);
        assert!(p.inspector.on.as_ref().unwrap().is_reading());
    });
}

#[gpui::test]
fn an_app_chasm_did_not_launch_is_launched_and_read_again(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    inspect(&pane, cx);
    let outside = |app: &str, cx: &mut VisualTestContext| {
        pane.update(cx, |p, cx| {
            p.read_screen(1, None, cx);
            let screen = DeviceInspection {
                app: Some(app.into()),
                outside: true,
                ..*screen()
            };
            p.told_screen(p.inspector.asked, Ok(Box::new(screen)), cx);
        });
        cx.run_until_parked();
        cx.debug_bounds("device-launch-again")
    };
    // Chasm launched the one before, and the system's have no code here.
    assert!(cx.debug_bounds("device-launch-again").is_none());
    assert!(outside("com.apple.Preferences", cx).is_none());

    let told = |answer: Result<(), String>, cx: &mut VisualTestContext| {
        let again = outside("dev.app", cx).unwrap().center();
        // One look, as chasmd isn't there to answer for real.
        pane.update(cx, |p, cx| {
            assert!(p.inspector.on.as_ref().unwrap().launchable().is_some());
            p.launch_again(cx);
            let on = p.inspector.on.as_ref().unwrap();
            assert!(matches!(on.screen, Screen::Launching) && on.is_reading());
            p.told_launch(p.inspector.asked - 1, Ok(()), cx);
            let on = p.inspector.on.as_ref().unwrap();
            assert!(matches!(on.screen, Screen::Launching));
            p.told_launch(p.inspector.asked, answer, cx);
        });
        again
    };
    told(Ok(()), cx);
    pane.read_with(cx, |p, _| {
        let on = p.inspector.on.as_ref().unwrap();
        assert!(matches!(on.screen, Screen::Reading { .. }));
    });
    let again = told(Err("the app isn't installed".into()), cx);
    pane.read_with(cx, |p, _| {
        let on = p.inspector.on.as_ref().unwrap();
        assert!(matches!(&on.screen, Screen::Failed(why) if why == "The app isn't installed"));
    });

    // The button does that. Without chasmd it fails.
    outside("dev.app", cx);
    cx.simulate_click(again, Modifiers::none());
    wait("an answer", cx, |cx| {
        pane.read_with(cx, |p, _| {
            let on = p.inspector.on.as_ref().unwrap();
            matches!(on.screen, Screen::Failed(_))
        })
    });
}

/// Has chasmd connected, for a note to be sent.
fn connected(home: &std::path::Path, cx: &mut TestAppContext) -> Entity<SyncHub> {
    cx.update(|cx| {
        let hub = SyncHub::init_offline(cx);
        Actions::init(cx);
        let channel = Channel::parse("dev-inspect").unwrap();
        attachments::init(ChannelPaths::new(channel, home, 501), cx);
        hub.update(cx, |h, cx| {
            h.apply_events(vec![Event::DaemonReady, Event::State(ConnState::Ready)], cx)
        });
        hub
    })
}

#[gpui::test]
fn a_note_goes_to_the_chat_with_the_code(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let chat: SessionId = format!("{:026}", 1).parse().unwrap();
    let shim = Shim::start();
    let hub = connected(home.path(), cx);
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    pane.update(cx, |p, _| p.chat = Some((chat, "Fix it".into())));
    inspect(&pane, cx);
    click(&pane, 30., 120., cx);
    // Nothing to say is nothing to send.
    cx.simulate_keystrokes("secondary-enter");
    pane.read_with(cx, |p, _| assert!(p.inspector.note.error.is_some()));
    cx.simulate_keystrokes("b i g g e r secondary-enter");
    let sent = |cx: &mut VisualTestContext| -> Option<ActionId> {
        cx.read(|cx| {
            let prompts = &Actions::global(cx).read(cx).prompts;
            prompts.all(chat).map(|p| p.id).next()
        })
    };
    wait("a prompt", cx, |cx| sent(cx).is_some());
    let id = sent(cx).unwrap();
    hub.read_with(cx, |hub, _| {
        let acted = hub.acted();
        let (_, action) = acted.iter().find(|(at, _)| *at == id).unwrap();
        let Action::Send {
            text,
            attachments,
            mode,
            ..
        } = action
        else {
            panic!("{action:?}")
        };
        assert_eq!((text.as_str(), *mode), ("bigger", SendMode::Queue));
        let layout = attachments[0].layout().unwrap();
        assert!(chasm_model::browser_note::is_layout(layout));
        assert!(layout.contains(r#""element":"Label""#), "{layout}");
        assert!(layout.contains("App/Rows.swift:12"), "{layout}");
    });
    hub.update(cx, |hub, cx| {
        let result = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        let ack = Event::Ack {
            action_id: id,
            result,
        };
        hub.apply_events(vec![ack], cx)
    });
    cx.run_until_parked();
    pane.read_with(cx, |p, _| assert!(!p.inspecting()));
}

#[gpui::test]
fn a_narrow_pane_keeps_the_line_apart_from_how_exact_it_is(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    cx.simulate_resize(gpui::size(gpui::px(280.), gpui::px(720.)));
    inspect(&pane, cx);
    for certainty in [
        SourceCertainty::Line,
        SourceCertainty::Near,
        SourceCertainty::File,
    ] {
        pane.update(cx, |p, cx| {
            let mut screen = screen();
            let source = screen.parts[2].source.as_mut().unwrap();
            source.at.file = "App/AVeryLongNameForAViewController.swift".into();
            (source.edited, source.certainty) = (true, certainty);
            p.read_screen(1, None, cx);
            p.told_screen(p.inspector.asked, Ok(screen), cx);
        });
        cx.run_until_parked();
        let placed = pane.read_with(cx, |p, _| p.placed.get().unwrap());
        let at = placed.to_window(DevicePoint::new(30., 120.));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        let strip = cx.debug_bounds("device-inspect-strip").unwrap();
        let line = cx.debug_bounds("device-line").unwrap();
        let exact = cx.debug_bounds("device-exactness").unwrap();
        let edited = cx.debug_bounds("device-edited").unwrap();
        let told = format!("{certainty:?}: {strip:?} {line:?} {exact:?} {edited:?}");
        assert!(line.left() >= strip.left(), "{told}");
        assert!(line.right() <= exact.left(), "{told}");
        assert!(exact.right() <= edited.left(), "{told}");
        assert!(
            edited.right() < strip.right() - gpui::px(50.),
            "{certainty:?}"
        );
    }
}

/// Holds a pane until it is told to close it, as the window does.
struct Holder(Option<Entity<DevicePane>>);

impl gpui::Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        gpui::div().size_full().children(self.0.clone())
    }
}

#[gpui::test]
fn the_picture_of_a_part_goes_with_the_pane(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let holder = cx.update(|window, cx| {
        let pane = pane.clone();
        window.replace_root(cx, |_, _| Holder(Some(pane)))
    });
    inspect(&pane, cx);
    click(&pane, 30., 120., cx);
    let mut image = None;
    wait("the crop", cx, |cx| {
        image = pane.read_with(cx, |p, _| drawn_crop(p));
        image.is_some()
    });
    cx.run_until_parked();
    let image = image.unwrap();
    assert!(cx.update(|window, _| window.has_image_atlas_entry(&image)));
    drop(pane);
    holder.update(cx, |holder, cx| {
        holder.0 = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&image)));
}

#[gpui::test]
fn a_note_is_sent_after_its_pane_is_closed(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let shim = Shim::start();
    connected(home.path(), cx);
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    let holder = cx.update(|window, cx| {
        let pane = pane.clone();
        window.replace_root(cx, |_, _| Holder(Some(pane)))
    });
    inspect(&pane, cx);
    let chat: SessionId = format!("{:026}", 1).parse().unwrap();
    pane.update_in(cx, |p, window, cx| {
        p.chat = Some((chat, "Rows".into()));
        p.choose_part(2, window, cx);
        p.inspector
            .note
            .editor
            .update(cx, |e, cx| e.set_text("taller", cx));
        p.send_note(window, cx);
        // Another chat is opened while its picture is made.
        let other = format!("{:026}", 2).parse().unwrap();
        p.chat = Some((other, "Other".into()));
    });
    let gone = pane.downgrade();
    drop(pane);
    holder.update(cx, |holder, cx| {
        holder.0 = None;
        cx.notify();
    });
    wait("the pane to go", cx, |_| gone.upgrade().is_none());
    wait("the note", cx, |cx| {
        cx.read(|cx| {
            let prompts = &Actions::global(cx).read(cx).prompts;
            prompts.all(chat).count() == 1
        })
    });
}

fn drawn_crop(pane: &DevicePane) -> Option<Arc<RenderImage>> {
    let chosen = pane.inspector.on.as_ref()?.chosen.as_ref()?;
    chosen.crop.clone()
}

#[gpui::test]
fn the_picture_of_a_part_is_made_beside_the_window(cx: &mut TestAppContext) {
    let shim = Shim::start();
    let (pane, cx) = mount(&shim.paths, cx);
    go_live(&pane, cx);
    inspect(&pane, cx);
    pane.update_in(cx, |p, window, cx| {
        // The first is called off by the second, which is another size.
        p.choose_part(0, window, cx);
        p.choose_part(2, window, cx);
        assert_eq!(chosen_part(p), Some(2));
        assert!(drawn_crop(p).is_none());
    });
    cx.run_until_parked();
    let (size, area) = pane.read_with(cx, |p, _| {
        let chosen = p.inspector.on.as_ref().unwrap().chosen.as_ref().unwrap();
        (drawn_crop(p).unwrap().size(0), chosen.area)
    });
    let drawn = [size.width.0, size.height.0].map(|v| v as u32);
    assert_eq!(drawn, [area[2], area[3]]);
}

fn chosen_part(pane: &DevicePane) -> Option<usize> {
    Some(pane.inspector.on.as_ref()?.chosen.as_ref()?.part)
}
