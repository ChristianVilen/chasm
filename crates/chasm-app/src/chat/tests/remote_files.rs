//! What a chat on the server `build-box` attaches, whose store a fake is.

use std::sync::Arc;

use chasm_client::ssh::SshError;
use chasm_protocol::{Action, FetchBody, FetchReq, SendMode};

use super::*;
use crate::hosts::{HostRegistry, ServerId, ServerRecord};
use crate::remote_ports::tests::FakeForwards;

type Refusal = fn() -> SshError;

pub(super) struct Fixture {
    pub(super) chat: Entity<ChatView>,
    pub(super) hub: Entity<SyncHub>,
    pub(super) server: Arc<FakeForwards>,
    paths: chasm_core::channel::ChannelPaths,
    home: tempfile::TempDir,
}

pub(super) fn fixture(
    live: chasm_protocol::LiveSnapshot,
    cx: &mut TestAppContext,
) -> (Fixture, VisualTestContext) {
    fixture_with(live, Vec::new(), cx)
}

/// [`fixture`], its transcript holding `rows`.
pub(super) fn fixture_with(
    live: chasm_protocol::LiveSnapshot,
    rows: Vec<chasm_protocol::TimelineRow>,
    cx: &mut TestAppContext,
) -> (Fixture, VisualTestContext) {
    let id = ServerId::parse("srv").unwrap();
    let server = Arc::new(FakeForwards::default());
    let handle = cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        composer::init(cx);
        viewer::init(cx);
        markup::init(cx);
        let registry = HostRegistry::init_offline(cx);
        registry.update(cx, |r, cx| {
            let record = ServerRecord::new(id.clone(), "build-box", "dev@build", "store", "stable");
            let handle = r.attach_remote_offline(record, cx).unwrap();
            r.set_forwards(&id, server.clone());
            handle
        })
    });
    let hub = handle.hub().clone();
    let (chat, mut window_cx) =
        cx.add_window_view(|w, cx| ChatView::new_for_host(handle, session(1), Mode::Active, w, cx));
    let cx = &mut window_cx;
    let (home, paths) = store(cx);
    serve_live_to(&hub, cx, vec![(1, live)], 0, 0);
    serve_scope_to(&hub, cx, 1, ScopeId::Main {}, 201, rows);
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked_with_frame();
    let fixture = Fixture {
        chat,
        hub,
        server,
        paths,
        home,
    };
    (fixture, window_cx)
}

pub(super) fn png(shade: u8) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(4, 3, image::Rgb([shade, 8, 7]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

impl Fixture {
    fn copy(&self, shade: u8, cx: &mut VisualTestContext) {
        let image = gpui::Image::from_bytes(gpui::ImageFormat::PNG, png(shade));
        cx.read(|cx| {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                gpui::ClipboardItem::new_image(&image),
            )
        });
    }

    /// Takes the copied image as the paste key does, leaving what that
    /// starts to run.
    fn paste(&self, cx: &mut VisualTestContext) {
        self.chat.update_in(cx, |chat, window, cx| {
            let mut item = cx.read_clipboard(gpui::ClipboardKind::Standard).unwrap();
            let intakes = attachments::pasted(&mut item, true).unwrap();
            chat.take_in(intakes, window, cx);
        });
    }

    /// Runs what is waiting until the composer shows a file on its way.
    fn until_arriving(&self, cx: &mut VisualTestContext) {
        while self.arriving(cx) == 0 {
            assert!(cx.tick(), "no file set off");
        }
    }

    fn arriving(&self, cx: &mut VisualTestContext) -> usize {
        self.on_their_way(cx).len()
    }

    /// The files being sent to the server.
    fn on_their_way(&self, cx: &mut VisualTestContext) -> Vec<attachments::importing::Key> {
        let actions = self.chat.read_with(cx, |c, _| c.actions.clone());
        let waiting = actions.update(cx, |a, _| a.show_waiting(session(1)));
        (waiting.iter().filter(|w| w.arriving).map(|w| w.key)).collect()
    }

    fn notice(&self, cx: &mut VisualTestContext) -> Option<String> {
        let actions = self.chat.read_with(cx, |c, _| c.actions.clone());
        actions.read_with(cx, |a, _| a.notice(session(1)).map(str::to_owned))
    }

    /// The prompts sent, and how many files each has.
    fn sends(&self, cx: &mut VisualTestContext) -> Vec<(String, usize)> {
        let actions = self.chat.read_with(cx, |c, _| c.actions.clone());
        actions.read_with(cx, |a, _| {
            (a.prompts.all(session(1)))
                .map(|p| (p.text.clone(), p.attachments.len()))
                .collect()
        })
    }

    fn stored(&self) -> Vec<Vec<u8>> {
        self.server.attached.lock().unwrap().clone()
    }

    fn sent_files(&self) -> Vec<String> {
        self.server.files.lock().unwrap().clone()
    }

    fn text(&self, cx: &mut VisualTestContext) -> String {
        (self.chat).read_with(cx, |c, cx| c.editor.read(cx).text().to_owned())
    }

    fn drop(&self, names: &[&str], cx: &mut VisualTestContext) {
        let paths: Vec<_> = (names.iter())
            .map(|name| {
                let path = self.home.path().join(name);
                std::fs::write(&path, png(40)).unwrap();
                path
            })
            .collect();
        self.chat.update_in(cx, |chat, window, cx| {
            chat.drop_files(&ExternalPaths(paths.into()), window, cx)
        });
        cx.run_until_parked_with_frame();
    }
}

#[gpui::test]
fn a_pasted_image_is_on_the_server_before_its_prompt_goes(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(live(1, ""), cx);
    let cx = &mut cx;
    cx.simulate_input("look");
    f.copy(1, cx);
    f.paste(cx);
    f.until_arriving(cx);
    // It shows, the draft takes typing, and sending waits for it.
    assert!(f.stored().is_empty());
    assert!(chips(&f.chat, cx).is_empty());
    f.chat.update(cx, |c, cx| {
        assert!(c.composer_importing(cx));
        c.editor.update(cx, |e, cx| e.set_text("look here", cx));
        c.send(SendMode::Queue, cx);
    });
    assert!(f.sends(cx).is_empty());

    cx.run_until_parked_with_frame();
    assert_eq!(f.stored(), [png(1)]);
    assert_eq!(chips(&f.chat, cx).len(), 1);
    assert_eq!(f.arriving(cx), 0);
    assert_eq!(f.notice(cx), None);
    f.chat.update(cx, |c, cx| c.send(SendMode::Queue, cx));
    assert_eq!(f.sends(cx), [("look here".to_owned(), 1)]);
}

#[gpui::test]
fn an_upload_that_fails_keeps_the_draft_and_says_why(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(live(1, ""), cx);
    let cx = &mut cx;
    f.copy(1, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.simulate_input("look");
    cx.run_until_parked_with_frame();
    let reasons: [(Refusal, &str); 3] = [
        (|| SshError::Outdated, "Chasm on build-box is too old"),
        (
            || SshError::Io(std::io::ErrorKind::TimedOut.into()),
            "the connection stalled",
        ),
        (
            || SshError::Io(std::io::ErrorKind::UnexpectedEof.into()),
            "the server can't be reached",
        ),
    ];
    for (why, said) in reasons {
        *f.server.refuses.lock().unwrap() = Some(why);
        f.copy(2, cx);
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked_with_frame();
        let notice = f.notice(cx).unwrap();
        assert!(notice.contains(said), "{notice}");
        assert!(notice.contains("build-box"), "{notice}");
        assert_eq!(f.text(cx), "look");
        assert_eq!(chips(&f.chat, cx).len(), 1, "the one there stays");
        assert_eq!(f.arriving(cx), 0);
    }
    // A dropped file is named in what the server says of it.
    *f.server.refuses.lock().unwrap() =
        Some(|| std::io::Error::other("the disk there is full").into());
    f.drop(&["clip.mp4"], cx);
    let notice = f.notice(cx).unwrap();
    let said = "clip.mp4 didn't reach build-box: the disk there is full";
    assert!(notice.contains(said), "{notice}");
    assert_eq!(f.text(cx), "look");
    assert_eq!(chips(&f.chat, cx).len(), 1);
    assert_eq!(f.arriving(cx), 0);
    // It holds nothing up.
    f.chat.update(cx, |c, cx| c.send(SendMode::Queue, cx));
    assert_eq!(f.sends(cx), [("look".to_owned(), 1)]);
}

#[gpui::test]
fn dropped_files_go_to_the_server_and_a_folder_doesn_t(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(live(1, ""), cx);
    let cx = &mut cx;
    f.drop(&["shot.png", "notes.pdf", "clip.mp4"], cx);
    assert_eq!(f.stored(), [png(40)]);
    assert_eq!(f.sent_files(), ["notes.pdf", "clip.mp4"]);
    assert_eq!(f.text(cx), "", "no path of this machine");
    assert_eq!(f.notice(cx), None);
    let attached = f.chat.read_with(cx, |c, cx| c.draft_attachments(cx));
    // The agent's path, and where it came from.
    let paths: Vec<_> = (attached.iter())
        .map(|a| (a.path().map(str::to_owned), a.origin().map(str::to_owned)))
        .collect();
    let here = |name: &str| Some(f.home.path().join(name).display().to_string());
    let there = |path: &str| Some(path.to_owned());
    assert_eq!(
        paths,
        [
            (None, None),
            (there("/srv/pastes/1/notes.pdf"), here("notes.pdf")),
            (there("/srv/pastes/2/clip.mp4"), here("clip.mp4")),
        ]
    );
    f.chat.update(cx, |c, cx| c.send(SendMode::Queue, cx));
    assert_eq!(f.sends(cx), [(String::new(), 3)]);

    let folder = f.home.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    f.chat.update_in(cx, |chat, window, cx| {
        chat.drop_files(&ExternalPaths(vec![folder].into()), window, cx)
    });
    cx.run_until_parked_with_frame();
    let notice = f.notice(cx).unwrap();
    assert!(notice.contains("project is a folder"), "{notice}");
    // The pasted path of a video here sends it too; another may be the
    // server's.
    let mut paste = |path: String| {
        cx.read(|cx| {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                gpui::ClipboardItem::new_string(path),
            )
        });
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked_with_frame();
        f.text(cx)
    };
    assert_eq!(paste(here("clip.mp4").unwrap()), "");
    assert_eq!(f.sent_files().last().unwrap(), "clip.mp4");
    assert_eq!(f.sent_files().len(), 3);
    assert_eq!(paste("/srv/clip.mp4".into()), "/srv/clip.mp4");
}

#[gpui::test]
fn removing_a_file_on_its_way_ends_its_upload(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(live(1, ""), cx);
    let cx = &mut cx;
    let path = f.home.path().join("clip.mp4");
    std::fs::write(&path, b"video").unwrap();
    f.chat.update_in(cx, |chat, window, cx| {
        chat.drop_files(&ExternalPaths(vec![path].into()), window, cx)
    });
    f.until_arriving(cx);
    let on_its_way = f.on_their_way(cx).remove(0);
    f.chat.update(cx, |c, cx| {
        c.remove_waiting(on_its_way, cx);
        assert!(!c.composer_importing(cx));
    });
    cx.run_until_parked_with_frame();
    assert!(f.sent_files().is_empty(), "the server was to stop");
    assert!(chips(&f.chat, cx).is_empty());
    assert_eq!(f.notice(cx), None);
}

#[gpui::test]
fn an_own_answer_names_its_image_where_the_server_has_it(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(asking(&[(2, false)]), cx);
    let cx = &mut cx;
    let answer = |cx: &mut VisualTestContext| {
        f.hub.read_with(cx, |hub, _| {
            (hub.acted().iter()).find_map(|(_, action)| match action {
                Action::Answer { answers, .. } => answers[0].text.clone(),
                _ => None,
            })
        })
    };
    f.chat.update_in(cx, |chat, window, cx| {
        let files = vec![attachments::Pending::Image {
            bytes: png(1),
            name: None,
        }];
        chat.write_own(&ask_id(), 0, window, cx);
        chat.attach_to_own(ask_id(), 0, files, cx);
    });
    cx.run_until_parked_with_frame();
    assert_eq!(f.stored(), [png(1)]);
    f.chat.update(cx, |chat, cx| {
        assert!(chat.answered(&ask_id(), 0));
        chat.answer_own(cx);
    });
    assert_eq!(answer(cx), None, "it isn't known yet where the store is");
    let asked = f.hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .find(|(_, what)| matches!(what, FetchReq::SessionInfo { .. }))
            .map(|(id, _)| *id)
    });
    let info: chasm_protocol::SessionInfo = serde_json::from_value(serde_json::json!({
        "session": session(1),
        "harness": "Claude",
        "runs": [],
        "channel": "stable",
        "build": "b",
        "socket": "/run/chasmd.sock",
        "data_dir": "/home/dev/.chasm/stable",
        "daemon_log": "/home/dev/.chasm/stable/chasmd.log",
        "event_log": "/home/dev/.chasm/stable/sessions/1",
    }))
    .unwrap();
    f.hub.update(cx, |hub, cx| {
        let info = Box::new(info);
        hub.answer(asked.unwrap(), Ok(FetchBody::SessionInfo { info }), cx)
    });
    cx.run_until_parked_with_frame();
    let id = chasm_core::attachments::id_of(&png(1));
    assert_eq!(
        answer(cx),
        Some(format!("/home/dev/.chasm/stable/attachments/{id}"))
    );
}

#[gpui::test]
fn a_sent_image_shows_while_this_machine_has_it(cx: &mut TestAppContext) {
    let (f, mut cx) = fixture(live(1, ""), cx);
    let cx = &mut cx;
    let here = attachments::import(
        &f.paths,
        attachments::Pending::Image {
            bytes: png(1),
            name: None,
        },
    )
    .unwrap();
    f.chat.update_in(cx, |chat, window, cx| {
        assert!(chat.has_file(&here, cx));
        chat.open_image(here.clone(), window, cx);
        assert!(chat.viewer.is_some());
    });
    let file = chasm_core::attachments::path(&f.paths, here.blob().unwrap().as_str());
    std::fs::remove_file(file).unwrap();
    f.chat
        .read_with(cx, |chat, cx| assert!(!chat.has_file(&here, cx)));

    // A server's chat opens no picture of this machine.
    let local = f.home.path().join("shot.png");
    std::fs::write(&local, png(1)).unwrap();
    let decoded = attachments::images::local::Decoded {
        image: Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255])),
        )])),
        natural: (4, 4),
        translucent: false,
        density: 1.0,
    };
    f.chat.update_in(cx, |chat, window, cx| {
        assert!(chat.is_remote(cx));
        chat.viewer = None;
        chat.open_image(here.clone(), window, cx);
        assert!(chat.viewer.is_none(), "remote open_image must be blocked");
        chat.open_local_image(local, decoded, window, cx);
        assert!(
            chat.viewer.is_none(),
            "remote open_local_image must be blocked"
        );
        assert!(chat.viewed_file(cx).is_none());
    });
}
