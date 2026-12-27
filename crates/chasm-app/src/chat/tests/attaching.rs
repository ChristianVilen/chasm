use std::time::Duration;

use attachments::Pending;
use attachments::importing::{GRACE, preview};
use chasm_model::Attachment;
use gpui::{Bounds, Modifiers, Pixels, Task};

use super::*;

/// How long the files of [`slow`] take.
const SLOW: Duration = Duration::from_secs(1);

fn image(paths: &chasm_core::channel::ChannelPaths, shade: u8) -> Attachment {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(40, 30, image::Rgba([shade, 90, 200, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    attachments::import(paths, Pending::Image { bytes, name: None }).unwrap()
}

/// Attaches `made` to the draft once `after` has passed.
fn attach(made: Result<Attachment, String>, after: Duration, cx: &mut VisualTestContext) {
    let timer = cx.executor().timer(after);
    let task: Task<_> = cx.executor().spawn(async move {
        timer.await;
        vec![made]
    });
    let actions = cx.update(|_, cx| Actions::global(cx));
    actions.update(cx, |a, cx| a.queue_import(session(1), None, task, cx));
    cx.run_until_parked();
}

fn pass(time: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

/// Where the transcript ends, which moves as the composer changes height.
fn foot(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Pixels {
    chat.read_with(cx, |chat, _| chat.list.viewport_bounds().bottom())
}

fn tile(id: &'static str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(id)
}

#[gpui::test]
fn the_composer_takes_its_height_once(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let bare = foot(&chat, cx);
    for (n, made) in [
        image(&paths, 1),
        attachments::import(&paths, Pending::Text("one\ntwo".into())).unwrap(),
        Attachment::Video {
            path: "/tmp/clip.mp4".into(),
            bytes: 10,
            duration_ms: None,
            origin: None,
            poster: match image(&paths, 2) {
                Attachment::Image { blob, .. } => Some(chasm_model::Poster {
                    blob,
                    width: 40,
                    height: 30,
                }),
                _ => None,
            },
        },
    ]
    .into_iter()
    .enumerate()
    {
        attach(Ok(made), SLOW, cx);
        assert_eq!(foot(&chat, cx), bare, "{n}: nothing before it is due");
        assert_eq!(tile("attachment-waiting-0", cx), None);
        pass(GRACE, cx);
        let waiting = tile("attachment-waiting-0", cx).expect("an empty tile");
        let raised = foot(&chat, cx);
        assert!(raised < bare);
        pass(SLOW, cx);
        assert_eq!(tile("attachment-waiting-0", cx), None);
        assert_eq!(tile("attachment-0", cx), Some(waiting), "{n}");
        assert_eq!(foot(&chat, cx), raised, "{n}");
        chat.update(cx, |chat, cx| {
            let made = chat.on_screen(cx)[0].clone();
            chat.detach(&made, cx)
        });
        cx.run_until_parked();
        assert_eq!(foot(&chat, cx), bare);
    }
}

/// Without the clock moving, the picture is there with the tile.
#[gpui::test]
fn a_quick_file_shows_no_empty_tile(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let files = (1..4).map(|n| {
        let Attachment::Image { blob, .. } = image(&paths, n) else {
            unreachable!()
        };
        Pending::ImageFile(chasm_core::attachments::path(&paths, blob.as_str()))
    });
    let files = files.collect();
    let actions = cx.update(|_, cx| Actions::global(cx));
    actions.update(cx, |a, cx| a.import(session(1), files, cx));
    cx.run_until_parked();
    let made = chips(&chat, cx);
    assert_eq!(made.len(), 3);
    for a in &made {
        assert!(cx.update(|_, cx| preview(a, cx)).is_none(), "not read yet");
    }
    assert!(tile("attachment-2", cx).is_some());
}

#[gpui::test]
fn several_keep_the_order_they_came_in(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    let clip = Attachment::Video {
        path: "/tmp/clip.mp4".into(),
        bytes: 10,
        duration_ms: None,
        poster: None,
        origin: None,
    };
    let (slow, quick) = (image(&paths, 1), image(&paths, 2));
    attach(Ok(clip.clone()), Duration::ZERO, cx);
    pass(GRACE, cx);
    let chip = tile("attachment-0", cx).expect("a chip");
    attach(Ok(slow.clone()), SLOW, cx);
    attach(Ok(quick.clone()), Duration::ZERO, cx);
    pass(GRACE, cx);
    // The quick one has its picture, in the place it keeps.
    let first = tile("attachment-waiting-0", cx).expect("the slow one's");
    let second = tile("attachment-1", cx).expect("the quick one's");
    assert!(first.right() < second.left());
    assert!(second.right() < tile("attachment-2", cx).expect("the chip").left());
    assert!(chip.size.height < first.size.height);
    assert_eq!(chips(&chat, cx), std::slice::from_ref(&clip));
    pass(SLOW, cx);
    assert_eq!(chips(&chat, cx), [clip, slow, quick]);
    assert_eq!(tile("attachment-0", cx), Some(first));
    assert_eq!(tile("attachment-1", cx), Some(second));
}

#[gpui::test]
fn a_file_that_fails_takes_its_tile_with_it(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, _paths) = store(cx);
    let bare = foot(&chat, cx);
    attach(Err("no such file".into()), SLOW, cx);
    pass(GRACE, cx);
    assert!(tile("attachment-waiting-0", cx).is_some());
    pass(SLOW, cx);
    assert_eq!(tile("attachment-waiting-0", cx), None);
    let notice = cx.update(|_, cx| {
        let actions = Actions::global(cx);
        actions.read(cx).notice(session(1)).map(str::to_owned)
    });
    assert_eq!(
        notice.as_deref(),
        Some("Couldn't attach that: no such file")
    );
    // The notice is over the composer, whose own height is back.
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, cx| a.dismiss_notice(session(1), cx));
    });
    cx.run_until_parked();
    assert_eq!(foot(&chat, cx), bare);
}

#[gpui::test]
fn a_file_on_its_way_can_be_removed_and_holds_the_prompt(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let (_home, paths) = store(cx);
    cx.simulate_input("look");
    attach(Ok(image(&paths, 1)), SLOW, cx);
    pass(GRACE, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 0, "it waits for its attachment");
    let remove = tile("attachment-remove-0", cx).expect("its ×").center();
    cx.simulate_mouse_move(remove, None, Modifiers::none());
    cx.simulate_click(remove, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tile("attachment-waiting-0", cx), None);
    pass(SLOW, cx);
    assert!(chips(&chat, cx).is_empty());
    chat.read_with(cx, |chat, cx| assert!(!chat.composer_importing(cx)));
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1);
}

/// A form's own answer shows its files as the draft does.
#[gpui::test]
fn an_answer_s_files_show_as_tiles_too(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    let (_home, paths) = store(cx);
    let bare = foot(&chat, cx);
    let batch = chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 0).imports.begin(1));
    chat.update(cx, |chat, cx| {
        let imports = &mut chat.own_mut(&ask_id(), 0).imports;
        imports.step(batch, attachments::importing::Step::Due);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(tile("attachment-waiting-0", cx).is_some());
    assert!(foot(&chat, cx) < bare);
    chat.update(cx, |chat, _| {
        chat.own_mut(&ask_id(), 0).imports = Default::default()
    });
    let Attachment::Image { blob, .. } = image(&paths, 1) else {
        unreachable!()
    };
    let file = Pending::ImageFile(chasm_core::attachments::path(&paths, blob.as_str()));
    chat.update(cx, |chat, cx| {
        chat.attach_to_own(ask_id(), 0, vec![file], cx)
    });
    cx.run_until_parked();
    assert!(tile("attachment-0", cx).is_some());
    chat.read_with(cx, |chat, _| {
        let own = &chat.forms[&ask_id()].own[0];
        assert_eq!((own.attachments.len(), own.imports.is_empty()), (1, true));
    });
}
