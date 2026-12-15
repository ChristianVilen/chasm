use chasm_core::channel::{Channel, ChannelPaths};
use chasm_shim::frames::{ClientFrames, Snapshot};
use chasm_shim::vt::Core;
use chasm_shim_protocol::Features;
use gpui::{TestAppContext, VisualTestContext};

use super::*;

/// A pane attaching to a terminal nobody serves: it stays connecting.
fn connecting(cx: &mut TestAppContext) -> (Entity<TerminalPane>, &mut VisualTestContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test-start").unwrap(), tmp.path(), u32::MAX);
    let id = format!("{:026}", 1).parse().unwrap();
    let (pane, cx) =
        cx.add_window_view(|window, cx| TerminalPane::open(paths, id, RunSeq(1), window, cx));
    cx.run_until_parked();
    (pane, cx)
}

fn label(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext) -> bool {
    pane.read_with(cx, |pane, cx| pane.connecting_label(cx))
}

/// "Connecting…" waits out the grace period, then shows if the terminal
/// is still starting.
#[gpui::test]
fn connecting_shows_only_after_the_grace_period(cx: &mut TestAppContext) {
    let (pane, cx) = connecting(cx);
    assert!(!label(&pane, cx));
    cx.executor()
        .advance_clock(START_GRACE - Duration::from_millis(1));
    cx.run_until_parked();
    assert!(!label(&pane, cx));
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(label(&pane, cx));
}

/// A screen arriving within the grace period means no label, then or
/// later.
#[gpui::test]
fn a_screen_within_the_grace_period_never_shows_connecting(cx: &mut TestAppContext) {
    let (pane, cx) = connecting(cx);
    let mut core = Core::new(10, 2);
    core.feed(b"hi", &mut Vec::new());
    let frame = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 1)
        .unwrap();
    let view = pane.read_with(cx, |pane, _| pane.view.clone());
    view.update(cx, |view, cx| {
        view.apply_frame(&frame, cx).unwrap();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(pane.read_with(cx, |pane, _| pane.start_grace.is_none()));
    cx.executor().advance_clock(START_GRACE * 2);
    cx.run_until_parked();
    assert!(!label(&pane, cx));
}

#[gpui::test]
fn terminal_settings_global_notifies_and_syncs_pane(cx: &mut TestAppContext) {
    let (pane, cx) = connecting(cx);
    let notified = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let count = notified.clone();
    cx.update(|_, cx| {
        cx.observe(&pane, move |_, _| {
            count.set(count.get() + 1);
        })
        .detach();
    });
    pane.update(cx, |pane, _| pane.blink_off = true);
    assert!(TerminalSettings::default().copy_on_select);
    assert!(!pane.read_with(cx, |pane, cx| pane.blinks(cx)));

    cx.update(|_, cx| {
        cx.set_global(TerminalSettings {
            cursor_blink: true,
            option_as_meta: true,
            padding_color: chasm_config::PaddingColor::Background,
            copy_on_select: false,
        });
    });
    cx.run_until_parked();
    assert!(notified.get() >= 1);
    assert!(pane.read_with(cx, |pane, cx| pane.blinks(cx)));
    assert!(pane.read_with(cx, |pane, _| pane.keyboard.option_as_meta));

    let before = notified.get();
    cx.update(|_, cx| {
        cx.set_global(TerminalSettings {
            cursor_blink: false,
            option_as_meta: false,
            ..TerminalSettings::default()
        });
    });
    cx.run_until_parked();
    assert!(notified.get() > before);
    assert!(!pane.read_with(cx, |pane, cx| pane.blinks(cx)));
    assert!(!pane.read_with(cx, |pane, _| pane.blink_off));
    assert!(!pane.read_with(cx, |pane, _| pane.keyboard.option_as_meta));

    // Removing the global resets back to defaults.
    cx.update(|_, cx| {
        cx.set_global(TerminalSettings {
            option_as_meta: true,
            ..TerminalSettings::default()
        });
    });
    cx.run_until_parked();
    assert!(pane.read_with(cx, |pane, _| pane.keyboard.option_as_meta));
    cx.update(|_, cx| {
        cx.remove_global::<TerminalSettings>();
    });
    cx.run_until_parked();
    assert!(!pane.read_with(cx, |pane, _| pane.keyboard.option_as_meta));
}

#[gpui::test]
fn terminal_pane_reads_existing_terminal_settings_on_open(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.set_global(TerminalSettings {
            cursor_blink: true,
            option_as_meta: true,
            ..TerminalSettings::default()
        });
    });
    let (pane, cx) = connecting(cx);
    assert!(pane.read_with(cx, |pane, cx| pane.blinks(cx)));
    assert!(pane.read_with(cx, |pane, _| pane.keyboard.option_as_meta));
}
