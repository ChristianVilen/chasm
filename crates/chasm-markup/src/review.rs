//! Comments of a pull request's review.
//!
//! People and bots write them, and an agent may be asked to act on them, so
//! a [`Comment`] holds only what a reader can see. Its card, its copy and
//! its quote to an agent are all made from it and never from the source.

use crate::{
    Alignment, Block, Document, Grid, GridCell, List, ListItem, Span, SpanStyle, Table, github,
    push_span, quote,
};

/// The longest address of a link kept.
const MAX_ADDRESS: usize = 2048;

/// The lines a comment is cut to until the rest of it is asked for.
const SHORT: usize = 12;
/// The lines a comment may have without being cut: what is behind a click is
/// more than the click's own row.
const LONG: usize = 16;
/// The characters a line of a narrow card holds, about.
const LINE: usize = 64;

/// A review comment as GitHub shows it, without its HTML comments, pictures
/// and invisible characters. Its details are open, each under its summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    whole: Document,
    /// Without details, where it has any.
    brief: Option<Document>,
    /// The start of it, where it is long or has details.
    short: Option<Document>,
    only_details: bool,
}

impl Comment {
    pub fn parse(markdown: &str) -> Self {
        let source = markdown.replace("\r\n", "\n").replace('\r', "\n");
        let read = |drop_details, suggested: &[Block]| {
            let mut clean = Clean {
                drop_details,
                suggested,
                dropped: false,
                details: 0,
                says: false,
                quoted: false,
            };
            let blocks = clean.blocks(github::review_blocks(&source, drop_details));
            (blocks, clean.says)
        };
        let (mut blocks, says) = read(false, &[]);
        let lower = source.to_ascii_lowercase();
        let picture = || ["![", "<img"].iter().any(|start| lower.contains(start));
        if blocks.is_empty() && picture() {
            blocks.push(Block::Paragraph(vec![github::plain(
                "(a picture)".to_owned(),
            )]));
        }
        let brief = (lower.contains("<details"))
            .then(|| {
                let mut suggested = Vec::new();
                suggestions(&blocks, &mut suggested);
                read(true, &suggested).0
            })
            .filter(|brief| *brief != blocks);
        let only_details = brief.is_some() && !says;
        let first = match &brief {
            Some(brief) if !only_details => brief,
            _ => &blocks,
        };
        let long = first.iter().map(lines_of).sum::<usize>() > LONG;
        let short = match long {
            true => Some(cut(first, &mut SHORT.clone())),
            false => Some(first.clone()),
        };
        let short = short.filter(|short| *short != blocks);
        let document = |blocks| Document { blocks };
        Comment {
            short: short.map(document),
            brief: brief.map(document),
            whole: document(blocks),
            only_details,
        }
    }

    /// All of it.
    pub fn whole(&self) -> &Document {
        &self.whole
    }

    /// It without what is in `<details>`, however deep, but with the changes
    /// proposed there: suggestions, and diffs that say more than those.
    pub fn brief(&self) -> &Document {
        self.brief.as_ref().unwrap_or(&self.whole)
    }

    /// What a card shows of it at first: the start of a long one, without
    /// details unless they are all it says, and every suggested change.
    pub fn short(&self) -> &Document {
        self.short.as_ref().unwrap_or(&self.whole)
    }

    /// Whether [`whole`](Self::whole) has more than [`short`](Self::short).
    pub fn has_more(&self) -> bool {
        self.short.is_some()
    }

    /// Whether [`whole`](Self::whole) has more than [`brief`](Self::brief).
    pub fn has_details(&self) -> bool {
        self.brief.is_some()
    }

    /// Whether it says nothing in words outside its details.
    pub fn only_details(&self) -> bool {
        self.only_details
    }

    /// Its first line that says something, for a row that stands for it.
    /// `None` if it shows no text.
    pub fn summary(&self) -> Option<String> {
        let brief = &self.brief().blocks;
        (first_line(brief.iter().filter(|b| !is_label(b))))
            .or_else(|| first_line(brief.iter()))
            .or_else(|| first_line(self.whole.blocks.iter()))
    }

    /// It as Markdown, with or without its details. Text isn't escaped, so
    /// it reads as in the document.
    pub fn markdown(&self, details: bool) -> String {
        let document = if details { self.whole() } else { self.brief() };
        write_blocks(&document.blocks)
    }
}

fn first_line<'a>(blocks: impl Iterator<Item = &'a Block>) -> Option<String> {
    let mut suggests = false;
    let mut line = None;
    for block in blocks {
        if matches!(block, Block::Suggestion(_)) {
            suggests = true;
            continue;
        }
        line = (quote::leaves(block, quote::Part::Block).iter())
            .flat_map(|leaf| leaf.text.lines())
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .find(|line| !blank(line));
        if line.is_some() {
            break;
        }
    }
    line.or_else(|| suggests.then(|| "Suggested change".to_owned()))
}

/// Whether `block` only labels the comment, as CodeRabbit's "**Major** ·
/// **Security**" and "_Potential issue_ | _Major_" do.
fn is_label(block: &Block) -> bool {
    let Block::Paragraph(spans) = block else {
        return false;
    };
    if spans.iter().any(|s| s.text.contains('\n')) {
        return false;
    }
    let mut between = (spans.iter()).filter(|s| !s.style.strong && !s.style.emph);
    between.clone().any(|s| s.text.contains(['|', '·']))
        && between.all(|s| !s.text.contains(char::is_alphanumeric))
}

/// Whether `block` is a suggested change or a diff.
fn is_change(block: &Block) -> bool {
    match block {
        Block::Suggestion(_) => true,
        Block::Code { lang, .. } => {
            (lang.as_deref()).is_some_and(|l| l.eq_ignore_ascii_case("diff"))
        }
        _ => false,
    }
}

/// The lines `block` takes in a card, about. A suggested change takes none,
/// as it always shows.
fn lines_of(block: &Block) -> usize {
    if matches!(block, Block::Suggestion(_)) {
        return 0;
    }
    let leaves = quote::leaves(block, quote::Part::Block);
    leaves.iter().map(|leaf| text_lines(&leaf.text)).sum()
}

fn text_lines(text: &str) -> usize {
    let lines = text.lines().map(|line| 1 + line.chars().count() / LINE);
    lines.sum::<usize>().max(1)
}

/// The suggested changes in `blocks`, however deep, added to `out`.
fn suggestions(blocks: &[Block], out: &mut Vec<Block>) {
    pick(blocks, &|b| matches!(b, Block::Suggestion(_)), out);
}

/// The blocks in `blocks`, however deep, that are `wanted`, added to `out`.
fn pick(blocks: &[Block], wanted: &impl Fn(&Block) -> bool, out: &mut Vec<Block>) {
    for block in blocks {
        match block {
            block if wanted(block) => out.push(block.clone()),
            Block::Quote { blocks, .. }
            | Block::Alert { blocks, .. }
            | Block::Details { blocks, .. } => pick(blocks, wanted, out),
            Block::List(list) => (list.items.iter()).for_each(|i| pick(&i.blocks, wanted, out)),
            Block::Grid(grid) => {
                (grid.rows.iter().flatten()).for_each(|cell| pick(&cell.blocks, wanted, out))
            }
            Block::Aligned { block, .. } => pick(std::slice::from_ref(block), wanted, out),
            Block::Paragraph(_)
            | Block::Heading { .. }
            | Block::Code { .. }
            | Block::Suggestion(_)
            | Block::Table(_)
            | Block::Rule
            | Block::Html(_) => {}
        }
    }
}

/// The first `left` lines of `blocks`, and the changes suggested after them.
fn cut(blocks: &[Block], left: &mut usize) -> Vec<Block> {
    let mut out = Vec::new();
    for block in blocks {
        if *left == 0 {
            suggestions(std::slice::from_ref(block), &mut out);
            continue;
        }
        let lines = lines_of(block);
        match block {
            Block::Suggestion(_) => out.push(block.clone()),
            _ if lines <= *left => {
                *left -= lines;
                out.push(block.clone());
            }
            Block::Paragraph(spans) => {
                out.push(Block::Paragraph(cut_spans(spans, *left)));
                *left = 0;
            }
            Block::Code {
                lang,
                filename,
                text,
                ..
            } => {
                let mut kept = Vec::new();
                for line in text.split('\n') {
                    if *left == 0 {
                        break;
                    }
                    *left = left.saturating_sub(text_lines(line));
                    kept.push(line);
                }
                out.push(Block::Code {
                    lang: lang.clone(),
                    filename: filename.clone(),
                    text: kept.join("\n"),
                    trailing_blank_lines: String::new(),
                    closed: false,
                });
            }
            Block::List(list) => {
                let (mut items, mut rest) = (Vec::new(), Vec::new());
                for item in &list.items {
                    match *left {
                        0 => suggestions(&item.blocks, &mut rest),
                        _ => items.push(ListItem {
                            blocks: cut(&item.blocks, left),
                            ..item.clone()
                        }),
                    }
                }
                out.push(Block::List(List {
                    items,
                    ..list.clone()
                }));
                out.append(&mut rest);
            }
            Block::Quote { blocks, source } => {
                let blocks = cut(blocks, left);
                let source = match source.is_empty() {
                    true => String::new(),
                    false => write_blocks(&blocks),
                };
                out.push(Block::Quote { blocks, source });
            }
            Block::Alert { kind, blocks } => out.push(Block::Alert {
                kind: *kind,
                blocks: cut(blocks, left),
            }),
            Block::Table(table) => {
                let row_lines = |row: &Vec<Vec<Span>>| {
                    let text = |cell: &Vec<Span>| cell.iter().map(|s| &*s.text).collect::<String>();
                    (row.iter().map(|cell| text_lines(&text(cell))).max()).unwrap_or(1)
                };
                *left = left.saturating_sub(row_lines(&table.header));
                let mut rows = Vec::new();
                for row in &table.rows {
                    if *left == 0 {
                        break;
                    }
                    *left = left.saturating_sub(row_lines(row));
                    rows.push(row.clone());
                }
                out.push(Block::Table(Table {
                    rows,
                    ..table.clone()
                }));
            }
            Block::Grid(grid) => {
                let (mut rows, mut rest) = (Vec::new(), Vec::new());
                for row in &grid.rows {
                    if *left == 0 {
                        row.iter().for_each(|c| suggestions(&c.blocks, &mut rest));
                        continue;
                    }
                    let lines = |cell: &GridCell| cell.blocks.iter().map(lines_of).sum::<usize>();
                    let lines = row.iter().map(lines).max().unwrap_or(1);
                    *left = left.saturating_sub(lines.max(1));
                    rows.push(row.clone());
                }
                out.push(Block::Grid(Grid {
                    widths: grid.widths.clone(),
                    rows,
                }));
                out.append(&mut rest);
            }
            Block::Heading { .. }
            | Block::Rule
            | Block::Html(_)
            | Block::Aligned { .. }
            | Block::Details { .. } => {
                *left = 0;
                out.push(block.clone());
            }
        }
    }
    out
}

/// The first `lines` lines of `spans`, up to a word's end.
fn cut_spans(spans: &[Span], lines: usize) -> Vec<Span> {
    let text: String = spans.iter().map(|s| &*s.text).collect();
    let (mut end, mut left) = (0, lines);
    for line in text.split_inclusive('\n') {
        let takes = text_lines(line);
        if takes > left {
            let most = line.char_indices().nth(left * LINE);
            let most = &line[..most.map_or(line.len(), |(at, _)| at)];
            end += most.rfind(' ').unwrap_or(most.len());
            break;
        }
        end += line.len();
        left -= takes;
    }
    let mut out = Vec::new();
    for span in spans {
        let part = &span.text[..span.text.len().min(end)];
        end -= part.len();
        push_span(&mut out, part, span.style, span.link.as_deref());
    }
    if let Some(last) = out.last_mut() {
        last.text.truncate(last.text.trim_end().len());
        last.text.push('…');
    }
    out
}

/// What a badge with the text `alt` says: how much its comment matters.
/// Others repeat or decorate the text beside them.
fn rank(alt: &str) -> Option<&str> {
    let end = alt.len().saturating_sub("badge".len());
    let said = match alt.get(end..) {
        Some(last) if last.eq_ignore_ascii_case("badge") => alt[..end].trim_end(),
        _ => alt,
    };
    let is_rank = |word: &str| {
        let level = |rest: &str| rest.len() == 1 && rest.bytes().all(|b| b.is_ascii_digit());
        [
            "blocker", "critical", "high", "major", "medium", "moderate", "minor", "low",
            "trivial", "nit",
        ]
        .contains(&word)
            || word.strip_prefix('p').is_some_and(level)
    };
    let words = said.to_lowercase();
    let mut words = words.split(|c: char| !c.is_alphanumeric());
    let around = ["", "priority", "severity", "security"];
    (words.clone().any(is_rank) && words.all(|w| is_rank(w) || around.contains(&w))).then_some(said)
}

/// What stands for the picture at `url` whose text is `alt`, if that tells
/// what the picture would.
pub(crate) fn picture_says<'a>(alt: &'a str, url: &str) -> Option<&'a str> {
    match says_something(alt, url) {
        true => Some(alt),
        false => rank(alt.trim()),
    }
}

/// Whether `alt`, the text of the picture at `url`, tells what the picture
/// would. A badge's only repeats or decorates the text beside it.
fn says_something(alt: &str, url: &str) -> bool {
    let alt = visible(alt).trim().to_lowercase();
    let url = visible(url).to_lowercase();
    let file = (alt.rsplit_once('.'))
        .is_some_and(|(_, end)| ["png", "jpg", "jpeg", "gif", "svg", "webp"].contains(&end));
    let badge = alt.ends_with("badge")
        || ["shields.io", "//badge", "/badge/", "/badges/", "badge.svg"]
            .iter()
            .any(|part| url.contains(part));
    let generic = ["image", "img", "picture", "screenshot"].contains(&&*alt);
    alt.contains(char::is_alphanumeric) && !file && !badge && !generic
}

/// Characters that show nothing, or that change the order others show in.
fn invisible(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// `text` without its invisible characters.
fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            // Line breaks to some readers, which would end a quote.
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            // Makes the symbol before it an emoji.
            '\u{fe0f}'
                if (out.chars().next_back())
                    .is_some_and(|c| !c.is_ascii() && !c.is_alphanumeric() && c != '\u{fe0f}') =>
            {
                out.push(c)
            }
            c if invisible(c) => {}
            c => out.push(c),
        }
    }
    out
}

fn blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{2800}')
}

/// `text`, which others wrote, as one line without what doesn't show in it.
pub fn visible_line(text: &str) -> String {
    visible(text).replace('\n', " ")
}

/// The address `url` as it is kept, if it is one a card can open.
fn address(url: &str) -> Option<String> {
    let url = visible(url);
    let start = url.split(['/', '?', '#']).next().unwrap_or_default();
    let known = start.split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    });
    if !known {
        return None;
    }
    let mut out = String::with_capacity(url.len());
    for c in url.chars() {
        match c {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            c if c.is_whitespace() => out.push_str("%20"),
            c => out.push(c),
        }
    }
    (out.len() <= MAX_ADDRESS).then_some(out)
}

/// Leaves of blocks only what shows.
struct Clean<'a> {
    /// Of details, only the changes proposed in them stay, with the summary
    /// if they hold nothing else.
    drop_details: bool,
    /// The comment's suggested changes. A diff in details that is one of
    /// them again doesn't stay.
    suggested: &'a [Block],
    /// Whether something of the details around the blocks was dropped.
    dropped: bool,
    /// How many details the blocks are in.
    details: usize,
    /// Whether anything but a change was outside details.
    says: bool,
    /// Whether the blocks are in a quote.
    quoted: bool,
}

impl Clean<'_> {
    /// Whether `block`, which is in details, stays without them.
    fn stays(&self, block: &Block) -> bool {
        if !is_change(block) {
            return false;
        }
        let Block::Code { text, .. } = block else {
            return true;
        };
        let other = ["-", "+++", "@@", "diff ", "index ", "\\"];
        let new: Vec<_> = (text.lines())
            .filter(|line| !other.iter().any(|start| line.starts_with(start)))
            .map(|line| line.get(1..).unwrap_or_default().to_owned())
            .collect();
        !self.suggested.contains(&Block::Suggestion(new))
    }

    fn blocks(&mut self, blocks: Vec<Block>) -> Vec<Block> {
        let mut out = Vec::new();
        for mut block in blocks {
            while let Block::Aligned { block: inner, .. } = block {
                block = *inner;
            }
            match block {
                Block::Details {
                    summary, blocks, ..
                } => {
                    let around = std::mem::replace(&mut self.dropped, false);
                    self.details += 1;
                    let blocks = self.blocks(blocks);
                    self.details -= 1;
                    let all =
                        !self.dropped && !blocks.is_empty() && blocks.iter().all(|b| self.stays(b));
                    self.dropped = around;
                    if self.drop_details && !all {
                        self.dropped = true;
                        pick(&blocks, &|b| self.stays(b), &mut out);
                    } else {
                        out.extend(titled(&clean_spans(&summary), &blocks));
                        out.extend(blocks);
                    }
                }
                block => {
                    let Some(block) = self.block(block) else {
                        continue;
                    };
                    // What these hold counts by itself.
                    let holds = matches!(
                        block,
                        Block::Quote { .. } | Block::Alert { .. } | Block::List(_) | Block::Grid(_)
                    );
                    self.says |= self.details == 0 && !holds && !is_change(&block);
                    out.push(block);
                }
            }
        }
        out
    }

    // Every kind of block is named, so that a new one is thought of here.
    fn block(&mut self, block: Block) -> Option<Block> {
        Some(match block {
            Block::Paragraph(spans) => Block::Paragraph(some(clean_spans(&spans))?),
            Block::Heading { level, spans } => Block::Heading {
                level,
                spans: some(clean_spans(&spans))?,
            },
            Block::List(List {
                start,
                tight,
                items,
            }) => {
                let mut kept = Vec::new();
                for ListItem { task, blocks } in items {
                    let empty = blocks.is_empty();
                    let blocks = self.blocks(blocks);
                    // A number stays, as the text may refer to it.
                    if empty || !blocks.is_empty() || start.is_some() {
                        kept.push(ListItem { task, blocks });
                    }
                }
                if kept.iter().all(|item| item.blocks.is_empty()) {
                    return None;
                }
                Block::List(List {
                    start,
                    tight,
                    items: kept,
                })
            }
            Block::Quote { blocks, .. } => {
                let around = std::mem::replace(&mut self.quoted, true);
                let blocks = self.blocks(blocks);
                self.quoted = around;
                let blocks = some(blocks)?;
                // As written, it would hold what was dropped.
                let source = match self.quoted {
                    true => String::new(),
                    false => write_blocks(&blocks),
                };
                Block::Quote { blocks, source }
            }
            Block::Alert { kind, blocks } => Block::Alert {
                kind,
                blocks: some(self.blocks(blocks))?,
            },
            Block::Code {
                lang, text, closed, ..
            } => Block::Code {
                lang: lang.filter(|lang| {
                    let name = |b: u8| b.is_ascii_alphanumeric() || b"+#-_.".contains(&b);
                    lang.len() <= 20 && lang.bytes().all(name)
                }),
                // Not every card shows it.
                filename: None,
                text: visible(&text),
                trailing_blank_lines: String::new(),
                closed,
            },
            Block::Suggestion(lines) => {
                let line = |line: &String| visible(line).replace('\n', " ");
                Block::Suggestion(lines.iter().map(line).collect())
            }
            Block::Table(table) => {
                let row = |cells: Vec<Vec<Span>>| cells.iter().map(|c| clean_spans(c)).collect();
                let (header, rows): (Vec<_>, Vec<Vec<_>>) =
                    (row(table.header), table.rows.into_iter().map(row).collect());
                if header
                    .iter()
                    .chain(rows.iter().flatten())
                    .all(Vec::is_empty)
                {
                    return None;
                }
                Block::Table(Table {
                    alignments: table.alignments,
                    header,
                    rows,
                })
            }
            Block::Rule => Block::Rule,
            Block::Html(text) => Block::Html(Some(visible(&text)).filter(|t| !blank(t))?),
            // What these hold is taken out of them.
            Block::Aligned { .. } | Block::Details { .. } => return None,
            Block::Grid(Grid { widths, rows }) => {
                let mut cell = |cell: GridCell| GridCell {
                    blocks: self.blocks(cell.blocks),
                    ..cell
                };
                let rows: Vec<Vec<_>> = (rows.into_iter())
                    .map(|row| row.into_iter().map(&mut cell).collect())
                    .collect();
                if rows.iter().flatten().all(|cell| cell.blocks.is_empty()) {
                    return None;
                }
                Block::Grid(Grid { widths, rows })
            }
        })
    }
}

/// The line over details that hold `blocks`: their `summary`, or as browsers
/// call them without one. None for details with nothing in them.
fn titled(summary: &[Span], blocks: &[Block]) -> Option<Block> {
    let mut title = Vec::new();
    for span in summary {
        let style = SpanStyle {
            strong: true,
            ..span.style
        };
        push_span(&mut title, &span.text, style, span.link.as_deref());
    }
    if title.is_empty() && !blocks.is_empty() {
        let style = SpanStyle {
            strong: true,
            ..SpanStyle::default()
        };
        push_span(&mut title, "Details", style, None);
    }
    some(title).map(Block::Paragraph)
}

fn some<T>(items: Vec<T>) -> Option<Vec<T>> {
    (!items.is_empty()).then_some(items)
}

/// The spans that show, none if they are all blank. A link around nothing
/// that shows is dropped.
fn clean_spans(spans: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for run in links(spans) {
        let shows = run.iter().any(|s| !blank(&visible(&s.text)));
        let link = (run[0].link.as_deref()).filter(|_| shows).and_then(address);
        for span in run {
            push_span(&mut out, &visible(&span.text), span.style, link.as_deref());
        }
    }
    if out.iter().all(|s| blank(&s.text)) {
        out.clear();
    }
    out
}

/// `spans` by the link they are in.
fn links(spans: &[Span]) -> impl Iterator<Item = &[Span]> {
    spans.chunk_by(|a, b| a.link == b.link)
}

fn write_blocks(blocks: &[Block]) -> String {
    joined(blocks, "\n\n")
}

fn joined(blocks: &[Block], between: &str) -> String {
    let texts = blocks.iter().map(write_block).filter(|t| !t.is_empty());
    texts.collect::<Vec<_>>().join(between)
}

fn write_block(block: &Block) -> String {
    match block {
        Block::Paragraph(spans) => write_spans(spans),
        Block::Heading { level, spans } => {
            let text = write_spans(spans).replace('\n', " ");
            format!("{} {text}", "#".repeat(*level as usize))
        }
        Block::List(list) => {
            let between = if list.tight { "\n" } else { "\n\n" };
            let items = list.items.iter().enumerate().map(|(ix, item)| {
                let (marker, width) = quote::marker(list, item, ix);
                prefixed(&joined(&item.blocks, between), &marker, &" ".repeat(width))
            });
            items.collect::<Vec<_>>().join(between)
        }
        Block::Quote { blocks, .. } => prefixed(&write_blocks(blocks), "> ", "> "),
        Block::Alert { kind, blocks } => {
            let label = kind.label().to_uppercase();
            let text = format!("[!{label}]\n{}", write_blocks(blocks));
            prefixed(&text, "> ", "> ")
        }
        Block::Code { lang, text, .. } => {
            let lines = (!text.is_empty()).then(|| text.split('\n'));
            let lang = lang.as_deref().unwrap_or_default();
            fenced(lang, lines.into_iter().flatten())
        }
        Block::Suggestion(lines) => fenced("suggestion", lines.iter().map(|l| &**l)),
        Block::Table(table) => {
            let row = |cells: &Vec<Vec<Span>>| {
                let cell = |cell: &Vec<Span>| {
                    let text = write_spans(cell);
                    text.replace('|', "\\|").replace('\n', "<br>")
                };
                format!(
                    "| {} |",
                    cells.iter().map(cell).collect::<Vec<_>>().join(" | ")
                )
            };
            let rule = table.alignments.iter().map(|align| match align {
                Alignment::None => " --- |",
                Alignment::Left => " :--- |",
                Alignment::Center => " :---: |",
                Alignment::Right => " ---: |",
            });
            let head = [row(&table.header), format!("|{}", rule.collect::<String>())];
            let rows = head.into_iter().chain(table.rows.iter().map(row));
            rows.collect::<Vec<_>>().join("\n")
        }
        Block::Rule => "---".to_owned(),
        Block::Html(text) => text.clone(),
        Block::Aligned { block, .. } => write_block(block),
        Block::Details { blocks, .. } => write_blocks(blocks),
        // A cell can hold any blocks, which a Markdown table can't.
        Block::Grid(grid) => {
            let cells = grid.rows.iter().flatten().map(|c| write_blocks(&c.blocks));
            let cells: Vec<_> = cells.filter(|t| !t.is_empty()).collect();
            cells.join("\n\n")
        }
    }
}

/// `lines` as a code block no line of them ends.
pub fn fenced<'a>(info: &str, lines: impl Iterator<Item = &'a str> + Clone) -> String {
    let runs = lines
        .clone()
        .flat_map(|line| line.split(|c| c != '`').map(str::len));
    let fence = "`".repeat(runs.max().unwrap_or(0).max(2) + 1);
    let mut out = format!("{fence}{info}\n");
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out + &fence
}

/// `text` with `first` before its first line and `rest` before the others.
fn prefixed(text: &str, first: &str, rest: &str) -> String {
    let lines = text.split('\n').enumerate().map(|(ix, line)| {
        let prefix = if ix == 0 { first } else { rest };
        match line.is_empty() {
            true => prefix.trim_end().to_owned(),
            false => format!("{prefix}{line}"),
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Whether a style has a mark, and the mark.
type Mark = (fn(&SpanStyle) -> bool, &'static str);

/// The marks of a style, the outermost first.
const MARKS: [Mark; 3] = [
    (|s| s.strong, "**"),
    (|s| s.emph, "_"),
    (|s| s.strike, "~~"),
];

fn write_spans(spans: &[Span]) -> String {
    let same_link = |a: &Span, b: &Span| a.link.is_some() && a.link == b.link;
    let runs: Vec<&[Span]> = spans.chunk_by(same_link).collect();
    write_runs(&runs, &MARKS)
}

/// `runs`, each a link or a span outside one, with one pair of each of
/// `marks` around all neighbours that have it: a mark that ends where the
/// next starts would show.
fn write_runs(runs: &[&[Span]], marks: &[Mark]) -> String {
    let Some(((has, mark), inner)) = marks.split_first() else {
        return runs.iter().map(|run| write_run(run)).collect();
    };
    let marked = |run: &[Span]| run.iter().all(|s| has(&s.style));
    let parts = runs.chunk_by(|a, b| marked(a) == marked(b)).map(|part| {
        let text = write_runs(part, inner);
        // Marks next to a space mark nothing.
        let shown = text.trim();
        match marked(part[0]) && !shown.is_empty() {
            true => text.replacen(shown, &format!("{mark}{shown}{mark}"), 1),
            false => text,
        }
    });
    parts.collect()
}

/// A link or a span outside one, without the marks around all of it.
fn write_run(run: &[Span]) -> String {
    let Some(to) = run[0].link.as_deref() else {
        return write_text(&run[0]);
    };
    let mut inside = run.to_vec();
    let all = |has: fn(&SpanStyle) -> bool| run.iter().all(|s| has(&s.style));
    let (strong, emph, strike) = (all(|s| s.strong), all(|s| s.emph), all(|s| s.strike));
    for span in &mut inside {
        span.link = None;
        span.style.strong &= !strong;
        span.style.emph &= !emph;
        span.style.strike &= !strike;
    }
    let text = write_spans(&inside);
    let shown: String = run.iter().map(|s| &*s.text).collect();
    match to {
        to if is_address(&shown, to) => text,
        to if to.contains(['(', ')']) => format!("[{text}](<{to}>)"),
        to => format!("[{text}]({to})"),
    }
}

/// Whether `text` is the address `to`, as it is for a bare one.
fn is_address(text: &str, to: &str) -> bool {
    text == to
        || (text.starts_with("www.") && to.strip_prefix("http://") == Some(text))
        || (text.contains('@') && to.strip_prefix("mailto:") == Some(text))
}

/// The text of `span`, as code if it is.
fn write_text(span: &Span) -> String {
    let text = &*span.text;
    match span.style.code && !text.is_empty() {
        // Markdown takes a space off both ends.
        true if text.starts_with(' ') && text.ends_with(' ') && !blank(text) => {
            quote::inline_code(&format!(" {text} "))
        }
        true => quote::inline_code(text),
        false => text.to_owned(),
    }
}
