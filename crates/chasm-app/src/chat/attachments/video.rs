//! Video attachments: a video file is referenced where it is, and never
//! transcoded; for a chat on a server a copy goes there
//! ([`crate::remote_files`]). Attaching one reads its size and, where
//! cheap, its duration from its header and a still from its start, which
//! goes into the attachment store to show.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, Poster};
use gpui::App;

pub(in crate::chat) mod local;
#[cfg(not(target_os = "macos"))]
mod still;

/// Whether `path` names a video by its extension.
pub fn is_video_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi" | "mpg" | "mpeg" | "3gp" | "qt"
        )
    })
}

/// The videos a pasted `text` names when it is nothing but paths to them,
/// one per line: each line an absolute path, or one under `home` with a
/// leading `~`, bare, quoted or with shell escapes, to an existing plain,
/// non-executable file with a video extension. Any other text, a line
/// naming something else included, names none.
pub fn pasted_paths(text: &str, home: Option<&Path>) -> Option<Vec<PathBuf>> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    // Every line reads as a video's path before any file is looked at.
    let spelled: Vec<Vec<PathBuf>> = lines
        .iter()
        .map(|line| {
            let paths: Vec<PathBuf> = spellings(line)
                .into_iter()
                .filter_map(|s| crate::paths::expand_tilde(&s, home))
                .filter(|p| p.is_absolute() && is_video_path(p))
                .collect();
            (!paths.is_empty()).then_some(paths)
        })
        .collect::<Option<_>>()?;
    spelled
        .into_iter()
        .map(|paths| paths.into_iter().find(|p| is_plain_file(p)))
        .collect()
}

/// The paths `line` may spell: the inside of a quoted line, or else the
/// line with its shell escapes undone and the line as it is.
fn spellings(line: &str) -> Vec<String> {
    for quote in ['\'', '"'] {
        if let Some(inner) = line.strip_prefix(quote).and_then(|l| l.strip_suffix(quote)) {
            return match inner.contains(quote) {
                true => Vec::new(),
                false => vec![inner.to_owned()],
            };
        }
    }
    let mut unescaped = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) => unescaped.push(next),
                None => return vec![line.to_owned()],
            },
            c => unescaped.push(c),
        }
    }
    match unescaped == line {
        true => vec![unescaped],
        false => vec![unescaped, line.to_owned()],
    }
}

/// Whether `path` is an existing regular file, after links, that isn't
/// marked executable.
pub fn is_plain_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| crate::open_in::plain_file(path, &m))
}

/// Attaches the video at `path`, which must be an absolute path to a
/// regular file. A duration or still that can't be had is left out.
pub fn import(paths: &ChannelPaths, path: &Path) -> Result<Attachment, String> {
    let name = path.display();
    if !path.is_absolute() {
        return Err(format!("{name} is not an absolute path"));
    }
    let shown = path
        .to_str()
        .ok_or_else(|| format!("{name} is not UTF-8"))?;
    if shown.contains(['\n', '\r']) {
        return Err(format!("{name} has a line break in its path"));
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file"));
    }
    Ok(Attachment::Video {
        path: shown.to_owned(),
        bytes: meta.len(),
        duration_ms: File::open(path).ok().and_then(|mut f| duration_ms(&mut f)),
        poster: poster(paths, path),
        origin: None,
    })
}

/// Attaches the file at `path`, to be copied to a server.
pub fn import_file(path: &Path) -> Result<Attachment, String> {
    let name = path.file_name().unwrap_or(path.as_os_str()).display();
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {name}: {e}"))?;
    if meta.is_dir() {
        return Err(format!("{name} is a folder"));
    }
    if !meta.is_file() {
        return Err(format!("{name} is not a file"));
    }
    let path = path.to_str().filter(|p| !p.contains(['\n', '\r']));
    Ok(Attachment::File {
        path: path
            .ok_or_else(|| format!("{name} has a name that can't be sent"))?
            .to_owned(),
        bytes: meta.len(),
        origin: None,
    })
}

/// A still from the start of the video at `path`, stored as a PNG.
/// The longest side of a video's still, in pixels.
const POSTER_SIDE: u32 = 480;

fn poster(paths: &ChannelPaths, path: &Path) -> Option<Poster> {
    let png = still(path, POSTER_SIDE)?;
    match super::import_image::bytes(paths, png, None).ok()? {
        Attachment::Image {
            blob,
            width,
            height,
            ..
        } => Some(Poster {
            blob,
            width,
            height,
        }),
        _ => None,
    }
}

/// A PNG still of the file at `path`, at most `side` pixels on its longest
/// side: a video's start, a document's first page. Quick Look makes it,
/// which reads the file and never runs it.
#[cfg(target_os = "macos")]
pub(crate) fn still(path: &Path, side: u32) -> Option<Vec<u8>> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    /// How long making a still may take before the video goes without one.
    const POSTER_TIMEOUT: Duration = Duration::from_secs(10);
    let out = std::env::temp_dir().join(format!(
        "chasm-poster-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
    ));
    std::fs::create_dir(&out).ok()?;
    let made = (|| {
        let mut child = Command::new("/usr/bin/qlmanage")
            .args(["-t", "-s", &side.to_string(), "-o"])
            .arg(&out)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + POSTER_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        let made = std::fs::read_dir(&out).ok()?.flatten().next()?.path();
        std::fs::read(made).ok()
    })();
    let _ = std::fs::remove_dir_all(&out);
    made.filter(|png| png.starts_with(b"\x89PNG"))
}

/// A PNG still of the video at `path`, at most `side` pixels on its
/// longest side, from the thumbnail cache or `ffmpeg` where there is one.
#[cfg(not(target_os = "macos"))]
pub(crate) fn still(path: &Path, side: u32) -> Option<Vec<u8>> {
    still::still(path, side)
}

/// The duration of an MP4 or QuickTime file: its `moov/mvhd` box's, or
/// for a fragmented file whose `mvhd` leaves it at 0, its
/// `moov/mvex/mehd` box's. It reads only box headers on the way, seeking
/// past the media. A duration of 0 or all ones is unknown.
fn duration_ms(file: &mut (impl Read + Seek)) -> Option<u64> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let moov_end = find_box(file, end, b"moov")?;
    let moov = file.stream_position().ok()?;
    let mvhd = find_box(file, moov_end, b"mvhd")?;
    // Version and flags, then creation and modification times of a width
    // by version, the timescale and the duration.
    let width = match uint(file, mvhd, 4)? >> 24 {
        1 => 8,
        _ => 4,
    };
    uint(file, mvhd, width)?;
    uint(file, mvhd, width)?;
    let scale = uint(file, mvhd, 4)?;
    let mut duration = uint(file, mvhd, width)?;
    if duration == 0 {
        file.seek(SeekFrom::Start(moov)).ok()?;
        let mvex = find_box(file, moov_end, b"mvex")?;
        let mehd = find_box(file, mvex, b"mehd")?;
        let width = match uint(file, mehd, 4)? >> 24 {
            1 => 8,
            _ => 4,
        };
        duration = uint(file, mehd, width)?;
    }
    let unknown = [0, u32::MAX as u64, u64::MAX].contains(&duration);
    (scale > 0 && !unknown).then(|| (duration as u128 * 1000 / scale as u128) as u64)
}

/// Reads the big-endian number in the next `width` bytes, at most 8, of a
/// box that ends at `end`.
fn uint(file: &mut (impl Read + Seek), end: u64, width: usize) -> Option<u64> {
    if file.stream_position().ok()? + width as u64 > end {
        return None;
    }
    let mut bytes = [0u8; 8];
    file.read_exact(&mut bytes[..width]).ok()?;
    Some(bytes[..width].iter().fold(0, |n, &b| n << 8 | b as u64))
}

/// Seeks to the body of the first box of `kind` from here up to `end`,
/// giving where that box ends.
fn find_box(file: &mut (impl Read + Seek), end: u64, kind: &[u8; 4]) -> Option<u64> {
    loop {
        let start = file.stream_position().ok()?;
        if start + 8 > end {
            return None;
        }
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as u64;
        let (size, body) = match size {
            0 => (end - start, start + 8),
            1 => {
                let mut large = [0u8; 8];
                file.read_exact(&mut large).ok()?;
                (u64::from_be_bytes(large), start + 16)
            }
            n => (n, start + 8),
        };
        let box_end = start.checked_add(size)?;
        if size < body - start || box_end > end {
            return None;
        }
        if &header[4..] == kind {
            return Some(box_end);
        }
        file.seek(SeekFrom::Start(box_end)).ok()?;
    }
}

/// `ms` as a clock: "0:07", "12:30", "1:02:03", or in tenths of a
/// second under one, so a short clip never reads "0:00": "0.3s".
pub fn clock(ms: u64) -> String {
    if ms < 950 {
        return format!("0.{}s", ((ms + 50) / 100).max(1));
    }
    let s = (ms + 500) / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// What a video's chip says beside its name: its duration, or else its
/// size.
pub fn detail(duration_ms: Option<u64>, bytes: u64) -> String {
    match duration_ms {
        Some(ms) => clock(ms),
        None => crate::fmt::bytes(bytes),
    }
}

/// The still of a video, as an image attachment the image cache can draw.
pub fn poster_image(poster: &Poster) -> Attachment {
    Attachment::Image {
        blob: poster.blob.clone(),
        media_type: "image/png".to_owned(),
        width: poster.width,
        height: poster.height,
        bytes: 0,
        name: None,
        layout: None,
        callouts: None,
    }
}

/// Opens the video at `path` in the system's default app for it, or
/// reveals it if it is gone from a plain file or marked executable. It
/// never runs it.
pub fn open(path: &Path, cx: &App) {
    if !path.exists() {
        return;
    }
    match url::Url::from_file_path(path) {
        Ok(url) if is_plain_file(path) && is_video_path(path) => {
            crate::dev_control::open_url(url.as_str(), cx);
        }
        _ => crate::shell::reveal(path, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    fn mvhd(version: u8, scale: u32, duration: u64) -> Vec<u8> {
        let mut body = vec![version, 0, 0, 0];
        match version {
            1 => {
                body.extend([0; 16]);
                body.extend(scale.to_be_bytes());
                body.extend(duration.to_be_bytes());
            }
            _ => {
                body.extend([0; 8]);
                body.extend(scale.to_be_bytes());
                body.extend((duration as u32).to_be_bytes());
            }
        }
        body.extend([0; 80]);
        boxed(b"mvhd", &body)
    }

    #[test]
    fn reads_the_duration_past_the_media_in_either_order() {
        let ftyp = boxed(b"ftyp", b"isomiso2");
        let mdat = boxed(b"mdat", &[7; 5000]);
        let moov = boxed(
            b"moov",
            &[boxed(b"trak", &[0; 9]), mvhd(0, 600, 4500)].concat(),
        );
        let late = [ftyp.clone(), mdat.clone(), moov.clone()].concat();
        assert_eq!(duration_ms(&mut Cursor::new(late)), Some(7500));
        let moov1 = boxed(b"moov", &mvhd(1, 1000, 61_234));
        let early = [ftyp.clone(), moov1, mdat].concat();
        assert_eq!(duration_ms(&mut Cursor::new(early)), Some(61_234));
        // A WebM, a truncated box and an unknown duration have none.
        assert_eq!(
            duration_ms(&mut Cursor::new(b"\x1aE\xdf\xa3....".to_vec())),
            None
        );
        let cut = [ftyp.clone(), moov[..moov.len() - 40].to_vec()].concat();
        assert_eq!(duration_ms(&mut Cursor::new(cut)), None);
        let unknown = [ftyp, boxed(b"moov", &mvhd(0, 600, u32::MAX as u64))].concat();
        assert_eq!(duration_ms(&mut Cursor::new(unknown)), None);
    }

    /// A track with its header, edit list and media header, the way a
    /// screen recorder's trimmed export carries one.
    fn trak(scale: u32, duration: u32) -> Vec<u8> {
        let mut tkhd = vec![0; 24];
        tkhd[20..24].copy_from_slice(&duration.to_be_bytes());
        tkhd.extend([0; 60]);
        let mut elst = vec![0, 0, 0, 0, 0, 0, 0, 1];
        elst.extend(duration.to_be_bytes());
        elst.extend([0, 0, 0, 0x14, 0, 1, 0, 0]);
        let mut mdhd = vec![0; 12];
        mdhd.extend(scale.to_be_bytes());
        mdhd.extend(duration.to_be_bytes());
        mdhd.extend([0; 4]);
        boxed(
            b"trak",
            &[
                boxed(b"tkhd", &tkhd),
                boxed(b"edts", &boxed(b"elst", &elst)),
                boxed(b"mdia", &boxed(b"mdhd", &mdhd)),
            ]
            .concat(),
        )
    }

    #[test]
    fn reads_a_trimmed_clip_shorter_than_a_second() {
        // A quarter second at 600 a second, the movie after the media.
        let clip = [
            boxed(b"ftyp", b"mp42\0\0\0\x01isommp41mp42"),
            boxed(b"mdat", &[7; 3000]),
            boxed(b"moov", &[mvhd(0, 600, 150), trak(600, 150)].concat()),
        ]
        .concat();
        let ms = duration_ms(&mut Cursor::new(clip));
        assert_eq!(ms, Some(250));
        assert_eq!(detail(ms, 3100), "0.3s");
        // An encoded clip of the same shape, as ffprobe reads it: 0.25s.
        let real = include_bytes!("../../../fixtures/quarter-second.mp4");
        assert_eq!(duration_ms(&mut Cursor::new(real)), Some(250));
    }

    #[test]
    fn a_fragmented_file_has_its_duration_in_its_movie_extends_header() {
        let ftyp = boxed(b"ftyp", b"iso6");
        let fragments = boxed(b"moof", &[0; 40]);
        let fragmented = |mvex: &[u8]| {
            let moov = boxed(
                b"moov",
                &[mvhd(0, 1000, 0), trak(1000, 0), mvex.to_vec()].concat(),
            );
            [ftyp.clone(), moov, fragments.clone()].concat()
        };
        let mehd0 = boxed(b"mehd", &[[0; 4], 12_500u32.to_be_bytes()].concat());
        let mehd1 = boxed(
            b"mehd",
            &[[1, 0, 0, 0].as_slice(), &90_000u64.to_be_bytes()].concat(),
        );
        let trex = boxed(b"trex", &[0; 24]);
        let got = |mvex: Vec<u8>| duration_ms(&mut Cursor::new(fragmented(&boxed(b"mvex", &mvex))));
        assert_eq!(got([trex.clone(), mehd0.clone()].concat()), Some(12_500));
        assert_eq!(got(mehd1), Some(90_000));
        // No fragment duration, or one of 0, is unknown and never "0:00".
        assert_eq!(got(trex.clone()), None);
        assert_eq!(got(boxed(b"mehd", &[0; 8])), None);
        assert_eq!(got(mehd0[..mehd0.len() - 2].to_vec()), None);
        let no_mvex = [ftyp, boxed(b"moov", &mvhd(0, 1000, 0))].concat();
        assert_eq!(duration_ms(&mut Cursor::new(no_mvex)), None);
    }

    #[test]
    fn clocks() {
        assert_eq!(clock(7_400), "0:07");
        assert_eq!(clock(250), "0.3s");
        assert_eq!(clock(20), "0.1s");
        assert_eq!(clock(949), "0.9s");
        assert_eq!(clock(950), "0:01");
        assert_eq!(clock(750_000), "12:30");
        assert_eq!(clock(3_723_000), "1:02:03");
        assert_eq!(detail(None, 2048), crate::fmt::bytes(2048));
    }

    #[test]
    fn a_video_is_referenced_by_path_and_its_still_is_optional() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(
            chasm_core::channel::Channel::parse("dev-attach").unwrap(),
            home.path(),
            501,
        );
        // Not a real video: its still can't be made, so it has none.
        let path = home.path().join("screen recording.mp4");
        let bytes = [
            boxed(b"ftyp", b"isom"),
            boxed(b"moov", &mvhd(0, 1000, 2500)),
        ]
        .concat();
        std::fs::write(&path, &bytes).unwrap();
        let a = import(&paths, &path).unwrap();
        assert_eq!(
            a,
            Attachment::Video {
                path: path.to_str().unwrap().to_owned(),
                bytes: bytes.len() as u64,
                duration_ms: Some(2500),
                poster: None,
                origin: None,
            }
        );
        assert_eq!(a.label(), "screen recording.mp4");
        assert!(import(&paths, &home.path().join("gone.mp4")).is_err());
        assert!(import(&paths, Path::new("relative.mp4")).is_err());
        assert!(import(&paths, home.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_paste_of_only_video_paths_names_the_videos() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("Movies/Back to Bug");
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Back to Bug 2026-12-14 09.40.17 edited.mp4");
        let other = home.path().join("b.MOV");
        let image = home.path().join("shot.png");
        let script = home.path().join("run.mp4");
        for f in [&clip, &other, &image, &script] {
            std::fs::write(f, b"x").unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home_path = Some(home.path());
        let got = |text: &str| pasted_paths(text, home_path);
        let shown = clip.to_str().unwrap();
        let escaped = shown.replace(' ', "\\ ");

        // Bare with spaces, quoted, escaped, under ~ and with whitespace.
        assert_eq!(got(shown), Some(vec![clip.clone()]));
        assert_eq!(got(&format!("'{shown}'")), Some(vec![clip.clone()]));
        assert_eq!(got(&format!("\"{shown}\"")), Some(vec![clip.clone()]));
        assert_eq!(got(&escaped), Some(vec![clip.clone()]));
        assert_eq!(
            got("~/Movies/Back\\ to\\ Bug/Back\\ to\\ Bug\\ 2026-12-14\\ 09.40.17\\ edited.mp4"),
            Some(vec![clip.clone()])
        );
        assert_eq!(got(&format!("  {shown}\n")), Some(vec![clip.clone()]));
        assert_eq!(pasted_paths("~/b.MOV", None), None);

        // One per line, every line a video.
        assert_eq!(
            got(&format!("{escaped}\r\n\n~/b.MOV\n")),
            Some(vec![clip.clone(), other.clone()])
        );
        let image_line = image.to_str().unwrap();
        assert_eq!(got(&format!("{shown}\n{image_line}")), None);

        // Anything else stays text.
        assert_eq!(got(&format!("look at {shown}")), None);
        assert_eq!(got(&format!("{shown} is broken")), None);
        assert_eq!(got(&format!("'{shown}' '{shown}'")), None);
        assert_eq!(got(&format!("'{shown}")), None);
        assert_eq!(got(home.path().join("gone.mp4").to_str().unwrap()), None);
        assert_eq!(got(image_line), None);
        assert_eq!(got(script.to_str().unwrap()), None);
        assert_eq!(got(home.path().to_str().unwrap()), None);
        assert_eq!(got("Movies/b.mp4"), None);
        assert_eq!(got("  \n"), None);
    }
}
