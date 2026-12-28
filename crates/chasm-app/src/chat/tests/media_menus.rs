//! The menus of the videos, files and pictures a chat shows.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use chasm_model::Attachment;

use super::remote_files::{fixture_with, png};
use super::*;
use crate::file_actions::{FileMenuRequested, ImageMenuRequested};
use crate::open_in::REVEAL;
use crate::sidebar::menu::{file_menu, image_menu};

/// What each menu asked for offers, with why an item is off.
type Menus = Rc<RefCell<Vec<Vec<String>>>>;

fn menus(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Menus {
    fn offers<A>(items: Vec<chasm_ui::menu::MenuItem<A>>) -> Vec<String> {
        (items.iter())
            .filter(|i| i.action.is_some())
            .map(|i| match &i.detail {
                Some(why) if !i.enabled => format!("{} ({why})", i.label),
                _ => i.label.to_string(),
            })
            .collect()
    }
    let menus = Menus::default();
    let (files, images) = (menus.clone(), menus.clone());
    cx.update(|_, cx| {
        cx.subscribe(chat, move |_, asked: &FileMenuRequested, _| {
            files
                .borrow_mut()
                .push(offers(file_menu(&asked.file, None)));
        })
        .detach();
        cx.subscribe(chat, move |_, asked: &ImageMenuRequested, _| {
            let items = image_menu(&asked.image, &asked.source, None);
            images.borrow_mut().push(offers(items));
        })
        .detach();
    });
    menus
}

fn right_click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
}

fn prompt(attachments: Vec<Attachment>) -> chasm_protocol::TimelineRow {
    let mut row = reply(0, "", ItemStatus::Complete);
    row.item.body = ItemBody::UserMessage {
        text: "look".into(),
        attachments,
        action: None,
        source: None,
        steers: None,
    };
    row
}

fn video(path: &Path, origin: Option<&Path>) -> Attachment {
    Attachment::Video {
        path: path.display().to_string(),
        bytes: 5,
        duration_ms: None,
        poster: None,
        origin: origin.map(|p| p.display().to_string()),
    }
}

#[gpui::test]
fn a_video_a_reply_shows_has_its_file_s_menu(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mp4");
    std::fs::write(&clip, b"video").unwrap();
    let text = format!("Look:\n\n![The run]({})", clip.display());
    let rows = vec![reply(1, &text, ItemStatus::Complete)];
    let (chat, mut cx) = transcript(cx, live(1, ""), rows);
    let cx = &mut cx;
    chat.update(cx, |chat, cx| {
        let cwd = dir.path().display().to_string();
        chat.facts = Some(facts(chasm_model::Harness::Claude, cwd));
        chat.style_links(false, cx);
    });
    find::tests::frames(cx);
    let menus = menus(&chat, cx);
    right_click("markdown-video", cx);
    assert_eq!(menus.take(), [["Copy path", REVEAL]]);
    assert!(chat.read_with(cx, |c, _| c.link_menu.is_none()));
    assert_eq!(cx.platform().opened_url(), None, "it doesn't play");

    std::fs::remove_file(&clip).unwrap();
    right_click("markdown-video", cx);
    let gone = format!("{REVEAL} (missing)");
    assert_eq!(menus.take(), [["Copy path", gone.as_str()]]);
}

#[gpui::test]
fn what_the_user_sent_has_a_menu(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("dev-attach").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), 501);
    let clip = home.path().join("clip.mp4");
    std::fs::write(&clip, b"video").unwrap();
    let bytes = png(1);
    let shot = attachments::Pending::Image { bytes, name: None };
    let shot = attachments::import(&paths, shot).unwrap();
    let sent = vec![video(&clip, None), shot.clone()];
    let (chat, mut cx) = transcript(cx, live(1, ""), vec![prompt(sent)]);
    let cx = &mut cx;
    let stored = cx.update(|_, cx| {
        attachments::init(paths, cx);
        attachments::images::stored(&shot, cx).unwrap()
    });
    find::tests::frames(cx);
    let menus = menus(&chat, cx);
    right_click("sent-file-0", cx);
    right_click("sent-image-1", cx);
    assert_eq!(
        menus.take(),
        [["Copy path", REVEAL], ["Copy Image", REVEAL]]
    );
    std::fs::remove_file(&stored).unwrap();
    right_click("sent-image-1", cx);
    let gone = format!("{REVEAL} (missing)");
    assert_eq!(menus.take(), [["Copy Image", gone.as_str()]]);
}

/// A file copied to a server is the one here it was copied from while that
/// is as it was, and else the server's.
#[gpui::test]
fn what_went_to_a_server_is_the_file_it_came_from(cx: &mut TestAppContext) {
    let here = tempfile::tempdir().unwrap();
    let clip = here.path().join("clip.mp4");
    let notes = here.path().join("notes.pdf");
    std::fs::write(&clip, b"video").unwrap();
    std::fs::write(&notes, b"notes").unwrap();
    let sent = vec![
        video(Path::new("/srv/pastes/1/clip.mp4"), Some(&clip)),
        Attachment::File {
            path: "/srv/pastes/2/notes.pdf".into(),
            bytes: 5,
            origin: Some(notes.display().to_string()),
        },
    ];
    let (it, mut cx) = fixture_with(live(1, ""), vec![prompt(sent)], cx);
    let cx = &mut cx;
    find::tests::frames(cx);
    let asked = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let asked = asked.clone();
        cx.subscribe(&it.chat, move |_, menu: &FileMenuRequested, _| {
            asked.borrow_mut().push(menu.file.absolute());
        })
        .detach();
    });
    let menus = menus(&it.chat, cx);
    right_click("sent-file-0", cx);
    right_click("sent-file-1", cx);
    let shown = |path: &Path| path.display().to_string();
    assert_eq!(asked.take(), [shown(&clip), shown(&notes)]);
    assert_eq!(menus.take()[0], ["Copy path", REVEAL]);

    std::fs::remove_file(&notes).unwrap();
    right_click("sent-file-1", cx);
    assert_eq!(asked.take(), ["/srv/pastes/2/notes.pdf"]);
    let remote = format!("{REVEAL} (remote)");
    assert_eq!(
        menus.take(),
        [["Copy remote path", "Open in editor", remote.as_str()]]
    );
}
