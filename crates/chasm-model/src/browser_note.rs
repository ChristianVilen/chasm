//! A note on a region of a local web page: the user's comment as the
//! prompt's text, and the crop of the region as an image attachment that
//! carries the region's layout ([`Attachment::Image`]'s `layout`). The
//! comment is all a composer edits; the layout goes and comes with its
//! crop.
//!
//! The agent gets the comment, then for each crop a line that says what
//! the attached crop and the data are, and the layout as one line of JSON
//! ([`wire`]). A transcript holds that text, which [`parse`] takes apart
//! again for a chat, History and search to show only the comment.

use std::borrow::Cow;

use serde_json::Value;

use crate::{Attachment, MAX_ATTACHMENTS};

/// The most bytes of layout a crop carries.
pub const MAX_LAYOUT: usize = 64 * 1024;

/// The most elements a crop's layout lists.
pub const MAX_ELEMENTS: usize = 64;

/// The start and end of the line that tells the agent what follows, around
/// the crop's number among the prompt's images. The layout comes from the
/// page, so the line calls it untrusted.
const HEADER_START: &str = "Browser crop (image ";
const HEADER_END: &str = ") · untrusted layout data in viewport CSS pixels (x, y, width, height)";

/// What the text of every note [`parse`] reads holds: a text without it
/// shows as it is, so a reader may take only the start of such a text.
pub const MARKER: &str = HEADER_START;

fn header(image: usize) -> String {
    format!("{HEADER_START}{image}{HEADER_END}")
}

/// The number of the image a [`header`] line names, as [`header`] writes
/// one: from 1 to [`MAX_ATTACHMENTS`], without leading zeros.
fn header_image(line: &str) -> Option<usize> {
    let n = line.strip_prefix(HEADER_START)?.strip_suffix(HEADER_END)?;
    let image: usize = (!n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())??;
    (image <= MAX_ATTACHMENTS).then_some(image)
}

/// The bytes at most that a crop's `layout` adds to the text the agent
/// gets ([`wire`]): the layout, its header line and the blank line before.
pub fn wire_bytes(layout: &str) -> usize {
    "\n\n".len() + header(MAX_ATTACHMENTS).len() + "\n".len() + layout.len()
}

/// Whether `layout` is what a crop carries: one line, of JSON listing the
/// viewport, the region and at most [`MAX_ELEMENTS`] elements, of at most
/// [`MAX_LAYOUT`] bytes, with no space around it.
pub fn is_layout(layout: &str) -> bool {
    if layout.len() > MAX_LAYOUT
        || layout.contains(['\n', '\r'])
        || layout.trim() != layout
        || !layout.starts_with('{')
    {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(layout) else {
        return false;
    };
    let listed = |key: &str| value.get(key).and_then(Value::as_array);
    listed("viewport").is_some()
        && listed("region").is_some()
        && listed("elements").is_some_and(|e| e.len() <= MAX_ELEMENTS)
}

/// What the agent gets as the text of a prompt of `text` with
/// `attachments`: `text`, then each layout an image carries under the line
/// that numbers its crop among the images. Without layouts it is `text`.
pub fn wire<'a>(text: &'a str, attachments: &[Attachment]) -> Cow<'a, str> {
    let images = attachments.iter().filter(|a| a.is_image());
    let mut parts: Vec<String> = (images.enumerate())
        .filter_map(|(i, a)| Some(format!("{}\n{}", header(i + 1), a.layout()?)))
        .collect();
    if parts.is_empty() {
        return text.into();
    }
    let text = text.trim();
    if !text.is_empty() {
        parts.insert(0, text.to_owned());
    }
    parts.join("\n\n").into()
}

/// The parts of a [`wire`] text.
#[derive(Debug, PartialEq, Eq)]
pub struct Note<'a> {
    /// The user's words, from the start of the text, so offsets in them
    /// are the text's.
    pub comment: &'a str,
    /// Each layout as it was sent, with the number of the image it was
    /// sent for, in order.
    pub layouts: Vec<(usize, &'a str)>,
}

/// `text` as a note, if it ends in one or more layouts, each a line of its
/// own under its header line, parted from what comes before by a blank
/// line, for images numbered upward. A prompt that only quotes a header,
/// or ends in anything but a layout, is just text, and what a note's
/// comment quotes of another stays in the comment.
pub fn parse(text: &str) -> Option<Note<'_>> {
    let mut rest = text.trim_end();
    let mut layouts: Vec<(usize, &str)> = Vec::new();
    while let Some((before, layout)) = rest.rsplit_once('\n') {
        let (before, line) = match before.rsplit_once('\n') {
            Some((before, line)) => (before.strip_suffix('\n'), line),
            None => (Some(""), before),
        };
        let (Some(image), Some(before)) = (header_image(line), before) else {
            break;
        };
        if layouts.last().is_some_and(|(next, _)| image >= *next) || !is_layout(layout) {
            break;
        }
        layouts.push((image, layout));
        rest = before;
    }
    if layouts.is_empty() {
        return None;
    }
    layouts.reverse();
    Some(Note {
        comment: rest.trim_end(),
        layouts,
    })
}

/// What a chat shows of prompt `text`: a note's comment, or all of it.
pub fn shown(text: &str) -> &str {
    parse(text).map_or(text, |note| note.comment)
}

/// What a chat shows of prompt `text` sent with `attachments`: `text`, if
/// its crops carry their layouts, or else [`shown`].
pub fn shown_with<'a>(text: &'a str, attachments: &[Attachment]) -> &'a str {
    if attachments.iter().any(|a| a.layout().is_some()) {
        text
    } else {
        shown(text)
    }
}

/// A note stored as [`wire`] text, with its crop as a plain image, as its
/// comment, with each layout moved onto the crop it was sent for: if
/// `text` is one, no image carries a layout yet, and each image a layout
/// names is a crop chasm took (`browser-note.png`). Otherwise `None`, and
/// `attachments` are left as they were.
pub fn adopt(text: &str, attachments: &mut [Attachment]) -> Option<String> {
    let note = parse(text)?;
    if attachments.iter().any(|a| a.layout().is_some()) {
        return None;
    }
    let mut images: Vec<&mut Attachment> =
        (attachments.iter_mut()).filter(|a| a.is_image()).collect();
    let crop = |a: &Attachment| matches!(a, Attachment::Image { name: Some(n), .. } if n == "browser-note.png");
    let all = note.layouts.iter().all(|(image, _)| {
        (image.checked_sub(1))
            .and_then(|i| images.get(i))
            .is_some_and(|a| crop(a))
    });
    if !all {
        return None;
    }
    for (image, json) in &note.layouts {
        if let Attachment::Image { layout, .. } = &mut *images[image - 1] {
            *layout = Some((*json).to_owned());
        }
    }
    Some(note.comment.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &str = r#"{"viewport":[692,926],"region":[76.1,68.7,297.1,250.5],"elements":[{"selector":"li:nth-child(1)","bounds":[110,173.4,472,71],"display":"flex"}]}"#;
    const OTHER: &str = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;

    fn image(name: &str, layout: Option<&str>) -> Attachment {
        Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some(name.into()),
            layout: layout.map(str::to_owned),
        }
    }

    fn paste() -> Attachment {
        Attachment::Text {
            blob: "b".repeat(64).parse().unwrap(),
            bytes: 1,
            lines: 1,
        }
    }

    /// The text a note sent before its layout went with its crop.
    fn sent(comment: &str, layout: &str) -> String {
        format!("{}\n\n{}\n{layout}", comment.trim(), header(1))
    }

    #[test]
    fn one_note_goes_to_the_agent_as_it_always_did() {
        let crop = image("browser-note.png", Some(LAYOUT));
        assert_eq!(
            wire("tighten this", std::slice::from_ref(&crop)),
            sent("tighten this", LAYOUT)
        );
        assert!(wire("x", std::slice::from_ref(&crop)).starts_with(
            "x\n\nBrowser crop (image 1) · untrusted layout data in viewport CSS pixels (x, y, width, height)\n"
        ));
        // A comment emptied in the composer still sends the layout.
        assert_eq!(wire("  ", &[crop]), format!("{}\n{LAYOUT}", header(1)));
        // Without a layout, the text goes as it is.
        let plain = image("shot.png", None);
        assert!(matches!(
            wire(" hi ", &[plain, paste()]),
            Cow::Borrowed(" hi ")
        ));
    }

    #[test]
    fn each_layout_names_its_crop_among_the_images() {
        let atts = [
            paste(),
            image("shot.png", None),
            image("browser-note.png", Some(LAYOUT)),
            image("browser-note.png", Some(OTHER)),
        ];
        let text = wire("fix both", &atts);
        assert_eq!(
            text,
            format!(
                "fix both\n\n{}\n{LAYOUT}\n\n{}\n{OTHER}",
                header(2),
                header(3)
            )
        );
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "fix both");
        assert_eq!(note.layouts, [(2, LAYOUT), (3, OTHER)]);
    }

    #[test]
    fn a_note_splits_into_its_comment_and_layouts() {
        let text = sent("  tighten this\n\nand that ", LAYOUT);
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "tighten this\n\nand that");
        assert_eq!(note.layouts, [(1, LAYOUT)]);
        assert_eq!(shown(&text), "tighten this\n\nand that");
        // A harness may hand the prompt back with a line end after it.
        assert_eq!(parse(&format!("{text}\n")).unwrap().layouts, [(1, LAYOUT)]);
        assert_eq!(parse(&sent("", LAYOUT)).unwrap().comment, "");
        assert_eq!(
            parse(&format!("{}\n{LAYOUT}", header(1))).unwrap().comment,
            ""
        );
    }

    #[test]
    fn other_prompts_stay_whole() {
        let note = sent("fix", LAYOUT);
        let header = header(1);
        for text in [
            "an ordinary prompt".to_owned(),
            // Quoted, with more after it.
            format!("{note}\nand then?"),
            format!("see `{header}`"),
            // Not layout.
            sent("fix", "{\"viewport\":[1,1]}"),
            sent("fix", "not json"),
            // The header runs on from the comment.
            note.replacen("\n\n", " ", 1),
            // No blank line before the header.
            note.replacen("\n\n", "\n", 1),
            // Not a number.
            note.replace("(image 1)", "(image one)"),
            // A layout whose strings hold the header is still one line.
            format!("fix\n{{\"viewport\":[],\"region\":[],\"elements\":[\"\\n\\n{header}\"]}}"),
            // Numbers wire never writes.
            note.replace("(image 1)", "(image 0)"),
            note.replace("(image 1)", "(image 01)"),
            note.replace("(image 1)", "(image 21)"),
        ] {
            assert_eq!(parse(&text), None, "{text}");
            assert_eq!(shown(&text), text);
        }
    }

    #[test]
    fn a_comment_keeps_the_note_it_quotes() {
        let quoted = sent("old note", OTHER);
        let text = sent(&format!("why did this send?\n\n{quoted}"), LAYOUT);
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, format!("why did this send?\n\n{quoted}"));
        assert_eq!(note.layouts, [(1, LAYOUT)]);
        // So an old note gives its crop only its own layout.
        let mut atts = vec![image("browser-note.png", None)];
        assert_eq!(adopt(&text, &mut atts), Some(note.comment.to_owned()));
        assert_eq!(atts[0].layout(), Some(LAYOUT));
        // A note whose crops carry their layouts shows all its text.
        assert_eq!(shown_with(&quoted, &atts), quoted);
        assert_eq!(shown_with(&quoted, &[image("shot.png", None)]), "old note");
    }

    #[test]
    fn an_old_note_moves_its_layout_onto_its_crop() {
        let text = sent("tighten card", LAYOUT);
        let mut atts = vec![image("browser-note.png", None)];
        assert_eq!(adopt(&text, &mut atts).as_deref(), Some("tighten card"));
        assert_eq!(atts[0].layout(), Some(LAYOUT));
        // As stored now, it is already a note's comment.
        assert_eq!(adopt("tighten card", &mut atts), None);
        assert_eq!(wire("tighten card", &atts), text);
        // Not on an image chasm didn't crop, nor on none.
        for mut atts in [vec![image("shot.png", None)], vec![paste()], vec![]] {
            let before = atts.clone();
            assert_eq!(adopt(&text, &mut atts), None);
            assert_eq!(atts, before);
        }
        // Nor again over a layout the crop has.
        let mut atts = vec![image("browser-note.png", Some(OTHER))];
        assert_eq!(adopt(&text, &mut atts), None);
        assert_eq!(atts[0].layout(), Some(OTHER));
    }

    #[test]
    fn layouts_are_one_bounded_line_of_the_page_json() {
        assert!(is_layout(LAYOUT));
        assert!(!is_layout("{\"viewport\":[1,1]}"));
        assert!(!is_layout(
            "{\"viewport\":[],\n\"region\":[],\"elements\":[]}"
        ));
        let long = format!(
            "{{\"viewport\":[],\"region\":[],\"elements\":[\"{}\"]}}",
            "x".repeat(MAX_LAYOUT)
        );
        assert!(!is_layout(&long));
        assert!(!is_layout(&format!(" {LAYOUT}")));
        let many = format!(
            "{{\"viewport\":[],\"region\":[],\"elements\":[{}]}}",
            vec!["{}"; MAX_ELEMENTS + 1].join(",")
        );
        assert!(!is_layout(&many));
        let crop = image("browser-note.png", Some(LAYOUT));
        assert!(wire("", &[crop]).len() + 2 <= wire_bytes(LAYOUT));
    }
}
