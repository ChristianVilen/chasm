use super::Rect;
use chasm_model::browser_note;
use gpui::{Pixels, Point, RenderImage, Size, point, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct Frame {
    pub image: Arc<RenderImage>,
    layout: Value,
}

/// The outcome of a single attempt to freeze the page.
pub(super) enum Freeze {
    Ready(Frame),
    /// The page changed while it was being captured; trying again may work.
    Changed,
    Failed,
}

/// The most of the viewport's area that moving elements may cover before a
/// capture is treated as a layout change and retried instead of dropping them.
const MAX_CHANGED_AREA: f64 = 0.15;

/// Reconciles the layout readings taken before and after a snapshot.
///
/// Identical readings pass through unchanged. When only a small area of
/// elements moved (such as a spinner, clock or animated control) while the
/// viewport, scroll position and selection stayed still, the moving elements
/// are omitted so every element told to the agent matches the picture. A
/// broader layout change, resize, scroll or selection change returns `None`.
#[cfg(any(unix, test))]
pub(crate) fn reconcile(before: &str, after: &str) -> Option<String> {
    if before == after {
        return Some(before.to_owned());
    }
    let Value::Object(mut before_obj) = serde_json::from_str(before).ok()? else {
        return None;
    };
    let Value::Object(after_obj) = serde_json::from_str(after).ok()? else {
        return None;
    };
    let width = before_obj.get("width").and_then(Value::as_f64)?;
    let height = before_obj.get("height").and_then(Value::as_f64)?;
    if !(width.is_finite() && height.is_finite() && width > 0. && height > 0.) {
        return None;
    }
    if before_obj.len() != after_obj.len() {
        return None;
    }
    for (key, value) in &before_obj {
        if key == "elements" {
            continue;
        }
        if after_obj.get(key) != Some(value) {
            return None;
        }
    }
    let before_els = before_obj.get("elements").and_then(Value::as_array)?;
    let after_els = after_obj.get("elements").and_then(Value::as_array)?;
    let mut matched = vec![false; after_els.len()];
    let mut stable = Vec::with_capacity(before_els.len());
    let mut changed = Vec::new();
    for el in before_els {
        if let Some(i) = after_els
            .iter()
            .enumerate()
            .position(|(i, other)| !matched[i] && other == el)
        {
            matched[i] = true;
            stable.push(el.clone());
        } else {
            changed.push(visible_rect(el, width, height));
        }
    }
    for (i, el) in after_els.iter().enumerate() {
        if !matched[i] {
            changed.push(visible_rect(el, width, height));
        }
    }
    if !before_els.is_empty() && stable.is_empty() {
        return None;
    }
    if union_area(&changed) > width * height * MAX_CHANGED_AREA {
        return None;
    }
    before_obj.insert("elements".into(), Value::Array(stable));
    Some(Value::Object(before_obj).to_string())
}

#[cfg(any(unix, test))]
fn visible_rect(el: &Value, width: f64, height: f64) -> [f64; 4] {
    let bounds = el.get("bounds").and_then(Value::as_array);
    let Some([x, y, w, h]) = bounds.and_then(|b| {
        Some([
            b.first()?.as_f64()?,
            b.get(1)?.as_f64()?,
            b.get(2)?.as_f64()?,
            b.get(3)?.as_f64()?,
        ])
    }) else {
        return [0., 0., width, height];
    };
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return [0., 0., width, height];
    }
    let x1 = x.clamp(0., width);
    let y1 = y.clamp(0., height);
    let x2 = (x + w).clamp(0., width);
    let y2 = (y + h).clamp(0., height);
    [x1, y1, x2.max(x1), y2.max(y1)]
}

#[cfg(any(unix, test))]
fn union_area(rects: &[[f64; 4]]) -> f64 {
    if rects.is_empty() {
        return 0.;
    }
    let mut xs: Vec<f64> = rects.iter().flat_map(|r| [r[0], r[2]]).collect();
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let mut area = 0.;
    let mut ys = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        ys.clear();
        for r in rects {
            if r[0] <= x0 && r[2] >= x1 && r[3] > r[1] {
                ys.push((r[1], r[3]));
            }
        }
        if ys.is_empty() {
            continue;
        }
        ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut cur_y0, mut cur_y1) = ys[0];
        let mut covered_y = 0.;
        for &(y0, y1) in &ys[1..] {
            if y0 <= cur_y1 {
                cur_y1 = cur_y1.max(y1);
            } else {
                covered_y += cur_y1 - cur_y0;
                cur_y0 = y0;
                cur_y1 = y1;
            }
        }
        covered_y += cur_y1 - cur_y0;
        area += (x1 - x0) * covered_y;
    }
    area
}

pub(super) struct Crop {
    pub image: Arc<RenderImage>,
    pub layout: String,
    /// The region's size and how many elements `layout` lists, as the
    /// chat says it of the note once sent.
    pub summary: gpui::SharedString,
    /// It is of text the user selected, which `layout` quotes.
    pub quotes: bool,
}

/// The page around the selected text that its crop shows too, in the
/// page's pixels.
const AROUND: f64 = 4.;
/// The most bytes of the heading and of the text on each side that go with
/// selected text.
const MOST_NEAR: usize = 1024;

/// The text selected on a page, as `selection.js` read it.
#[derive(Deserialize)]
struct Selection {
    text: String,
    /// How long all of it is, in JavaScript's characters.
    length: usize,
    heading: String,
    before: String,
    after: String,
    region: [f64; 4],
}

/// What goes with a note on selected text. The first key names its kind.
#[derive(Serialize)]
struct Quote<'a> {
    selected: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cut: Option<String>,
    page: Option<&'a str>,
    under_heading: &'a str,
    text_before: &'a str,
    text_after: &'a str,
    viewport: [f64; 2],
    region: [f64; 4],
    elements: Vec<&'a Value>,
}

/// The start of `text` that takes at most `most` bytes in JSON.
fn fitting(text: &str, most: usize) -> &str {
    let mut bytes = 0;
    let end = text.char_indices().find(|(_, c)| {
        bytes += match c {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            c if c.is_ascii_control() => 6,
            c => c.len_utf8(),
        };
        bytes > most
    });
    &text[..end.map_or(text.len(), |(i, _)| i)]
}

/// A part of a page: its picture, and in the page's pixels the page's size,
/// where the part is, and the elements in it.
struct Part<'a> {
    image: Arc<RenderImage>,
    viewport: [f64; 2],
    region: [f64; 4],
    elements: Vec<&'a Value>,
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
        let part = self.part(viewport, rect)?;
        let layout = json!({
            "viewport": part.viewport,
            "region": part.region,
            "elements": part.elements,
        });
        Some(Self::noted(part.image, layout.to_string(), false))
    }

    /// The text that was selected on the page as it froze, at `page`, and
    /// where it is on the page drawn at `viewport`.
    pub fn quote(&self, viewport: Size<Pixels>, page: Option<&str>) -> Option<(Rect, Crop)> {
        let selection = Selection::deserialize(&self.layout["selection"]).ok()?;
        let w = self.layout["width"].as_f64()?;
        let h = self.layout["height"].as_f64()?;
        let [x, y, width, height] = selection.region;
        let at = |x: f64, y: f64| {
            let share = |n: f64, of: f64| (n / of).clamp(0., 1.) as f32;
            point(viewport.width * share(x, w), viewport.height * share(y, h))
        };
        let rect = Rect::from_corners(
            at(x - AROUND, y - AROUND),
            at(x + width + AROUND, y + height + AROUND),
        );
        if rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return None;
        }
        let selected = fitting(&selection.text, browser_note::MAX_SELECTED);
        let left = (selection.length).saturating_sub(selected.encode_utf16().count());
        if selected.trim().is_empty() {
            return None;
        }
        let part = self.part(viewport, rect)?;
        let layout = serde_json::to_string(&Quote {
            selected,
            cut: (left > 0).then(|| format!("{left} more characters were selected")),
            page: page.map(|page| fitting(page, 2 * MOST_NEAR)),
            under_heading: fitting(&selection.heading, MOST_NEAR),
            text_before: fitting(&selection.before, MOST_NEAR),
            text_after: fitting(&selection.after, MOST_NEAR),
            viewport: part.viewport,
            region: part.region,
            elements: part.elements,
        })
        .ok()?;
        Some((rect, Self::noted(part.image, layout, true)))
    }

    fn noted(image: Arc<RenderImage>, layout: String, quotes: bool) -> Crop {
        Crop {
            image,
            summary: crate::chat::browser_note::summary(&layout).into(),
            layout,
            quotes,
        }
    }

    fn part(&self, viewport: Size<Pixels>, rect: Rect) -> Option<Part<'_>> {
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
        Some(Part {
            image: image(cropped),
            viewport: [w, h],
            region,
            elements: picked,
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

    #[test]
    fn selected_text_of_any_length_makes_a_layout_the_daemon_takes() {
        let quote = |text: &str| {
            let json = json!({"width":400,"height":200,"elements":[],"selection":{
                "text": text, "length": text.encode_utf16().count(), "heading": "\u{1}".repeat(9000),
                "before": "“".repeat(9000), "after": "", "region": [20, 0, 100, 40],
            }});
            let bytes = vec![255; 40 * 20 * 4];
            let frame = Frame::new(40, 20, bytes, json.to_string().as_bytes()).unwrap();
            frame.quote(size(px(200.), px(100.)), Some("localhost:1/"))
        };
        let (rect, crop) = quote("a \"b\"\nc").unwrap();
        // The page shows at half its size, and the area is a little larger
        // than the text, but no larger than the page.
        assert_eq!(
            rect,
            Rect::new(point(px(8.), px(0.)), size(px(54.), px(22.)))
        );
        let layout: Value = serde_json::from_str(&crop.layout).unwrap();
        assert_eq!(layout["selected"], "a \"b\"\nc");
        assert_eq!(layout["cut"], Value::Null);
        assert_eq!(layout["page"], "localhost:1/");
        for text in [
            "é\n".repeat(40_000),
            "\u{1}".repeat(40_000) + "a",
            "\"".repeat(40_000),
        ] {
            let (_, crop) = quote(&text).unwrap();
            assert!(
                browser_note::is_layout(&crop.layout),
                "{}",
                crop.layout.len()
            );
            let layout: Value = serde_json::from_str(&crop.layout).unwrap();
            let selected = layout["selected"].as_str().unwrap();
            assert!(text.starts_with(selected));
            let left = text.encode_utf16().count() - selected.encode_utf16().count();
            assert!(
                layout["cut"]
                    .as_str()
                    .unwrap()
                    .starts_with(&left.to_string())
            );
        }
        assert!(quote(" \n").is_none());
    }

    #[test]
    fn reconcile_drops_moving_elements_but_rejects_scroll_resize_selection_and_reflow() {
        assert_eq!(reconcile("'still'", "'still'").as_deref(), Some("'still'"));
        assert!(reconcile("'a'", "'b'").is_none());

        let button = json!({"selector": "body > button:nth-child(1)", "bounds": [20, 20, 120, 40], "display": "block"});
        let spinner_a = json!({"selector": "body > div:nth-child(2)", "bounds": [200, 20, 20, 20], "display": "block"});
        let spinner_b = json!({"selector": "body > div:nth-child(2)", "bounds": [196, 16, 28, 28], "display": "block"});
        let page = |els: Vec<Value>, scroll: [f64; 2], width: f64, selection: Option<Value>| {
            let mut obj = json!({"width": width, "height": 400, "scroll": scroll, "elements": els});
            if let Some(sel) = selection {
                obj["selection"] = sel;
            }
            obj.to_string()
        };

        // A small spinning icon (or multi-path SVG inside the same small box)
        // is omitted while the static button stays.
        let before = page(
            vec![button.clone(), spinner_a.clone()],
            [0., 0.],
            640.,
            None,
        );
        let after = page(
            vec![button.clone(), spinner_b.clone()],
            [0., 0.],
            640.,
            None,
        );
        let kept: Value = serde_json::from_str(&reconcile(&before, &after).unwrap()).unwrap();
        assert_eq!(kept["elements"], json!([button]));

        // Overlapping SVG paths inside a small spinner share union area.
        let mut svg_before = vec![button.clone()];
        let mut svg_after = vec![button.clone()];
        for i in 0..8 {
            svg_before.push(json!({"selector": format!("svg > path:nth-child({})", i + 1), "bounds": [200, 20, 24, 24], "display": "inline"}));
            svg_after.push(json!({"selector": format!("svg > path:nth-child({})", i + 1), "bounds": [196, 16, 32, 32], "display": "inline"}));
        }
        let kept: Value = serde_json::from_str(
            &reconcile(
                &page(svg_before, [0., 0.], 640., None),
                &page(svg_after, [0., 0.], 640., None),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(kept["elements"], json!([button]));

        // Scroll or resize always fails.
        assert!(
            reconcile(
                &page(vec![button.clone()], [0., 0.], 640., None),
                &page(vec![button.clone()], [0., 10.], 640., None),
            )
            .is_none()
        );
        assert!(
            reconcile(
                &page(vec![button.clone()], [0., 0.], 640., None),
                &page(vec![button.clone()], [0., 0.], 800., None),
            )
            .is_none()
        );

        // Selection preserved when only a spinner moves, rejected if selection changes.
        let sel = json!({"text": "hello", "length": 5, "heading": "", "before": "", "after": "", "region": [20, 20, 40, 16]});
        let sel2 = json!({"text": "hello", "length": 5, "heading": "", "before": "", "after": "", "region": [20, 30, 40, 16]});
        let kept: Value = serde_json::from_str(
            &reconcile(
                &page(
                    vec![button.clone(), spinner_a.clone()],
                    [0., 0.],
                    640.,
                    Some(sel.clone()),
                ),
                &page(
                    vec![button.clone(), spinner_b.clone()],
                    [0., 0.],
                    640.,
                    Some(sel.clone()),
                ),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(kept["selection"], sel);
        assert!(
            reconcile(
                &page(vec![button.clone()], [0., 0.], 640., Some(sel)),
                &page(vec![button.clone()], [0., 0.], 640., Some(sel2)),
            )
            .is_none()
        );

        // A reflow covering a large part of the viewport is rejected.
        let big_a = json!({"selector": "body > main:nth-child(2)", "bounds": [0, 80, 640, 300], "display": "block"});
        let big_b = json!({"selector": "body > main:nth-child(2)", "bounds": [0, 120, 640, 260], "display": "block"});
        assert!(
            reconcile(
                &page(vec![button.clone(), big_a], [0., 0.], 640., None),
                &page(vec![button, big_b], [0., 0.], 640., None),
            )
            .is_none()
        );
    }
}
