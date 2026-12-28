//! The HTML that Markdown files hold, read into blocks and spans.
//!
//! A README mixes tags with Markdown, and comrak hands them over in pieces:
//! `<details>` is one HTML block, the Markdown after it is ordinary blocks,
//! and `</details>` is another HTML block. [`Builder`] takes the children
//! of one Markdown container in order and matches tags across them.
//! [`Inline`] does the same for the tags inside one paragraph.
//!
//! Files are untrusted. Only the tags and attributes named here do
//! anything; other HTML elements vanish and leave their text, and a tag
//! whose name is no HTML element, such as `<name>`, is text. Open elements
//! nest at most [`MAX_DEPTH`] deep. What is left open is closed where its
//! container ends without taking the rest of the file with it.

use std::borrow::Cow;

use comrak::nodes::{AstNode, NodeValue, Sourcepos};

use crate::github::{Walk, heading_blocks, image_rows};
use crate::{
    Alignment, Block, Grid, GridCell, Length, List, ListItem, Picture, Span, SpanStyle, Table,
    push_span, quote,
};

/// How deep open elements nest. A tag that would go deeper only separates
/// the text around it.
const MAX_DEPTH: usize = 32;
/// The most columns of a table; cells past them join the last.
const MAX_COLUMNS: usize = 64;
/// An element left open keeps what follows it up to this many blocks.
/// With more, they follow it instead, so a stray tag at the top of a long
/// file doesn't make one block of the file.
const MAX_UNCLOSED: usize = 50;

/// The longest link kept, as each span of its text has a copy.
const MAX_LINK: usize = 2048;

/// Every HTML element, current and obsolete, in order.
const ELEMENTS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "applet",
    "area",
    "article",
    "aside",
    "audio",
    "b",
    "base",
    "basefont",
    "bdi",
    "bdo",
    "big",
    "blink",
    "blockquote",
    "body",
    "br",
    "button",
    "canvas",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "data",
    "datalist",
    "dd",
    "del",
    "details",
    "dfn",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "font",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "iframe",
    "img",
    "input",
    "ins",
    "kbd",
    "label",
    "legend",
    "li",
    "link",
    "main",
    "map",
    "mark",
    "marquee",
    "math",
    "menu",
    "meta",
    "meter",
    "nav",
    "nobr",
    "noframes",
    "noscript",
    "object",
    "ol",
    "optgroup",
    "option",
    "output",
    "p",
    "param",
    "picture",
    "plaintext",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "script",
    "search",
    "section",
    "select",
    "slot",
    "small",
    "source",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "svg",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "time",
    "title",
    "tr",
    "track",
    "tt",
    "u",
    "ul",
    "var",
    "video",
    "wbr",
    "xmp",
];

/// Elements whose contents are never shown.
const HIDDEN: &[&str] = &["iframe", "math", "script", "style", "svg", "template"];

/// Elements that start on a line of their own.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// The attributes read, whatever their element.
const ATTRIBUTES: &[&str] = &[
    "align", "alt", "class", "colspan", "height", "href", "lang", "media", "open", "src", "srcset",
    "start", "width",
];

fn is_element(name: &str) -> bool {
    ELEMENTS.binary_search(&name).is_ok()
}

fn is_block(name: &str) -> bool {
    BLOCKS.binary_search(&name).is_ok()
}

fn heading_level(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'h', n @ b'1'..=b'6'] => Some(n - b'0'),
        _ => None,
    }
}

/// An opening tag.
struct Tag<'a> {
    /// In lowercase.
    name: String,
    /// Those of [`ATTRIBUTES`] it has, as written.
    attributes: Vec<(&'static str, &'a str)>,
}

impl Tag<'_> {
    /// The value of attribute `name`, its character references decoded.
    fn get(&self, walk: &Walk, name: &str) -> Option<String> {
        let (_, value) = self.attributes.iter().find(|(n, _)| *n == name)?;
        Some(walk.decoded(value).trim().to_owned())
    }

    fn has(&self, name: &str) -> bool {
        self.attributes.iter().any(|(n, _)| *n == name)
    }

    fn align(&self, walk: &Walk) -> Option<Alignment> {
        match &*self.get(walk, "align")?.to_ascii_lowercase() {
            "left" => Some(Alignment::Left),
            "center" | "middle" => Some(Alignment::Center),
            "right" => Some(Alignment::Right),
            _ => None,
        }
    }

    /// The length attribute `name` gives: pixels or a percentage.
    fn length(&self, walk: &Walk, name: &str) -> Option<Length> {
        let value = self.get(walk, name)?;
        let digits = value.bytes().take_while(u8::is_ascii_digit).count();
        let n: u32 = value[..digits].parse().ok().filter(|n| *n > 0)?;
        // Past a fraction, which is dropped.
        let unit = value[digits..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
        match unit.trim() {
            "" | "px" => Some(Length::Pixels(n.min(10_000))),
            "%" => Some(Length::Percent(n.min(100) as u8)),
            _ => None,
        }
    }
}

/// What starts at a `<`, and its length.
enum Markup<'a> {
    Open(Tag<'a>, usize),
    /// A closing tag's name, in lowercase.
    Close(String, usize),
    /// A tag that is no element's, which is text.
    Unknown(usize),
    /// A comment, declaration or processing instruction.
    Nothing(usize),
    /// A comment with no end.
    OpenComment,
    /// No tag: the `<` is text.
    Text,
}

/// Reads what `s`, which starts with `<`, starts with.
fn markup(s: &str) -> Markup<'_> {
    let bytes = s.as_bytes();
    match bytes.get(1) {
        Some(b'!') if s.starts_with("<!--") => {
            // `<!-->` and `<!--->` are whole comments.
            if s.starts_with("<!-->") {
                return Markup::Nothing(5);
            }
            if s.starts_with("<!--->") {
                return Markup::Nothing(6);
            }
            match s[4..].find("-->") {
                Some(end) => Markup::Nothing(4 + end + 3),
                None => Markup::OpenComment,
            }
        }
        Some(b'!') if bytes.get(2).is_some_and(u8::is_ascii_alphabetic) => {
            (s.find('>')).map_or(Markup::Text, |end| Markup::Nothing(end + 1))
        }
        Some(b'?') => (s.find('>')).map_or(Markup::Text, |end| Markup::Nothing(end + 1)),
        Some(b'/') => {
            let Some(name) = tag_name(&s[2..]) else {
                return Markup::Text;
            };
            let at = 2 + name.len();
            let rest = s[at..].trim_start_matches(|c: char| c.is_ascii_whitespace());
            if !rest.starts_with('>') {
                return Markup::Text;
            }
            let len = s.len() - rest.len() + 1;
            let name = name.to_ascii_lowercase();
            match is_element(&name) {
                true => Markup::Close(name, len),
                false => Markup::Unknown(len),
            }
        }
        _ => open_tag(s).unwrap_or(Markup::Text),
    }
}

/// The name `s` starts with, if a tag's name can.
fn tag_name(s: &str) -> Option<&str> {
    let len = (s.bytes())
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .count();
    s.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        .then(|| &s[..len])
}

/// The opening tag `s`, which starts with `<`, starts with. Stops at a `<`
/// outside a quoted value, so text with many a `<` is read once.
fn open_tag(s: &str) -> Option<Markup<'_>> {
    let bytes = s.as_bytes();
    let name = tag_name(&s[1..])?;
    let mut at = 1 + name.len();
    if !matches!(bytes.get(at)?, b'>' | b'/') && !bytes[at].is_ascii_whitespace() {
        return None;
    }
    let skip = |at: &mut usize, more: &dyn Fn(u8) -> bool| {
        while bytes.get(*at).is_some_and(|b| more(*b)) {
            *at += 1;
        }
    };
    let mut attributes: Vec<(&'static str, &str)> = Vec::new();
    loop {
        skip(&mut at, &|b| b.is_ascii_whitespace() || b == b'/');
        if *bytes.get(at)? == b'>' {
            at += 1;
            break;
        }
        let start = at;
        skip(&mut at, &|b| {
            !b.is_ascii_whitespace() && !b"/>=<\"'".contains(&b)
        });
        let attribute = &s[start..at];
        if attribute.is_empty() || b"<\"'".contains(bytes.get(at)?) {
            return None;
        }
        let mut value = "";
        let mut after = at;
        skip(&mut after, &|b| b.is_ascii_whitespace());
        if bytes.get(after) == Some(&b'=') {
            at = after + 1;
            skip(&mut at, &|b| b.is_ascii_whitespace());
            match *bytes.get(at)? {
                quote @ (b'"' | b'\'') => {
                    let len = s[at + 1..].find(quote as char)?;
                    value = &s[at + 1..at + 1 + len];
                    at += len + 2;
                }
                _ => {
                    let start = at;
                    skip(&mut at, &|b| !b.is_ascii_whitespace() && b != b'>');
                    value = &s[start..at];
                }
            }
        }
        // The first of a name counts.
        if let Some(name) = (ATTRIBUTES.iter()).find(|n| attribute.eq_ignore_ascii_case(n))
            && !attributes.iter().any(|(n, _)| n == name)
        {
            attributes.push((name, value));
        }
    }
    let name = name.to_ascii_lowercase();
    Some(match is_element(&name) {
        true => Markup::Open(Tag { name, attributes }, at),
        false => Markup::Unknown(at),
    })
}

/// Where `needle` first is in `text`, in any case.
fn find_ignoring_case(text: &str, needle: &str) -> Option<usize> {
    (text.as_bytes().windows(needle.len())).position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The dark and light images a `<picture>` offers.
#[derive(Default)]
struct Sources {
    dark: Option<String>,
    light: Option<String>,
}

/// An inline element that is open.
#[derive(Clone)]
struct Open {
    name: String,
    style: SpanStyle,
    link: Option<String>,
}

/// The spans of a paragraph being read, and its open inline elements.
#[derive(Default)]
pub(crate) struct Inline {
    pub spans: Vec<Span>,
    open: Vec<Open>,
    sources: Option<Sources>,
    /// An element whose contents aren't shown, and the spans before it.
    hiding: Option<(String, Vec<Span>)>,
    /// How many of the same name are open in it.
    nested: usize,
    /// Block elements opened among the text.
    blocks: Vec<String>,
    /// Closing tags of block elements that opened before this text.
    closed: Vec<String>,
    /// Whether the text had tags, so its edges need trimming.
    tags: bool,
}

impl Inline {
    /// The style and link of text that has `style` and `link` of its own.
    pub fn look<'l>(
        &'l self,
        style: SpanStyle,
        link: Option<&'l str>,
    ) -> (SpanStyle, Option<&'l str>) {
        let style = self.open.iter().fold(style, |s, open| s.or(open.style));
        let around = || self.open.iter().rev().find_map(|open| open.link.as_deref());
        (style, link.or_else(around))
    }

    /// Adds `text` as it is.
    pub fn text(&mut self, text: &str, style: SpanStyle, link: Option<&str>) {
        let text = match self.tags && !style.code && self.at_line_start() {
            true => text.trim_start_matches(' '),
            false => text,
        };
        if self.open.is_empty() {
            return push_span(&mut self.spans, text, style, link);
        }
        let mut spans = std::mem::take(&mut self.spans);
        let (style, link) = self.look(style, link);
        push_span(&mut spans, text, style, link);
        self.spans = spans;
    }

    /// A line break in the source that shows as `text`: nothing after a
    /// `<br>`, which broke the line already.
    pub fn soft_break(&mut self, text: &str, style: SpanStyle, link: Option<&str>) {
        if !(self.tags && text == " " && self.at_line_start()) {
            self.text(text, style, link);
        }
    }

    /// Adds `text` with each run of spaces as one, and none at the start
    /// of a line.
    fn collapsed(&mut self, text: &str) {
        let mut out = String::with_capacity(text.len());
        let mut space = self.at_line_start()
            || (self.spans.last()).is_some_and(|s| s.image.is_none() && s.text.ends_with(' '));
        for c in text.chars() {
            if !c.is_ascii_whitespace() {
                out.push(c);
                space = false;
            } else if !space {
                out.push(' ');
                space = true;
            }
        }
        self.text(&out, SpanStyle::default(), None);
    }

    fn at_line_start(&self) -> bool {
        (self.spans.last()).is_none_or(|s| s.image.is_none() && s.text.ends_with('\n'))
    }

    /// Breaks the line.
    fn line_break(&mut self) {
        if let Some(last) = self.spans.last_mut()
            && last.image.is_none()
        {
            last.text.truncate(last.text.trim_end_matches(' ').len());
            if last.text.is_empty() {
                self.spans.pop();
            }
        }
        push_span(&mut self.spans, "\n", SpanStyle::default(), None);
    }

    /// Breaks the line unless at the start of one.
    fn boundary(&mut self) {
        if !self.at_line_start() {
            self.line_break();
        }
    }

    /// Adds the image at `url`, or its text where it is remote.
    pub fn image(
        &mut self,
        mut alt: Vec<Span>,
        url: &str,
        style: SpanStyle,
        link: Option<&str>,
        picture: Option<Box<Picture>>,
    ) {
        let remote = url.starts_with("//") || (url.contains("://") && !url.starts_with("file:///"));
        if !alt.is_empty() && remote {
            self.spans.append(&mut alt);
            return;
        }
        let text: String = alt.into_iter().map(|s| s.text).collect();
        self.spans.push(Span {
            text: if text.is_empty() {
                url.to_owned()
            } else {
                text
            },
            style,
            link: link.map(str::to_owned),
            image: Some(url.to_owned()),
            picture,
        });
    }

    /// The text that stands for the picture at `url` in a review comment,
    /// if it says something.
    pub fn alt(&mut self, alt: &str, url: &str, style: SpanStyle, link: Option<&str>) {
        // The space around a picture goes with it.
        self.tags = true;
        if let Some(says) = crate::review::picture_says(alt, url) {
            let (mut style, link) = self.look(style, link);
            let link = link.map(str::to_owned);
            // Those move a picture level with the text, which text is.
            (style.sub, style.sup) = (false, false);
            push_span(&mut self.spans, says, style, link.as_deref());
        }
    }

    /// An `<img>`.
    fn img(&mut self, walk: &Walk, tag: &Tag, style: SpanStyle, link: Option<&str>) {
        let alt = tag.get(walk, "alt").unwrap_or_default();
        let alt = alt.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        let url = tag.get(walk, "src").unwrap_or_default();
        if walk.review {
            return self.alt(&alt, &url, style, link);
        }
        if url.is_empty() {
            return self.text(&alt, style, link);
        }
        // Data is no name to show or go to.
        if url.starts_with("data:") {
            let alt = if alt.is_empty() { "image" } else { &alt };
            return self.text(alt, style, link);
        }
        let (style, link) = self.look(style, link);
        let link = link.unwrap_or(&url).to_owned();
        let sources = self.sources.take().unwrap_or_default();
        let picture = Picture {
            width: tag.length(walk, "width"),
            height: tag.length(walk, "height"),
            dark: sources.dark,
            light: sources.light,
        };
        let mut spans = Vec::new();
        push_span(&mut spans, &alt, style, Some(&link));
        let picture = (picture != Picture::default()).then(|| Box::new(picture));
        self.image(spans, &url, style, Some(&link), picture);
    }

    /// A `<source>` of a `<picture>`: its first image, if it is for a dark
    /// or a light page and is no remote one.
    fn source(&mut self, walk: &Walk, tag: &Tag) {
        let media = tag.get(walk, "media").unwrap_or_default();
        let media = media.to_ascii_lowercase();
        let Some(sources) = &mut self.sources else {
            return;
        };
        let Some((_, scheme)) = media.split_once("prefers-color-scheme") else {
            return;
        };
        let set = tag.get(walk, "srcset").unwrap_or_default();
        let url = set.split_ascii_whitespace().next().unwrap_or_default();
        let url = url.trim_end_matches(',');
        if url.is_empty() || url.contains("://") || url.starts_with("//") {
            return;
        }
        let scheme = scheme.trim_start_matches([':', ' ']);
        let slot = if scheme.starts_with("dark") {
            &mut sources.dark
        } else if scheme.starts_with("light") {
            &mut sources.light
        } else {
            return;
        };
        slot.get_or_insert_with(|| url.to_owned());
    }

    /// An opening tag. Whether it is an inline element's, which are all
    /// taken care of here.
    fn open(&mut self, walk: &Walk, tag: &Tag, style: SpanStyle, link: Option<&str>) -> bool {
        if is_block(&tag.name) {
            return false;
        }
        self.tags = true;
        let mut of = SpanStyle::default();
        let mut to = None;
        match &*tag.name {
            "br" => {
                self.line_break();
                return true;
            }
            "img" => {
                self.img(walk, tag, style, link);
                return true;
            }
            "picture" => {
                self.sources = Some(Sources::default());
                return true;
            }
            "source" => {
                self.source(walk, tag);
                return true;
            }
            "a" => to = (tag.get(walk, "href")).filter(|to| !to.is_empty() && to.len() <= MAX_LINK),
            "b" | "strong" => of.strong = true,
            "i" | "em" | "var" | "cite" | "dfn" => of.emph = true,
            "s" | "del" | "strike" => of.strike = true,
            "code" | "tt" | "samp" => of.code = true,
            "kbd" => of.kbd = true,
            "sub" => of.sub = true,
            "sup" => of.sup = true,
            _ => return true,
        }
        if self.open.len() < MAX_DEPTH {
            self.open.push(Open {
                name: tag.name.clone(),
                style: of,
                link: to,
            });
        }
        true
    }

    /// The closing tag of inline element `name`.
    fn close(&mut self, name: &str) {
        self.tags = true;
        match name {
            "picture" => self.sources = None,
            "br" => self.line_break(),
            _ => {
                if let Some(ix) = self.open.iter().rposition(|open| open.name == name) {
                    self.open.remove(ix);
                }
            }
        }
    }

    /// A tag among a paragraph's text, `raw`. Block elements only break
    /// the line there.
    pub fn tag(&mut self, walk: &Walk, raw: &str, style: SpanStyle, link: Option<&str>) {
        self.tags = true;
        match markup(raw) {
            Markup::Close(name, _) => {
                if self.nested > 0 && self.is_hiding(&name) {
                    self.nested -= 1;
                } else if let Some((_, before)) = self.hiding.take_if(|(hiding, _)| *hiding == name)
                {
                    self.spans = before;
                } else if self.hiding.is_some() {
                    // What is hidden opens and closes nothing around it.
                } else if !is_block(&name) {
                    self.close(&name);
                } else {
                    match self.blocks.iter().rposition(|open| *open == name) {
                        Some(ix) => {
                            self.blocks.truncate(ix);
                            self.open.retain(|open| open.name != name);
                            self.boundary();
                        }
                        None if self.closed.len() < MAX_DEPTH => self.closed.push(name),
                        None => {}
                    }
                }
            }
            Markup::Open(tag, _) => {
                let dropped = walk.drop_details && tag.name == "details";
                if self.hiding.is_some() {
                    if dropped && self.is_hiding(&tag.name) {
                        self.nested += 1;
                    }
                } else if HIDDEN.contains(&&*tag.name) || dropped {
                    if dropped {
                        self.boundary();
                    }
                    self.hiding = Some((tag.name, std::mem::take(&mut self.spans)));
                } else if !self.open(walk, &tag, style, link) {
                    self.boundary();
                    if tag.name == "li" {
                        self.text("• ", style, None);
                    }
                    // Under it is what it sums up.
                    if tag.name == "summary" && walk.review && self.open.len() < MAX_DEPTH {
                        self.open.push(Open {
                            name: tag.name.clone(),
                            style: SpanStyle {
                                strong: true,
                                ..SpanStyle::default()
                            },
                            link: None,
                        });
                    }
                    if tag.name != "hr" && self.blocks.len() < MAX_DEPTH {
                        self.blocks.push(tag.name);
                    }
                }
            }
            Markup::Nothing(_) => {}
            _ => self.text(raw, style, link),
        }
    }

    fn is_hiding(&self, name: &str) -> bool {
        (self.hiding.as_ref()).is_some_and(|(hiding, _)| hiding == name)
    }

    /// The spans read. Text around tags loses the space at its edges.
    pub fn into_spans(mut self) -> Vec<Span> {
        // Never closed, so not hidden.
        if let Some((_, mut before)) = self.hiding.take() {
            before.append(&mut self.spans);
            self.spans = before;
        }
        if self.tags {
            trim(&mut self.spans);
        }
        self.spans
    }
}

/// Takes the space off both ends of `spans`.
pub(crate) fn trim(spans: &mut Vec<Span>) {
    const SPACE: [char; 2] = [' ', '\n'];
    while let Some(last) = spans.last_mut().filter(|s| s.image.is_none()) {
        last.text.truncate(last.text.trim_end_matches(SPACE).len());
        if !last.text.is_empty() {
            break;
        }
        spans.pop();
    }
    let blank = (spans.iter())
        .take_while(|s| s.image.is_none() && s.text.trim_start_matches(SPACE).is_empty())
        .count();
    spans.drain(..blank);
    if let Some(first) = spans.first_mut().filter(|s| s.image.is_none()) {
        let space = first.text.len() - first.text.trim_start_matches(SPACE).len();
        first.text.drain(..space);
    }
}

/// Blocks, each with the line of the source it starts on.
type Lines = Vec<(u32, Block)>;

fn unlined(blocks: Lines) -> Vec<Block> {
    blocks.into_iter().map(|(_, block)| block).collect()
}

struct Cell {
    header: bool,
    align: Alignment,
    width: Option<Length>,
    span: u16,
}

/// What an open block element is to become.
enum Kind {
    /// Nothing of its own: it aligns and separates what is in it.
    Plain,
    Heading(u8),
    Quote,
    Details {
        open: bool,
        summary: Option<Vec<Span>>,
    },
    Summary,
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Item,
    Table(Vec<Vec<(Cell, Vec<Block>)>>),
    Row(Vec<(Cell, Vec<Block>)>),
    Cell(Cell),
    Pre {
        lang: Option<String>,
        text: String,
    },
}

/// An open block element.
struct Frame {
    name: String,
    kind: Kind,
    line: u32,
    /// What is in it. In a list or table, what is in none of its items or
    /// cells, which comes before it.
    blocks: Lines,
    /// The alignment around it, and the one it starts with.
    around: Alignment,
    base: Alignment,
    /// How many inline elements were open around it.
    open: usize,
}

impl Frame {
    /// Whether blocks go in it, rather than in what is around it.
    fn holds(&self) -> bool {
        matches!(
            self.kind,
            Kind::Quote
                | Kind::Details { .. }
                | Kind::Item
                | Kind::Cell(_)
                | Kind::List { .. }
                | Kind::Table(_)
        )
    }
}

/// What is left of a Markdown container after a tag in it closed an
/// element around it, such as a `</td>` indented as far as the list above
/// it. It goes on in what is around that element.
pub(crate) struct Rest {
    html: String,
    line: u32,
    /// Where the block with the tag starts, which the container's other
    /// blocks follow.
    after: Sourcepos,
}

/// Reads the children of one Markdown container into blocks.
pub(crate) struct Builder<'w, 's> {
    walk: &'w Walk<'s>,
    frames: Vec<Frame>,
    out: Lines,
    inline: Inline,
    /// The line the text in `inline` starts on.
    line: u32,
    align: Alignment,
    /// How deep the container is in HTML elements.
    depth: usize,
    /// The ends looked for that the rest of the container doesn't have.
    endless: Vec<String>,
}

impl<'w, 's> Builder<'w, 's> {
    /// The blocks of `parent`'s children.
    pub fn read<'a>(walk: &'w Walk<'s>, parent: &'a AstNode<'a>) -> Lines {
        let depth = walk.open.borrow().len();
        let mut builder = Builder {
            walk,
            frames: Vec::new(),
            out: Vec::new(),
            inline: Inline::default(),
            line: 1,
            align: Alignment::None,
            depth,
            endless: Vec::new(),
        };
        let last = parent.data().sourcepos.end.line;
        // After a tag took the rest out of a container beside this one,
        // such as the list item before, this one is read whole.
        let taken = walk.rest.take();
        let whole = walk.whole.replace(walk.whole.get() || taken.is_some());
        builder.nodes(parent.children(), last);
        walk.whole.set(whole);
        if taken.is_some() {
            walk.rest.replace(taken);
        }
        builder.finish()
    }

    /// Reads `nodes`, siblings in a container that ends on line `last`.
    /// Stops where the rest of them isn't in this container.
    fn nodes<'a>(&mut self, nodes: impl Iterator<Item = &'a AstNode<'a>>, last: usize) {
        let walk = self.walk;
        // The line that closes what is being skipped.
        let mut skip_to = 0;
        for node in nodes {
            let position = node.data().sourcepos;
            let line = position.start.line.max(1) as u32;
            if position.start.line <= skip_to {
                continue;
            }
            let data = node.data();
            match &data.value {
                NodeValue::HtmlBlock(html) => {
                    if let Some(end) = self.html(&html.literal, line, position, last) {
                        skip_to = end;
                    }
                }
                NodeValue::Paragraph => self.paragraph(node, line),
                NodeValue::Heading(heading) => self.heading(node, heading.level, line),
                _ => {
                    self.leave_text();
                    self.flush();
                    self.close_paragraph();
                    self.block(node, line);
                }
            }
            if walk.rest.borrow().is_some() {
                return;
            }
        }
    }

    /// A Markdown block that isn't text alone.
    fn block<'a>(&mut self, node: &'a AstNode<'a>, line: u32) {
        let walk = self.walk;
        let around = walk.open.borrow().len();
        (walk.open.borrow_mut()).extend(self.frames.iter().map(|f| f.name.clone()));
        let block = walk.block(node);
        walk.open.borrow_mut().truncate(around);
        if let Some(block) = block {
            self.push(line, block);
        }
        let Some(rest) = walk.rest.take() else {
            return;
        };
        let last = node.data().sourcepos.end.line;
        self.html(&rest.html, rest.line, rest.after, last);
        let from = node.descendants().find(|n| {
            let data = n.data();
            data.sourcepos == rest.after
                && matches!(data.value, NodeValue::HtmlBlock(_) | NodeValue::Paragraph)
        });
        if let Some(from) = from
            && walk.rest.borrow().is_none()
        {
            self.nodes(from.following_siblings().skip(1), last);
        }
    }

    /// Whether the closing tag of `name` closes an element around this
    /// container rather than one in it.
    fn closes_around(&self, name: &str) -> bool {
        !self.walk.whole.get()
            && !self.frames.iter().any(|f| f.name == name)
            && self.walk.open.borrow().iter().any(|open| open == name)
    }

    /// The innermost element that holds blocks.
    fn holder(&self) -> Option<usize> {
        self.frames.iter().rposition(Frame::holds)
    }

    /// Adds `blocks` to the innermost element that holds blocks. Between a
    /// list's items, they go on the last one.
    fn add(&mut self, blocks: Lines) {
        let Some(ix) = self.holder() else {
            return self.out.extend(blocks);
        };
        let frame = &mut self.frames[ix];
        match &mut frame.kind {
            Kind::List { items, .. } if !items.is_empty() => {
                (items.last_mut().unwrap()).extend(unlined(blocks));
            }
            _ => frame.blocks.extend(blocks),
        }
    }

    /// Adds `block`, aligned if what holds it isn't aligned the same.
    fn push(&mut self, line: u32, block: Block) {
        let base = (self.holder()).map_or(Alignment::None, |ix| self.frames[ix].base);
        let text = !matches!(block, Block::Rule | Block::Code { .. } | Block::Html(_));
        let block = if self.align != base && text {
            Block::Aligned {
                align: self.align,
                block: Box::new(block),
            }
        } else {
            block
        };
        match self.holder() {
            None => self.out.push((line, block)),
            Some(_) => self.add(vec![(line, block)]),
        }
    }

    fn push_paragraph(&mut self, line: u32, spans: Vec<Span>) {
        if spans.iter().all(|s| s.image.is_none()) {
            return self.push(line, Block::Paragraph(spans));
        }
        for block in image_rows(spans) {
            self.push(line, block);
        }
    }

    /// Whether the text read goes in a heading or summary, which hold no
    /// blocks.
    fn in_line(&self) -> bool {
        (self.frames.last()).is_some_and(|f| matches!(f.kind, Kind::Heading(_) | Kind::Summary))
    }

    /// Ends the paragraph being read.
    fn flush(&mut self) {
        if self.in_line() {
            return self.inline.boundary();
        }
        let mut spans = std::mem::take(&mut self.inline.spans);
        trim(&mut spans);
        if !spans.is_empty() {
            self.push_paragraph(self.line, spans);
        }
    }

    /// Closes an open heading, summary or preformatted text, ahead of a
    /// block that can't be in one.
    fn leave_text(&mut self) {
        while self.in_line()
            || matches!(self.frames.last(), Some(f) if matches!(f.kind, Kind::Pre { .. }))
        {
            self.pop();
        }
    }

    /// The spans of `node`, a Markdown paragraph's or heading's, inside
    /// the inline elements open around it, and the block elements closed
    /// in it.
    fn spans<'a>(&self, node: &'a AstNode<'a>) -> (Vec<Span>, bool, Vec<String>) {
        let mut inline = Inline {
            open: self.inline.open.clone(),
            ..Inline::default()
        };
        (self.walk).collect_spans(node, SpanStyle::default(), None, &mut inline);
        let closed = std::mem::take(&mut inline.closed);
        let tags = inline.tags;
        (inline.into_spans(), tags, closed)
    }

    /// A Markdown paragraph.
    fn paragraph<'a>(&mut self, node: &'a AstNode<'a>, line: u32) {
        let (spans, tags, closed) = self.spans(node);
        if let Some(Frame {
            kind: Kind::Pre { text, .. },
            ..
        }) = self.frames.last_mut()
        {
            text.push('\n');
            spans.iter().for_each(|s| text.push_str(&s.text));
        } else if self.in_line() {
            self.inline.boundary();
            self.inline.spans.extend(spans);
        } else {
            self.flush();
            self.close_paragraph();
            if !(tags && spans.is_empty()) {
                self.push_paragraph(line, spans);
            }
        }
        self.close_all(closed, node, line);
    }

    /// Closes the elements `closed`, whose closing tags were in `node`.
    fn close_all<'a>(&mut self, closed: Vec<String>, node: &'a AstNode<'a>, line: u32) {
        for (ix, name) in closed.iter().enumerate() {
            if self.closes_around(name) {
                let html = closed[ix..].iter().map(|name| format!("</{name}>"));
                self.walk.rest.replace(Some(Rest {
                    html: html.collect(),
                    line,
                    after: node.data().sourcepos,
                }));
                return;
            }
            self.close(name);
        }
    }

    /// A Markdown heading.
    fn heading<'a>(&mut self, node: &'a AstNode<'a>, level: u8, line: u32) {
        if self.in_line() {
            return self.paragraph(node, line);
        }
        self.leave_text();
        self.flush();
        self.close_paragraph();
        let (spans, _, closed) = self.spans(node);
        for block in heading_blocks(level, spans) {
            self.push(line, block);
        }
        self.close_all(closed, node, line);
    }

    /// Reads `html` from line `line` on, of the HTML block at `position`, in
    /// a container that ends on line `last`. Where it opens something whose
    /// contents are hidden and that closes in a later block, returns the
    /// line it closes on.
    fn html(&mut self, html: &str, line: u32, position: Sourcepos, last: usize) -> Option<usize> {
        // Words a blank line apart are read apart. Images are side by side.
        if self.inline.spans.iter().all(|s| s.image.is_none()) {
            self.flush();
        }
        let mut at = 0;
        let (mut line, mut counted) = (line, 0);
        // Past it, no tag can end.
        let tags_end = html.rfind('>').map_or(0, |ix| ix + 1);
        while at < html.len() {
            let start = if at < tags_end { "<" } else { "<!--" };
            let next = html[at..].find(start).map_or(html.len(), |ix| at + ix);
            if next > at {
                let text = &html[at..next];
                let blank = text.len() - text.trim_start().len();
                line += newlines(&html[counted..at + blank]);
                counted = at + blank;
                self.text(text, line);
                at = next;
                continue;
            }
            line += newlines(&html[counted..at]);
            counted = at;
            let rest = &html[at..];
            let (hidden, ending) = match markup(rest) {
                Markup::Nothing(len) => {
                    at += len;
                    continue;
                }
                Markup::Unknown(len) => {
                    self.text(&rest[..len], line);
                    at += len;
                    continue;
                }
                Markup::Text => {
                    self.text("<", line);
                    at += 1;
                    continue;
                }
                Markup::Close(name, _) if self.closes_around(&name) => {
                    self.walk.rest.replace(Some(Rest {
                        html: rest.to_owned(),
                        line,
                        after: position,
                    }));
                    return None;
                }
                Markup::Close(name, len) => {
                    self.close(&name);
                    at += len;
                    continue;
                }
                Markup::Open(tag, len) => {
                    at += len;
                    if !HIDDEN.contains(&&*tag.name) {
                        self.open(&tag, line);
                        continue;
                    }
                    (len, format!("</{}", tag.name))
                }
                Markup::OpenComment => (4, "-->".to_owned()),
            };
            // Hidden through its end, here or in a later block.
            if let Some(ix) = find_ignoring_case(&rest[hidden..], &ending) {
                let close = &rest[hidden + ix..];
                at = html.len() - close.len() + close.find('>').map_or(close.len(), |ix| ix + 1);
                continue;
            }
            if let Some(line) = self.end_of(&ending, position.end.line, last) {
                return Some(line);
            }
            // As on GitHub, the rest of a review comment is in it.
            if self.walk.review && ending == "-->" {
                return Some(last);
            }
            // It has no end: what follows shows as written.
            self.leave_text();
            self.flush();
            self.push(line, Block::Html(rest.trim_end().to_owned()));
            return None;
        }
        None
    }

    /// The line after `line` and up to `last` that has `ending`.
    fn end_of(&mut self, ending: &str, line: usize, last: usize) -> Option<usize> {
        if self.endless.iter().any(|e| e == ending) {
            return None;
        }
        let lines = &self.walk.lines;
        let start = lines.get(line).copied().unwrap_or(self.walk.source.len());
        let end = lines.get(last).copied().unwrap_or(self.walk.source.len());
        let found = (self.walk.source.get(start..end))
            .and_then(|text| find_ignoring_case(text, ending))
            .map(|ix| lines.partition_point(|l| *l <= start + ix));
        if found.is_none() {
            self.endless.push(ending.to_owned());
        }
        found
    }

    /// Text in an HTML block.
    fn text(&mut self, text: &str, line: u32) {
        let text = &*match text.contains('&') {
            true => Cow::Owned(self.walk.decoded(text)),
            false => Cow::Borrowed(text),
        };
        if let Some(Frame {
            kind: Kind::Pre { text: pre, .. },
            ..
        }) = self.frames.last_mut()
        {
            return pre.push_str(text);
        }
        if self.inline.spans.is_empty() {
            self.line = line;
        }
        self.inline.collapsed(text);
    }

    /// An opening tag in an HTML block.
    fn open(&mut self, tag: &Tag, line: u32) {
        if let Some(Frame {
            kind: Kind::Pre { text, lang },
            ..
        }) = self.frames.last_mut()
        {
            match &*tag.name {
                "br" => text.push('\n'),
                "img" => {
                    let alt = tag.get(self.walk, "alt").unwrap_or_default();
                    let url = tag.get(self.walk, "src").unwrap_or_default();
                    match self.walk.review {
                        true => {
                            text.push_str(crate::review::picture_says(&alt, &url).unwrap_or(""))
                        }
                        false => text.push_str(&alt),
                    }
                }
                "code" if lang.is_none() => *lang = language(self.walk, tag),
                _ => {}
            }
            return;
        }
        if self.inline.spans.is_empty() {
            self.line = line;
        }
        if self.inline.open(self.walk, tag, SpanStyle::default(), None) {
            return;
        }
        self.flush();
        if self.in_line() {
            // A heading in a summary is still set apart from its text.
            if heading_level(&tag.name).is_some() {
                self.inline.open.push(Open {
                    name: tag.name.clone(),
                    style: SpanStyle {
                        strong: true,
                        ..SpanStyle::default()
                    },
                    link: None,
                });
            }
            return;
        }
        self.close_paragraph();
        let walk = self.walk;
        let kind = match &*tag.name {
            "hr" => return self.push(line, Block::Rule),
            "blockquote" => Kind::Quote,
            "details" => Kind::Details {
                open: tag.has("open"),
                summary: None,
            },
            "summary" => match self.holder().map(|ix| &self.frames[ix].kind) {
                Some(Kind::Details { summary: None, .. }) => Kind::Summary,
                _ => Kind::Plain,
            },
            "ul" | "menu" | "dir" => Kind::List {
                start: None,
                items: Vec::new(),
            },
            "ol" => Kind::List {
                start: Some(
                    (tag.get(walk, "start"))
                        .and_then(|n| n.parse().ok())
                        .map_or(1, |n: u32| n.into()),
                ),
                items: Vec::new(),
            },
            "li" => match self.within(|k| matches!(k, Kind::List { .. })) {
                Some(list) => {
                    self.pop_to(list + 1);
                    Kind::Item
                }
                None => Kind::Plain,
            },
            "table" => Kind::Table(Vec::new()),
            "tr" => match self.within(|k| matches!(k, Kind::Table(_))) {
                Some(table) => {
                    self.pop_to(table + 1);
                    Kind::Row(Vec::new())
                }
                None => Kind::Plain,
            },
            "td" | "th" => match self.within(|k| matches!(k, Kind::Table(_))) {
                Some(table) => {
                    let row = matches!(
                        self.frames.get(table + 1).map(|f| &f.kind),
                        Some(Kind::Row(_))
                    );
                    self.pop_to(table + 1 + usize::from(row));
                    if !row {
                        self.enter("tr", Kind::Row(Vec::new()), line, None);
                    }
                    let header = tag.name == "th";
                    let align = (tag.align(walk)).or(header.then_some(Alignment::Center));
                    let span = tag.get(walk, "colspan").and_then(|n| n.parse().ok());
                    let cell = Kind::Cell(Cell {
                        header,
                        align: align.unwrap_or(self.align),
                        width: tag.length(walk, "width"),
                        span: span.unwrap_or(1).clamp(1, MAX_COLUMNS as u16),
                    });
                    return self.enter(&tag.name, cell, line, align);
                }
                None => Kind::Plain,
            },
            "pre" => Kind::Pre {
                lang: language(walk, tag),
                text: String::new(),
            },
            name => match heading_level(name) {
                Some(level) => Kind::Heading(level),
                None => Kind::Plain,
            },
        };
        // A table's own alignment places it, not the text in it.
        let align = tag.align(walk).filter(|_| tag.name != "table");
        self.enter(&tag.name, kind, line, align);
    }

    /// The innermost open list or table, whichever `kind` picks, unless
    /// a table's cell or another such element is between.
    fn within(&self, kind: impl Fn(&Kind) -> bool) -> Option<usize> {
        let ix = self.frames.iter().rposition(|f| kind(&f.kind))?;
        let table = matches!(self.frames[ix].kind, Kind::Table(_));
        let inner = self.frames[ix + 1..].iter();
        let barred = (inner.clone()).any(|f| matches!(f.kind, Kind::Cell(_)) && !table);
        (!barred).then_some(ix)
    }

    /// Opens an element, if not too deep.
    fn enter(&mut self, name: &str, kind: Kind, line: u32, align: Option<Alignment>) {
        if self.depth + self.frames.len() >= MAX_DEPTH {
            return;
        }
        let around = self.align;
        self.align = align.unwrap_or(around);
        let base = match kind {
            // A list or table is itself aligned by what is around it.
            Kind::Cell(_) => self.align,
            _ => around,
        };
        self.frames.push(Frame {
            name: name.to_owned(),
            kind,
            line,
            blocks: Vec::new(),
            around,
            base,
            open: self.inline.open.len(),
        });
    }

    /// A closing tag. One that closes nothing open still ends the
    /// paragraph.
    fn close(&mut self, name: &str) {
        let pre = matches!(self.frames.last(), Some(f) if matches!(f.kind, Kind::Pre { .. }));
        if pre && name != "pre" {
            return;
        }
        if !is_block(name) {
            return self.inline.close(name);
        }
        let table = matches!(name, "table" | "tr" | "td" | "th");
        let heading = heading_level(name).is_some();
        let mut found = None;
        for (ix, frame) in self.frames.iter().enumerate().rev() {
            if frame.name == name || (heading && matches!(frame.kind, Kind::Heading(_))) {
                found = Some(ix);
                break;
            }
            // What is open around a table isn't closed from inside it,
            // nor an outer list's item from an inner list.
            let bar = match frame.kind {
                Kind::Table(_) => true,
                Kind::Cell(_) => !table,
                Kind::List { .. } => name == "li",
                _ => false,
            };
            if bar {
                break;
            }
        }
        match found {
            Some(ix) => self.pop_to(ix),
            None => {
                if heading && self.in_line() {
                    self.inline.close(name);
                }
                if !pre {
                    self.flush();
                }
            }
        }
    }

    /// Ends an open `<p>`, as any block does.
    fn close_paragraph(&mut self) {
        let holder = self.holder().map_or(0, |ix| ix + 1);
        if let Some(ix) = self.frames[holder..].iter().rposition(|f| f.name == "p") {
            self.pop_to(holder + ix);
        }
    }

    /// Closes the innermost elements until `len` are open.
    fn pop_to(&mut self, len: usize) {
        while self.frames.len() > len {
            self.pop();
        }
    }

    /// Closes the innermost element, adding what it is to what is around
    /// it.
    fn pop(&mut self) {
        if !self.in_line() {
            self.flush();
        }
        let Some(frame) = self.frames.pop() else {
            return;
        };
        self.inline.open.truncate(frame.open);
        let align = std::mem::replace(&mut self.align, frame.around);
        let (line, blocks) = (frame.line, frame.blocks);
        match frame.kind {
            Kind::Plain => {}
            Kind::Heading(level) => {
                let mut spans = std::mem::take(&mut self.inline.spans);
                trim(&mut spans);
                self.align = align;
                if !spans.is_empty() {
                    for block in heading_blocks(level, spans) {
                        self.push(line, block);
                    }
                }
                self.align = frame.around;
            }
            Kind::Summary => {
                let mut spans = std::mem::take(&mut self.inline.spans);
                trim(&mut spans);
                if let Some(ix) = self.holder()
                    && let Kind::Details { summary, .. } = &mut self.frames[ix].kind
                {
                    *summary = Some(spans);
                }
            }
            Kind::Quote => {
                let blocks = unlined(blocks);
                if !blocks.is_empty() {
                    let source = quote::text(&blocks);
                    self.push(line, Block::Quote { blocks, source });
                }
            }
            Kind::Details { open, summary } => {
                let block = Block::Details {
                    open,
                    summary: summary_spans(summary),
                    blocks: unlined(blocks),
                };
                self.push(line, block);
            }
            Kind::Item => {
                if let Some(Frame {
                    kind: Kind::List { items, .. },
                    ..
                }) = self.frames.last_mut()
                {
                    items.push(unlined(blocks));
                }
            }
            Kind::List { start, items } => {
                self.add(blocks);
                if !items.is_empty() {
                    self.push(line, list(start, items));
                }
            }
            Kind::Cell(cell) => {
                if let Some(Frame {
                    kind: Kind::Row(cells),
                    ..
                }) = self.frames.last_mut()
                {
                    cells.push((cell, unlined(blocks)));
                }
            }
            Kind::Row(cells) => {
                if let Some(Frame {
                    kind: Kind::Table(rows),
                    ..
                }) = self.frames.last_mut()
                    && !cells.is_empty()
                {
                    rows.push(cells);
                }
            }
            Kind::Table(rows) => {
                self.add(blocks);
                if let Some(table) = table(rows) {
                    self.push(line, table);
                }
            }
            Kind::Pre { lang, text } => {
                let text = text.strip_prefix('\n').unwrap_or(&text).trim_end();
                if !text.is_empty() {
                    let block = Block::Code {
                        lang,
                        filename: None,
                        text: text.to_owned(),
                        trailing_blank_lines: String::new(),
                        closed: true,
                    };
                    self.push(line, block);
                }
            }
        }
    }

    /// Closes what was left open and returns the blocks. A `<details>`
    /// that never closes hides nothing: what is in it follows its summary,
    /// as does what is in another element with more than
    /// [`MAX_UNCLOSED`] blocks.
    fn finish(mut self) -> Lines {
        self.leave_text();
        self.flush();
        // Blocks to come after the element they were in.
        let mut after = Lines::new();
        while let Some(frame) = self.frames.last_mut() {
            let line = frame.line;
            match &mut frame.kind {
                Kind::Details { summary, .. } => {
                    let mut spans = summary_spans(summary.take());
                    spans.iter_mut().for_each(|s| s.style.strong = true);
                    let mut blocks = std::mem::take(&mut frame.blocks);
                    self.align = frame.around;
                    self.frames.pop();
                    self.push_paragraph(line, spans);
                    blocks.append(&mut after);
                    self.add(blocks);
                    continue;
                }
                Kind::Quote | Kind::Item | Kind::Cell(_)
                    if frame.blocks.len() + after.len() > MAX_UNCLOSED =>
                {
                    let mut blocks = std::mem::take(&mut frame.blocks);
                    blocks.append(&mut after);
                    after = blocks;
                }
                _ => {}
            }
            self.pop();
            let inside = (self.frames.last()).is_some_and(|f| {
                matches!(f.kind, Kind::List { .. } | Kind::Table(_) | Kind::Row(_))
            });
            if !inside {
                self.add(std::mem::take(&mut after));
            }
        }
        // What came before a table or list may be from a later line.
        let mut line = 1;
        for (at, _) in &mut self.out {
            line = line.max(*at);
            *at = line;
        }
        self.out
    }
}

fn newlines(text: &str) -> u32 {
    text.bytes().filter(|b| *b == b'\n').count() as u32
}

/// The language a `<pre>` or its `<code>` names, as GitHub reads them.
fn language(walk: &Walk, tag: &Tag) -> Option<String> {
    let class = tag.get(walk, "class").unwrap_or_default();
    let of_class = (class.split_ascii_whitespace()).find_map(|c| c.strip_prefix("language-"));
    (tag.get(walk, "lang"))
        .or_else(|| of_class.map(str::to_owned))
        .filter(|lang| !lang.is_empty())
}

/// A `<details>`'s summary, or what browsers show for one without.
fn summary_spans(summary: Option<Vec<Span>>) -> Vec<Span> {
    let mut spans = summary.unwrap_or_default();
    if spans.is_empty() {
        push_span(&mut spans, "Details", SpanStyle::default(), None);
    }
    spans
}

fn list(start: Option<u64>, items: Vec<Vec<Block>>) -> Block {
    let texts = |item: &Vec<Block>| {
        (item.iter())
            .filter(|b| !matches!(b, Block::List(_)))
            .count()
    };
    Block::List(List {
        start,
        tight: items.iter().all(|item| texts(item) <= 1),
        items: (items.into_iter())
            .map(|blocks| ListItem { task: None, blocks })
            .collect(),
    })
}

/// The table of `rows`: a [`Table`] where it has a header and one line of
/// inline content a cell, as Markdown's do, else a [`Grid`].
fn table(rows: Vec<Vec<(Cell, Vec<Block>)>>) -> Option<Block> {
    let mut rows: Vec<Vec<(Cell, Vec<Block>)>> = (rows.into_iter())
        .map(|row| {
            let mut out: Vec<(Cell, Vec<Block>)> = Vec::new();
            let mut columns = 0;
            for (mut cell, blocks) in row {
                let left = MAX_COLUMNS - columns;
                match out.last_mut() {
                    Some((_, last)) if left == 0 => last.extend(blocks),
                    _ => {
                        cell.span = cell.span.min(left as u16);
                        columns += cell.span as usize;
                        out.push((cell, blocks));
                    }
                }
            }
            out
        })
        .collect();
    let width = |row: &Vec<(Cell, Vec<Block>)>| row.iter().map(|(c, _)| c.span as usize).sum();
    let count: usize = rows.iter().map(width).max()?;
    let mut widths = vec![None; count];
    for row in &rows {
        let mut column = 0;
        for (cell, _) in row {
            if cell.span == 1 && widths[column].is_none() {
                widths[column] = cell.width;
            }
            column += cell.span as usize;
        }
    }
    let plain = |(ix, row): (usize, &Vec<(Cell, Vec<Block>)>)| {
        row.len() == count
            && row.iter().all(|(cell, blocks)| {
                cell.header == (ix == 0)
                    && match &blocks[..] {
                        [] => true,
                        [Block::Paragraph(spans)] => spans.iter().all(|s| s.image.is_none()),
                        _ => false,
                    }
            })
    };
    if rows.len() > 1 && widths.iter().all(Option::is_none) && rows.iter().enumerate().all(plain) {
        // A column is aligned as its first cell below the header is.
        let alignments = rows[1].iter().map(|(cell, _)| cell.align).collect();
        let mut rows = rows.into_iter().map(|row| {
            (row.into_iter())
                .map(|(_, mut blocks)| match blocks.pop() {
                    Some(Block::Paragraph(spans)) => spans,
                    _ => Vec::new(),
                })
                .collect()
        });
        return Some(Block::Table(Table {
            alignments,
            header: rows.next()?,
            rows: rows.collect(),
        }));
    }
    // The last cell of a short row reaches the edge as an empty one would.
    for row in &mut rows {
        let left = count - width(row);
        if left > 0 {
            let cell = Cell {
                header: false,
                align: Alignment::None,
                width: None,
                span: left as u16,
            };
            row.push((cell, Vec::new()));
        }
    }
    Some(Block::Grid(Grid {
        widths,
        rows: (rows.into_iter())
            .map(|row| {
                (row.into_iter())
                    .map(|(cell, blocks)| GridCell {
                        header: cell.header,
                        align: cell.align,
                        span: cell.span,
                        blocks,
                    })
                    .collect()
            })
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_lists_are_in_order() {
        for list in [ELEMENTS, BLOCKS, HIDDEN, ATTRIBUTES] {
            assert!(list.is_sorted(), "{list:?}");
        }
        for name in BLOCKS.iter().chain(HIDDEN) {
            assert!(is_element(name), "{name}");
        }
    }
}
