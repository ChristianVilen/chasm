//! Background image reads and the shared thumbnail cache.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Cursor, Read, Seek},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use chasm_model::{Attachment, BlobId};
use gpui::{App, Global, Image, ImageFormat, RenderImage, Task, Window, prelude::*};
use image::{AnimationDecoder, codecs::gif::GifDecoder, codecs::webp::WebPDecoder};

use super::{
    paths,
    png_rows::{PngRows, Size, fit},
    thumbnail_size,
};
use crate::style;

pub(crate) mod local;

fn png_preview<R: std::io::BufRead + Seek>(
    rows: PngRows<R>,
    bounds: Size,
) -> Option<Arc<RenderImage>> {
    let size = fit(rows.size(), bounds);
    let pixels = rows.pixels(size, |[r, g, b, a]| [b, g, r, a]).ok()?;
    let bitmap = image::RgbaImage::from_raw(size.0, size.1, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(bitmap)])))
}

/// Budget in decoded bytes, including every frame of animated thumbnails.
const IMAGE_BUDGET: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Images {
    loading: HashSet<BlobId>,
    /// Those that can't be read, so a missing file isn't reopened on every
    /// draw.
    failed: HashSet<BlobId>,
    /// The device pixels per design pixel composers last drew at.
    scale: f32,
    ready: HashMap<BlobId, Cached>,
    cost: usize,
    clock: u64,
}

impl Global for Images {}

struct Cached {
    image: Arc<RenderImage>,
    bounds: Size,
    cost: usize,
    used: u64,
}

impl Images {
    fn insert(
        &mut self,
        blob: BlobId,
        image: Arc<RenderImage>,
        bounds: Size,
        budget: usize,
    ) -> Vec<Arc<RenderImage>> {
        self.loading.remove(&blob);
        self.clock += 1;
        let cost = (0..image.frame_count())
            .filter_map(|i| image.as_bytes(i))
            .map(<[u8]>::len)
            .sum();
        let entry = Cached {
            image,
            bounds,
            cost,
            used: self.clock,
        };
        let mut dropped = Vec::new();
        if let Some(old) = self.ready.insert(blob.clone(), entry) {
            self.cost -= old.cost;
            dropped.push(old.image);
        }
        self.cost += cost;
        while self.cost > budget && self.ready.len() > 1 {
            let oldest = self
                .ready
                .iter()
                .filter(|(id, _)| **id != blob)
                .min_by_key(|(_, c)| c.used)
                .expect("other entry")
                .0
                .clone();
            let gone = self.ready.remove(&oldest).expect("listed");
            self.cost -= gone.cost;
            dropped.push(gone.image);
        }
        dropped
    }
}

/// Decoded bytes of the bitmaps [`Held`] counts.
static HELD: AtomicUsize = AtomicUsize::new(0);

/// Counts a bitmap no cache counts, such as the viewer's full-size one,
/// for as long as it is kept.
pub(crate) struct Held(usize);

impl Held {
    pub(crate) fn new(image: &RenderImage) -> Self {
        let bytes = (0..image.frame_count())
            .filter_map(|i| image.as_bytes(i))
            .map(<[u8]>::len)
            .sum();
        HELD.fetch_add(bytes, Ordering::Relaxed);
        Self(bytes)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0, Ordering::Relaxed);
    }
}

/// The decoded image bytes kept in memory: cached thumbnails and
/// previews, the transcript's Markdown images and tool images, and the viewer's full-size
/// bitmaps. Their copies on the GPU are its own.
pub(in crate::chat) fn decoded_bytes(cx: &App) -> usize {
    cx.try_global::<Images>().map_or(0, |i| i.cost)
        + local::decoded_bytes(cx)
        + crate::chat::tool_images::decoded_bytes(cx)
        + HELD.load(Ordering::Relaxed)
}

/// The already-decoded preview to display while the viewer reads the original.
pub(in crate::chat) fn cached(blob: &BlobId, cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<Images>()?
        .ready
        .get(blob)
        .map(|c| c.image.clone())
}

pub(super) fn thumbnail(a: &Attachment, window: &Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    let Attachment::Image { width, height, .. } = a else {
        return None;
    };
    let (w, h) = thumbnail_size(*width, *height);
    cover(a, w, h, window, cx)
}

/// Image `a`'s picture with the pixels to fill a box of `w`×`h` design
/// pixels and be cropped to it.
pub(super) fn cover(
    a: &Attachment,
    w: f32,
    h: f32,
    window: &Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let Attachment::Image { width, height, .. } = a else {
        return None;
    };
    let bounds = cover_bounds((*width, *height), (w, h), scale(window));
    for_bounds(a, bounds, cx)
}

/// The device pixels per design pixel in `window`, rounded up to a tier so
/// that small zoom changes reuse the bitmap.
fn scale(window: &Window) -> f32 {
    (f32::from(style::r(1.).to_pixels(window.rem_size())) * window.scale_factor())
        .ceil()
        .max(1.)
}

/// Notes the scale of the `window` a composer draws in, for [`prepare`].
pub(in crate::chat) fn note_scale(window: &Window, cx: &mut App) {
    cx.default_global::<Images>().scale = scale(window);
}

/// Reads image `a`'s picture for a composer's tile before one shows it;
/// `None` if it is there, on its way or can't be had.
pub(super) fn prepare(a: &Attachment, cx: &mut App) -> Option<Task<()>> {
    let Attachment::Image { width, height, .. } = a else {
        return None;
    };
    let scale = cx.default_global::<Images>().scale.max(1.);
    let tile = (super::tiles::WIDTH, super::tiles::HEIGHT);
    read(a, cover_bounds((*width, *height), tile, scale), cx)
}

/// Whether image `a` can't be read.
pub(super) fn failed(a: &Attachment, cx: &App) -> bool {
    a.blob()
        .is_some_and(|blob| (cx.try_global::<Images>()).is_some_and(|i| i.failed.contains(blob)))
}

/// The most pixels decoded for a box, as a multiple of the device pixels
/// it covers.
const COVER_AREA: f32 = 4.;

/// The size to decode an image of `size` pixels at to fill a box of `box_`
/// design pixels at `scale` device pixels each: no larger than the image,
/// its short side filling the box's, since `ObjectFit::Cover` crops the
/// long one. A picture far longer than the box is shaped would decode
/// mostly to be cropped away, so it gets at most [`COVER_AREA`] times the
/// box's pixels, and fills it a little softer.
fn cover_bounds(size: (u32, u32), box_: (f32, f32), scale: f32) -> Size {
    let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let (w, h) = (box_.0 * scale, box_.1 * scale);
    let fill = (w / width).max(h / height);
    let cap = (COVER_AREA * w * h / (width * height)).sqrt();
    let factor = fill.min(cap).min(1.);
    (
        ((width * factor).round() as u32).max(1),
        ((height * factor).round() as u32).max(1),
    )
}

pub(super) fn for_bounds(a: &Attachment, bounds: Size, cx: &mut App) -> Option<Arc<RenderImage>> {
    if let Some(read) = read(a, bounds, cx) {
        read.detach();
    }
    let cache = cx.default_global::<Images>();
    cache.clock += 1;
    let cached = cache.ready.get_mut(a.blob()?)?;
    cached.used = cache.clock;
    Some(cached.image.clone())
}

/// Reads image `a`'s picture into the cache with the pixels for `bounds`,
/// and draws the windows again. `None` if the cache has it, or it is being
/// read or can't be.
fn read(a: &Attachment, bounds: Size, cx: &mut App) -> Option<Task<()>> {
    let blob = a.blob()?;
    let cache = cx.default_global::<Images>();
    let kept =
        (cache.ready.get(blob)).is_some_and(|c| c.bounds.0 >= bounds.0 && c.bounds.1 >= bounds.1);
    if kept || cache.loading.contains(blob) || cache.failed.contains(blob) {
        return None;
    }
    let blob = blob.clone();
    let Some(image) = load(a, Some(bounds), cx) else {
        cx.default_global::<Images>().failed.insert(blob);
        return None;
    };
    cx.default_global::<Images>().loading.insert(blob.clone());
    Some(cx.spawn(async move |cx| {
        let image = image.await;
        cx.update(|cx| {
            let cache = cx.default_global::<Images>();
            let dropped = match image {
                Some(image) => cache.insert(blob, image, bounds, IMAGE_BUDGET),
                None => {
                    cache.loading.remove(&blob);
                    cache.failed.insert(blob);
                    Vec::new()
                }
            };
            for image in dropped {
                cx.drop_image(image, None);
            }
            cx.refresh_windows();
        });
    }))
}

/// The pixels per point of image attachment `a` at its actual size, from
/// its file's header.
pub(in crate::chat) fn density(a: &Attachment, cx: &App) -> f32 {
    let Attachment::Image { blob, .. } = a else {
        return 1.;
    };
    (paths(cx).map(|paths| chasm_core::attachments::path(&paths, blob.as_str())))
        .and_then(|path| File::open(path).ok())
        .map_or(1., |file| crate::image_stage::density(BufReader::new(file)))
}

/// The file in the attachment store holding image attachment `a`.
pub(in crate::chat) fn stored(a: &Attachment, cx: &App) -> Option<std::path::PathBuf> {
    let Attachment::Image { blob, .. } = a else {
        return None;
    };
    Some(chasm_core::attachments::path(&paths(cx)?, blob.as_str()))
}

pub(in crate::chat) fn load(
    a: &Attachment,
    bounds: Option<Size>,
    cx: &App,
) -> Option<Task<Option<Arc<RenderImage>>>> {
    let Attachment::Image {
        blob, media_type, ..
    } = a
    else {
        return None;
    };
    let format = match media_type.as_str() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let path = chasm_core::attachments::path(&paths(cx)?, blob.as_str());
    let svg = cx.svg_renderer();
    Some(cx.background_spawn(async move {
        let mut file = BufReader::new(File::open(path).ok()?);
        if format == ImageFormat::Png
            && let Some(bounds) = bounds
        {
            if let Some(rows) = PngRows::open(&mut file) {
                return png_preview(rows, bounds);
            }
            file.rewind().ok()?;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        decode(format, bytes, bounds, svg)
    }))
}

fn decode(
    format: ImageFormat,
    bytes: Vec<u8>,
    bounds: Option<Size>,
    svg: gpui::SvgRenderer,
) -> Option<Arc<RenderImage>> {
    let input = Cursor::new(bytes.as_slice());
    if format == ImageFormat::Gif {
        // A truncated GIF can return the same error forever at EOF. Keep
        // the complete prefix in both the thumbnail and the viewer.
        let frames = GifDecoder::new(input).ok()?.into_frames();
        return animation(frames.map_while(Result::ok), bounds);
    }
    if format == ImageFormat::Webp && bounds.is_some() {
        let mut decoder = WebPDecoder::new(input).ok()?;
        if decoder.has_animation() {
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            return animation(decoder.into_frames().flatten(), bounds);
        }
    }
    // GPUI applies EXIF orientation to still images.
    let image = Image::from_bytes(format, bytes).to_image_data(svg).ok()?;
    match bounds {
        Some(bounds) => downsample(image, bounds),
        None => Some(image),
    }
}

/// Resize each composited frame before decoding the next, keeping GPUI's
/// BGRA channel order and the original frame delays.
fn animation(
    frames: impl Iterator<Item = image::Frame>,
    bounds: Option<Size>,
) -> Option<Arc<RenderImage>> {
    let mut thumbnails = Vec::new();
    for mut frame in frames {
        let pixels = frame.buffer_mut();
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let (w, h) = pixels.dimensions();
        if let Some(bounds) = bounds
            && (w > bounds.0 || h > bounds.1)
        {
            let (nw, nh) = fit((w, h), bounds);
            *pixels =
                image::imageops::resize(pixels, nw, nh, image::imageops::FilterType::Triangle);
        }
        thumbnails.push(frame);
    }
    (!thumbnails.is_empty()).then(|| Arc::new(RenderImage::new(thumbnails)))
}

fn downsample(image: Arc<RenderImage>, bounds: Size) -> Option<Arc<RenderImage>> {
    let size = |i| {
        let sz = image.size(i);
        (sz.width.0 as u32, sz.height.0 as u32)
    };
    if (0..image.frame_count()).all(|i| {
        let (w, h) = size(i);
        w <= bounds.0 && h <= bounds.1
    }) {
        return Some(image);
    }
    let mut frames = Vec::with_capacity(image.frame_count());
    for i in 0..image.frame_count() {
        let (w, h) = size(i);
        let (nw, nh) = fit((w, h), bounds);
        let frame = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(w, h, image.as_bytes(i)?)?;
        let scaled = image::imageops::resize(&frame, nw, nh, image::imageops::FilterType::Triangle);
        frames.push(image::Frame::from_parts(scaled, 0, 0, image.delay(i)));
    }
    Some(Arc::new(RenderImage::new(frames)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn gif() -> Vec<u8> {
        let frame = |w, h, color, ms| {
            let pixels = RgbaImage::from_pixel(w, h, Rgba(color));
            Frame::from_parts(pixels, 0, 0, Delay::from_numer_denom_ms(ms, 1))
        };
        let mut bytes = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode_frames([
                frame(13, 9, [200, 0, 0, 255], 100),
                frame(7, 5, [0, 160, 20, 255], 250),
            ])
            .unwrap();
        bytes
    }

    /// Two lossless frames on a 13 × 9 canvas. Dispose the first before
    /// the smaller, translucent second frame exposes the background.
    fn webp() -> Vec<u8> {
        fn chunk(bytes: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
            bytes.extend(tag);
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(data);
        }
        let mut body = b"WEBP".to_vec();
        chunk(&mut body, b"VP8X", &[0x12, 0, 0, 0, 12, 0, 0, 8, 0, 0]);
        chunk(&mut body, b"ANIM", &[10, 20, 30, 255, 0, 0]);
        for (w, h, ms, rgba) in [
            (13u8, 9u8, 100, [200, 0, 0, 255]),
            (7, 5, 250, [0, 160, 20, 128]),
        ] {
            let pixels = RgbaImage::from_pixel(w.into(), h.into(), Rgba(rgba));
            let mut encoded = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut encoded)
                .encode(&pixels, w.into(), h.into(), image::ExtendedColorType::Rgba8)
                .unwrap();
            let mut frame = vec![0, 0, 0, 0, 0, 0, w - 1, 0, 0, h - 1, 0, 0, ms, 0, 0, 1];
            // The VP8L chunk without the RIFF and WEBP header.
            frame.extend(&encoded[12..]);
            chunk(&mut body, b"ANMF", &frame);
        }
        let mut bytes = Vec::new();
        chunk(&mut bytes, b"RIFF", &body);
        bytes
    }

    fn check_thumbnail(
        format: ImageFormat,
        input: &[u8],
        bounds: Size,
        svg: &gpui::SvgRenderer,
    ) -> Option<Arc<RenderImage>> {
        let expected = Image::from_bytes(format, input.to_vec())
            .to_image_data(svg.clone())
            .ok()
            .and_then(|image| downsample(image, bounds));
        let actual = decode(format, input.to_vec(), Some(bounds), svg.clone());
        assert_eq!(expected.is_some(), actual.is_some());
        if let (Some(expected), Some(actual)) = (&expected, &actual) {
            assert_eq!(expected.frame_count(), actual.frame_count());
            for i in 0..expected.frame_count() {
                assert_eq!(expected.size(i), actual.size(i));
                assert_eq!(expected.delay(i), actual.delay(i));
                assert_eq!(expected.as_bytes(i), actual.as_bytes(i));
            }
        }
        actual
    }

    #[test]
    fn a_cover_decodes_what_fills_its_box_within_a_cap() {
        // A landscape picture fills a 3:2 box at 2x by its height.
        assert_eq!(cover_bounds((1568, 882), (150., 100.), 2.), (356, 200));
        // A portrait one by its width.
        assert_eq!(cover_bounds((882, 1568), (150., 100.), 2.), (300, 533));
        // A small one decodes as it is.
        assert_eq!(cover_bounds((120, 80), (150., 100.), 2.), (120, 80));
        // A strip mostly cropped away gets at most four boxes' pixels.
        let (w, h) = cover_bounds((3200, 420), (150., 100.), 2.);
        assert!(w * h <= 4 * 300 * 200, "{w}x{h}");
        assert!(h >= 160, "{w}x{h} is too soft");
        let (w, h) = cover_bounds((1568, 60), (150., 100.), 2.);
        assert_eq!((w, h), (1568, 60), "a strip short of the box decodes whole");
    }

    #[gpui::test]
    fn animated_thumbnails_match_gpui_frame_for_frame(cx: &mut gpui::TestAppContext) {
        let svg = cx.update(|cx| cx.svg_renderer());
        for (format, bytes) in [(ImageFormat::Gif, gif()), (ImageFormat::Webp, webp())] {
            for bounds in [(4, 4), (13, 9)] {
                let thumb = check_thumbnail(format, &bytes, bounds, &svg).unwrap();
                assert_eq!(thumb.frame_count(), 2);
                assert_eq!(thumb.delay(0), Delay::from_numer_denom_ms(100, 1));
                assert_eq!(thumb.delay(1), Delay::from_numer_denom_ms(250, 1));
                if bounds == (13, 9) {
                    let full = decode(format, bytes.clone(), None, svg.clone()).unwrap();
                    for i in 0..2 {
                        assert_eq!(thumb.as_bytes(i), full.as_bytes(i));
                        assert_eq!(thumb.delay(i), full.delay(i));
                    }
                }
            }
            // A truncated second frame still leaves the first to display.
            for bounds in [Some((4, 4)), None] {
                let partial = decode(
                    format,
                    bytes[..bytes.len() - 8].to_vec(),
                    bounds,
                    svg.clone(),
                );
                assert_eq!(partial.unwrap().frame_count(), 1);
            }
            assert!(check_thumbnail(format, &bytes[..3], (4, 4), &svg).is_none());
        }
    }

    #[gpui::test]
    fn still_webp_keeps_its_exif_orientation(cx: &mut gpui::TestAppContext) {
        use image::ImageEncoder as _;

        let mut bytes = Vec::new();
        let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
        // Little-endian TIFF with Orientation=6 (90° clockwise).
        encoder
            .set_exif_metadata(vec![
                73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
            ])
            .unwrap();
        encoder
            .encode(
                &[10, 20, 30, 40, 50, 60],
                2,
                1,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let svg = cx.update(|cx| cx.svg_renderer());
        let thumb = check_thumbnail(ImageFormat::Webp, &bytes, (2, 2), &svg).unwrap();
        assert_eq!(thumb.size(0), gpui::size(1.into(), 2.into()));
    }

    #[test]
    fn upgrading_and_eviction_release_the_previous_images() {
        let mut cache = Images::default();
        let id = |c: char| c.to_string().repeat(64).parse::<BlobId>().unwrap();
        let bitmap = |w| Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(w, 1))]));
        let first = bitmap(1);
        let older = bitmap(1);
        cache.insert(id('a'), first.clone(), (1, 1), 12);
        cache.insert(id('b'), older.clone(), (1, 1), 12);
        let replaced = cache.insert(id('a'), bitmap(2), (2, 1), 12);
        assert_eq!(replaced[0].id, first.id);
        let evicted = cache.insert(id('c'), bitmap(1), (1, 1), 12);
        assert_eq!(evicted[0].id, older.id);
        assert_eq!(cache.cost, 12);
    }

    #[gpui::test]
    fn decoded_bytes_count_cached_and_held_bitmaps(cx: &mut gpui::TestAppContext) {
        let bitmap = |w| Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(w, 1))]));
        let start = cx.update(|cx| decoded_bytes(cx));
        let id = "a".repeat(64).parse::<BlobId>().unwrap();
        cx.update(|cx| {
            cx.default_global::<Images>()
                .insert(id, bitmap(2), (2, 1), IMAGE_BUDGET);
        });
        assert_eq!(cx.update(|cx| decoded_bytes(cx)), start + 8);
        let held = Held::new(&bitmap(5));
        assert_eq!(cx.update(|cx| decoded_bytes(cx)), start + 28);
        drop(held);
        assert_eq!(cx.update(|cx| decoded_bytes(cx)), start + 8);
    }
}
