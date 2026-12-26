//! The files of a server's worktree, whose chasmd a fake is.

use crate::changes::file_mode::MenuPick;
use std::sync::Arc;

use super::*;
use crate::hosts::{HostRegistry, ServerId, ServerRecord};
use crate::remote_ports::tests::FakeForwards;

struct Fixture {
    view: Entity<ChangesView>,
    hub: Entity<SyncHub>,
    server: Arc<FakeForwards>,
}

/// The panel on the worktree at `root` on a server.
fn fixture<'a>(
    root: &std::path::Path,
    cx: &'a mut TestAppContext,
) -> (Fixture, &'a mut VisualTestContext) {
    let id = ServerId::parse("srv").unwrap();
    let server = Arc::new(FakeForwards::default());
    let handle = cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        init(cx);
        let registry = HostRegistry::init_offline(cx);
        registry.update(cx, |r, cx| {
            let record = ServerRecord::new(id.clone(), "build-box", "dev@build", "store", "stable");
            let handle = r.attach_remote_offline(record, cx).unwrap();
            r.set_forwards(&id, server.clone());
            handle
        })
    });
    let hub = handle.hub().clone();
    let (view, cx) = cx.add_window_view(|_, cx| ChangesView::new_for_host(handle, cx));
    cx.simulate_resize(gpui::size(px(900.), px(1000.)));
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: root.to_str().unwrap().into(),
    };
    view.update(cx, |view, cx| view.set_target(Some(worktree), None, cx));
    cx.run_until_parked();
    (Fixture { view, hub, server }, cx)
}

impl Fixture {
    /// What the panel shows: a file's first line, or why it shows none.
    fn shown(&self, cx: &mut VisualTestContext) -> String {
        self.server.tell(&self.hub, cx);
        self.view.read_with(cx, |view, _| {
            let viewing = view.viewing.as_ref().expect("a file shows");
            if let Some(picture) = &viewing.picture {
                return match &picture.read {
                    Some(Ok(_)) => picture.header().unwrap(),
                    Some(Err(why)) => why.to_string(),
                    None => "reading".into(),
                };
            }
            match &viewing.patch {
                Some(Patch::Ready { prepared, .. }) => {
                    review::line(prepared, 0).unwrap().text.to_owned()
                }
                Some(Patch::Note(why)) => why.clone(),
                None => "reading".into(),
            }
        })
    }

    /// The same, after the next look at the server.
    fn later(&self, cx: &mut VisualTestContext) -> String {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        self.shown(cx)
    }
}

#[gpui::test]
fn a_servers_file_shows_as_it_is_there(cx: &mut TestAppContext) {
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("a.txt"), "this machine's").unwrap();
    std::fs::write(here.path().join("only-here.txt"), "this machine's").unwrap();
    let (it, cx) = fixture(here.path(), cx);
    let at = |name: &str| here.path().join(name);
    let serve = |name: &str, text: &str, ms| {
        it.server
            .serve(at(name).to_str().unwrap(), text.as_bytes(), ms)
    };
    serve("a.txt", "one", 1);

    it.view
        .update(cx, |view, cx| view.open_file("a.txt".into(), None, cx));
    assert_eq!(it.shown(cx), "one");
    // It has nothing for this machine's apps.
    it.view.read_with(cx, |view, cx| {
        let items = view.menu_items(cx);
        let offers = |pick| items.iter().any(|item| item.action == Some(pick));
        assert!(offers(MenuPick::CopyAbsolute));
        assert!(!offers(MenuPick::Reveal) && !offers(MenuPick::OpenExternally));
    });
    serve("a.txt", "two", 2);
    assert_eq!(it.later(cx), "two");
    *it.server.away.lock().unwrap() = true;
    assert_eq!(it.later(cx), "two");
    *it.server.away.lock().unwrap() = false;
    it.server.served.lock().unwrap().clear();
    assert_eq!(it.later(cx), "The file doesn't exist on build-box.");
    serve("a.txt", "back", 3);
    assert_eq!(it.later(cx), "back");

    // By its whole path it is the worktree's too, wherever `..` leads.
    let path = at("sub/../a.txt");
    it.view.update(cx, |view, cx| {
        view.view_local(path, None, cx);
        assert_eq!(view.viewing.as_ref().unwrap().path, "a.txt");
        view.view_local(at("only-here.txt"), None, cx);
    });
    assert_eq!(it.shown(cx), "The file doesn't exist on build-box.");
}

#[gpui::test]
fn a_servers_pictures_and_documents_show(cx: &mut TestAppContext) {
    let here = tempfile::tempdir().unwrap();
    let (it, cx) = fixture(here.path(), cx);
    let at = |name: &str| here.path().join(name).to_str().unwrap().to_owned();
    let mut png = std::io::Cursor::new(Vec::new());
    (image::RgbImage::from_pixel(4, 3, image::Rgb([1, 8, 7])))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    it.server.serve(&at("shot.png"), png.get_ref(), 1);
    it.server.serve(
        &at("docs/a.md"),
        b"# A\n\n![shot](../shot.png) [b](b.md)",
        1,
    );
    it.server.serve(&at("docs/b.md"), b"B", 1);
    let open = |name: &str, cx: &mut VisualTestContext| {
        it.view
            .update(cx, |view, cx| view.open_file(name.into(), None, cx));
        it.shown(cx)
    };
    assert!(open("shot.png", cx).starts_with("4×3"));
    assert_eq!(
        open("clip.mp4", cx),
        "Chasm can't show a file of this kind from a server."
    );

    open("docs/a.md", cx);
    it.server.tell(&it.hub, cx);
    let style = it
        .view
        .read_with(cx, |view, _| view.rendered().unwrap().style().clone());
    assert!(cx.debug_bounds("file-image").is_some());
    let link = style.explicit_link.as_ref().unwrap()("b.md");
    let Some(chasm_ui::inline_text::Link::Action(link)) = link else {
        panic!("no link");
    };
    cx.update(|window, cx| (link.open)(window, cx));
    it.view.read_with(cx, |view, _| {
        assert_eq!(view.viewing.as_ref().unwrap().path, "docs/b.md");
    });
}
