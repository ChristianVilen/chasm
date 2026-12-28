use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chasm_core::ipc::IpcStream;

use chasm_client::terminal::Target;
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_model::RunSeq;
use chasm_shim_protocol::{Request, read_msg};
use gpui::{AppContext, Entity, FileDropEvent, IntoElement, Render, div, point, prelude::*, px};

use super::super::tests::attach;
use super::*;
use crate::TerminalEndpoint;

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
    #[cfg(unix)]
    {
        assert_eq!(a.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            a.parent().unwrap().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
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
#[cfg(unix)] // Round-trip through the POSIX shell.
fn shell_metacharacters_round_trip_as_one_word() {
    let path = "/a b/\\'\"$(false) 圖片 !*#~;|&<>[]{}().png";
    let word = shell_path(Path::new(path)).unwrap();
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("printf %s {word}"))
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, path.as_bytes());
}

#[test]
fn controls_are_refused() {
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

fn next_input(socket: &mut IpcStream) -> InputEvent {
    loop {
        match read_msg(socket).unwrap().unwrap() {
            Request::Input(InputEvent::Focus(_) | InputEvent::Theme { .. })
            | Request::Frames { .. }
            | Request::Resize { .. } => {}
            Request::Input(InputEvent::Key {
                kind: chasm_shim_protocol::KeyKind::Release,
                ..
            }) => {}
            Request::Input(event) => return event,
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn next_paste(socket: &mut IpcStream) -> String {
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
                TerminalEndpoint::local(paths.clone()),
                id,
                run,
                Some(viewer),
                gpui::Task::ready(()),
                window,
                cx,
            )
        });
        pane.update(cx, TerminalPane::pump);
        (pane, socket)
    };
    let mut sockets = Vec::new();
    let (split, mut cx) = cx.add_window_view(|window, cx| {
        Split([1, 2].map(|n| {
            let (pane, socket) = open(n, RunSeq(1), window, cx);
            sockets.push(socket);
            pane
        }))
    });
    let cx = &mut cx;
    let [left, right] = split.read_with(cx, |split, _| split.0.clone());
    let mut b = sockets.pop().unwrap();
    let mut a = sockets.pop().unwrap();
    let position = cx.update(|window, cx| {
        window.focus(&left.read(cx).focus_handle.clone(), cx);
        point(window.viewport_size().width * 0.75, px(30.))
    });
    cx.run_until_parked_with_frame();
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
        |bytes| ClipboardItem::new_image(&gpui::Image::from_bytes(gpui::ImageFormat::BMP, bytes));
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
    cx.run_until_parked_with_frame();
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
    cx.advance_clock(crate::pane::PARK_AFTER);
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
    cx.run_until_parked_with_frame();
    replacement.update(cx, |p, cx| p.paste_text("new run".into(), cx));
    assert_eq!(next_paste(&mut next), "new run");
    assert_eq!(dir.join(PASTES).read_dir().unwrap().count(), 1);
    chasm_run::session_dir::remove_pastes(&dir);
    assert!(!path.exists());
    assert_eq!(fs::read(original).unwrap(), b"original");
    assert!(folder.is_dir());
}

type Asked = (Vec<PathBuf>, Done);
type Done = async_channel::Sender<Result<Vec<PathBuf>, String>>;

/// What the pane's host was asked to send.
#[derive(Clone, Default)]
struct Sent {
    asked: Rc<RefCell<Vec<Asked>>>,
    canceled: Rc<Cell<usize>>,
}

impl Sent {
    fn send(&self, files: Vec<PathBuf>, cx: &mut App) -> Sending {
        let (done, result) = async_channel::bounded(1);
        self.asked.borrow_mut().push((files, done));
        let canceled = self.canceled.clone();
        Sending {
            done: cx.foreground_executor().spawn(async move {
                let ended = Err("the host went away".to_owned());
                result.recv().await.unwrap_or(ended)
            }),
            shown: Box::new(|| "Sending a.mov… 42%".into()),
            cancel: Box::new(move || canceled.set(canceled.get() + 1)),
        }
    }
}

#[gpui::test]
fn files_pasted_into_a_servers_terminal_go_there_first(cx: &mut gpui::TestAppContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(crate::bind_keys);
    let id = format!("{:026}", 7).parse().unwrap();
    let config = chasm_client::ssh::SshConfig::new(
        chasm_client::ssh::SshTransport::Command {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        "stable",
    )
    .with_pinned_store_id("store");
    let endpoint = TerminalEndpoint::remote(config).unwrap();
    let (viewer, mut socket) = attach(Target::for_channel("stable", id, RunSeq(1)));
    let sent = Sent::default();
    let host = sent.clone();
    let (pane, mut cx) = cx.add_window_view(|window, cx| {
        let ready = gpui::Task::ready(());
        let viewer = Some(viewer);
        let mut pane =
            TerminalPane::with_viewer(endpoint, id, RunSeq(1), viewer, ready, window, cx);
        pane.set_send_files(move |files, cx| host.send(files, cx));
        pane
    });
    let cx = &mut cx;
    pane.update(cx, TerminalPane::pump);
    let failed = |cx: &gpui::VisualTestContext| {
        pane.read_with(cx, |p, _| p.paste_failed.as_ref().map(|s| s.to_string()))
    };
    let click = |button: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked_with_frame();
        let button = cx.debug_bounds(button).unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::none());
    };
    let paste = |files: &[&str], cx: &mut gpui::VisualTestContext| {
        let files = ExternalPaths(files.iter().map(PathBuf::from).collect());
        pane.update(cx, |p, cx| p.paste_paths(&files, cx));
        cx.run_until_parked_with_frame();
    };
    let type_later = |cx: &mut gpui::VisualTestContext| {
        pane.update(cx, |p, cx| p.paste_text("later".into(), cx));
    };
    let shown = |cx: &gpui::VisualTestContext| {
        pane.read_with(cx, |p, _| p.pending_paste.as_ref()?.sending())
    };

    // What is typed meanwhile comes after the paths.
    paste(&["/mac/a b.mov", "/mac/c.png"], cx);
    type_later(cx);
    assert_eq!(shown(cx).as_deref(), Some("Sending a.mov… 42%"));
    let (files, done) = sent.asked.borrow_mut().pop().unwrap();
    assert_eq!(files, ["/mac/a b.mov", "/mac/c.png"].map(PathBuf::from));
    // Another paste waits for its own turn.
    paste(&["/mac/d"], cx);
    assert!(sent.asked.borrow().is_empty());
    done.try_send(Ok(vec!["/srv/1/a b.mov".into(), "/srv/2/c.png".into()]))
        .unwrap();
    cx.run_until_parked_with_frame();
    assert_eq!(next_paste(&mut socket), "/srv/1/a\\ b.mov /srv/2/c.png");
    assert_eq!(next_paste(&mut socket), "later");
    assert_eq!(shown(cx), None);

    // Cancel stops the files, and what waited behind them isn't sent.
    sent.canceled.set(0);
    paste(&["/mac/a"], cx);
    type_later(cx);
    click("terminal-cancel-paste", cx);
    assert_eq!(sent.canceled.get(), 1);
    assert_eq!(shown(cx), None);
    let (_, done) = sent.asked.borrow_mut().pop().unwrap();
    let _ = done.try_send(Ok(vec!["/srv/a".into()]));
    cx.run_until_parked_with_frame();

    // A failure stays on screen until dismissed.
    paste(&["/mac/a"], cx);
    type_later(cx);
    let (_, done) = sent.asked.borrow_mut().pop().unwrap();
    done.try_send(Err("a didn't reach build-box".into()))
        .unwrap();
    cx.run_until_parked_with_frame();
    let why = "a didn't reach build-box. Subsequent input was not sent.";
    assert_eq!(failed(cx).as_deref(), Some(why));
    pane.update(cx, |p, _| p.notice = None);
    click("terminal-dismiss-paste", cx);
    assert_eq!(failed(cx), None);

    // An image goes as a file that is there until it has been sent.
    pane.update(cx, |p, cx| p.paste_image(|| Ok(bitmap()), cx));
    cx.run_until_parked_with_frame();
    let (files, done) = sent.asked.borrow_mut().pop().unwrap();
    assert_eq!(image::image_dimensions(&files[0]).unwrap(), (2, 3));
    done.try_send(Ok(vec!["/srv/3/image.png".into()])).unwrap();
    cx.run_until_parked_with_frame();
    assert_eq!(next_paste(&mut socket), "/srv/3/image.png");
    assert!(!files[0].exists());

    // A path that would press keys isn't pasted.
    paste(&["/mac/a"], cx);
    let (_, done) = sent.asked.borrow_mut().pop().unwrap();
    done.try_send(Ok(vec!["/srv/a\nb".into()])).unwrap();
    cx.run_until_parked_with_frame();
    assert!(failed(cx).unwrap().contains("control characters"));

    // Losing the server ends it.
    sent.canceled.set(0);
    paste(&["/mac/a"], cx);
    pane.update(cx, |p, cx| p.set_suspended(true, cx));
    assert_eq!(sent.canceled.get(), 1);
    assert!(failed(cx).unwrap().contains("disconnected"));
}
