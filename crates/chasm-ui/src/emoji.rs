//! An emoji drawn by itself, in colour and at the same width as any other.

use gpui::{App, IntoElement, RenderOnce, SharedString, Window, div, prelude::*};

use crate::tokens::ty::{Type, Typed};

/// An emoji's box in ems of its text, which the widest fits.
const SIDE: f32 = 1.25;

/// One emoji at the size of text of `size`.
#[derive(IntoElement)]
pub struct Emoji {
    text: SharedString,
    size: Type,
}

impl Emoji {
    pub fn new(text: impl Into<SharedString>, size: Type) -> Self {
        Self {
            text: text.into(),
            size,
        }
    }
}

/// Whether `text` is an emoji and nothing else.
pub fn is_emoji(text: &str) -> bool {
    text.chars()
        .any(|c| c == '\u{fe0f}' || crate::inline_text::is_emoji(c))
        && !text.chars().any(|c| c.is_alphabetic() || c == ' ')
}

impl RenderOnce for Emoji {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let side = self.size.size * SIDE;
        let slot = div()
            .flex_none()
            .w(side)
            .flex()
            .items_center()
            .justify_center()
            .ty(self.size);
        #[cfg(target_os = "linux")]
        if let Some(image) = noto::image(&self.text, self.size, side, window) {
            return slot.child(gpui::img(image).size(side));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = window;
        slot.child(self.text)
    }
}

/// Colour emoji from Noto's font. GPUI takes a character from the first
/// font that has it, and text fonts have many emoji, such as ✂, as plain
/// symbols. It can't be told to use an emoji font instead, as it refuses
/// fonts without Latin letters.
#[cfg(target_os = "linux")]
mod noto {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    use gpui::{Pixels, Rems, RenderImage, SharedString, Window};
    use resvg::{tiny_skia, usvg};

    use crate::tokens::ty::Type;

    /// The size an emoji is first drawn at, about that of the font's own
    /// bitmaps, and scaled down from.
    const DRAWN: u32 = 128;

    pub(super) type Images = HashMap<(SharedString, u32), Option<Arc<RenderImage>>>;

    /// `text`'s image `side` wide, if GPUI wouldn't draw it in colour and
    /// the font can.
    pub fn image(
        text: &SharedString,
        size: Type,
        side: Rems,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        static IMAGES: LazyLock<Mutex<Images>> = LazyLock::new(Mutex::default);
        if in_colour(text, size.size.to_pixels(window.rem_size()), window) {
            return None;
        }
        let side = f32::from(side.to_pixels(window.rem_size())) * window.scale_factor();
        let side = (side.round() as u32).clamp(1, DRAWN);
        cached(&IMAGES, text, side, draw)
    }

    /// `text`'s image `side` wide out of `images`, from `draw` the first time.
    pub(super) fn cached(
        images: &Mutex<Images>,
        text: &SharedString,
        side: u32,
        draw: impl FnOnce(&str, u32) -> Option<Arc<RenderImage>>,
    ) -> Option<Arc<RenderImage>> {
        let lock = || images.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (text.clone(), side);
        let known = lock().get(&key).cloned();
        known.unwrap_or_else(|| {
            // Outside the lock, which a drawing that panics would poison.
            let image = draw(text, side);
            lock().entry(key).or_insert(image).clone()
        })
    }

    /// Whether GPUI takes all of `text` from an emoji font.
    fn in_colour(text: &SharedString, size: Pixels, window: &Window) -> bool {
        let run = window.text_style().to_run(text.len());
        let line = (window.text_system()).shape_line(text.clone(), size, &[run], None);
        let mut glyphs = line.runs.iter().flat_map(|run| &run.glyphs).peekable();
        glyphs.peek().is_some() && glyphs.all(|glyph| glyph.is_emoji)
    }

    pub(super) fn draw(text: &str, side: u32) -> Option<Arc<RenderImage>> {
        static FONT: LazyLock<Option<Arc<usvg::fontdb::Database>>> = LazyLock::new(font);
        let options = usvg::Options {
            fontdb: (*FONT).clone()?,
            ..usvg::Options::default()
        };
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='{DRAWN}' height='{DRAWN}'>\
             <text y='100' font-size='100' font-family='Noto Color Emoji'>{text}</text></svg>"
        );
        let tree = usvg::Tree::from_str(&svg, &options).ok()?;
        let area = tree.root().abs_layer_bounding_box();
        let scale = DRAWN as f32 / area.width().max(area.height());
        let centred = |at: f32, long: f32| (DRAWN as f32 - long * scale) / 2. - at * scale;
        let transform = tiny_skia::Transform::from_row(
            scale,
            0.,
            0.,
            scale,
            centred(area.x(), area.width()),
            centred(area.y(), area.height()),
        );
        let mut drawn = tiny_skia::Pixmap::new(DRAWN, DRAWN)?;
        resvg::render(&tree, transform, &mut drawn.as_mut());
        if drawn.pixels().iter().all(|pixel| pixel.alpha() == 0) {
            return None;
        }
        // Scaled with its alpha multiplied in, which keeps the edges clean.
        let drawn = image::RgbaImage::from_raw(DRAWN, DRAWN, drawn.take())?;
        let filter = image::imageops::FilterType::Triangle;
        let mut scaled = image::imageops::resize(&drawn, side, side, filter);
        for pixel in scaled.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            let straight = |c: u8| match a {
                0 => 0,
                a => (u32::from(c) * 255 / u32::from(a)).min(255) as u8,
            };
            // GPUI takes BGRA.
            pixel.0 = [straight(b), straight(g), straight(r), a];
        }
        Some(Arc::new(RenderImage::new([image::Frame::new(scaled)])))
    }

    /// Noto's emoji font alone: reading every font of the system takes
    /// seconds on some.
    fn font() -> Option<Arc<usvg::fontdb::Database>> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let data_home = (std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
            .or_else(|| Some(home.as_ref()?.join(".local/share")));
        let data_dirs = std::env::var_os("XDG_DATA_DIRS").unwrap_or_default();
        let dirs = (data_home.into_iter())
            .chain(std::env::split_paths(&data_dirs))
            .chain(["/usr/share".into(), "/usr/local/share".into()])
            .map(|dir| dir.join("fonts"))
            .chain(home.map(|home| home.join(".fonts")))
            // Where NixOS links fonts.
            .chain(["/run/current-system/sw/share/X11/fonts".into()]);
        let path = dirs.into_iter().find_map(|dir| find(&dir, 4))?;
        let mut db = usvg::fontdb::Database::new();
        db.load_font_file(path).ok()?;
        Some(Arc::new(db))
    }

    /// Noto's emoji font in `dir` or at most `depth` directories down.
    fn find(dir: &Path, depth: usize) -> Option<PathBuf> {
        let mut inside = Vec::new();
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("NotoColorEmoji") && name.ends_with(".ttf") {
                return Some(path);
            }
            if depth > 0 && path.is_dir() {
                inside.push(path);
            }
        }
        inside.iter().find_map(|dir| find(dir, depth - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_is_told_from_text() {
        for text in ["✂️", "🏠", "🇫🇮", "#️⃣", "🧑‍🚀"] {
            assert!(is_emoji(text), "{text}");
        }
        for text in ["", "first letter", "docs/a.svg", "🏠 home", "1"] {
            assert!(!is_emoji(text), "{text}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_symbol_is_drawn_in_colour() {
        if noto::draw("🏠", 32).is_none() {
            eprintln!("skipped: the emoji font isn't installed");
            return;
        }
        for text in ["✂️", "✏️", "❤️‍🔥", "#️⃣", "✈️"] {
            let image = noto::draw(text, 32).expect(text);
            let bytes = image.as_bytes(0).unwrap();
            // More than a grey.
            assert!(
                (bytes.chunks(4)).any(|p| p[3] > 128 && p[0].abs_diff(p[2]) > 60),
                "{text}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn emoji_are_drawn_after_one_failed_with_a_panic() {
        let images = std::sync::Mutex::<noto::Images>::default();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            noto::cached(&images, &"🏠".into(), 32, |_, _| panic!("can't draw"))
        }));
        assert!(failed.is_err());
        let mut drawn = false;
        noto::cached(&images, &"✂️".into(), 32, |_, _| {
            drawn = true;
            None
        });
        assert!(drawn);
    }
}
