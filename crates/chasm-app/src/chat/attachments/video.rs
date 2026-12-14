//! Video attachments: a video file is referenced where it is, never
//! copied, uploaded or transcoded. Attaching one reads its size and, where
//! cheap, its duration from its header and a still from its start, which
//! goes into the attachment store to show.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, Poster};
use gpui::App;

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
fn is_plain_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 == 0)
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
    })
}

/// A still from the start of the video at `path`, stored as a PNG.
fn poster(paths: &ChannelPaths, path: &Path) -> Option<Poster> {
    let png = still(path)?;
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

/// A PNG still of the video at `path`, made by Quick Look, which reads
/// the file and never runs it.
#[cfg(target_os = "macos")]
fn still(path: &Path) -> Option<Vec<u8>> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    /// The longest side of a video's still, in pixels.
    const POSTER_SIDE: u32 = 480;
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
            .args(["-t", "-s", &POSTER_SIDE.to_string(), "-o"])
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

/// Elsewhere there is no tool sure to be there to make a still, so the
/// video shows its icon.
#[cfg(not(target_os = "macos"))]
fn still(_: &Path) -> Option<Vec<u8>> {
    None
}

/// The duration in an MP4 or QuickTime file's `moov/mvhd` box. It reads
/// only box headers on the way, seeking past the media.
fn duration_ms(file: &mut (impl Read + Seek)) -> Option<u64> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let moov = find_box(file, end, b"moov")?;
    let mvhd_end = find_box(file, moov, b"mvhd")?;
    let mut head = [0u8; 4];
    file.read_exact(&mut head).ok()?;
    let mut rest = [0u8; 28];
    let take = if head[0] == 1 { 28 } else { 16 };
    if file.stream_position().ok()? + take as u64 > mvhd_end {
        return None;
    }
    file.read_exact(&mut rest[..take]).ok()?;
    let (scale, duration) = match head[0] {
        1 => (
            u32::from_be_bytes(rest[16..20].try_into().ok()?),
            u64::from_be_bytes(rest[20..28].try_into().ok()?),
        ),
        _ => (
            u32::from_be_bytes(rest[8..12].try_into().ok()?),
            u32::from_be_bytes(rest[12..16].try_into().ok()?) as u64,
        ),
    };
    (scale > 0 && duration != u64::MAX && duration != u32::MAX as u64)
        .then(|| (duration as u128 * 1000 / scale as u128) as u64)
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

/// `ms` as a clock: "0:07", "12:30", "1:02:03".
pub fn clock(ms: u64) -> String {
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
    }
}

/// Opens the video at `path` in the system's default app for it, or
/// reveals it if it is gone from a plain file or marked executable. It
/// never runs it.
pub fn open(path: &str, cx: &App) {
    let path = Path::new(path);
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

    #[test]
    fn clocks() {
        assert_eq!(clock(7_400), "0:07");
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
            }
        );
        assert_eq!(a.label(), "screen recording.mp4");
        assert!(import(&paths, &home.path().join("gone.mp4")).is_err());
        assert!(import(&paths, Path::new("relative.mp4")).is_err());
        assert!(import(&paths, home.path()).is_err());
    }

    #[test]
    fn a_paste_of_only_video_paths_names_the_videos() {
        use std::os::unix::fs::PermissionsExt;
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
