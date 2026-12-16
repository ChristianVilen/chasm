use super::Rect;
use gpui::{Pixels, Point, RenderImage, Size, point};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct Frame {
    pub image: Arc<RenderImage>,
    layout: Value,
}

pub(super) struct Crop {
    pub image: Arc<RenderImage>,
    pub layout: String,
    /// The region's size and how many elements `layout` lists, as the
    /// chat says it of the note once sent.
    pub summary: gpui::SharedString,
}

fn image(bitmap: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![image::Frame::new(bitmap)]))
}

/// A page's tightly packed premultiplied BGRA pixels as GPUI draws them,
/// which keeps them in that order whatever the buffer's type says.
#[cfg(any(unix, test))]
pub(super) fn page_image(w: u32, h: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    image::RgbaImage::from_raw(w, h, bgra).map(image)
}

pub(super) fn selection(start: Point<Pixels>, end: Point<Pixels>, size: Size<Pixels>) -> Rect {
    Rect::from_corners(
        point(start.x.min(end.x), start.y.min(end.y)),
        point(start.x.max(end.x), start.y.max(end.y)),
    )
    .intersect(&Rect::new(Point::default(), size))
}

impl Frame {
    #[cfg(any(unix, test))]
    pub fn new(w: u32, h: u32, bytes: Vec<u8>, json: &[u8]) -> Option<Self> {
        let layout: Value = serde_json::from_slice(json).ok()?;
        if layout["width"].as_f64()? <= 0. || layout["height"].as_f64()? <= 0. {
            return None;
        }
        Some(Self {
            image: page_image(w, h, bytes)?,
            layout,
        })
    }

    pub fn crop(&self, viewport: Size<Pixels>, rect: Rect) -> Option<Crop> {
        let bitmap = self.image.size(0);
        let width = u32::from(bitmap.width);
        let height = u32::from(bitmap.height);
        let scale = |p: Pixels, total: Pixels| f64::from(p / total).clamp(0., 1.);
        let left = scale(rect.origin.x, viewport.width);
        let top = scale(rect.origin.y, viewport.height);
        let right = scale(rect.right(), viewport.width);
        let bottom = scale(rect.bottom(), viewport.height);
        let ix = |x: f64| (x * f64::from(width)).round() as u32;
        let iy = |y: f64| (y * f64::from(height)).round() as u32;
        let (l, t, r, b) = (ix(left), iy(top), ix(right), iy(bottom));
        if r <= l || b <= t {
            return None;
        }
        let mut data = Vec::with_capacity(((r - l) * (b - t) * 4) as usize);
        for row in self
            .image
            .as_bytes(0)?
            .chunks_exact(width as usize * 4)
            .skip(t as usize)
            .take((b - t) as usize)
        {
            data.extend_from_slice(&row[l as usize * 4..r as usize * 4]);
        }
        let cropped = image::RgbaImage::from_raw(r - l, b - t, data)?;
        let w = self.layout["width"].as_f64()?;
        let h = self.layout["height"].as_f64()?;
        let mut elements: Vec<_> = self.layout["elements"]
            .as_array()?
            .iter()
            .filter_map(|el| {
                let bounds = &el["bounds"];
                let (x, y, ew, eh) = (
                    bounds[0].as_f64()?,
                    bounds[1].as_f64()?,
                    bounds[2].as_f64()?,
                    bounds[3].as_f64()?,
                );
                (x < right * w && y < bottom * h && x + ew > left * w && y + eh > top * h)
                    .then_some((ew * eh, el))
            })
            .collect();
        // Keep small controls and reserve room for their layout containers.
        elements.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut picked = Vec::new();
        for (_, el) in &elements {
            if picked.len() == 9 {
                break;
            }
            picked.push(*el);
        }
        for (_, el) in elements.iter().skip(9) {
            if picked.len() == 12 {
                break;
            }
            if matches!(
                el["display"].as_str(),
                Some("flex" | "grid" | "inline-flex" | "inline-grid")
            ) {
                picked.push(*el);
            }
        }
        let region = [left * w, top * h, (right - left) * w, (bottom - top) * h]
            .map(|n| (n * 10.).round() / 10.);
        let layout = json!({"viewport":[w,h],"region":region,"elements":picked}).to_string();
        Some(Crop {
            image: image(cropped),
            summary: crate::chat::browser_note::summary(&layout).into(),
            layout,
        })
    }
}

pub(super) fn png(crop: &RenderImage) -> Result<Vec<u8>, String> {
    let size = crop.size(0);
    let mut rgba = crop.as_bytes(0).ok_or("Missing crop")?.to_owned();
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        let alpha = u32::from(p[3]);
        if alpha > 0 && alpha < 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let bitmap = image::RgbaImage::from_raw(size.width.into(), size.height.into(), rgba)
        .ok_or("Incomplete crop")?;
    let mut bytes = Vec::new();
    bitmap
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, size};

    #[test]
    fn reversed_drag_clamps_and_maps_pixels_and_css_independently() {
        let mut bytes = vec![255; 20 * 10 * 4];
        bytes[440..444].copy_from_slice(&[50, 0, 100, 255]);
        let frame = Frame::new(20,10,bytes,br#"{"width":40,"height":20,"elements":[{"bounds":[19,8,2,4]},{"bounds":[0,0,20,20]}]}"#).unwrap();
        let s = size(px(10.), px(5.));
        let rect = selection(point(px(30.), px(5.)), point(px(5.), px(2.5)), s);
        let crop = frame.crop(s, rect).unwrap();
        let layout: Value = serde_json::from_str(&crop.layout).unwrap();
        assert_eq!(layout["region"], json!([20., 10., 20., 10.]));
        assert_eq!(layout["elements"], json!([{"bounds":[19,8,2,4]}]));
        let pixels = image::load_from_memory(&png(&crop.image).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(pixels.dimensions(), (10, 5));
        assert_eq!(pixels.get_pixel(0, 0).0, [100, 0, 50, 255]);
        let empty = frame
            .crop(
                s,
                selection(point(px(6.), px(3.)), point(px(10.), px(5.)), s),
            )
            .unwrap();
        assert!(empty.layout.contains("\"elements\":[]"));
    }
}
