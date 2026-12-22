//! Fenced code blocks, and how one in a markdown draft reads in a reply.
//!
//! An agent often puts a draft in a ` ```markdown ` block with code blocks
//! of its own inside, fenced by as many backticks. CommonMark ends the draft
//! at the first inner closing fence. In a reply, a fence with an info string
//! inside a `markdown` or `md` block instead opens a block nested in it,
//! which the next bare fence closes. Only a markdown block nests others, and
//! one that never closes this way reads as CommonMark has it.
//!
//! [`nested`] is that rule. [`lengthen`] applies it to a text by making the
//! draft's own fences longer than any inside, so that a CommonMark parser
//! reads the draft whole.

use std::borrow::Cow;

use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, Options, parse_document};

const SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// A fence that opens a code block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    ch: u8,
    len: usize,
    info: bool,
    markdown: bool,
}

impl Fence {
    /// The fence `line`, without its indentation, opens a block with.
    pub fn opened_by(line: &str) -> Option<Self> {
        let (ch, len) = run(line)?;
        let info = line[len..].trim_matches(SPACE);
        // A backtick fence's info string has no backticks.
        if len < 3 || (ch == b'`' && info.contains('`')) {
            return None;
        }
        let lang = info.split_whitespace().next().unwrap_or("");
        Some(Self {
            ch,
            len,
            info: !info.is_empty(),
            markdown: lang.eq_ignore_ascii_case("markdown") || lang.eq_ignore_ascii_case("md"),
        })
    }

    /// Whether it opens a markdown block, which others can nest in.
    pub fn is_markdown(&self) -> bool {
        self.markdown
    }

    fn closed_by(&self, line: &str) -> bool {
        run(line).is_some_and(|(ch, len)| {
            ch == self.ch && len >= self.len && line[len..].trim_matches(SPACE).is_empty()
        })
    }
}

/// The fence character `line` starts with and how many of it in a row.
fn run(line: &str) -> Option<(u8, usize)> {
    let ch = *line.as_bytes().first()?;
    let len = line.bytes().take_while(|b| *b == ch).count();
    matches!(ch, b'`' | b'~').then_some((ch, len))
}

/// An open code block, read line by line.
pub struct OpenBlock {
    /// The block's fence, then those of the blocks open inside it.
    fences: Vec<Fence>,
    nests: bool,
    /// A fence that CommonMark ends the block at closed one inside it.
    differs: bool,
}

impl OpenBlock {
    /// The block `fence` opens, with others nested in it if `nests`.
    pub fn new(fence: Fence, nests: bool) -> Self {
        Self {
            fences: vec![fence],
            nests,
            differs: false,
        }
    }

    /// Reads the block's next line, `text` after `indent` columns; whether
    /// it closes the block.
    pub fn closes(&mut self, indent: usize, text: &str) -> bool {
        let Some(top) = self.fences.last().copied() else {
            return true;
        };
        // A nested block may be in a list of the draft, at any indentation.
        if top.closed_by(text) && (indent < 4 || self.fences.len() > 1) {
            self.fences.pop();
            self.differs |= indent < 4 && !self.fences.is_empty();
            return self.fences.is_empty();
        }
        if self.nests
            && top.markdown
            && let Some(inner) = Fence::opened_by(text)
            && inner.info
            && inner.ch == top.ch
            && inner.len >= top.len
        {
            self.fences.push(inner);
        }
        false
    }
}

/// A code block read with others nested in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nested {
    /// Which of its lines closes it, if one does.
    pub end: Option<usize>,
    /// Whether it reads otherwise than as CommonMark has it.
    differs: bool,
}

impl Nested {
    /// Whether the block should read this way, where `growing` says that
    /// more of its lines may come.
    pub fn applies(&self, growing: bool) -> bool {
        self.differs && (self.end.is_some() || growing)
    }
}

/// Reads the block `fence` opens with others nested in it. `lines` follow
/// the fence, each its indentation in columns and the text after that.
pub fn nested<'s>(fence: Fence, lines: impl IntoIterator<Item = (usize, &'s str)>) -> Nested {
    let mut end = None;
    let mut block = OpenBlock::new(fence, true);
    if fence.markdown {
        end = lines
            .into_iter()
            .position(|(indent, text)| block.closes(indent, text));
    }
    Nested {
        end,
        differs: block.differs,
    }
}

/// `text` with the fences of each markdown block that others nest in made
/// longer than any inside it, which changes no other line and moves nothing
/// before a fence. While `streaming`, a block still open at the end nests
/// others too; the flag returned says one does, so that it may read
/// otherwise once the text is complete.
pub(crate) fn lengthen<'s>(
    text: &'s str,
    streaming: bool,
    options: &Options,
) -> (Cow<'s, str>, bool) {
    let mut out = Cow::Borrowed(text);
    // Most texts have no such block, and this parses.
    let candidate = |line: &str| {
        ["```", "~~~"].iter().any(|fence| {
            (line.find(fence))
                .and_then(|at| Fence::opened_by(&line[at..]))
                .is_some_and(|fence| fence.markdown)
        })
    };
    if !text.split(['\n', '\r']).any(candidate) {
        return (out, false);
    }
    // A task item's node lacks the width of its marker.
    let mut options = options.clone();
    options.extension.tasklist = false;
    let mut from = 0;
    loop {
        let found = draft(&out, from, streaming, &options);
        let Some(draft) = found else {
            return (out, false);
        };
        let source = out.to_mut();
        if let Some((line, at)) = draft.close {
            source.insert_str(at, &draft.more);
            source.insert_str(draft.open, &draft.more);
            from = line + 1;
        } else {
            source.insert_str(draft.open, &draft.more);
            return (out, true);
        }
    }
}

/// A markdown block that others nest in.
struct Draft {
    /// Where its opening fence starts.
    open: usize,
    /// The line, counted from 0, and start of its closing fence.
    close: Option<(usize, usize)>,
    /// What to add to both.
    more: String,
}

/// The first markdown block of `text` that others nest in, from line `from`.
fn draft(text: &str, from: usize, streaming: bool, options: &Options) -> Option<Draft> {
    let arena = Arena::new();
    let root = parse_document(&arena, text, options);
    let lines = lines(text);
    root.descendants().find_map(|node| {
        let data = node.data();
        let NodeValue::CodeBlock(code) = &data.value else {
            return None;
        };
        let first = data.sourcepos.start.line.checked_sub(1)?;
        if !code.fenced || first < from {
            return None;
        }
        let (start, line) = *lines.get(first)?;
        let column = data.sourcepos.start.column.checked_sub(1)?;
        let fence = Fence::opened_by(line.get(column..)?)?;
        if (fence.ch, fence.len) != (code.fence_char, code.fence_length) {
            return None;
        }
        let containers = containers(node);
        let inside: Vec<Rest> = lines[first + 1..]
            .iter()
            .map_while(|(_, line)| Rest::of(line, &containers))
            .collect();
        let growing = streaming && first + 1 + inside.len() == lines.len();
        let read = nested(fence, inside.iter().map(|rest| (rest.indent, rest.text)));
        if !read.applies(growing) {
            return None;
        }
        let block = &inside[..read.end.map_or(inside.len(), |end| end + 1)];
        let longest = (block.iter().filter_map(|rest| run(rest.text)))
            .filter(|(ch, _)| *ch == fence.ch)
            .map(|(_, len)| len)
            .max()?;
        Some(Draft {
            open: start + column,
            close: read.end.map(|end| {
                let (start, line) = lines[first + 1 + end];
                (first + 1 + end, start + line.len() - inside[end].text.len())
            }),
            more: char::from(fence.ch)
                .to_string()
                .repeat(longest + 1 - fence.len),
        })
    })
}

/// The lines of `text` as comrak counts them, each its start and its text
/// without the line ending.
fn lines(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
        out.push((at, &rest[..end]));
        at += end;
        at += match &text[at..] {
            t if t.starts_with("\r\n") => 2,
            "" => 0,
            _ => 1,
        };
    }
    out
}

/// A block whose lines each start with something of its own.
enum Container {
    Quote,
    /// A list item, whose content is indented by this many columns.
    Item(usize),
}

/// What `node` is in, outermost first.
fn containers<'a>(node: &'a AstNode<'a>) -> Vec<Container> {
    let mut out: Vec<Container> = (node.ancestors().skip(1))
        .filter_map(|node| match &node.data().value {
            NodeValue::BlockQuote | NodeValue::Alert(_) => Some(Container::Quote),
            NodeValue::Item(item) => Some(Container::Item(item.marker_offset + item.padding)),
            _ => None,
        })
        .collect();
    out.reverse();
    out
}

/// A line past the start its containers take.
struct Rest<'s> {
    indent: usize,
    text: &'s str,
}

impl<'s> Rest<'s> {
    /// The rest of `line`, unless it ends one of `containers`.
    fn of(line: &'s str, containers: &[Container]) -> Option<Self> {
        let mut rest = line.trim_start_matches([' ', '\t']);
        // Columns count from the line's start, as tabs stop by them.
        let (mut at, mut next) = (0, columns(line, 0));
        for container in containers {
            match container {
                Container::Quote => {
                    if next - at > 3 || !rest.starts_with('>') {
                        return None;
                    }
                    let after = &rest[1..];
                    at = next + 1;
                    next = columns(after, at);
                    rest = after.trim_start_matches([' ', '\t']);
                    if next > at {
                        at += 1;
                    }
                }
                Container::Item(_) if rest.is_empty() => at = next,
                Container::Item(width) if next - at >= *width => at += width,
                Container::Item(_) => return None,
            }
        }
        Some(Self {
            indent: next - at,
            text: rest,
        })
    }
}

/// The column `line`'s text starts at when the line starts at column `at`:
/// past its leading whitespace, tabs to the next stop of 4.
pub fn columns(line: &str, mut at: usize) -> usize {
    for b in line.bytes() {
        match b {
            b' ' => at += 1,
            b'\t' => at += 4 - at % 4,
            _ => break,
        }
    }
    at
}
