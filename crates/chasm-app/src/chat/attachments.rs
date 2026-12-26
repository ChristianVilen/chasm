//! A prompt's attachments in the app: taking pasted and dropped images and
//! large pastes into the channel's attachment store and videos by path,
//! the composer's tiles and chips for them, the sent images' and videos'
//! thumbnails in the transcript, and a sent pasted text's contents under
//! its chip.
//!
//! Images and pasted texts are read from the store off the main thread;
//! the windows draw again as each arrives. Read images are kept up to
//! a byte budget, the least recently drawn dropped first.

pub(crate) mod images;
mod import_image;
pub(crate) mod importing;
mod png_rows;
pub(super) mod tiles;
pub(crate) mod video;

/// A local media preview read off the main thread for a chat row.
pub(super) trait MediaRead: Clone + 'static {
    const KEY: &'static str;
    const BUDGET: Option<usize> = None;

    fn spawn(path: PathBuf, cx: &App) -> gpui::Task<Option<Self>>;
    /// The size in pixels the file at `path` will read as, from what is
    /// cheap to read before the whole of it, if any.
    fn probe(_path: &Path) -> Option<Size> {
        None
    }
    /// The file at `path` as an earlier read gave it, if that is kept and
    /// the file hasn't changed since. A row that comes back into view
    /// shows it at once, at the height it had, rather than without it
    /// until read again: the list would take the shorter row for its
    /// height and a reader scrolling over it would be thrown down.
    fn kept(_path: &Path) -> Option<Self> {
        None
    }
    fn decoded_bytes(&self) -> usize {
        0
    }
    fn drop_images(self, cx: &mut App);
}

struct MediaSlot<T> {
    read: Option<T>,
    failed: bool,
    size: Option<Size>,
    /// The version of the row it was last drawn in.
    ver: u64,
    /// The file as it was when last read, to read again only if it
    /// changed.
    stamp: Option<Stamp>,
    /// Counts the reads asked for, so that only the latest lands.
    asked: u64,
}

/// What tells a file changed: its length and when it was last written.
type Stamp = (u64, std::time::SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// A local media preview as far as it has been read.
pub(super) struct Media<T> {
    /// The preview's identity among those on screen.
    pub id: u64,
    pub read: Option<T>,
    /// Whether the read is over and gave nothing to show.
    pub failed: bool,
    /// The size [`MediaRead::probe`] found before the read.
    pub size: Option<Size>,
}

struct MediaJob {
    path: PathBuf,
    chat: gpui::WeakEntity<crate::chat::ChatView>,
    ix: usize,
    /// The slot's [`MediaSlot::asked`] when asked.
    asked: u64,
}

/// Bounded concurrent read queue for local media previews in chat rows.
pub(super) struct MediaReadQueue<T: MediaRead> {
    queue: VecDeque<(gpui::WeakEntity<MediaSlot<T>>, MediaJob)>,
    active: usize,
    bytes: usize,
    /// Counts reads started, for tests.
    #[cfg(test)]
    started: usize,
}

impl<T: MediaRead> Default for MediaReadQueue<T> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            active: 0,
            bytes: 0,
            #[cfg(test)]
            started: 0,
        }
    }
}

impl<T: MediaRead> Global for MediaReadQueue<T> {}

impl<T: MediaRead> MediaReadQueue<T> {
    pub(super) fn decoded_bytes(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |r| r.bytes)
    }

    #[cfg(test)]
    pub(super) fn started(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |r| r.started)
    }

    /// The preview of the file at `path` in row `ix`, kept for as long as
    /// the row draws it. A change to the row that leaves the file as it
    /// was, such as its block settling as its reply streams, keeps the
    /// pixels; a changed file is read again, its old pixels shown until
    /// the new ones land.
    pub(super) fn load(
        path: PathBuf,
        chat: gpui::WeakEntity<crate::chat::ChatView>,
        ix: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Media<T> {
        let (key, ver) = chat
            .read_with(cx, |chat, _| {
                chat.rows.get(ix).map(|row| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    std::hash::Hash::hash(&row.key, &mut h);
                    (std::hash::Hasher::finish(&h), row.ver)
                })
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        let id = crate::chat::model::rehash(key, &path);
        let state = window.use_keyed_state((T::KEY, id as usize), cx, |_, cx| {
            cx.on_release(|state: &mut MediaSlot<T>, cx| {
                if let Some(value) = state.read.take() {
                    Self::release(value, cx);
                }
            })
            .detach();
            let mut slot = MediaSlot {
                read: None,
                failed: false,
                size: T::probe(&path),
                ver,
                stamp: stamp(&path),
                asked: 0,
            };
            if let Some(value) = T::kept(&path) {
                if T::BUDGET.is_some() {
                    cx.default_global::<Self>().bytes += value.decoded_bytes();
                }
                slot.read = Some(value);
            } else {
                Self::ask(&mut slot, path.clone(), chat.clone(), ix, cx);
            }
            slot
        });
        let changed = state.read(cx).ver != ver;
        if changed {
            state.update(cx, |slot, cx| {
                slot.ver = ver;
                let now = stamp(&path);
                if now != slot.stamp {
                    slot.stamp = now;
                    slot.size = T::probe(&path);
                    Self::ask(slot, path.clone(), chat.clone(), ix, cx);
                }
            });
        }
        let slot = state.read(cx);
        Media {
            id,
            read: slot.read.clone(),
            failed: slot.failed,
            size: slot.size,
        }
    }

    /// Queues a read of `path` into `slot`, which lands in place of any
    /// read before it.
    fn ask(
        slot: &mut MediaSlot<T>,
        path: PathBuf,
        chat: gpui::WeakEntity<crate::chat::ChatView>,
        ix: usize,
        cx: &mut gpui::Context<MediaSlot<T>>,
    ) {
        slot.asked += 1;
        let job = MediaJob {
            path,
            chat,
            ix,
            asked: slot.asked,
        };
        let state = cx.weak_entity();
        let reads = cx.default_global::<Self>();
        if reads.queue.len() < 1024 {
            reads.queue.push_back((state, job));
            Self::start(cx);
        }
    }

    fn release(value: T, cx: &mut App) {
        if T::BUDGET.is_some() {
            cx.default_global::<Self>().bytes -= value.decoded_bytes();
        }
        value.drop_images(cx);
    }

    fn start(cx: &mut App) {
        let reads = cx.default_global::<Self>();
        if reads.active >= 2 {
            return;
        }
        while let Some((state, job)) = reads.queue.pop_front() {
            if state.upgrade().is_none() {
                continue;
            }
            reads.active += 1;
            #[cfg(test)]
            {
                reads.started += 1;
            }
            let MediaJob {
                path,
                chat,
                ix,
                asked,
            } = job;
            let task = T::spawn(path, cx);
            cx.spawn(async move |cx| {
                let value = task.await;
                cx.update(|cx| {
                    cx.default_global::<Self>().active -= 1;
                    let landed = state.update(cx, |state, cx| {
                        if state.asked != asked {
                            // A later read of a changed file lands instead.
                            return Err(value);
                        }
                        let old = state.read.take();
                        let freed = old.as_ref().map_or(0, T::decoded_bytes);
                        state.failed = false;
                        match value {
                            Some(value) => {
                                let bytes = value.decoded_bytes();
                                let reads = cx.default_global::<Self>();
                                match T::BUDGET {
                                    // Over budget, it degrades to its link
                                    // rather than a blank box.
                                    Some(budget) if reads.bytes - freed + bytes > budget => {
                                        state.failed = true;
                                        value.drop_images(cx);
                                    }
                                    Some(_) => {
                                        reads.bytes += bytes;
                                        state.read = Some(value);
                                    }
                                    None => state.read = Some(value),
                                }
                            }
                            None => state.failed = true,
                        }
                        if let Some(old) = old {
                            Self::release(old, cx);
                        }
                        let _ = chat.update(cx, |chat, cx| {
                            if ix < chat.rows.len() {
                                chat.list.remeasure_items(ix..ix + 1);
                                cx.notify();
                            }
                        });
                        Ok(())
                    });
                    if let Ok(Err(Some(value))) = landed {
                        value.drop_images(cx);
                    }
                    Self::start(cx);
                });
            })
            .detach();
            break;
        }
    }
}

use std::collections::{HashMap, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use png_rows::Size;

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, BlobId, TerminalSource};
use chasm_ui::selectable::Select;
use gpui::{
    AnyElement, App, Div, ElementId, Global, MouseButton, ObjectFit, Pixels, SharedString,
    Stateful, Window, div, img, prelude::*,
};

use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// A paste longer than this many characters becomes a chip rather than
/// text in the composer: a log or a file's worth, about 75 lines. A
/// prompt written elsewhere stays text to edit, and ⇧⌘V pastes a longer
/// one as text too.
pub const LARGE_PASTE: usize = 5_000;
/// The most of a pasted text its open chip shows; Copy copies all of it.
const SHOWN_BYTES: usize = 64 * 1024;
/// Completed previews kept for reopening chips, counting their decoded text.
const RECENT_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Also bounds empty previews and missing blobs in the recent reads.
const RECENT_TEXTS: usize = 32;

/// The channel's paths, for the attachment store.
struct Store(ChannelPaths);

impl Global for Store {}

/// Pasted texts read from the store, as shown, by blob.
#[derive(Default)]
struct Texts {
    read: HashMap<BlobId, gpui::WeakEntity<Pasted>>,
    /// Recently finished reads, so reopening a chip can draw immediately.
    recent: VecDeque<(gpui::Entity<Pasted>, usize)>,
    /// Counts reads finished.
    settled: u64,
}

impl Global for Texts {}

impl Texts {
    fn finished(&mut self, text: gpui::Entity<Pasted>, bytes: usize) {
        self.settled += 1;
        self.recent.push_back((text, bytes));
        let mut total: usize = self.recent.iter().map(|(_, size)| size).sum();
        while self.recent.len() > RECENT_TEXTS || total > RECENT_TEXT_BYTES {
            total -= self.recent.pop_front().expect("over budget").1;
        }
    }
}

/// Kept by an open chip, including when find searches it off screen.
pub(super) struct TextPreview {
    pub blob: BlobId,
    text: gpui::Entity<Pasted>,
}

impl TextPreview {
    pub fn shown(&self, cx: &App) -> Pasted {
        self.text.read(cx).clone()
    }

    pub fn for_chip(slot: &mut Option<Self>, blob: &BlobId, cx: &mut App) -> Pasted {
        if let Some(preview) = slot
            && preview.blob == *blob
        {
            return preview.shown(cx);
        }
        slot.insert(open_text(blob, cx)).shown(cx)
    }
}

/// What an open chip shows of a pasted text.
#[derive(Clone)]
pub struct Shown {
    pub text: SharedString,
    /// Whether the text goes on past [`SHOWN_BYTES`].
    pub cut: bool,
}

/// A pasted text as far as it was read from the store.
#[derive(Clone)]
pub enum Pasted {
    Loading,
    Shown(Shown),
    /// Its file is gone.
    Gone,
}

impl Pasted {
    pub fn shown(&self) -> Option<&Shown> {
        match self {
            Pasted::Shown(shown) => Some(shown),
            Pasted::Loading | Pasted::Gone => None,
        }
    }
}

pub fn init(paths: ChannelPaths, cx: &mut App) {
    cx.set_global(Store(paths));
    cx.set_global(images::Images::default());
}

/// The channel's paths, once [`init`] gave them.
pub fn paths(cx: &App) -> Option<ChannelPaths> {
    cx.try_global::<Store>().map(|s| s.0.clone())
}

/// What a paste or drop brings into the composer.
#[derive(Debug, PartialEq)]
pub enum Intake {
    /// Images, videos and large pastes, and in a chat on a server any other
    /// file, to read and store off the main thread.
    Files(Vec<Pending>),
    /// Files and folders to mention at the cursor, as `text` does.
    Mentions { text: String, paths: Vec<PathBuf> },
}

/// An attachment to make.
#[derive(Debug, PartialEq)]
pub enum Pending {
    Image {
        bytes: Vec<u8>,
        name: Option<String>,
    },
    ImageFile(PathBuf),
    /// A video, attached by its path.
    Video(PathBuf),
    /// Any other file, to be copied to a server.
    File(PathBuf),
    Text(String),
    Terminal(SelectedText),
}

/// Text selected in a terminal, on its way into a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedText {
    pub text: String,
    pub from: TerminalSource,
}

/// What dropped `paths` bring: their images and videos as attachments,
/// and every other path as its mention ([`mention`]). In a chat on a server
/// (`remote`), where a path here names nothing, any file is an attachment.
pub fn dropped(paths: &[PathBuf], remote: bool) -> Vec<Intake> {
    let mut files = Vec::new();
    let mut others = Vec::new();
    for p in paths {
        if is_image_path(p) {
            files.push(Pending::ImageFile(p.clone()));
        } else if video::is_video_path(p) && p.is_absolute() {
            files.push(Pending::Video(p.clone()));
        } else if remote {
            files.push(Pending::File(p.clone()));
        } else {
            others.push(p);
        }
    }
    let mut out = Vec::new();
    if !files.is_empty() {
        out.push(Intake::Files(files));
    }
    if !others.is_empty() {
        let text = others
            .iter()
            .map(|p| mention(p))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Intake::Mentions {
            text: format!("{text} "),
            paths: others.into_iter().cloned().collect(),
        });
    }
    out
}

/// What pasting `item` brings: its image, its files as a drop does, a
/// text of only videos' paths as their chips, a large text as a chip, or `None`
/// for text the editor pastes itself. In a chat on a server (`remote`) a
/// path that names no video here may be one there, and stays text.
pub fn pasted(item: &mut gpui::ClipboardItem, remote: bool) -> Option<Vec<Intake>> {
    use gpui::ClipboardEntry;
    let entries = item.entries();
    // Files copied in Finder come with their icons as images: the files
    // win.
    if let Some(paths) = entries.iter().find_map(|e| match e {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return Some(dropped(paths.paths(), remote));
    }
    // An image copied in an app may come with text, such as its name: the
    // image wins.
    let images: Vec<_> = item
        .entries
        .iter_mut()
        .filter_map(|e| match e {
            ClipboardEntry::Image(image) => Some(Pending::Image {
                bytes: std::mem::take(&mut image.bytes),
                name: None,
            }),
            _ => None,
        })
        .collect();
    if !images.is_empty() {
        return Some(vec![Intake::Files(images)]);
    }
    let text = item.text()?;
    // A chip shows the video, and in a chat on a server also takes it there.
    // An image's stays text, as its chip would send its content instead.
    if let Some(videos) = video::pasted_paths(&text, crate::paths::home_dir().as_deref()) {
        return Some(vec![Intake::Files(
            videos.into_iter().map(Pending::Video).collect(),
        )]);
    }
    (text.chars().count() > LARGE_PASTE).then(|| vec![Intake::Files(vec![Pending::Text(text)])])
}

/// Whether `path` names an image by its extension.
pub(super) fn is_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" | "bmp"
        )
    })
}

/// The mention of a dropped `path`, which shows as its chip: `@path`, or
/// `@"path"` if it would read as something else, ending in `/` for a
/// folder. A path no mention can name is escaped as a terminal types a
/// dropped file's.
fn mention(path: &Path) -> String {
    let mut text = path.to_string_lossy().into_owned();
    if !super::mentions::mentionable(&text) {
        return escape_path(&text);
    }
    if path.is_dir() && !text.ends_with('/') {
        text.push('/');
    }
    match super::mentions::needs_quotes(&text) {
        true => format!("@\"{text}\""),
        false => format!("@{text}"),
    }
}

/// Makes the files among `dropped` that `text` mentions attachments, for a
/// prompt that goes to a server, where their paths name nothing. `text`
/// keeps their names. A folder can't go along and stays as it is.
pub fn attach_mentioned(
    text: &str,
    dropped: &[PathBuf],
) -> Result<(String, Vec<Attachment>), String> {
    let (mut text, mut files) = (text.to_owned(), Vec::new());
    for path in dropped {
        let written = mention(path);
        // Only one no mention can name is written without its `@`.
        let found: Vec<_> = match super::mentions::mentionable(&path.to_string_lossy()) {
            true => super::mentions::tokens(&text)
                .into_iter()
                .map(|t| t.range)
                .filter(|range| text[range.clone()] == written)
                .collect(),
            false => (text.match_indices(&written))
                .map(|(at, _)| at..at + written.len())
                .collect(),
        };
        if found.is_empty() || path.is_dir() {
            continue;
        }
        files.push(video::import_file(path)?);
        let name = path.file_name().unwrap_or(path.as_os_str());
        for range in found.into_iter().rev() {
            text.replace_range(range, &name.to_string_lossy());
        }
    }
    Ok((text, files))
}

/// `path` as a terminal types a dropped file's: shell characters and
/// spaces escaped with a backslash.
fn escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_whitespace() || "\\'\"()[]{}&;|<>$!*?#~`".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Makes `pending`'s attachment, storing its bytes in the store.
pub fn import(paths: &ChannelPaths, pending: Pending) -> Result<Attachment, String> {
    match pending {
        Pending::Image { bytes, name } => import_image::bytes(paths, bytes, name),
        Pending::ImageFile(path) => import_image::file(paths, &path),
        Pending::Video(path) => video::import(paths, &path),
        Pending::File(path) => video::import_file(&path),
        Pending::Text(text) => import_text(paths, &text, None),
        Pending::Terminal(SelectedText { text, from }) => import_text(paths, &text, Some(from)),
    }
}

/// Whether what `a` shows can be read on this machine, for a prompt in a
/// chat on `host`: always for a chat here, which says itself what is gone.
/// One of a server's is if its file went there from here, as a name in the
/// store stands for one content only. Of a video its still or the file it was
/// copied from will do, and another file shows only its name.
pub fn is_here(host: &crate::hosts::HostId, a: &Attachment, cx: &App) -> bool {
    host.is_local()
        || matches!(a, Attachment::File { .. })
        || (a.blob().zip(paths(cx))).is_some_and(|(blob, paths)| {
            chasm_core::attachments::path(&paths, blob.as_str()).is_file()
        })
        || origin_is_here(a)
}

/// Whether the file that `a` is or was copied from is on this machine, of
/// the size it had. One of its path may be another's.
pub fn origin_is_here(a: &Attachment) -> bool {
    let (Attachment::Video { bytes, .. } | Attachment::File { bytes, .. }) = a else {
        return false;
    };
    (a.origin().or(a.path()))
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|m| m.is_file() && m.len() == *bytes)
}

fn import_text(
    paths: &ChannelPaths,
    text: &str,
    terminal: Option<TerminalSource>,
) -> Result<Attachment, String> {
    let id = chasm_core::attachments::store(paths, text.as_bytes())
        .map_err(|e| format!("cannot store the text: {e}"))?;
    Ok(Attachment::Text {
        blob: id.parse()?,
        bytes: text.len() as u64,
        lines: text.lines().count().max(1) as u32,
        terminal,
    })
}

/// `attachments` in a few words, for a row that shows only text: "2
/// images · video · pasted text".
pub fn summary(attachments: &[Attachment]) -> Option<String> {
    let count = |kind: fn(&Attachment) -> bool| attachments.iter().filter(|a| kind(a)).count();
    let images = count(|a| matches!(a, Attachment::Image { .. }));
    let videos = count(|a| matches!(a, Attachment::Video { .. }));
    let files = count(|a| matches!(a, Attachment::File { .. }));
    let texts = count(|a| matches!(a, Attachment::Text { terminal: None, .. }));
    let terminals = count(|a| a.terminal().is_some());
    let mut parts = Vec::new();
    match images {
        0 => {}
        1 => parts.push("1 image".to_owned()),
        n => parts.push(format!("{n} images")),
    }
    match videos {
        0 => {}
        1 => parts.push("video".to_owned()),
        n => parts.push(format!("{n} videos")),
    }
    match files {
        0 => {}
        1 => parts.push("1 file".to_owned()),
        n => parts.push(format!("{n} files")),
    }
    match texts {
        0 => {}
        1 => parts.push("pasted text".to_owned()),
        n => parts.push(format!("{n} pasted texts")),
    }
    match terminals {
        0 => {}
        1 => parts.push("terminal output".to_owned()),
        n => parts.push(format!("{n} terminal outputs")),
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `text`, with a summary of `attachments` after it.
pub fn with_summary(text: &str, attachments: &[Attachment]) -> String {
    match (summary(attachments), text.trim().is_empty()) {
        (None, _) => text.to_owned(),
        (Some(s), true) => s,
        (Some(s), false) => format!("{text} · {s}"),
    }
}

/// An image attachment's picture, or a video's still, `w`×`h` design
/// pixels with corners of `radius`, or a placeholder for one whose file is
/// gone or a video without a still.
fn picture(
    a: &Attachment,
    w: f32,
    h: f32,
    radius: Pixels,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let (shown, glyph) = match a {
        Attachment::Video { poster, .. } => (
            poster.as_ref().and_then(|p| {
                let still = video::poster_image(p);
                images::thumbnail(&still, window, cx)
            }),
            Icon::Video,
        ),
        Attachment::File { .. } => (None, Icon::File),
        _ => (images::thumbnail(a, window, cx), Icon::Image),
    };
    match shown {
        Some(source) => cropped(source, w, h, radius).into_any_element(),
        None => div()
            .w(style::r(w))
            .h(style::r(h))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .bg(style::panel2())
            .child(icon(glyph, style::r((w.min(h) * 0.6).min(16.))).text_color(style::faint()))
            .into_any_element(),
    }
}

/// `image` filling a box of `w`×`h` design pixels with corners of
/// `radius`, cropped to it.
pub(super) fn cropped(image: impl Into<gpui::ImageSource>, w: f32, h: f32, radius: Pixels) -> Div {
    // The box clips the picture: an image's own aspect ratio must not
    // size it, so it fills a box of the given size and is cropped to it.
    div()
        .w(style::r(w))
        .h(style::r(h))
        .flex_none()
        .overflow_hidden()
        .rounded(radius)
        .child(
            img(image)
                .size_full()
                .aspect_ratio(w / h)
                .rounded(radius)
                .object_fit(ObjectFit::Cover),
        )
}

/// The decoded image bytes chats keep in memory: see
/// [`images::decoded_bytes`].
pub fn decoded_image_bytes(cx: &App) -> usize {
    images::decoded_bytes(cx)
}

/// A pasted text's whole contents, as UTF-8 with any invalid bytes
/// replaced; `None` once its file is gone.
pub fn pasted_text(blob: &BlobId, cx: &App) -> Option<String> {
    let paths = paths(cx)?;
    let bytes = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str())).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// What an open chip shows of pasted text `blob`: up to [`SHOWN_BYTES`]
/// of it, ending on a line where it can. The first ask starts reading it,
/// and the windows draw again when it is read.
pub(super) fn open_text(blob: &BlobId, cx: &mut App) -> TextPreview {
    let (preview, read) = open_text_read(blob, cx);
    if let Some(read) = read {
        read.detach();
    }
    preview
}

/// As [`open_text`], with the read under way if this began it. Dropped, it
/// stops.
fn open_text_read(blob: &BlobId, cx: &mut App) -> (TextPreview, Option<gpui::Task<()>>) {
    let preview = |text| TextPreview {
        blob: blob.clone(),
        text,
    };
    if let Some(text) = cx
        .default_global::<Texts>()
        .read
        .get(blob)
        .and_then(|w| w.upgrade())
    {
        return (preview(text), None);
    }
    let Some(paths) = paths(cx) else {
        return (preview(cx.new(|_| Pasted::Gone)), None);
    };
    let text = cx.new(|cx| {
        let blob = blob.clone();
        let id = cx.entity_id();
        cx.on_release(move |_, cx| {
            let read = &mut cx.default_global::<Texts>().read;
            if read.get(&blob).is_some_and(|entry| entry.entity_id() == id) {
                read.remove(&blob);
            }
        })
        .detach();
        Pasted::Loading
    });
    cx.default_global::<Texts>()
        .read
        .insert(blob.clone(), text.downgrade());
    let path = chasm_core::attachments::path(&paths, blob.as_str());
    let read = cx.background_spawn(async move { read_shown(&path) });
    let opened = preview(text.clone());
    let read = cx.spawn(async move |cx| {
        let pasted = read.await.map_or(Pasted::Gone, Pasted::Shown);
        let bytes = pasted.shown().map_or(0, |shown| shown.text.len());
        cx.update(|cx| {
            text.update(cx, |state, _| *state = pasted);
            cx.default_global::<Texts>().finished(text, bytes);
            cx.refresh_windows();
        });
    });
    (opened, Some(read))
}

/// How many pasted texts have finished reading, to tell when what
/// [`TextPreview::shown`] gives may have changed.
pub(super) fn texts_settled(cx: &App) -> u64 {
    cx.try_global::<Texts>().map_or(0, |t| t.settled)
}

/// What a chip shows of the text at `path`, reading no more of it than
/// that and a byte to tell whether it goes on.
fn read_shown(path: &Path) -> std::io::Result<Shown> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(SHOWN_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(shown(bytes))
}

/// What a chip shows of a text that starts with `bytes`: all of them if
/// there are at most [`SHOWN_BYTES`], else up to the last line within
/// that.
fn shown(mut bytes: Vec<u8>) -> Shown {
    let cut = bytes.len() > SHOWN_BYTES;
    if cut {
        bytes.truncate(SHOWN_BYTES);
        let end = match bytes.iter().rposition(|b| *b == b'\n') {
            Some(end) => end,
            None => whole_chars(&bytes),
        };
        bytes.truncate(end);
    }
    let text = String::from_utf8_lossy(&bytes);
    Shown {
        text: text.trim_end_matches('\n').to_owned().into(),
        cut,
    }
}

/// How much of `bytes` is left with a character a cut split at its end
/// left out.
fn whole_chars(bytes: &[u8]) -> usize {
    let tail = bytes.len().saturating_sub(4);
    let lead = (tail..bytes.len())
        .rev()
        .find(|i| bytes[*i] & 0b1100_0000 != 0b1000_0000);
    match lead {
        Some(lead) if std::str::from_utf8(&bytes[lead..]).is_err() => lead,
        _ => bytes.len(),
    }
}

/// Said in place of a text that can't be read.
pub(super) const TEXT_GONE: &str = "The text's file is gone from Chasm's store.";

/// What text `a` is called, with its glyph: a paste, or the terminal it is
/// from.
pub(super) fn text_title(a: &Attachment) -> (Icon, String) {
    match a.terminal() {
        Some(from) => (Icon::Terminal, from.label()),
        None => (Icon::Paste, "Pasted text".to_owned()),
    }
}

/// How long a text is: "14 lines".
fn line_count(lines: u32) -> String {
    let unit = if lines == 1 { "line" } else { "lines" };
    format!("{} {unit}", crate::fmt::thousands(lines.into()))
}

/// The chevron of a pasted text's chip, which opens its contents below.
fn opener(open: bool) -> AnyElement {
    let glyph = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    icon(glyph, style::icon::I11)
        .text_color(style::faint())
        .into_any_element()
}

/// What Insert as text does.
pub type OnEdit = Box<dyn Fn(&mut gpui::Window, &mut App)>;

/// A sent pasted text's contents under its chip: a header with the `copy`
/// control over
/// `body`, whose text is [`pasted_body`]. One whose file is gone says so.
pub fn pasted_panel(a: &Attachment, copy: Stateful<Div>, pasted: &Pasted, body: AnyElement) -> Div {
    let title = match a.terminal() {
        Some(from) => format!("{} · {}", from.label(), crate::paths::tilde(&from.dir)),
        None => "Pasted text".to_owned(),
    };
    let shown = pasted.shown();
    let header = div()
        .flex()
        .items_center()
        .h(style::height::H26)
        .pl(style::space::S10)
        .pr(style::space::S4)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(SharedString::from(title)),
        )
        .children(
            shown
                .is_some()
                .then_some(copy.bg(gpui::transparent_black())),
        );
    let cut = shown.is_some_and(|s| s.cut);
    div()
        .w_full()
        .flex()
        .flex_col()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R8)
        .overflow_hidden()
        .child(header)
        .child(body)
        .children(cut.then(|| {
            div()
                .px(style::space::S10)
                .py(style::space::S5)
                .border_t_1()
                .border_color(style::border())
                .bg(style::panel())
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child("Later lines not shown · Copy copies all of it")
        }))
}

/// The text of a pasted text's panel, in the code face, its paragraph
/// `select`'s; or why there is none.
pub fn pasted_body(pasted: &Pasted, select: Option<Select>) -> Div {
    let body = div()
        .border_t_1()
        .border_color(style::border())
        .bg(style::well())
        .pt(style::space::S8)
        .pb(style::space::S9)
        .pl(style::space::S10)
        .pr(style::space::S12);
    match pasted {
        Pasted::Shown(shown) => body
            .ty(style::ty::CAPTION.code())
            .text_color(style::text2())
            .child(
                chasm_ui::inline_text::InlineText::new(vec![chasm_ui::inline_text::Segment {
                    text: shown.text.clone(),
                    ..Default::default()
                }])
                .selectable(select),
            ),
        Pasted::Loading => body
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child("Loading…"),
        Pasted::Gone => body
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(TEXT_GONE),
    }
}

/// A sent text's chip, which opens its contents below on a click.
fn sent_chip(id: ElementId, a: &Attachment, bytes: u64, lines: u32, open: bool) -> Stateful<Div> {
    let (glyph, title) = text_title(a);
    let lead = icon(glyph, style::icon::I12).text_color(style::faint());
    let detail = format!("{} · {}", line_count(lines), crate::fmt::bytes(bytes));
    div()
        .id(id)
        .flex_none()
        .h(style::height::H26)
        .pl(style::r(9.))
        .pr(style::r(7.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R6)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .cursor_pointer()
        .hover(|s| s.bg(style::panel2()))
        .child(lead)
        .child(div().min_w_0().truncate().child(SharedString::from(title)))
        .child(
            div()
                .flex_none()
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
        .child(opener(open))
}

/// A composer chip (`.chip`) for `a`, what has no picture to show as a
/// [`tiles`] tile: a video without a still. Its × removes it, a click
/// opens the video, and it is ringed if `picked` for a key to remove. While
/// `busy`, on its way to a server, a spinner stands for its glyph and how far
/// it is for its length.
#[allow(clippy::too_many_arguments)]
pub(super) fn chip(
    id: usize,
    a: &Attachment,
    picked: bool,
    busy: Option<tiles::Busy>,
    on_open: impl Fn(&mut Window, &mut App) + 'static,
    on_remove: impl Fn(&mut App) + 'static,
    window: &Window,
    cx: &mut App,
) -> Stateful<Div> {
    let detail = match a {
        Attachment::Image {
            width,
            height,
            bytes,
            ..
        } => format!("{width}×{height} · {}", crate::fmt::bytes(*bytes)),
        Attachment::Text { bytes, lines, .. } => {
            format!("{} · {}", line_count(*lines), crate::fmt::bytes(*bytes))
        }
        Attachment::Video {
            bytes, duration_ms, ..
        } => video::detail(*duration_ms, *bytes),
        Attachment::File { bytes, .. } => crate::fmt::bytes(*bytes),
    };
    let detail = match busy.and_then(|b| b.percent) {
        Some(percent) => format!("{percent}%"),
        None => detail,
    };
    let lead = match busy {
        Some(_) => div()
            .debug_selector(move || format!("attachment-busy-{id}"))
            .size(style::r(18.))
            .flex()
            .items_center()
            .justify_center()
            .child(crate::icons::status_icon(
                Icon::StatusRunning,
                style::icon::I12,
                style::muted(),
            ))
            .into_any_element(),
        None => picture(a, 18., 18., style::radius::R3, window, cx),
    };
    let path = (a.origin().or(a.path())).map(|p| SharedString::from(p.to_owned()));
    div()
        .id(("attachment", id))
        .debug_selector(move || format!("attachment-{id}"))
        .flex_none()
        .max_w(style::r(260.))
        .h(style::height::H26)
        .pl(style::r(5.))
        .pr(style::r(3.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R6)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .when(picked, |chip| {
            chip.border_color(style::accent())
                .bg(style::mix(style::accent(), 0.14, style::panel()))
                .text_color(style::text())
        })
        .child(div().flex_none().child(lead))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(SharedString::from(a.label())),
        )
        .child(
            div()
                .flex_none()
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
        .when_some(path, |chip, path| {
            chip.cursor_pointer()
                .hover(|s| s.bg(style::panel2()))
                .tooltip(move |_, cx| crate::tooltip::text(path.clone(), cx))
                .on_click(move |_, window, cx| on_open(window, cx))
        })
        .child(
            div()
                .id(("attachment-remove", id))
                .debug_selector(move || format!("attachment-remove-{id}"))
                .flex_none()
                .p(style::r(3.))
                .rounded(style::radius::R4)
                .cursor_pointer()
                .hover(|s| s.bg(style::panel2()))
                .child(icon(Icon::X, style::icon::I11).text_color(style::muted()))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    on_remove(cx)
                }),
        )
}

/// `a` in a one-line row beside a prompt's text: its picture or its kind's
/// glyph, then, if `named`, what it is called.
pub fn inline_chip(a: &Attachment, named: bool, window: &Window, cx: &mut App) -> Div {
    let (lead, title): (AnyElement, String) = match a {
        Attachment::Image { name, .. } => (
            picture(a, 16., 16., style::radius::R3, window, cx),
            name.clone().unwrap_or_else(|| "Image".to_owned()),
        ),
        Attachment::Text { lines, .. } => {
            let (glyph, title) = text_title(a);
            (
                icon(glyph, style::icon::I12)
                    .text_color(style::faint())
                    .into_any_element(),
                format!("{title} · {}", line_count(*lines)),
            )
        }
        Attachment::Video { .. } | Attachment::File { .. } => (
            picture(a, 16., 16., style::radius::R3, window, cx),
            a.label(),
        ),
    };
    div()
        .flex_none()
        .max_w(style::r(200.))
        .h(style::height::H22)
        .px(style::r(3.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R5)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .child(div().flex_none().child(lead))
        .when(named, |chip| {
            chip.pr(style::r(7.))
                .child(div().min_w_0().truncate().child(SharedString::from(title)))
        })
}

pub(super) fn thumbnail_size(width: u32, height: u32) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (240. / w).min(160. / h).min(1.);
    ((w * scale).max(24.), (h * scale).max(24.))
}

/// The images of a sent prompt, as thumbnails above its text, which
/// `on_view` shows at full size by its index, its videos as stills or
/// chips and its other files as chips, which `on_file` opens, and a chip for
/// each pasted text, which `on_open` opens or closes by its index, open if `open` says
/// so. One that `instead` gives something for shows as that.
#[allow(clippy::too_many_arguments)]
pub fn thumbnails(
    attachments: &[Attachment],
    instead: &dyn Fn(usize, &Attachment) -> Option<AnyElement>,
    open: &dyn Fn(usize) -> bool,
    on_open: impl Fn(usize, &mut App) + Clone + 'static,
    on_view: impl Fn(usize, &mut gpui::Window, &mut App) + Clone + 'static,
    on_file: impl Fn(usize, &mut App) + Clone + 'static,
    on_menu: impl Fn(usize, gpui::Point<gpui::Pixels>, &mut App) + Clone + 'static,
    window: &Window,
    cx: &mut App,
) -> Option<AnyElement> {
    if attachments.is_empty() {
        return None;
    }
    let mut item = |i: usize, a: &Attachment| match a {
        Attachment::Image { width, height, .. } => {
            let (w, h) = thumbnail_size(*width, *height);
            let (on_view, on_menu) = (on_view.clone(), on_menu.clone());
            div()
                .id(("image", i))
                .debug_selector(move || format!("sent-image-{i}"))
                .flex_none()
                .rounded(style::radius::R8)
                .border_1()
                .border_color(style::border())
                .cursor_pointer()
                .hover(|s| s.border_color(style::edge()))
                .on_click(move |_, window, cx| on_view(i, window, cx))
                .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                    cx.stop_propagation();
                    on_menu(i, event.position, cx)
                })
                .child(picture(a, w, h, style::radius::R7, window, cx))
                .into_any_element()
        }
        Attachment::Text { bytes, lines, .. } => {
            let on_open = on_open.clone();
            sent_chip(("pasted", i).into(), a, *bytes, *lines, open(i))
                .on_click(move |_, _, cx| on_open(i, cx))
                .into_any_element()
        }
        Attachment::Video { .. } | Attachment::File { .. } => {
            let on_file = on_file.clone();
            sent_file(i, a, window, cx)
                .on_click(move |_, _, cx| on_file(i, cx))
                .into_any_element()
        }
    };
    let items: Vec<AnyElement> = (attachments.iter().enumerate())
        .map(|(i, a)| instead(i, a).unwrap_or_else(|| item(i, a)))
        .collect();
    Some(
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(style::space::S6)
            .children(items)
            .into_any_element(),
    )
}

/// A sent video in the transcript: its still, with a play mark and its
/// name and duration under it, or without a still a chip with its icon, as
/// any other file is.
fn sent_file(i: usize, a: &Attachment, window: &Window, cx: &mut App) -> Stateful<Div> {
    let label = SharedString::from(a.label());
    let card = match a {
        Attachment::Video {
            bytes,
            duration_ms,
            poster,
            ..
        } => {
            let still = poster.as_ref().map(|poster| {
                let (w, h) = thumbnail_size(poster.width, poster.height);
                picture(a, w, h, style::radius::R7, window, cx)
            });
            video_card(label, video::detail(*duration_ms, *bytes).into(), still)
        }
        Attachment::File { bytes, .. } => {
            file_chip(Icon::File, label, crate::fmt::bytes(*bytes).into())
        }
        Attachment::Image { .. } | Attachment::Text { .. } => div(),
    };
    let tip = SharedString::from(a.path().unwrap_or_default().to_owned());
    card.id(("video", i))
        .debug_selector(move || format!("sent-file-{i}"))
        .flex_none()
        .cursor_pointer()
        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
}

/// A file as a chip: its kind's `glyph`, `label` and `detail`.
fn file_chip(glyph: Icon, label: SharedString, detail: SharedString) -> Div {
    div()
        .h(style::height::H26)
        .max_w(style::r(260.))
        .pl(style::r(9.))
        .pr(style::r(9.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R6)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .hover(|s| s.bg(style::panel2()))
        .child(icon(glyph, style::icon::I12).text_color(style::faint()))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
        .child(div().flex_none().text_color(style::faint()).child(detail))
}

/// A video's card: its `still` with a play mark and `label` and `detail`
/// over its foot, or without a still a chip with its icon, `label` and
/// `detail`.
pub(super) fn video_card(
    label: SharedString,
    detail: SharedString,
    still: Option<AnyElement>,
) -> Div {
    let Some(picture) = still else {
        return file_chip(Icon::Video, label, detail);
    };
    let play = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(style::r(28.))
                .rounded_full()
                .bg(style::over_picture::scrim())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Play, style::icon::I12).text_color(style::over_picture::ink())),
        );
    let caption = div()
        .absolute()
        .bottom(style::r(4.))
        .left(style::r(4.))
        .right(style::r(4.))
        .flex()
        .gap(style::r(5.))
        .ty(style::ty::CAPTION)
        .child(
            div()
                .min_w_0()
                .px(style::r(5.))
                .rounded(style::radius::R4)
                .bg(style::over_picture::scrim())
                .text_color(style::over_picture::ink())
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .px(style::r(5.))
                .rounded(style::radius::R4)
                .bg(style::over_picture::scrim())
                .text_color(style::over_picture::ink())
                .child(detail),
        );
    div()
        .relative()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::border())
        .hover(|s| s.border_color(style::edge()))
        .child(picture)
        .child(play)
        .child(caption)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;
    use image::ImageFormat as Format;
    use std::io::Cursor;

    fn paths(home: &Path) -> ChannelPaths {
        ChannelPaths::new(Channel::parse("dev-attach").unwrap(), home, 501)
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 7]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), Format::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_long_paste_shows_its_start_up_to_a_line_and_a_short_one_whole() {
        let short = shown(b"a\nb\n".to_vec());
        assert_eq!((short.text.as_ref(), short.cut), ("a\nb", false));
        let line = format!("{}\n", "é".repeat(99));
        let long = shown(line.repeat(SHOWN_BYTES / line.len() + 2).into_bytes());
        assert!(long.cut);
        assert!(long.text.len() <= SHOWN_BYTES);
        assert!(long.text.lines().all(|l| l == line.trim_end()));
    }

    #[test]
    fn a_long_line_is_cut_between_characters() {
        // "é" is two bytes, so the cut falls inside one.
        let long = shown(format!("a{}", "é".repeat(SHOWN_BYTES)).into_bytes());
        assert!(long.cut);
        assert_eq!(long.text.len(), SHOWN_BYTES - 1);
        assert!(!long.text.contains('\u{fffd}'));
    }

    #[test]
    fn only_the_shown_start_of_a_pasted_text_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob");
        std::fs::write(&path, "x\n".repeat(SHOWN_BYTES)).unwrap();
        let read = read_shown(&path).unwrap();
        assert!(read.cut);
        assert_eq!(read.text.len(), SHOWN_BYTES - 1);
        std::fs::write(&path, "short\n").unwrap();
        let read = read_shown(&path).unwrap();
        assert_eq!((read.text.as_ref(), read.cut), ("short", false));
    }

    #[gpui::test]
    fn open_pastes_share_reads_and_outlive_the_recent_preview_budget(
        cx: &mut gpui::TestAppContext,
    ) {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        cx.update(|cx| init(paths.clone(), cx));
        // Lossy conversion expands invalid bytes to three-byte replacement characters.
        let mut bytes = vec![0xff; SHOWN_BYTES];
        let mut chips = Vec::new();
        for i in 0..=RECENT_TEXTS {
            bytes[0] = i as u8;
            let blob: BlobId = chasm_core::attachments::store(&paths, &bytes)
                .unwrap()
                .parse()
                .unwrap();
            chips.push(cx.update(|cx| {
                let first = open_text(&blob, cx);
                assert_eq!(open_text(&blob, cx).text, first.text);
                first
            }));
        }
        cx.run_until_parked();
        cx.update(|cx| {
            let texts = cx.global::<Texts>();
            assert_eq!(texts.settled as usize, chips.len());
            assert!(texts.recent.len() < RECENT_TEXTS);
            assert!(texts.recent.iter().map(|(_, size)| size).sum::<usize>() <= RECENT_TEXT_BYTES);
            for chip in &chips {
                assert_eq!(open_text(&chip.blob, cx).text, chip.text);
                assert!(chip.shown(cx).shown().unwrap().text.len() > SHOWN_BYTES);
            }
        });
        cx.update(|_| drop(chips));
        cx.update(|cx| {
            let texts = cx.global::<Texts>();
            assert_eq!(texts.read.len(), texts.recent.len());
            for i in 0..=RECENT_TEXTS {
                let missing = format!("{i:064x}").parse().unwrap();
                open_text(&missing, cx);
            }
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(cx.global::<Texts>().read.len(), RECENT_TEXTS));
    }

    #[gpui::test]
    fn previews_are_read_off_the_main_thread(cx: &mut gpui::TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let text: BlobId = (chasm_core::attachments::store(&paths, b"hello\n").unwrap())
            .parse()
            .unwrap();
        let image = import(
            &paths,
            Pending::Image {
                bytes: png(4, 3),
                name: None,
            },
        )
        .unwrap();
        cx.update(|cx| init(paths, cx));

        assert!(matches!(
            cx.update(|cx| open_text(&text, cx).shown(cx)),
            Pasted::Loading
        ));
        assert!(
            cx.update(|cx| images::for_bounds(&image, (480, 320), cx))
                .is_none()
        );
        cx.run_until_parked();
        let Pasted::Shown(shown) = cx.update(|cx| open_text(&text, cx).shown(cx)) else {
            panic!("the text wasn't read");
        };
        assert_eq!((shown.text.as_ref(), shown.cut), ("hello", false));
        assert!(
            cx.update(|cx| images::for_bounds(&image, (480, 320), cx))
                .is_some()
        );

        let gone: BlobId = "f".repeat(64).parse().unwrap();
        cx.update(|cx| open_text(&gone, cx));
        cx.run_until_parked();
        assert!(matches!(
            cx.update(|cx| open_text(&gone, cx).shown(cx)),
            Pasted::Gone
        ));
    }

    #[gpui::test]
    fn zoom_upgrades_the_thumbnail_and_evicts_its_old_atlas_entry(cx: &mut gpui::TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let a = import_image::bytes(&paths, png(900, 600), None).unwrap();
        cx.update(|cx| init(paths, cx));
        let cx = cx.add_empty_window();
        let preview = |cx: &mut gpui::VisualTestContext, scale: f32| {
            cx.update(|window, cx| {
                window.set_rem_size(chasm_ui::tokens::REM * (scale / window.scale_factor()));
                images::thumbnail(&a, window, cx)
            })
        };
        assert!(preview(cx, 1.).is_none());
        cx.run_until_parked();
        let first = preview(cx, 1.).unwrap();
        assert_eq!(first.size(0), gpui::size(240.into(), 160.into()));
        cx.draw(
            gpui::Point::default(),
            gpui::size(gpui::px(240.), gpui::px(160.)),
            |_, _| img(first.clone()).size_full().into_any_element(),
        );
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&first)));
        assert_eq!(preview(cx, 2.).unwrap().id, first.id);
        cx.run_until_parked();
        let sharp = preview(cx, 2.).unwrap();
        assert_eq!(sharp.size(0), gpui::size(480.into(), 320.into()));
        assert_eq!(preview(cx, 1.).unwrap().id, sharp.id);
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&first)));
    }

    #[test]
    fn a_small_png_is_stored_as_is_and_a_large_one_scaled_down() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let small = png(40, 30);
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, small.clone());
        let mut item = gpui::ClipboardItem::new_image(&image);
        let Some(Intake::Files(mut files)) = pasted(&mut item, false).unwrap().pop() else {
            panic!("expected an image paste");
        };
        let a = import(&paths, files.pop().unwrap()).unwrap();
        let Attachment::Image {
            blob,
            media_type,
            width,
            height,
            bytes,
            ..
        } = &a
        else {
            panic!("{a:?}")
        };
        assert_eq!(
            (media_type.as_str(), *width, *height),
            ("image/png", 40, 30)
        );
        assert_eq!(*bytes, small.len() as u64);
        let stored = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str())).unwrap();
        assert_eq!(stored, small);

        let path = home.path().join("big.png");
        std::fs::write(&path, png(1600, 800)).unwrap();
        let big = import(&paths, Pending::ImageFile(path)).unwrap();
        assert!(matches!(
            big,
            Attachment::Image {
                width: 1568,
                height: 784,
                ..
            }
        ));
    }

    #[test]
    fn a_tiff_becomes_a_png() {
        let home = tempfile::tempdir().unwrap();
        let image = image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]));
        let mut tiff = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut tiff), Format::Tiff)
            .unwrap();
        let a = import(
            &paths(home.path()),
            Pending::Image {
                bytes: tiff,
                name: None,
            },
        )
        .unwrap();
        assert!(matches!(a, Attachment::Image { ref media_type, .. } if media_type == "image/png"));
    }

    #[test]
    fn drops_split_images_from_paths() {
        let got = dropped(
            &[
                PathBuf::from("/tmp/a b.png"),
                PathBuf::from("/tmp/notes (1).txt"),
                PathBuf::from("/tmp/x.rs"),
            ],
            false,
        );
        assert_eq!(
            got,
            [
                Intake::Files(vec![Pending::ImageFile("/tmp/a b.png".into())]),
                Intake::Mentions {
                    text: "@\"/tmp/notes (1).txt\" @/tmp/x.rs ".into(),
                    paths: vec!["/tmp/notes (1).txt".into(), "/tmp/x.rs".into()],
                },
            ]
        );
    }

    #[test]
    fn dropped_files_and_folders_become_mentions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a folder");
        std::fs::create_dir(&folder).unwrap();
        let plain = dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let shown = |p: &Path| p.to_string_lossy().into_owned();
        let got = dropped(
            &[
                folder.clone(),
                plain.clone(),
                PathBuf::from("/tmp/SECURITY-AUDIT.md"),
                PathBuf::from("/tmp/odd\"name.md"),
            ],
            false,
        );
        assert_eq!(
            got,
            [Intake::Mentions {
                text: format!(
                    "@\"{}/\" @{}/ @/tmp/SECURITY-AUDIT.md /tmp/odd\\\"name.md ",
                    shown(&folder),
                    shown(&plain),
                ),
                paths: vec![
                    folder.clone(),
                    plain.clone(),
                    "/tmp/SECURITY-AUDIT.md".into(),
                    "/tmp/odd\"name.md".into(),
                ],
            }]
        );
        // Each mention reads back as the path dropped.
        let Intake::Mentions { text, .. } = &got[0] else {
            unreachable!()
        };
        let typed: Vec<_> = (super::super::mentions::tokens(text).into_iter())
            .filter_map(|t| match t.kind {
                super::super::mentions::Token::Path(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(
            typed,
            [
                format!("{}/", shown(&folder)),
                format!("{}/", shown(&plain)),
                "/tmp/SECURITY-AUDIT.md".to_owned(),
            ]
        );
    }

    #[test]
    fn drops_and_copied_files_attach_videos_by_path() {
        let absolute = |path: &str| {
            if cfg!(windows) {
                format!("C:{path}")
            } else {
                path.to_owned()
            }
        };
        let got = dropped(
            &[
                PathBuf::from(absolute("/Movies/Back to Bug/clip 1.MP4")),
                PathBuf::from("/tmp/a.png"),
                PathBuf::from(absolute("/tmp/b.mov")),
                PathBuf::from("relative.webm"),
                PathBuf::from("/tmp/notes.txt"),
            ],
            false,
        );
        assert_eq!(
            got,
            [
                Intake::Files(vec![
                    Pending::Video(absolute("/Movies/Back to Bug/clip 1.MP4").into()),
                    Pending::ImageFile("/tmp/a.png".into()),
                    Pending::Video(absolute("/tmp/b.mov").into()),
                ]),
                Intake::Mentions {
                    text: "@relative.webm @/tmp/notes.txt ".into(),
                    paths: vec!["relative.webm".into(), "/tmp/notes.txt".into()],
                },
            ]
        );
        // Files copied in Finder paste as a drop does.
        let mut copied = gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![PathBuf::from(absolute("/tmp/c.webm"))].into(),
            ))],
        };
        assert_eq!(
            pasted(&mut copied, false),
            Some(vec![Intake::Files(vec![Pending::Video(
                absolute("/tmp/c.webm").into()
            )])])
        );
    }

    #[test]
    fn a_pasted_path_of_a_video_here_attaches_it_in_any_chat() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("a clip.mp4");
        std::fs::write(&clip, b"x").unwrap();
        for remote in [false, true] {
            let text = clip.to_str().unwrap().to_owned();
            assert_eq!(
                pasted(&mut gpui::ClipboardItem::new_string(text), remote),
                Some(vec![Intake::Files(vec![Pending::Video(clip.clone())])])
            );
            // One that isn't here may be the server's.
            let there = gpui::ClipboardItem::new_string("/srv/none/a.mp4".into());
            assert_eq!(pasted(&mut there.clone(), remote), None);
        }
    }

    #[test]
    fn a_terminal_s_text_is_stored_with_its_source_however_large() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let from = TerminalSource::new("just dev", "/repo");
        let text = "a line of output\n".repeat(200_000);
        let selected = SelectedText {
            text: text.clone(),
            from: from.clone(),
        };
        let made = import(&paths, Pending::Terminal(selected)).unwrap();
        let Attachment::Text {
            blob,
            bytes,
            lines,
            terminal,
        } = &made
        else {
            panic!("{made:?}")
        };
        assert_eq!((*bytes, *lines), (text.len() as u64, 200_000));
        assert_eq!(terminal.as_ref(), Some(&from));
        let file = chasm_core::attachments::path(&paths, blob.as_str());
        assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        assert_eq!(
            chasm_model::by_file("", std::slice::from_ref(&made)).pasted,
            [0]
        );
        assert_eq!(with_summary("why", &[made]), "why · terminal output");
    }

    #[test]
    fn only_a_large_paste_becomes_a_chip() {
        let mut small = gpui::ClipboardItem::new_string("hi".into());
        assert_eq!(pasted(&mut small, false), None);
        let large = "x\n".repeat(LARGE_PASTE);
        let mut item = gpui::ClipboardItem::new_string(large.clone());
        assert_eq!(
            pasted(&mut item, false),
            Some(vec![Intake::Files(vec![Pending::Text(large)])])
        );
    }

    #[test]
    fn summaries() {
        let blob: BlobId = "a".repeat(64).parse().unwrap();
        let image = Attachment::Image {
            blob: blob.clone(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        let text = Attachment::Text {
            blob,
            bytes: 1,
            lines: 1,
            terminal: None,
        };
        assert_eq!(with_summary("hi", &[]), "hi");
        assert_eq!(with_summary("", std::slice::from_ref(&image)), "1 image");
        assert_eq!(
            with_summary("look", &[image.clone(), image, text]),
            "look · 2 images · pasted text"
        );
        let video = Attachment::Video {
            path: "/m/a.mp4".into(),
            bytes: 1,
            duration_ms: None,
            poster: None,
            origin: None,
        };
        assert_eq!(
            with_summary("why", &[video.clone(), video.clone()]),
            "why · 2 videos"
        );
        assert_eq!(with_summary("", &[video]), "video");
    }
}
