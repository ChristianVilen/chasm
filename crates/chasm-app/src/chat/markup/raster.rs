//! Renders marks off the main thread: as a layer the overlay shows over
//! the picture, and into the picture itself when the user is done.

use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};

use super::marks::{self, Mark, Metrics, Rect, Shape};

/// The system's fonts, read once, for the callouts' text.
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// Reads the system's fonts ahead of the first callout.
pub fn warm() {
    fonts();
}

/// Options for drawing `list`: with the system's fonts if it has text.
fn options(list: &[Mark]) -> usvg::Options<'static> {
    let text = (list.iter()).any(|m| matches!(m.shape, Shape::Callout { .. }));
    match text {
        true => usvg::Options {
            fontdb: fonts(),
            ..usvg::Options::default()
        },
        false => usvg::Options::default(),
    }
}

/// The widest line of each callout of `list` as the fonts set it, 0 for
/// other marks.
fn widths(list: &[Mark], m: &Metrics, options: &usvg::Options) -> Vec<f32> {
    let measured = usvg::Tree::from_str(&marks::measure_svg(list, m), options).ok();
    list.iter()
        .enumerate()
        .map(|(ix, mark)| match &mark.shape {
            Shape::Callout { text, .. } => text
                .lines()
                .enumerate()
                .map(|(j, line)| {
                    (measured.as_ref())
                        .and_then(|tree| tree.node_by_id(&marks::line_id(ix, j)))
                        .map(|node| node.abs_bounding_box().width())
                        .filter(|w| *w > 0.)
                        .unwrap_or_else(|| marks::estimate(line, m))
                })
                .fold(0., f32::max),
            _ => 0.,
        })
        .collect()
}

/// Draws `list`'s marks but `skip` onto `pixmap`, which is the image's
/// size. Each callout's area, where it is one. Errs when the marks' SVG
/// does not parse.
fn draw(
    pixmap: &mut tiny_skia::Pixmap,
    list: &[Mark],
    skip: Option<usize>,
    m: &Metrics,
) -> Result<Vec<Option<Rect>>, String> {
    let options = options(list);
    let widths = widths(list, m, &options);
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    let svg = marks::svg(list, skip, w, h, m, &widths);
    let tree = usvg::Tree::from_str(&svg, &options).map_err(|e| e.to_string())?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    Ok(list
        .iter()
        .zip(&widths)
        .map(|(mark, width)| match &mark.shape {
            Shape::Callout { at, text } => {
                Some(marks::callout_box(*at, text.lines().count(), *width, m).rect)
            }
            _ => None,
        })
        .collect())
}

/// The marks as a layer the overlay draws over the picture.
pub struct Layer {
    /// `width` by `height` pixels in GPUI's BGRA order, straight alpha.
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Each callout's area.
    pub boxes: Vec<Option<Rect>>,
}

/// `list`'s marks but `skip` on a clear layer of `width` by `height`.
pub fn layer(width: u32, height: u32, list: &[Mark], skip: Option<usize>) -> Option<Layer> {
    let mut pixmap = tiny_skia::Pixmap::new(width.max(1), height.max(1))?;
    let m = Metrics::of(width as f32, height as f32);
    let boxes = draw(&mut pixmap, list, skip, &m).ok()?;
    let mut bgra = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let c = px.demultiply();
        bgra.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
    }
    Some(Layer {
        bgra,
        width: pixmap.width(),
        height: pixmap.height(),
        boxes,
    })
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
    let m = Metrics::of(w as f32, h as f32);
    draw(&mut pixmap, &list, None, &m)?;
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

    #[test]
    fn the_layer_is_clear_but_for_the_marks() {
        let list = [Mark {
            shape: Shape::Highlight {
                points: vec![point(10., 10.), point(40., 10.)],
            },
            ink: 3,
        }];
        let layer = layer(50, 20, &list, None).unwrap();
        let px = |x: usize, y: usize| {
            let i = (y * 50 + x) * 4;
            [
                layer.bgra[i],
                layer.bgra[i + 1],
                layer.bgra[i + 2],
                layer.bgra[i + 3],
            ]
        };
        assert_eq!(px(0, 19)[3], 0);
        // Translucent blue, in BGRA.
        let [b, _, r, a] = px(25, 10);
        assert!(b > r && (90..=100).contains(&a), "{b} {r} {a}");
        assert_eq!(layer.boxes, [None]);
    }
}
