//! A prompt's attachments in the app: taking pasted and dropped images and
//! large pastes into the channel's attachment store, the composer's chips
//! for them, the sent images' thumbnails in the transcript, and a pasted
//! text's contents under its chip.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, BlobId};
use chasm_ui::selectable::Select;
use gpui::{
    AnyElement, App, ClipboardItem, Div, ElementId, Global, Image, ImageFormat, ObjectFit, Pixels,
    SharedString, Stateful, div, img, prelude::*,
};
use image::metadata::Orientation;
use image::{GenericImageView, ImageDecoder, ImageFormat as Format, ImageReader};

use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// A paste longer than this many characters becomes a chip rather than
/// text in the composer: a log or a file's worth, about 150 lines. A
/// prompt written elsewhere stays text to edit, and ⇧⌘V pastes a longer
/// one as text too.
pub const LARGE_PASTE: usize = 10_000;
/// The most bytes an image is sent as: base64 of it stays under the 5 MB
/// Claude takes.
const MAX_IMAGE_BYTES: usize = 3_750_000;
/// An image's longest edge, beyond which it is scaled down: Claude scales
/// larger ones down to about this anyway.
const MAX_EDGE: u32 = 1568;
/// The largest image file read, to scale down.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The most of a pasted text its open chip shows; Copy copies all of it.
const SHOWN_BYTES: usize = 64 * 1024;

/// The channel's paths, for the attachment store.
struct Store(ChannelPaths);

impl Global for Store {}

/// Images read from the store, by blob, for chips and thumbnails.
#[derive(Default)]
struct Images(HashMap<BlobId, Arc<Image>>);

impl Global for Images {}

/// Pasted texts read from the store, as shown, by blob.
#[derive(Default)]
struct Texts(HashMap<BlobId, Shown>);

impl Global for Texts {}

/// What an open chip shows of a pasted text.
#[derive(Clone)]
pub struct Shown {
    pub text: SharedString,
    /// Whether the text goes on past [`SHOWN_BYTES`].
    pub cut: bool,
}

pub fn init(paths: ChannelPaths, cx: &mut App) {
    cx.set_global(Store(paths));
    cx.set_global(Images::default());
}

/// The channel's paths, once [`init`] gave them.
pub fn paths(cx: &App) -> Option<ChannelPaths> {
    cx.try_global::<Store>().map(|s| s.0.clone())
}

/// What a paste or drop brings into the composer.
#[derive(Debug, PartialEq)]
pub enum Intake {
    /// Images and large pastes, to read and store off the main thread.
    Files(Vec<Pending>),
    /// Text to put at the cursor.
    Text(String),
}

/// An attachment to make.
#[derive(Debug, PartialEq)]
pub enum Pending {
    Image {
        bytes: Vec<u8>,
        name: Option<String>,
    },
    ImageFile(PathBuf),
    Text(String),
}

/// What dropped `paths` bring: their images as attachments, and every
/// other path as text, escaped as a terminal pastes a dropped file's.
pub fn dropped(paths: &[PathBuf]) -> Vec<Intake> {
    let (images, others): (Vec<_>, Vec<_>) = paths.iter().partition(|p| is_image_path(p));
    let mut out = Vec::new();
    if !images.is_empty() {
        out.push(Intake::Files(
            images
                .into_iter()
                .map(|p| Pending::ImageFile(p.clone()))
                .collect(),
        ));
    }
    if !others.is_empty() {
        let text = others
            .iter()
            .map(|p| escape_path(&p.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Intake::Text(format!("{text} ")));
    }
    out
}

/// What pasting `item` brings: its image, its files as a drop does, a
/// large text as a chip, or `None` for text the editor pastes itself.
pub fn pasted(item: &gpui::ClipboardItem) -> Option<Vec<Intake>> {
    use gpui::ClipboardEntry;
    let entries = item.entries();
    // Files copied in Finder come with their icons as images: the files
    // win.
    if let Some(paths) = entries.iter().find_map(|e| match e {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return Some(dropped(paths.paths()));
    }
    // An image copied in an app may come with text, such as its name: the
    // image wins.
    let images: Vec<_> = entries
        .iter()
        .filter_map(|e| match e {
            ClipboardEntry::Image(image) => Some(Pending::Image {
                bytes: image.bytes.clone(),
                name: None,
            }),
            _ => None,
        })
        .collect();
    if !images.is_empty() {
        return Some(vec![Intake::Files(images)]);
    }
    let text = item.text()?;
    (text.chars().count() > LARGE_PASTE).then(|| vec![Intake::Files(vec![Pending::Text(text)])])
}

/// Whether `path` names an image by its extension.
fn is_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" | "bmp"
        )
    })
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
        Pending::Image { bytes, name } => import_image(paths, bytes, name),
        Pending::ImageFile(path) => {
            let len = std::fs::metadata(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .len();
            if len > MAX_FILE_BYTES {
                return Err(format!("{} is too large", path.display()));
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            import_image(paths, bytes, name)
        }
        Pending::Text(text) => {
            let id = chasm_core::attachments::store(paths, text.as_bytes())
                .map_err(|e| format!("cannot store the paste: {e}"))?;
            Ok(Attachment::Text {
                blob: id.parse()?,
                bytes: text.len() as u64,
                lines: text.lines().count().max(1) as u32,
            })
        }
    }
}

/// An image as Claude takes it: PNG, JPEG, GIF or WebP, upright, at most
/// [`MAX_EDGE`] on its longest edge and [`MAX_IMAGE_BYTES`] long, as it
/// is if it already is, else turned upright, scaled down and encoded as
/// PNG, or JPEG if a PNG is too long.
fn import_image(
    paths: &ChannelPaths,
    bytes: Vec<u8>,
    name: Option<String>,
) -> Result<Attachment, String> {
    let unreadable = |e: image::ImageError| format!("cannot read the image: {e}");
    let format =
        image::guess_format(&bytes).map_err(|_| "not an image Chasm can read".to_owned())?;
    let mut decoder = ImageReader::with_format(Cursor::new(&bytes), format)
        .into_decoder()
        .map_err(unreadable)?;
    let (width, height) = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let sendable = matches!(
        format,
        Format::Png | Format::Jpeg | Format::Gif | Format::WebP
    );
    let (bytes, format, width, height) = if sendable
        && orientation == Orientation::NoTransforms
        && bytes.len() <= MAX_IMAGE_BYTES
        && width.max(height) <= MAX_EDGE
    {
        drop(decoder);
        (bytes, format, width, height)
    } else {
        let mut image = image::DynamicImage::from_decoder(decoder).map_err(unreadable)?;
        image.apply_orientation(orientation);
        reencode(image)?
    };
    let media_type = format.to_mime_type().to_owned();
    let id = chasm_core::attachments::store(paths, &bytes)
        .map_err(|e| format!("cannot store the image: {e}"))?;
    Ok(Attachment::Image {
        blob: id.parse()?,
        media_type,
        width,
        height,
        bytes: bytes.len() as u64,
        name,
    })
}

fn reencode(mut image: image::DynamicImage) -> Result<(Vec<u8>, Format, u32, u32), String> {
    if image.width().max(image.height()) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle);
    }
    let (width, height) = image.dimensions();
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), Format::Png)
        .map_err(|e| format!("cannot encode the image: {e}"))?;
    if png.len() <= MAX_IMAGE_BYTES {
        return Ok((png, Format::Png, width, height));
    }
    let rgb = image.to_rgb8();
    for quality in [85, 70, 55] {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&rgb)
            .map_err(|e| format!("cannot encode the image: {e}"))?;
        if jpeg.len() <= MAX_IMAGE_BYTES {
            return Ok((jpeg, Format::Jpeg, width, height));
        }
    }
    Err("the image is too detailed to send".to_owned())
}

/// `attachments` in a few words, for a row that shows only text: "2
/// images · pasted text".
pub fn summary(attachments: &[Attachment]) -> Option<String> {
    let images = attachments.iter().filter(|a| a.is_image()).count();
    let texts = attachments.len() - images;
    let mut parts = Vec::new();
    match images {
        0 => {}
        1 => parts.push("1 image".to_owned()),
        n => parts.push(format!("{n} images")),
    }
    match texts {
        0 => {}
        1 => parts.push("pasted text".to_owned()),
        n => parts.push(format!("{n} pasted texts")),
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

fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The image `blob` of `media_type`, read from the store once.
fn image(blob: &BlobId, media_type: &str, cx: &mut App) -> Option<Arc<Image>> {
    if let Some(cached) = cx.try_global::<Images>().and_then(|i| i.0.get(blob)) {
        return Some(cached.clone());
    }
    let paths = paths(cx)?;
    let format = match media_type {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    // One not there yet is looked for again when next drawn.
    let loaded = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str()))
        .ok()
        .map(|bytes| Arc::new(Image::from_bytes(format, bytes)))?;
    cx.default_global::<Images>()
        .0
        .insert(blob.clone(), loaded.clone());
    Some(loaded)
}

/// An image attachment's picture, `w`×`h` design pixels with corners of
/// `radius`, or a placeholder for one whose file is gone.
fn picture(a: &Attachment, w: f32, h: f32, radius: Pixels, cx: &mut App) -> AnyElement {
    let source = match a {
        Attachment::Image {
            blob, media_type, ..
        } => image(blob, media_type, cx),
        Attachment::Text { .. } => None,
    };
    match source {
        // The box clips the picture: an image's own aspect ratio must not
        // size it, so it fills a box of the given size and is cropped to it.
        Some(source) => div()
            .w(style::r(w))
            .h(style::r(h))
            .flex_none()
            .overflow_hidden()
            .rounded(radius)
            .child(
                img(source)
                    .size_full()
                    .aspect_ratio(w / h)
                    .rounded(radius)
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        None => div()
            .w(style::r(w))
            .h(style::r(h))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .bg(style::panel2())
            .child(
                icon(Icon::Image, style::r((w.min(h) * 0.6).min(16.))).text_color(style::faint()),
            )
            .into_any_element(),
    }
}

/// A pasted text's whole contents, as UTF-8 with any invalid bytes
/// replaced; `None` once its file is gone.
pub fn pasted_text(blob: &BlobId, cx: &App) -> Option<String> {
    let paths = paths(cx)?;
    let bytes = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str())).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// What an open chip shows of pasted text `blob`: up to
/// [`SHOWN_BYTES`] of it, ending on a line where it can.
pub fn shown_text(blob: &BlobId, cx: &mut App) -> Option<Shown> {
    if let Some(cached) = cx.try_global::<Texts>().and_then(|t| t.0.get(blob)) {
        return Some(cached.clone());
    }
    let text = pasted_text(blob, cx)?;
    let shown = shown(text);
    cx.default_global::<Texts>()
        .0
        .insert(blob.clone(), shown.clone());
    Some(shown)
}

fn shown(mut text: String) -> Shown {
    let cut = text.len() > SHOWN_BYTES;
    if cut {
        let mut end = SHOWN_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let end = text[..end].rfind('\n').unwrap_or(end);
        text.truncate(end);
    }
    let text = text.trim_end_matches('\n').to_owned();
    Shown {
        text: text.into(),
        cut,
    }
}

/// Copies the whole of pasted text `blob`.
fn copy_pasted(blob: &BlobId, cx: &mut App) {
    if let Some(text) = pasted_text(blob, cx) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

/// What a pasted text is in a chip: its glyph, title and size.
fn text_parts(bytes: u64, lines: u32) -> (AnyElement, String, String) {
    (
        icon(Icon::Paste, style::icon::I12)
            .text_color(style::faint())
            .into_any_element(),
        "Pasted text".to_owned(),
        format!("{} lines · {}", thousands(lines), crate::fmt::bytes(bytes)),
    )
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

/// What Edit as text does.
pub type OnEdit = Box<dyn Fn(&mut gpui::Window, &mut App)>;

/// A pasted text's contents under its chip: a header with Copy, and Edit
/// as text if `on_edit` is given, over `body`, whose text is
/// [`pasted_body`]. One whose file is gone says so.
pub fn pasted_panel(
    id: SharedString,
    blob: &BlobId,
    shown: Option<&Shown>,
    body: AnyElement,
    on_edit: Option<OnEdit>,
) -> Div {
    let blob = blob.clone();
    let button = |id: ElementId, label: &'static str| {
        div()
            .id(id)
            .flex_none()
            .px(style::space::S7)
            .py(style::r(3.))
            .rounded(style::radius::R5)
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()).text_color(style::text()))
            .child(label)
    };
    let edit = on_edit.filter(|_| shown.is_some()).map(|on_edit| {
        button(ElementId::NamedInteger(id.clone(), 1), "Edit as text").on_click(
            move |_, window, cx| {
                cx.stop_propagation();
                on_edit(window, cx)
            },
        )
    });
    let copy = button(ElementId::NamedInteger(id.clone(), 0), "Copy").on_click(move |_, _, cx| {
        cx.stop_propagation();
        copy_pasted(&blob, cx)
    });
    let header = div()
        .flex()
        .items_center()
        .h(style::height::H26)
        .pl(style::space::S10)
        .pr(style::space::S4)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child("Pasted text")
        .child(div().flex_1())
        .children(edit)
        .children(shown.is_some().then_some(copy));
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
pub fn pasted_body(shown: Option<&Shown>, select: Option<Select>) -> Div {
    let body = div()
        .border_t_1()
        .border_color(style::border())
        .bg(style::well())
        .pt(style::space::S8)
        .pb(style::space::S9)
        .pl(style::space::S10)
        .pr(style::space::S12);
    match shown {
        Some(shown) => body
            .ty(style::ty::CAPTION.code())
            .text_color(style::text2())
            .child(
                chasm_ui::inline_text::InlineText::new(vec![chasm_ui::inline_text::Segment {
                    text: shown.text.clone(),
                    ..Default::default()
                }])
                .selectable(select),
            ),
        None => body
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child("The pasted text's file is gone from Chasm's store."),
    }
}

/// A sent pasted text's chip, which opens its contents below on a click.
fn sent_chip(id: ElementId, bytes: u64, lines: u32, open: bool) -> Stateful<Div> {
    let (lead, title, detail) = text_parts(bytes, lines);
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
        .child(SharedString::from(title))
        .child(
            div()
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
        .child(opener(open))
}

/// A composer chip (`.chip`) for `a`, its × removing it. A pasted text's
/// opens its contents on a click, `open` if they show, and its pencil
/// puts it into the message as text.
pub fn chip(
    id: usize,
    a: &Attachment,
    open: bool,
    on_open: impl Fn(&mut App) + 'static,
    on_edit: impl Fn(&mut gpui::Window, &mut App) + 'static,
    on_remove: impl Fn(&mut App) + 'static,
    cx: &mut App,
) -> Stateful<Div> {
    let (lead, title, detail): (AnyElement, String, String) = match a {
        Attachment::Image {
            width,
            height,
            bytes,
            name,
            ..
        } => (
            div()
                .flex_none()
                .child(picture(a, 18., 18., style::radius::R3, cx))
                .into_any_element(),
            name.clone().unwrap_or_else(|| "Image".to_owned()),
            format!("{width}×{height} · {}", crate::fmt::bytes(*bytes)),
        ),
        Attachment::Text { bytes, lines, .. } => text_parts(*bytes, *lines),
    };
    let text = matches!(a, Attachment::Text { .. });
    div()
        .id(("attachment", id))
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
        .child(lead)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(SharedString::from(title)),
        )
        .child(
            div()
                .flex_none()
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
        .when(text, |chip| {
            chip.cursor_pointer()
                .hover(|s| s.bg(style::panel2()))
                .child(div().flex_none().child(opener(open)))
                .on_click(move |_, _, cx| on_open(cx))
                .child(
                    div()
                        .id(("attachment-edit", id))
                        .flex_none()
                        .p(style::r(3.))
                        .rounded(style::radius::R4)
                        .cursor_pointer()
                        .hover(|s| s.bg(style::panel2()))
                        .child(icon(Icon::Pencil, style::icon::I11).text_color(style::muted()))
                        .tooltip(|_, cx| crate::tabs::tip("Edit as text", cx))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            on_edit(window, cx)
                        }),
                )
        })
        .child(
            div()
                .id(("attachment-remove", id))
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

/// A chip for what is still being attached.
pub fn attaching() -> Div {
    div()
        .flex_none()
        .h(style::height::H26)
        .px(style::r(9.))
        .flex()
        .items_center()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child("Attaching…")
}

/// The images of a sent prompt, as thumbnails above its text, and a chip
/// for each pasted text, which `on_open` opens or closes by its index,
/// open if `open` says so.
pub fn thumbnails(
    attachments: &[Attachment],
    open: &dyn Fn(usize) -> bool,
    on_open: impl Fn(usize, &mut App) + Clone + 'static,
    cx: &mut App,
) -> Option<AnyElement> {
    if attachments.is_empty() {
        return None;
    }
    const MAX_W: f32 = 240.;
    const MAX_H: f32 = 160.;
    let items: Vec<AnyElement> = attachments
        .iter()
        .enumerate()
        .map(|(i, a)| match a {
            Attachment::Image { width, height, .. } => {
                let (w, h) = (*width.max(&1) as f32, *height.max(&1) as f32);
                let scale = (MAX_W / w).min(MAX_H / h).min(1.);
                let (w, h) = ((w * scale).max(24.), (h * scale).max(24.));
                div()
                    .flex_none()
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .child(picture(a, w, h, style::radius::R7, cx))
                    .into_any_element()
            }
            Attachment::Text { bytes, lines, .. } => {
                let on_open = on_open.clone();
                sent_chip(("pasted", i).into(), *bytes, *lines, open(i))
                    .on_click(move |_, _, cx| on_open(i, cx))
                    .into_any_element()
            }
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;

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
        let short = shown("a\nb\n".to_owned());
        assert_eq!((short.text.as_ref(), short.cut), ("a\nb", false));
        let line = format!("{}\n", "é".repeat(99));
        let long = shown(line.repeat(SHOWN_BYTES / line.len() + 2));
        assert!(long.cut);
        assert!(long.text.len() <= SHOWN_BYTES);
        assert!(long.text.lines().all(|l| l == line.trim_end()));
    }

    #[test]
    fn a_small_png_is_stored_as_is_and_a_large_one_scaled_down() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let small = png(40, 30);
        let a = import(
            &paths,
            Pending::Image {
                bytes: small.clone(),
                name: None,
            },
        )
        .unwrap();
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

        let big = import(
            &paths,
            Pending::Image {
                bytes: png(3000, 1500),
                name: Some("big.png".into()),
            },
        )
        .unwrap();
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
        let got = dropped(&[
            PathBuf::from("/tmp/a b.png"),
            PathBuf::from("/tmp/notes (1).txt"),
            PathBuf::from("/tmp/x.rs"),
        ]);
        assert_eq!(
            got,
            [
                Intake::Files(vec![Pending::ImageFile("/tmp/a b.png".into())]),
                Intake::Text("/tmp/notes\\ \\(1\\).txt /tmp/x.rs ".into()),
            ]
        );
    }

    #[test]
    fn only_a_large_paste_becomes_a_chip() {
        let small = gpui::ClipboardItem::new_string("hi".into());
        assert_eq!(pasted(&small), None);
        let large = "x\n".repeat(LARGE_PASTE);
        let item = gpui::ClipboardItem::new_string(large.clone());
        assert_eq!(
            pasted(&item),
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
        };
        let text = Attachment::Text {
            blob,
            bytes: 1,
            lines: 1,
        };
        assert_eq!(with_summary("hi", &[]), "hi");
        assert_eq!(with_summary("", std::slice::from_ref(&image)), "1 image");
        assert_eq!(
            with_summary("look", &[image.clone(), image, text]),
            "look · 2 images · pasted text"
        );
        assert_eq!(thousands(1284), "1,284");
    }
}
