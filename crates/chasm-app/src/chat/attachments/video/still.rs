//! Stills away from macOS, where no tool is sure to be there to make one.
//! On Linux a thumbnail another app already made into the freedesktop
//! thumbnail cache is taken when it is of the file as it is now. Otherwise
//! `ffmpeg`, when it is on the `PATH`, decodes a frame. Failing both, the
//! file goes without a still.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long making a still may take before the file goes without one.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How far into a video its still is taken, past a fade from black.
const INTO: &str = "1";

pub(super) fn still(path: &Path, side: u32) -> Option<Vec<u8>> {
    #[cfg(target_os = "linux")]
    let cached = cache::Cached::find(path);
    #[cfg(target_os = "linux")]
    if let Some(png) = cached.as_ref().and_then(|c| c.at_least(side)) {
        return fit(png, side);
    }
    if let Some(png) = ffmpeg_still(OsStr::new("ffmpeg"), path, side) {
        return Some(png);
    }
    #[cfg(target_os = "linux")]
    if let Some(png) = cached.and_then(|c| c.largest()) {
        return fit(png, side);
    }
    None
}

/// `png` scaled down to at most `side` pixels on its longest side.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn fit(png: Vec<u8>, side: u32) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png).ok()?;
    if image.width().max(image.height()) <= side {
        return Some(png);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .thumbnail(side, side)
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// A PNG of a frame a second into the video at `path`, or of its first
/// frame when it is shorter, at most `side` pixels on its longest side,
/// made by running `program` as `ffmpeg`. It reads nothing from stdin and
/// is stopped after [`TIMEOUT`].
fn ffmpeg_still(program: &OsStr, path: &Path, side: u32) -> Option<Vec<u8>> {
    let deadline = Instant::now() + TIMEOUT;
    [INTO, "0"]
        .into_iter()
        .find_map(|at| ffmpeg_frame(program, path, side, at, deadline))
}

fn ffmpeg_frame(
    program: &OsStr,
    path: &Path,
    side: u32,
    at: &str,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let scale =
        format!("scale=w='min(iw,{side})':h='min(ih,{side})':force_original_aspect_ratio=decrease");
    let mut command = Command::new(program);
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            at,
            "-i",
        ])
        .arg(path)
        .args(["-an", "-sn", "-dn", "-frames:v", "1", "-vf", &scale])
        .args(["-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = chasm_core::spawn::spawn(&mut command).ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut png = Vec::new();
        stdout.read_to_end(&mut png).ok().map(|_| png)
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let png = reader.join().ok().flatten();
    status
        .filter(|s| s.success())
        .and(png)
        .filter(|png| png.starts_with(b"\x89PNG"))
}

/// The freedesktop thumbnail cache, where file managers and image viewers
/// keep thumbnails of the files they've shown.
#[cfg(target_os = "linux")]
mod cache {
    use std::path::{Path, PathBuf};
    use std::time::UNIX_EPOCH;

    use md5::{Digest, Md5};

    /// The cache's sizes, smallest first: each directory's name and the
    /// longest side of the thumbnails in it.
    const SIZES: [(&str, u32); 4] = [
        ("normal", 128),
        ("large", 256),
        ("x-large", 512),
        ("xx-large", 1024),
    ];

    /// The cached thumbnails of a file as it is now, smallest first.
    pub(super) struct Cached(Vec<(u32, Vec<u8>)>);

    impl Cached {
        pub(super) fn find(path: &Path) -> Option<Self> {
            let root = root()?;
            let uri = uri(path)?;
            let mtime = std::fs::metadata(path)
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs();
            let name = file_name(&uri);
            let found: Vec<_> = SIZES
                .iter()
                .filter_map(|&(dir, size)| {
                    let png = std::fs::read(root.join(dir).join(&name)).ok()?;
                    current(&png, &uri, mtime).then_some((size, png))
                })
                .collect();
            (!found.is_empty()).then_some(Self(found))
        }

        /// The smallest thumbnail at least `side` pixels across.
        pub(super) fn at_least(&self, side: u32) -> Option<Vec<u8>> {
            let (_, png) = self.0.iter().find(|(size, _)| *size >= side)?;
            Some(png.clone())
        }

        pub(super) fn largest(self) -> Option<Vec<u8>> {
            self.0.into_iter().last().map(|(_, png)| png)
        }
    }

    /// `$XDG_CACHE_HOME/thumbnails`, or `~/.cache/thumbnails`.
    fn root() -> Option<PathBuf> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(chasm_core::os::home_dir()?.join(".cache")))?;
        Some(cache.join("thumbnails"))
    }

    /// The `file://` URI of the absolute `path`, escaped as GLib escapes
    /// it, which is the spelling the cache is keyed by.
    pub(super) fn uri(path: &Path) -> Option<String> {
        use std::os::unix::ffi::OsStrExt;
        if !path.is_absolute() {
            return None;
        }
        let mut uri = String::from("file://");
        for &b in path.as_os_str().as_bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => uri.push(b as char),
                b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b'-' | b'.'
                | b'/' | b':' | b'=' | b'@' | b'_' | b'~' => uri.push(b as char),
                _ => uri.push_str(&format!("%{b:02X}")),
            }
        }
        Some(uri)
    }

    /// The cache's file name for the file at `uri`.
    pub(super) fn file_name(uri: &str) -> String {
        let digest = Md5::digest(uri.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!("{hex}.png")
    }

    /// Whether the thumbnail `png` is of the file at `uri` as it was last
    /// changed at `mtime`, by its `Thumb::URI` and `Thumb::MTime` text.
    pub(super) fn current(png: &[u8], uri: &str, mtime: u64) -> bool {
        let text = text(png);
        let get = |key: &str| text.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        get("Thumb::URI").is_none_or(|u| u == uri)
            && get("Thumb::MTime").and_then(|m| m.trim().parse::<u64>().ok()) == Some(mtime)
    }

    /// The `tEXt` key-value pairs of `png`.
    fn text(png: &[u8]) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        let Some(mut rest) = png.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
            return pairs;
        };
        while rest.len() >= 12 {
            let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            let kind = &rest[4..8];
            let Some(data) = rest.get(8..8 + len) else {
                break;
            };
            match kind {
                b"tEXt" => {
                    if let Some(nul) = data.iter().position(|&b| b == 0) {
                        let latin1 = |b: &[u8]| b.iter().map(|&c| c as char).collect::<String>();
                        pairs.push((latin1(&data[..nul]), latin1(&data[nul + 1..])));
                    }
                }
                b"IDAT" | b"IEND" => break,
                _ => {}
            }
            rest = rest.get(12 + len..).unwrap_or_default();
        }
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, height)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_missing_ffmpeg_makes_no_still() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"not a video").unwrap();
        let program = dir.path().join("no-such-ffmpeg");
        assert_eq!(ffmpeg_still(program.as_os_str(), &video, 480), None);
    }

    #[test]
    fn a_large_still_is_fitted_to_its_side() {
        let fitted = fit(png(1000, 500), 480).unwrap();
        let image = image::load_from_memory(&fitted).unwrap();
        assert_eq!((image.width(), image.height()), (480, 240));
        let small = png(100, 50);
        assert_eq!(fit(small.clone(), 480), Some(small));
    }

    #[cfg(target_os = "linux")]
    mod cache {
        use super::super::cache::*;
        use super::png;

        /// `png` with a `tEXt` chunk of each pair before its image data.
        fn with_text(png: &[u8], pairs: &[(&str, &str)]) -> Vec<u8> {
            let (head, tail) = png.split_at(33);
            let mut out = head.to_vec();
            for (k, v) in pairs {
                let data = [k.as_bytes(), b"\0", v.as_bytes()].concat();
                out.extend((data.len() as u32).to_be_bytes());
                let body = [b"tEXt".as_slice(), &data].concat();
                out.extend(&body);
                out.extend(crc32(&body).to_be_bytes());
            }
            out.extend(tail);
            out
        }

        fn crc32(bytes: &[u8]) -> u32 {
            !bytes.iter().fold(!0u32, |crc, &b| {
                (0..8).fold(crc ^ b as u32, |c, _| match c & 1 {
                    1 => 0xEDB8_8320 ^ (c >> 1),
                    _ => c >> 1,
                })
            })
        }

        #[test]
        fn names_a_thumbnail_by_the_md5_of_its_uri() {
            // The example in the freedesktop thumbnail specification.
            assert_eq!(
                file_name("file:///home/jens/photos/me.png"),
                "c6ee772d9e49320e97ec29a7eb5b1697.png"
            );
        }

        #[test]
        fn spells_a_uri_as_glib_does() {
            assert_eq!(
                uri("/home/me/Movies/a clip [1] #2 ä,(x)~.mp4".as_ref()).unwrap(),
                "file:///home/me/Movies/a%20clip%20%5B1%5D%20%232%20%C3%A4,(x)~.mp4"
            );
            assert_eq!(uri("relative.mp4".as_ref()), None);
        }

        #[test]
        fn takes_only_a_thumbnail_of_the_file_as_it_is() {
            let uri = "file:///v.mp4";
            let thumb = with_text(&png(4, 4), &[("Thumb::URI", uri), ("Thumb::MTime", "1700")]);
            image::load_from_memory(&thumb).unwrap();
            assert!(current(&thumb, uri, 1700));
            assert!(!current(&thumb, uri, 1701));
            assert!(!current(&thumb, "file:///w.mp4", 1700));
            assert!(!current(&png(4, 4), uri, 1700));
        }
    }
}
