//! What a prompt sends a harness: text and inline images.

/// Part of a prompt, as every harness receives it. In-process only: it is
/// never serialized; transcripts and drafts hold [`Attachment`]s instead.
///
/// [`Attachment`]: crate::Attachment
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptContent {
    Text(String),
    /// Base64 image data.
    Image {
        media_type: String,
        data: String,
    },
}
