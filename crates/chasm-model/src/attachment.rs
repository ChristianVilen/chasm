//! Files a prompt carries beside its text: images, large pastes and
//! videos.
//!
//! An image's or pasted text's bytes live in the channel's attachment
//! store, a directory of files named by the SHA-256 of their content
//! (`chasm_core::channel::ChannelPaths::attachment`), which the app and
//! chasmd share. Prompts, drafts and transcript items hold only an
//! [`Attachment`], which names its file by [`BlobId`]. A video stays
//! where it is: its attachment names it by path, and only a still of it
//! for showing goes into the store.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The most attachments a prompt carries.
pub const MAX_ATTACHMENTS: usize = 20;

/// The media types an image attachment may have: those Claude takes.
pub const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The lowercase hex SHA-256 of an attachment's bytes, which names its
/// file in the store. Decoding takes nothing else, so an ID is never a
/// path.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobId(String);

impl BlobId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BlobId {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        if s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(s))
        } else {
            Err(format!("{s:?} is not a lowercase hex SHA-256"))
        }
    }
}

impl From<BlobId> for String {
    fn from(id: BlobId) -> Self {
        id.0
    }
}

impl std::str::FromStr for BlobId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        Self::try_from(s.to_owned())
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A file a prompt carries. The agent gets an image as an image, a
/// pasted text as text and a video as its path, after the attachments
/// before it and before the prompt's own text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attachment {
    Image {
        blob: BlobId,
        /// One of [`IMAGE_TYPES`].
        media_type: String,
        width: u32,
        height: u32,
        bytes: u64,
        /// The file it came from, to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A paste too large to show in the composer, as UTF-8.
    Text {
        blob: BlobId,
        bytes: u64,
        lines: u32,
    },
    /// A video file, referenced where it is rather than copied: harnesses
    /// take no video, so the agent gets its path and reads it itself.
    Video {
        /// Its absolute path.
        path: String,
        bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// A still from its start, to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        poster: Option<Poster>,
    },
}

/// A PNG still of a video in the attachment store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poster {
    pub blob: BlobId,
    pub width: u32,
    pub height: u32,
}

impl Attachment {
    /// The file in the store the agent gets, and its size: none for a
    /// video, which it gets by path.
    pub fn sent(&self) -> Option<(&BlobId, u64)> {
        match self {
            Self::Image { blob, bytes, .. } | Self::Text { blob, bytes, .. } => {
                Some((blob, *bytes))
            }
            Self::Video { .. } => None,
        }
    }

    /// The file it names in the store, a video's still for a video.
    pub fn blob(&self) -> Option<&BlobId> {
        match self {
            Self::Image { blob, .. } | Self::Text { blob, .. } => Some(blob),
            Self::Video { poster, .. } => poster.as_ref().map(|p| &p.blob),
        }
    }

    pub fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    /// A short label for it, where only words fit: a title, a preview.
    pub fn label(&self) -> String {
        match self {
            Self::Image { name: Some(n), .. } => n.clone(),
            Self::Image { .. } => "Image".to_owned(),
            Self::Text { lines, .. } => format!("Pasted text · {lines} lines"),
            Self::Video { path, .. } => file_name(path).to_owned(),
        }
    }
}

/// The last component of `path`, or all of it.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_ids_take_only_a_hex_digest() {
        let hex = "a".repeat(64);
        assert!(hex.parse::<BlobId>().is_ok());
        assert!("A".repeat(64).parse::<BlobId>().is_err());
        assert!("../x".parse::<BlobId>().is_err());
        assert!("a".repeat(63).parse::<BlobId>().is_err());
        let json = serde_json::to_string(&hex.parse::<BlobId>().unwrap()).unwrap();
        assert_eq!(json, format!("\"{hex}\""));
        assert!(serde_json::from_str::<BlobId>("\"../etc/passwd\"").is_err());
    }
}
