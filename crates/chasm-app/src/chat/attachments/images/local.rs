//! Bounded still previews for local Markdown images, and the same files at
//! their own size for the viewer a click on one opens.

use std::{
    collections::VecDeque,
    fs::File,
    io::{Cursor, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use chasm_markup_view::{ImagePreview, Preview as Shown};
use chasm_ui::fade::Hover;
use chasm_ui::inline_text::{Link, LinkAction};
use gpui::{App, Global, ObjectFit, RenderImage, SharedString, Task, Window, div, img, prelude::*};
use image::{ImageDecoder, ImageFormat, ImageReader};

use super::{PngRows, Size, animation, fit, png_preview};
use crate::chat::{ChatView, model};
use crate::icons::{Icon, icon};
use crate::style;

const BOUNDS: (u32, u32) = (1280, 840);
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_DECODED: u64 = 96 * 1024 * 1024;
const BUDGET: usize = 48 * 1024 * 1024;

fn resolve(src: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if src.len() > 4096 || src.contains(['?', '#']) {
        return None;
    }
    let src = src
        .strip_prefix("file://")
        .map_or(Some(src), |path| path.starts_with('/').then_some(path))?;
    let path = markup::file_links::percent_decode(src).unwrap_or_else(|| src.to_owned());
    if path.is_empty()
        || path.starts_with("//")
        || path.starts_with('~')
        || path.contains('\\')
        || path.contains(char::is_control)
        || path.split('/').next()?.contains(':')
    {
        return None;
    }
    let path = PathBuf::from(path);
    if path.is_absolute() {
        return Some(path);
    }
    Some(cwd.filter(|p| p.is_absolute())?.join(path))
}

pub(in crate::chat) fn previews(
    cwd: Option<PathBuf>,
    chat: gpui::WeakEntity<ChatView>,
) -> ImagePreview {
    Rc::new(move |src, body| {
        let path = resolve(src, cwd.as_deref())?;
        let preview = Preview {
            path: path.clone(),
            chat: chat.clone(),
            ix: body? / 2,
        };
        let target = gpui::SharedString::from(src.to_owned());
        // Revealing an unsupported file must never launch it.
        let link = Link::Action(Rc::new(LinkAction {
            target: target.clone(),
            open: Box::new(move |_, cx| crate::shell::reveal(&path, cx)),
            tooltip: Box::new(move |_, cx| crate::tooltip::text(target.clone(), cx)),
        }));
        Some((Box::new(move |window, cx| preview.render(window, cx)), link))
    })
}

struct Preview {
    path: PathBuf,
    chat: gpui::WeakEntity<ChatView>,
    ix: usize,
}

impl Preview {
    fn render(self, window: &mut Window, cx: &mut App) -> Option<Shown> {
        let (path, chat) = (self.path.clone(), self.chat.clone());
        let owner = chat.clone();
        let version = self
            .chat
            .read_with(cx, |chat, _| {
                chat.rows
                    .get(self.ix)
                    .map(|row| model::rehash(row.ver, &row.key))
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        let id = model::rehash(version, &self.path);
        let state = window.use_keyed_state(("markdown-image", id as usize), cx, |_, cx| {
            cx.on_release(|state: &mut State, cx| {
                if let Some((image, _)) = state.0.take() {
                    cx.default_global::<Reads>().bytes -= image.as_bytes(0).unwrap().len();
                    cx.drop_image(image, None);
                }
            })
            .detach();
            let state = cx.weak_entity();
            let reads = cx.default_global::<Reads>();
            if reads.queue.len() < 1024 {
                reads.queue.push_back((state, self));
                start(cx);
            }
            State(None)
        });
        let (image, natural) = state.read(cx).0.clone()?;
        let size = image.size(0);
        let (w, h) = fit((size.width.0 as u32, size.height.0 as u32), (640, 420));
        let zoom: chasm_markup_view::Zoom = {
            let image = image.clone();
            Rc::new(move |window, cx| {
                let _ = chat.update(cx, |chat, cx| {
                    chat.open_local_image(path.clone(), image.clone(), natural, window, cx);
                });
            })
        };
        // The hover group's name is its identity among those on screen.
        let group = SharedString::from(format!("markdown-image-{id}"));
        // Says that the image opens larger, and does so for one whose click
        // goes to a link around it instead.
        let badge = div()
            .id("zoom")
            .debug_selector(|| "markdown-image-zoom".to_owned())
            .role(gpui::Role::Button)
            .aria_label("Zoom image")
            .absolute()
            .top(style::space::S6)
            .right(style::space::S6)
            .size(style::height::H24)
            .flex()
            .items_center()
            .justify_center()
            .rounded(style::radius::R5)
            .border_1()
            .border_color(style::border())
            .bg(style::panel())
            .cursor_pointer()
            .hover(|s| s.bg(style::panel2()))
            .child(icon(Icon::Maximise, style::icon::I12).text_color(style::text()))
            .tooltip(|_, cx| crate::tooltip::text("Zoom image", cx))
            .on_click({
                let (zoom, chat) = (zoom.clone(), owner);
                move |_, window, cx| {
                    // Not also the click on the image around it.
                    cx.stop_propagation();
                    let dragged = chat.read_with(cx, |chat, cx| chat.dragged(cx));
                    if !dragged.unwrap_or(true) {
                        zoom(window, cx);
                    }
                }
            });
        Some(Shown {
            element: div()
                .relative()
                .group(group.clone())
                .mt(style::space::S4)
                .w(style::r(w as f32))
                .max_w_full()
                .aspect_ratio(w as f32 / h as f32)
                .debug_selector(|| "markdown-image".to_owned())
                .bg(style::image_canvas())
                .child(img(image).size_full().object_fit(ObjectFit::Contain))
                .child(Hover::probe(group.clone()))
                .child(Hover::revealed(badge, &group)),
            zoom: Some(zoom),
        })
    }
}

/// The file at `path` at its own size, within the limits its preview was
/// read under.
pub(in crate::chat) fn original(path: PathBuf, cx: &App) -> Task<Option<Arc<RenderImage>>> {
    cx.background_spawn(async move { read(&path, None).map(|(image, _)| image) })
}

// The row owns both successful and failed reads while it is on screen.
// A new reply or a return to the row reads the current file at that path.
struct State(Option<(Arc<RenderImage>, Size)>);

#[derive(Default)]
struct Reads {
    queue: VecDeque<(gpui::WeakEntity<State>, Preview)>,
    active: usize,
    bytes: usize,
}
impl Global for Reads {}

fn start(cx: &mut App) {
    let reads = cx.default_global::<Reads>();
    if reads.active >= 2 {
        return;
    }
    while let Some((state, preview)) = reads.queue.pop_front() {
        if state.upgrade().is_none() {
            continue;
        }
        reads.active += 1;
        let Preview { path, chat, ix } = preview;
        let task = cx.background_spawn(async move { read(&path, Some(BOUNDS)) });
        cx.spawn(async move |cx| {
            let image = task.await;
            cx.update(|cx| {
                cx.default_global::<Reads>().active -= 1;
                if let Some(image) = image {
                    let _ = state.update(cx, |state, cx| {
                        let bytes = image.0.as_bytes(0).unwrap().len();
                        let reads = cx.default_global::<Reads>();
                        if reads.bytes + bytes <= BUDGET {
                            reads.bytes += bytes;
                            state.0 = Some(image);
                            let _ = chat.update(cx, |chat, cx| {
                                if ix < chat.rows.len() {
                                    chat.list.remeasure_items(ix..ix + 1);
                                    cx.notify();
                                }
                            });
                        }
                    });
                }
                start(cx);
            });
        })
        .detach();
        break;
    }
}

/// The image at `path` and its own size in pixels, scaled down to `bounds`
/// if given.
fn read(path: &Path, bounds: Option<Size>) -> Option<(Arc<RenderImage>, Size)> {
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    let format = image::guess_format(&bytes).ok()?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return None;
    }
    if format == ImageFormat::Png
        && let Some(rows) = PngRows::open(Cursor::new(&bytes))
    {
        let (w, h) = rows.size();
        if w.max(h) > 16384 || u64::from(w) * u64::from(h) > MAX_DECODED / 4 {
            return None;
        }
        return Some((png_preview(rows, bounds.unwrap_or((w, h)))?, (w, h)));
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) * 4 + decoder.total_bytes() > MAX_DECODED {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let natural = (image.width(), image.height());
    let frame = image::Frame::new(image.into_rgba8());
    Some((animation(std::iter::once(frame), bounds)?, natural))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_local_file_urls_and_literal_filename_characters() {
        let cwd = Some(Path::new("/repo"));
        assert_eq!(
            resolve("file:///tmp/x.png", cwd).unwrap(),
            Path::new("/tmp/x.png")
        );
        assert_eq!(
            resolve("screenshots/12:30.png", cwd).unwrap(),
            Path::new("/repo/screenshots/12:30.png")
        );
        assert!(resolve("~/x.png", cwd).is_none());
        assert_eq!(
            resolve("chart_100%.png", cwd).unwrap(),
            Path::new("/repo/chart_100%.png")
        );
        assert_eq!(resolve("./a.png", cwd), resolve("a.png", cwd));
    }

    #[test]
    fn only_local_paths_resolve() {
        let cwd = Some(Path::new("/repo/sub"));
        assert_eq!(
            resolve("a%20b.png", cwd).unwrap(),
            Path::new("/repo/sub/a b.png")
        );
        assert_eq!(
            resolve("/tmp/a.png", None).unwrap(),
            Path::new("/tmp/a.png")
        );
        assert!(resolve("a.png", None).is_none());
        for src in [
            "https://example.org/a.png",
            "//host/a.png",
            "data:image/png,abc",
            "file://host/a.png",
            "%2F%2Fhost/a",
            "a%00b",
        ] {
            assert!(resolve(src, cwd).is_none(), "{src}");
        }
    }

    #[test]
    fn a_bad_exif_tag_does_not_hide_a_jpeg() {
        use image::ImageEncoder;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(File::create(&path).unwrap());
        encoder.set_exif_metadata(b"bad".to_vec()).unwrap();
        encoder
            .encode(&[20, 40, 60], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        drop(encoder);
        assert!(read(&path, Some(BOUNDS)).is_some());
    }

    #[test]
    fn previews_bound_reads_and_decode_to_bgra() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.png");
        assert!(read(dir.path(), Some(BOUNDS)).is_none());
        assert!(read(&path, Some(BOUNDS)).is_none());
        std::fs::write(&path, "broken").unwrap();
        assert!(read(&path, Some(BOUNDS)).is_none());
        image::RgbaImage::new(16385, 1).save(&path).unwrap();
        assert!(read(&path, Some(BOUNDS)).is_none());
        image::RgbaImage::from_pixel(2560, 20, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let (bitmap, natural) = read(&path, Some(BOUNDS)).unwrap();
        assert_eq!(bitmap.size(0), gpui::size(1280.into(), 10.into()));
        assert_eq!(&bitmap.as_bytes(0).unwrap()[..4], &[3, 2, 1, 255]);
        assert_eq!(natural, (2560, 20));
        // The viewer's read keeps every pixel, under the same limits.
        let (original, natural) = read(&path, None).unwrap();
        assert_eq!(original.size(0), gpui::size(2560.into(), 20.into()));
        assert_eq!(&original.as_bytes(0).unwrap()[..4], &[3, 2, 1, 255]);
        assert_eq!(natural, (2560, 20));
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(read(&path, Some(BOUNDS)).is_none());
    }
}
