//! Parsed markdown of the chat's items, cached by block so a streaming
//! message reparses only its last block, without GPUI.
//!
//! An item's text is cut into top-level chunks at blank lines where a new
//! block surely starts (see [`chunks`]); each chunk parses on its own and is
//! kept under the item, its index and a hash of its source. Text that a cut
//! could change the meaning of, such as link reference definitions or HTML
//! blocks that may span blank lines, parses whole.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use chasm_markup_view::Part;
use chasm_model::ItemId;
use chasm_protocol::ItemRev;
use markup::fences::{Fence, OpenBlock, columns, nested};
use markup::{Block, Document};

/// Items kept before the least recently used are dropped, unless the
/// transcript shows them.
const CAPACITY: usize = 400;

#[derive(Default)]
pub struct MarkdownCache {
    items: HashMap<ItemId, Entry>,
    clock: u64,
    pins: Pins,
    /// Chunks parsed, for tests.
    #[cfg(test)]
    pub(super) parses: usize,
}

/// Only lookups during projection pin entries for the transcript.
#[derive(Default)]
struct Pins {
    generation: u64,
    projecting: bool,
    count: usize,
}

impl Pins {
    fn mark(&mut self, shown: &mut Option<u64>) {
        if self.projecting && *shown != Some(self.generation) {
            *shown = Some(self.generation);
            self.count += 1;
        }
    }
}

struct Entry {
    /// The text the entry was built from, to skip the work when it repeats.
    source_hash: u64,
    /// The item's revision the text was, to skip even hashing it.
    rev: Option<ItemRev>,
    streaming: bool,
    shown: Option<u64>,
    /// Blocks for incremental parsing while the item streams.
    chunks: Vec<Chunk>,
    parsed: Parsed,
    used: u64,
}

struct Chunk {
    hash: u64,
    /// Its blocks may differ once the text after it is known, or that there
    /// is none.
    provisional: bool,
    blocks: Vec<Block>,
}

/// An item's markdown, as two documents: the settled blocks, and while it
/// streams, the last block, which may still change.
#[derive(Clone, Default)]
pub struct Parsed {
    pub settled: Rc<Document>,
    pub tail: Option<Rc<Document>>,
    /// The parts the text shows in, in order.
    pub parts: Rc<[TextPart]>,
    /// Each part's version, which changes whenever how it draws may change
    /// its height.
    pub vers: Rc<[u64]>,
}

/// What one row of an item's text shows: a [`Part`] of block `block` of
/// the settled document, or of the tail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPart {
    pub tail: bool,
    pub block: usize,
    pub part: Part,
}

impl Parsed {
    fn new(settled: Rc<Document>, tail: Option<Rc<Document>>) -> Self {
        let mut parsed = Self {
            settled,
            tail,
            ..Self::default()
        };
        parsed.parts = parsed.cut().into();
        parsed.vers = parsed.parts.iter().map(|p| parsed.ver(p)).collect();
        parsed
    }

    fn cut(&self) -> Vec<TextPart> {
        let docs = [(false, Some(&self.settled)), (true, self.tail.as_ref())];
        let mut parts = Vec::new();
        for (tail, doc) in docs {
            for (block, b) in doc.into_iter().flat_map(|d| d.blocks.iter().enumerate()) {
                parts.extend(
                    chasm_markup_view::parts(b)
                        .into_iter()
                        .map(|part| TextPart { tail, block, part }),
                );
            }
        }
        parts
    }

    fn doc(&self, tail: bool) -> &Document {
        match (tail, &self.tail) {
            (true, Some(doc)) => doc,
            _ => &self.settled,
        }
    }

    /// How many characters the text draws, as the renderer counts them to
    /// fade them.
    pub fn chars(&self) -> usize {
        [Some(&self.settled), self.tail.as_ref()]
            .into_iter()
            .flatten()
            .flat_map(|doc| chasm_markup_view::doc_texts(doc))
            .map(|text| text.chars().count())
            .sum()
    }

    pub fn block(&self, part: &TextPart) -> &Block {
        &self.doc(part.tail).blocks[part.block]
    }

    /// The block before `part`'s in the whole text.
    pub fn prev(&self, part: &TextPart) -> Option<&Block> {
        match part.block.checked_sub(1) {
            Some(prev) => self.doc(part.tail).blocks.get(prev),
            None if part.tail => self.settled.blocks.last(),
            None => None,
        }
    }

    fn ver(&self, part: &TextPart) -> u64 {
        self.version(part, part.tail)
    }

    /// Stable when the streaming block settles without changing its text.
    pub(super) fn content_version(&self, index: usize) -> Option<u64> {
        self.parts.get(index).map(|part| self.version(part, false))
    }

    fn version(&self, part: &TextPart, tail: bool) -> u64 {
        let is_text = |b: &Block| {
            matches!(
                b,
                Block::Paragraph(_) | Block::Heading { .. } | Block::List(_)
            )
        };
        let mut h = DefaultHasher::new();
        tail.hash(&mut h);
        match (part.part, self.block(part)) {
            (Part::Item(ix), Block::List(list)) => {
                (ix, list.tight, list.start, &list.items[ix]).hash(&mut h);
            }
            (_, block) => block.hash(&mut h),
        }
        // The gap above it.
        if matches!(part.part, Part::Block | Part::Item(0)) {
            self.prev(part).map(is_text).hash(&mut h);
        }
        h.finish()
    }
}

impl MarkdownCache {
    /// Defer eviction until even the last reply has renewed its pin.
    pub fn begin_projection(&mut self) {
        self.pins.generation += 1;
        self.pins.count = 0;
        self.pins.projecting = true;
    }

    pub fn end_projection(&mut self) {
        self.pins.projecting = false;
        self.evict();
    }

    /// Item `id` as last got.
    pub fn peek(&mut self, id: &ItemId) -> Option<Parsed> {
        self.clock += 1;
        let entry = self.items.get_mut(id)?;
        entry.used = self.clock;
        Some(entry.parsed.clone())
    }

    /// [`MarkdownCache::get`] for `text` at revision `rev` of the item, not
    /// looked at again while the revision stays.
    pub fn get_rev(&mut self, id: &ItemId, rev: ItemRev, text: &str, streaming: bool) -> Parsed {
        if let Some(entry) = self.items.get_mut(id)
            && entry.rev == Some(rev)
            && entry.streaming == streaming
        {
            self.clock += 1;
            entry.used = self.clock;
            self.pins.mark(&mut entry.shown);
            return entry.parsed.clone();
        }
        let parsed = self.get(id, text, streaming);
        if let Some(entry) = self.items.get_mut(id) {
            entry.rev = Some(rev);
        }
        parsed
    }

    /// `text` of item `id` parsed. While `streaming`, its last chunk is
    /// [`Parsed::tail`].
    pub fn get(&mut self, id: &ItemId, text: &str, streaming: bool) -> Parsed {
        self.clock += 1;
        let source_hash = hash(text);
        if let Some(entry) = self.items.get_mut(id)
            && entry.source_hash == source_hash
            && entry.streaming == streaming
        {
            entry.used = self.clock;
            self.pins.mark(&mut entry.shown);
            return entry.parsed.clone();
        }
        let old = self.items.remove(id);
        let mut shown = old.as_ref().and_then(|e| e.shown);
        self.pins.mark(&mut shown);
        let ranges = chunks(text, streaming);
        let settled_len = if streaming {
            ranges.len().saturating_sub(1)
        } else {
            ranges.len()
        };
        let (old_chunks, old_settled) = match old {
            Some(e) if e.streaming => {
                let settled_len = e.chunks.len() - usize::from(e.parsed.tail.is_some());
                (e.chunks, Some((settled_len, e.parsed.settled)))
            }
            _ => (Vec::new(), None),
        };
        let mut old_chunks = old_chunks.into_iter();
        let mut chunks = Vec::with_capacity(ranges.len());
        // The settled chunks are the old ones, so their document is too.
        let mut same_settled = old_settled.as_ref().is_some_and(|(n, _)| *n == settled_len);
        for (i, range) in ranges.into_iter().enumerate() {
            // Only the last chunk of a streaming text may go on.
            let growing = streaming && i == settled_len;
            let source = &text[range];
            let h = hash(source);
            let chunk = match old_chunks.next() {
                Some(chunk) if chunk.hash == h && (growing || !chunk.provisional) => chunk,
                _ => {
                    same_settled &= i >= settled_len;
                    #[cfg(test)]
                    {
                        self.parses += 1;
                    }
                    let part = markup::github::parse_reply_part(source, growing);
                    Chunk {
                        hash: h,
                        provisional: part.provisional,
                        blocks: part.document.blocks,
                    }
                }
            };
            chunks.push(chunk);
        }
        let (settled, tail) = if streaming {
            let settled = match old_settled {
                Some((_, doc)) if same_settled => doc,
                _ => Rc::new(Document {
                    blocks: chunks[..settled_len]
                        .iter()
                        .flat_map(|c| c.blocks.iter().cloned())
                        .collect(),
                }),
            };
            let tail = chunks.last().map(|c| {
                Rc::new(Document {
                    blocks: c.blocks.clone(),
                })
            });
            (settled, tail)
        } else {
            let blocks = std::mem::take(&mut chunks)
                .into_iter()
                .flat_map(|c| c.blocks)
                .collect();
            (Rc::new(Document { blocks }), None)
        };
        let parsed = Parsed::new(settled, tail);
        self.items.insert(
            id.clone(),
            Entry {
                source_hash,
                rev: None,
                streaming,
                shown,
                chunks,
                parsed: parsed.clone(),
                used: self.clock,
            },
        );
        if !self.pins.projecting {
            self.evict();
        }
        parsed
    }

    /// Drops the least recently used items the transcript doesn't show,
    /// down to three quarters of [`CAPACITY`] if it can.
    fn evict(&mut self) {
        // Leave room for incidental reads (e.g. find) even when the
        // projection alone fills the cache. Evict in batches.
        let target = (CAPACITY * 3 / 4).max(self.pins.count);
        if self.items.len() <= target + CAPACITY / 4 {
            return;
        }
        let shown = Some(self.pins.generation);
        let mut used: Vec<u64> = (self.items.values())
            .filter(|e| e.shown != shown)
            .map(|e| e.used)
            .collect();
        let excess = self.items.len() - target;
        used.sort_unstable();
        let cutoff = used[excess - 1];
        self.items
            .retain(|_, e| e.shown == shown || e.used > cutoff);
    }
}

/// Prompts kept before the least recently used is dropped: enough for a
/// search to go through a long transcript's prompts, folded and whole,
/// without parsing them again.
const PROMPTS: usize = 4000;

/// A prompt as Markdown, its mentions each whole in a run of plain text.
pub fn parse_prompt(text: &str) -> Document {
    markup::github::parse_prompt(&chasm_model::GithubMention::for_markdown(text))
}

/// Prompts as [`parse_prompt`] reads them, by their text,
/// so a prompt parses once however often it is drawn.
#[derive(Default)]
pub struct PromptDocs {
    docs: HashMap<u64, (Rc<Document>, u64)>,
    clock: u64,
    /// Prompts parsed, for tests.
    parses: usize,
}

impl PromptDocs {
    pub fn get(&mut self, text: &str) -> Rc<Document> {
        self.clock += 1;
        let key = hash(text);
        if let Some((doc, used)) = self.docs.get_mut(&key) {
            *used = self.clock;
            return doc.clone();
        }
        if self.docs.len() >= PROMPTS
            && let Some(oldest) = (self.docs.iter())
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| *key)
        {
            self.docs.remove(&oldest);
        }
        self.parses += 1;
        let doc = Rc::new(parse_prompt(text));
        self.docs.insert(key, (doc.clone(), self.clock));
        doc
    }
}

/// The text of each run of plain text in `blocks`: not code, not a link.
pub fn plain_runs<'a>(blocks: &'a [Block], out: &mut Vec<&'a str>) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) | Block::Heading { spans, .. } => out.extend(
                (spans.iter())
                    .filter(|s| !s.style.code && s.link.is_none())
                    .map(|s| s.text.as_str()),
            ),
            Block::List(list) => {
                for item in &list.items {
                    plain_runs(&item.blocks, out);
                }
            }
            Block::Quote { blocks, .. } | Block::Alert { blocks, .. } => plain_runs(blocks, out),
            _ => {}
        }
    }
}

/// `blocks` with each run of plain text that `shown` has text for in that
/// text.
pub fn reword(blocks: &[Block], shown: &dyn Fn(&str) -> Option<String>) -> Vec<Block> {
    let spans = |spans: &[markup::Span]| -> Vec<markup::Span> {
        (spans.iter())
            .map(
                |s| match (s.style.code || s.link.is_some(), shown(&s.text)) {
                    (false, Some(text)) => markup::Span { text, ..s.clone() },
                    _ => s.clone(),
                },
            )
            .collect()
    };
    (blocks.iter())
        .map(|block| match block {
            Block::Paragraph(s) => Block::Paragraph(spans(s)),
            Block::Heading { level, spans: s } => Block::Heading {
                level: *level,
                spans: spans(s),
            },
            Block::List(list) => Block::List(markup::List {
                items: (list.items.iter())
                    .map(|item| markup::ListItem {
                        task: item.task,
                        blocks: reword(&item.blocks, shown),
                    })
                    .collect(),
                ..list.clone()
            }),
            Block::Quote { blocks, source } => Block::Quote {
                blocks: reword(blocks, shown),
                source: source.clone(),
            },
            other => other.clone(),
        })
        .collect()
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Cuts a reply into top-level chunks that parse alone as they do in the
/// whole text: at a blank line outside a code fence that is followed by a
/// line starting a new block. A cut never goes inside a list, an indented
/// block or a fence. Text that may hold a link reference definition, or an
/// HTML block that may hold blank lines, is one chunk. So is all from a
/// list with a markdown block in it, or with a code block that a less
/// indented line may end, as where those end depends on the list.
/// `streaming` text may go on.
pub fn chunks(text: &str, streaming: bool) -> Vec<Range<usize>> {
    let whole = || std::iter::once(0..text.len()).collect();
    let mut cuts = vec![0];
    // The open block, and how far its fence is indented if maybe in a list.
    let mut fence: Option<(OpenBlock, usize)> = None;
    let mut blank_before = false;
    // The last non-blank line was in a list or indented, or continued one.
    let mut in_list = false;
    let mut cutting = true;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let (indent, trimmed) = indented(line);
        if let Some((block, list_indent)) = &mut fence {
            if trimmed.is_empty() || indent >= *list_indent {
                if block.closes(indent, trimmed) {
                    fence = None;
                }
                blank_before = false;
                continue;
            }
            // This may end the list, and the block with it.
            fence = None;
            cutting = false;
        }
        if trimmed.is_empty() {
            blank_before = true;
            continue;
        }
        if whole_text_line(line, indent) {
            return whole();
        }
        let list_line = indent >= 4 || is_list_marker(trimmed);
        if cutting && blank_before && start > 0 && indent == 0 && !(in_list && list_line) {
            cuts.push(start);
        }
        // A line right after a list's may be a lazy continuation of it.
        in_list = list_line || (in_list && (indent > 0 || !blank_before));
        blank_before = false;
        let item = past_list_markers(trimmed);
        if in_list
            && (indent > 0 || item.len() < trimmed.len())
            && Fence::opened_by(item).is_some_and(|f| f.is_markdown())
        {
            cutting = false;
        }
        if indent < 4 {
            fence = Fence::opened_by(trimmed).map(|fence| {
                let after = text[at..].split_inclusive('\n').map(indented);
                let nests = nested(fence, after).applies(streaming);
                (
                    OpenBlock::new(fence, nests),
                    if in_list { indent } else { 0 },
                )
            });
        }
    }
    let mut ranges: Vec<Range<usize>> = cuts.windows(2).map(|w| w[0]..w[1]).collect();
    ranges.push(*cuts.last().unwrap()..text.len());
    ranges
}

/// The columns `line` is indented by, and its text after that.
fn indented(line: &str) -> (usize, &str) {
    let line = line.trim_end_matches(['\n', '\r']);
    (columns(line, 0), line.trim_start())
}

/// `line` after any list markers it starts with.
fn past_list_markers(mut line: &str) -> &str {
    while is_list_marker(line) {
        let marker = line.find([' ', '\t']).unwrap_or(line.len());
        line = line[marker..].trim_start();
    }
    line
}

/// A line outside a fence that makes the whole text one chunk.
fn whole_text_line(line: &str, indent: usize) -> bool {
    // A link reference definition, possibly inside a container or with a
    // label over several lines, can change any block before it.
    if line.contains("]:") {
        return true;
    }
    if indent > 3 {
        return false;
    }
    let t = line.trim_start();
    let lower = t.get(..8).unwrap_or(t).to_ascii_lowercase();
    // These HTML blocks end only at their closing marker.
    ["<!", "<pre", "<script", "<style", "<textare", "<?"]
        .iter()
        .any(|p| lower.starts_with(p))
}

fn is_list_marker(line: &str) -> bool {
    let bytes = line.as_bytes();
    match bytes.first() {
        Some(b'-' | b'*' | b'+') => bytes.get(1).is_none_or(|b| *b == b' ' || *b == b'\t'),
        Some(b'0'..=b'9') => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            matches!(bytes.get(digits), Some(b'.' | b')'))
                && bytes
                    .get(digits + 1)
                    .is_none_or(|b| *b == b' ' || *b == b'\t')
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_parses_once() {
        let mut docs = PromptDocs::default();
        let first = docs.get("run\n```\nls\n```");
        let again = docs.get("run\n```\nls\n```");
        assert!(Rc::ptr_eq(&first, &again));
        assert_eq!(docs.parses, 1);
        docs.get("other");
        assert_eq!(docs.parses, 2);
    }

    #[test]
    fn rewording_keeps_code_and_links() {
        let doc = markup::github::parse_prompt("see @a and `@a`\n- @a [x](@a)");
        let mut runs = Vec::new();
        plain_runs(&doc.blocks, &mut runs);
        assert_eq!(runs, ["see @a and ", "@a "]);
        let blocks = reword(&doc.blocks, &|run| Some(run.replace("@a", "a")));
        let texts = chasm_markup_view::doc_texts(&Document { blocks });
        assert_eq!(texts, ["see a and @a", "a x"]);
    }

    fn parts(text: &str) -> Vec<&str> {
        chunks(text, false).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn cuts_between_top_level_blocks_only() {
        assert_eq!(
            parts(
                "# Title\n\nOne\ntwo\n\n```rust\nlet a;\n\nlet b;\n```\n\n- a\n\n- b\n\n  more\n\nEnd"
            ),
            vec![
                "# Title\n\n",
                "One\ntwo\n\n",
                "```rust\nlet a;\n\nlet b;\n```\n\n",
                "- a\n\n- b\n\n  more\n\n",
                "End"
            ]
        );
        assert_eq!(parts("1. a\n\n2. b"), vec!["1. a\n\n2. b"]);
        // An indented line may continue the block above; it never starts a chunk.
        assert_eq!(
            parts("Para\n\n    code\n\nEnd"),
            vec!["Para\n\n    code\n\n", "End"]
        );
        assert_eq!(
            parts("See [x].\n\n[x]: /url"),
            vec!["See [x].\n\n[x]: /url"]
        );
        assert_eq!(parts("<!--\n\n-->\n\nText"), vec!["<!--\n\n-->\n\nText"]);
        // A definition is noticed inside a fence only as code.
        assert_eq!(
            parts("```\n[x]: y\n```\n\nEnd"),
            vec!["```\n[x]: y\n```\n\n", "End"]
        );
        // An inline code span opens no fence.
        assert_eq!(parts("```a``` b\n\nEnd"), vec!["```a``` b\n\n", "End"]);
        assert_eq!(parts(""), vec![""]);
    }

    #[test]
    fn chunks_parse_like_the_whole_text() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/markdown-kitchen-sink.md"
        ))
        .unwrap();
        let mut cache = MarkdownCache::default();
        assert!(chunks(&text, false).len() > 10);
        let parsed = cache.get(&ItemId::user("k"), &text, false);
        assert_eq!(*parsed.settled, markup::github::parse(&text));
    }

    #[test]
    fn cut_texts_parse_like_the_whole_text() {
        let cases = [
            "- first\ncontinued\n\n- second",
            "See [x].\n\n> [x]: /url",
            "See [x].\n\n- [x]: /url",
            "See [foo\nbar].\n\n[foo\nbar]: /url",
            "Para\n\n\tcode\n\n\tmore\n\nEnd",
            "```a``` b\n\n```\nx\n\ny\n```\n\nEnd",
            "<!DOCTYPE html>\n\nText",
            "1. a\nlazy\n\n   more\n\nEnd",
        ];
        for text in cases {
            let mut cache = MarkdownCache::default();
            let parsed = cache.get(&ItemId::user("case"), text, false);
            assert_eq!(*parsed.settled, markup::github::parse(text), "{text:?}");
        }
    }

    #[test]
    fn a_streamed_definition_resolves_earlier_links() {
        let mut cache = MarkdownCache::default();
        let id = ItemId::user("d");
        let mut text = String::from("See [x].\n\nMore");
        cache.get(&id, &text, true);
        text.push_str("\n\n[x]: /url");
        let done = cache.get(&id, &text, false);
        assert_eq!(*done.settled, markup::github::parse(&text));
        assert!(cache.items[&id].chunks.is_empty());
        let resumed = cache.get(&id, "Revised", true);
        assert!(resumed.settled.blocks.is_empty());
        assert_eq!(
            **resumed.tail.as_ref().unwrap(),
            markup::github::parse("Revised")
        );
    }

    #[test]
    fn a_revision_seen_is_not_read_again() {
        let mut cache = MarkdownCache::default();
        let id = ItemId::user("r");
        let rev = ItemRev { epoch: 1, n: 1 };
        cache.get_rev(&id, rev, "One.\n\nTwo.", false);
        // Text that differs under the same revision isn't even looked at.
        let same = cache.get_rev(&id, rev, "Other.", false);
        assert_eq!((same.parts.len(), cache.parses), (2, 2));
        let next = cache.get_rev(&id, ItemRev { epoch: 1, n: 2 }, "Other.", false);
        assert_eq!(next.parts.len(), 1);
    }

    #[test]
    fn items_shown_are_kept_past_capacity() {
        let mut cache = MarkdownCache::default();
        let ids: Vec<ItemId> = (0..CAPACITY + 50)
            .map(|n| ItemId::user(&format!("i{n}")))
            .collect();
        cache.begin_projection();
        for id in &ids {
            cache.get(id, "Text.", false);
        }
        cache.end_projection();
        assert_eq!(cache.items.len(), CAPACITY + 50);
        // Shown again, nothing parses again.
        cache.begin_projection();
        for id in &ids {
            cache.get(id, "Text.", false);
        }
        cache.end_projection();
        assert_eq!(cache.parses, CAPACITY + 50);
        for n in 0..CAPACITY {
            cache.get(&ItemId::user(&format!("extra{n}")), "Extra.", false);
        }
        assert!(cache.items.len() <= ids.len() + CAPACITY / 4);
        assert!(ids.iter().all(|id| cache.items.contains_key(id)));

        // Once the transcript shows fewer, the rest go.
        cache.begin_projection();
        cache.get(&ids[0], "Text.", false);
        cache.end_projection();
        assert_eq!(cache.items.len(), CAPACITY * 3 / 4);
        for n in 0..CAPACITY {
            cache.get(&ItemId::user(&format!("other{n}")), "Other.", false);
        }
        assert!(cache.items.len() <= CAPACITY);
        assert!(cache.items.contains_key(&ids[0]));
    }

    #[test]
    fn streaming_reparses_only_the_last_block() {
        let mut cache = MarkdownCache::default();
        let id = ItemId::user("s");
        let mut text = String::from("# Plan\n\nFirst paragraph.\n\nSecond");
        let p = cache.get(&id, &text, true);
        assert_eq!(cache.parses, 3);
        assert_eq!(p.settled.blocks.len(), 2);
        assert!(p.tail.is_some());

        text.push_str(" grows");
        let grown = cache.get(&id, &text, true);
        assert_eq!(cache.parses, 4, "only the tail parsed again");
        assert!(
            Rc::ptr_eq(&p.settled, &grown.settled),
            "settled blocks shared"
        );

        // The same text again is free; finishing settles the tail.
        cache.get(&id, &text, true);
        assert_eq!(cache.parses, 4);
        let done = cache.get(&id, &text, false);
        assert_eq!(cache.parses, 4);
        assert!(done.tail.is_none());
        assert_eq!(*done.settled, markup::github::parse(&text));
    }

    /// Every text of up to `len` of `lines`.
    fn texts(lines: &[&str], len: usize) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut from = 0;
        for _ in 0..len {
            let to = out.len();
            for ix in from..to {
                for line in lines {
                    out.push(format!("{}{line}\n", out[ix]));
                }
            }
            from = to;
        }
        out
    }

    fn whole(parsed: &Parsed) -> Vec<Block> {
        let tail = parsed.tail.iter().flat_map(|doc| &doc.blocks);
        parsed.settled.blocks.iter().chain(tail).cloned().collect()
    }

    #[test]
    fn chunks_of_drafts_parse_like_the_whole_text() {
        let top = ["```md", "```sh", "```", "", "a"];
        let list = ["- a", "  ```md", "  ```sh", "  ```", "", "```", "b"];
        for text in texts(&top, 6).iter().chain(&texts(&list, 5)) {
            for streaming in [false, true] {
                let mut cache = MarkdownCache::default();
                let parsed = cache.get(&ItemId::user("d"), text, streaming);
                let part = markup::github::parse_reply_part(text, streaming);
                assert_eq!(whole(&parsed), part.document.blocks, "{streaming} {text}");
            }
        }
    }

    #[test]
    fn a_streamed_draft_stays_whole() {
        let text = "Intro\n\n```markdown\nHi\n\n```sh\na\n```\n\nmore\n\n~~~md\nx\n~~~\n```\n\n\
                    Then\n\n```md\n```rs\nb\n```\n```\n\n- c\n\n  ```md\n  ```sh\n  d\n  ```\n  ```\n\nEnd";
        let id = ItemId::user("d");
        let mut cache = MarkdownCache::default();
        let done = cache.get(&id, text, false);
        let mut cache = MarkdownCache::default();
        let mut settled = 0;
        for (end, _) in text.char_indices() {
            let parsed = cache.get(&id, &text[..end], true);
            let part = markup::github::parse_reply_part(&text[..end], true);
            assert_eq!(whole(&parsed), part.document.blocks, "{:?}", &text[..end]);
            // What is settled is as it will be, and stays.
            let blocks = &parsed.settled.blocks;
            assert!(blocks.len() >= settled, "{:?}", &text[..end]);
            assert_eq!(blocks[..], done.settled.blocks[..blocks.len()]);
            settled = blocks.len();
        }
        assert_eq!(settled, 4);
        assert_eq!(cache.get(&id, text, false).settled, done.settled);
    }

    #[test]
    fn a_draft_left_open_is_read_again_when_the_reply_ends() {
        let text = "```markdown\n```sh\na\n```\n\nText";
        let id = ItemId::user("o");
        let mut cache = MarkdownCache::default();
        assert_eq!(whole(&cache.get(&id, text, true)).len(), 1);
        let done = cache.get(&id, text, false);
        assert_eq!(*done.settled, markup::github::parse(text));
        assert_eq!(done.settled.blocks.len(), 2);
    }
}
