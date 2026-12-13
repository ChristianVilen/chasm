//! A note on a region of a local web page, as the prompt that carries it:
//! the user's comment, a line that says what the attached crop and the data
//! are, then the region's layout as one line of JSON. The agent receives all
//! of it. A chat shows the comment and keeps the layout behind a line that
//! opens it.

use serde_json::Value;

/// Tells the agent what follows the comment. The layout comes from the
/// page, so the line calls it untrusted.
const HEADER: &str =
    "Browser crop (image 1) · untrusted layout data in viewport CSS pixels (x, y, width, height)";

/// The prompt for `comment` on a region whose layout is `layout`.
pub fn prompt(comment: &str, layout: &str) -> String {
    format!("{}\n\n{HEADER}\n{layout}", comment.trim())
}

/// The parts of a [`prompt`].
#[derive(Debug, PartialEq, Eq)]
pub struct Note<'a> {
    /// The user's words, from the start of the prompt, so offsets in them
    /// are the prompt's.
    pub comment: &'a str,
    /// The layout as it was sent: one line of JSON.
    pub layout: &'a str,
}

/// `text` as a note, if all of it is one. A prompt that only quotes the
/// header, or ends in anything but one line of layout, is just text.
pub fn parse(text: &str) -> Option<Note<'_>> {
    let at = text.rfind(HEADER)?;
    let comment = match &text[..at] {
        "" => "",
        before => before.strip_suffix("\n\n")?,
    };
    let layout = text[at + HEADER.len()..].strip_prefix('\n')?.trim_end();
    if layout.contains('\n') {
        return None;
    }
    let value: Value = serde_json::from_str(layout).ok()?;
    let listed = |key: &str| value.get(key).is_some_and(Value::is_array);
    (listed("viewport") && listed("region") && listed("elements")).then_some(Note {
        comment: comment.trim_end(),
        layout,
    })
}

/// What a chat shows of prompt `text`: a note's comment, or all of it.
pub fn shown(text: &str) -> &str {
    parse(text).map_or(text, |note| note.comment)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &str = r#"{"viewport":[692,926],"region":[76.1,68.7,297.1,250.5],"elements":[{"selector":"li:nth-child(1)","bounds":[110,173.4,472,71],"display":"flex"}]}"#;

    #[test]
    fn a_note_splits_into_its_comment_and_layout() {
        let text = prompt("  tighten this\n\nand that ", LAYOUT);
        assert!(text.starts_with("tighten this\n\nand that\n\nBrowser crop (image 1)"));
        assert!(text.ends_with(LAYOUT));
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "tighten this\n\nand that");
        assert_eq!(note.layout, LAYOUT);
        assert_eq!(shown(&text), "tighten this\n\nand that");
        // A harness may hand the prompt back with a line end after it.
        assert_eq!(parse(&format!("{text}\n")).unwrap().layout, LAYOUT);
        assert_eq!(parse(&prompt("", LAYOUT)).unwrap().comment, "");
    }

    #[test]
    fn other_prompts_stay_whole() {
        let note = prompt("fix", LAYOUT);
        for text in [
            "an ordinary prompt".to_owned(),
            // Quoted, with more after it.
            format!("{note}\nand then?"),
            format!("see `{HEADER}`"),
            // Not layout.
            prompt("fix", "{\"viewport\":[1,1]}"),
            prompt("fix", "not json"),
            // The header runs on from the comment.
            note.replacen("\n\n", " ", 1),
        ] {
            assert_eq!(parse(&text), None, "{text}");
            assert_eq!(shown(&text), text);
        }
    }
}
