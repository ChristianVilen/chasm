//! Cards for the local videos Markdown links and images name: a video's
//! still, duration and size, read off the main thread like a Markdown
//! image's pixels. The videos read last are kept, so a row that scrolls
//! back into view doesn't make its still again.

use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use chasm_markup_view::{Preview as Shown, RenderPreview};
use gpui::{App, Global, ObjectFit, RenderImage, SharedString, Window, div, img, prelude::*};

use super::super::{thumbnail_size, video_card};
use crate::chat::{ChatView, model};
use crate::style;

/// How many videos' cards are kept once read.
const KEPT: usize = 32;

/// What a video's card shows, read from its file.
#[derive(Clone)]
pub(in crate::chat) struct Card {
    bytes: u64,
    duration_ms: Option<u64>,
    still: Option<Arc<RenderImage>>,
}

/// The card for the video at `path`, a regular file, labelled `label`,
/// in row `ix` of `chat`. It shows once the video is read; until then, or
/// if it can't be, there is none.
pub(in crate::chat) fn card(
    path: PathBuf,
    label: &str,
    chat: gpui::WeakEntity<ChatView>,
    ix: usize,
) -> RenderPreview {
    let label = label_for(label, &path);
    let read = Read { path, chat, ix };
    Box::new(move |window, cx| render(read, label, window, cx))
}

/// The card's label: the link's text, or the file's name where the text
/// only repeats where it goes.
fn label_for(text: &str, path: &Path) -> SharedString {
    let text = text.trim();
    let name = path.file_name().map(|n| n.to_string_lossy());
    match name {
        Some(name) if text.is_empty() || Path::new(text) == path || text.ends_with(&*name) => {
            name.into_owned().into()
        }
        _ => text.to_owned().into(),
    }
}

/// What a card says beside its label: the video's duration and size, or
/// its size alone.
fn detail(card: &Card) -> SharedString {
    let size = crate::fmt::bytes(card.bytes);
    match card.duration_ms {
        Some(ms) => format!("{} · {size}", super::clock(ms)).into(),
        None => size.into(),
    }
}

struct Read {
    path: PathBuf,
    chat: gpui::WeakEntity<ChatView>,
    ix: usize,
}

fn render(read: Read, label: SharedString, window: &mut Window, cx: &mut App) -> Option<Shown> {
    let version = read
        .chat
        .read_with(cx, |chat, _| {
            chat.rows
                .get(read.ix)
                .map(|row| model::rehash(row.ver, &row.key))
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    let id = model::rehash(version, &read.path);
    let state = window.use_keyed_state(("markdown-video", id as usize), cx, |_, cx| {
        cx.on_release(|state: &mut State, cx| {
            if let Some(still) = state.0.take().and_then(|card| card.still) {
                cx.drop_image(still, None);
            }
        })
        .detach();
        let state = cx.weak_entity();
        let reads = cx.default_global::<Reads>();
        if reads.queue.len() < 1024 {
            reads.queue.push_back((state, read));
            start(cx);
        }
        State(None)
    });
    let card = state.read(cx).0.clone()?;
    let still = card.still.as_ref().map(|still| {
        let size = still.size(0);
        let (w, h) = thumbnail_size(size.width.0 as u32, size.height.0 as u32);
        div()
            .w(style::r(w))
            .h(style::r(h))
            .flex_none()
            .overflow_hidden()
            .rounded(style::radius::R7)
            .child(
                img(still.clone())
                    .size_full()
                    .rounded(style::radius::R7)
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    });
    Some(Shown {
        element: video_card(label, detail(&card), still)
            .self_start()
            .mt(style::space::S4)
            .debug_selector(|| "markdown-video".to_owned()),
        zoom: None,
    })
}

// The row owns its card while it is on screen. A new reply or a return
// to the row looks at the file again.
struct State(Option<Card>);

#[derive(Default)]
struct Reads {
    queue: VecDeque<(gpui::WeakEntity<State>, Read)>,
    active: usize,
}
impl Global for Reads {}

fn start(cx: &mut App) {
    let reads = cx.default_global::<Reads>();
    if reads.active >= 2 {
        return;
    }
    while let Some((state, read)) = reads.queue.pop_front() {
        if state.upgrade().is_none() {
            continue;
        }
        reads.active += 1;
        let Read { path, chat, ix } = read;
        let task = cx.background_spawn(async move { read_card(&path) });
        cx.spawn(async move |cx| {
            let card = task.await;
            cx.update(|cx| {
                cx.default_global::<Reads>().active -= 1;
                if let Some(card) = card {
                    let _ = state.update(cx, |state, _| state.0 = Some(card));
                    let _ = chat.update(cx, |chat, cx| {
                        if ix < chat.rows.len() {
                            chat.list.remeasure_items(ix..ix + 1);
                            cx.notify();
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

/// A file as it was when read: its size and when it last changed.
type Stamp = (u64, Option<SystemTime>);

/// The cards read last, the latest at the back.
static KEPT_CARDS: Mutex<VecDeque<(PathBuf, Stamp, Card)>> = Mutex::new(VecDeque::new());

/// The card for the video at `path`, kept from an earlier read of the
/// file as it is now, or read now and kept. `None` if it isn't a regular
/// file that can be read.
fn read_card(path: &Path) -> Option<Card> {
    // Tests make no stills: Quick Look can wait seconds on a file that
    // isn't really a video.
    let still = |path: &Path| match cfg!(test) {
        true => None,
        false => super::still(path, super::POSTER_SIDE),
    };
    read_card_with(path, still)
}

fn read_card_with(path: &Path, still: impl FnOnce(&Path) -> Option<Vec<u8>>) -> Option<Card> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let stamp = (meta.len(), meta.modified().ok());
    let kept = |cards: &mut VecDeque<(PathBuf, Stamp, Card)>| {
        let at = cards
            .iter()
            .position(|(p, s, _)| p == path && *s == stamp)?;
        let entry = cards.remove(at)?;
        let card = entry.2.clone();
        cards.push_back(entry);
        Some(card)
    };
    if let Some(card) = kept(&mut lock()) {
        return Some(card);
    }
    let mut file = File::open(path).ok()?;
    let card = Card {
        bytes: meta.len(),
        duration_ms: super::duration_ms(&mut file),
        still: still(path).and_then(|png| decode(&png)),
    };
    let mut cards = lock();
    cards.retain(|(p, _, _)| p != path);
    cards.push_back((path.to_owned(), stamp, card.clone()));
    while cards.len() > KEPT {
        cards.pop_front();
    }
    Some(card)
}

/// A still's PNG, which Quick Look writes with an ICC profile and EXIF,
/// as the app draws it.
fn decode(png: &[u8]) -> Option<Arc<RenderImage>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let mut pixels = image.into_rgba8();
    // GPUI draws BGRA.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

fn lock() -> std::sync::MutexGuard<'static, VecDeque<(PathBuf, Stamp, Card)>> {
    KEPT_CARDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A PNG with EXIF, as Quick Look writes a still.
    fn png(w: u32, h: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
        encoder
            .set_exif_metadata(b"MM\0*\0\0\0\x08\0\0".to_vec())
            .unwrap();
        let pixels = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        encoder
            .write_image(&pixels, w, h, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    /// A card is read once for a file as it is, its still decoded from the
    /// PNG the still maker gives, and read again once the file changes.
    #[test]
    fn reads_a_card_once_per_version_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("walkthrough.mp4");
        std::fs::write(&path, b"not really a video").unwrap();
        let made = Cell::new(0);
        let still = |_: &Path| {
            made.set(made.get() + 1);
            Some(png(48, 27))
        };
        let card = read_card_with(&path, still).unwrap();
        assert_eq!((card.bytes, card.duration_ms), (18, None));
        let image = card.still.as_ref().unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (48, 27));
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[30, 20, 10, 255], "BGRA");
        assert_eq!(detail(&card).as_ref(), "1 KB");
        read_card_with(&path, still).unwrap();
        assert_eq!(made.get(), 1, "kept from the first read");
        std::fs::write(&path, b"a longer file than before").unwrap();
        assert_eq!(read_card_with(&path, still).unwrap().bytes, 25);
        assert_eq!(made.get(), 2, "read again once changed");
        assert_eq!(lock().iter().filter(|(p, ..)| *p == path).count(), 1);
    }

    #[test]
    fn a_missing_file_or_directory_has_no_card() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_card_with(&dir.path().join("gone.mp4"), |_| None).is_none());
        assert!(read_card_with(dir.path(), |_| None).is_none());
    }

    #[test]
    fn labels_with_the_link_text_or_else_the_file_name() {
        let path = Path::new("/Users/me/Movies/run.mp4");
        assert_eq!(label_for("Watch the run", path).as_ref(), "Watch the run");
        assert_eq!(label_for("", path).as_ref(), "run.mp4");
        assert_eq!(
            label_for("/Users/me/Movies/run.mp4", path).as_ref(),
            "run.mp4"
        );
        assert_eq!(label_for("Movies/run.mp4", path).as_ref(), "run.mp4");
    }

    #[test]
    fn details_give_duration_and_size() {
        let card = Card {
            bytes: 3_300_000,
            duration_ms: Some(33_000),
            still: None,
        };
        assert_eq!(
            detail(&card).as_ref(),
            format!("0:33 · {}", crate::fmt::bytes(3_300_000))
        );
    }
}
