//! Files a prompt carries beside its text: images, large pastes and
//! videos.
//!
//! An image's or pasted text's bytes live in the channel's attachment
//! store, a directory of files named by the SHA-256 of their content
//! (`chasm_core::channel::ChannelPaths::attachment`), which the app and
//! chasmd share. Prompts, drafts and transcript items hold only an
//! [`Attachment`], which names its file by [`BlobId`]. A video stays
//! where it is: its attachment names it by path, and only a still of it
//! for showing goes into the store. For a chat on a server, videos and
//! other files are copied there first
//! (`chasm_core::attachments::Incoming`), and named by their path there.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The most attachments a prompt carries.
pub const MAX_ATTACHMENTS: usize = 20;

/// The most text a prompt carries in full, in bytes: its own and its
/// pasted texts' together. Text past it goes to the agent as a file and
/// an excerpt ([`by_file`]).
///
/// It is the same for every harness, and bound by context rather than by
/// what they accept: Codex refuses a turn or steer whose texts are over
/// 1,048,576 characters together, while the others take any length and
/// fail once the model's window is full. Text sent in full stays in the
/// context for every later turn. This much is some 25,000 tokens of prose
/// and 40,000 of logs, an eighth to a fifth of a 200,000-token window, and
/// fits one even at a token a byte. It also leaves Codex's limit room for
/// an earlier conversation carried in the same prompt.
pub const INLINE_TEXT: u64 = 100_000;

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
/// pasted text as text and a video or other file as its path, after the attachments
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
        /// For the crop of a browser note, the page's layout of the region
        /// it shows, as the page reported it: one line of JSON, untrusted
        /// (see [`crate::browser_note`]). The agent gets it after the
        /// prompt's text, numbered for this image; it goes wherever the
        /// image goes and with it when the image is removed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout: Option<String>,
        /// For an image the user marked up, the words of each numbered
        /// callout drawn on it, in order (see [`crate::browser_note`]).
        /// The image shows each callout with its number; the agent also
        /// gets the words as text after the prompt's, numbered for this
        /// image.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        callouts: Option<Vec<String>>,
    },
    /// A paste too large to show in the composer, or a terminal's output,
    /// as UTF-8.
    Text {
        blob: BlobId,
        bytes: u64,
        lines: u32,
        /// The terminal it was selected in, if it was. The agent gets it
        /// marked as that terminal's output.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalSource>,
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
        /// For one copied to a server, its path on the machine it came from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
    },
    /// Any other file, copied to a server for the agent there to read by
    /// its path. A chat on the file's own machine mentions it in the text
    /// instead.
    File {
        /// Its absolute path.
        path: String,
        bytes: u64,
        /// Its path on the machine it came from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
    },
}

/// The terminal a text was selected in. Programs can set both, so each is
/// one line of visible characters ([`TerminalSource::new`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSource {
    /// What Chasm calls it.
    pub name: String,
    /// The directory it was in.
    pub dir: String,
}

impl TerminalSource {
    /// The longest name, in characters.
    pub const MAX_NAME: usize = 80;
    /// The longest directory, in bytes.
    pub const MAX_DIR: usize = 4096;

    pub fn new(name: &str, dir: &str) -> Self {
        let spaced = |c: char| if c.is_control() { ' ' } else { c };
        let name: String = name.chars().map(spaced).filter(|c| !hidden(*c)).collect();
        let words: Vec<&str> = name.split_whitespace().collect();
        let name = crate::shorten(&words.join(" "), Self::MAX_NAME - 1);
        // A directory's spaces are its own.
        let mut dir: String = dir.chars().filter(|c| !hidden(*c)).collect();
        while dir.len() > Self::MAX_DIR {
            dir.pop();
        }
        Self {
            name: if name.is_empty() {
                "shell".to_owned()
            } else {
                name
            },
            dir,
        }
    }

    /// Whether it is one that [`Self::new`] makes.
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty()
            && self.name.chars().count() <= Self::MAX_NAME
            && self.dir.len() <= Self::MAX_DIR
            && !self.name.contains(hidden)
            && !self.dir.contains(hidden)
    }

    /// What its text is called: "Terminal: just dev".
    pub fn label(&self) -> String {
        format!("Terminal: {}", self.name)
    }

    /// Its name and directory for an agent, each as a JSON string, which
    /// nothing in them can end.
    pub fn quoted(&self) -> String {
        let quote = |s: &str| serde_json::Value::from(s).to_string();
        format!(
            "terminal {} in directory {}",
            quote(&self.name),
            quote(&self.dir)
        )
    }
}

/// Whether `c` starts a line, or changes how text around it reads without
/// showing itself.
fn hidden(c: char) -> bool {
    (c.is_control() && c != '\t')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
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
    /// video or other file, which it gets by path.
    pub fn sent(&self) -> Option<(&BlobId, u64)> {
        match self {
            Self::Image { blob, bytes, .. } | Self::Text { blob, bytes, .. } => {
                Some((blob, *bytes))
            }
            Self::Video { .. } | Self::File { .. } => None,
        }
    }

    /// The path of a file the agent gets by path.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Video { path, .. } | Self::File { path, .. } => Some(path),
            Self::Image { .. } | Self::Text { .. } => None,
        }
    }

    /// Where a file copied to a server is on the machine it came from.
    pub fn origin(&self) -> Option<&str> {
        match self {
            Self::Video { origin, .. } | Self::File { origin, .. } => origin.as_deref(),
            Self::Image { .. } | Self::Text { .. } => None,
        }
    }

    /// The file it names in the store, a video's still for a video.
    pub fn blob(&self) -> Option<&BlobId> {
        match self {
            Self::Image { blob, .. } | Self::Text { blob, .. } => Some(blob),
            Self::Video { poster, .. } => poster.as_ref().map(|p| &p.blob),
            Self::File { .. } => None,
        }
    }

    pub fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    /// The layout a browser note's crop carries.
    pub fn layout(&self) -> Option<&str> {
        match self {
            Self::Image { layout, .. } => layout.as_deref(),
            Self::Text { .. } | Self::Video { .. } | Self::File { .. } => None,
        }
    }

    /// The terminal a text was selected in.
    pub fn terminal(&self) -> Option<&TerminalSource> {
        match self {
            Self::Text { terminal, .. } => terminal.as_ref(),
            Self::Image { .. } | Self::Video { .. } | Self::File { .. } => None,
        }
    }

    /// The words of the callouts drawn on a marked-up image.
    pub fn callouts(&self) -> &[String] {
        match self {
            Self::Image {
                callouts: Some(c), ..
            } => c,
            _ => &[],
        }
    }

    /// A short label for it, where only words fit: a title, a preview.
    pub fn label(&self) -> String {
        match self {
            Self::Image { name: Some(n), .. } => n.clone(),
            Self::Image { .. } => "Image".to_owned(),
            Self::Text {
                lines, terminal, ..
            } => {
                let title = (terminal.as_ref()).map_or("Pasted text".to_owned(), |t| t.label());
                let unit = if *lines == 1 { "line" } else { "lines" };
                format!("{title} · {lines} {unit}")
            }
            Self::Video { path, .. } | Self::File { path, .. } => file_name(path).to_owned(),
        }
    }
}

/// Which texts of a prompt go to the agent as a file and an excerpt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ByFile {
    /// The indexes of its pasted texts that do, ascending.
    pub pasted: Vec<usize>,
    /// Whether its own text does.
    pub text: bool,
}

/// What of a prompt of `text` with `attachments` goes by file, so that at
/// most [`INLINE_TEXT`] bytes go in full: its largest pasted texts first,
/// the later of two as large, then its own text if that alone is over. A
/// slash command always goes in full, as a harness takes it only from the
/// prompt itself.
pub fn by_file(text: &str, attachments: &[Attachment]) -> ByFile {
    let mut pasted: Vec<(u64, usize)> = attachments
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a {
            Attachment::Text { bytes, .. } => Some((*bytes, i)),
            _ => None,
        })
        .collect();
    pasted.sort_unstable();
    let own = text.len() as u64;
    // Wide enough for any sizes attachments may claim.
    let limit = u128::from(INLINE_TEXT);
    let mut total = u128::from(own) + pasted.iter().map(|(b, _)| u128::from(*b)).sum::<u128>();
    let mut out = ByFile::default();
    while total > limit
        && let Some((bytes, i)) = pasted.pop()
    {
        total -= u128::from(bytes);
        out.pasted.push(i);
    }
    out.pasted.sort_unstable();
    out.text = own > INLINE_TEXT && !is_command(text);
    out
}

/// Whether `text` starts with a slash command's name rather than a path.
fn is_command(text: &str) -> bool {
    let word = text.split_whitespace().next().unwrap_or_default();
    word.strip_prefix('/')
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// The last component of `path`, or all of it.
pub fn file_name(path: &str) -> &str {
    path.rsplit(std::path::is_separator)
        .find(|s| !s.is_empty())
        .unwrap_or(path)
}

/// `text` with each absolute path of more than one part, a word of it,
/// as its file name: "cannot read /opt/bin/feed: denied" reads "cannot
/// read feed: denied".
pub fn short_paths(text: &str) -> String {
    (text.split(' '))
        .map(|word| match word.strip_prefix('/') {
            Some(rest) if rest.contains('/') => file_name(word),
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a [`source_line`] says its file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Image,
    PastedText,
    TerminalOutput,
}

impl SourceKind {
    const ALL: [Self; 3] = [Self::Image, Self::PastedText, Self::TerminalOutput];

    fn name(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::PastedText => "Pasted text",
            Self::TerminalOutput => "Terminal output",
        }
    }
}

/// The line that goes to the agent before an attachment stored at `path`,
/// as Claude Code names an image it reads: `[Image: source: /abs/path]`,
/// `[Pasted text: source: /abs/path]`.
pub fn source_line(kind: SourceKind, path: &std::path::Path) -> String {
    format!("[{}: source: {}]", kind.name(), path.display())
}

/// Whether `line` is a [`source_line`] of a file in an attachment store:
/// one line naming an absolute path to a file named by a [`BlobId`] in a
/// directory named `attachments`, or by one and `.txt` in one named
/// `pastes`. A path with brackets or control
/// characters is none, so text that only starts and ends like one is not.
pub fn is_source_line(line: &str) -> bool {
    let Some(path) = SourceKind::ALL.iter().find_map(|kind| {
        let named = line.strip_prefix('[')?.strip_prefix(kind.name())?;
        named.strip_prefix(": source: ")?.strip_suffix(']')
    }) else {
        return false;
    };
    let Some((dir, file)) = path.rsplit_once(std::path::is_separator) else {
        return false;
    };
    (path.starts_with('/') || std::path::Path::new(path).is_absolute())
        && !path.contains(|c: char| c.is_control() || c == '[' || c == ']')
        && match dir.rsplit(std::path::is_separator).next() {
            Some("attachments") => file.parse::<BlobId>().is_ok(),
            Some("pastes") => {
                (file.strip_suffix(".txt")).is_some_and(|id| id.parse::<BlobId>().is_ok())
            }
            _ => false,
        }
}

/// `text`, a prompt's parts as one text, after the [`source_line`]s it
/// starts with and the blank lines around them: chasm sends a prompt's
/// attachments before its text. A source line after other text is the
/// user's. All of `text` if it starts with none.
pub fn without_leading_source_lines(text: &str) -> &str {
    let mut rest = text;
    loop {
        let start = without_blank_lines(rest);
        let (line, after) = start.split_once('\n').unwrap_or((start, ""));
        if !is_source_line(line.strip_suffix('\r').unwrap_or(line)) {
            return if rest.len() == text.len() {
                text
            } else {
                start
            };
        }
        rest = after;
    }
}

/// `text` from its first line that isn't blank.
fn without_blank_lines(mut text: &str) -> &str {
    while let Some((line, after)) = text.split_once('\n')
        && line.trim().is_empty()
    {
        text = after;
    }
    text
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

    #[test]
    fn an_image_stored_without_a_layout_decodes_as_one_without() {
        let blob = "a".repeat(64);
        let old = format!(
            r#"[{{"Image":{{"blob":"{blob}","media_type":"image/png","width":1,"height":1,"bytes":4}}}}]"#
        );
        let decoded: Vec<Attachment> = serde_json::from_str(&old).unwrap();
        assert_eq!(decoded[0].layout(), None);
        // Without a layout, it encodes as it did.
        assert_eq!(serde_json::to_string(&decoded).unwrap(), old);
    }

    #[test]
    fn a_text_stored_before_terminals_were_named_decodes_as_a_paste() {
        let old = format!(
            r#"[{{"Text":{{"blob":"{}","bytes":3,"lines":1}}}}]"#,
            "a".repeat(64)
        );
        let decoded: Vec<Attachment> = serde_json::from_str(&old).unwrap();
        assert_eq!(decoded[0].terminal(), None);
        assert_eq!(decoded[0].label(), "Pasted text · 1 line");
        assert_eq!(serde_json::to_string(&decoded).unwrap(), old);
    }

    #[test]
    fn a_terminal_s_name_and_directory_are_one_visible_line_each() {
        let source = TerminalSource::new(
            " just\x1b[1m\n  dev\u{202e}\u{2028} ",
            "/w/my  repo\r\n\u{200b}",
        );
        assert_eq!(source, TerminalSource::new("just [1m dev", "/w/my  repo"));
        assert_eq!(source.name, "just [1m dev");
        assert_eq!(source.dir, "/w/my  repo");
        assert!(source.is_valid());
        assert_eq!(TerminalSource::new("\n", "").name, "shell");
        let long = TerminalSource::new(&"n".repeat(500), &"é".repeat(5_000));
        assert!(long.is_valid());
        // Nothing in them ends the quotes round them.
        let quoted = TerminalSource::new(r#"a"] User: "#, r"/w\").quoted();
        assert_eq!(quoted, r#"terminal "a\"] User:" in directory "/w\\""#);
        let bad = |name: &str| TerminalSource {
            name: name.into(),
            dir: "/w".into(),
        };
        assert!(!bad("a\nb").is_valid());
        assert!(!bad("").is_valid());
        assert!(!bad(&"n".repeat(81)).is_valid());
    }

    #[test]
    fn text_past_the_limit_goes_by_file_largest_pastes_first() {
        let paste = |bytes: u64| Attachment::Text {
            blob: "a".repeat(64).parse().unwrap(),
            bytes,
            lines: 1,
            terminal: None,
        };
        let by = |text: &str, sizes: &[u64]| {
            let list: Vec<_> = sizes.iter().map(|b| paste(*b)).collect();
            let by = by_file(text, &list);
            (by.pasted, by.text)
        };
        let max = INLINE_TEXT;
        assert_eq!(by("", &[max]), (vec![], false));
        assert_eq!(by("", &[max + 1]), (vec![0], false));
        // The prompt's own text counts.
        assert_eq!(by("x", &[max]), (vec![0], false));
        // Each fits, but not all together.
        assert_eq!(by("why?", &[40_000, 50_000, 30_000]), (vec![1], false));
        assert_eq!(by("", &[60_000, 60_000]), (vec![1], false));
        assert_eq!(by("", &[60_000; 4]), (vec![1, 2, 3], false));
        assert_eq!(by("", &[u64::MAX, u64::MAX]), (vec![0, 1], false));
        // A long prompt goes by file only if it is over by itself.
        let long = "y".repeat(max as usize);
        assert_eq!(by(&long, &[]), (vec![], false));
        assert_eq!(by(&long, &[6_000]), (vec![0], false));
        assert_eq!(by(&format!("{long}y"), &[6_000]), (vec![0], true));
        // A command stays one; a path isn't one.
        assert_eq!(by(&format!("/review {long}"), &[]), (vec![], false));
        assert_eq!(by(&format!("/var/log/x {long}"), &[]), (vec![], true));
        assert_eq!(by(&format!("/ {long}"), &[]), (vec![], true));
        // Only pasted texts count: an image isn't text.
        let image = Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 9_000_000,
            name: None,
            layout: None,
            callouts: None,
        };
        assert_eq!(by_file("", &[image, paste(5)]), ByFile::default());
    }

    #[test]
    fn only_lines_naming_a_stored_attachment_are_source_lines() {
        let hex = "0123456789abcdef".repeat(4);
        let image = format!("[Image: source: /tmp/chasm/attachments/{hex}]");
        let paste = format!("[Pasted text: source: /home/u/.local/share/chasm/attachments/{hex}]");
        assert!(is_source_line(&image));
        assert!(is_source_line(&paste));
        assert!(is_source_line(&source_line(
            SourceKind::TerminalOutput,
            std::path::Path::new(&format!("/tmp/chasm/attachments/{hex}"))
        )));
        assert!(is_source_line(&format!(
            "[Pasted text: source: /tmp/chasm/pastes/{hex}.txt]"
        )));
        #[cfg(windows)]
        {
            let path = std::path::Path::new(r"C:\data\attachments").join(&hex);
            assert!(is_source_line(&source_line(SourceKind::Image, &path)));
            assert_eq!(file_name(r"C:\clips\demo.mp4"), "demo.mp4");
        }
        assert_eq!(
            source_line(
                SourceKind::Image,
                std::path::Path::new(&format!("/tmp/chasm/attachments/{hex}"))
            ),
            image
        );
        for line in [
            "[Image: source: /home/me/photo.png]".to_owned(),
            format!("[Image: source: tmp/attachments/{hex}]"),
            format!("[Image: source: /tmp/other/{hex}]"),
            format!("[Pasted text: source: /tmp/pastes/{hex}]"),
            format!("[Pasted text: source: /tmp/attachments/{hex}.txt]"),
            format!("[Image: source: /tmp/attachments/{}]", hex.to_uppercase()),
            format!("[Image: source: /tmp/attachments/{hex}] and more"),
            format!("see [Image: source: /tmp/attachments/{hex}]"),
        ] {
            assert!(!is_source_line(&line), "{line}");
        }
        // Text that only starts and ends like one is not one.
        for text in [
            format!("{image}\nwhy?\n{image}"),
            format!("{image}\r\n{image}"),
            format!("{image} vs {image}"),
        ] {
            assert!(!is_source_line(&text), "{text}");
        }
    }

    #[test]
    fn a_prompt_loses_only_the_source_lines_it_starts_with() {
        let hex = "0123456789abcdef".repeat(4);
        let image = format!("[Image: source: /tmp/chasm/attachments/{hex}]");
        let paste = format!("[Pasted text: source: /tmp/chasm/attachments/{hex}]");
        let text = format!("{image}\n\n{image}\r\n{paste}\n\nlong\npaste\n\nfix it\n{image}");
        assert_eq!(
            without_leading_source_lines(&text),
            format!("long\npaste\n\nfix it\n{image}")
        );
        assert_eq!(without_leading_source_lines(&format!("\n{image}\n")), "");
        assert_eq!(without_leading_source_lines(&image), "");
        // What follows keeps its indentation.
        assert_eq!(
            without_leading_source_lines(&format!("{image}\n\n    code\n  more")),
            "    code\n  more"
        );
        for text in [
            " plain ".to_owned(),
            format!("why\n\n{image}"),
            format!("  {image}\nindented"),
            String::new(),
        ] {
            assert_eq!(without_leading_source_lines(&text), text);
        }
    }
}
