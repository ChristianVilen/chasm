//! The images a tool call showed the agent.
//!
//! Harnesses differ in what they report. Claude Code, Pi and OpenCode send
//! the image itself in the call's result, as MCP tools do everywhere, so
//! its bytes are in the run's evidence. Codex and agy name only the file
//! that a read opened; chasmd copies it before it changes.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::{ItemId, SessionId};
use crate::item::{ToolKind, ToolOutcome};
use crate::spool::SpoolPos;

/// The most images kept of one call's result.
pub const MAX_TOOL_IMAGES: usize = 20;
/// The longest side, and the most pixels, of an image a preview is offered
/// of: what the app decodes at most.
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 24 * 1024 * 1024;
/// Base64 characters decoded to look for an image's size. Headers fit it
/// but for unusually long metadata.
const HEAD: usize = 64 * 1024;

/// One image a tool call showed the agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolImage {
    pub from: ImageFrom,
    /// Its size in pixels as shown. `None` for a [file](ImageFrom::File)
    /// until chasmd publishes it; a published image always has one, and an
    /// image that can't be shown isn't published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    /// The item it was first in, when this one is a fork's or handover's
    /// copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<ImageOwner>,
}

/// The session and item that hold an image a copied item shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageOwner {
    pub session: SessionId,
    pub item: ItemId,
}

/// Where the bytes of a [`ToolImage`] are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFrom {
    /// Image `index` of those in the call's result, in the evidence line
    /// at `at`.
    Output { at: SpoolPos, index: u32 },
    /// The file the agent read, by its absolute path. It is the only image
    /// of its call.
    File { path: String },
    /// Kept by chasmd when it made the item.
    Kept {
        /// Its bytes, only until chasmd has written them to a file.
        #[serde(skip)]
        bytes: Vec<u8>,
    },
}

/// An image in a tool's result, as the harness sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encoded<'a> {
    /// Its bytes in base64.
    pub data: &'a str,
}

impl Encoded<'_> {
    /// Its size in pixels, if it is an image that can be shown.
    pub fn size(&self) -> Option<(u32, u32)> {
        let head = &self.data.as_bytes()[..self.data.len().min(HEAD)];
        let head = &head[..head.len() / 4 * 4];
        (STANDARD.decode(head).ok())
            .and_then(|bytes| image_size(&bytes))
            .or_else(|| image_size(&self.bytes()?))
    }

    pub fn bytes(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.data).ok()
    }
}

/// The images among the content blocks `content`, as MCP
/// (`data`), Claude's API (`source.data`) and Codex's tools (a data URL)
/// write them.
pub fn encoded_images(content: &Value) -> Vec<Encoded<'_>> {
    (content.as_array().into_iter().flatten())
        .filter_map(|block| {
            // ACP wraps each block.
            let block = match block["type"].as_str() {
                Some("content") => &block["content"],
                _ => block,
            };
            let data = match block["type"].as_str()? {
                "image" => (block["data"].as_str()).or_else(|| block["source"]["data"].as_str())?,
                "inputImage" => {
                    let url = block["imageUrl"].as_str()?.strip_prefix("data:image/")?;
                    url.split_once(";base64,")?.1
                }
                _ => return None,
            };
            Some(Encoded { data })
        })
        .collect()
}

/// `images`, found in the evidence line at `at`, as an item names them.
pub fn output_images(images: &[Encoded<'_>], at: &SpoolPos) -> Vec<ToolImage> {
    (images.iter().zip(0..))
        .filter_map(|(image, index)| {
            Some(ToolImage {
                size: Some(image.size()?),
                from: ImageFrom::Output {
                    at: at.clone(),
                    index,
                },
                of: None,
            })
        })
        .take(MAX_TOOL_IMAGES)
        .collect()
}

/// The image file a finished call of `tool` with `input` read, for a
/// harness whose result doesn't hold the image.
pub fn read_image(tool: ToolKind, input: &Value, outcome: ToolOutcome) -> Vec<ToolImage> {
    let path = (tool == ToolKind::Read && outcome == ToolOutcome::Success)
        .then(|| input["file_path"].as_str())
        .flatten()
        .filter(|path| Path::new(path).is_absolute() && names_image(path));
    path.map(|path| ToolImage {
        from: ImageFrom::File {
            path: path.to_owned(),
        },
        size: None,
        of: None,
    })
    .into_iter()
    .collect()
}

/// Whether `path` ends as a file of an image agents can look at does.
fn names_image(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| {
        ["png", "jpg", "jpeg", "gif", "webp"]
            .iter()
            .any(|known| e.eq_ignore_ascii_case(known))
    })
}

/// The size in pixels of the PNG, JPEG, GIF or WebP image that `bytes`
/// start, as it shows: a photo's sides are swapped where its EXIF
/// orientation turns it. `None` for anything else, and for one too large
/// to show.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = png(bytes)
        .or_else(|| gif(bytes))
        .or_else(|| webp(bytes))
        .or_else(|| jpeg(bytes))?;
    let shown = w > 0 && h > 0 && w.max(h) <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_PIXELS;
    shown.then_some((w, h))
}

/// The usual file extension of the image `bytes` start.
pub fn image_extension(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'G', b'I', b'F', ..] => "gif",
        [b'R', b'I', b'F', b'F', ..] => "webp",
        _ => "jpg",
    }
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 2)?;
    Some(u32::from(u16::from_be_bytes([b[0], b[1]])))
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 2)?;
    Some(u32::from(u16::from_le_bytes([b[0], b[1]])))
}

fn png(bytes: &[u8]) -> Option<(u32, u32)> {
    let ihdr = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?.get(4..16)?;
    let side = |at: usize| u32::from_be_bytes(ihdr[at..at + 4].try_into().expect("four bytes"));
    (&ihdr[..4] == b"IHDR").then(|| (side(4), side(8)))
}

fn gif(bytes: &[u8]) -> Option<(u32, u32)> {
    (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        .then(|| Some((le16(bytes, 6)?, le16(bytes, 8)?)))?
}

fn webp(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let le24 = |at: usize| Some(le16(bytes, at)? | u32::from(*bytes.get(at + 2)?) << 16);
    match bytes.get(12..16)? {
        b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
        b"VP8L" => {
            let bits = le16(bytes, 21)? | le16(bytes, 23)? << 16;
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8 " => Some((le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff)),
        _ => None,
    }
}

fn jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let (mut at, mut turned) = (2, false);
    loop {
        // Fill bytes may come before a marker.
        while bytes.get(at..at + 2)? == [0xff, 0xff] {
            at += 1;
        }
        let [0xff, marker] = *bytes.get(at..at + 2)? else {
            return None;
        };
        let len = be16(bytes, at + 2)? as usize;
        match marker {
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                let (h, w) = (be16(bytes, at + 5)?, be16(bytes, at + 7)?);
                return Some(if turned { (h, w) } else { (w, h) });
            }
            0xe1 => turned |= bytes.get(at + 4..at + 2 + len).is_some_and(exif_turns),
            0xd9 | 0xda => return None,
            _ => {}
        }
        at += 2 + len;
    }
}

/// Whether EXIF segment `app1` says the image is shown on its side.
fn exif_turns(app1: &[u8]) -> bool {
    let turns = || {
        let tiff = app1.strip_prefix(b"Exif\0\0")?;
        let little = tiff.starts_with(b"II");
        let short = |at| {
            if little {
                le16(tiff, at)
            } else {
                be16(tiff, at)
            }
        };
        let long = |at| {
            let (a, b) = (short(at)?, short(at + 2)?);
            Some(if little { a | b << 16 } else { a << 16 | b } as usize)
        };
        let ifd = long(4)?;
        (0..short(ifd)? as usize)
            .map(|n| ifd + 2 + n * 12)
            .find(|&entry| short(entry) == Some(0x112))
            .and_then(|entry| short(entry + 8))
    };
    turns().is_some_and(|orientation| (5..=8).contains(&orientation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::RunSeq;
    use crate::spool::SpoolFile;
    use serde_json::json;

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(w.to_be_bytes());
        bytes.extend(h.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        bytes
    }

    /// A JPEG's start, 300×200 as stored, with EXIF `orientation`.
    fn jpeg_of(orientation: u8) -> Vec<u8> {
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0]);
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1, 0, exif.len() as u8 + 2];
        bytes.extend(exif);
        bytes.extend([0xff, 0xff, 0xc4, 0, 4, 1, 2]);
        bytes.extend([0xff, 0xc2, 0, 17, 8, 0, 200, 1, 44, 3]);
        bytes
    }

    #[test]
    fn sizes_are_read_from_each_format_s_header() {
        assert_eq!(image_size(&png_of(2200, 1440)), Some((2200, 1440)));
        assert_eq!(image_size(b"GIF89a\x0d\0\x09\0"), Some((13, 9)));
        assert_eq!(image_size(&jpeg_of(1)), Some((300, 200)));
        assert_eq!(image_size(&jpeg_of(6)), Some((200, 300)));
        let webp = |rest: &[u8]| [b"RIFF\0\0\0\0WEBP".as_slice(), rest].concat();
        let extended = webp(b"VP8X\x0a\0\0\0\0\0\0\0\x0c\0\0\x08\0\0");
        assert_eq!(image_size(&extended), Some((13, 9)));
        let lossless = webp(b"VP8L\0\0\0\0\x2f\x0c\0\x02\0");
        assert_eq!(image_size(&lossless), Some((13, 9)));
        let lossy = webp(b"VP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x0d\0\x09\0");
        assert_eq!(image_size(&lossy), Some((13, 9)));
    }

    #[test]
    fn what_cannot_be_shown_has_no_size() {
        for bytes in [
            png_of(0, 4),
            png_of(20_000, 10),
            png_of(8000, 8000),
            b"<svg/>".to_vec(),
            jpeg_of(1)[..20].to_vec(),
            Vec::new(),
        ] {
            assert_eq!(image_size(&bytes), None);
        }
    }

    #[test]
    fn images_are_found_in_each_shape_of_result() {
        let data = STANDARD.encode(png_of(3, 2));
        let content = json!([
            {"type": "text", "text": "a"},
            {"type": "image", "data": data, "mimeType": "image/png"},
            {"type": "image", "source": {"type": "base64", "data": data}},
            {"type": "image", "source": {"type": "url", "url": "https://x"}},
            {"type": "content", "content": {"type": "image", "data": data}},
            {"type": "inputImage", "imageUrl": format!("data:image/png;base64,{data}")},
            {"type": "image", "data": "bm90IG9uZQ=="},
        ]);
        let at = SpoolPos {
            run: RunSeq(1),
            file: SpoolFile::Out,
            offset: 0,
            len: 9,
        };
        let images = output_images(&encoded_images(&content), &at);
        let indexes: Vec<u32> = (images.iter())
            .map(|image| {
                assert_eq!(image.size, Some((3, 2)));
                match &image.from {
                    ImageFrom::Output { index, .. } => *index,
                    other => panic!("{other:?}"),
                }
            })
            .collect();
        assert_eq!(indexes, [0, 1, 2, 3]);
    }

    #[test]
    fn only_a_finished_read_of_an_image_file_names_one() {
        let read = |tool, path: &str, outcome| {
            !read_image(tool, &json!({ "file_path": path }), outcome).is_empty()
        };
        assert!(read(ToolKind::Read, "/w/Shot.PNG", ToolOutcome::Success));
        assert!(!read(ToolKind::Read, "/w/a.rs", ToolOutcome::Success));
        assert!(!read(ToolKind::Read, "shot.png", ToolOutcome::Success));
        assert!(!read(ToolKind::Read, "/w/shot.png", ToolOutcome::Error));
        assert!(!read(ToolKind::Write, "/w/shot.png", ToolOutcome::Success));
    }
}
