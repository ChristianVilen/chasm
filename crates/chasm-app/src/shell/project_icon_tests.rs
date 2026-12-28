//! Projects' icons frame by frame, as what they are read for changes. The
//! reads run only while a test parks, so each frame before that is one a
//! slow read leaves on screen.

use std::path::Path;
use std::sync::Arc;

use chasm_protocol::{ProjectIcon, ProjectImage, Row};
use gpui::{RenderImage, TestAppContext, VisualTestContext};

use super::sidebar_toggle::tests::load_rows_of;
use super::sidebar_view::tests::{mount, rows};
use super::*;
use crate::sidebar::project_icon::Shown;

const ICON: &str = "project-icon-p";

fn project() -> ProjectId {
    ProjectId("p".into())
}

fn svg(path: &Path, width: u32, fill: &str) {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"32\">\
         <rect width=\"{width}\" height=\"32\" fill=\"{fill}\"/></svg>"
    );
    std::fs::write(path, svg).unwrap();
}

fn image(path: &Path, modified_ms: i64) -> ProjectImage {
    ProjectImage {
        path: path.to_string_lossy().into_owned(),
        dark: None,
        modified_ms,
    }
}

/// Loads the project with `images` and waits for its icon.
fn load(cx: &mut VisualTestContext, seq: u64, images: &[ProjectImage]) {
    send(cx, seq, images, None);
    // One frame asks for the icon, the next draws it.
    for _ in 0..2 {
        cx.run_until_parked_with_frame();
    }
}

fn send(cx: &mut VisualTestContext, seq: u64, images: &[ProjectImage], icon: Option<ProjectIcon>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    send_to(&hub, cx, seq, images, icon);
}

fn send_to(
    hub: &Entity<SyncHub>,
    cx: &mut VisualTestContext,
    seq: u64,
    images: &[ProjectImage],
    icon: Option<ProjectIcon>,
) {
    let config = super::tests::theme_app_config(
        chasm_config::ThemeSetting::System,
        chasm_config::Ui::DEFAULT_LIGHT_THEME,
        chasm_config::Ui::DEFAULT_DARK_THEME,
    );
    let mut rows = rows(1, 0);
    for row in &mut rows {
        if let Row::Project(p) = row {
            p.images = images.to_vec();
            p.icon = icon.clone();
        }
    }
    load_rows_of(hub, cx, seq, "{}", Some(config), rows);
}

/// Steps the text size, which draws one frame.
fn step(shell: &Entity<Shell>, larger: bool, cx: &mut VisualTestContext) {
    let zoom = cx.update(|_, cx| chasm_ui::theme::zoom(cx));
    shell.update(cx, |s, cx| s.step_text_size(Some(larger), cx));
    assert_ne!(cx.update(|_, cx| chasm_ui::theme::zoom(cx)), zoom);
}

fn shown(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Shown {
    shell.read_with(cx, |s, _| s.project_icons.drawn(&project()))
}

/// The image a frame drawn now paints for the icon, in a slot of the size
/// the text has, and whether it has a plate. Nothing is read meanwhile.
#[track_caller]
fn painted(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Arc<RenderImage>, bool) {
    let Shown::Image { image, plate } = shown(shell, cx) else {
        panic!("no image: {:?}", shown(shell, cx));
    };
    let slot = cx.debug_bounds(ICON).expect("a slot");
    cx.update(|window, cx| {
        let side = style::r(chasm_config::Ui::DEFAULT_PROJECT_ICON_SIZE.into());
        // Laid out in whole device pixels.
        let off = slot.size.width - side.to_pixels(window.rem_size());
        assert!(off.abs() < gpui::px(0.5), "{off} off");
        // Only painting puts it back.
        window.drop_image(image.clone()).unwrap();
        window.refresh();
        window.draw(cx).clear(cx);
        assert!(window.has_image_atlas_entry(&image));
        let slot = slot.scale(window.scale_factor());
        let strong = gpui::Background::from(style::strong());
        let quads = window.painted_quads();
        let plates = (quads.iter())
            .filter(|quad| slot.contains(&quad.bounds.center()) && quad.background == strong);
        assert_eq!(plates.count(), usize::from(plate));
    });
    (image, plate)
}

fn reads(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> usize {
    shell.read_with(cx, |s, _| s.project_icons.reads())
}

fn on_gpu(image: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(image))
}

#[gpui::test]
fn images_replaced_leave_the_gpu(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    svg(&path, 32, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, mut cx) = mount(cx);
    let cx = &mut cx;
    load(cx, 0, &[image(&path, 0)]);
    let mut seen = vec![painted(&shell, cx).0];
    for larger in [true, true, true, false, false, false, false] {
        step(&shell, larger, cx);
        for _ in 0..2 {
            cx.run_until_parked_with_frame();
        }
        seen.push(painted(&shell, cx).0);
    }
    let last = seen.pop().unwrap();
    assert!(on_gpu(&last, cx));
    for (at, image) in seen.iter().enumerate() {
        assert!(!on_gpu(image, cx), "image {at} of {}", seen.len());
    }
    assert_eq!(reads(&shell, cx), 1);
}

/// The colour of the middle of `project`'s icon, blue first.
fn middle(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> [u8; 3] {
    let Shown::Image { image, .. } = shown(shell, cx) else {
        panic!("no image: {:?}", shown(shell, cx));
    };
    let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
    let size = image.size(0);
    let [b, g, r, _] = pixels[(size.width.0 * (size.height.0 / 2) + size.width.0 / 2) as usize];
    [b, g, r]
}

#[gpui::test]
fn a_servers_project_has_its_image_from_there(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let (w, mut cx) = super::server_ports::tests::window(0, cx);
    let cx = &mut cx;
    let hub = w.shell.read_with(cx, |s, _| s.hub.clone());
    let dir = tempfile::tempdir().unwrap();
    // This machine has another file at the same path.
    let path = dir.path().join("icon.svg");
    let serve = |fill: &str, at: i64| {
        svg(&path, 32, fill);
        let there = std::fs::read(&path).unwrap();
        w.forwards.serve(path.to_str().unwrap(), &there, at);
        svg(&path, 32, "#0f0");
    };
    serve("#f00", 1);
    *w.forwards.away.lock().unwrap() = true;
    send_to(&hub, cx, 0, &[image(&path, 1)], None);
    w.forwards.tell(&hub, cx);
    assert_eq!(shown(&w.shell, cx), Shown::Letter);

    // Once the server answers again.
    *w.forwards.away.lock().unwrap() = false;
    cx.advance_clock(std::time::Duration::from_secs(6));
    w.forwards.tell(&hub, cx);
    assert_eq!(middle(&w.shell, cx), [0, 0, 255]);

    serve("#00f", 2);
    w.shell.update(cx, |s, cx| {
        let model = Rc::make_mut(&mut s.model);
        model.projects[0].images = vec![image(&path, 2)];
        s.sidebar_rev += 1;
        cx.notify();
    });
    assert_eq!(middle(&w.shell, cx), [0, 0, 255], "until it is read");
    w.forwards.tell(&hub, cx);
    assert_eq!(middle(&w.shell, cx), [255, 0, 0]);

    // The images to choose from show too.
    w.shell.update(cx, |s, cx| {
        s.project_icons.choose(project());
        cx.notify();
    });
    w.forwards.tell(&hub, cx);
    w.shell.read_with(cx, |s, _| {
        assert!(s.project_icons.picture(&image(&path, 2)).is_some());
    });
}

#[gpui::test]
fn a_file_of_this_machine_goes_to_the_server_it_is_an_icon_on(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let (w, mut cx) = super::server_ports::tests::window(0, cx);
    let cx = &mut cx;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drawn.svg");
    svg(&path, 32, "red");
    let send = |cx: &mut VisualTestContext| {
        let sent = w
            .shell
            .update(cx, |s, cx| s.on_its_machine(path.clone(), cx));
        cx.run_until_parked_with_frame();
        futures_lite::future::block_on(sent)
    };
    assert_eq!(send(cx), Ok("/srv/pastes/1/drawn.svg".into()));

    *w.forwards.refuses.lock().unwrap() = Some(|| std::io::Error::other("disk full").into());
    let why = "drawn.svg didn't reach build-box: disk full";
    assert_eq!(send(cx), Err(why.into()));
    w.shell
        .update(cx, |_, cx| super::projects::failed(why.into(), cx));
    cx.run_until_parked_with_frame();
    assert_eq!(w.said(cx), [why]);
}
