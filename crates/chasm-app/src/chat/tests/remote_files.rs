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
) -> (Fixture, &mut VisualTestContext) {
    fixture_with(live, Vec::new(), cx)
}

/// [`fixture`], its transcript holding `rows`.
pub(super) fn fixture_with(
    live: chasm_protocol::LiveSnapshot,
    rows: Vec<chasm_protocol::TimelineRow>,
    cx: &mut TestAppContext,
) -> (Fixture, &mut VisualTestContext) {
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
    let (chat, cx) =
        cx.add_window_view(|w, cx| ChatView::new_for_host(handle, session(1), Mode::Active, w, cx));
    let (home, paths) = store(cx);
    serve_live_to(&hub, cx, vec![(1, live)], 0, 0);
    serve_scope_to(&hub, cx, 1, ScopeId::Main {}, 201, rows);
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    let fixture = Fixture {
        chat,
        hub,
        server,
        paths,
        home,
    };
    (fixture, cx)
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
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png(shade));
        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
    }

    /// Takes the copied image as the paste key does, leaving what that
    /// starts to run.
    fn paste(&self, cx: &mut VisualTestContext) {
        self.chat.update_in(cx, |chat, window, cx| {
            let mut item = cx.read_from_clipboard().unwrap();
            let intakes = attachments::pasted(&mut item, true).unwrap();
            chat.take_in(intakes, window, cx);
        });
    }

    /// Runs what is waiting until the composer shows a file on its way.
    fn until_arriving(&self, cx: &mut VisualTestContext) {
        while self.arriving(cx) == 0 {
            assert!(cx.executor().tick(), "no file set off");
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
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_pasted_image_is_on_the_server_before_its_prompt_goes(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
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

    cx.run_until_parked();
    assert_eq!(f.stored(), [png(1)]);
    assert_eq!(chips(&f.chat, cx).len(), 1);
    assert_eq!(f.arriving(cx), 0);
    assert_eq!(f.notice(cx), None);
    f.chat.update(cx, |c, cx| c.send(SendMode::Queue, cx));
    assert_eq!(f.sends(cx), [("look here".to_owned(), 1)]);
}

#[gpui::test]
fn a_file_on_its_way_spins_on_its_own_tile(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    };
    f.copy(1, cx);
    f.paste(cx);
    let actions = f.chat.read_with(cx, |c, _| c.actions.clone());
    actions.update(cx, |a, _| a.show_waiting(session(1)));
    draw(cx);
    let reading = cx.debug_bounds("attachment-waiting-0").unwrap();
    f.until_arriving(cx);
    draw(cx);
    // The tile takes the place of the one that had nothing to show.
    let tile = cx.debug_bounds("attachment-0").unwrap();
    assert_eq!(tile, reading);
    assert!(cx.debug_bounds("attachment-waiting-0").is_none());
    let spinner = cx.debug_bounds("attachment-busy-0").unwrap();
    let remove = cx.debug_bounds("attachment-remove-0").unwrap();
    assert!(spinner.left() > tile.left() && spinner.right() < remove.left());
    assert_eq!(spinner.top(), remove.top());

    cx.run_until_parked();
    draw(cx);
    assert_eq!(cx.debug_bounds("attachment-0"), Some(tile));
    assert!(cx.debug_bounds("attachment-busy-0").is_none());
}

#[gpui::test]
fn the_paste_key_attaches_an_image_in_a_remote_chat(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    f.copy(1, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.run_until_parked();
    assert_eq!(f.stored(), [png(1)]);
    assert_eq!(chips(&f.chat, cx).len(), 1);
    // A long text goes the same way.
    let long = "a line\n".repeat(attachments::LARGE_PASTE);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(long.clone()));
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.run_until_parked();
    assert_eq!(f.stored()[1], long.as_bytes());
    assert_eq!(chips(&f.chat, cx).len(), 2);
    assert_eq!(f.text(cx), "");
}

#[gpui::test]
fn an_upload_that_fails_keeps_the_draft_and_says_why(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    f.copy(1, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.simulate_input("look");
    cx.run_until_parked();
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
        cx.run_until_parked();
        let notice = f.notice(cx).unwrap();
        assert!(notice.contains(said), "{notice}");
        assert!(notice.contains("build-box"), "{notice}");
        assert_eq!(f.text(cx), "look");
        assert_eq!(chips(&f.chat, cx).len(), 1, "the one there stays");
        assert_eq!(f.arriving(cx), 0);
    }
    // It holds nothing up.
    f.chat.update(cx, |c, cx| c.send(SendMode::Queue, cx));
    assert_eq!(f.sends(cx), [("look".to_owned(), 1)]);
}

#[gpui::test]
fn a_file_too_large_for_the_server_isn_t_sent(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    let most = chasm_client::bridge::MAX_ATTACHMENT_BYTES;
    f.chat.update_in(cx, |chat, window, cx| {
        let text = attachments::Pending::Text("x".repeat(most + 1));
        chat.take_in(vec![attachments::Intake::Files(vec![text])], window, cx);
    });
    cx.run_until_parked();
    let notice = f.notice(cx).unwrap();
    assert!(notice.contains("over 32 MB"), "{notice}");
    assert!(f.stored().is_empty());
    assert!(chips(&f.chat, cx).is_empty());
}

#[gpui::test]
fn an_image_removed_on_its_way_doesn_t_come_back(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    f.copy(1, cx);
    f.paste(cx);
    f.until_arriving(cx);
    let on_its_way = f.on_their_way(cx).remove(0);
    f.chat.update(cx, |c, cx| {
        c.remove_waiting(on_its_way, cx);
        assert!(!c.composer_importing(cx), "nothing left to wait for");
    });
    cx.run_until_parked();
    assert!(chips(&f.chat, cx).is_empty());
    assert_eq!(f.notice(cx), None);
}

#[gpui::test]
fn dropped_files_go_to_the_server_and_a_folder_doesn_t(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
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
    cx.run_until_parked();
    let notice = f.notice(cx).unwrap();
    assert!(notice.contains("project is a folder"), "{notice}");
    // The pasted path of a video here sends it too; another may be the
    // server's.
    let mut paste = |path: String| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path));
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        cx.run_until_parked();
        f.text(cx)
    };
    assert_eq!(paste(here("clip.mp4").unwrap()), "");
    assert_eq!(f.sent_files().last().unwrap(), "clip.mp4");
    assert_eq!(f.sent_files().len(), 3);
    assert_eq!(paste("/srv/clip.mp4".into()), "/srv/clip.mp4");
}

#[gpui::test]
fn a_file_the_server_doesn_t_take_leaves_the_draft(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    cx.simulate_input("look");
    let reasons: [(Refusal, &str); 3] = [
        (
            || SshError::Outdated,
            "Chasm on build-box is too old to take clip.mp4",
        ),
        (
            || std::io::Error::other("the disk there is full").into(),
            "clip.mp4 didn't reach build-box: the disk there is full",
        ),
        (
            || std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
            "the connection stalled",
        ),
    ];
    for (why, said) in reasons {
        *f.server.refuses.lock().unwrap() = Some(why);
        f.drop(&["clip.mp4"], cx);
        let notice = f.notice(cx).unwrap();
        assert!(notice.contains(said), "{notice}");
        assert_eq!(f.text(cx), "look");
        assert!(chips(&f.chat, cx).is_empty());
        assert_eq!(f.arriving(cx), 0);
    }
}

#[gpui::test]
fn removing_a_file_on_its_way_ends_its_upload(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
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
    cx.run_until_parked();
    assert!(f.sent_files().is_empty(), "the server was to stop");
    assert!(chips(&f.chat, cx).is_empty());
    assert_eq!(f.notice(cx), None);
}

#[gpui::test]
fn an_own_answer_names_its_file_where_the_server_has_it(cx: &mut TestAppContext) {
    let (f, cx) = fixture(asking(&[(2, false)]), cx);
    let path = f.home.path().join("spec.pdf");
    std::fs::write(&path, b"%PDF").unwrap();
    f.chat.update_in(cx, |chat, window, cx| {
        chat.write_own(&ask_id(), 0, window, cx);
    });
    cx.run_until_parked();
    f.chat.update_in(cx, |chat, window, cx| {
        chat.drop_files(&ExternalPaths(vec![path].into()), window, cx);
    });
    cx.run_until_parked();
    let sent = f.chat.update(cx, |chat, _| {
        let own = chat.own_mut(&ask_id(), 0).clone();
        assert!(own.imports.is_empty());
        own.sent(None)
    });
    assert_eq!(sent.as_deref(), Some("/srv/pastes/1/spec.pdf"));
}

#[gpui::test]
fn a_sent_video_opens_from_here_or_says_it_is_gone(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
    let origin = f.home.path().join("clip.mp4");
    std::fs::write(&origin, b"video").unwrap();
    let video = chasm_model::Attachment::Video {
        path: "/srv/pastes/1/clip.mp4".into(),
        bytes: 5,
        duration_ms: None,
        poster: None,
        origin: Some(origin.display().to_string()),
    };
    f.chat
        .read_with(cx, |chat, cx| assert!(chat.has_file(&video, cx)));
    std::fs::remove_file(&origin).unwrap();
    f.chat.update(cx, |chat, cx| {
        assert!(!chat.has_file(&video, cx));
        chat.open_file(&video, cx)
    });
    let notice = f.notice(cx).unwrap();
    assert!(
        notice.contains("clip.mp4 isn't on this machine"),
        "{notice}"
    );
}

#[gpui::test]
fn an_own_answer_names_its_image_where_the_server_has_it(cx: &mut TestAppContext) {
    let (f, cx) = fixture(asking(&[(2, false)]), cx);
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
    cx.run_until_parked();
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
    cx.run_until_parked();
    let id = chasm_core::attachments::id_of(&png(1));
    assert_eq!(
        answer(cx),
        Some(format!("/home/dev/.chasm/stable/attachments/{id}"))
    );
}

#[gpui::test]
fn a_sent_image_shows_while_this_machine_has_it(cx: &mut TestAppContext) {
    let (f, cx) = fixture(live(1, ""), cx);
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
}
