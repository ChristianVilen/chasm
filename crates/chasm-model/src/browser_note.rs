//! A note on a region of a local web page, or on what is on a device's
//! screen ([`Kind`]): the user's comment as the prompt's text, and the crop
//! of the region as an image attachment that carries the region's layout
//! ([`Attachment::Image`]'s `layout`). The
//! comment is all a composer edits; the layout goes and comes with its
//! crop. An image the user marked up carries the words of the numbered
//! callouts drawn on it the same way (its `callouts`).
//!
//! The agent gets the comment, then for each crop a line that says what
//! the attached crop and the data are, and the layout as one line of JSON,
//! and for each marked-up image a line that says so, and its callouts
//! numbered ([`wire`]). A transcript holds that text, which [`parse`]
//! takes apart again for a chat, History and search to show only the
//! comment.

use std::borrow::Cow;

use serde_json::Value;

use crate::{Attachment, MAX_ATTACHMENTS};

/// The most bytes of layout a crop carries.
pub const MAX_LAYOUT: usize = 64 * 1024;

/// The most elements a crop's layout lists.
pub const MAX_ELEMENTS: usize = 64;

/// The most callouts a marked-up image carries.
pub const MAX_CALLOUTS: usize = 99;

/// The most bytes of one callout's words.
pub const MAX_CALLOUT: usize = 2000;

/// What a note is on. Its layout says so by its first key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A region of a web page.
    Page,
    /// A view on a device's screen. The first of the layout's `elements` is
    /// the view, and those after it are what it is in.
    Device,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Page, Self::Device];

    /// The kind of `layout`, going by its first key.
    pub fn of(layout: &str) -> Self {
        let has_first = |kind: &Self| {
            let rest = layout.strip_prefix("{\"");
            rest.and_then(|r| r.strip_prefix(kind.first_key()))
                .is_some_and(|r| r.starts_with("\":"))
        };
        Self::ALL.into_iter().find(has_first).unwrap_or(Self::Page)
    }

    fn first_key(self) -> &'static str {
        match self {
            Self::Page => "viewport",
            Self::Device => "device",
        }
    }

    /// The start and end of the line that tells the agent what follows,
    /// around the crop's number among the prompt's images. The layout comes
    /// from the page or the app, so the line calls it untrusted.
    fn header(self) -> (&'static str, &'static str) {
        match self {
            Self::Page => (
                "Browser crop (image ",
                ") · untrusted layout data in viewport CSS pixels (x, y, width, height)",
            ),
            Self::Device => (
                "Device crop (image ",
                ") · untrusted data of the app's, with places in points (x, y, width, height)",
            ),
        }
    }

    /// The lists a layout has beside its elements.
    fn lists(self) -> &'static [&'static str] {
        match self {
            Self::Page => &["viewport", "region"],
            Self::Device => &["screen", "region"],
        }
    }
}

/// The same for the callouts of a marked-up image.
const CALLOUTS_START: &str = "Marked-up image (image ";
const CALLOUTS_END: &str = ") · callouts drawn on it";

/// What a callout's lines after its first start with on the wire.
const INDENT: &str = "   ";

/// What the text of every note [`parse`] reads holds: a text without it
/// shows as it is, so a reader may take only the start of such a text.
pub const MARKER: &str = " (image ";

fn header(kind: Kind, image: usize) -> String {
    let (start, end) = kind.header();
    format!("{start}{image}{end}")
}

fn callouts_header(image: usize) -> String {
    format!("{CALLOUTS_START}{image}{CALLOUTS_END}")
}

/// The number of the image a header line of `start` and `end` names, as
/// [`header`] writes one: from 1 to [`MAX_ATTACHMENTS`], without leading
/// zeros.
fn header_image(line: &str, start: &str, end: &str) -> Option<usize> {
    let n = line.strip_prefix(start)?.strip_suffix(end)?;
    let image: usize = (!n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())??;
    (image <= MAX_ATTACHMENTS).then_some(image)
}

/// The bytes at most that attachment `a`'s layout and callouts add to the
/// text the agent gets ([`wire`]): each with its header line and the
/// blank line before.
pub fn wire_bytes(a: &Attachment) -> usize {
    let block = |head: usize, body: usize| "\n\n".len() + head + "\n".len() + body;
    let layout = a.layout().map_or(0, |l| {
        block(header(Kind::of(l), MAX_ATTACHMENTS).len(), l.len())
    });
    let callouts = a.callouts();
    let callouts = if callouts.is_empty() {
        0
    } else {
        block(
            callouts_header(MAX_ATTACHMENTS).len(),
            callouts_text(callouts).len(),
        )
    };
    layout + callouts
}

/// Whether `layout` is what a crop carries: one line, of JSON listing what
/// its [`Kind`] does and at most [`MAX_ELEMENTS`] elements, of at most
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
    (Kind::of(layout).lists().iter()).all(|key| listed(key).is_some())
        && listed("elements").is_some_and(|e| e.len() <= MAX_ELEMENTS)
}

/// The words of a callout as typed, as an image carries them: no blank
/// lines, nor space at the ends of lines or the start of the first. None
/// if nothing is left.
pub fn callout(text: &str) -> Option<String> {
    let lines: Vec<&str> = (text.trim().lines())
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether `callouts` are what a marked-up image carries: at most
/// [`MAX_CALLOUTS`] of them, each its own [`callout`], of at most
/// [`MAX_CALLOUT`] bytes, without control characters but line ends.
pub fn is_callouts(callouts: &[String]) -> bool {
    !callouts.is_empty()
        && callouts.len() <= MAX_CALLOUTS
        && callouts.iter().all(|c| {
            c.len() <= MAX_CALLOUT
                && !c.contains(|ch: char| ch.is_control() && ch != '\n' && ch != '\t')
                && callout(c).as_deref() == Some(c.as_str())
        })
}

/// `callouts` as the agent gets them: numbered from 1, a callout's lines
/// after its first indented.
fn callouts_text(callouts: &[String]) -> String {
    let mut out = String::new();
    for (i, c) in callouts.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        for (j, line) in c.lines().enumerate() {
            if j == 0 {
                out.push_str(&format!("{}. {line}", i + 1));
            } else {
                out.push('\n');
                out.push_str(INDENT);
                out.push_str(line);
            }
        }
    }
    out
}

/// The callouts [`callouts_text`] wrote as `body`, if it is such a text.
fn parse_callouts(body: &str) -> Option<Vec<String>> {
    let mut callouts: Vec<String> = Vec::new();
    for line in body.split('\n') {
        let next = format!("{}. ", callouts.len() + 1);
        if let Some(first) = line.strip_prefix(&next) {
            callouts.push(first.to_owned());
        } else {
            let more = line.strip_prefix(INDENT)?;
            let last = callouts.last_mut()?;
            last.push('\n');
            last.push_str(more);
        }
    }
    is_callouts(&callouts).then_some(callouts)
}

/// What the agent gets as the text of a prompt of `text` with
/// `attachments`: `text`, then each layout an image carries under the line
/// that numbers its crop among the images, and each image's callouts
/// under the line that numbers it. Without either it is `text`.
pub fn wire<'a>(text: &'a str, attachments: &[Attachment]) -> Cow<'a, str> {
    let images = attachments.iter().filter(|a| a.is_image());
    let mut parts: Vec<String> = Vec::new();
    for (i, a) in images.enumerate() {
        if let Some(layout) = a.layout() {
            parts.push(format!("{}\n{layout}", header(Kind::of(layout), i + 1)));
        }
        if !a.callouts().is_empty() {
            let callouts = callouts_text(a.callouts());
            parts.push(format!("{}\n{callouts}", callouts_header(i + 1)));
        }
    }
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
    /// Each marked-up image's callouts, with its number, in order.
    pub callouts: Vec<(usize, Vec<String>)>,
}

/// One block a [`wire`] text ends in.
enum Block<'a> {
    Layout(&'a str),
    Callouts(Vec<String>),
}

/// `text` as a note, if it ends in one or more layouts or callouts, each
/// under its header line, parted from what comes before by a blank line,
/// for images numbered upward, an image's layout before its callouts. A
/// prompt that only quotes a header, or ends in anything but those, is
/// just text, and what a note's comment quotes of another stays in the
/// comment.
pub fn parse(text: &str) -> Option<Note<'_>> {
    let mut rest = Some(text.trim_end());
    let mut blocks: Vec<((usize, u8), Block<'_>)> = Vec::new();
    while let Some(text) = rest {
        let (before, block) = match text.rsplit_once("\n\n") {
            Some((before, block)) => (Some(before), block),
            None => (None, text),
        };
        let Some((line, body)) = block.split_once('\n') else {
            break;
        };
        let kind = Kind::of(body);
        let (start, end) = kind.header();
        let found = if let Some(image) = header_image(line, start, end) {
            is_layout(body).then_some(((image, 0), Block::Layout(body)))
        } else if let Some(image) = header_image(line, CALLOUTS_START, CALLOUTS_END) {
            parse_callouts(body).map(|c| ((image, 1), Block::Callouts(c)))
        } else {
            None
        };
        let Some((key, found)) = found else {
            break;
        };
        if blocks.last().is_some_and(|(next, _)| key >= *next) {
            break;
        }
        blocks.push((key, found));
        rest = before;
    }
    if blocks.is_empty() {
        return None;
    }
    let comment = rest.map_or("", str::trim_end);
    let mut note = Note {
        comment,
        layouts: Vec::new(),
        callouts: Vec::new(),
    };
    for ((image, _), block) in blocks.into_iter().rev() {
        match block {
            Block::Layout(l) => note.layouts.push((image, l)),
            Block::Callouts(c) => note.callouts.push((image, c)),
        }
    }
    Some(note)
}

/// What a chat shows of prompt `text`: a note's comment, or all of it.
pub fn shown(text: &str) -> &str {
    parse(text).map_or(text, |note| note.comment)
}

/// What a chat shows of prompt `text` sent with `attachments`: `text`, if
/// its images carry their layouts or callouts, or else [`shown`].
pub fn shown_with<'a>(text: &'a str, attachments: &[Attachment]) -> &'a str {
    if attachments
        .iter()
        .any(|a| a.layout().is_some() || !a.callouts().is_empty())
    {
        text
    } else {
        shown(text)
    }
}

/// A note stored as [`wire`] text, with its crop as a plain image, as its
/// comment, with each layout moved onto the crop it was sent for: if
/// `text` is one with no callouts, no image carries a layout yet, and each
/// image a layout names is a crop chasm took (`browser-note.png`).
/// Otherwise `None`, and `attachments` are left as they were.
pub fn adopt(text: &str, attachments: &mut [Attachment]) -> Option<String> {
    let note = parse(text)?;
    if !note.callouts.is_empty() || attachments.iter().any(|a| a.layout().is_some()) {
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
            callouts: None,
        }
    }

    fn paste() -> Attachment {
        Attachment::Text {
            blob: "b".repeat(64).parse().unwrap(),
            bytes: 1,
            lines: 1,
            terminal: None,
        }
    }

    /// The text a note sent before its layout went with its crop.
    fn sent(comment: &str, layout: &str) -> String {
        format!("{}\n\n{}\n{layout}", comment.trim(), header(Kind::Page, 1))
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
        assert_eq!(
            wire("  ", &[crop]),
            format!("{}\n{LAYOUT}", header(Kind::Page, 1))
        );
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
                header(Kind::Page, 2),
                header(Kind::Page, 3)
            )
        );
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "fix both");
        assert_eq!(note.layouts, [(2, LAYOUT), (3, OTHER)]);
    }

    const DEVICE: &str = r#"{"device":"iPhone 17","screen":[402,874],"region":[16,116,370,20.3],"elements":[{"element":"UILabel","source":"App/List.swift:4"}]}"#;

    #[test]
    fn a_note_on_a_device_goes_under_a_line_of_its_own() {
        let atts = [
            image("browser-note.png", Some(LAYOUT)),
            image("device-note.png", Some(DEVICE)),
        ];
        let text = wire("both", &atts);
        assert!(text.contains(
            "\n\nDevice crop (image 2) · untrusted data of the app's, with places in points (x, y, width, height)\n{\"device\""
        ));
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "both");
        assert_eq!(note.layouts, [(1, LAYOUT), (2, DEVICE)]);
        assert!(is_layout(DEVICE));
        assert!(!is_layout(&DEVICE.replace("screen", "size")));
        // Data under another kind's line is no note.
        let page = header(Kind::Page, 1);
        assert_eq!(parse(&format!("x\n\n{page}\n{DEVICE}")), None);
    }

    #[test]
    fn the_first_key_tells_the_kind() {
        assert_eq!(Kind::of(DEVICE), Kind::Device);
        assert_eq!(Kind::of(LAYOUT), Kind::Page);
        assert_eq!(Kind::of(r#"{"viewport":[],"device":1}"#), Kind::Page);
        assert_eq!(Kind::of(r#"{"devices":1}"#), Kind::Page);
        assert_eq!(Kind::of(""), Kind::Page);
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
            parse(&format!("{}\n{LAYOUT}", header(Kind::Page, 1)))
                .unwrap()
                .comment,
            ""
        );
    }

    #[test]
    fn other_prompts_stay_whole() {
        let note = sent("fix", LAYOUT);
        let header = header(Kind::Page, 1);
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
        assert!(wire("", std::slice::from_ref(&crop)).len() + 2 <= wire_bytes(&crop));
    }

    fn marked(callouts: &[&str]) -> Attachment {
        let mut a = image("shot.png", None);
        if let Attachment::Image { callouts: c, .. } = &mut a {
            *c = Some(callouts.iter().map(|&s| s.to_owned()).collect());
        }
        a
    }

    #[test]
    fn callouts_go_numbered_after_the_layouts_and_come_back() {
        let atts = [
            image("browser-note.png", Some(LAYOUT)),
            marked(&["too tight", "align this\n  with the title"]),
        ];
        let text = wire("look", &atts);
        assert_eq!(
            text,
            format!(
                "look\n\n{}\n{LAYOUT}\n\nMarked-up image (image 2) · callouts drawn on it\n\
                 1. too tight\n2. align this\n     with the title",
                header(Kind::Page, 1)
            )
        );
        let note = parse(&text).unwrap();
        assert_eq!(note.comment, "look");
        assert_eq!(note.layouts, [(1, LAYOUT)]);
        assert_eq!(
            note.callouts,
            [(
                2,
                vec![
                    "too tight".to_owned(),
                    "align this\n  with the title".to_owned()
                ]
            )]
        );
        assert!(text.len() - "look".len() <= wire_bytes(&atts[0]) + wire_bytes(&atts[1]));
        assert!(text.contains(MARKER));
        // A marked-up image's callouts are never moved as an old note's.
        let mut plain = [image("browser-note.png", None), image("shot.png", None)];
        assert_eq!(adopt(&text, &mut plain), None);
        // Callouts alone, and an empty comment.
        let only = wire(" ", &[marked(&["here"])]).into_owned();
        let note = parse(&only).unwrap();
        assert_eq!((note.comment, note.callouts.len()), ("", 1));
        assert_eq!(shown_with(&only, &[marked(&["here"])]), only);
    }

    #[test]
    fn callouts_are_trimmed_lines_numbered_in_order() {
        assert_eq!(callout("  a  \n\n   b \n").as_deref(), Some("a\n   b"));
        assert_eq!(callout(" \n "), None);
        assert!(is_callouts(&["a\n  b".to_owned()]));
        assert!(!is_callouts(&[]));
        assert!(!is_callouts(&["a\n\nb".to_owned()]));
        assert!(!is_callouts(&[" a".to_owned()]));
        assert!(!is_callouts(&["a\u{1b}".to_owned()]));
        assert!(!is_callouts(&["x".repeat(MAX_CALLOUT + 1)]));
        let head = "Marked-up image (image 1) · callouts drawn on it";
        for body in [
            "2. skipped one",
            "1. a\n3. c",
            "1. a\nloose",
            " 1. a",
            "1. a\n1. a",
        ] {
            let text = format!("fix\n\n{head}\n{body}");
            assert_eq!(parse(&text), None, "{body}");
        }
        assert!(parse(&format!("fix\n\n{head}\n1. a\n2. b")).is_some());
    }
}
