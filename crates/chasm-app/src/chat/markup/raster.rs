//! Renders marks off the main thread: as a layer the overlay shows over
//! the picture, and into the picture itself when the user is done.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use resvg::{tiny_skia, usvg};

use super::marks::{self, Mark, Metrics, Rect, Shape};
use crate::svg_draw::{fonts, straight_bgra};

/// Reads the system's fonts ahead of the first callout.
pub fn warm() {
    fonts();
}

/// A callout drawn with its top left at the origin, to draw wherever it
/// is, and its widest line's width as the fonts set it.
struct Callout {
    tree: usvg::Tree,
    width: f32,
}

/// Callout `number` of `text` in `ink` at `m`'s size. Setting text is
/// most of the cost of drawing marks, and a drag redraws them all many
/// times over, so callouts drawn lately are kept.
fn callout(text: &str, ink: usize, number: usize, m: &Metrics) -> Result<Arc<Callout>, String> {
    type Key = (String, usize, usize, [u32; 3]);
    static KEPT: Mutex<Option<HashMap<Key, Arc<Callout>>>> = Mutex::new(None);
    let key = (
        text.to_owned(),
        ink,
        number,
        [m.stroke.to_bits(), m.halo.to_bits(), m.text.to_bits()],
    );
    if let Some(c) = (KEPT.lock().unwrap().as_ref()).and_then(|kept| kept.get(&key)) {
        return Ok(c.clone());
    }
    let options = usvg::Options {
        fontdb: fonts(),
        ..usvg::Options::default()
    };
    let width = measure(text, m, &options);
    let mark = Mark {
        shape: Shape::Callout {
            at: gpui::point(0., 0.),
            text: text.to_owned(),
        },
        ink,
    };
    let mut body = String::new();
    marks::mark_svg(&mut body, &mark, number, width, m);
    let rect = marks::callout_box(gpui::point(0., 0.), text.lines().count(), width, m).rect;
    let svg = marks::document(rect.w.max(1.), rect.h.max(1.), &body);
    let tree = usvg::Tree::from_str(&svg, &options).map_err(|e| e.to_string())?;
    let c = Arc::new(Callout { tree, width });
    let mut kept = KEPT.lock().unwrap();
    let kept = kept.get_or_insert_with(HashMap::new);
    if kept.len() >= 64 {
        kept.clear();
    }
    kept.insert(key, c.clone());
    Ok(c)
}

/// The widest line of a callout's `text` as the fonts set it.
fn measure(text: &str, m: &Metrics, options: &usvg::Options) -> f32 {
    let measured = usvg::Tree::from_str(&marks::measure_svg(text, m), options).ok();
    text.lines()
        .enumerate()
        .map(|(j, line)| {
            (measured.as_ref())
                .and_then(|tree| tree.node_by_id(&marks::line_id(j)))
                .map(|node| node.abs_bounding_box().width())
                .filter(|w| *w > 0.)
                .unwrap_or_else(|| marks::estimate(line, m))
        })
        .fold(0., f32::max)
}

/// A crop in physical pixels of the scaled image. Geometry and text
/// layout stay in source pixels, including for marks outside the crop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub natural: (u32, u32),
    pub scale: f32,
    pub x: f32,
    pub y: f32,
    pub width: u32,
    pub height: u32,
}

impl Preview {
    fn original(width: u32, height: u32) -> Self {
        Self {
            natural: (width, height),
            scale: 1.,
            x: 0.,
            y: 0.,
            width,
            height,
        }
    }
}

/// Draws all but the skipped mark and returns each callout's area.
fn draw(
    pixmap: &mut tiny_skia::Pixmap,
    list: &[Mark],
    skip: Option<usize>,
    view: Preview,
) -> Result<Vec<Option<Rect>>, String> {
    let (w, h) = (view.natural.0 as f32, view.natural.1 as f32);
    let m = &Metrics::of(w, h);
    let transform =
        tiny_skia::Transform::from_row(view.scale, 0., 0., view.scale, -view.x, -view.y);
    // Marks without text between callouts, drawn as one.
    let mut run = String::new();
    let flush = |run: &mut String, pixmap: &mut tiny_skia::Pixmap| {
        if run.is_empty() {
            return Ok(());
        }
        let svg = marks::document(w, h, run);
        run.clear();
        let tree =
            usvg::Tree::from_str(&svg, &usvg::Options::default()).map_err(|e| e.to_string())?;
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        Ok::<_, String>(())
    };
    let mut boxes = Vec::with_capacity(list.len());
    let mut number = 0;
    for (ix, mark) in list.iter().enumerate() {
        let Shape::Callout { at, text } = &mark.shape else {
            boxes.push(None);
            if Some(ix) != skip {
                marks::mark_svg(&mut run, mark, 0, 0., m);
            }
            continue;
        };
        number += 1;
        let c = callout(text, mark.ink, number, m)?;
        boxes.push(Some(
            marks::callout_box(*at, text.lines().count(), c.width, m).rect,
        ));
        if Some(ix) != skip {
            flush(&mut run, pixmap)?;
            resvg::render(
                &c.tree,
                transform.pre_translate(at.x, at.y),
                &mut pixmap.as_mut(),
            );
        }
    }
    flush(&mut run, pixmap)?;
    Ok(boxes)
}

/// The marks as a layer the overlay draws over the picture.
pub struct Layer {
    /// The crop's pixels in GPUI's BGRA order, straight alpha.
    pub bgra: Vec<u8>,
    /// Each callout's area.
    pub boxes: Vec<Option<Rect>>,
}

/// The pixels of `svg` drawn at `width` by `height`, four bytes each.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn drawn(svg: &str, width: u32, height: u32) -> Option<Vec<u8>> {
    let options = usvg::Options {
        fontdb: fonts(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let whole = tiny_skia::Transform::identity();
    resvg::render(&tree, whole, &mut pixmap.as_mut());
    Some(pixmap.take())
}

/// The visible marks on a clear layer.
pub fn layer(view: Preview, list: &[Mark], skip: Option<usize>) -> Option<Layer> {
    let mut pixmap = tiny_skia::Pixmap::new(view.width, view.height)?;
    let boxes = draw(&mut pixmap, list, skip, view).ok()?;
    let bgra = straight_bgra(pixmap);
    Some(Layer { bgra, boxes })
}

/// The image of file bytes `original`, `width` by `height` as its
/// attachment says, with `list`'s marks drawn into it, as a PNG of
/// `density` pixels per point.
pub fn flatten(
    original: &[u8],
    width: u32,
    height: u32,
    list: &[Mark],
    density: f32,
) -> Result<Vec<u8>, String> {
    let image = image::ImageReader::new(std::io::Cursor::new(original))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = image.into_decoder().map_err(|e| e.to_string())?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).ok();
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let rgba = image.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("the image has no pixels")?;
    for (out, px) in pixmap.pixels_mut().iter_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = px.0;
        *out = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
    }
    // Marks are in the attachment's pixels; a file read otherwise turned
    // or sized takes them scaled.
    let (sx, sy) = (
        w as f32 / width.max(1) as f32,
        h as f32 / height.max(1) as f32,
    );
    let list: Vec<Mark> = if (sx - 1.).abs() < 0.001 && (sy - 1.).abs() < 0.001 {
        list.to_vec()
    } else {
        list.iter().map(|mark| scaled(mark, sx, sy)).collect()
    };
    draw(&mut pixmap, &list, None, Preview::original(w, h))?;
    // An opaque picture stays opaque under the marks, so RGB is lossless.
    let opaque = pixmap.pixels().iter().all(|px| px.alpha() == 255);
    let mut pixels = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let c = px.demultiply();
        if opaque {
            pixels.extend_from_slice(&[c.red(), c.green(), c.blue()]);
        } else {
            pixels.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(if opaque {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    encoder.set_depth(png::BitDepth::Eight);
    if density > 1. {
        // As a Retina screenshot says it, so it shows at its size.
        let per_metre = (density * 72. / 0.0254).round() as u32;
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: per_metre,
            yppu: per_metre,
            unit: png::Unit::Meter,
        }));
    }
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(&pixels)
        .map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

fn scaled(mark: &Mark, sx: f32, sy: f32) -> Mark {
    let p = |p: &marks::P| gpui::point(p.x * sx, p.y * sy);
    let shape = match &mark.shape {
        Shape::Arrow { from, to } => Shape::Arrow {
            from: p(from),
            to: p(to),
        },
        Shape::Box { from, to } => Shape::Box {
            from: p(from),
            to: p(to),
        },
        Shape::Highlight { points } => Shape::Highlight {
            points: points.iter().map(p).collect(),
        },
        Shape::Callout { at, text } => Shape::Callout {
            at: p(at),
            text: text.clone(),
        },
    };
    Mark {
        shape,
        ink: mark.ink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn at(png: &[u8], x: u32, y: u32) -> [u8; 4] {
        image::load_from_memory(png)
            .unwrap()
            .to_rgba8()
            .get_pixel(x, y)
            .0
    }

    #[test]
    fn done_draws_the_marks_into_the_picture() {
        let list = [Mark {
            shape: Shape::Box {
                from: point(20., 20.),
                to: point(80., 60.),
            },
            ink: 0,
        }];
        let out = flatten(&png(100, 80), 100, 80, &list, 2.).unwrap();
        // The box's red on its edge; the picture inside and outside it.
        let [r, g, b, _] = at(&out, 50, 20);
        assert!(r > 200 && g < 90 && b < 90, "{r} {g} {b}");
        assert_eq!(at(&out, 50, 40), [10, 20, 30, 255]);
        assert_eq!(at(&out, 2, 2), [10, 20, 30, 255]);
        // It keeps the picture's density.
        let decoder = png::Decoder::new(std::io::Cursor::new(&out));
        let reader = decoder.read_info().unwrap();
        assert_eq!(reader.info().pixel_dims.unwrap().xppu, 5669);
        assert_eq!(reader.info().color_type, png::ColorType::Rgb);
    }

    #[test]
    fn done_keeps_alpha_for_a_picture_with_transparency() {
        let mut source = image::RgbaImage::from_pixel(100, 80, image::Rgba([10, 20, 30, 255]));
        source.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let mut bytes = Vec::new();
        source
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let out = flatten(&bytes, 100, 80, &[], 1.).unwrap();
        assert_eq!(at(&out, 0, 0), [0, 0, 0, 0]);
        let decoder = png::Decoder::new(std::io::Cursor::new(&out));
        let reader = decoder.read_info().unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Rgba);
    }
}
