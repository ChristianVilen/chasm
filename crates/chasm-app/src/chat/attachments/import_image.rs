//! Normalize an image for a prompt. Keep sendable files byte-for-byte, including
//! animation and metadata. Resize large static PNGs without a full-size bitmap.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Seek, Write};
use std::path::Path;

use chasm_core::{attachments, channel::ChannelPaths};
use chasm_model::Attachment;
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageFormat as Format, ImageReader,
    metadata::Orientation,
};

use super::png_rows::{PngRows, Size, fit};

/// Base64 of the attachment must fit Claude's 5 MB limit.
const MAX_BYTES: usize = 3_750_000;
const MAX_EDGE: u32 = 1568;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn file(paths: &ChannelPaths, path: &Path) -> Result<Attachment, String> {
    let path_error = |e| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(path_error)?;
    let len = file.metadata().map_err(path_error)?.len();
    if len > MAX_FILE_BYTES {
        return Err(format!("{} is too large", path.display()));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    import(paths, BufReader::new(file), len, name)
}

pub(super) fn bytes(
    paths: &ChannelPaths,
    bytes: Vec<u8>,
    name: Option<String>,
) -> Result<Attachment, String> {
    let len = bytes.len() as u64;
    import(paths, Cursor::new(bytes), len, name)
}

fn unreadable(error: impl std::fmt::Display) -> String {
    format!("cannot read the image: {error}")
}

fn import<R: BufRead + Seek>(
    paths: &ChannelPaths,
    mut input: R,
    len: u64,
    name: Option<String>,
) -> Result<Attachment, String> {
    let format = ImageReader::new(&mut input)
        .with_guessed_format()
        .map_err(unreadable)?
        .format()
        .ok_or("not an image Chasm can read")?;
    let fits = |(w, h): Size| w.max(h) <= MAX_EDGE && len <= MAX_BYTES as u64;
    if format == Format::Png {
        if let Some(rows) = PngRows::open(&mut input) {
            let size = rows.size();
            if fits(size) {
                drop(rows);
                return store_original(paths, input, len, format, size, name);
            }
            let size = fit(size, (MAX_EDGE, MAX_EDGE));
            let mut out = Encoded::default();
            let result = rows.encode(size, &mut out);
            if !out.full {
                result.map_err(|e| format!("cannot encode the image: {e}"))?;
                return stored(paths, &out.chunks, Format::Png, size, name);
            }
            drop(out);
            // Retry from the same source with only the resized RGB pixels.
            input.rewind().map_err(unreadable)?;
            let rows = PngRows::open(input).ok_or("cannot reread the PNG")?;
            let pixels = rows
                .pixels(size, |[r, g, b, _]| [r, g, b])
                .map_err(unreadable)?;
            let rgb = image::RgbImage::from_raw(size.0, size.1, pixels).ok_or("incomplete PNG")?;
            return stored(paths, &jpeg(&rgb)?.chunks, Format::Jpeg, size, name);
        }
        input.rewind().map_err(unreadable)?;
    }
    let mut decoder = ImageReader::with_format(&mut input, format)
        .into_decoder()
        .map_err(unreadable)?;
    let size = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let sendable = matches!(
        format,
        Format::Png | Format::Jpeg | Format::Gif | Format::WebP
    );
    if sendable && fits(size) && orientation == Orientation::NoTransforms {
        drop(decoder);
        return store_original(paths, input, len, format, size, name);
    }
    // Reserve the full bitmap as ImageReader::decode does before it allocates.
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes()).map_err(unreadable)?;
    decoder.set_limits(limits).map_err(unreadable)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    image.apply_orientation(orientation);
    let (data, format, size) = reencode(image)?;
    stored(paths, &data.chunks, format, size, name)
}

fn store_original(
    paths: &ChannelPaths,
    mut input: impl BufRead + Seek,
    len: u64,
    format: Format,
    size: Size,
    name: Option<String>,
) -> Result<Attachment, String> {
    input.rewind().map_err(unreadable)?;
    // A clipboard image already owns all of its encoded bytes.
    let buf = input.fill_buf().map_err(unreadable)?;
    if buf.len() as u64 == len {
        return stored(paths, &[buf], format, size, name);
    }
    let mut out = Encoded::default();
    io::copy(&mut input, &mut out).map_err(unreadable)?;
    stored(paths, &out.chunks, format, size, name)
}

fn stored(
    paths: &ChannelPaths,
    chunks: &[impl AsRef<[u8]>],
    format: Format,
    (width, height): Size,
    name: Option<String>,
) -> Result<Attachment, String> {
    let id = attachments::store_chunks(paths, chunks)
        .map_err(|e| format!("cannot store the image: {e}"))?;
    Ok(Attachment::Image {
        blob: id.parse()?,
        media_type: format.to_mime_type().to_owned(),
        width,
        height,
        bytes: chunks.iter().map(|c| c.as_ref().len() as u64).sum(),
        name,
        layout: None,
        callouts: None,
    })
}

fn reencode(mut image: DynamicImage) -> Result<(Encoded, Format, Size), String> {
    if image.width().max(image.height()) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle);
    }
    let size = image.dimensions();
    let mut out = Encoded::default();
    let result = image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out));
    if out.full {
        drop(out);
        Ok((jpeg(&image.into_rgb8())?, Format::Jpeg, size))
    } else {
        result.map_err(|e| format!("cannot encode the image: {e}"))?;
        Ok((out, Format::Png, size))
    }
}

fn jpeg(rgb: &image::RgbImage) -> Result<Encoded, String> {
    for quality in [85, 70, 55] {
        let mut out = Encoded::default();
        let result =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(rgb);
        if !out.full {
            result.map_err(|e| format!("cannot encode the image: {e}"))?;
            return Ok(out);
        }
    }
    Err("the image is too detailed to send".into())
}

/// Feed the attachment store fixed-size chunks and stop the encoder at the
/// send limit. Growing a single Vec copies the whole encoded file on resize.
#[derive(Default)]
struct Encoded {
    chunks: Vec<Vec<u8>>,
    len: usize,
    full: bool,
}

impl Write for Encoded {
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
        const CHUNK: usize = 64 * 1024;
        let len = bytes.len();
        if len > MAX_BYTES - self.len {
            self.full = true;
            return Err(io::Error::other("image exceeds the send limit"));
        }
        while !bytes.is_empty() {
            if self.chunks.last().is_none_or(|c| c.len() == CHUNK) {
                self.chunks.push(Vec::with_capacity(CHUNK));
            }
            let chunk = self.chunks.last_mut().expect("chunk available");
            let (part, rest) = bytes.split_at(bytes.len().min(CHUNK - chunk.len()));
            chunk.extend_from_slice(part);
            bytes = rest;
        }
        self.len += len;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;

    fn store(home: &Path) -> ChannelPaths {
        ChannelPaths::new(Channel::parse("dev-import").unwrap(), home, 501)
    }

    #[test]
    fn file_limit_and_invalid_paste_report_errors_without_storing() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let path = home.path().join("huge.png");
        File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(file(&store, &path).unwrap_err().contains("too large"));
        assert!(
            bytes(&store, vec![0; 128], None)
                .unwrap_err()
                .contains("not an image")
        );
        assert!(!attachments::dir(&store).exists());
    }

    #[test]
    fn noise_that_exceeds_the_send_limit_retries_as_jpeg() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let mut state = 17u32;
        let mut raw = vec![0; 1200 * 1200 * 3];
        for byte in &mut raw {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (state >> 24) as u8;
        }
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1200, 1200);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&raw)
            .unwrap();
        assert!(png.len() > MAX_BYTES);
        let Attachment::Image {
            blob,
            media_type,
            bytes: len,
            ..
        } = bytes(&store, png, None).unwrap()
        else {
            panic!()
        };
        assert_eq!(media_type, "image/jpeg");
        assert!(len <= MAX_BYTES as u64);
        let encoded = std::fs::read(attachments::path(&store, blob.as_str())).unwrap();
        assert_eq!(
            image::load_from_memory(&encoded).unwrap().dimensions(),
            (1200, 1200)
        );
    }

    #[test]
    fn exif_rotation_preserves_sixteen_bit_png_samples() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let mut info = png::Info::with_size(2, 1);
        info.color_type = png::ColorType::Grayscale;
        info.bit_depth = png::BitDepth::Sixteen;
        // Little-endian TIFF, IFD0 with one SHORT Orientation=6 (90° clockwise).
        info.exif_metadata = Some(
            vec![
                73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
            ]
            .into(),
        );
        let mut png = Vec::new();
        png::Encoder::with_info(&mut png, info)
            .unwrap()
            .write_header()
            .unwrap()
            .write_image_data(&[0x12, 0x34, 0xab, 0xcd])
            .unwrap();
        let image = bytes(&store, png, None).unwrap();
        let stored =
            std::fs::read(attachments::path(&store, image.blob().unwrap().as_str())).unwrap();
        let decoded = image::load_from_memory(&stored).unwrap();
        assert_eq!(decoded.dimensions(), (1, 2));
        assert_eq!(decoded.as_luma16().unwrap().as_raw(), &[0x1234, 0xabcd]);
    }
}
