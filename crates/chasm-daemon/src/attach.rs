//! A prompt's attachments as chasmd keeps and sends them: JSON in the
//! `attachments` columns of `drafts` and `prompts`, and the content the
//! agent gets, read from the channel's attachment store.

use std::fs;

use base64::Engine;
use chasm_core::attachments;
use chasm_core::channel::ChannelPaths;
use chasm_model::PromptContent;
use chasm_model::{Attachment, IMAGE_TYPES, MAX_ATTACHMENTS};
use chasm_shim_protocol::MAX_WRITE;

/// The longest name an image attachment carries, in characters.
const MAX_NAME: usize = 255;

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

/// Why `attachments` can't be kept with a draft or prompt, if they
/// can't: too many, an image of a type the agent doesn't take, or a name
/// too long.
pub fn check_refs(attachments: &[Attachment]) -> Result<(), String> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(format!(
            "a prompt takes at most {MAX_ATTACHMENTS} attachments"
        ));
    }
    for a in attachments {
        if let Attachment::Image {
            media_type, name, ..
        } = a
        {
            if !IMAGE_TYPES.contains(&media_type.as_str()) {
                return Err(format!("{media_type} images can't be sent"));
            }
            if name.as_ref().is_some_and(|n| n.chars().count() > MAX_NAME) {
                return Err(format!("an image's name is over {MAX_NAME} characters"));
            }
        }
    }
    Ok(())
}

/// Why `attachments` can't be sent, if they can't: as [`check_refs`]
/// says, or together too large to write, or a file missing from the
/// store, not a plain file, or of another size than its attachment says.
/// It reads no file.
pub fn check(paths: &ChannelPaths, attachments: &[Attachment]) -> Result<(), String> {
    check_refs(attachments)?;
    // As written: an image in base64.
    let written: u64 = attachments
        .iter()
        .map(|a| match a {
            Attachment::Image { bytes, .. } => bytes.div_ceil(3) * 4,
            Attachment::Text { bytes, .. } => *bytes,
        })
        .sum();
    if written > MAX_WRITE as u64 {
        return Err(format!(
            "the attachments are over the {MAX_WRITE}-byte limit"
        ));
    }
    for a in attachments {
        let path = attachments::path(paths, a.blob().as_str());
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.file_type().is_file() => {
                return Err(format!("attachment {} is not a file", a.blob()));
            }
            Ok(meta) if meta.len() == a.bytes() => {}
            Ok(meta) => {
                return Err(format!(
                    "attachment {} has {} bytes, not {}",
                    a.blob(),
                    meta.len(),
                    a.bytes()
                ));
            }
            Err(e) => return Err(format!("attachment {}: {e}", a.blob())),
        }
    }
    Ok(())
}

/// What the agent gets for a prompt of `text` with `attachments`: each
/// attachment in order, an image as an image and a pasted text as text,
/// then `text` unless it is empty. An attachment whose file can't be read,
/// or no longer holds what it named, becomes a note saying so, so the
/// prompt still goes.
pub fn content(paths: &ChannelPaths, text: &str, attachments: &[Attachment]) -> Vec<PromptContent> {
    let mut content: Vec<PromptContent> = attachments.iter().map(|a| part(paths, a)).collect();
    if !text.is_empty() || content.is_empty() {
        content.push(PromptContent::Text(text.to_owned()));
    }
    content
}

/// What pasted text attachment `a` holds; `None` for an image or one that
/// can't be read.
pub fn pasted(paths: &ChannelPaths, a: &Attachment) -> Option<String> {
    match (a, part(paths, a)) {
        (Attachment::Text { .. }, PromptContent::Text(text))
            if !text.starts_with("[attachment ") =>
        {
            Some(text)
        }
        _ => None,
    }
}

fn part(paths: &ChannelPaths, a: &Attachment) -> PromptContent {
    let bytes = match fs::read(attachments::path(paths, a.blob().as_str())) {
        Ok(bytes) if attachments::id_of(&bytes) == a.blob().as_str() => bytes,
        Ok(_) => {
            eprintln!("chasmd: attachment {} changed in the store", a.blob());
            return PromptContent::Text(format!("[attachment {} is missing]", a.blob()));
        }
        Err(e) => {
            eprintln!("chasmd: cannot read attachment {}: {e}", a.blob());
            return PromptContent::Text(format!("[attachment {} is missing]", a.blob()));
        }
    };
    match a {
        Attachment::Image { media_type, .. } => PromptContent::Image {
            media_type: media_type.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        },
        Attachment::Text { .. } => {
            PromptContent::Text(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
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
            },
            Attachment::Text {
                blob: paste.parse().unwrap(),
                bytes: 10,
                lines: 2,
            },
        ];
        assert_eq!(check(&paths, &atts), Ok(()));
        assert_eq!(
            content(&paths, "what is it?", &atts),
            [
                PromptContent::Image {
                    media_type: "image/png".into(),
                    data: "iVBORw==".into()
                },
                PromptContent::Text("long\npaste".into()),
                PromptContent::Text("what is it?".into()),
            ]
        );
        assert_eq!(content(&paths, "", &atts[..1]).len(), 1);
        assert_eq!(
            content(&paths, "hi", &[]),
            [PromptContent::Text("hi".into())]
        );
        assert_eq!(from_json(&to_json(&atts)), atts);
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
        };
        assert!(check(&paths, &[tiff]).is_err());
    }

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
