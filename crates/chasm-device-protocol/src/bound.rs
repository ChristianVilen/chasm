//! The sizes that keep every message bounded.

/// The largest message either side sends, in bytes.
pub const MAX_MESSAGE: usize = 4 << 20;
/// The largest message a shim takes, in bytes.
pub const MAX_REQUEST: usize = 128 << 10;
/// The longest text one input enters, in bytes.
pub const MAX_TEXT: usize = 64 << 10;
/// The longest text [`crate::Event::Copied`] carries, in bytes.
pub const MAX_COPIED: usize = 1 << 20;
/// Most elements a tree in a message has.
pub const MAX_NODES: usize = 5000;
/// The longest label, value or explanation, in bytes.
pub const MAX_DETAIL: usize = 4096;
/// What the elements of one tree, or of one list of a diff, may cost
/// together. A message has at most one tree or the lists of one diff.
pub(crate) const LIST_BYTES: usize = 1 << 20;

/// Cuts `text` to [`MAX_DETAIL`] bytes at a character, marking the cut.
pub fn clip(text: &mut String) {
    clip_to(text, MAX_DETAIL);
}

/// As [`clip`], to `max` bytes, which are more than the mark has.
pub(crate) fn clip_to(text: &mut String, max: usize) {
    const MARK: &str = "…";
    if text.len() > max {
        let end = text.floor_char_boundary(max - MARK.len());
        text.truncate(end);
        text.push_str(MARK);
    }
}
