//! A prompt's attachments on their way in: pasted and dropped images and
//! large pastes taken into the channel's attachment store, and videos by
//! path. `chat::attachments` draws them.

use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, BlobId, TerminalSource};
use gpui::{App, Global, Task};

mod import_image;
pub mod importing;
pub mod png_rows;
pub mod video;

/// A paste longer than this many characters becomes a chip rather than
/// text in the composer: a log or a file's worth, about 75 lines. A
/// prompt written elsewhere stays text to edit, and ⇧⌘V pastes a longer
/// one as text too.
pub const LARGE_PASTE: usize = 5_000;
/// Starts reading what an attachment's tile shows of it, if that isn't
/// there yet.
pub type PreparePreview = fn(&Attachment, &mut App) -> Option<Task<()>>;

/// The channel's paths, for the attachment store, and what draws the
/// attachments in it.
struct Store {
    paths: ChannelPaths,
    preview: PreparePreview,
}

impl Global for Store {}

/// Attachments go to the store at `paths`, and one being added is held back
/// for its `preview`.
pub fn init(paths: ChannelPaths, preview: PreparePreview, cx: &mut App) {
    cx.set_global(Store { paths, preview });
}

/// The channel's paths, once [`init`] gave them.
pub fn paths(cx: &App) -> Option<ChannelPaths> {
    cx.try_global::<Store>().map(|s| s.paths.clone())
}

fn prepare_preview(made: &Attachment, cx: &mut App) -> Option<Task<()>> {
    let preview = cx.try_global::<Store>()?.preview;
    preview(made, cx)
}

/// What a paste or drop brings into the composer.
#[derive(Debug, PartialEq)]
pub enum Intake {
    /// Images, videos and large pastes, and in a chat on a server any other
    /// file, to read and store off the main thread.
    Files(Vec<Pending>),
    /// Files and folders to mention at the cursor, as `text` does.
    Mentions { text: String, paths: Vec<PathBuf> },
}

/// An attachment to make.
#[derive(Debug, PartialEq)]
pub enum Pending {
    Image {
        bytes: Vec<u8>,
        name: Option<String>,
    },
    ImageFile(PathBuf),
    /// A video, attached by its path.
    Video(PathBuf),
    /// Any other file, to be copied to a server.
    File(PathBuf),
    Text(String),
    Terminal(SelectedText),
}

/// Text selected in a terminal, on its way into a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedText {
    pub text: String,
    pub from: TerminalSource,
}

/// What dropped `paths` bring: their images and videos as attachments,
/// and every other path as its mention ([`mention`]). In a chat on a server
/// (`remote`), where a path here names nothing, any file is an attachment.
pub fn dropped(paths: &[PathBuf], remote: bool) -> Vec<Intake> {
    let mut files = Vec::new();
    let mut others = Vec::new();
    for p in paths {
        if is_image_path(p) {
            files.push(Pending::ImageFile(p.clone()));
        } else if video::is_video_path(p) && p.is_absolute() {
            files.push(Pending::Video(p.clone()));
        } else if remote {
            files.push(Pending::File(p.clone()));
        } else {
            others.push(p);
        }
    }
    let mut out = Vec::new();
    if !files.is_empty() {
        out.push(Intake::Files(files));
    }
    if !others.is_empty() {
        let text = others
            .iter()
            .map(|p| mention(p))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Intake::Mentions {
            text: format!("{text} "),
            paths: others.into_iter().cloned().collect(),
        });
    }
    out
}

/// What pasting `item` brings: its image, its files as a drop does, a
/// text of only videos' paths as their chips, a large text as a chip, or `None`
/// for text the editor pastes itself. In a chat on a server (`remote`) a
/// path that names no video here may be one there, and stays text.
pub fn pasted(item: &mut gpui::ClipboardItem, remote: bool) -> Option<Vec<Intake>> {
    use gpui::ClipboardEntry;
    let entries = item.entries();
    // Files copied in Finder come with their icons as images: the files
    // win.
    if let Some(paths) = entries.iter().find_map(|e| match e {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return Some(dropped(paths.paths(), remote));
    }
    // An image copied in an app may come with text, such as its name: the
    // image wins.
    let images: Vec<_> = item
        .entries
        .iter_mut()
        .filter_map(|e| match e {
            ClipboardEntry::Image(image) => Some(Pending::Image {
                bytes: std::mem::take(&mut image.bytes),
                name: None,
            }),
            _ => None,
        })
        .collect();
    if !images.is_empty() {
        return Some(vec![Intake::Files(images)]);
    }
    let text = item.text()?;
    // A chip shows the video, and in a chat on a server also takes it there.
    // An image's stays text, as its chip would send its content instead.
    if let Some(videos) = video::pasted_paths(&text, crate::paths::home_dir().as_deref()) {
        return Some(vec![Intake::Files(
            videos.into_iter().map(Pending::Video).collect(),
        )]);
    }
    (text.chars().count() > LARGE_PASTE).then(|| vec![Intake::Files(vec![Pending::Text(text)])])
}

/// Whether `path` names an image by its extension.
pub fn is_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" | "bmp"
        )
    })
}

/// The mention of a dropped `path`, which shows as its chip: `@path`, or
/// `@"path"` if it would read as something else, ending in `/` for a
/// folder. A path no mention can name is escaped as a terminal types a
/// dropped file's.
fn mention(path: &Path) -> String {
    let mut text = path.to_string_lossy().into_owned();
    if !crate::mentions::mentionable(&text) {
        return escape_path(&text);
    }
    if path.is_dir() && !text.ends_with('/') {
        text.push('/');
    }
    match crate::mentions::needs_quotes(&text) {
        true => format!("@\"{text}\""),
        false => format!("@{text}"),
    }
}

/// Makes the files among `dropped` that `text` mentions attachments, for a
/// prompt that goes to a server, where their paths name nothing. `text`
/// keeps their names. A folder can't go along and stays as it is.
pub fn attach_mentioned(
    text: &str,
    dropped: &[PathBuf],
) -> Result<(String, Vec<Attachment>), String> {
    let (mut text, mut files) = (text.to_owned(), Vec::new());
    for path in dropped {
        let written = mention(path);
        // Only one no mention can name is written without its `@`.
        let found: Vec<_> = match crate::mentions::mentionable(&path.to_string_lossy()) {
            true => crate::mentions::tokens(&text)
                .into_iter()
                .map(|t| t.range)
                .filter(|range| text[range.clone()] == written)
                .collect(),
            false => (text.match_indices(&written))
                .map(|(at, _)| at..at + written.len())
                .collect(),
        };
        if found.is_empty() || path.is_dir() {
            continue;
        }
        files.push(video::import_file(path)?);
        let name = path.file_name().unwrap_or(path.as_os_str());
        for range in found.into_iter().rev() {
            text.replace_range(range, &name.to_string_lossy());
        }
    }
    Ok((text, files))
}

/// `path` as a terminal types a dropped file's: shell characters and
/// spaces escaped with a backslash.
fn escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_whitespace() || "\\'\"()[]{}&;|<>$!*?#~`".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Makes `pending`'s attachment, storing its bytes in the store.
pub fn import(paths: &ChannelPaths, pending: Pending) -> Result<Attachment, String> {
    match pending {
        Pending::Image { bytes, name } => import_image::bytes(paths, bytes, name),
        Pending::ImageFile(path) => import_image::file(paths, &path),
        Pending::Video(path) => video::import(paths, &path),
        Pending::File(path) => video::import_file(&path),
        Pending::Text(text) => import_text(paths, &text, None),
        Pending::Terminal(SelectedText { text, from }) => import_text(paths, &text, Some(from)),
    }
}

/// Whether what `a` shows can be read on this machine, for a prompt in a
/// chat on `host`: always for a chat here, which says itself what is gone.
/// One of a server's is if its file went there from here, as a name in the
/// store stands for one content only. Of a video its still or the file it was
/// copied from will do, and another file shows only its name.
pub fn is_here(host: &crate::hosts::HostId, a: &Attachment, cx: &App) -> bool {
    host.is_local()
        || matches!(a, Attachment::File { .. })
        || (a.blob().zip(paths(cx))).is_some_and(|(blob, paths)| {
            chasm_core::attachments::path(&paths, blob.as_str()).is_file()
        })
        || origin_is_here(a)
}

/// Whether the file that `a` is or was copied from is on this machine, of
/// the size it had. One of its path may be another's.
pub fn origin_is_here(a: &Attachment) -> bool {
    let (Attachment::Video { bytes, .. } | Attachment::File { bytes, .. }) = a else {
        return false;
    };
    (a.origin().or(a.path()))
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|m| m.is_file() && m.len() == *bytes)
}

fn import_text(
    paths: &ChannelPaths,
    text: &str,
    terminal: Option<TerminalSource>,
) -> Result<Attachment, String> {
    let id = chasm_core::attachments::store(paths, text.as_bytes())
        .map_err(|e| format!("cannot store the text: {e}"))?;
    Ok(Attachment::Text {
        blob: id.parse()?,
        bytes: text.len() as u64,
        lines: text.lines().count().max(1) as u32,
        terminal,
    })
}

/// `attachments` in a few words, for a row that shows only text: "2
/// images · video · pasted text".
pub fn summary(attachments: &[Attachment]) -> Option<String> {
    let count = |kind: fn(&Attachment) -> bool| attachments.iter().filter(|a| kind(a)).count();
    let images = count(|a| matches!(a, Attachment::Image { .. }));
    let videos = count(|a| matches!(a, Attachment::Video { .. }));
    let files = count(|a| matches!(a, Attachment::File { .. }));
    let texts = count(|a| matches!(a, Attachment::Text { terminal: None, .. }));
    let terminals = count(|a| a.terminal().is_some());
    let mut parts = Vec::new();
    match images {
        0 => {}
        1 => parts.push("1 image".to_owned()),
        n => parts.push(format!("{n} images")),
    }
    match videos {
        0 => {}
        1 => parts.push("video".to_owned()),
        n => parts.push(format!("{n} videos")),
    }
    match files {
        0 => {}
        1 => parts.push("1 file".to_owned()),
        n => parts.push(format!("{n} files")),
    }
    match texts {
        0 => {}
        1 => parts.push("pasted text".to_owned()),
        n => parts.push(format!("{n} pasted texts")),
    }
    match terminals {
        0 => {}
        1 => parts.push("terminal output".to_owned()),
        n => parts.push(format!("{n} terminal outputs")),
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `text`, with a summary of `attachments` after it.
pub fn with_summary(text: &str, attachments: &[Attachment]) -> String {
    match (summary(attachments), text.trim().is_empty()) {
        (None, _) => text.to_owned(),
        (Some(s), true) => s,
        (Some(s), false) => format!("{text} · {s}"),
    }
}

/// A pasted text's whole contents, as UTF-8 with any invalid bytes
/// replaced; `None` once its file is gone.
pub fn pasted_text(blob: &BlobId, cx: &App) -> Option<String> {
    let paths = paths(cx)?;
    let bytes = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str())).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;
    use image::ImageFormat as Format;
    use std::io::Cursor;

    fn paths(home: &Path) -> ChannelPaths {
        ChannelPaths::new(Channel::parse("dev-attach").unwrap(), home, 501)
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 7]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), Format::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_small_png_is_stored_as_is_and_a_large_one_scaled_down() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let small = png(40, 30);
        let image = gpui::Image::from_bytes(gpui::ImageFormat::PNG, small.clone());
        let mut item = gpui::ClipboardItem::new_image(&image);
        let Some(Intake::Files(mut files)) = pasted(&mut item, false).unwrap().pop() else {
            panic!("expected an image paste");
        };
        let a = import(&paths, files.pop().unwrap()).unwrap();
        let Attachment::Image {
            blob,
            media_type,
            width,
            height,
            bytes,
            ..
        } = &a
        else {
            panic!("{a:?}")
        };
        assert_eq!(
            (media_type.as_str(), *width, *height),
            ("image/png", 40, 30)
        );
        assert_eq!(*bytes, small.len() as u64);
        let stored = std::fs::read(chasm_core::attachments::path(&paths, blob.as_str())).unwrap();
        assert_eq!(stored, small);

        let path = home.path().join("big.png");
        std::fs::write(&path, png(1600, 800)).unwrap();
        let big = import(&paths, Pending::ImageFile(path)).unwrap();
        assert!(matches!(
            big,
            Attachment::Image {
                width: 1568,
                height: 784,
                ..
            }
        ));
    }

    #[test]
    fn a_tiff_becomes_a_png() {
        let home = tempfile::tempdir().unwrap();
        let image = image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]));
        let mut tiff = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut tiff), Format::Tiff)
            .unwrap();
        let a = import(
            &paths(home.path()),
            Pending::Image {
                bytes: tiff,
                name: None,
            },
        )
        .unwrap();
        assert!(matches!(a, Attachment::Image { ref media_type, .. } if media_type == "image/png"));
    }

    #[test]
    fn dropped_files_and_folders_become_mentions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a folder");
        std::fs::create_dir(&folder).unwrap();
        let plain = dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let shown = |p: &Path| p.to_string_lossy().into_owned();
        let got = dropped(
            &[
                folder.clone(),
                plain.clone(),
                PathBuf::from("/tmp/SECURITY-AUDIT.md"),
                PathBuf::from("/tmp/odd\"name.md"),
            ],
            false,
        );
        assert_eq!(
            got,
            [Intake::Mentions {
                text: format!(
                    "@\"{}/\" @{}/ @/tmp/SECURITY-AUDIT.md /tmp/odd\\\"name.md ",
                    shown(&folder),
                    shown(&plain),
                ),
                paths: vec![
                    folder.clone(),
                    plain.clone(),
                    "/tmp/SECURITY-AUDIT.md".into(),
                    "/tmp/odd\"name.md".into(),
                ],
            }]
        );
        // Each mention reads back as the path dropped.
        let Intake::Mentions { text, .. } = &got[0] else {
            unreachable!()
        };
        let typed: Vec<_> = (crate::mentions::tokens(text).into_iter())
            .filter_map(|t| match t.kind {
                crate::mentions::Token::Path(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(
            typed,
            [
                format!("{}/", shown(&folder)),
                format!("{}/", shown(&plain)),
                "/tmp/SECURITY-AUDIT.md".to_owned(),
            ]
        );
    }

    #[test]
    fn drops_and_copied_files_attach_videos_by_path() {
        let absolute = |path: &str| {
            if cfg!(windows) {
                format!("C:{path}")
            } else {
                path.to_owned()
            }
        };
        let got = dropped(
            &[
                PathBuf::from(absolute("/Movies/Back to Bug/clip 1.MP4")),
                PathBuf::from("/tmp/a.png"),
                PathBuf::from(absolute("/tmp/b.mov")),
                PathBuf::from("relative.webm"),
                PathBuf::from("/tmp/notes.txt"),
            ],
            false,
        );
        assert_eq!(
            got,
            [
                Intake::Files(vec![
                    Pending::Video(absolute("/Movies/Back to Bug/clip 1.MP4").into()),
                    Pending::ImageFile("/tmp/a.png".into()),
                    Pending::Video(absolute("/tmp/b.mov").into()),
                ]),
                Intake::Mentions {
                    text: "@relative.webm @/tmp/notes.txt ".into(),
                    paths: vec!["relative.webm".into(), "/tmp/notes.txt".into()],
                },
            ]
        );
        // Files copied in Finder paste as a drop does.
        let mut copied = gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![PathBuf::from(absolute("/tmp/c.webm"))].into(),
            ))],
        };
        assert_eq!(
            pasted(&mut copied, false),
            Some(vec![Intake::Files(vec![Pending::Video(
                absolute("/tmp/c.webm").into()
            )])])
        );
    }

    #[test]
    fn a_pasted_path_of_a_video_here_attaches_it_in_any_chat() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("a clip.mp4");
        std::fs::write(&clip, b"x").unwrap();
        for remote in [false, true] {
            let text = clip.to_str().unwrap().to_owned();
            assert_eq!(
                pasted(&mut gpui::ClipboardItem::new_string(text), remote),
                Some(vec![Intake::Files(vec![Pending::Video(clip.clone())])])
            );
            // One that isn't here may be the server's.
            let there = gpui::ClipboardItem::new_string("/srv/none/a.mp4".into());
            assert_eq!(pasted(&mut there.clone(), remote), None);
        }
    }

    #[test]
    fn a_terminal_s_text_is_stored_with_its_source_however_large() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let from = TerminalSource::new("just dev", "/repo");
        let text = "a line of output\n".repeat(200_000);
        let selected = SelectedText {
            text: text.clone(),
            from: from.clone(),
        };
        let made = import(&paths, Pending::Terminal(selected)).unwrap();
        let Attachment::Text {
            blob,
            bytes,
            lines,
            terminal,
        } = &made
        else {
            panic!("{made:?}")
        };
        assert_eq!((*bytes, *lines), (text.len() as u64, 200_000));
        assert_eq!(terminal.as_ref(), Some(&from));
        let file = chasm_core::attachments::path(&paths, blob.as_str());
        assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        assert_eq!(
            chasm_model::by_file("", std::slice::from_ref(&made)).pasted,
            [0]
        );
        assert_eq!(with_summary("why", &[made]), "why · terminal output");
    }
}
