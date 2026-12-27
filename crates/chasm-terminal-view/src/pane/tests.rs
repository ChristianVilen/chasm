use chasm_core::ipc::IpcStream;
use std::sync::mpsc;

use chasm_client::terminal::Target;
use chasm_config::{ThemeId, ThemeSetting};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_shim::frames::{ClientFrames, Snapshot};
use chasm_shim::vt::Core;
use chasm_shim_protocol::{Event, Features, PROTOCOL, Request, ShimKind, read_msg, write_msg};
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

/// A viewer of a shim from before numbered input, and the shim's end.
pub(super) fn attach(target: Target) -> (Viewer, IpcStream) {
    let features = Features(Features::ALL.0 & !Features::NUMBERED_INPUT.0);
    serve(features, |connector, wake| {
        Viewer::attach(target, connector, wake)
    })
}

/// What `view` attaches with a connector for one connection, and the shim's
/// end of that.
fn serve(
    features: Features,
    view: impl FnOnce(OneConnection, Box<dyn Fn() + Send + Sync>) -> Viewer,
) -> (Viewer, IpcStream) {
    let (mut socket, peer) = IpcStream::pair().unwrap();
    let timeout = Duration::from_secs(3);
    socket.set_read_timeout(Some(timeout)).unwrap();
    let (wake, ready) = mpsc::channel();
    let wake = move || {
        let _ = wake.send(());
    };
    let viewer = view(OneConnection(Some(peer)), Box::new(wake));
    let Some(Request::Hello {
        session_id, run_id, ..
    }) = read_msg(&mut socket).unwrap()
    else {
        panic!("expected Hello");
    };
    write_msg(
        &mut socket,
        &Event::HelloAck {
            protocol: PROTOCOL,
            kind: ShimKind::Pty,
            build_id: "test".into(),
            child_pid: 1,
            pgid: 1,
            out_start: 0,
            out_end: 0,
            session_id,
            run_id,
            features,
        },
    )
    .unwrap();
    ready.recv_timeout(timeout).unwrap();
    (viewer, socket)
}

struct OneConnection(Option<IpcStream>);

impl chasm_client::terminal::ShimConnector for OneConnection {
    fn connect(&mut self, _: &Target) -> std::io::Result<IpcStream> {
        self.0.take().ok_or(std::io::ErrorKind::NotConnected.into())
    }
}

fn next_theme_or_paste(socket: &mut IpcStream) -> InputEvent {
    loop {
        match read_msg(socket).unwrap().unwrap() {
            Request::Input(event @ (InputEvent::Theme { .. } | InputEvent::Paste(_))) => {
                return event;
            }
            Request::Input(InputEvent::Focus(_))
            | Request::Frames { .. }
            | Request::Resize { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn theme_event(theme: &TerminalTheme) -> InputEvent {
    InputEvent::Theme {
        fg: theme.foreground,
        bg: theme.background,
        cursor: theme.cursor,
        ansi: Some(theme.ansi),
    }
}

fn feed_screen_with_find_hit(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext) {
    let mut core = Core::new(16, 2);
    core.feed(b"hello world", &mut Vec::new());
    let frame = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 1)
        .unwrap();
    let history_gen = frame.history_gen.expect("full frame carries history_gen");
    let view = pane.read_with(cx, |pane, _| pane.view.clone());
    view.update(cx, |view, cx| {
        view.apply_frame(&frame, cx).unwrap();
        view.set_hits(
            Some(crate::view::Hits {
                history_gen,
                matches: vec![
                    chasm_client::terminal::FindMatch {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 5,
                    },
                    chasm_client::terminal::FindMatch {
                        start_line: 0,
                        start_col: 6,
                        end_line: 0,
                        end_col: 11,
                    },
                ],
                active: Some(0),
            }),
            cx,
        );
        assert_eq!(
            view.found_cells(2),
            vec![(0, 0..5, true), (0, 6..11, false)]
        );
    });
}

#[gpui::test]
fn terminal_pane_syncs_theme_live_without_resending_on_zoom_or_font(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test-theme").unwrap(), tmp.path(), u32::MAX);
    let id = format!("{:026}", 1).parse().unwrap();
    let run = RunSeq(1);
    let (viewer, mut socket) = attach(Target::new(&paths, id, run));
    let mut viewer = Some(viewer);

    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::with_viewer(
            TerminalEndpoint::local(paths.clone()),
            id,
            run,
            Some(viewer.take().unwrap()),
            gpui::Task::ready(()),
            window,
            cx,
        )
    });
    pane.update(cx, TerminalPane::pump);
    feed_screen_with_find_hit(&pane, cx);
    cx.run_until_parked();

    let default_theme = TerminalTheme::from_scheme(&chasm_ui::scheme::DEFAULT);
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        default_theme
    );
    assert_eq!(
        next_theme_or_paste(&mut socket),
        theme_event(&default_theme)
    );

    // Explicit no-op set_theme with the identical theme must not re-send InputEvent::Theme.
    pane.update(cx, |pane, cx| pane.set_theme(default_theme.clone(), cx));
    pane.update(cx, |pane, cx| {
        pane.paste_text("after-same-theme".into(), cx)
    });
    assert_eq!(
        next_theme_or_paste(&mut socket),
        InputEvent::Paste("after-same-theme".into())
    );

    // Zoom, terminal offset, and terminal font changes must NOT re-send InputEvent::Theme.
    cx.update(|_, cx| {
        chasm_ui::theme::set_zoom(1.25, cx);
        chasm_ui::theme::set_terminal_offset(2., cx);
        chasm_ui::theme::set_terminal_font(
            chasm_config::TerminalFont {
                size: 15.,
                ..chasm_config::TerminalFont::default()
            },
            cx,
        );
    });
    cx.run_until_parked();
    pane.update(cx, |pane, cx| pane.paste_text("after-zoom".into(), cx));
    assert_eq!(
        next_theme_or_paste(&mut socket),
        InputEvent::Paste("after-zoom".into())
    );
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        default_theme
    );

    // Switching the active theme updates TerminalView and pushes InputEvent::Theme.
    cx.update(|_, cx| {
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();

    let latte_theme = TerminalTheme::from_scheme(&chasm_ui::scheme::LATTE);
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        latte_theme
    );
    assert_eq!(next_theme_or_paste(&mut socket), theme_event(&latte_theme));

    // Repeating the same theme config is a no-op (no extra InputEvent::Theme).
    cx.update(|_, cx| {
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();
    pane.update(cx, |pane, cx| pane.paste_text("after-noop".into(), cx));
    assert_eq!(
        next_theme_or_paste(&mut socket),
        InputEvent::Paste("after-noop".into())
    );

    // Switching to another dark flavour updates again.
    cx.update(|_, cx| {
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinMocha),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();
    let mocha_theme = TerminalTheme::from_scheme(&chasm_ui::scheme::MOCHA);
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        mocha_theme
    );
    assert_eq!(next_theme_or_paste(&mut socket), theme_event(&mocha_theme));
}

#[gpui::test]
fn terminal_pane_opens_with_preconfigured_theme_and_without_theme_global(cx: &mut TestAppContext) {
    // Without Theme global initialized, TerminalPane opens and paints cleanly using DEFAULT.
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(
        Channel::parse("test-no-theme").unwrap(),
        tmp.path(),
        u32::MAX,
    );
    let id = format!("{:026}", 2).parse().unwrap();
    let (pane, cx) = cx
        .add_window_view(|window, cx| TerminalPane::open(paths.clone(), id, RunSeq(1), window, cx));
    feed_screen_with_find_hit(&pane, cx);
    cx.run_until_parked();
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        TerminalTheme::from_scheme(&chasm_ui::scheme::DEFAULT)
    );

    // Initializing Theme and switching to Latte updates the already-open pane too.
    cx.update(|_, cx| {
        chasm_ui::theme::init(cx);
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        pane.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        TerminalTheme::from_scheme(&chasm_ui::scheme::LATTE)
    );

    // A pane opened while Latte is already active starts with Latte immediately.
    let id2 = format!("{:026}", 3).parse().unwrap();
    let (viewer, mut socket) = attach(Target::new(&paths, id2, RunSeq(1)));
    let mut viewer = Some(viewer);
    let pane2 = cx.update(|window, cx| {
        cx.new(|cx| {
            TerminalPane::with_viewer(
                TerminalEndpoint::local(paths.clone()),
                id2,
                RunSeq(1),
                Some(viewer.take().unwrap()),
                gpui::Task::ready(()),
                window,
                cx,
            )
        })
    });
    pane2.update(cx, TerminalPane::pump);
    cx.run_until_parked();
    let latte = TerminalTheme::from_scheme(&chasm_ui::scheme::LATTE);
    assert_eq!(
        pane2.read_with(cx, |pane, cx| pane.view.read(cx).theme().clone()),
        latte
    );
    assert_eq!(next_theme_or_paste(&mut socket), theme_event(&latte));
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[gpui::test]
fn primary_paste_via_shift_insert_and_middle_click(cx: &mut TestAppContext) {
    use chasm_shim_protocol::{Button, MouseKind};
    use gpui::{ClipboardItem, Modifiers, MouseButton, point, px};

    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(
        Channel::parse("test-primary").unwrap(),
        tmp.path(),
        u32::MAX,
    );
    let id = format!("{:026}", 4).parse().unwrap();
    let run = RunSeq(1);
    let (viewer, mut socket) = attach(Target::new(&paths, id, run));
    let mut viewer = Some(viewer);

    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::with_viewer(
            TerminalEndpoint::local(paths.clone()),
            id,
            run,
            Some(viewer.take().unwrap()),
            gpui::Task::ready(()),
            window,
            cx,
        )
    });
    pane.update(cx, TerminalPane::pump);
    feed_screen_with_find_hit(&pane, cx);
    cx.run_until_parked();

    let next_input = |socket: &mut IpcStream| loop {
        match read_msg(socket).unwrap().unwrap() {
            Request::Input(
                event @ (InputEvent::Paste(_) | InputEvent::Mouse { .. } | InputEvent::Key { .. }),
            ) => return event,
            Request::Input(InputEvent::Focus(_) | InputEvent::Theme { .. })
            | Request::Frames { .. }
            | Request::Resize { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    };

    cx.update(|_, cx| {
        cx.write_to_primary(ClipboardItem::new_string("from-primary".into()));
        cx.write_to_clipboard(ClipboardItem::new_string("from-clipboard".into()));
    });

    // Middle click focuses the unfocused pane and pastes PRIMARY.
    let click_at = point(px(20.), px(20.));
    cx.update(|window, cx| {
        assert!(!pane.read(cx).focus_handle(cx).is_focused(window));
    });
    cx.simulate_mouse_down(click_at, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(click_at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(pane.read(cx).focus_handle(cx).is_focused(window));
    });
    assert_eq!(
        next_input(&mut socket),
        InputEvent::Paste("from-primary".into())
    );

    // Shift+Insert pastes PRIMARY while regular Paste still pastes CLIPBOARD.
    cx.simulate_keystrokes("shift-insert");
    cx.run_until_parked();
    assert_eq!(
        next_input(&mut socket),
        InputEvent::Paste("from-primary".into())
    );

    cx.simulate_keystrokes(crate::PASTE_KEY);
    cx.run_until_parked();
    assert_eq!(
        next_input(&mut socket),
        InputEvent::Paste("from-clipboard".into())
    );

    // With mouse reporting active, plain middle click forwards to PTY while Shift+middle click pastes PRIMARY.
    let mut core = Core::new(16, 2);
    core.feed(b"\x1b[?1000hhello", &mut Vec::new());
    let frame = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 2)
        .unwrap();
    let view = pane.read_with(cx, |pane, _| pane.view.clone());
    view.update(cx, |view, cx| view.apply_frame(&frame, cx).unwrap());
    cx.run_until_parked();

    cx.simulate_mouse_down(click_at, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(click_at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    assert!(matches!(
        next_input(&mut socket),
        InputEvent::Mouse {
            button: Button::Middle,
            kind: MouseKind::Press,
            ..
        }
    ));
    assert!(matches!(
        next_input(&mut socket),
        InputEvent::Mouse {
            button: Button::Middle,
            kind: MouseKind::Release,
            ..
        }
    ));

    cx.simulate_mouse_down(click_at, MouseButton::Middle, Modifiers::shift());
    cx.simulate_mouse_up(click_at, MouseButton::Middle, Modifiers::shift());
    cx.run_until_parked();
    assert_eq!(
        next_input(&mut socket),
        InputEvent::Paste("from-primary".into())
    );

    // Exited pane ignores both middle-click and Shift+Insert primary pastes.
    pane.update(cx, |pane, _| {
        pane.status = Status::Exited {
            status: Some(0),
            signal: None,
        };
    });
    cx.simulate_mouse_down(click_at, MouseButton::Middle, Modifiers::shift());
    cx.simulate_mouse_up(click_at, MouseButton::Middle, Modifiers::shift());
    cx.simulate_keystrokes("shift-insert");
    cx.run_until_parked();
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    assert!(read_msg::<Request>(&mut socket).is_err());
}

#[test]
fn remote_endpoint_rejects_missing_store_id() {
    let cfg = chasm_client::ssh::SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: std::path::PathBuf::from("/bin/true"),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    );
    let err = match TerminalEndpoint::remote(cfg) {
        Ok(_) => panic!("expected missing store_id to fail"),
        Err(err) => err,
    };
    assert!(err.contains("store_id"), "unexpected error: {err}");
}

/// With a shim from before numbered input.
#[gpui::test]
fn remote_terminal_blocks_offline_input_keeps_screen_and_reattaches_same_run(
    cx: &mut TestAppContext,
) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let id: TerminalId = format!("{:026}", 99).parse().unwrap();
    let run = RunSeq(1);
    let cfg = chasm_client::ssh::SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: std::path::PathBuf::from("/bin/false"),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store-remote-1");
    let endpoint = TerminalEndpoint::remote(cfg).unwrap();
    let (viewer, mut socket) = attach(Target::for_channel("stable", id, run));
    let mut viewer = Some(viewer);
    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::with_viewer(
            endpoint,
            id,
            run,
            Some(viewer.take().unwrap()),
            gpui::Task::ready(()),
            window,
            cx,
        )
    });
    cx.run_until_parked();

    // First verified connection: screen arrives and typing works.
    let mut core = Core::new(20, 4);
    core.feed(b"cmd-started\r\n", &mut Vec::new());
    let frame = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 1)
        .unwrap();
    write_msg(&mut socket, &Event::Frame(Box::new(frame))).unwrap();
    pane.update(cx, |pane, cx| {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pane.view.read(cx).screen().is_none() && std::time::Instant::now() < deadline {
            pane.pump(cx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.view.read(cx).screen().is_some());
        assert!(matches!(pane.status(), Status::Ready(_)));
        assert!(pane.takes_input());
    });

    // Configure the read timeout before closing the peer end; macOS returns
    // EINVAL from setsockopt(SO_RCVTIMEO) on a peer-closed Unix socket.
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();

    // Simulate SSH drop / suspension mid-command: last screen stays visible,
    // input is blocked and discarded, and local image/file paste are refused.
    pane.update(cx, |pane, cx| {
        pane.set_suspended(true, cx);
        assert!(!pane.takes_input());
        assert!(!pane.view.read(cx).takes_input);
        pane.type_text("should-not-send\n", cx);
        pane.paste_text("also-discarded".into(), cx);
        pane.paste_image(|| Ok(vec![1, 2, 3]), cx);
        assert!(
            pane.view.read(cx).screen().is_some(),
            "last rendered screen must remain visible while disconnected"
        );
    });
    while let Ok(Some(req)) = read_msg::<Request>(&mut socket) {
        if let Request::Input(ev @ (InputEvent::Key { .. } | InputEvent::Paste(_))) = req {
            panic!("offline typed input must never reach the remote shim: {ev:?}");
        }
    }

    // Command completes remotely while disconnected; reattach restores output
    // and only re-enables typing once Ready on the same run.
    let (viewer2, mut socket2) = attach(Target::for_channel("stable", id, run));
    core.feed(b"cmd-done\r\n", &mut Vec::new());
    let frame2 = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 2)
        .unwrap();
    write_msg(&mut socket2, &Event::Frame(Box::new(frame2))).unwrap();
    pane.update(cx, |pane, cx| {
        pane.viewer = Some(viewer2);
        pane.suspended = false;
        pane.needs_reattach = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            pane.pump(cx);
            if let Some(screen) = pane.view.read(cx).screen()
                && screen.row_text(1).contains("cmd-done")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = pane.view.read(cx).screen().unwrap().row_text(1);
        assert!(text.contains("cmd-done"), "got row: {text:?}");
        assert!(pane.takes_input());
    });
    // Drain non-input requests and verify discarded offline input never arrived.
    socket2
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    while let Ok(Some(req)) = read_msg::<Request>(&mut socket2) {
        if let Request::Input(ev) = req {
            panic!("offline input leaked after reconnect: {ev:?}");
        }
    }
}

#[gpui::test]
fn remote_reconnect_while_host_disconnected_waits_and_reattaches_on_ready(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let id: TerminalId = format!("{:026}", 100).parse().unwrap();
    let run = RunSeq(1);
    let cfg = chasm_client::ssh::SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: std::path::PathBuf::from("/bin/false"),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store-remote-2");
    let endpoint = TerminalEndpoint::remote(cfg.clone()).unwrap();
    let (viewer, mut socket) = attach(Target::for_channel("stable", id, run));
    let mut viewer = Some(viewer);
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let mut p = TerminalPane::with_viewer(
            endpoint,
            id,
            run,
            Some(viewer.take().unwrap()),
            gpui::Task::ready(()),
            window,
            cx,
        );
        p.set_on_reconnect(|_, _| Ok(ReconnectOutcome::WaitingForHost));
        p
    });
    cx.run_until_parked();

    // Reach Ready first.
    let mut core = Core::new(20, 4);
    core.feed(b"hello\r\n", &mut Vec::new());
    let frame = ClientFrames::new(Features::EMPTY)
        .frame(&Snapshot::of(&mut core), || 1)
        .unwrap();
    write_msg(&mut socket, &Event::Frame(Box::new(frame))).unwrap();
    pane.update(cx, |pane, cx| {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pane.view.read(cx).screen().is_none() && std::time::Instant::now() < deadline {
            pane.pump(cx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(pane.status(), Status::Ready(_)));
        assert!(pane.takes_input());
        assert!(!pane.needs_reattach());
    });

    // Host disconnects: stream closes, needs_reattach is set, input is blocked.
    pane.update(cx, |pane, cx| {
        pane.set_suspended(true, cx);
        assert!(pane.needs_reattach());
        assert!(!pane.takes_input());
        assert!(!pane.waiting_for_host);
    });

    // User clicks Reconnect while host is disconnected -> callback returns Ok(None).
    pane.update_in(cx, |pane, window, cx| {
        pane.trigger_reconnect(window, cx);
        assert!(pane.waiting_for_host);
        assert!(pane.needs_reattach());
        assert!(!pane.takes_input());
        assert!(pane.notice.is_none());
    });

    // Simply clearing `suspended` without reattaching must NOT clear `needs_reattach`.
    pane.update(cx, |pane, cx| {
        pane.set_suspended(false, cx);
        assert!(pane.needs_reattach());
        assert!(!pane.takes_input());
    });

    // Once host reaches Ready, `reconnect_with_endpoint` reattaches and clears both flags.
    let fresh_endpoint = TerminalEndpoint::remote(cfg).unwrap();
    pane.update(cx, |pane, cx| {
        pane.reconnect_with_endpoint(fresh_endpoint, cx);
        assert!(!pane.needs_reattach());
        assert!(!pane.waiting_for_host);
        assert!(!pane.suspended);
        assert!(matches!(pane.status(), Status::Connecting));
    });

    // Ended runs clear `needs_reattach` / `waiting_for_host` so exit status shows.
    pane.update(cx, |pane, cx| {
        pane.set_suspended(true, cx);
        pane.set_waiting_for_host(true, cx);
        pane.set_host_ended(true, cx);
        assert!(!pane.needs_reattach());
        assert!(!pane.waiting_for_host);
        assert!(!pane.takes_input());
    });
}

#[gpui::test]
fn open_suspended_skips_viewer_attach_until_reconnected(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let id: TerminalId = format!("{:026}", 101).parse().unwrap();
    let run = RunSeq(1);
    let cfg = chasm_client::ssh::SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: std::path::PathBuf::from("/bin/false"),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store-suspended");
    let endpoint = TerminalEndpoint::remote(cfg.clone()).unwrap();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::open_suspended(endpoint, id, run, true, window, cx)
    });
    pane.read_with(cx, |pane, _| {
        assert!(pane.viewer.is_none());
        assert!(pane.suspended);
        assert!(pane.needs_reattach());
        assert!(pane.waiting_for_host);
        assert!(pane.takes_input());
    });

    let fresh_endpoint = TerminalEndpoint::remote(cfg).unwrap();
    pane.update(cx, |pane, cx| {
        pane.reconnect_with_endpoint(fresh_endpoint, cx);
        assert!(pane.viewer.is_some());
        assert!(!pane.suspended);
        assert!(!pane.needs_reattach());
        assert!(!pane.waiting_for_host);
        assert!(matches!(pane.status(), Status::Connecting));
    });
}

/// One that runs on a server already is typed into before it connects too.
#[gpui::test]
fn input_for_a_servers_terminal_waits_until_it_first_connects(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let config = SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store");
    let endpoint = TerminalEndpoint::remote(config).unwrap();
    let id = format!("{:026}", 6).parse().unwrap();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::open_with_endpoint(endpoint, id, RunSeq(1), window, cx).unwrap()
    });
    cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
    cx.simulate_keystrokes("l s enter");
    assert_eq!(pane.read_with(cx, |pane, _| pane.text_ahead()), "ls\n");
}

/// What is typed and pasted for a new terminal on a server arrives there
/// once, in order; after a drop, a shim from before numbered input gets
/// nothing more.
#[gpui::test]
fn input_for_a_new_terminal_waits_until_it_first_connects(cx: &mut TestAppContext) {
    use gpui::ClipboardItem;

    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let config = SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store");
    let endpoint = TerminalEndpoint::remote(config).unwrap();
    let id = format!("{:026}", 5).parse().unwrap();
    let (viewer, mut socket) = attach(Target::for_channel("stable", id, RunSeq(1)));
    let (pane, cx) = cx.add_window_view(|window, cx| TerminalPane::awaiting(endpoint, window, cx));
    cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("a up");
    cx.write_to_clipboard(ClipboardItem::new_string("b\nc".into()));
    cx.simulate_keystrokes(crate::PASTE_KEY);
    cx.simulate_keystrokes("enter");
    pane.update(cx, |pane, cx| {
        assert_eq!(pane.text_ahead(), "ab\nc\n");
        pane.of = Some((id, RunSeq(1)));
        pane.viewer = Some(viewer);
        pane.pump(cx);
        assert!(!pane.has_ahead());
        pane.pump(cx);
        pane.paste_text("last".into(), cx);
    });
    let mut got = Vec::new();
    loop {
        match read_msg(&mut socket).unwrap().unwrap() {
            Request::Input(InputEvent::Key { key, kind, .. }) if kind != KeyKind::Release => {
                got.push(format!("{key:?}"))
            }
            Request::Input(InputEvent::Paste(text)) => {
                got.push(text.clone());
                if text == "last" {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(got, ["Char(\"a\")", "Up", "b\nc", "Enter", "last"]);

    pane.update(cx, |pane, cx| {
        pane.set_suspended(true, cx);
        pane.paste_text("lost".into(), cx);
        assert!(!pane.has_ahead());
    });
}

#[gpui::test]
fn a_refused_terminal_drops_what_was_typed(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test-ref").unwrap(), tmp.path(), u32::MAX);
    let (pane, cx) = cx.add_window_view(|window, cx| {
        TerminalPane::awaiting(TerminalEndpoint::local(paths), window, cx)
    });
    cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("a");
    pane.update(cx, |pane, cx| {
        assert!(pane.has_ahead());
        pane.refuse(cx);
    });
    cx.simulate_keystrokes("b enter");
    assert!(!pane.read_with(cx, |pane, _| pane.has_ahead()));
}

/// Typing goes on while a server's terminal is cut off, and arrives behind
/// what the shim didn't get, held keys and all.
#[gpui::test]
fn typing_while_cut_off_goes_to_the_next_connection(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let config = SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store");
    let endpoint = TerminalEndpoint::remote(config).unwrap();
    let id = format!("{:026}", 6).parse().unwrap();
    let target = Target::for_channel("stable", id, RunSeq(1));
    let (viewer, mut socket) = serve(Features::ALL, |connector, wake| {
        Viewer::attach(target.clone(), connector, wake)
    });
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let pump = gpui::Task::ready(());
        TerminalPane::with_viewer(endpoint, id, RunSeq(1), Some(viewer), pump, window, cx)
    });
    cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
    cx.run_until_parked();
    // Reads the input up to and including the paste of `last`.
    let read = |socket: &mut IpcStream, taken: Option<u64>, last: &str| {
        let mut got = Vec::new();
        loop {
            match read_msg(socket).unwrap().unwrap() {
                Request::ResumeInput { .. } => {
                    write_msg(socket, &Event::InputResumed { taken }).unwrap();
                }
                Request::NumberedInput { seq, input } => match input {
                    InputEvent::Paste(text) => {
                        got.push(format!("{seq} {text}"));
                        if text == last {
                            return got;
                        }
                    }
                    InputEvent::Key { key, kind, .. } => {
                        got.push(format!("{seq} {key:?} {kind:?}"));
                    }
                    other => panic!("{other:?}"),
                },
                _ => {}
            }
        }
    };
    let paste = |text: &str, cx: &mut VisualTestContext| {
        pane.update(cx, |pane, cx| {
            pane.pump(cx);
            pane.paste_text(text.into(), cx);
        });
    };
    paste("one", cx);
    cx.simulate_event(KeyDownEvent {
        keystroke: gpui::Keystroke::parse("up").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    paste("two", cx);
    assert_eq!(
        read(&mut socket, None, "two"),
        ["1 one", "2 Up Press", "3 two"]
    );

    // The server goes away before the shim said it has "two".
    pane.update(cx, |pane, cx| {
        pane.set_suspended(true, cx);
        assert!(pane.takes_input() && !pane.view.read(cx).takes_input);
    });
    cx.simulate_event(KeyUpEvent {
        keystroke: gpui::Keystroke::parse("up").unwrap(),
    });
    paste("three", cx);
    let (viewer, mut socket) = serve(Features::ALL, |connector, wake| {
        pane.read_with(cx, |pane, _| {
            let before = pane.viewer.as_ref().unwrap();
            before.reattach(target.clone(), connector, wake)
        })
    });
    pane.update(cx, |pane, _| {
        pane.viewer = Some(viewer);
        (pane.suspended, pane.needs_reattach) = (false, false);
    });
    paste("four", cx);
    assert_eq!(
        read(&mut socket, Some(2), "four"),
        ["3 two", "4 Up Release", "5 three", "6 four"]
    );
}

/// The scroll keys in a server's terminal: a page keeps a row in view,
/// output leaves the rows being read, typing goes back to the live screen,
/// and the program gets the keys on the alternate screen alone.
#[gpui::test]
fn scroll_keys_move_through_the_scrollback_or_go_to_the_program(cx: &mut TestAppContext) {
    use crate::viewport::Position;
    use chasm_shim_protocol::Mods;
    use gpui::KeyBinding;

    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    cx.update(|cx| {
        let key = |key, scroll| KeyBinding::new(key, scroll, Some(KEY_CONTEXT));
        cx.bind_keys([
            key("shift-pageup", Scroll::PageUp),
            key("shift-pagedown", Scroll::PageDown),
            key("shift-home", Scroll::Top),
            key("shift-end", Scroll::Bottom),
        ]);
    });
    let config = SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store");
    let endpoint = TerminalEndpoint::remote(config).unwrap();
    let id = format!("{:026}", 7).parse().unwrap();
    let (viewer, mut socket) = attach(Target::for_channel("stable", id, RunSeq(1)));
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let pump = gpui::Task::ready(());
        TerminalPane::with_viewer(endpoint, id, RunSeq(1), Some(viewer), pump, window, cx)
    });
    pane.update(cx, TerminalPane::pump);
    cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
    cx.run_until_parked();

    let view = pane.read_with(cx, |pane, _| pane.view.clone());
    let mut core = Core::new(20, 5);
    let mut rev = 0;
    let mut feed = |bytes: &[u8], cx: &mut VisualTestContext| {
        core.feed(bytes, &mut Vec::new());
        rev += 1;
        let frame = ClientFrames::new(Features::EMPTY)
            .frame(&Snapshot::of(&mut core), || rev)
            .unwrap();
        view.update(cx, |view, cx| view.apply_frame(&frame, cx).unwrap());
        cx.run_until_parked();
    };
    let at = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.scroll.position);
    // The keys the program got until `x`, typed to mark the end.
    let sent = |socket: &mut IpcStream, cx: &mut VisualTestContext| {
        pane.update(cx, |pane, cx| pane.type_text("x", cx));
        let mut got = Vec::new();
        loop {
            match read_msg(socket).unwrap().unwrap() {
                Request::Input(InputEvent::Key {
                    key,
                    mods,
                    kind: chasm_shim_protocol::KeyKind::Press,
                    ..
                }) => {
                    if key == chasm_shim_protocol::Key::Char("x".into()) {
                        return got;
                    }
                    got.push((format!("{key:?}"), mods));
                }
                Request::Input(InputEvent::ImeCommit { text }) if text == "x" => return got,
                _ => {}
            }
        }
    };

    // 20 lines of history above the screen's 5 rows.
    feed(&b"line\r\n".repeat(24), cx);
    cx.simulate_keystrokes("shift-pageup");
    assert_eq!(at(cx), Position::At(16));
    cx.simulate_keystrokes("shift-pageup");
    assert_eq!(at(cx), Position::At(12));
    feed(&b"more\r\n".repeat(3), cx);
    assert_eq!(at(cx), Position::At(12), "output leaves the rows");
    cx.simulate_keystrokes("shift-pagedown");
    assert_eq!(at(cx), Position::At(16));
    cx.simulate_keystrokes("shift-home shift-pageup");
    assert_eq!(at(cx), Position::At(0));
    cx.simulate_keystrokes("shift-end shift-pagedown");
    assert_eq!(at(cx), Position::Live);
    cx.simulate_keystrokes("shift-home");
    assert_eq!(sent(&mut socket, cx), [], "the keys were the terminal's");
    assert_eq!(at(cx), Position::Live, "typing goes back");

    cx.simulate_keystrokes("shift-home pageup");
    assert_eq!(at(cx), Position::Live, "a key for the program is typing");
    cx.simulate_keystrokes("pagedown home end");
    let plain = ["PageUp", "PageDown", "Home", "End"].map(|k| (k.to_owned(), Mods(0)));
    assert_eq!(sent(&mut socket, cx), plain);

    for key in ["pageup", "pagedown", "home", "end"] {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    feed(b"\x1b[?1049h", cx);
    cx.simulate_keystrokes("shift-pageup shift-pagedown shift-home shift-end");
    let shifted = plain.map(|(k, _)| (k, Mods(Mods::SHIFT)));
    assert_eq!(sent(&mut socket, cx), shifted);
    assert_eq!(at(cx), Position::Live);
}
