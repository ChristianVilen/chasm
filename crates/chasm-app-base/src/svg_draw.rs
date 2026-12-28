//! What the SVGs the app draws itself share: the fonts for their text, and
//! their pixels as GPUI takes them.

use std::sync::{Arc, LazyLock};

use resvg::tiny_skia;
use resvg::usvg::{self, FontdbResolver, fontdb::Database};

/// The system's fonts, read once.
static DATABASE: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut db = Database::new();
    #[cfg(any(test, feature = "test-support"))]
    if load_one_font(&mut db) {
        return Arc::new(db);
    }
    db.load_system_fonts();
    Arc::new(db)
});

/// Finds them for an SVG's text.
static FONTS: LazyLock<FontdbResolver> = LazyLock::new(|| FontdbResolver::new(|| DATABASE.clone()));

/// The system's fonts, and what finds them for an SVG's text.
pub fn fonts() -> (&'static Database, &'static FontdbResolver) {
    (&DATABASE, &FONTS)
}

/// Reads the system's fonts ahead of the first text.
pub fn warm() {
    LazyLock::force(&DATABASE);
}

/// Parses `svg`, which never makes the parser open a file: only the pictures
/// it holds as `data:` URLs are drawn.
pub fn parse(svg: &str) -> Result<usvg::Tree, usvg::Error> {
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _, _| None),
            ..Default::default()
        },
        font: &*FONTS,
    };
    usvg::Tree::from_str(svg, &usvg::Options::default(), &resolvers)
}

/// Loads one common system font. Each test runs in a process of its own, and
/// reading every installed font takes seconds on a machine with many.
#[cfg(any(test, feature = "test-support"))]
fn load_one_font(db: &mut Database) -> bool {
    [
        "/System/Library/Fonts/Helvetica.ttc",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ]
    .iter()
    .any(|path| db.load_font_file(path).is_ok())
}

/// `pixmap`'s pixels as GPUI takes them: blue first, not multiplied by alpha.
pub fn straight_bgra(pixmap: tiny_skia::Pixmap) -> Vec<u8> {
    let mut pixels = pixmap.take();
    for px in pixels.as_chunks_mut::<4>().0 {
        match px[3] {
            0 => {}
            255 => px.swap(0, 2),
            a => {
                let c = tiny_skia::PremultipliedColorU8::from_rgba(px[0], px[1], px[2], a)
                    .map(|c| c.demultiply())
                    .unwrap_or(tiny_skia::ColorU8::from_rgba(0, 0, 0, 0));
                px.copy_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
            }
        }
    }
    pixels
}

/// A drawing that names a picture file in every way an SVG can, to test
/// that a place drawing one opens no other file.
#[cfg(any(test, feature = "test-support"))]
pub mod naming_files {
    use std::io::Write as _;
    use std::path::Path;
    use std::sync::Arc;

    use gpui::{NoopTextSystem, RenderImage, SvgRenderer, TextSystem};

    /// Which of the drawing's cells show: its own shape, a picture it holds
    /// and one held by an SVG it holds.
    pub const SHOWN: [bool; 9] = [true, true, false, false, false, false, false, true, true];

    /// GPUI's renderer, without assets or fonts.
    pub fn renderer() -> SvgRenderer {
        let text = Arc::new(TextSystem::new(Arc::new(NoopTextSystem::new())));
        SvgRenderer::new(Arc::new(()), text)
    }

    /// The drawing, a row of square cells, with the picture file it names
    /// written to `dir`.
    pub fn drawing(dir: &Path) -> String {
        let file = dir.join("linked.png");
        image::RgbaImage::from_pixel(10, 10, image::Rgba([255, 0, 0, 255]))
            .save(&file)
            .unwrap();
        let held = data("image/png", &std::fs::read(&file).unwrap());
        let file = file.to_str().unwrap().replace('\\', "/");
        let svg = |href: &str| {
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'>\
                 <image href='{href}' width='10' height='10'/></svg>"
            )
        };
        let image = |cell: u32, attribute: &str, href: &str| {
            let x = cell * 10;
            format!("<image x='{x}' width='10' height='10' {attribute}='{href}'/>")
        };
        let nested = |bytes: &[u8]| data("image/svg+xml", bytes);
        [
            "<svg xmlns='http://www.w3.org/2000/svg' \
             xmlns:xlink='http://www.w3.org/1999/xlink' width='90' height='10'>\
             <rect width='10' height='10'/>"
                .to_owned(),
            image(1, "href", &held),
            image(2, "href", &file),
            image(3, "xlink:href", &file),
            format!(
                "<filter id='f' x='0' y='0' width='1' height='1'><feImage href='{file}'/></filter>\
                 <rect x='40' width='10' height='10' filter='url(#f)'/>"
            ),
            image(5, "href", &nested(svg(&file).as_bytes())),
            image(6, "href", &nested(&compressed(&svg(&file)))),
            image(7, "href", &nested(svg(&held).as_bytes())),
            "<rect x='80' width='10' height='10'/></svg>".to_owned(),
        ]
        .concat()
    }

    /// `svg` as an `.svgz` file holds it.
    pub fn compressed(svg: &str) -> Vec<u8> {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        out.write_all(svg.as_bytes()).unwrap();
        out.finish().unwrap()
    }

    /// Which cells of the drawing `image` show.
    pub fn shown(image: &RenderImage) -> [bool; 9] {
        let size = image.size(0);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        let bytes = image.as_bytes(0).unwrap();
        std::array::from_fn(|cell| {
            let x = w * (2 * cell + 1) / 18;
            bytes[(h / 2 * w + x) * 4 + 3] > 128
        })
    }

    fn data(mime: &str, bytes: &[u8]) -> String {
        let bytes: String = bytes.iter().map(|b| format!("%{b:02x}")).collect();
        format!("data:{mime},{bytes}")
    }
}
