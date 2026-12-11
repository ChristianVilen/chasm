//! Background image reads and the shared thumbnail cache.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Read, Seek},
    sync::Arc,
};

use chasm_model::{Attachment, BlobId};
use gpui::{App, Global, Image, ImageFormat, RenderImage, Task, Window, prelude::*};

use super::{
    paths,
    png_rows::{PngRows, Size, fit},
    thumbnail_size,
};
use crate::style;

/// Budget in decoded bytes, including every frame of animated thumbnails.
const IMAGE_BUDGET: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Images {
    /// A failed read stays here so a missing file isn't reopened on every draw.
    loading: HashSet<BlobId>,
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
    // Round up to a device scale tier so small zoom changes reuse the bitmap.
    let scale = (f32::from(style::r(1.).to_pixels(window.rem_size())) * window.scale_factor())
        .ceil()
        .max(1.);
    let (w, h) = thumbnail_size(*width, *height);
    // ObjectFit::Cover also fills the minimum short side of a panoramic image.
    let ratio = (w / (*width).max(1) as f32).max(h / (*height).max(1) as f32);
    let factor = (ratio * scale).min(1.);
    let bounds = (
        ((*width as f32 * factor).round() as u32).max(1),
        ((*height as f32 * factor).round() as u32).max(1),
    );
    for_bounds(a, bounds, cx)
}

pub(super) fn for_bounds(a: &Attachment, bounds: Size, cx: &mut App) -> Option<Arc<RenderImage>> {
    let blob = a.blob();
    let cache = cx.default_global::<Images>();
    cache.clock += 1;
    let existing = if let Some(cached) = cache.ready.get_mut(blob) {
        cached.used = cache.clock;
        let image = Some(cached.image.clone());
        if cached.bounds.0 >= bounds.0 && cached.bounds.1 >= bounds.1 {
            return image;
        }
        image
    } else {
        None
    };
    if cache.loading.contains(blob) {
        return existing;
    }
    let read = load(a, Some(bounds), cx)?;
    cx.default_global::<Images>().loading.insert(blob.clone());
    let blob = blob.clone();
    cx.spawn(async move |cx| {
        if let Some(image) = read.await {
            cx.update(|cx| {
                let dropped =
                    cx.default_global::<Images>()
                        .insert(blob, image, bounds, IMAGE_BUDGET);
                for image in dropped {
                    cx.drop_image(image, None);
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
    existing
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
                let size = fit(rows.size(), bounds);
                let pixels = rows.pixels(size, |[r, g, b, a]| [b, g, r, a]).ok()?;
                let bitmap = image::RgbaImage::from_raw(size.0, size.1, pixels)?;
                return Some(Arc::new(RenderImage::new(vec![image::Frame::new(bitmap)])));
            }
            file.rewind().ok()?;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        let image = Image::from_bytes(format, bytes).to_image_data(svg).ok()?;
        match bounds {
            Some(bounds) => downsample(image, bounds),
            None => Some(image),
        }
    }))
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

    #[gpui::test]
    fn animated_thumbnails_keep_frame_delays_and_bgra(cx: &mut gpui::TestAppContext) {
        let frame = |color, ms| {
            Frame::from_parts(
                RgbaImage::from_pixel(13, 9, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(ms, 1),
            )
        };
        let mut bytes = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode_frames([frame([200, 0, 0, 255], 100), frame([0, 160, 20, 255], 250)])
            .unwrap();
        let image = Image::from_bytes(ImageFormat::Gif, bytes)
            .to_image_data(cx.update(|cx| cx.svg_renderer()))
            .unwrap();
        let thumb = downsample(image, (4, 4)).unwrap();
        assert_eq!(thumb.frame_count(), 2);
        assert_eq!(thumb.size(0), gpui::size(4.into(), 3.into()));
        assert_eq!(thumb.delay(0), Delay::from_numer_denom_ms(100, 1));
        assert_eq!(thumb.delay(1), Delay::from_numer_denom_ms(250, 1));
        assert_eq!(&thumb.as_bytes(0).unwrap()[..4], &[0, 0, 200, 255]);
        assert_eq!(&thumb.as_bytes(1).unwrap()[..4], &[20, 160, 0, 255]);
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
}
