//! Projects' icons: an image from the repository where it has one that
//! reads at an icon's size, else the first letter of the project's name.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use chasm_protocol::{ProjectIcon, ProjectId, ProjectImage, ProjectKind};
use chasm_ui::menu::Picture;
use gpui::{
    App, Context, Div, ObjectFit, RenderImage, Rgba, SharedString, SvgRenderer, Task, Window, div,
    img, prelude::*,
};

use super::model::{ProjectGroup, SidebarModel};
use crate::chat::attachments::images::local as local_image;
use crate::icons::{Icon, icon};
use crate::shell::Shell;
use crate::style::{self, Typed as _};

/// An icon's side.
pub(super) const SIDE: f32 = 18.;
/// The largest file read.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// How many times longer than its other side an image's longest may be.
/// Wordmarks, longer still, can't be read at an icon's size.
const MAX_ASPECT: f32 = 1.6;

/// What stands for a project.
#[derive(Clone, Debug)]
pub enum Shown {
    Image {
        image: Arc<RenderImage>,
        /// Whether it is lost against the sidebar without a plate behind it.
        plate: bool,
    },
    /// Its image is still being read.
    Reading,
    Letter,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Image { image, plate }, Self::Image { image: i, plate: p }) => {
                Arc::ptr_eq(image, i) && plate == p
            }
            (Self::Reading, Self::Reading) | (Self::Letter, Self::Letter) => true,
            _ => false,
        }
    }
}

/// The images that stand for projects; one that isn't here has its letter.
pub type Icons = Rc<BTreeMap<ProjectId, Shown>>;

/// A read of a file: scaling a bitmap as it is drawn would leave thin lines
/// jagged, so each size is read apart.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FileKey {
    path: String,
    /// When it or its counterpart last changed.
    modified_ms: i64,
    /// An icon's side on screen, in pixels.
    pixels: u32,
}

impl FileKey {
    fn of(image: &ProjectImage, dark: bool, pixels: u32) -> Self {
        let path = image.dark.as_ref().filter(|_| dark).unwrap_or(&image.path);
        Self {
            path: path.clone(),
            modified_ms: image.modified_ms,
            pixels,
        }
    }
}

/// The image at `path`: the one of `images` it is, with its counterpart,
/// or a file of its own.
fn listed(path: &str, images: &[ProjectImage]) -> ProjectImage {
    let known = (images.iter()).find(|image| image.path == path);
    known.cloned().unwrap_or_else(|| ProjectImage {
        path: path.to_owned(),
        dark: None,
        modified_ms: 0,
    })
}

enum Read {
    Reading {
        _task: Task<()>,
    },
    Ready {
        image: Arc<RenderImage>,
        /// Whether it reads at an icon's size, as a wordmark doesn't.
        fit: bool,
    },
    /// Not an image.
    Failed,
}

/// The images projects' icons show, read in the background.
#[derive(Default)]
pub struct ProjectIcons {
    reads: HashMap<FileKey, Read>,
    shown: Icons,
    /// An icon's side as last drawn, in pixels.
    pixels: u32,
    /// The project whose images are all read, to choose from.
    choosing: Option<ProjectId>,
    /// The sidebar and colour revisions and the icons' size in pixels
    /// `shown` was found from, until a read lands.
    seen: Option<(u64, u64, u32)>,
}

impl ProjectIcons {
    pub fn shown(&self) -> Icons {
        self.shown.clone()
    }

    /// Finds what stands for the projects of `model`, at revision `rev`,
    /// and starts the reads it takes.
    pub fn refresh(
        &mut self,
        model: &SidebarModel,
        rev: u64,
        window: &Window,
        cx: &mut Context<Shell>,
    ) {
        let side = style::r(SIDE).to_pixels(window.rem_size());
        let pixels = (f32::from(side) * window.scale_factor()).ceil() as u32;
        let seen = (rev, chasm_ui::theme::color_revision(cx), pixels);
        if self.seen.replace(seen) == Some(seen) {
            return;
        }
        self.pixels = pixels;
        let dark = chasm_ui::theme::is_dark(cx);
        let mut used = HashSet::new();
        let mut shown = BTreeMap::new();
        for project in &model.projects {
            let icon = match &project.icon {
                Some(ProjectIcon::Letter {}) => Shown::Letter,
                chosen => {
                    let chosen = chosen.as_ref().and_then(|icon| match icon {
                        ProjectIcon::Image { path } => Some(listed(path, &project.images)),
                        ProjectIcon::Letter {} => None,
                    });
                    self.find(chosen, &project.images, dark, pixels, &mut used, cx)
                }
            };
            if icon != Shown::Letter {
                shown.insert(project.id.clone(), icon);
            }
            if self.choosing.as_ref() == Some(&project.id) {
                for image in &project.images {
                    self.read(image, dark, pixels, &mut used, cx);
                }
            }
        }
        if *self.shown != shown {
            self.shown = Rc::new(shown);
        }
        self.reads.retain(|key, read| {
            let keep = used.contains(key);
            if let (false, Read::Ready { image, .. }) = (keep, read) {
                cx.drop_image(image.clone(), None);
            }
            keep
        });
    }

    /// Has all of `project`'s images read, for [`Self::picture`].
    pub fn choose(&mut self, project: ProjectId) {
        self.choosing = Some(project);
        self.seen = None;
    }

    /// `image` for a menu's row, once it is read for an icon.
    pub fn picture(&self, image: &ProjectImage, dark: bool) -> Option<Picture> {
        match self.reads.get(&FileKey::of(image, dark, self.pixels))? {
            Read::Ready { image, .. } => Some(Picture {
                plate: !stands_out(image, style::panel2()),
                image: image.clone(),
            }),
            Read::Reading { .. } | Read::Failed => None,
        }
    }

    /// `chosen`, or the first of `images` fit to be an icon. Later ones are
    /// read only once those before them turn out unfit.
    fn find(
        &mut self,
        chosen: Option<ProjectImage>,
        images: &[ProjectImage],
        dark: bool,
        pixels: u32,
        used: &mut HashSet<FileKey>,
        cx: &mut Context<Shell>,
    ) -> Shown {
        let images = images.iter().map(|image| (image, false));
        for (image, chosen) in chosen.iter().map(|image| (image, true)).chain(images) {
            match self.read(image, dark, pixels, used, cx) {
                Read::Reading { .. } => return Shown::Reading,
                Read::Ready { image, fit } if *fit || chosen => {
                    return Shown::Image {
                        plate: !stands_out(image, style::panel()),
                        image: image.clone(),
                    };
                }
                Read::Ready { .. } | Read::Failed => {}
            }
        }
        Shown::Letter
    }

    /// The read of `image`, started if it hasn't been.
    fn read(
        &mut self,
        image: &ProjectImage,
        dark: bool,
        pixels: u32,
        used: &mut HashSet<FileKey>,
        cx: &mut Context<Shell>,
    ) -> &Read {
        let key = FileKey::of(image, dark, pixels);
        used.insert(key.clone());
        (self.reads.entry(key.clone())).or_insert_with(|| Read::Reading {
            _task: read_file(key, cx),
        })
    }

    fn landed(&mut self, key: FileKey, read: Option<(Arc<RenderImage>, bool)>) {
        let read = read.map_or(Read::Failed, |(image, fit)| Read::Ready { image, fit });
        self.reads.insert(key, read);
        self.seen = None;
    }
}

/// Whether the file at `path` can be a project's icon.
pub fn readable(path: PathBuf, cx: &App) -> Task<bool> {
    let svg = cx.svg_renderer();
    cx.background_spawn(async move { read(&path, 32, &svg).is_some() })
}

fn read_file(key: FileKey, cx: &mut Context<Shell>) -> Task<()> {
    let svg = cx.svg_renderer();
    cx.spawn(async move |shell, cx| {
        let (path, pixels) = (key.path.clone(), key.pixels);
        let read = cx
            .background_spawn(async move { read(Path::new(&path), pixels, &svg) })
            .await;
        let _ = shell.update(cx, |shell, cx| {
            shell.project_icons.landed(key, read);
            cx.notify();
        });
    })
}

/// The image at `path` within `pixels` on each side, and whether it reads
/// at an icon's size.
fn read(path: &Path, pixels: u32, svg: &SvgRenderer) -> Option<(Arc<RenderImage>, bool)> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = std::fs::read(path).ok()?;
    if image::guess_format(&bytes).ok() == Some(image::ImageFormat::Ico) {
        // Its largest image, in a format the reader below takes.
        let icon = image::load_from_memory_with_format(&bytes, image::ImageFormat::Ico).ok()?;
        bytes.clear();
        icon.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .ok()?;
    }
    let read = local_image::read_bytes(bytes, Some((pixels, pixels)), svg)?;
    let (w, h) = (read.natural.0 as f32, read.natural.1 as f32);
    Some((read.image, w.max(h) / w.min(h).max(1.) <= MAX_ASPECT))
}

/// Whether enough of `image` differs in brightness from `background` to
/// make it out.
fn stands_out(image: &RenderImage, background: Rgba) -> bool {
    let Some(bytes) = image.as_bytes(0) else {
        return true;
    };
    let (mut drawn, mut clear) = (0u32, 0u32);
    for &[b, g, r, a] in bytes.as_chunks::<4>().0 {
        // By weight, as thin lines have no opaque pixel at this size.
        let weight = u32::from(a);
        drawn += weight;
        let part = |c: u8| f32::from(c) / 255.;
        let pixel = Rgba {
            r: part(r),
            g: part(g),
            b: part(b),
            a: 1.,
        };
        if chasm_ui::scheme::contrast(pixel, background) >= 1.8 {
            clear += weight;
        }
    }
    clear * 10 >= drawn
}

/// What stands for `project` where it has no image.
fn letter(name: &str) -> SharedString {
    let first = name.chars().find(|c| c.is_alphanumeric());
    first
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
        .into()
}

/// `project`'s icon; `faded` for one with nothing going on.
pub(super) fn project_icon(project: &ProjectGroup, icons: &Icons, faded: bool) -> Div {
    let slot = div()
        .flex_none()
        .size(style::r(SIDE))
        .flex()
        .items_center()
        .justify_center()
        .when(faded, |d| d.opacity(0.6));
    if project.kind == ProjectKind::Home {
        return slot.child(icon(Icon::Home, style::r(16.)).text_color(style::muted()));
    }
    match icons.get(&project.id).unwrap_or(&Shown::Letter) {
        Shown::Image { image, plate } => slot
            .rounded(style::radius::R4)
            .when(*plate, |d| d.p(style::r(2.)).bg(style::strong()))
            .child(
                img(image.clone())
                    .size_full()
                    .rounded(style::radius::R4)
                    .object_fit(ObjectFit::Contain),
            ),
        Shown::Reading => slot,
        Shown::Letter => slot
            .rounded(style::radius::R4)
            .bg(style::sel())
            .ty(style::ty::MICRO)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(style::text2())
            .child(letter(&project.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg() -> SvgRenderer {
        SvgRenderer::new(Arc::new(()))
    }

    fn drawn(width: u32, height: u32, fill: &str) -> (Arc<RenderImage>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.svg");
        let document = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">\
             <rect width=\"{width}\" height=\"{height}\" fill=\"{fill}\"/></svg>"
        );
        std::fs::write(&path, document).unwrap();
        read(&path, 36, &svg()).unwrap()
    }

    #[test]
    fn a_wordmark_is_no_icon() {
        assert!(drawn(32, 32, "red").1);
        assert!(drawn(128, 92, "red").1);
        assert!(!drawn(128, 25, "red").1);
    }

    #[test]
    fn a_windows_icon_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favicon.ico");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 0, 0, 255]))
            .save_with_format(&path, image::ImageFormat::Ico)
            .unwrap();
        assert!(read(&path, 36, &svg()).is_some());
    }

    #[test]
    fn an_image_the_colour_of_the_sidebar_is_lost_on_it() {
        let white = drawn(32, 32, "white").0;
        assert!(stands_out(&white, gpui::rgb(0x191a1e)));
        assert!(!stands_out(&white, gpui::rgb(0xe6e9ef)));
    }

    #[test]
    fn thin_lines_the_colour_of_the_background_are_lost_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logo.svg");
        let document = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"720\" height=\"72\">\
             <rect y=\"30\" width=\"720\" height=\"4\" fill=\"#111\"/></svg>";
        std::fs::write(&path, document).unwrap();
        let line = read(&path, 36, &svg()).unwrap().0;
        assert!(!stands_out(&line, gpui::rgb(0x191a1e)));
        assert!(stands_out(&line, gpui::rgb(0xe6e9ef)));
    }

    #[test]
    fn the_letter_is_the_names_first() {
        assert_eq!(letter("my-blog").as_ref(), "M");
        assert_eq!(letter(".dotfiles").as_ref(), "D");
        assert_eq!(letter("...").as_ref(), "");
    }
}
