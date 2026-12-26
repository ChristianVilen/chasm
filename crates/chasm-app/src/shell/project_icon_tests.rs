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
    cx.run_until_parked();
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
fn an_icon_stays_until_it_is_read_at_the_new_size(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (vector, bitmap) = (dir.path().join("icon.svg"), dir.path().join("icon.png"));
    svg(&vector, 32, "red");
    image::RgbaImage::from_pixel(256, 256, image::Rgba([255, 0, 0, 255]))
        .save(&bitmap)
        .unwrap();
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    for (seq, path) in [vector, bitmap].iter().enumerate() {
        load(cx, seq as u64, &[image(path, 0)]);
        let (old, _) = painted(&shell, cx);

        step(&shell, true, cx);
        assert!(Arc::ptr_eq(&painted(&shell, cx).0, &old));

        cx.run_until_parked();
        let (new, _) = painted(&shell, cx);
        assert!(new.size(0).width > old.size(0).width);
        assert!(on_gpu(&new, cx) && !on_gpu(&old, cx));
        assert_eq!(reads(&shell, cx), 1);
        step(&shell, false, cx);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn quick_steps_keep_the_last_image_that_was_ready(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    svg(&path, 32, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    load(cx, 0, &[image(&path, 0)]);
    let mut seen = vec![painted(&shell, cx).0];
    for larger in [true, false] {
        let ready = seen.last().unwrap().clone();
        for _ in 0..3 {
            step(&shell, larger, cx);
            assert!(Arc::ptr_eq(&painted(&shell, cx).0, &ready));
            // The one drawn and the one awaited, none for a size passed.
            assert_eq!(reads(&shell, cx), 2);
        }
        cx.run_until_parked();
        let (now, _) = painted(&shell, cx);
        assert!(!Arc::ptr_eq(&now, &ready));
        seen.push(now);
    }
    // Another display's scale and `ui.project_icon_size` go the same way.
    let ready = seen.last().unwrap().clone();
    let window = cx.update(|window, _| window.window_handle());
    cx.cx.simulate_window_scale_factor_change(window, 3.);
    assert!(Arc::ptr_eq(&painted(&shell, cx).0, &ready));
    assert_eq!(reads(&shell, cx), 2);
    shell.update(cx, |s, cx| {
        s.project_icons.set_side(24);
        cx.notify();
    });
    let Shown::Image { image, .. } = shown(&shell, cx) else {
        panic!("no image");
    };
    assert!(Arc::ptr_eq(&image, &ready));
}

#[gpui::test]
fn images_replaced_leave_the_gpu(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    svg(&path, 32, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    load(cx, 0, &[image(&path, 0)]);
    let mut seen = vec![painted(&shell, cx).0];
    for larger in [true, true, true, false, false, false, false] {
        step(&shell, larger, cx);
        cx.run_until_parked();
        seen.push(painted(&shell, cx).0);
    }
    let last = seen.pop().unwrap();
    assert!(on_gpu(&last, cx));
    for (at, image) in seen.iter().enumerate() {
        assert!(!on_gpu(image, cx), "image {at} of {}", seen.len());
    }
    assert_eq!(reads(&shell, cx), 1);
}

#[gpui::test]
fn a_theme_change_keeps_the_icon_on_the_plate_it_needs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (black, white) = (dir.path().join("logo.svg"), dir.path().join("dark.svg"));
    svg(&black, 32, "#111");
    svg(&white, 32, "white");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    cx.update(|_, cx| chasm_ui::theme::set_system_dark(false, cx));
    let logo = ProjectImage {
        dark: Some(white.to_string_lossy().into_owned()),
        ..image(&black, 0)
    };
    load(cx, 0, &[logo]);
    let (light, plate) = painted(&shell, cx);
    assert!(!plate);

    cx.update(|_, cx| chasm_ui::theme::set_system_dark(true, cx));
    // The black logo still, which the dark sidebar would hide.
    let (held, plate) = painted(&shell, cx);
    assert!(Arc::ptr_eq(&held, &light) && plate);

    cx.run_until_parked();
    let (dark, plate) = painted(&shell, cx);
    assert!(!Arc::ptr_eq(&dark, &light) && !plate);
    assert!(!on_gpu(&light, cx));
}

#[gpui::test]
fn a_file_saved_again_keeps_the_icon_until_it_is_read(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    svg(&path, 32, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    load(cx, 0, &[image(&path, 1)]);
    let (old, _) = painted(&shell, cx);
    let resave = |modified_ms: i64, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            let model = Rc::make_mut(&mut s.model);
            model.projects[0].images = vec![image(&path, modified_ms)];
            s.sidebar_rev += 1;
            cx.notify();
        });
    };

    svg(&path, 32, "blue");
    resave(2, cx);
    assert!(Arc::ptr_eq(&painted(&shell, cx).0, &old));
    cx.run_until_parked();
    let (blue, _) = painted(&shell, cx);
    assert!(!Arc::ptr_eq(&blue, &old) && !on_gpu(&old, cx));

    // No image any more: the picture goes once that is known.
    std::fs::write(&path, "text").unwrap();
    resave(3, cx);
    assert!(Arc::ptr_eq(&painted(&shell, cx).0, &blue));
    cx.run_until_parked();
    assert_eq!(shown(&shell, cx), Shown::Letter);
    assert!(!on_gpu(&blue, cx));
}

#[gpui::test]
fn a_letter_stays_while_images_unfit_for_an_icon_are_read_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wordmark.svg");
    svg(&path, 320, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    load(cx, 0, &[image(&path, 0)]);
    assert_eq!(shown(&shell, cx), Shown::Letter);
    step(&shell, true, cx);
    assert_eq!(shown(&shell, cx), Shown::Letter);
}

#[gpui::test]
fn the_icon_menu_keeps_its_pictures_as_the_size_changes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["wordmark.svg", "icon.svg"].map(|name| dir.path().join(name));
    svg(&paths[0], 320, "red");
    svg(&paths[1], 32, "red");
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    load(cx, 0, &[image(&paths[0], 0), image(&paths[1], 0)]);
    shell.update(cx, |s, cx| {
        s.project_icons.choose(project());
        s.open_menu_at(MenuTarget::Icon(project()), Default::default(), cx);
    });
    cx.run_until_parked();
    let menu = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            let items = s.menu_items(s.menu.as_ref().expect("open"), cx).unwrap();
            let pictures: Vec<_> = (items.iter())
                .filter_map(|item| Some(item.picture.as_ref()?.image.clone()))
                .collect();
            let details: Vec<_> = items.iter().map(|item| item.detail.clone()).collect();
            (pictures, details)
        })
    };
    let (old, details) = menu(cx);
    assert_eq!(old.len(), 2);

    step(&shell, true, cx);
    let (held, held_details) = menu(cx);
    assert_eq!(held_details, details);
    assert_eq!(held.len(), 2);
    assert!(old.iter().zip(&held).all(|(a, b)| Arc::ptr_eq(a, b)));

    cx.run_until_parked();
    let (new, new_details) = menu(cx);
    assert_eq!(new_details, details);
    for (old, new) in old.iter().zip(&new) {
        assert!(!Arc::ptr_eq(old, new));
        assert!(on_gpu(new, cx) && !on_gpu(old, cx));
    }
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
    let (w, cx) = super::server_ports::tests::window(0, cx);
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
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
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
    let (w, cx) = super::server_ports::tests::window(0, cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drawn.svg");
    svg(&path, 32, "red");
    let send = |cx: &mut VisualTestContext| {
        let sent = w
            .shell
            .update(cx, |s, cx| s.on_its_machine(path.clone(), cx));
        cx.run_until_parked();
        futures_lite::future::block_on(sent)
    };
    assert_eq!(send(cx), Ok("/srv/pastes/1/drawn.svg".into()));

    *w.forwards.refuses.lock().unwrap() = Some(|| std::io::Error::other("disk full").into());
    let why = "drawn.svg didn't reach build-box: disk full";
    assert_eq!(send(cx), Err(why.into()));
    w.shell
        .update(cx, |_, cx| super::projects::failed(why.into(), cx));
    cx.run_until_parked();
    assert_eq!(w.said(cx), [why]);
}
