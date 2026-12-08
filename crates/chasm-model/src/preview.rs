/// The longest tool output preview kept in an item, in bytes. Longer output
/// is cut on a character boundary.
pub const PREVIEW_MAX: usize = 4096;

/// The start of `text`, at most [`PREVIEW_MAX`] bytes, and whether it was
/// cut.
pub fn preview(text: &str) -> (&str, bool) {
    if text.len() <= PREVIEW_MAX {
        return (text, false);
    }
    (&text[..text.floor_char_boundary(PREVIEW_MAX)], true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_cut_on_a_character_boundary() {
        let text = format!("{}é", "x".repeat(PREVIEW_MAX - 1));
        let (cut_text, cut) = preview(&text);
        assert!(cut);
        assert_eq!(cut_text.len(), PREVIEW_MAX - 1);
        assert_eq!(preview("short"), ("short", false));
    }
}
