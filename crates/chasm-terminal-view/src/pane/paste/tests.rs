use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

use chasm_client::terminal::{Target, Viewer};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_model::RunSeq;
use chasm_shim_protocol::{Event, Features, PROTOCOL, Request, ShimKind, read_msg, write_msg};
use gpui::{AppContext, Entity, FileDropEvent, IntoElement, Render, div, point, prelude::*, px};

use super::*;

fn bitmap() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 3)
        .write_to(&mut bytes, ImageFormat::Bmp)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn private_pngs_are_unique_and_late_or_invalid_pastes_leave_no_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _lock = SessionLock::try_acquire(dir).unwrap().unwrap();
    let (a, _) = save_image(dir, bitmap()).unwrap();
    let (b, _) = save_image(dir, bitmap()).unwrap();
    assert_ne!(*a, *b);
    assert!(a.is_absolute());
    assert_eq!(a.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        a.parent().unwrap().metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    let bytes = fs::read(&a).unwrap();
    assert_eq!(image::guess_format(&bytes).unwrap(), ImageFormat::Png);
    assert_eq!(image::image_dimensions(&a).unwrap(), (2, 3));
    drop((a, b));
    assert!(save_image(dir, vec![1]).is_err());
    let mut huge = bitmap();
    huge[18..22].copy_from_slice(&20000i32.to_le_bytes());
    assert!(save_image(dir, huge).is_err());
    chasm_run::session_dir::remove_pastes(dir);
    fs::write(dir.join(EXIT), "{}").unwrap();
    assert!(save_image(dir, bitmap()).is_err());
    assert!(!dir.join(PASTES).exists());
}

#[test]
fn jpeg_rotation_is_applied_to_the_png() {
    use image::{ImageEncoder, codecs::jpeg::JpegEncoder};
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    // TIFF IFD0 with Orientation=6 (90 degrees clockwise).
    encoder
        .set_exif_metadata(vec![
            73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
        ])
        .unwrap();
    encoder
        .encode_image(&image::DynamicImage::new_rgb8(2, 1))
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let _lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
    let (path, _) = save_image(tmp.path(), jpeg).unwrap();
    assert_eq!(image::image_dimensions(path).unwrap(), (1, 2));
}

#[test]
fn shell_metacharacters_round_trip_as_one_word_and_controls_are_refused() {
    let path = "/a b/\\'\"$(false) 圖片 !*#~;|&<>[]{}().png";
    let word = shell_path(Path::new(path)).unwrap();
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("printf %s {word}"))
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, path.as_bytes());
    for bad in ["\r", "\n", "\t", "\x1b[201~", "\x7f", "\u{85}"] {
        assert!(shell_path(Path::new(bad)).is_err());
    }
}

struct Split([Entity<TerminalPane>; 2]);

impl Render for Split {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().size_full().children(
            self.0
                .iter()
                .map(|pane| div().w_1_2().h_full().child(pane.clone())),
        )
    }
}

// Observe the real viewer's input stream, including any unexpected Enter.
fn attach(target: Target) -> (Viewer, UnixStream) {
    let (mut socket, peer) = UnixStream::pair().unwrap();
    let timeout = Duration::from_secs(3);
    socket.set_read_timeout(Some(timeout)).unwrap();
    let mut peer = Some(peer);
    let (wake, ready) = mpsc::channel();
    let viewer = Viewer::attach(
        target,
        move |_: &Target| peer.take().ok_or(std::io::ErrorKind::NotConnected.into()),
        move || {
            let _ = wake.send(());
        },
    );
    let Some(Request::Hello {
        session_id, run_id, ..
    }) = read_msg(&mut socket).unwrap()
    else {
        panic!()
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
            features: Features::ALL,
        },
    )
    .unwrap();
    ready.recv_timeout(timeout).unwrap();
    (viewer, socket)
}

fn next_input(socket: &mut UnixStream) -> InputEvent {
    loop {
        match read_msg(socket).unwrap().unwrap() {
            Request::Input(InputEvent::Focus(_) | InputEvent::Theme { .. })
            | Request::Frames { .. }
            | Request::Resize { .. } => {}
            Request::Input(event) => return event,
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn next_paste(socket: &mut UnixStream) -> String {
    match next_input(socket) {
        InputEvent::Paste(text) => text,
        other => panic!("unexpected {other:?}"),
    }
}

#[gpui::test]
fn drops_target_the_hovered_pane_and_pastes_stay_with_their_run(cx: &mut gpui::TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let tmp = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test-paste").unwrap(), tmp.path(), u32::MAX);
    let dir = chasm_run::run_dir(&paths, &format!("{:026}", 2), "1");
    fs::create_dir_all(&dir).unwrap();
    let _lock = SessionLock::try_acquire(&dir).unwrap().unwrap();
    let open = |n, run, window: &mut Window, cx: &mut App| {
        let id = format!("{n:026}").parse().unwrap();
        let (viewer, socket) = attach(Target::new(&paths, id, run));
        let pane = cx.new(|cx| {
            TerminalPane::with_viewer(
                paths.clone(),
                id,
                run,
                viewer,
                gpui::Task::ready(()),
                window,
                cx,
            )
        });
        pane.update(cx, TerminalPane::pump);
        (pane, socket)
    };
    let mut sockets = Vec::new();
    let (split, cx) = cx.add_window_view(|window, cx| {
        Split([1, 2].map(|n| {
            let (pane, socket) = open(n, RunSeq(1), window, cx);
            sockets.push(socket);
            pane
        }))
    });
    let [left, right] = split.read_with(cx, |split, _| split.0.clone());
    let mut b = sockets.pop().unwrap();
    let mut a = sockets.pop().unwrap();
    let position = cx.update(|window, cx| {
        window.focus(&left.read(cx).focus_handle.clone(), cx);
        point(window.viewport_size().width * 0.75, px(30.))
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        cx.set_global(chasm_editor::ClipboardOverride(Some(
            ClipboardItem::new_string("before".into()),
        )))
    });
    // Copy must not leak into the PTY, and interrupt must reach it.
    cx.simulate_keystrokes(chasm_editor::by_platform!(
        "cmd-c ctrl-c",
        "ctrl-shift-c ctrl-c"
    ));
    assert_eq!(
        next_input(&mut a),
        InputEvent::key(
            chasm_shim_protocol::Key::Char("c".into()),
            chasm_shim_protocol::Mods(chasm_shim_protocol::Mods::CTRL),
            None
        )
    );
    cx.simulate_keystrokes(crate::keyboard::PASTE_KEY);
    assert_eq!(next_paste(&mut a), "before");
    let original = tmp.path().join("a b.png");
    fs::write(&original, b"original").unwrap();
    let folder = tmp.path().join("dir");
    fs::create_dir(&folder).unwrap();
    let drop_files = |paths, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(FileDropEvent::Entered {
            position: point(px(10.), px(30.)),
            paths,
        });
        cx.simulate_event(FileDropEvent::Pending { position });
        cx.simulate_keystrokes("cmd-j");
        cx.simulate_event(FileDropEvent::Submit { position });
    };
    drop_files(
        ExternalPaths([original.clone(), folder.clone()].into_iter().collect()),
        cx,
    );
    assert_eq!(
        next_paste(&mut b),
        format!(
            "{} {}",
            shell_path(&original).unwrap(),
            shell_path(&folder).unwrap()
        )
    );
    drop_files(
        ExternalPaths(
            [original.clone(), "/bad\nname".into()]
                .into_iter()
                .collect(),
        ),
        cx,
    );

    let text = "plain $text\nsecond line";
    assert!(right.read_with(cx, |p, _| {
        p.notice.as_ref().unwrap().contains("control characters")
    }));
    cx.update(|_, cx| {
        cx.set_global(chasm_editor::ClipboardOverride(Some(
            ClipboardItem::new_string(text.into()),
        )))
    });
    cx.simulate_keystrokes(crate::keyboard::PASTE_KEY);
    assert_eq!(next_paste(&mut b), text);
    let image =
        |bytes| ClipboardItem::new_image(&gpui::Image::from_bytes(gpui::ImageFormat::Bmp, bytes));
    let mut copied = image(bitmap());
    copied
        .entries
        .push(ClipboardEntry::ExternalPaths(ExternalPaths(
            [original.clone()].into_iter().collect(),
        )));
    cx.update(|_, cx| cx.set_global(chasm_editor::ClipboardOverride(Some(copied))));
    cx.simulate_keystrokes(crate::keyboard::PASTE_KEY);
    assert_eq!(next_paste(&mut b), shell_path(&original).unwrap());
    cx.update(|_, cx| cx.set_global(chasm_editor::ClipboardOverride(Some(image(vec![0])))));
    cx.simulate_keystrokes(crate::keyboard::PASTE_KEY);
    assert!(right.read_with(cx, |p, _| {
        p.notice.as_ref().unwrap().starts_with("Cannot paste image")
    }));
    cx.update(|window, cx| {
        cx.set_global(chasm_editor::ClipboardOverride(Some(image(bitmap()))));
        window.dispatch_keystroke(
            gpui::Keystroke::parse(crate::keyboard::PASTE_KEY).unwrap(),
            cx,
        );
        right.update(cx, |p, cx| p.paste_text("later".into(), cx));
        window.focus(&left.read(cx).focus_handle.clone(), cx);
        right.update(cx, |p, cx| p.set_shown(false, cx));
    });
    cx.run_until_parked();
    let word = next_paste(&mut b);
    assert_ne!(word, "later");
    assert_eq!(next_paste(&mut b), "later");
    let path = dir
        .join(PASTES)
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(word, shell_path(&path).unwrap());
    cx.executor().advance_clock(crate::pane::PARK_AFTER);
    assert!(path.exists());
    for (pane, socket) in [(&left, &mut a), (&right, &mut b)] {
        pane.update(cx, |p, cx| p.paste_text("end".into(), cx));
        assert_eq!(next_paste(socket), "end");
    }
    // Replace the run before the executor gets to finish its paste.
    let (replacement, mut next) = cx.update(|window, cx| {
        let (replacement, socket) = open(2, RunSeq(2), window, cx);
        right.update(cx, |p, cx| p.paste_item(image(bitmap()), cx));
        split.update(cx, |s, cx| {
            s.0[1] = replacement.clone();
            cx.notify();
        });
        drop(right);
        (replacement, socket)
    });
    cx.run_until_parked();
    replacement.update(cx, |p, cx| p.paste_text("new run".into(), cx));
    assert_eq!(next_paste(&mut next), "new run");
    assert_eq!(dir.join(PASTES).read_dir().unwrap().count(), 1);
    chasm_run::session_dir::remove_pastes(&dir);
    assert!(!path.exists());
    assert_eq!(fs::read(original).unwrap(), b"original");
    assert!(folder.is_dir());
}
