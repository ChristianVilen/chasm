//! Projects' icons: an image from the repository where it has one that
//! reads at an icon's size, else the first letter of the project's name.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chasm_protocol::{ProjectIcon, ProjectId, ProjectImage, ProjectKind};
use chasm_ui::menu::Picture;
use gpui::{
    App, AsyncApp, Context, Div, ObjectFit, RenderImage, Rgba, SharedString, SvgRenderer, Task,
    WeakEntity, Window, div, img, prelude::*,
};

use super::model::{ProjectGroup, SidebarModel};
use crate::afterimage::StoredIcon;
use crate::chat::attachments::images::local as local_image;
use crate::hosts::HostId;
use crate::icons::{Icon, icon};
use crate::server_files::{For, ServerFiles, Want};
use crate::shell::Shell;
use crate::style::{self, Typed as _};

/// The side an icon's parts are designed at, which `ui.project_icon_size`
/// scales them from.
const SIDE: f32 = chasm_config::Ui::DEFAULT_PROJECT_ICON_SIZE as f32;
/// The largest file read.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// How many times longer than its other side an image's longest may be.
/// Wordmarks, longer still, can't be read at an icon's size.
const MAX_ASPECT: f32 = 1.6;

/// How long the first frame waits, at most, for the icons read for it.
const PRELOAD: Duration = Duration::from_millis(30);

/// How long after a server didn't answer an image is asked for again, at
/// first and at most.
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(60);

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

/// What a project without a choice shows.
#[derive(Clone, Copy)]
pub enum Automatic<'a> {
    Image(&'a ProjectImage),
    Letter,
    /// Home's house.
    House,
}

/// What the sidebar draws the projects' icons from.
#[derive(Clone, Debug, PartialEq)]
pub struct Icons {
    /// An icon's side, at the design's text size.
    pub side: f32,
    /// The images that stand for projects; one that isn't here has its
    /// letter.
    images: Rc<BTreeMap<ProjectId, Shown>>,
}

impl Default for Icons {
    fn default() -> Self {
        Self {
            side: SIDE,
            images: Rc::default(),
        }
    }
}

/// A read of a file: scaling a bitmap as it is drawn would leave thin lines
/// jagged, so each size is read apart.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FileKey {
    path: String,
    /// When it or its counterpart last changed.
    modified_ms: i64,
    /// The side it is drawn at on screen, in pixels.
    pixels: u32,
    /// Whether the theme is dark, which an SVG's own style can follow.
    dark: bool,
}

impl FileKey {
    fn of(image: &ProjectImage, dark: bool, pixels: u32) -> Self {
        let path = image.dark.as_ref().filter(|_| dark).unwrap_or(&image.path);
        Self {
            path: path.clone(),
            modified_ms: image.modified_ms,
            pixels,
            dark,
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

/// What a project's icon is drawn from.
#[derive(Clone)]
enum Source {
    Image(FileKey),
    Letter,
}

enum Read {
    /// Dropping the task calls the read off unless it is under way.
    Reading { _task: Task<()> },
    Ready {
        image: Arc<RenderImage>,
        /// Whether it reads at an icon's size, as a wordmark doesn't.
        fit: bool,
    },
    /// Not an image.
    Failed,
}

/// A file's image and whether it reads at an icon's size, if it is one.
type Found = Option<(Arc<RenderImage>, bool)>;

/// The images projects' icons show, read in the background.
#[derive(Default)]
pub struct ProjectIcons {
    /// `ui.project_icons`, once the config is known.
    on: Option<bool>,
    reads: HashMap<FileKey, Read>,
    /// What each project's icon was last found to be drawn from. It is
    /// drawn from that still, at the size it has now, while what takes its
    /// place is read.
    settled: HashMap<ProjectId, Source>,
    /// The last finished read of each image in a menu, by the image's path,
    /// which its row goes by while the image is read again.
    pictured: HashMap<String, FileKey>,
    shown: Icons,
    /// The project whose images are all read, to choose from.
    choosing: Option<ProjectId>,
    /// The sidebar and colour revisions and the sizes in pixels `shown`
    /// was found from, until a read lands.
    seen: Option<(u64, u64, u32, u32)>,
    /// The server the last read of an image went to didn't answer. Projects
    /// whose icon isn't known have their letter meanwhile.
    away: bool,
    /// The reads [`Self::preload`] started, which the next frame takes.
    preloads: Option<mpsc::Receiver<(FileKey, Found)>>,
}

impl ProjectIcons {
    /// What stands for the projects, unless icons are off.
    pub fn shown(&self) -> Option<Icons> {
        self.on().then(|| self.shown.clone())
    }

    /// How many images are read or being read.
    #[cfg(test)]
    pub fn reads(&self) -> usize {
        self.reads.len()
    }

    /// The sizes images are read at, in pixels.
    #[cfg(test)]
    pub fn read_pixels(&self) -> Vec<u32> {
        self.reads.keys().map(|key| key.pixels).collect()
    }

    /// What `project`'s icon is drawn as.
    #[cfg(test)]
    pub fn drawn(&self, project: &ProjectId) -> Shown {
        let shown = self.shown.images.get(project);
        shown.cloned().unwrap_or(Shown::Letter)
    }

    pub fn on(&self) -> bool {
        self.on != Some(false)
    }

    /// Takes `ui.project_icons`. Off, no image is read or kept.
    pub fn set_on(&mut self, on: bool) {
        if self.on.replace(on) != Some(on) {
            self.seen = None;
            self.choosing = None;
        }
    }

    /// Takes `ui.project_icon_size`.
    pub fn set_side(&mut self, side: u8) {
        self.shown.side = side.into();
    }

    /// The images that stand for projects, by the read they came from.
    pub fn stored(&self) -> BTreeMap<ProjectId, StoredIcon> {
        (self.settled.iter())
            .filter_map(|(id, source)| match source {
                Source::Image(key) => Some((
                    id.clone(),
                    StoredIcon {
                        path: key.path.clone(),
                        modified_ms: key.modified_ms,
                        pixels: key.pixels,
                        dark: key.dark,
                    },
                )),
                Source::Letter => None,
            })
            .collect()
    }

    /// Reads `icons`, what [`Self::stored`] once was, for the next frame to
    /// draw from: it waits for them, as they would pop in after it.
    pub fn preload(&mut self, icons: &BTreeMap<ProjectId, StoredIcon>, cx: &App) {
        if icons.is_empty() || !self.on() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let mut keys = Vec::new();
        for (id, icon) in icons {
            let key = FileKey {
                path: icon.path.clone(),
                modified_ms: icon.modified_ms,
                pixels: icon.pixels,
                dark: icon.dark,
            };
            (self.settled).insert(id.clone(), Source::Image(key.clone()));
            keys.push(key);
        }
        let threads = keys.len().min(4);
        for n in 0..threads {
            let mine: Vec<_> = keys.iter().skip(n).step_by(threads).cloned().collect();
            let (tx, svg) = (tx.clone(), cx.svg_renderer());
            std::thread::spawn(move || {
                for key in mine {
                    let found = read(Path::new(&key.path), key.pixels, key.dark, &svg);
                    if tx.send((key, found)).is_err() {
                        break;
                    }
                }
            });
        }
        self.preloads = Some(rx);
    }

    /// Takes what [`Self::preload`] read. What isn't there in time is read
    /// as any other is.
    fn take_preloads(&mut self) {
        let Some(preloads) = self.preloads.take() else {
            return;
        };
        let end = Instant::now() + PRELOAD;
        while let Ok((key, found)) =
            preloads.recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            if let Some((image, fit)) = found {
                self.reads.insert(key, Read::Ready { image, fit });
            }
        }
        let reads = &self.reads;
        (self.settled).retain(|_, s| match s {
            Source::Image(key) => reads.contains_key(key),
            Source::Letter => true,
        });
    }

    /// Finds what stands for the projects of `model`, at revision `rev`,
    /// and starts the reads it takes. Called as `window` draws, before
    /// anything that shows an icon.
    pub fn refresh(
        &mut self,
        model: &SidebarModel,
        rev: u64,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        self.take_preloads();
        let pixels = |side: f32| {
            let side = style::r(side).to_pixels(window.rem_size());
            (f32::from(side) * window.scale_factor()).ceil() as u32
        };
        let (pixels, menu_pixels) = (pixels(self.shown.side), pixels(SIDE));
        let colors = chasm_ui::theme::color_revision(cx);
        let seen = (rev, colors, pixels, menu_pixels);
        if self.seen.replace(seen) == Some(seen) {
            return;
        }
        let dark = chasm_ui::theme::is_dark(cx);
        let mut used = HashSet::new();
        let mut shown = BTreeMap::new();
        let mut settled = std::mem::take(&mut self.settled);
        let mut pictured = std::mem::take(&mut self.pictured);
        let on = self.on();
        for project in model.projects.iter().filter(|_| on) {
            let icon = match &project.icon {
                // Drawn without a read.
                Some(ProjectIcon::Letter {} | ProjectIcon::Emoji { .. }) => Shown::Letter,
                None if project.images.is_empty() => Shown::Letter,
                // Whether to read any isn't known yet.
                _ if self.on.is_none() => Shown::Reading,
                chosen => {
                    let chosen = chosen.as_ref().and_then(|icon| match icon {
                        ProjectIcon::Image { path } => Some(listed(path, &project.images)),
                        ProjectIcon::Letter {} | ProjectIcon::Emoji { .. } => None,
                    });
                    let found = self.find(chosen, &project.images, dark, pixels, &mut used, cx);
                    match found.or_else(|| settled.remove(&project.id)) {
                        Some(source) => {
                            if let Source::Image(key) = &source {
                                used.insert(key.clone());
                            }
                            let shown = self.show(&source);
                            self.settled.insert(project.id.clone(), source);
                            shown
                        }
                        None if self.away => Shown::Letter,
                        None => Shown::Reading,
                    }
                }
            };
            if icon != Shown::Letter {
                shown.insert(project.id.clone(), icon);
            }
            if self.choosing.as_ref() == Some(&project.id) {
                for image in &project.images {
                    let key = self.read(image, dark, menu_pixels, &mut used, cx);
                    let last = match self.reads[&key] {
                        Read::Reading { .. } => pictured.remove(&image.path),
                        Read::Ready { .. } | Read::Failed => Some(key),
                    };
                    if let Some(key) = last {
                        used.insert(key.clone());
                        self.pictured.insert(image.path.clone(), key);
                    }
                }
            }
        }
        if *self.shown.images != shown {
            self.shown.images = Rc::new(shown);
        }
        self.reads.retain(|key, read| {
            let keep = used.contains(key);
            if let (false, Read::Ready { image, .. }) = (keep, read) {
                // The window that draws isn't among those `cx` knows.
                cx.drop_image(image.clone(), Some(&mut *window));
            }
            keep
        });
    }

    /// Has all of `project`'s images read, for [`Self::picture`].
    pub fn choose(&mut self, project: ProjectId) {
        self.choosing = Some(project);
        self.seen = None;
    }

    /// `image` for a menu's row, once it is read for one.
    pub fn picture(&self, image: &ProjectImage) -> Option<Picture> {
        match self.reads.get(self.pictured.get(&image.path)?)? {
            Read::Ready { image, .. } => Some(Picture {
                plate: !stands_out(image, style::panel2()),
                image: image.clone(),
            }),
            Read::Reading { .. } | Read::Failed => None,
        }
    }

    /// Which of `images` a project without a choice shows, once those before
    /// it are read.
    pub fn automatic<'a>(&self, project: &'a ProjectGroup) -> Option<Automatic<'a>> {
        if project.kind == ProjectKind::Home {
            return Some(Automatic::House);
        }
        for image in &project.images {
            match self.reads.get(self.pictured.get(&image.path)?)? {
                Read::Reading { .. } => return None,
                Read::Ready { fit: true, .. } => return Some(Automatic::Image(image)),
                Read::Ready { .. } | Read::Failed => {}
            }
        }
        Some(Automatic::Letter)
    }

    /// `chosen`, or the first of `images` fit to be an icon; `None` while
    /// that isn't known. Later ones are read only once those before them
    /// turn out unfit.
    fn find(
        &mut self,
        chosen: Option<ProjectImage>,
        images: &[ProjectImage],
        dark: bool,
        pixels: u32,
        used: &mut HashSet<FileKey>,
        cx: &mut Context<Shell>,
    ) -> Option<Source> {
        let images = images.iter().map(|image| (image, false));
        for (image, chosen) in chosen.iter().map(|image| (image, true)).chain(images) {
            let other = counterpart(image).map(|other| self.read(&other, dark, pixels, used, cx));
            let key = self.read(image, dark, pixels, used, cx);
            match &self.reads[&key] {
                Read::Reading { .. } => return None,
                Read::Ready { image, fit } if *fit || chosen => {
                    if let Some(other) = other
                        && !stands_out(image, style::panel())
                    {
                        match &self.reads[&other] {
                            Read::Reading { .. } => return None,
                            Read::Ready { image, .. } if stands_out(image, style::panel()) => {
                                return Some(Source::Image(other));
                            }
                            Read::Ready { .. } | Read::Failed => {}
                        }
                    }
                    return Some(Source::Image(key));
                }
                Read::Ready { .. } | Read::Failed => {}
            }
        }
        Some(Source::Letter)
    }

    /// `source` as it shows in the theme in force, which can be another
    /// than it was read for.
    fn show(&self, source: &Source) -> Shown {
        match source {
            Source::Image(key) => match self.reads.get(key) {
                Some(Read::Ready { image, .. }) => Shown::Image {
                    plate: !stands_out(image, style::panel()),
                    image: image.clone(),
                },
                Some(Read::Reading { .. } | Read::Failed) | None => Shown::Letter,
            },
            Source::Letter => Shown::Letter,
        }
    }

    /// The key of the read of `image`, started if it hasn't been.
    fn read(
        &mut self,
        image: &ProjectImage,
        dark: bool,
        pixels: u32,
        used: &mut HashSet<FileKey>,
        cx: &mut Context<Shell>,
    ) -> FileKey {
        let key = FileKey::of(image, dark, pixels);
        used.insert(key.clone());
        (self.reads.entry(key.clone())).or_insert_with(|| Read::Reading {
            _task: read_file(key.clone(), cx),
        });
        key
    }

    fn landed(&mut self, key: FileKey, read: Found) {
        let read = read.map_or(Read::Failed, |(image, fit)| Read::Ready { image, fit });
        self.reads.insert(key, read);
        self.away = false;
        self.seen = None;
    }
}

/// What to show for `image` if its file for the theme is lost against the
/// sidebar: its other one, where that isn't. A name such as `logo-dark` can
/// mean a dark logo as well as one for a dark background.
fn counterpart(image: &ProjectImage) -> Option<ProjectImage> {
    Some(ProjectImage {
        path: image.dark.clone()?,
        dark: Some(image.path.clone()),
        modified_ms: image.modified_ms,
    })
}

/// Whether the file at `path` can be a project's icon.
pub fn readable(path: PathBuf, cx: &App) -> Task<bool> {
    let svg = cx.svg_renderer();
    cx.background_spawn(async move { read(&path, 32, false, &svg).is_some() })
}

/// Reads the file of `key` on the shell's machine.
fn read_file(key: FileKey, cx: &mut Context<Shell>) -> Task<()> {
    let svg = cx.svg_renderer();
    cx.spawn(async move |shell, cx| {
        let Some(path) = at_hand(&shell, &key.path, cx).await else {
            return;
        };
        let (pixels, dark) = (key.pixels, key.dark);
        let read = cx
            .background_spawn(async move { read(&path?, pixels, dark, &svg) })
            .await;
        let _ = shell.update(cx, |shell, cx| {
            shell.project_icons.landed(key, read);
            cx.notify();
        });
    })
}

/// Where this machine has the file at `path` of the machine of `shell`,
/// copied from it if that is a server. `Some(None)` if there is no such
/// file, and `None` once `shell` is gone. Waits for a server that doesn't
/// answer.
async fn at_hand(
    shell: &WeakEntity<Shell>,
    path: &str,
    cx: &mut AsyncApp,
) -> Option<Option<PathBuf>> {
    let mut wait = RETRY;
    loop {
        let copy = shell.update(cx, |shell, cx| {
            let host: &HostId = shell.host_id();
            (!host.is_local()).then(|| {
                let host = host.clone();
                // A byte more than is read tells a file that is too large.
                let want = Want::Start(MAX_FILE + 1);
                ServerFiles::global(cx).update(cx, |files, cx| {
                    files.fetch(&host, path, want, For::Icon, cx)
                })
            })
        });
        let Some(copy) = copy.ok()? else {
            return Some(Some(path.into()));
        };
        match copy.await {
            Ok(copy) => return Some(Some(copy.path)),
            Err(e) if e.sure => return Some(None),
            Err(_) => {}
        }
        let told = shell.update(cx, |shell, cx| {
            if !std::mem::replace(&mut shell.project_icons.away, true) {
                shell.project_icons.seen = None;
                cx.notify();
            }
        });
        told.ok()?;
        cx.background_executor().timer(wait).await;
        wait = (wait * 2).min(RETRY_MOST);
    }
}

/// The image at `path` within `pixels` on each side, without its clear
/// margins, and whether it reads at an icon's size. `None` if it shows
/// nothing.
fn read(path: &Path, pixels: u32, dark: bool, svg: &SvgRenderer) -> Found {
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
    if local_image::is_svg(&bytes)
        && let Ok(text) = std::str::from_utf8(&bytes)
    {
        bytes = themed(text, dark).into_bytes();
    }
    let read = |side: u32| {
        let read = local_image::read_bytes(bytes.clone(), Some((side, side)), svg)?;
        let drawn = drawn(&read.image)?;
        Some((read.image, drawn))
    };
    let (mut image, mut area) = read(pixels)?;
    let size = image.size(0);
    let whole = size.width.0.max(size.height.0) as u32;
    let longest = area.width.max(area.height);
    // Read larger, so what is drawn fills the icon.
    if longest * 20 < whole * 19 {
        let side = (pixels * whole).div_ceil(longest).min(pixels * 4);
        (image, area) = read(side)?;
        image = cropped(&image, area)?;
    }
    let (w, h) = (area.width as f32, area.height as f32);
    Some((image, w.max(h) / w.min(h).max(1.) <= MAX_ASPECT))
}

/// Part of an image, in pixels.
#[derive(Clone, Copy)]
struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// The part of `image` that isn't clear, if any is.
fn drawn(image: &RenderImage) -> Option<Area> {
    let width = image.size(0).width.0 as u32;
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (i, pixel) in image.as_bytes(0)?.as_chunks::<4>().0.iter().enumerate() {
        // Fainter than can be seen.
        if pixel[3] < 13 {
            continue;
        }
        let (x, y) = (i as u32 % width, i as u32 / width);
        (left, right) = (left.min(x), right.max(x));
        (top, bottom) = (top.min(y), bottom.max(y));
    }
    (left <= right).then(|| Area {
        x: left,
        y: top,
        width: right - left + 1,
        height: bottom - top + 1,
    })
}

fn cropped(image: &RenderImage, area: Area) -> Option<Arc<RenderImage>> {
    let size = image.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    // Its bytes stay in the order the image has them.
    let whole = image::RgbaImage::from_raw(width, height, image.as_bytes(0)?.to_vec())?;
    let part =
        image::imageops::crop_imm(&whole, area.x, area.y, area.width, area.height).to_image();
    Some(Arc::new(RenderImage::new([image::Frame::new(part)])))
}

/// The SVG `text` with its style as a browser would apply it in a dark or
/// light theme, in the CSS the renderer knows: it takes no `:root` and
/// skips `@media`.
fn themed(text: &str, dark: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("@media") {
        let (before, media) = rest.split_at(at);
        let Some((condition, body)) = media.split_once('{') else {
            break;
        };
        let mut depth = 1;
        let end = body.find(|c| {
            depth += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
            depth == 0
        });
        let Some(end) = end else {
            break;
        };
        out.push_str(before);
        let condition: String = condition.split_whitespace().collect();
        let scheme = if dark { "dark" } else { "light" };
        if condition == format!("@media(prefers-color-scheme:{scheme})") {
            out.push_str(&body[..end]);
        }
        rest = &body[end + 1..];
    }
    out.push_str(rest);
    out.replace(":root", "svg")
}

/// Whether enough of `image` differs in brightness from `background` to
/// make it out. A filled tile takes less, as what is on it stands out from
/// the tile.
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
    let area = u32::try_from(bytes.len() / 4).unwrap_or(u32::MAX);
    let tile = drawn / 255 >= area / 5 * 4;
    clear * if tile { 50 } else { 10 } >= drawn
}

/// What stands for `project` where it has no image.
fn letter(name: &str) -> SharedString {
    let first = name.chars().find(|c| c.is_alphanumeric());
    first
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
        .into()
}

/// The hues letters come in, alike in brightness.
const HUES: [u32; 8] = [
    0xe5597b, 0xe0783a, 0xc99a1e, 0x4fa85a, 0x2ba79b, 0x4a8fe0, 0x7d7bea, 0xb668d8,
];

/// The colours of the tile and the letter that stand for `name`, the same
/// wherever the project is: one of [`HUES`], drawn towards the sidebar's
/// `panel` and its `strong` text so that both read in any theme and stay
/// quieter than what tells a state.
fn letter_colors(name: &str, panel: Rgba, strong: Rgba) -> (Rgba, Rgba) {
    // FNV-1a, its high bits folded in as the low ones alone spread badly.
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let hue = gpui::rgb(HUES[(hash ^ (hash >> 16)) as usize % HUES.len()]);
    let mix = chasm_ui::scheme::mix;
    (mix(hue, 0.28, panel), mix(hue, 0.4, strong))
}

/// The text size that draws `emoji` `scale` times as wide as an icon of
/// [`SIDE`] has it. Apple's font draws emoji smaller for their size in
/// large text than in small, so the size alone doesn't tell.
fn emoji_size(emoji: &str, scale: f32, window: &Window) -> style::ty::Type {
    let base = style::ty::TITLE;
    if scale == 1. {
        return base;
    }
    let width = |by| {
        let weight = gpui::FontWeight::NORMAL;
        super::headings::text_width(window, emoji, base.scaled(by), weight)
    };
    let wanted = width(1.) * scale;
    // The width isn't linear in the size, but near enough to close in on.
    let by = (0..4).fold(scale, |by, _| match width(by) {
        w if w > 0. => by * wanted / w,
        _ => by,
    });
    base.scaled(by)
}

/// `project`'s icon; `faded` for one with nothing going on.
pub(super) fn project_icon(
    project: &ProjectGroup,
    icons: &Icons,
    faded: bool,
    window: &Window,
) -> Div {
    let scale = icons.side / SIDE;
    let radius = style::radius::R4 * scale;
    let slot = div()
        .flex_none()
        .size(style::r(icons.side))
        .flex()
        .items_center()
        .justify_center()
        .when(faded, |d| d.opacity(0.6))
        .debug_selector(|| format!("project-icon-{}", project.id.0));
    if let Some(ProjectIcon::Emoji { emoji }) = &project.icon {
        let size = emoji_size(emoji, scale, window);
        return slot.child(chasm_ui::emoji::Emoji::new(emoji.clone(), size));
    }
    match icons.images.get(&project.id).unwrap_or(&Shown::Letter) {
        Shown::Image { image, plate } => slot
            .rounded(radius)
            .when(*plate, |d| d.p(style::r(2. * scale)).bg(style::strong()))
            .child(
                img(image.clone())
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Contain),
            ),
        Shown::Reading => slot,
        Shown::Letter
            if project.kind == ProjectKind::Home
                && project.icon != Some(ProjectIcon::Letter {}) =>
        {
            slot.child(icon(Icon::Home, style::r(16. * scale)).text_color(style::muted()))
        }
        Shown::Letter => lettered(slot, &project.name, scale),
    }
}

/// `slot` with the letter of the project `name` on a tile of its colour.
fn lettered(slot: Div, name: &str, scale: f32) -> Div {
    let (tile, ink) = letter_colors(name, style::panel(), style::strong());
    slot.rounded(style::radius::R4 * scale)
        .bg(tile)
        .ty(style::ty::MICRO.scaled(scale))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(letter(name))
}

/// The icon of a project `name` that has only its letter.
pub(super) fn letter_icon(name: &str) -> Div {
    let slot = div()
        .flex_none()
        .size(style::r(SIDE))
        .flex()
        .items_center()
        .justify_center();
    lettered(slot, name, 1.)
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
        read(&path, 36, false, &svg()).unwrap()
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
        assert!(read(&path, 36, false, &svg()).is_some());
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
        let line = read(&path, 36, false, &svg()).unwrap().0;
        assert!(!stands_out(&line, gpui::rgb(0x191a1e)));
        assert!(stands_out(&line, gpui::rgb(0xe6e9ef)));
    }

    fn document(body: &str) -> Option<(Arc<RenderImage>, bool)> {
        themed_document(body, false)
    }

    fn themed_document(body: &str, dark: bool) -> Option<(Arc<RenderImage>, bool)> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.svg");
        let head = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\">";
        std::fs::write(&path, format!("{head}{body}</svg>")).unwrap();
        read(&path, 36, dark, &svg())
    }

    #[test]
    fn a_blank_image_is_none() {
        assert!(document("<path d=\"M0 0h9v9z\" fill=\"none\"/>").is_none());
    }

    #[test]
    fn clear_margins_are_cut() {
        let icon = document("<rect x=\"10\" y=\"10\" width=\"80\" height=\"80\"/>").unwrap();
        let size = icon.0.size(0);
        assert!((35..=38).contains(&size.width.0), "{size:?}");
        assert_eq!(size.width, size.height);
        // A wordmark on a square canvas is one still.
        assert!(
            !document("<rect y=\"40\" width=\"100\" height=\"20\"/>")
                .unwrap()
                .1
        );
    }

    #[test]
    fn an_svgs_own_style_follows_the_theme() {
        let body = "<style>:root { fill: #000 } @media (prefers-color-scheme: dark) \
             { :root { fill: #fff } }</style><rect width=\"100\" height=\"100\"/>";
        let middle = |dark| {
            let image = themed_document(body, dark).unwrap().0;
            image.as_bytes(0).unwrap()[4 * (36 * 18 + 18)]
        };
        assert_eq!((middle(false), middle(true)), (0, 255));
    }

    #[test]
    fn an_svg_shows_the_pictures_it_holds_and_opens_no_file() {
        use crate::svg_draw::naming_files::{SHOWN, drawing, shown};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.svg");
        std::fs::write(&path, drawing(dir.path())).unwrap();
        let icon = read(&path, 180, false, &svg()).unwrap().0;
        assert_eq!(shown(&icon), SHOWN);
    }

    #[test]
    fn a_tile_stands_out_by_what_is_on_it() {
        let tile = "<rect width=\"100\" height=\"100\" fill=\"#fff\"/>\
             <rect x=\"40\" y=\"40\" width=\"20\" height=\"20\" fill=\"#60c\"/>";
        assert!(stands_out(&document(tile).unwrap().0, gpui::rgb(0xe6e9ef)));
    }

    #[test]
    fn letters_read_on_their_tiles_in_dark_and_light() {
        let names: Vec<String> = (0..64).map(|i| format!("project-{i}")).collect();
        for (panel, strong) in [(0x191a1e, 0xffffff), (0xe6e9ef, 0x2b2d3d)] {
            let (panel, strong) = (gpui::rgb(panel), gpui::rgb(strong));
            let mut tiles = HashSet::new();
            for name in &names {
                let (tile, ink) = letter_colors(name, panel, strong);
                let contrast = chasm_ui::scheme::contrast(ink, tile);
                assert!(contrast >= 4.5, "{name}: {contrast}");
                tiles.insert(u32::from(tile));
            }
            assert_eq!(tiles.len(), HUES.len());
        }
    }

    #[test]
    fn the_letter_is_the_names_first() {
        assert_eq!(letter("my-blog").as_ref(), "M");
        assert_eq!(letter(".dotfiles").as_ref(), "D");
        assert_eq!(letter("...").as_ref(), "");
    }
}
