//! What the tests of the places that draw SVGs share.

/// A drawing that names a picture file in every way an SVG can, to test
/// that a place drawing one opens no other file.
#[cfg(test)]
pub mod naming_files {
    use std::io::Write as _;
    use std::path::Path;

    use gpui::RenderImage;

    /// Which of the drawing's cells show: its own shape, a picture it holds
    /// and one held by an SVG it holds.
    pub const SHOWN: [bool; 9] = [true, true, false, false, false, false, false, true, true];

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
