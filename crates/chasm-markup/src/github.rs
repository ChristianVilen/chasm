//! GitHub-flavored markdown parser.
//!
//! Follows GitHub's comment rendering: single newlines inside a paragraph are
//! line breaks, HTML comments are hidden, and other HTML is kept literally.
//! [`parse_file`] renders a file in a repository, such as README.md, where a
//! single newline is a space and HTML shows as GitHub shows it.
//! [`parse_reply`] reads what an agent wrote, and
//! [`review`](crate::review) what a review comment shows.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

use comrak::arena_tree::NodeEdge;
use comrak::nodes::{AstNode, LineColumn, ListType, NodeValue, TableAlignment};
use comrak::{Arena, Options, parse_document};

use crate::fences::lengthen;
use crate::html::{Builder, Inline, Rest};
use crate::{
    AlertKind, Alignment, Block, Document, List, ListItem, Span, SpanStyle, Table, push_span,
};

pub fn parse(markdown: &str) -> Document {
    Walk::new(markdown, "\n").document()
}

/// [`parse`] for a complete reply an agent wrote, where a code block with a
/// language inside a `markdown` block doesn't end it (see
/// [`fences`](crate::fences)).
pub fn parse_reply(markdown: &str) -> Document {
    parse_reply_part(markdown, false).document
}

/// [`parse_reply`] for a reply that, while `streaming`, may go on.
pub fn parse_reply_part(markdown: &str, streaming: bool) -> ReplyPart {
    let (fenced, provisional) = lengthen(markdown, streaming, &options(false));
    // Positions hold in the source as written: only fences differ.
    ReplyPart {
        document: Walk::new(markdown, "\n").document_of(&fenced),
        provisional,
    }
}

pub struct ReplyPart {
    pub document: Document,
    /// Whether the same text may read otherwise once the reply is complete.
    pub provisional: bool,
}

/// [`parse`] for a prompt a person typed or pasted, which is often not
/// markdown at all (shell output, logs, paths), so it formats only what
/// was surely meant as markdown and shows everything else as typed:
///
/// - every source character shows: escapes keep their backslash,
///   character references and HTML comments stay as written, and lines
///   that only define link references show as text;
/// - headings and thematic breaks show as the text they were typed as;
/// - strikethrough and alerts aren't recognized, and tables only in quotes;
/// - emphasis needs a space or the text's edge (past any punctuation)
///   on its outer sides, so `*` and `_` inside words and paths stay;
/// - a quote is only `>` lines, each `>` alone or followed by a space,
///   so a line typed under a quote answers it and `>out` stays as typed;
/// - a single newline is a line break, and the lines of a top-level
///   paragraph keep their indentation;
/// - code blocks hide trailing blank lines.
pub fn parse_prompt(markdown: &str) -> Document {
    let mut blocks = Vec::new();
    for chunk in prompt_chunks(markdown) {
        let mut walk = Walk::new(chunk, "\n");
        walk.prompt = true;
        walk.quoted = chunk.starts_with('>');
        walk.tables = walk.quoted && tables_as_typed(chunk);
        blocks.extend(walk.document().blocks);
    }
    Document { blocks }
}

/// Prefer explicit labels over bare paths. Skip quoted values as a unit so
/// another attribute's contents can't supply a filename.
fn fence_filename(mut meta: &str) -> Option<&str> {
    let mut bare = None;
    loop {
        meta = meta.trim_start();
        if meta.is_empty() {
            break;
        }
        let (token, rest) = meta.split_once(char::is_whitespace).unwrap_or((meta, ""));
        if let Some((key, value)) = token.split_once('=') {
            let label = if let Some(quote @ ('"' | '\'')) = value.chars().next() {
                let Some((label, tail)) = meta[key.len() + 2..].split_once(quote) else {
                    break;
                };
                meta = tail;
                label
            } else {
                meta = rest;
                value
            };
            if !label.trim().is_empty()
                && ["filename", "file", "title"]
                    .iter()
                    .any(|k| key.eq_ignore_ascii_case(k))
            {
                return Some(label);
            }
        } else {
            meta = rest;
            if bare.is_none()
                && let Some((stem, ext)) = token.rsplit_once('.')
                && stem.chars().any(|c| c.is_alphanumeric())
                && stem
                    .chars()
                    .all(|c| c.is_alphanumeric() || "@_./-".contains(c))
                && !ext.is_empty()
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                bare = Some(token);
            }
        }
    }
    bare
}

/// Code through its last nonblank line, including any spaces on that line.
fn visible_prompt_code(text: &str) -> &str {
    let content_end = text.trim_end_matches([' ', '\t', '\r', '\n']).len();
    if content_end == 0 {
        return "";
    }
    match text[content_end..].find(['\r', '\n']) {
        Some(offset) => &text[..content_end + offset],
        None => text,
    }
}

/// Whether the tables of the quote `chunk` show all that was typed in them:
/// no row has more cells than the header, whose others are dropped.
fn tables_as_typed(chunk: &str) -> bool {
    if !chunk.contains('|') {
        return false;
    }
    let arena = Arena::new();
    let mut options = options(true);
    options.extension.table = true;
    let root = parse_document(&arena, chunk, &options);
    let lines: Vec<&str> = chunk.split('\n').collect();
    root.descendants().all(|node| {
        let NodeValue::Table(table) = &node.data().value else {
            return true;
        };
        let at = node.data().sourcepos;
        let rows = lines.get(at.start.line - 1..at.end.line).unwrap_or(&[]);
        rows.iter().all(|row| {
            // A `\\|` is a pipe in a cell.
            let row = row.replace("\\|", "");
            let row = row.trim_start_matches(['>', ' ']).trim_end();
            let row = row.strip_prefix('|').unwrap_or(row);
            let row = row.strip_suffix('|').unwrap_or(row);
            row.split('|').count() <= table.num_columns
        })
    })
}

/// `text` cut before and after each top-level quote, also where markdown
/// would continue one with a line that has no `>`, outside fenced code.
fn prompt_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let (mut start, mut at) = (0, 0);
    let mut fence: Option<(char, usize)> = None;
    let mut quoted = false;
    for line in text.split_inclusive('\n') {
        // A quote may be in a list item, which goes on after it.
        let in_quote = text[start..].starts_with('>');
        let indent = line.len() - line.trim_start_matches(' ').len();
        let body = line[indent..].trim_end_matches(['\n', '\r']);
        let top = indent <= 3;
        let run = |c: char| body.len() - body.trim_start_matches(c).len();
        match fence {
            Some((c, n)) => {
                if top && run(c) >= n && body.trim_start_matches(c).trim().is_empty() {
                    fence = None;
                }
            }
            None if top && (run('`') >= 3 || run('~') >= 3) => {
                if quoted && in_quote {
                    chunks.push(&text[start..at]);
                    start = at;
                }
                let c = if run('`') >= 3 { '`' } else { '~' };
                fence = Some((c, run(c)));
                quoted = false;
            }
            None => {
                let quote = top && body.starts_with('>');
                let ends = quoted && !quote && (in_quote || !body.trim().is_empty());
                // `>out` is no quote.
                let starts = (line.strip_prefix('>')).is_some_and(|rest| {
                    rest.starts_with(char::is_whitespace) || rest.starts_with('>')
                });
                if ends || (!quoted && (starts || line == ">") && at > start) {
                    chunks.push(&text[start..at]);
                    start = at;
                }
                quoted = quote;
            }
        }
        at += line.len();
    }
    chunks.push(&text[start..]);
    chunks
}

/// [`parse`] as GitHub renders a file in a repository: a single newline
/// inside a paragraph is a space, and the HTML that READMEs use shows as
/// what it stands for. Hard breaks still break the line.
pub fn parse_file(markdown: &str) -> Document {
    let blocks = parse_file_lines(markdown);
    Document {
        blocks: blocks.into_iter().map(|(_, block)| block).collect(),
    }
}

/// [`parse_file`]'s top-level blocks, each with the line of the source it
/// starts on, counted from 1.
pub fn parse_file_lines(markdown: &str) -> Vec<(u32, Block)> {
    let mut walk = Walk::new(markdown, " ");
    walk.file = true;
    let arena = Arena::new();
    let root = parse_document(&arena, markdown, &options(false));
    Builder::read(&walk, root)
}

/// How deep the blocks and styles of a review comment nest. The walk is
/// recursive, and anyone can write `>` 60,000 times.
const MAX_NESTING: usize = 100;

/// The blocks of a review comment: [`parse`]'s line breaks, [`parse_file`]'s
/// HTML, no pictures and no HTML comments. What nests too deep is left out.
/// `<details>` among text, which are no block of their own, are left out too
/// if `drop_details`.
pub(crate) fn review_blocks(markdown: &str, drop_details: bool) -> Vec<Block> {
    let mut walk = Walk::new(markdown, "\n");
    walk.drop_details = drop_details;
    walk.file = true;
    walk.review = true;
    let arena = Arena::new();
    let mut options = options(false);
    options.extension.footnotes = true;
    options.parse.leave_footnote_definitions = true;
    let root = parse_document(&arena, markdown, &options);
    write_footnotes(&arena, root);
    let (mut depth, mut deep) = (0, Vec::new());
    for edge in root.traverse() {
        match edge {
            NodeEdge::Start(node) => {
                depth += 1;
                if depth == MAX_NESTING {
                    deep.push(node);
                }
            }
            NodeEdge::End(_) => depth -= 1,
        }
    }
    deep.into_iter().for_each(|node| node.detach());
    walk.blocks(root)
}

/// Makes the footnotes of `root` text where they are written: `[^1]`, and
/// `[^1]:` before what the note says.
fn write_footnotes<'a>(arena: &'a Arena<'a>, root: &'a AstNode<'a>) {
    let new = |value: NodeValue, at: &AstNode<'_>| {
        let made = arena.alloc(value.into());
        made.data_mut().sourcepos = at.data().sourcepos;
        made
    };
    let nodes: Vec<_> = root.descendants().collect();
    for node in nodes {
        let note = match &node.data().value {
            NodeValue::FootnoteReference(note) => Some((note.name.clone(), false)),
            NodeValue::FootnoteDefinition(note) => Some((note.name.clone(), true)),
            _ => None,
        };
        let Some((name, defines)) = note else {
            continue;
        };
        if !defines {
            node.insert_before(new(NodeValue::Text(format!("[^{name}]").into()), node));
            node.detach();
            continue;
        }
        let first =
            (node.first_child()).filter(|first| matches!(first.data().value, NodeValue::Paragraph));
        let first = first.unwrap_or_else(|| {
            let first = new(NodeValue::Paragraph, node);
            node.prepend(first);
            first
        });
        // As far from the note as it was written.
        let mut mark = format!("[^{name}]:");
        let (start, said) = (node.data().sourcepos.start, first.data().sourcepos.start);
        if said.line == start.line {
            let spaces = said.column.saturating_sub(start.column + mark.len());
            mark.push_str(&" ".repeat(spaces));
        }
        let len = mark.len();
        let mark = new(NodeValue::Text(mark.into()), node);
        mark.data_mut().sourcepos.end = LineColumn {
            line: start.line,
            column: start.column + len - 1,
        };
        first.prepend(mark);
        let held: Vec<_> = node.children().collect();
        held.into_iter().for_each(|held| node.insert_before(held));
        node.detach();
    }
}

pub(crate) fn options(prompt: bool) -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = !prompt;
    options.extension.tasklist = true;
    options.extension.strikethrough = !prompt;
    options.extension.autolink = true;
    options.extension.alerts = !prompt;
    options.parse.escaped_char_spans = prompt;
    options
}

/// One conversion of comrak's tree.
pub(crate) struct Walk<'s> {
    pub source: &'s str,
    /// What a single newline inside a paragraph renders as.
    soft_break: &'static str,
    /// Parsing as [`parse_prompt`] does.
    prompt: bool,
    /// Reading a quote of a prompt, where footnotes are text.
    quoted: bool,
    /// Reading tables in a prompt.
    tables: bool,
    /// Reading HTML as [`parse_file`] does.
    file: bool,
    /// Parsing as [`review_blocks`] does.
    pub review: bool,
    /// Leaving out `<details>` among text.
    pub drop_details: bool,
    /// The HTML elements open around the node being read, outermost first.
    pub open: RefCell<Vec<String>>,
    /// What an HTML tag took out of the node being read.
    pub rest: RefCell<Option<Rest>>,
    /// Whether tags take nothing out of the node being read.
    pub whole: Cell<bool>,
    /// Byte offset of each line's start.
    pub lines: Vec<usize>,
    /// Character references decoded so far.
    entities: RefCell<HashMap<String, Option<String>>>,
}

impl<'s> Walk<'s> {
    fn new(source: &'s str, soft_break: &'static str) -> Self {
        Walk {
            source,
            soft_break,
            prompt: false,
            quoted: false,
            tables: false,
            file: false,
            review: false,
            drop_details: false,
            open: RefCell::default(),
            rest: RefCell::default(),
            whole: Cell::new(false),
            lines: std::iter::once(0)
                .chain(source.match_indices('\n').map(|(ix, _)| ix + 1))
                .collect(),
            entities: RefCell::default(),
        }
    }

    fn document(&self) -> Document {
        self.document_of(self.source)
    }

    /// The document `text` is, which is the source but for the length of
    /// some fences.
    fn document_of(&self, text: &str) -> Document {
        let arena = Arena::new();
        let mut options = options(self.prompt);
        options.extension.table |= self.tables;
        options.extension.footnotes = self.quoted;
        options.parse.leave_footnote_definitions = self.quoted;
        let root = parse_document(&arena, text, &options);
        if self.quoted {
            write_footnotes(&arena, root);
        }
        let blocks = if self.prompt {
            self.prompt_blocks(root)
        } else {
            self.blocks(root)
        };
        Document { blocks }
    }

    /// The top-level blocks of a prompt, with any source between them that
    /// shows nothing, such as a link reference definition, as text.
    fn prompt_blocks<'a>(&self, root: &'a AstNode<'a>) -> Vec<Block> {
        let mut blocks = Vec::new();
        let mut at = 0;
        let gap = |blocks: &mut Vec<Block>, range: Range<usize>| {
            let text = self.source[range].trim_matches(['\n', '\r']);
            if !text.trim().is_empty() {
                blocks.push(Block::Paragraph(vec![plain(text.to_owned())]));
            }
        };
        for node in root.children() {
            let range = self.range(node);
            if range.start > at {
                gap(&mut blocks, at..range.start);
            }
            // Text shown as typed, such as a heading's, stays on the line
            // after the paragraph it follows, as typed.
            let between = &self.source[at.min(range.start)..range.start];
            let blank =
                (between.rfind(|c: char| !c.is_whitespace())).map_or(between, |ix| &between[ix..]);
            let next_line = blank.matches('\n').count() < 2;
            at = at.max(range.end);
            match (blocks.last_mut(), self.block(node)) {
                (Some(Block::Paragraph(spans)), Some(Block::Paragraph(more))) if next_line => {
                    push_span(spans, "\n", SpanStyle::default(), None);
                    for span in more {
                        if span.image.is_some() {
                            spans.push(span);
                        } else {
                            push_span(spans, &span.text, span.style, span.link.as_deref());
                        }
                    }
                }
                (_, block) => blocks.extend(block),
            }
        }
        gap(&mut blocks, at..self.source.len());
        image_paragraphs(blocks)
    }

    /// Whether quote or list `node` of a prompt shows its text as typed: a
    /// quote's lines start with `>` alone or followed by a space (or the
    /// `>` of a quote inside it), an ordered list's items are numbered
    /// `1.`, `2.` and so on from the first, and no quote or item loses
    /// its text to a link reference definition.
    fn as_typed<'a>(&self, node: &'a AstNode<'a>) -> bool {
        let source = &self.source[self.range(node)];
        // Whether `node`, which starts with `marker`, shows its text: it
        // has some, or its line has none after the marker.
        let kept = |node: &'a AstNode<'a>, marker: &str| {
            let line = self.source[self.range(node).start..].lines().next();
            node.children().next().is_some()
                || line.is_none_or(|l| l.get(marker.len()..).is_none_or(|l| l.trim().is_empty()))
        };
        match &node.data().value {
            NodeValue::BlockQuote => {
                let spaced = source.lines().all(|line| {
                    let line = line.trim_start_matches(' ');
                    let rest = line.strip_prefix('>').unwrap_or(" ");
                    rest.is_empty() || rest.starts_with([' ', '\t', '>', '\r'])
                });
                spaced && kept(node, ">")
            }
            NodeValue::List(list) => node.children().enumerate().all(|(ix, item)| {
                let typed = &self.source[self.range(item)];
                let marker = typed.split_whitespace().next().unwrap_or("");
                let numbered = list.list_type != ListType::Ordered
                    || marker == format!("{}.", list.start + ix);
                let task = matches!(item.data().value, NodeValue::TaskItem(_));
                numbered && (task || kept(item, marker))
            }),
            _ => true,
        }
    }

    /// The lines of quote `node` as written, without the `>` that marks
    /// them as its own or the indentation of the list item it may be in;
    /// empty for a quote inside another quote.
    fn quote_source<'a>(&self, node: &'a AstNode<'a>) -> String {
        if node
            .ancestors()
            .skip(1)
            .any(|n| matches!(n.data().value, NodeValue::BlockQuote | NodeValue::Alert(_)))
        {
            return String::new();
        }
        let position = node.data().sourcepos;
        // The quote's `>` is this many bytes into its first line, past
        // its container's markers; its other lines are indented as much.
        let indent = position.start.column.saturating_sub(1);
        let mut out = String::new();
        for n in position.start.line..=position.end.line {
            let Some(&start) = n.checked_sub(1).and_then(|ix| self.lines.get(ix)) else {
                break;
            };
            let end = self.lines.get(n).copied().unwrap_or(self.source.len());
            let line = self.source[start..end].trim_end_matches(['\n', '\r']);
            let rest = if n == position.start.line {
                line.get(indent..).unwrap_or("")
            } else {
                let spaces = line.len() - line.trim_start_matches(' ').len();
                &line[spaces.min(indent)..]
            };
            let marked = rest.trim_start_matches(' ');
            let text = match marked.strip_prefix('>') {
                Some(after) if rest.len() - marked.len() <= 3 => {
                    after.strip_prefix([' ', '\t']).unwrap_or(after)
                }
                // A lazy line, which continues the paragraph above it.
                _ => rest,
            };
            out.push_str(text);
            out.push('\n');
        }
        out.trim_start_matches('\n').trim_end().to_owned()
    }

    /// The source of `node` as typed, as a paragraph.
    fn literal<'a>(&self, node: &'a AstNode<'a>) -> Block {
        let text = self.source[self.range(node)].trim_end();
        Block::Paragraph(vec![plain(text.to_owned())])
    }

    fn blocks<'a>(&self, parent: &'a AstNode<'a>) -> Vec<Block> {
        if self.file {
            let blocks = Builder::read(self, parent);
            return blocks.into_iter().map(|(_, block)| block).collect();
        }
        image_paragraphs(
            parent
                .children()
                .filter_map(|node| self.block(node))
                .collect(),
        )
    }

    pub fn block<'a>(&self, node: &'a AstNode<'a>) -> Option<Block> {
        let block = match &node.data().value {
            // Inline positions are off in a paragraph that starts with link
            // reference definitions, which also show nothing.
            NodeValue::Paragraph if self.prompt && !self.positions_hold(node) => self.literal(node),
            NodeValue::Paragraph => {
                let mut spans = self.spans(node);
                if self.prompt && is_top_level(node) {
                    let start = self.range(node).start;
                    let line = self.source[..start].rfind('\n').map_or(0, |ix| ix + 1);
                    let indent = &self.source[line..start];
                    if !indent.is_empty() && indent.trim().is_empty() {
                        match spans.first_mut() {
                            Some(first) if *first == plain(first.text.clone()) => {
                                first.text.insert_str(0, indent)
                            }
                            _ => spans.insert(0, plain(indent.to_owned())),
                        }
                    }
                }
                Block::Paragraph(spans)
            }
            NodeValue::Heading(_) | NodeValue::ThematicBreak if self.prompt => self.literal(node),
            NodeValue::Heading(heading) => Block::Heading {
                level: heading.level,
                spans: self.spans(node),
            },
            NodeValue::BlockQuote | NodeValue::List(_) if self.prompt && !self.as_typed(node) => {
                self.literal(node)
            }
            NodeValue::List(list) => Block::List(List {
                start: (list.list_type == ListType::Ordered).then_some(list.start as u64),
                tight: list.tight,
                items: node.children().map(|item| self.list_item(item)).collect(),
            }),
            NodeValue::BlockQuote => Block::Quote {
                blocks: self.blocks(node),
                source: self.quote_source(node),
            },
            NodeValue::Alert(alert) => {
                let kind = match alert.alert_type {
                    comrak::nodes::AlertType::Note => AlertKind::Note,
                    comrak::nodes::AlertType::Tip => AlertKind::Tip,
                    comrak::nodes::AlertType::Important => AlertKind::Important,
                    comrak::nodes::AlertType::Warning => AlertKind::Warning,
                    comrak::nodes::AlertType::Caution => AlertKind::Caution,
                };
                let blocks = self.blocks(node);
                match &alert.title {
                    None => Block::Alert { kind, blocks },
                    // GitHub only recognizes the marker alone on its line; with
                    // text after it the quote stays a plain quote.
                    Some(title) => {
                        let marker = format!("[!{}] {title}", kind.label().to_uppercase());
                        // The title is as written, HTML comments too.
                        let mut quoted = match self.review {
                            true => review_blocks(&marker, self.drop_details),
                            false => vec![Block::Paragraph(vec![plain(marker)])],
                        };
                        quoted.extend(blocks);
                        Block::Quote {
                            blocks: quoted,
                            source: self.quote_source(node),
                        }
                    }
                }
            }
            NodeValue::CodeBlock(code)
                if self.review && code.info.split_whitespace().next() == Some("suggestion") =>
            {
                Block::Suggestion(code.literal.lines().map(str::to_owned).collect())
            }
            NodeValue::CodeBlock(code) => {
                let text = code.literal.strip_suffix('\n').unwrap_or(&code.literal);
                let shown = if self.prompt {
                    visible_prompt_code(text)
                } else {
                    text
                };
                let info = code.info.trim();
                let (lang, meta) = info.split_once(char::is_whitespace).unwrap_or((info, ""));
                Block::Code {
                    lang: (!lang.is_empty()).then(|| lang.to_owned()),
                    filename: fence_filename(meta).map(str::to_owned),
                    text: shown.to_owned(),
                    trailing_blank_lines: text[shown.len()..].to_owned(),
                    closed: code.fenced && code.closed,
                }
            }
            NodeValue::Table(table) => {
                let mut header = None;
                let mut rows = Vec::new();
                for row in node.children() {
                    let cells = row.children().map(|cell| self.cell(cell)).collect();
                    match row.data().value {
                        NodeValue::TableRow(true) => header = Some(cells),
                        _ => rows.push(cells),
                    }
                }
                Block::Table(Table {
                    alignments: table.alignments.iter().map(alignment).collect(),
                    header: header.unwrap_or_default(),
                    rows,
                })
            }
            NodeValue::ThematicBreak => Block::Rule,
            NodeValue::HtmlBlock(html) if !self.prompt && is_html_comment(&html.literal) => {
                return None;
            }
            NodeValue::HtmlBlock(html) => Block::Html(html.literal.trim_end().to_owned()),
            _ => return None,
        };
        Some(block)
    }

    fn list_item<'a>(&self, node: &'a AstNode<'a>) -> ListItem {
        let task = match &node.data().value {
            NodeValue::TaskItem(task) => Some(task.symbol.is_some()),
            _ => None,
        };
        ListItem {
            task,
            blocks: self.blocks(node),
        }
    }

    /// The text of a table's `cell`. Its positions are off after a `\\|`, so
    /// one of a prompt is then read as in [`parse`].
    fn cell<'a>(&self, cell: &'a AstNode<'a>) -> Vec<Span> {
        if self.prompt && self.source[self.range(cell)].contains("\\|") {
            return Walk::new(self.source, self.soft_break).spans(cell);
        }
        self.spans(cell)
    }

    fn spans<'a>(&self, node: &'a AstNode<'a>) -> Vec<Span> {
        let mut out = Inline::default();
        self.collect_spans(node, SpanStyle::default(), None, &mut out);
        out.into_spans()
    }

    pub fn collect_spans<'a>(
        &self,
        parent: &'a AstNode<'a>,
        style: SpanStyle,
        link: Option<&str>,
        out: &mut Inline,
    ) {
        for node in parent.children() {
            match &node.data().value {
                // As typed, its character references undecoded; the
                // paragraph's positions were checked to hold.
                NodeValue::Text(_) if self.prompt => {
                    out.text(&self.source[self.range(node)], style, link);
                }
                NodeValue::Escaped if self.prompt => {
                    out.text("\\", style, link);
                    self.collect_spans(node, style, link, out)
                }
                NodeValue::LineBreak if self.prompt => {
                    let typed = &self.source[self.range(node)];
                    let text = if typed.starts_with('\\') {
                        "\\\n"
                    } else {
                        "\n"
                    };
                    out.text(text, style, link);
                    out.text(self.indent_after(node), style, link);
                }
                NodeValue::SoftBreak if self.prompt => {
                    out.text("\n", style, link);
                    out.text(self.indent_after(node), style, link);
                }
                NodeValue::Emph | NodeValue::Strong if self.prompt && !self.flanked(node) => {
                    let typed = &self.source[self.range(node)];
                    out.text(typed, style, link);
                }
                NodeValue::Text(text) => {
                    out.text(text, style, link);
                }
                NodeValue::SoftBreak | NodeValue::LineBreak => match node.data().value {
                    NodeValue::SoftBreak => out.soft_break(self.soft_break, style, link),
                    _ => out.text("\n", style, link),
                },
                NodeValue::Code(code) => {
                    let code_style = SpanStyle {
                        code: true,
                        ..style
                    };
                    out.text(&code.literal, code_style, link);
                }
                NodeValue::HtmlInline(html) if !self.prompt && is_html_comment(html) => {}
                NodeValue::HtmlInline(html) if self.file => out.tag(self, html, style, link),
                // A table row is one line, so a cell breaks lines with `<br>`.
                NodeValue::HtmlInline(html) if is_line_break_tag(html) && in_table_cell(node) => {
                    out.text("\n", style, link);
                }
                NodeValue::HtmlInline(html) => {
                    out.text(html, style, link);
                }
                NodeValue::Emph => {
                    let style = SpanStyle {
                        emph: true,
                        ..style
                    };
                    self.collect_spans(node, style, link, out)
                }
                NodeValue::Strong => {
                    let style = SpanStyle {
                        strong: true,
                        ..style
                    };
                    self.collect_spans(node, style, link, out)
                }
                NodeValue::Strikethrough => {
                    let style = SpanStyle {
                        strike: true,
                        ..style
                    };
                    self.collect_spans(node, style, link, out)
                }
                NodeValue::Image(target) if self.review => {
                    let mut alt = Inline::default();
                    self.collect_spans(node, style, None, &mut alt);
                    let alt: String = alt.into_spans().into_iter().map(|s| s.text).collect();
                    out.alt(&alt, &target.url, style, link);
                }
                NodeValue::Image(target) => {
                    let mut alt = Inline::default();
                    let (style, link) = out.look(style, link);
                    let link = link.unwrap_or(&target.url).to_owned();
                    self.collect_spans(node, style, Some(&link), &mut alt);
                    out.image(alt.into_spans(), &target.url, style, Some(&link), None);
                }
                NodeValue::Link(target) => {
                    let link = Some(link.unwrap_or(&target.url));
                    self.collect_spans(node, style, link, out)
                }
                _ => self.collect_spans(node, style, link, out),
            }
        }
    }

    /// `typed` with its character references decoded.
    pub fn decoded(&self, typed: &str) -> String {
        let mut out = String::new();
        let mut rest = typed;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            rest = &rest[amp..];
            let decoded = (rest.bytes().take(33).position(|b| b == b';'))
                .and_then(|end| Some((self.decode(&rest[..=end])?, end)));
            match decoded {
                Some((text, end)) => {
                    out.push_str(&text);
                    rest = &rest[end + 1..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Whether the source positions of the text in `node` point at it.
    fn positions_hold<'a>(&self, node: &'a AstNode<'a>) -> bool {
        node.descendants().all(|n| match &n.data().value {
            NodeValue::Text(text) => self
                .source
                .get(self.range(n))
                .is_some_and(|typed| **text == *typed || self.decoded(typed) == **text),
            _ => true,
        })
    }

    /// The indentation of the line after a line break in a top-level
    /// paragraph of a prompt, which markdown would drop.
    fn indent_after<'a>(&self, node: &'a AstNode<'a>) -> &'s str {
        let paragraph = node
            .ancestors()
            .find(|n| matches!(n.data().value, NodeValue::Paragraph));
        if !paragraph.is_some_and(is_top_level) {
            return "";
        }
        let Some(&start) = self.lines.get(node.data().sourcepos.end.line) else {
            return "";
        };
        let line = &self.source[start..];
        &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
    }

    /// Whether emphasis `node` of a prompt has a space or the text's edge
    /// outside each delimiter, past any punctuation, so it was surely
    /// meant: `*` and `_` inside words and paths are left as typed.
    fn flanked<'a>(&self, node: &'a AstNode<'a>) -> bool {
        let range = self.range(node);
        let edge = |c: Option<char>| c.is_none_or(char::is_whitespace);
        const OPEN: &[char] = &['(', '[', '{', '"', '\'', '*', '_'];
        const CLOSE: &[char] = &[
            '.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '*', '_',
        ];
        let before = self.source[..range.start]
            .trim_end_matches(OPEN)
            .chars()
            .next_back();
        let after = self.source[range.end..]
            .trim_start_matches(CLOSE)
            .chars()
            .next();
        edge(before) && edge(after)
    }

    /// The byte range of `node` in a prompt's source.
    fn range<'a>(&self, node: &'a AstNode<'a>) -> Range<usize> {
        let position = node.data().sourcepos;
        let offset = |line: usize, column: usize| {
            line.checked_sub(1)
                .and_then(|ix| self.lines.get(ix))
                .map_or(self.source.len(), |start| start + column)
                .min(self.source.len())
        };
        let mut start = offset(position.start.line, position.start.column.saturating_sub(1));
        while !self.source.is_char_boundary(start) {
            start -= 1;
        }
        // The end column is the last byte of the node's last character.
        let mut end = offset(position.end.line, position.end.column).max(start);
        while !self.source.is_char_boundary(end) {
            end += 1;
        }
        start..end
    }

    /// What a character reference such as `&amp;` stands for, as comrak
    /// decodes it.
    fn decode(&self, reference: &str) -> Option<String> {
        let name = &reference[1..reference.len() - 1];
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#') {
            return None;
        }
        self.entities
            .borrow_mut()
            .entry(reference.to_owned())
            .or_insert_with(|| {
                let arena = Arena::new();
                let root = parse_document(&arena, reference, &Options::default());
                let paragraph = root.first_child()?;
                let text = paragraph.first_child()?;
                if text.next_sibling().is_some() {
                    return None;
                }
                match &text.data().value {
                    NodeValue::Text(text) => Some(text.to_string()),
                    _ => None,
                }
            })
            .clone()
    }
}

fn alignment(alignment: &TableAlignment) -> Alignment {
    match alignment {
        TableAlignment::None => Alignment::None,
        TableAlignment::Left => Alignment::Left,
        TableAlignment::Center => Alignment::Center,
        TableAlignment::Right => Alignment::Right,
    }
}

fn is_top_level<'a>(node: &'a AstNode<'a>) -> bool {
    node.parent()
        .is_some_and(|p| matches!(p.data().value, NodeValue::Document))
}

/// `<br>`, `<br/>` or `<br />`, in any case.
fn is_line_break_tag(html: &str) -> bool {
    let Some(name) = html.strip_prefix('<').and_then(|t| t.strip_suffix('>')) else {
        return false;
    };
    let name = name.strip_suffix('/').unwrap_or(name).trim_end();
    name.eq_ignore_ascii_case("br")
}

fn in_table_cell<'a>(node: &'a AstNode<'a>) -> bool {
    node.ancestors()
        .any(|n| matches!(n.data().value, NodeValue::TableCell))
}

fn is_html_comment(html: &str) -> bool {
    html.trim_start().starts_with("<!--")
}

/// Give each preview a place immediately after its caption. Splitting here
/// keeps selection, quoting, streaming and the list's rows in reading order.
fn image_paragraphs(blocks: Vec<Block>) -> Vec<Block> {
    if !blocks
        .iter()
        .any(|b| matches!(b, Block::Paragraph(s) if s.iter().any(|s| s.image.is_some())))
    {
        return blocks;
    }
    let mut out = Vec::new();
    for block in blocks {
        let Block::Paragraph(spans) = block else {
            out.push(block);
            continue;
        };
        let mut line = Vec::new();
        for (i, mut span) in spans.into_iter().enumerate() {
            if i > 0 && line.is_empty() && span.text.starts_with('\n') {
                span.text.remove(0);
                if span.text.is_empty() {
                    continue;
                }
            }
            let image = span.image.is_some();
            line.push(span);
            if image {
                out.push(Block::Paragraph(std::mem::take(&mut line)));
            }
        }
        if !line.is_empty() {
            out.push(Block::Paragraph(line));
        }
    }
    out
}

/// The spans of a file's paragraph as paragraphs that end in an image, or
/// in several side by side, as [`image_paragraphs`] does for one.
pub(crate) fn image_rows(spans: Vec<Span>) -> Vec<Block> {
    if spans.iter().all(|s| s.image.is_none()) {
        return vec![Block::Paragraph(spans)];
    }
    let blank = |s: &Span| s.image.is_none() && s.text.trim_matches(' ').is_empty();
    let mut out = Vec::new();
    let mut line: Vec<Span> = Vec::new();
    let mut spans = spans.into_iter().peekable();
    while let Some(mut span) = spans.next() {
        if line.is_empty() && !out.is_empty() && span.image.is_none() {
            let text = span.text.trim_start_matches(' ');
            span.text = text.strip_prefix('\n').unwrap_or(text).to_owned();
            if span.text.is_empty() {
                continue;
            }
        }
        let image = span.image.is_some();
        line.push(span);
        if !image {
            continue;
        }
        let space = spans.next_if(blank);
        if spans.peek().is_some_and(|s| s.image.is_some()) {
            line.extend(space);
        } else {
            out.push(Block::Paragraph(std::mem::take(&mut line)));
        }
    }
    if !line.is_empty() {
        out.push(Block::Paragraph(line));
    }
    out
}

/// A file's heading, its images before and after its text apart from it. A
/// heading of nothing but images is one still.
pub(crate) fn heading_blocks(level: u8, spans: Vec<Span>) -> Vec<Block> {
    let image = |s: &Span| s.image.is_some();
    let blank = |s: &Span| s.image.is_none() && s.text.trim().is_empty();
    if !spans.iter().any(image) || spans.iter().all(|s| image(s) || blank(s)) {
        return vec![Block::Heading { level, spans }];
    }
    let mut out = Vec::new();
    let mut spans = spans.into_iter().peekable();
    while spans.peek().is_some() {
        let mut text = Vec::new();
        while let Some(span) = spans.next_if(|s| !image(s)) {
            text.push(span);
        }
        crate::html::trim(&mut text);
        if !text.is_empty() {
            out.push(Block::Heading { level, spans: text });
        }
        let mut images = Vec::new();
        while let Some(span) = spans.next_if(|s| image(s) || blank(s)) {
            images.push(span);
        }
        if !images.is_empty() {
            out.extend(image_rows(images));
        }
    }
    out
}

pub(crate) fn plain(text: String) -> Span {
    Span {
        text,
        style: SpanStyle::default(),
        link: None,
        image: None,
        picture: None,
    }
}
