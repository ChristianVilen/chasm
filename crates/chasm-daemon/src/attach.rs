//! A prompt's attachments as chasmd keeps and sends them: JSON in the
//! `attachments` columns of `drafts` and `prompts`, and the content the
//! agent gets, read from the channel's attachment store.

use std::fs;

use base64::Engine;
use chasm_core::attachments;
use chasm_core::channel::ChannelPaths;
use chasm_model::PromptContent;
use chasm_model::{Attachment, IMAGE_TYPES, MAX_ATTACHMENTS, browser_note};
use chasm_shim_protocol::MAX_WRITE;

/// The longest name an image attachment carries, in characters.
const MAX_NAME: usize = 255;
/// The longest path a video attachment carries, in bytes.
const MAX_PATH: usize = 4096;

/// `attachments` as their column holds them.
pub fn to_json(attachments: &[Attachment]) -> String {
    serde_json::to_string(attachments).expect("attachments encode")
}

/// A column's attachments. One that doesn't decode, which chasmd never
/// writes, is taken as none.
pub fn from_json(json: &str) -> Vec<Attachment> {
    serde_json::from_str(json).unwrap_or_else(|e| {
        eprintln!("chasmd: cannot decode stored attachments: {e}");
        Vec::new()
    })
}

/// A stored prompt of `text` with `attachments` as a draft takes it back:
/// a browser note stored with its layout in its text, as notes once were,
/// becomes its comment, with the layout on its crop
/// ([`browser_note::adopt`]).
pub fn editable(text: String, mut attachments: Vec<Attachment>) -> (String, Vec<Attachment>) {
    match browser_note::adopt(&text, &mut attachments) {
        Some(comment) => (comment, attachments),
        None => (text, attachments),
    }
}

/// Why `attachments` can't be kept with a draft or prompt, if they
/// can't: too many, an image of a type the agent doesn't take, a name
/// too long, or a video's path relative, too long or over lines.
pub fn check_refs(attachments: &[Attachment]) -> Result<(), String> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(format!(
            "a prompt takes at most {MAX_ATTACHMENTS} attachments"
        ));
    }
    for a in attachments {
        match a {
            Attachment::Image {
                media_type, name, ..
            } => {
                if !IMAGE_TYPES.contains(&media_type.as_str()) {
                    return Err(format!("{media_type} images can't be sent"));
                }
                if name.as_ref().is_some_and(|n| n.chars().count() > MAX_NAME) {
                    return Err(format!("an image's name is over {MAX_NAME} characters"));
                }
            }
            Attachment::Video { path, .. } => {
                if !path.starts_with('/') || path.len() > MAX_PATH || path.contains(['\n', '\r']) {
                    return Err("a video's path must be absolute and on one line".to_owned());
                }
            }
            Attachment::Text { .. } => {}
        }
        if a.layout().is_some_and(|l| !browser_note::is_layout(l)) {
            return Err("a browser crop's layout isn't one".to_owned());
        }
        if let Attachment::Image {
            callouts: Some(c), ..
        } = a
            && !browser_note::is_callouts(c)
        {
            return Err("a marked-up image's callouts aren't ones".to_owned());
        }
    }
    Ok(())
}

/// Why `attachments` can't be sent, if they can't: as [`check_refs`]
/// says, or together too large to write, or a file missing from the
/// store, not a plain file, or of another size than its attachment says.
/// It reads no file, and doesn't look for a video, which goes by path.
pub fn check(paths: &ChannelPaths, attachments: &[Attachment]) -> Result<(), String> {
    check_refs(attachments)?;
    // As written: an image in base64, each with its source line, and a
    // crop's layout or an image's callouts.
    let written: u64 = attachments
        .iter()
        .map(|a| {
            let line = source_line(paths, a).len() as u64;
            line + note_bytes(a)
                + match a {
                    Attachment::Image { bytes, .. } => bytes.div_ceil(3) * 4,
                    Attachment::Text { bytes, .. } => *bytes,
                    Attachment::Video { .. } => 0,
                }
        })
        .sum();
    if written > MAX_WRITE as u64 {
        return Err(format!(
            "the attachments are over the {MAX_WRITE}-byte limit"
        ));
    }
    for (blob, bytes) in attachments.iter().filter_map(Attachment::sent) {
        let path = attachments::path(paths, blob.as_str());
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.file_type().is_file() => {
                return Err(format!("attachment {blob} is not a file"));
            }
            Ok(meta) if meta.len() == bytes => {}
            Ok(meta) => {
                return Err(format!(
                    "attachment {blob} has {} bytes, not {bytes}",
                    meta.len(),
                ));
            }
            Err(e) => return Err(format!("attachment {blob}: {e}")),
        }
    }
    Ok(())
}

/// What the agent gets for a prompt of `text` with `attachments`: each
/// attachment in order, its [`source_line`] then an image as an image and
/// a pasted text as text, or a video as its path alone. The prompt ends
/// with `text`, the layouts of the delivered browser crops and the
/// callouts of the delivered marked-up images, unless all are empty (see
/// [`browser_note::wire`]). The source line lets the agent pass the file
/// on by path. An attachment whose file can't be read, or no longer holds
/// what it named, becomes a note saying so, so the prompt still goes,
/// without its layout or callouts. Each file read is [refreshed]: see
/// [`attachments`] for how long that keeps it.
///
/// [refreshed]: attachments::refresh
pub fn content(paths: &ChannelPaths, text: &str, attachments: &[Attachment]) -> Vec<PromptContent> {
    let mut sent = Vec::with_capacity(attachments.len());
    let mut content: Vec<PromptContent> = attachments
        .iter()
        .flat_map(|a| match (a, part(paths, a)) {
            (Attachment::Video { path, .. }, _) => vec![PromptContent::Text(path.clone())],
            (_, Ok(part)) => {
                if let Some(blob) = a.blob() {
                    attachments::refresh(paths, blob.as_str());
                }
                sent.push(a.clone());
                vec![PromptContent::Text(source_line(paths, a)), part]
            }
            (_, Err(note)) => vec![PromptContent::Text(note)],
        })
        .collect();
    let text = browser_note::wire(text, &sent);
    if !text.is_empty() || content.is_empty() {
        let instructions = crate::skill::prompt_prefix(&text);
        content.push(PromptContent::Text(format!("{instructions}{text}")));
    }
    content
}

/// The bytes at most a browser crop's layout or a marked-up image's
/// callouts add to the prompt's text ([`browser_note::wire_bytes`]).
pub fn note_bytes(a: &Attachment) -> u64 {
    browser_note::wire_bytes(a) as u64
}

/// The line naming the file of attachment `a` that goes with it to the
/// agent ([`chasm_model::source_line`]), or a video's own path.
pub fn source_line(paths: &ChannelPaths, a: &Attachment) -> String {
    let blob = match a {
        Attachment::Image { blob, .. } | Attachment::Text { blob, .. } => blob,
        Attachment::Video { path, .. } => return path.clone(),
    };
    let path = attachments::path(paths, blob.as_str());
    chasm_model::source_line(a.is_image(), &path)
}

/// What pasted text attachment `a` holds; `None` for an image or one that
/// can't be read.
pub fn pasted(paths: &ChannelPaths, a: &Attachment) -> Option<String> {
    match (a, part(paths, a)) {
        (Attachment::Text { .. }, Ok(PromptContent::Text(text))) => Some(text),
        _ => None,
    }
}

/// What attachment `a` sends, or the note sent instead when its file
/// can't be read or no longer holds what it named. A video sends its
/// path.
fn part(paths: &ChannelPaths, a: &Attachment) -> Result<PromptContent, String> {
    let Some((blob, _)) = a.sent() else {
        return Ok(PromptContent::Text(source_line(paths, a)));
    };
    let bytes = match fs::read(attachments::path(paths, blob.as_str())) {
        Ok(bytes) if attachments::id_of(&bytes) == blob.as_str() => bytes,
        Ok(_) => {
            eprintln!("chasmd: attachment {blob} changed in the store");
            return Err(format!("[attachment {blob} is missing]"));
        }
        Err(e) => {
            eprintln!("chasmd: cannot read attachment {blob}: {e}");
            return Err(format!("[attachment {blob} is missing]"));
        }
    };
    Ok(match a {
        Attachment::Image { media_type, .. } => PromptContent::Image {
            media_type: media_type.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        },
        Attachment::Text { .. } | Attachment::Video { .. } => {
            PromptContent::Text(String::from_utf8_lossy(&bytes).into_owned())
        }
    })
}

/// A prompt of "what is it?" with one PNG attachment, stored in a
/// channel under `home`, as a harness gets it, and the image's source
/// line.
#[cfg(test)]
pub(crate) fn image_prompt(home: &std::path::Path) -> (Vec<PromptContent>, String) {
    let paths = ChannelPaths::new(
        chasm_core::channel::Channel::parse("dev-attach").unwrap(),
        home,
        501,
    );
    let blob = attachments::store(&paths, b"\x89PNG").unwrap();
    let image = Attachment::Image {
        blob: blob.parse().unwrap(),
        media_type: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 4,
        name: None,
        layout: None,
        callouts: None,
    };
    let line = source_line(&paths, &image);
    (content(&paths, "what is it?", &[image]), line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;

    fn paths(home: &std::path::Path) -> ChannelPaths {
        ChannelPaths::new(Channel::parse("dev-attach").unwrap(), home, 501)
    }

    #[test]
    fn content_puts_attachments_before_the_text() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let png = attachments::store(&paths, b"\x89PNG").unwrap();
        let paste = attachments::store(&paths, b"long\npaste").unwrap();
        let atts = vec![
            Attachment::Image {
                blob: png.parse().unwrap(),
                media_type: "image/png".into(),
                width: 1,
                height: 1,
                bytes: 4,
                name: None,
                layout: None,
                callouts: None,
            },
            Attachment::Text {
                blob: paste.parse().unwrap(),
                bytes: 10,
                lines: 2,
            },
        ];
        assert_eq!(check(&paths, &atts), Ok(()));
        let dir = attachments::dir(&paths);
        assert!(dir.is_absolute());
        assert_eq!(
            content(&paths, "what is it?", &atts),
            [
                PromptContent::Text(format!("[Image: source: {}]", dir.join(&png).display())),
                PromptContent::Image {
                    media_type: "image/png".into(),
                    data: "iVBORw==".into()
                },
                PromptContent::Text(format!(
                    "[Pasted text: source: {}]",
                    dir.join(&paste).display()
                )),
                PromptContent::Text("long\npaste".into()),
                PromptContent::Text("what is it?".into()),
            ]
        );
        assert_eq!(content(&paths, "", &atts[..1]).len(), 2);
        assert_eq!(pasted(&paths, &atts[1]).as_deref(), Some("long\npaste"));
        assert_eq!(
            content(&paths, "hi", &[]),
            [PromptContent::Text("hi".into())]
        );
        assert_eq!(from_json(&to_json(&atts)), atts);
    }

    #[test]
    fn a_video_goes_by_its_path_and_needs_no_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let video = |path: &str| Attachment::Video {
            path: path.into(),
            bytes: 9_000_000_000,
            duration_ms: Some(1500),
            poster: Some(chasm_model::Poster {
                blob: "0".repeat(64).parse().unwrap(),
                width: 16,
                height: 9,
            }),
        };
        let clip = video("/Movies/Back to Bug/a clip.mp4");
        // Neither its size nor a missing still or file holds it back.
        assert_eq!(check(&paths, std::slice::from_ref(&clip)), Ok(()));
        assert_eq!(
            content(&paths, "why does it flash?", std::slice::from_ref(&clip)),
            [
                PromptContent::Text("/Movies/Back to Bug/a clip.mp4".into()),
                PromptContent::Text("why does it flash?".into()),
            ]
        );
        assert_eq!(from_json(&to_json(std::slice::from_ref(&clip))), [clip]);
        assert!(check_refs(&[video("clip.mp4")]).is_err());
        assert!(check_refs(&[video("/a\nb.mp4")]).is_err());
    }

    #[test]
    fn a_crop_sends_its_layout_only_if_it_goes_itself() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let png = attachments::store(&paths, b"\x89PNG").unwrap();
        let layout = |n: u32| format!(r#"{{"viewport":[{n}],"region":[],"elements":[]}}"#);
        let crop = |blob: &str, n: u32| Attachment::Image {
            blob: blob.parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 4,
            name: Some("browser-note.png".into()),
            layout: Some(layout(n)),
            callouts: None,
        };
        let atts = [crop(&"0".repeat(64), 1), crop(&png, 2)];
        let text = |content: Vec<PromptContent>| match content.last() {
            Some(PromptContent::Text(text)) => text.clone(),
            other => panic!("{other:?}"),
        };
        // The missing crop's layout stays out; the other is the agent's
        // first image.
        assert_eq!(
            text(content(&paths, "fix", &atts)),
            browser_note::wire("fix", &atts[1..])
        );
        assert!(text(content(&paths, "fix", &atts)).contains("(image 1)"));
        assert!(!text(content(&paths, "fix", &atts)).contains(&layout(1)));
        // With no comment, the layout still goes.
        assert!(text(content(&paths, "", &atts[1..])).ends_with(&layout(2)));
        assert_eq!(check_refs(&atts), Ok(()));
        let mut bad = atts[1].clone();
        if let Attachment::Image { layout, .. } = &mut bad {
            *layout = Some("{}".into());
        }
        assert!(check_refs(&[bad]).is_err());
    }

    #[test]
    fn chasm_skills_expand_only_as_the_leading_command() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        for (text, guide) in [
            ("/merge", crate::skill::MERGE),
            ("/merge --keep", crate::skill::MERGE),
            ("/merge\n-k", crate::skill::MERGE),
            ("/rebase", crate::skill::REBASE),
            ("/rebase origin/main", crate::skill::REBASE),
            ("/pr --draft", crate::skill::PR),
            (
                "/worktree -a codex fix the login bug",
                crate::skill::WORKTREE,
            ),
            ("/coordinator", crate::skill::COORDINATOR_ROLE),
        ] {
            let parts = content(&paths, text, &[]);
            assert!(
                matches!(&parts[..], [PromptContent::Text(s)] if s.starts_with(guide) && s.ends_with(text))
            );
        }
        for text in [
            "/merge-base",
            "/merge/file",
            "explain /merge",
            "/rebase-i",
            "/rebase/file",
            "explain /rebase",
            " /rebase",
            "/prs",
            "/pr-review",
            "/worktrees",
            "/coordinator-x",
        ] {
            assert_eq!(
                content(&paths, text, &[]),
                [PromptContent::Text(text.into())]
            );
        }
    }

    #[test]
    fn check_refuses_missing_and_mismatched_files() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let id = attachments::store(&paths, b"abc").unwrap();
        let text = |bytes| Attachment::Text {
            blob: id.parse().unwrap(),
            bytes,
            lines: 1,
        };
        assert!(check(&paths, &[text(3)]).is_ok());
        assert!(check(&paths, &[text(4)]).is_err());
        let missing = Attachment::Text {
            blob: "0".repeat(64).parse().unwrap(),
            bytes: 3,
            lines: 1,
        };
        assert!(check(&paths, &[missing]).is_err());
        let tiff = Attachment::Image {
            blob: id.parse().unwrap(),
            media_type: "image/tiff".into(),
            width: 1,
            height: 1,
            bytes: 3,
            name: None,
            layout: None,
            callouts: None,
        };
        assert!(check(&paths, &[tiff]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn check_refuses_links_long_names_and_too_much() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let id = attachments::store(&paths, b"abc").unwrap();
        let image = |blob: &str, bytes, name: Option<String>| Attachment::Image {
            blob: blob.parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes,
            name,
            layout: None,
            callouts: None,
        };
        assert!(check_refs(&[image(&id, 3, Some("x".repeat(255)))]).is_ok());
        assert!(check_refs(&[image(&id, 3, Some("x".repeat(256)))]).is_err());
        assert!(check_refs(&vec![image(&id, 3, None); MAX_ATTACHMENTS + 1]).is_err());
        // Declared over the write limit: refused before any file is read.
        let huge = (MAX_WRITE as u64 / 4) * 3 + 3;
        let err = check(&paths, &[image(&"0".repeat(64), huge, None)]).unwrap_err();
        assert!(err.contains("limit"), "{err}");

        let outside = home.path().join("secret");
        std::fs::write(&outside, b"abc").unwrap();
        let linked = "1".repeat(64);
        std::os::unix::fs::symlink(&outside, attachments::path(&paths, &linked)).unwrap();
        assert!(check(&paths, &[image(&linked, 3, None)]).is_err());
    }

    #[test]
    fn a_changed_file_is_sent_as_a_note() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let id = attachments::store(&paths, b"abc").unwrap();
        std::fs::write(attachments::path(&paths, &id), b"xyz").unwrap();
        let text = Attachment::Text {
            blob: id.parse().unwrap(),
            bytes: 3,
            lines: 1,
        };
        assert_eq!(
            content(&paths, "", &[text]),
            [PromptContent::Text(format!("[attachment {id} is missing]"))]
        );
        // Storing the bytes again mends it.
        attachments::store(&paths, b"abc").unwrap();
        assert_eq!(
            std::fs::read(attachments::path(&paths, &id)).unwrap(),
            b"abc"
        );
    }
}
