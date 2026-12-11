//! Area-filter a static PNG one scanline at a time for import and display.

use std::io::{self, BufRead, Seek, Write};

use png::{BitDepth, ColorType};

pub(super) type Size = (u32, u32);

pub(super) fn fit((width, height): Size, (max_w, max_h): Size) -> Size {
    let scale = (max_w as f64 / width as f64)
        .min(max_h as f64 / height as f64)
        .min(1.);
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

pub(super) struct PngRows<R: BufRead + Seek> {
    reader: png::Reader<R>,
    color: ColorType,
}

impl<R: BufRead + Seek> PngRows<R> {
    /// Other PNG layouts use the image decoder, which handles frame composition,
    /// orientation, and 16-bit samples. Bound the scratch row and area weights.
    pub(super) fn open(input: R) -> Option<Self> {
        let mut decoder = png::Decoder::new(input);
        decoder.set_transformations(png::Transformations::EXPAND);
        let reader = decoder.read_info().ok()?;
        let info = reader.info();
        let (color, depth) = reader.output_color_type();
        if info.interlaced
            || info.is_animated()
            || info.exif_metadata.is_some()
            || depth != BitDepth::Eight
            || color == ColorType::Indexed
            || info.width.max(info.height) > 32_768
            || u64::from(info.width) * u64::from(info.height) > 100_000_000
        {
            return None;
        }
        Some(Self { reader, color })
    }

    pub(super) fn size(&self) -> Size {
        self.reader.info().size()
    }

    pub(super) fn encode(self, size: Size, output: impl Write) -> io::Result<()> {
        let source = self.reader.info();
        let mut info = png::Info::with_size(size.0, size.1);
        info.color_type = self.color;
        info.bit_depth = BitDepth::Eight;
        info.srgb = source.srgb;
        info.source_gamma = source.source_gamma;
        info.source_chromaticities = source.source_chromaticities;
        info.icc_profile = source.icc_profile.as_deref().map(Into::into);
        let mut encoder = png::Encoder::with_info(output, info)?;
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder.write_header()?;
        let mut stream = writer.stream_writer_with_size(64 * 1024)?;
        self.rows(size, |row| stream.write_all(row))?;
        stream.finish()?;
        writer.finish()?;
        Ok(())
    }

    /// Expand only the output pixels, into the channel order the caller needs.
    pub(super) fn pixels<const N: usize>(
        self,
        size: Size,
        convert: impl Fn([u8; 4]) -> [u8; N],
    ) -> io::Result<Vec<u8>> {
        let channels = self.color.samples();
        let mut pixels = Vec::with_capacity(size.0 as usize * size.1 as usize * N);
        self.rows(size, |row| {
            for pixel in row.chunks_exact(channels) {
                let rgba = match *pixel {
                    [g] => [g, g, g, 255],
                    [g, a] => [g, g, g, a],
                    [r, g, b] => [r, g, b, 255],
                    [r, g, b, a] => [r, g, b, a],
                    _ => unreachable!("expanded PNG samples"),
                };
                pixels.extend_from_slice(&convert(rgba));
            }
            Ok(())
        })?;
        Ok(pixels)
    }

    fn rows(mut self, size: Size, mut emit: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let (sw, sh) = self.size();
        let (dw, dh) = size;
        if (sw, sh) == size {
            while let Some(row) = self.reader.next_row()? {
                emit(row.data())?;
            }
            return Ok(());
        }
        let channels = self.color.samples();
        let len = dw as usize * channels;
        let mut horizontal = vec![0u64; len];
        let mut sum = vec![0u64; len];
        let mut output = vec![0u8; len];
        let area = u64::from(sw) * u64::from(sh);
        for y in 0u64.. {
            let Some(row) = self.reader.next_row()? else {
                break;
            };

            // In these integer coordinates a source pixel spans dw by dh and
            // an output pixel spans sw by sh. Weight by their overlap.
            horizontal.fill(0);
            let mut col = 0;
            for (x, pixel) in row.data().chunks_exact(channels).enumerate() {
                let mut left = x as u64 * u64::from(dw);
                let right = left + u64::from(dw);
                while left < right {
                    let boundary = (col + 1) * u64::from(sw);
                    let end = right.min(boundary);
                    let start = col as usize * channels;
                    for (dst, &v) in horizontal[start..].iter_mut().zip(pixel) {
                        *dst += (end - left) * u64::from(v);
                    }
                    left = end;
                    if end == boundary {
                        col += 1;
                    }
                }
            }

            let mut top = y * u64::from(dh);
            let bottom = top + u64::from(dh);
            while top < bottom {
                let boundary = (top / u64::from(sh) + 1) * u64::from(sh);
                let end = bottom.min(boundary);
                for (value, &sample) in sum.iter_mut().zip(&horizontal) {
                    *value += sample * (end - top);
                }
                if end == boundary {
                    for (out, &value) in output.iter_mut().zip(&sum) {
                        *out = ((value + area / 2) / area) as u8;
                    }
                    emit(&output)?;
                    sum.fill(0);
                }
                top = end;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn area_filter_weights_partial_pixels_and_palette_alpha_on_both_axes() {
        let mut bytes = Vec::new();
        let mut enc = png::Encoder::new(&mut bytes, 3, 3);
        enc.set_color(ColorType::Indexed);
        enc.set_palette([0, 10, 40, 90, 100, 130].as_slice());
        enc.set_trns([0, 180].as_slice());
        enc.write_header()
            .unwrap()
            .write_image_data(&[0, 0, 1, 0, 0, 1, 1, 1, 1])
            .unwrap();
        let rows = PngRows::open(Cursor::new(&bytes)).unwrap();
        let out = rows.pixels((2, 2), |p| p).unwrap();
        assert_eq!(
            out,
            [
                0, 10, 40, 0, 60, 70, 100, 120, 60, 70, 100, 120, 80, 90, 120, 160
            ]
        );
        assert_eq!(fit((32_768, 1), (240, 160)), (240, 1));
        assert_eq!(fit((1, u32::MAX), (240, 160)), (1, 160));
    }
}
