//! Find in the transcript: `find` while a chat has focus opens a bar over its
//! top right corner (`.findbar`).
//!
//! It searches the text the transcript draws as selectable paragraphs:
//! prompts and their open pasted texts, replies, plans, and tool calls'
//! headers, input and output, each paragraph as [`selectable`] keys it.
//! The text comes from the timeline, the parsed markdown and what was read
//! of outputs and pastes, not from drawn rows, so rows the list hasn't
//! laid out are searched too, as are a folded prompt whole and the calls
//! of a closed card or run. Output not read whole is searched as far as it
//! was read, and the bar says so. While a query is open, the main scope's
//! earlier pages load one after another until the transcript's start is
//! shown; until then the count says more may come.
//!
//! ↵ steps to the next match down the transcript and ⇧↵ to the one up,
//! wrapping. A step opens what hides the match, scrolls its row into view
//! and, once it is laid out, centers the match's line, scrolling the well
//! it is in first. Esc closes the bar and gives focus back to where it
//! was.
//!
//! [`selectable`]: chasm_ui::selectable

use crate::chat::viewer::ImageHost as _;
use std::collections::HashMap;
use std::ops::Range;

use chasm_editor::{Editor, EditorEvent};
use chasm_model::{ItemBody, ItemId, ItemStatus, ScopeId, SpoolPos};
use chasm_protocol::TimelineRow;
use chasm_ui::selectable::{FoundParagraphs, FoundRanges, Key, Pos};
use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, Focusable, Subscription, Window, actions, div,
    prelude::*,
};

pub(super) use chasm_ui::find_bar::{self, query_style};

use super::ChatView;
use super::model::{Row, RowKey};
use super::rows::Well;
use crate::icons::covers_ink;
use crate::style;
use crate::style::Typed as _;

actions!(
    chat,
    [
        /// Opens the transcript's find bar, or selects its query.
        FindInChat,
        /// The next match down the transcript.
        FindNext,
        /// The next match up the transcript.
        FindPrevious,
        /// Closes the find bar.
        CloseFind,
    ]
);

/// A chat's key context, around its transcript and composer.
pub const CHAT_CONTEXT: &str = "Chat";
/// The find bar's key context.
pub(super) const FIND_CONTEXT: &str = "ChatFind";

/// Binds the find bar's keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    find_bar::bind_keys(cx, FIND_CONTEXT, FindNext, FindPrevious, CloseFind);
}

/// One match: where it is in the transcript and in its paragraph.
struct Hit {
    /// The row it is in, by index and key.
    row: usize,
    key: RowKey,
    /// Its paragraph's selection key.
    para: Key,
    /// Bytes of the paragraph's text.
    range: Range<usize>,
    /// In a folded prompt, how much of its text shows: up to its
    /// paragraph `.0`, of which the first `.1` bytes.
    folded: Option<(usize, usize)>,
    /// The tool card it is in, which opens to show it, if it is in one.
    /// A call of a closed run shows on a row of its own once the run
    /// opens; until then `key` is that row's and `row` the run's.
    card: bool,
    /// The well of `key`'s row it is in, which scrolls on its own.
    well: Option<Well>,
}

/// One entry per projected row, including those with no matches. A page
/// prepend moves the rows and their cumulative counts, not the ranges.
#[derive(Default)]
struct Hits {
    rows: Vec<(RowKey, RowHits)>,
    highlights: FoundParagraphs,
}

struct RowHits {
    ver: u64,
    /// A separate card is searched as if open. Toggling its disclosure
    /// changes the row version but leaves the tool revision alone.
    tool_rev: Option<chasm_protocol::ItemRev>,
    /// Rendered text of a prompt with mentions or pasted text can change
    /// independently of its revision. Keep a fingerprint, not another copy.
    prompt: Option<u64>,
    end: usize,
    paras: Vec<ParaHits>,
    folded: Option<(usize, usize)>,
    unread: bool,
    outputs: Vec<(ItemId, SpoolPos, bool)>,
}

struct ParaHits {
    slot: usize,
    n: usize,
    card: Option<RowKey>,
    well: Option<Well>,
    /// Exclusive match index in the transcript.
    end: usize,
    ranges: FoundRanges,
}

impl ParaHits {
    fn first(&self) -> usize {
        self.end - self.ranges.len()
    }
}

impl Hits {
    fn len(&self) -> usize {
        self.rows.last().map_or(0, |(_, r)| r.end)
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of matches before the given row.
    fn before(&self, row: usize) -> usize {
        self.rows[..row.min(self.rows.len())]
            .last()
            .map_or(0, |(_, r)| r.end)
    }

    fn get(&self, index: usize) -> Option<Hit> {
        let row = self.rows.partition_point(|(_, r)| r.end <= index);
        let (key, r) = self.rows.get(row)?;
        let p = &r.paras[r.paras.partition_point(|p| p.end <= index)];
        Some(Hit {
            row,
            key: p.card.as_ref().unwrap_or(key).clone(),
            para: (row * 2 + p.slot, p.n),
            range: p.ranges[index - p.first()].clone(),
            folded: r.folded,
            card: p.card.is_some(),
            well: p.well,
        })
    }

    /// Find the occurrence and its current key. An inline card's run
    /// is named by its only call, the same id as its separate item row.
    fn position(&self, hit: &Hit, start: usize) -> Option<(usize, &RowKey)> {
        for (key, row) in &self.rows[start..] {
            for p in &row.paras {
                let key = p.card.as_ref().unwrap_or(key);
                let same = match (&hit.key, key) {
                    (RowKey::Run(a, x), RowKey::Item(b, y))
                    | (RowKey::Item(a, x), RowKey::Run(b, y)) => {
                        hit.card && p.card.is_some() && a == b && x == y
                    }
                    _ => key == &hit.key,
                };
                if same
                    && (p.slot, p.n) == (hit.para.0 % 2, hit.para.1)
                    && let Ok(i) = p.ranges.binary_search_by_key(&hit.range.start, |r| r.start)
                {
                    return Some((p.first() + i, key));
                }
            }
        }
        None
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = Hit> + '_ {
        (0..self.len()).map(|i| self.get(i).unwrap())
    }
}

/// A paragraph of a row's searchable text.
#[derive(Hash)]
struct Para {
    /// Its body slot: 0 or 1, the row's two selection bodies.
    slot: usize,
    /// Its number in the body.
    n: usize,
    text: String,
    /// The tool card it is in, if any, by its row's key; for a call of a
    /// closed run, the row it has once the run opens.
    card: Option<RowKey>,
    well: Option<Well>,
}

/// The searchable text of a row.
#[derive(Default)]
struct RowText {
    tool_rev: Option<chasm_protocol::ItemRev>,
    paras: Vec<Para>,
    /// For a folded prompt, how much of its text shows, as in [`Hit`].
    folded: Option<(usize, usize)>,
    /// Prompt decorations and pasted text can change without a new row version.
    volatile: bool,
    /// Whether a tool output in it is searched only as far as it was read.
    unread: bool,
    /// Full outputs can arrive independently of the timeline revision.
    outputs: Vec<(ItemId, SpoolPos, bool)>,
}

impl RowText {
    /// `texts` as paragraphs of body slot `slot`, numbered from 1 as the
    /// markup renderer numbers them.
    fn numbered(slot: usize, texts: Vec<String>) -> Vec<Para> {
        (texts.into_iter().enumerate())
            .map(|(i, text)| Para {
                slot,
                n: i + 1,
                text,
                card: None,
                well: None,
            })
            .collect()
    }

    fn search(self, query: &str, ver: u64, old: Option<RowHits>) -> RowHits {
        let prompt = self
            .volatile
            .then(|| super::model::rehash(ver, (&self.paras, self.folded)));
        if let Some(old) = old
            && old.prompt == prompt
        {
            return old;
        }
        let paras = self
            .paras
            .into_iter()
            .filter_map(|p| {
                let ranges = matches(&p.text, query);
                (!ranges.is_empty()).then(|| ParaHits {
                    slot: p.slot,
                    n: p.n,
                    card: p.card,
                    well: p.well,
                    end: 0,
                    ranges: ranges.into(),
                })
            })
            .collect();
        RowHits {
            ver,
            tool_rev: self.tool_rev,
            prompt,
            end: 0,
            paras,
            folded: self.folded,
            unread: self.unread,
            outputs: self.outputs,
        }
    }
}

pub(super) struct Find {
    editor: Entity<Editor>,
    query: String,
    hits: Hits,
    pub current: Option<usize>,
    /// Earlier pages are still to load, so more matches may come.
    partial: bool,
    /// Some tool output is searched only as far as it was read.
    unread: bool,
    /// The current match was opened up and is to be revealed once the
    /// rows show it.
    opening: bool,
    /// [`super::attachments::texts_settled`] when it last searched, as an
    /// open pasted text read since may match.
    pub texts_settled: u64,
    #[cfg(test)]
    searched: usize,
    /// Directories used to shorten tool commands and paths.
    dirs: Vec<String>,
    /// What had focus when the bar opened.
    restore: Option<FocusHandle>,
    _edits: Subscription,
}

impl Find {
    /// What the find field holds.
    #[cfg(test)]
    pub(super) fn field_text<'a>(&self, cx: &'a gpui::App) -> &'a str {
        self.editor.read(cx).text()
    }

    /// The bar with `query` in its field.
    fn new(query: &str, cx: &mut Context<ChatView>) -> Self {
        let editor = cx.new(|cx| chasm_ui::theme::editor(query, |_| query_style(), cx));
        let edits = cx.subscribe(&editor, |this: &mut ChatView, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.find_edited(cx);
            }
        });
        Self {
            editor,
            query: query.to_owned(),
            hits: Hits::default(),
            current: None,
            partial: false,
            unread: false,
            opening: false,
            texts_settled: 0,
            #[cfg(test)]
            searched: 0,
            dirs: Vec::new(),
            restore: None,
            _edits: edits,
        }
    }

    /// The count to show, and whether it says nothing matches.
    fn count(&self) -> Option<(String, bool)> {
        if self.query.is_empty() {
            return None;
        }
        let more = if self.partial { "+" } else { "" };
        Some(match (self.current, self.hits.len()) {
            (_, 0) if self.partial => ("Searching…".to_owned(), false),
            (_, 0) => ("No matches".to_owned(), true),
            (Some(i), n) => (format!("{}/{n}{more}", i + 1), false),
            (None, n) => (format!("{n}{more}"), false),
        })
    }
}

/// The ranges of `hay` that match `needle` in either case, in order and
/// without overlapping. Offsets are `hay`'s own, whatever lowercasing
/// does to lengths.
pub(crate) fn matches(hay: &str, needle: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    if needle.is_ascii() && hay.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        let mut at = 0;
        while at + n.len() <= h.len() {
            if h[at..at + n.len()].eq_ignore_ascii_case(n) {
                out.push(at..at + n.len());
                at += n.len();
            } else {
                at += 1;
            }
        }
        return out;
    }
    let folded: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let mut starts = hay.char_indices().map(|(i, _)| i).peekable();
    while let Some(start) = starts.next() {
        let mut want = folded.iter();
        let mut end = start;
        let mut chars = hay[start..].char_indices();
        let found = loop {
            if want.as_slice().is_empty() {
                break true;
            }
            let Some((i, c)) = chars.next() else {
                break false;
            };
            if !c.to_lowercase().all(|l| want.next() == Some(&l)) {
                break false;
            }
            end = start + i + c.len_utf8();
        };
        if found && end > start {
            out.push(start..end);
            while starts.peek().is_some_and(|&next| next < end) {
                starts.next();
            }
        }
    }
    out
}

impl ChatView {
    /// Opens the find bar, or selects its query if open.
    pub(super) fn open_find(
        &mut self,
        _: &FindInChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A session not yet run has no transcript; one being rewound has
        // the rewind dock's keys only.
        if self.blank_facts(cx).is_some() || self.rewinding() {
            return;
        }
        // Not behind the image viewer or the output view.
        self.dismiss_viewer(window, cx);
        self.dismiss_output(window, cx);
        self.dismiss_pasted(window, cx);
        if self.find.is_none() {
            let mut find = Find::new("", cx);
            find.restore = window.focused(cx);
            self.find = Some(find);
        }
        let editor = self.find.as_ref().map(|f| f.editor.clone());
        if let Some(editor) = editor {
            let len = editor.read(cx).text().len();
            editor.update(cx, |e, cx| e.select_range(0..len, cx));
            window.focus(&editor.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// The open bar's query field.
    pub(super) fn find_editor(&self) -> Option<Entity<Editor>> {
        self.find.as_ref().map(|f| f.editor.clone())
    }

    /// Opens the find bar on the first of `phrases` that rows `rows` draw,
    /// at its first match there. Whether they draw one.
    pub(super) fn find_in(
        &mut self,
        rows: Range<usize>,
        phrases: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        let all = std::mem::take(&mut self.rows);
        let texts: Vec<_> = (all[rows.clone()].iter())
            .map(|row| self.row_text(row, cx))
            .collect();
        self.rows = all;
        let drawn = |phrase: &&String| {
            (texts.iter().flat_map(|t| &t.paras)).any(|p| !matches(&p.text, phrase).is_empty())
        };
        let Some(phrase) = phrases.iter().find(drawn) else {
            return false;
        };
        let mut find = Find::new(phrase, cx);
        find.restore = self.find.take().and_then(|f| f.restore);
        self.find = Some(find);
        self.search(0, cx);
        if let Some(find) = &mut self.find {
            find.current = Some(find.hits.before(rows.start));
        }
        self.show_found(None, cx);
        true
    }

    /// Closes the find bar, its matches no longer tinted, and gives focus
    /// back.
    pub(super) fn close_find(
        &mut self,
        _: &CloseFind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.take() else {
            return;
        };
        self.selection.update(cx, |s, cx| {
            s.set_found(FoundParagraphs::default(), None, false, cx)
        });
        // While the agent asks, focus goes where the question's keys work.
        let back = if self.asking(cx) {
            Some(self.selection.focus_handle(cx))
        } else {
            find.restore
                .filter(|_| self.mode == super::Mode::Active)
                .or_else(|| self.composer_focus(cx))
        };
        if let Some(handle) = back {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_find(true, cx);
    }

    fn find_previous(&mut self, _: &FindPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step_find(false, cx);
    }

    /// Moves to the next match down the transcript, or up, wrapping.
    pub(super) fn step_find(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let n = find.hits.len();
        if n == 0 {
            return;
        }
        find.current = Some(match (find.current, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        self.show_found(None, cx);
    }

    fn find_edited(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        find.query = find.editor.read(cx).text().to_owned();
        find.hits = Hits::default();
        find.current = None;
        find.opening = false;
        self.search(0, cx);
        // A new query starts at the last match at or above the view's
        // bottom, nearest what was being read.
        let bottom = self.last_visible_row();
        let Some(find) = &mut self.find else { return };
        if !find.hits.is_empty() {
            let at = find.hits.before(bottom + 1);
            find.current = Some(at.saturating_sub(1));
            self.show_found(None, cx);
        } else {
            self.publish_found(false, cx);
        }
        cx.notify();
    }

    /// The last row at least partly in view, as last laid out.
    pub(super) fn last_visible_row(&self) -> usize {
        self.rows_in_view()
            .map_or(self.rows.len().saturating_sub(1), |(_, last)| last)
    }

    /// Searches the rows again after they changed, keeping the current
    /// match where it still is, and loads the next earlier page while
    /// there is one.
    pub(super) fn refresh_find(&mut self, cx: &mut Context<Self>) {
        self.refresh_find_from(0, cx);
    }

    pub(super) fn refresh_find_from(&mut self, start: usize, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        if find.query.is_empty() {
            return;
        }
        let was = find.current.and_then(|i| find.hits.get(i));
        let open_card = was.as_ref().is_some_and(|hit| {
            hit.card && find.hits.rows[hit.row].0 == hit.key && self.model.is_open(&hit.key)
        });
        let had = !find.hits.is_empty();
        let start = self.search(start, cx);
        let Some(find) = &mut self.find else { return };
        if !had && !find.hits.is_empty() {
            // The first matches, found on a page that came in: they are
            // gone to as a new query's are.
            let bottom = self.last_visible_row();
            let Some(find) = &mut self.find else { return };
            let at = find.hits.before(bottom + 1);
            find.current = Some(at.saturating_sub(1));
            self.show_found(None, cx);
            return;
        }
        // The match being read stays current while it is there; gone, the
        // next one in its row or after, by row identity.
        let opening = std::mem::take(&mut find.opening);
        if was.as_ref().is_some_and(|hit| hit.row < start) {
            if opening {
                self.show_found(None, cx);
            } else {
                self.publish_found(false, cx);
            }
            return;
        }
        if let Some(hit) = &was
            && let Some((index, key)) = find.hits.position(hit, start)
        {
            find.current = Some(index);
            if open_card && *key != hit.key {
                self.show_found((!opening).then_some(hit), cx);
                return;
            }
        } else {
            find.current = was.and_then(|hit| {
                let row = self.rows.iter().position(|r| r.key == hit.key)?;
                let hits = &find.hits;
                (!hits.is_empty()).then(|| hits.before(row).min(hits.len() - 1))
            });
        }
        if opening && find.current.is_some() {
            self.show_found(None, cx);
            return;
        }
        self.publish_found(false, cx);
    }

    /// A reveal leaves all match offsets before its first row intact.
    /// Search from there, rebuilding the suffix whose row indexes or
    /// cumulative match counts may have shifted.
    fn search(&mut self, start: usize, cx: &mut Context<Self>) -> usize {
        let dirs = self.dirs();
        let Some(find) = &mut self.find else { return 0 };
        let query = find.query.clone();
        let mut hits = std::mem::take(&mut find.hits);
        let start = if find.dirs != dirs || query.is_empty() {
            0
        } else {
            start.min(hits.rows.len())
        };
        let mut old: HashMap<_, _> = hits.rows.drain(start..).collect();
        if find.dirs != dirs {
            old.clear();
            find.dirs = dirs;
        }
        // A reply reveal cannot change tool output availability.
        // Output fetches invalidate the full projection.
        let mut unread = start > 0 && find.unread;
        let older = !query.is_empty() && self.has_older(cx);
        if !query.is_empty() {
            let rows = std::mem::take(&mut self.rows);
            hits.rows.reserve(rows.len() - start);
            let kept = hits
                .highlights
                .partition_point(|((body, _), _)| *body < start * 2);
            let mut highlights = Vec::new();
            for (ix, row) in rows.iter().enumerate().skip(start) {
                let cached = old.remove(&row.key).filter(|hits| {
                    (hits.ver == row.ver || self.same_tool(row, hits, cx))
                        && hits
                            .outputs
                            .iter()
                            .all(|(id, pos, loaded)| self.loaded(id, pos) == *loaded)
                });
                let mut found = match cached {
                    Some(hits) if hits.prompt.is_none() => hits,
                    _ => self.row_text(row, cx).search(&query, row.ver, cached),
                };
                found.ver = row.ver;
                unread |= found.unread;
                found.end = hits.len();
                for p in &mut found.paras {
                    found.end += p.ranges.len();
                    p.end = found.end;
                    // A call of a closed run draws none of its paragraphs.
                    if p.card.as_ref().is_none_or(|card| *card == row.key) {
                        highlights.push(((ix * 2 + p.slot, p.n), p.ranges.clone()));
                    }
                }
                hits.rows.push((row.key.clone(), found));
            }
            if kept != hits.highlights.len() || !highlights.is_empty() {
                let mut all = hits.highlights[..kept].to_vec();
                all.extend(highlights);
                hits.highlights = all.into();
            }
            self.rows = rows;
            if older {
                self.load_older(&ScopeId::Main {}, cx);
            }
        }
        if let Some(find) = &mut self.find {
            #[cfg(test)]
            {
                find.searched = hits.rows.len() - start;
            }
            find.hits = hits;
            find.partial = older;
            find.unread = unread;
        }
        start
    }

    fn same_tool(&self, row: &Row, hits: &RowHits, cx: &App) -> bool {
        let (RowKey::Item(scope, id), Some(rev)) = (&row.key, hits.tool_rev) else {
            return false;
        };
        self.view(self.hub.read(cx), scope)
            .and_then(|v| v.get(id))
            .is_some_and(|item| item.rev == rev)
    }

    fn loaded(&self, id: &ItemId, pos: &SpoolPos) -> bool {
        matches!(
            self.outputs.get(id, pos),
            Some(super::output::Output::Loaded(_))
        )
    }

    /// Whether the main scope has earlier pages to load.
    fn has_older(&self, cx: &App) -> bool {
        self.view(self.hub.read(cx), &ScopeId::Main {})
            .is_some_and(|v| v.older.is_some())
    }

    /// The text `row` draws as selectable paragraphs.
    fn row_text(&mut self, row: &Row, cx: &mut Context<Self>) -> RowText {
        let (scope, id, n) = match &row.key {
            RowKey::Item(scope, id) => (scope, id, 0),
            RowKey::Part(scope, id, n) => (scope, id, *n),
            RowKey::Run(scope, _) | RowKey::Explored(scope, _) => {
                return self.run_text(row, scope, cx);
            }
            _ => return RowText::default(),
        };
        let hub = self.hub.clone();
        let Some(item) = self.view(hub.read(cx), scope).and_then(|v| v.get(id)) else {
            return RowText::default();
        };
        let streaming = item.item.status == ItemStatus::Streaming;
        match &item.item.body {
            // A skill's call, a subagent type's definition, a heartbeat's
            // set-up and a status bar item's check draw rows of their own, not a card.
            ItemBody::ToolCall {
                tool: chasm_model::ToolKind::Skill,
                ..
            } => RowText::default(),
            body if super::subagent_type::defines_subagent(body) => RowText::default(),
            body @ ItemBody::ToolCall { .. } if super::heartbeats::wake_up_set(body).is_some() => {
                RowText::default()
            }
            ItemBody::ToolCall { .. } if self.model.is_item_card(id) => RowText::default(),
            ItemBody::ToolCall { .. } => {
                let item = item.clone();
                RowText {
                    tool_rev: Some(item.rev),
                    ..self.calls_text(&[(&item, row.key.clone())])
                }
            }
            ItemBody::UserMessage {
                text,
                source,
                attachments,
                ..
            } => {
                // A report on a request reads as a line of what chasmd says
                // of it, not of its text.
                if super::agent_report::on_request(source.as_ref()).is_some_and(
                    |(session, request)| self.workers.read(cx).draws_line(session, request),
                ) {
                    return RowText::default();
                }
                let attachments = attachments.clone();
                let mut volatile = !attachments.is_empty();
                // A folded report shows none of its text but its gist:
                // any match in it opens it.
                let report =
                    super::agent_report::AgentReport::folding(text, source.as_ref()).is_some();
                // The text the bubble draws.
                let text = super::rows::bubble_text(text, source.as_ref()).to_owned();
                let reply = chasm_model::async_questions::display(&text);
                let text = reply.as_deref().unwrap_or(&text);
                let text = chasm_model::browser_note::shown_with(text, &attachments);
                let open = self.model.is_open(&row.key);
                // The paragraphs as the bubble draws them, with its
                // mentions' chips.
                let mut paras = |text: &str| -> Vec<String> {
                    let doc = self.prompt_docs.get(text);
                    let shown = self.prompt_decorations(&doc, cx);
                    if shown.is_empty() {
                        return chasm_markup_view::doc_texts(&doc);
                    }
                    volatile = true;
                    let blocks = super::markdown::reword(&doc.blocks, &|run| {
                        let segments = shown.get(&run.as_ptr())?;
                        Some(segments.iter().map(|s| s.text.as_ref()).collect())
                    });
                    chasm_markup_view::doc_texts(&markup::Document { blocks })
                };
                let full = paras(text);
                // Where the folded text ends: its last paragraph and that
                // paragraph's length.
                let folded = match report {
                    true => (!open).then_some((0, 0)),
                    false => (!open)
                        .then(|| super::rows::folded_prompt(text))
                        .flatten()
                        .map(|shown| {
                            let shown = paras(&shown);
                            // Markup cut by the fold can read differently from
                            // the whole text; any match then opens the prompt.
                            let prefix = shown.split_last().is_some_and(|(last, rest)| {
                                full.starts_with(rest)
                                    && full.get(rest.len()).is_some_and(|p| p.starts_with(last))
                            });
                            match prefix {
                                true => (shown.len(), shown.last().map_or(0, String::len)),
                                false => (0, 0),
                            }
                        }),
                };
                // Its open pasted texts, as far as their panels show them.
                let mut paras = RowText::numbered(0, full);
                for (i, a) in attachments.iter().enumerate() {
                    let (Some(slot), Some(blob)) =
                        (self.pasted.get_mut(&(row.key.clone(), i)), a.blob())
                    else {
                        continue;
                    };
                    if let super::attachments::Pasted::Shown(shown) =
                        super::attachments::TextPreview::for_chip(slot, blob, cx)
                    {
                        paras.push(Para {
                            slot: 1,
                            n: i,
                            text: shown.text.to_string(),
                            card: None,
                            well: Some(Well::Pasted(i)),
                        });
                    }
                }
                RowText {
                    paras,
                    folded,
                    volatile,
                    ..RowText::default()
                }
            }
            ItemBody::AssistantText { text, .. } => {
                let parsed = match self.markdown.peek(id) {
                    Some(parsed) => parsed,
                    None => {
                        let shown = self.reveals.shown(id, text, item.item.status);
                        let streaming = shown.status == ItemStatus::Streaming;
                        self.markdown.get(id, shown.text, streaming)
                    }
                };
                let paras = parsed
                    .parts
                    .get(n)
                    .map(|part| chasm_markup_view::part_texts(parsed.block(part), part.part))
                    .unwrap_or_default();
                RowText {
                    paras: RowText::numbered(0, paras),
                    ..RowText::default()
                }
            }
            ItemBody::AsyncQuestions { context, questions } => {
                let parsed = self.markdown.get(id, context, false);
                let mut paras = RowText::numbered(0, chasm_markup_view::doc_texts(&parsed.settled));
                let lines = questions
                    .iter()
                    .flat_map(|q| std::iter::once(&q.title).chain(&q.options));
                paras.extend(RowText::numbered(1, lines.cloned().collect()));
                RowText {
                    paras,
                    ..RowText::default()
                }
            }
            ItemBody::Plan { markdown } => {
                let parsed = self.markdown.get(id, markdown, streaming);
                let mut paras = RowText::numbered(0, chasm_markup_view::doc_texts(&parsed.settled));
                if let Some(tail) = &parsed.tail {
                    paras.extend(RowText::numbered(1, chasm_markup_view::doc_texts(tail)));
                }
                RowText {
                    paras,
                    ..RowText::default()
                }
            }
            _ => RowText::default(),
        }
    }

    /// A run's inline card, or the cards its calls draw on separate rows
    /// once the run opens. Search those calls here only while folded.
    fn run_text(&mut self, row: &Row, scope: &ScopeId, cx: &mut Context<Self>) -> RowText {
        let hub = self.hub.clone();
        let Some(view) = self.view(hub.read(cx), scope) else {
            return RowText::default();
        };
        let calls: Vec<_> = match row.members.as_slice() {
            [one] if row.inline_card() => (view.get(one).map(|m| (m.clone(), row.key.clone())))
                .into_iter()
                .collect(),
            _ if self.model.is_open(&row.key) => Vec::new(),
            members => (members.iter())
                .filter_map(|m| view.get(m))
                .map(|m| (m.clone(), RowKey::Item(scope.clone(), m.item.id.clone())))
                .collect(),
        };
        let calls: Vec<_> = calls
            .iter()
            .map(|(call, key)| (call, key.clone()))
            .collect();
        self.calls_text(&calls)
    }

    /// The text of tool `calls`, each with the row key of its card, as
    /// their cards draw it open.
    fn calls_text(&mut self, calls: &[(&TimelineRow, RowKey)]) -> RowText {
        let mut text = RowText::default();
        for (call, card) in calls {
            let item = &call.item;
            let ItemBody::ToolCall {
                tool,
                name,
                input,
                result,
                live_tail,
                ..
            } = &item.body
            else {
                continue;
            };
            if let Some(pos) = result.as_ref().and_then(|r| r.full.as_ref()) {
                text.outputs
                    .push((item.id.clone(), pos.clone(), self.loaded(&item.id, pos)));
            }
            let edit = super::diff::Edit {
                id: &item.id,
                cumulative: None,
                rev: call.rev,
                tool: *tool,
                input,
                result: result.as_ref(),
            };
            let state = super::rows::tool_state(item.status, result.as_ref());
            let (paras, unread) = self.tool_paragraphs(
                name,
                &edit,
                state,
                live_tail.as_deref(),
                matches!(card, RowKey::Run(..)),
            );
            text.unread |= unread;
            text.paras
                .extend(paras.into_iter().map(|(n, well, text)| Para {
                    slot: 0,
                    n,
                    text,
                    card: Some(card.clone()),
                    well,
                }));
        }
        text
    }

    /// Tints the matches, the current one strongly, and with `reveal`
    /// scrolls to it.
    fn publish_found(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let ranges = find.hits.highlights.clone();
        let current = find
            .current
            .and_then(|i| find.hits.get(i))
            .filter(|h| self.rows[h.row].key == h.key)
            .map(|h| Pos {
                key: h.para,
                offset: h.range.start,
            });
        self.selection
            .update(cx, |s, cx| s.set_found(ranges, current, reveal, cx));
    }

    /// Opens the current match's prompt or card and run. When moving a
    /// card, preserve the reader's scroll position and any pending reveal.
    fn show_found(&mut self, moved_from: Option<&Hit>, cx: &mut Context<Self>) {
        let Some(hit) = self.find.as_ref().and_then(|f| f.hits.get(f.current?)) else {
            return;
        };
        if hit.card {
            let row = self.rows.get(hit.row).map(|r| r.key.clone());
            let mut opened = false;
            // A call of a closed run gets a row of its own as the run
            // opens; the match is revealed once it has it.
            if let Some(run) = row.filter(|r| *r != hit.key)
                && !self.model.is_open(&run)
            {
                self.toggle(run, cx);
                opened = true;
            }
            if !self.model.is_open(&hit.key) {
                self.toggle(hit.key.clone(), cx);
            }
            if let Some(old) = moved_from
                && let Some(well) = hit.well
                && let Some(handle) = self.wells.remove(&(old.key.clone(), well))
            {
                // A step still waiting for paint targets this same handle.
                self.wells.insert((hit.key, well), handle);
                self.publish_found(false, cx);
                return;
            }
            if opened {
                if let Some(find) = &mut self.find {
                    find.opening = true;
                }
                return;
            }
        }
        let hidden = |(para, len): (usize, usize)| {
            hit.para.1 > para || (hit.para.1 == para && hit.range.end > len)
        };
        // The fold hides only the prompt's own text, in its first body.
        if hit.para.0 % 2 == 0 && hit.folded.is_some_and(hidden) {
            self.toggle(hit.key.clone(), cx);
        }
        let well = hit.well.map(|well| {
            (self.wells.entry((hit.key.clone(), well)))
                .or_default()
                .clone()
        });
        *self.reveal_well.borrow_mut() = well;
        // The canvas after the rows scrolls once it sees where they put
        // the match.
        self.reveal.set((self.reveal.get().0, 0));
        self.publish_found(true, cx);
        cx.notify();
    }

    /// The find bar, over the transcript's top right corner (`.findbar`).
    pub(super) fn render_find(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let find = self.find.as_ref()?;
        let focused = find.editor.focus_handle(cx).contains_focused(window, cx);
        let unread = (find.unread && !find.query.is_empty()).then(|| {
            div()
                .occlude()
                .px(style::space::S8)
                .py(style::space::S2)
                .bg(style::panel2())
                .border_1()
                .border_color(style::edge())
                .rounded(style::radius::R5)
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child("Searching loaded output only")
        });
        let bar = find_bar::compose(find_bar::FindBar {
            id: "chat-find",
            context: FIND_CONTEXT,
            focused,
            editor: find.editor.clone().into_any_element(),
            count: find.count().map(|(label, none)| (label.into(), none)),
            count_selector: None,
            toggles: Vec::new(),
            previous_id: "find-previous",
            previous_tooltip: Box::new(|_, cx| {
                crate::tooltip::command("Previous match", crate::prefix::Cmd::FindPrev, cx)
            }),
            on_previous: Box::new(
                cx.listener(|this, _: &ClickEvent, _, cx| this.step_find(false, cx)),
            ),
            next_id: "find-next",
            next_tooltip: Box::new(|_, cx| {
                crate::tooltip::command("Next match", crate::prefix::Cmd::FindNext, cx)
            }),
            on_next: Box::new(cx.listener(|this, _: &ClickEvent, _, cx| this.step_find(true, cx))),
            close_id: "find-close",
            on_close: Box::new(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_find(&CloseFind, window, cx)
            })),
        })
        .on_action(cx.listener(Self::open_find))
        .on_action(cx.listener(Self::close_find))
        .on_action(cx.listener(Self::find_next))
        .on_action(cx.listener(Self::find_previous));
        Some(
            div()
                .absolute()
                .top(style::space::S10)
                .right(style::r(42.))
                .flex()
                .flex_col()
                .items_end()
                .gap(style::space::S4)
                .child(covers_ink(bar))
                .children(unread.map(covers_ink)),
        )
    }

    /// Whether the find bar's query has focus.
    pub(super) fn find_focused(&self, window: &Window, cx: &App) -> bool {
        self.find
            .as_ref()
            .is_some_and(|f| f.editor.focus_handle(cx).contains_focused(window, cx))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use chasm_model::{Item, ItemBody, ItemId, ItemStatus, ScopeId};
    use chasm_protocol::{ItemRev, PageCursor, TimelinePos, TimelineRow};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::tests::{live, mount_split, reply, running_live, serve_live, session};
    use super::super::{ChatView, timeline};
    use super::*;
    use crate::sync::SyncHub;
    use gpui::KeyBinding;
    use gpui::px;

    pub(in crate::chat) fn prompt(pos: u64, text: &str) -> TimelineRow {
        TimelineRow {
            pos: TimelinePos(pos),
            rev: ItemRev { epoch: 1, n: 1 },
            item: Item {
                id: ItemId::user(&format!("i{pos}")),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status: ItemStatus::Complete,
                at_ms: 0,
                body: ItemBody::UserMessage {
                    text: text.into(),
                    action: None,
                    attachments: Vec::new(),
                    source: None,
                    steers: None,
                },
            },
            text_total: None,
        }
    }

    /// Turns `from..to` of a transcript: a prompt and a reply of a few
    /// paragraphs each, the word "zebra" in the reply of each turn of
    /// `zebras`.
    pub(in crate::chat) fn turns(from: u64, to: u64, zebras: &[u64]) -> Vec<TimelineRow> {
        (from..to)
            .flat_map(|t| {
                let animal = if zebras.contains(&t) {
                    "zebra"
                } else {
                    "horse"
                };
                let text = format!(
                    "Turn {t} starts here.\n\n- one point\n- another point\n\n\
                     The {animal} ran across the field.",
                );
                [
                    prompt(t * 2, &format!("Question {t}")),
                    reply(t * 2 + 1, &text, ItemStatus::Complete),
                ]
            })
            .collect()
    }

    /// chasmd's snapshot of the first chat's main scope holding `rows`,
    /// with earlier ones before `older`.
    pub(in crate::chat) fn serve(
        cx: &mut VisualTestContext,
        rows: Vec<TimelineRow>,
        older: Option<u64>,
    ) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, TopicSnapshot};
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let len = rows.len() as u64 + older.unwrap_or(0);
        let events = vec![
            Event::Resubscribed {
                handle,
                sub: SubId(201),
            },
            Event::Topic {
                handle,
                msg: ServerMsg::Snapshot {
                    sub: SubId(201),
                    seq: 0,
                    body: TopicSnapshot::Timeline {
                        rows,
                        len,
                        older: older.map(cursor),
                    },
                },
            },
        ];
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
    }

    fn cursor(before: u64) -> PageCursor {
        PageCursor {
            epoch: 1,
            before: TimelinePos(before),
        }
    }

    /// Opens the first chat's find bar with ⌘F from its composer and
    /// types `query`.
    fn find(chat: &Entity<ChatView>, query: &str, cx: &mut VisualTestContext) {
        let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        cx.update(|window, cx| {
            cx.bind_keys([KeyBinding::new("cmd-f", FindInChat, Some(CHAT_CONTEXT))]);
            window.focus(&composer, cx)
        });
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input(query);
        frames(cx);
    }

    /// Draws frames until the chat stops asking for them.
    pub(in crate::chat) fn frames(cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                break;
            }
        }
        cx.run_until_parked();
    }

    /// The matches' rows, the current one's index, and whether more may
    /// come.
    fn found(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> (Vec<usize>, Option<usize>, bool) {
        chat.read_with(cx, |c, _| {
            let f = c.find.as_ref().unwrap();
            (f.hits.iter().map(|h| h.row).collect(), f.current, f.partial)
        })
    }

    /// Whether row `ix` was painted inside the transcript's viewport.
    pub(in crate::chat) fn in_view(
        chat: &Entity<ChatView>,
        ix: usize,
        cx: &mut VisualTestContext,
    ) -> bool {
        chat.read_with(cx, |c, _| {
            c.rows_in_view()
                .is_some_and(|(first, last)| (first..=last).contains(&ix))
        })
    }

    #[gpui::test]
    fn a_preview_represents_its_alt_for_selection_and_find(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagram.png");
        image::RgbaImage::new(120, 60).save(&path).unwrap();
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let source = format!(
            "### Overview\n[![Diagram]({})](https://example.org)\nAfter",
            url::Url::from_file_path(&path).unwrap()
        );
        serve(cx, vec![reply(1, &source, ItemStatus::Complete)], None);
        frames(cx);
        let chat = &chats[0];
        let selection = chat.read_with(cx, |c, _| c.selection.clone());
        let image = cx.debug_bounds("markdown-image").unwrap();
        selection.update(cx, |s, cx| {
            use chasm_ui::selectable::Pos;
            let key = |label| s.paragraphs().find(|(_, text)| *text == label).unwrap().0;
            s.select(
                Pos {
                    key: key("Overview"),
                    offset: 0,
                },
                Pos {
                    key: key("After"),
                    offset: "After".len(),
                },
                cx,
            );
        });
        frames(cx);
        selection.update(cx, |s, cx| {
            let [(_, heading), (_, preview), (_, after)] = s.selection_rects() else {
                panic!("expected just the heading, preview and following prose");
            };
            assert_eq!(*preview, image);
            assert!(heading.bottom() <= image.top() && image.bottom() <= after.top());
            assert!(image.top() - heading.bottom() < heading.size.height);
            s.clear(cx);
        });
        frames(cx);
        let left = point(image.left() + px(1.), image.center().y);
        let right = point(image.right() - px(1.), image.center().y);
        cx.simulate_mouse_down(left, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(right, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(right, MouseButton::Left, Modifiers::none());
        frames(cx);
        assert_eq!(selection.read_with(cx, |s, _| s.selected_text()), "Diagram");
        assert_eq!(cx.opened_url(), None);
        cx.simulate_click(
            right,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        frames(cx);
        assert_eq!(cx.opened_url(), None);
        find(chat, "Diagram", cx);
        let rect = selection.read_with(cx, |s, _| s.found_reveal().unwrap().2);
        assert_eq!(rect.unwrap(), cx.debug_bounds("markdown-image").unwrap());
    }

    #[gpui::test]
    fn finds_across_a_long_transcript_and_jumps_out_of_view(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        serve(cx, turns(0, 150, &[3, 149]), None);
        let chat = &chats[0];

        find(chat, "ZEBRA", cx);
        let (rows, current, partial) = found(chat, cx);
        // Both found, the early one in a row never laid out.
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(!partial);
        assert!(!in_view(chat, rows[0], cx), "row {} is in view", rows[0]);
        // A new query starts at the match nearest the view's bottom.
        assert_eq!(current, Some(1));
        assert!(in_view(chat, rows[1], cx));

        // ↵ wraps to the first and scrolls to it, the match placed in the
        // viewport.
        cx.simulate_keystrokes("enter");
        frames(cx);
        assert_eq!(found(chat, cx).1, Some(0));
        assert!(in_view(chat, rows[0], cx), "row {} isn't in view", rows[0]);
        let (rect, viewport) = chat.read_with(cx, |c, cx| {
            let (_, _, rect) = c.selection.read(cx).found_reveal().unwrap();
            (
                rect.expect("the match was laid out"),
                c.list.viewport_bounds(),
            )
        });
        assert!(
            viewport.contains(&rect.origin),
            "{rect:?} not in {viewport:?}"
        );

        // ⇧↵ goes back; Esc closes the bar and gives the composer focus.
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        assert_eq!(found(chat, cx).1, Some(1));
        assert!(in_view(chat, rows[1], cx));
        cx.simulate_keystrokes("escape");
        frames(cx);
        assert!(chat.read_with(cx, |c, _| c.find.is_none()));
        let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        assert!(cx.update(|window, _| composer.is_focused(window)));
    }

    fn add_page(cx: &mut VisualTestContext, rows: Vec<TimelineRow>) {
        add_page_at(cx, 1, rows);
    }

    /// The page of `rows` before the loaded ones, as the main scope's
    /// update `seq`.
    pub(in crate::chat) fn add_page_at(
        cx: &mut VisualTestContext,
        seq: u64,
        rows: Vec<TimelineRow>,
    ) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId};
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let page = Event::Topic {
            handle,
            msg: ServerMsg::PageAdded {
                sub: SubId(201),
                seq,
                rows,
                older: None,
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![page], cx));
        frames(cx);
    }

    /// A reply revealed at a pace grows a part while find is open and an
    /// earlier page has just come: find searches the new part, the
    /// prompts after it move down, and a selection past it is dropped.
    #[gpui::test]
    fn incremental_reveal_of_a_reply_after_a_page(cx: &mut TestAppContext) {
        use super::super::reveal::{Mode, Reveals};
        use super::super::tests::scope_delta;
        use chasm_ui::selectable::Pos;
        use std::time::Duration;

        let (chats, cx) = mount_split(cx);
        let chat = &chats[0];
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let answer = reply(3, "one ", ItemStatus::Streaming);
        let id = answer.item.id.clone();
        chat.update(cx, |c, _| {
            c.reveals = Reveals::new(Mode::Pace);
            c.reveal_clock = Some(c.frame_at);
        });
        serve(
            cx,
            vec![prompt(2, "zebra"), answer, prompt(4, "later")],
            Some(2),
        );
        frames(cx);
        scope_delta(
            cx,
            1,
            ScopeId::Main {},
            201,
            1,
            chasm_protocol::Op::Append {
                id: id.clone(),
                rev: ItemRev { epoch: 1, n: 2 },
                base_len: 4,
                text: "two\n\nzebra".into(),
            },
        );
        find(chat, "zebra", cx);
        add_page_at(
            cx,
            2,
            vec![
                command(0, "ls", "preview", true),
                command(1, "pwd", "", false),
            ],
        );
        let prefix = found(chat, cx).0;
        assert_eq!(prefix.len(), 1);
        let (before, full) = chat.update(cx, |c, cx| {
            assert!(
                c.rows
                    .iter()
                    .any(|r| matches!(r.key, RowKey::Run(..)) && r.members.len() == 2)
            );
            let later = c.minimap.prompts[1];
            c.selection.update(cx, |s, cx| {
                let at = |offset| Pos {
                    key: (later * 2, 0),
                    offset,
                };
                s.select(at(0), at(5), cx);
                assert_eq!(s.range(), Some((at(0), at(5))));
            });
            (later, c.full_projections)
        });
        for ms in [16, 200] {
            chat.update(cx, |c, cx| {
                c.reveal_clock = Some(c.frame_at + Duration::from_millis(ms));
                cx.notify();
            });
            frames(cx);
            chat.read_with(cx, |c, cx| {
                assert_eq!(c.full_projections, full);
                let find = c.find.as_ref().unwrap();
                assert!(find.unread);
                assert_eq!(find.searched, c.rows.len() - (before - 1));
                if ms == 16 {
                    assert_eq!(c.selection.read(cx).range().unwrap().0.key, (before * 2, 0));
                } else {
                    assert!(c.selection.read(cx).range().is_none());
                    assert_eq!(c.minimap.prompts[1], before + 1);
                    assert_eq!(c.minimap.prompts, c.prompt_rows(cx));
                    assert_eq!(
                        c.rows[before].key,
                        RowKey::Part(ScopeId::Main {}, id.clone(), 1)
                    );
                }
            });
        }
        assert_eq!(found(chat, cx).0, vec![prefix[0], before]);
    }

    #[gpui::test]
    fn a_query_loads_earlier_pages_until_the_start(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        // The latest 20 turns show; 10 earlier ones are on a page.
        serve(cx, turns(10, 30, &[25]), Some(20));
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, _, partial) = found(chat, cx);
        assert_eq!(rows.len(), 1);
        assert!(partial, "the earlier page isn't searched yet");

        add_page(cx, turns(0, 10, &[2]));
        let (rows, current, partial) = found(chat, cx);
        assert_eq!(rows.len(), 2, "the page's match is found");
        assert!(!partial);
        // The match being read stays the current one.
        assert_eq!(current, Some(1));
    }

    #[gpui::test]
    fn a_first_match_on_an_earlier_page_is_gone_to(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        // The latest 20 turns show; 10 earlier ones are on a page.
        serve(cx, turns(10, 30, &[]), Some(20));
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, current, partial) = found(chat, cx);
        assert_eq!((rows.len(), current, partial), (0, None, true));

        add_page(cx, turns(0, 10, &[2]));
        let (rows, current, partial) = found(chat, cx);
        assert_eq!((rows.len(), current, partial), (1, Some(0), false));
        assert!(in_view(chat, rows[0], cx), "row {} isn't in view", rows[0]);
    }

    #[gpui::test]
    fn a_match_after_markup_the_fold_cuts_opens_the_prompt(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let long: String = (0..11).map(|_| "x\n").collect();
        let mut rows = turns(0, 3, &[]);
        rows.push(prompt(6, &format!("{long}**bold\nzebra** and more\nlast")));
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, current, _) = found(chat, cx);
        assert_eq!((rows.len(), current), (1, Some(0)));
        let key = chat.read_with(cx, |c, _| c.rows[rows[0]].key.clone());
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&key)));
    }

    #[gpui::test]
    fn a_folded_report_is_searched_whole_and_a_match_opens_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut report = prompt(
            6,
            "[Agent w finished its turn, sent through chasm.]\n\n\
             Added the retry.\n\n## Changes\n\n- a\n- b\n- c\n\nzebra ran 30 times.",
        );
        let ItemBody::UserMessage { source, .. } = &mut report.item.body else {
            unreachable!()
        };
        *source = Some(chasm_model::PromptSource::Chasm {
            reason: chasm_model::ChasmSource::Report {
                session: "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap(),
                request: None,
            },
        });
        let mut rows = turns(0, 3, &[]);
        rows.push(report);
        serve(cx, rows, None);
        let chat = &chats[0];
        cx.run_until_parked();
        // Folded, it shows its header and gist, not its text.
        assert!(cx.debug_bounds("agent-report").is_some());
        let key = chat.read_with(cx, |c, _| c.rows.last().unwrap().key.clone());
        assert!(!chat.read_with(cx, |c, _| c.model.is_open(&key)));

        // Its header isn't searched; its hidden text is, and going to a
        // match there opens it.
        find(chat, "sent through", cx);
        assert!(found(chat, cx).0.is_empty());
        find(chat, "zebra", cx);
        let (rows, current, _) = found(chat, cx);
        assert_eq!(current, Some(0));
        assert_eq!(chat.read_with(cx, |c, _| c.rows[rows[0]].key.clone()), key);
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&key)));

        // Its link folds it again.
        cx.run_until_parked();
        let link = cx.debug_bounds("agent-report-read").unwrap().center();
        cx.simulate_click(link, gpui::Modifiers::none());
        assert!(!chat.read_with(cx, |c, _| c.model.is_open(&key)));
    }

    #[gpui::test]
    fn a_prompt_is_searched_as_its_bubble_shows_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(0, 3, &[]);
        rows.push(prompt(6, "look:\n```sh\nzebra *.rs\n```\n**bold** zebra"));
        serve(cx, rows, None);
        let chat = &chats[0];
        let hits = |query: &str, cx: &mut VisualTestContext| {
            find(chat, query, cx);
            chat.read_with(cx, |c, _| {
                let hits = &c.find.as_ref().unwrap().hits;
                hits.iter()
                    .map(|h| (h.para.1, h.range.clone()))
                    .collect::<Vec<_>>()
            })
        };
        // The paragraph, the code and the paragraph after it.
        assert_eq!(hits("zebra", cx), [(2, 0..5), (3, 5..10)]);
        assert_eq!(hits("```", cx), []);
        assert_eq!(hits("**", cx), []);
        assert_eq!(hits("*.rs", cx), [(2, 6..10)]);
    }

    /// A finished command at `pos` that printed `output`, all of it
    /// unless `cut`.
    pub(in crate::chat) fn command(
        pos: u64,
        command: &str,
        output: &str,
        cut: bool,
    ) -> TimelineRow {
        use chasm_model::{RunSeq, SpoolFile, SpoolPos, ToolKind, ToolOutcome, ToolResult};
        let mut row = prompt(pos, "");
        row.item.id = ItemId::user(&format!("c{pos}"));
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: output.into(),
                full: cut.then_some(SpoolPos {
                    run: RunSeq(1),
                    file: SpoolFile::Out,
                    offset: 0,
                    len: 1 << 20,
                }),
                patch: Vec::new(),
                exit_code: Some(0),
                images: Vec::new(),
            }),
            ended_ms: Some(0),
            live_tail: None,
        };
        row
    }

    /// The current match, the key of the row it is on now, and the text
    /// its paragraph was drawn with, if it was.
    fn current(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> (Hit, RowKey, Option<String>) {
        chat.read_with(cx, |c, cx| {
            let f = c.find.as_ref().unwrap();
            let hit = f.hits.get(f.current.unwrap()).unwrap();
            let row = c.rows[hit.row].key.clone();
            let drawn = (c.selection.read(cx).paragraphs())
                .find(|(key, _)| *key == hit.para)
                .map(|(_, text)| text.to_owned());
            (hit, row, drawn)
        })
    }

    #[gpui::test]
    fn a_patch_searches_its_visible_files_once_and_keeps_errors(cx: &mut TestAppContext) {
        use chasm_model::{ToolOutcome, ToolResult};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = &chats[0];
        let patch = |pos, path, output: &str, outcome| {
            let mut row = prompt(pos, "");
            let call =
                chasm_codex::tools::call(&serde_json::json!({"type":"fileChange","changes":[
                    {"path":"src/a.rs","kind":{"type":"update"}},
                    {"path":path,"kind":{"type":"add"}}
                ]}))
                .unwrap();
            row.item.body = ItemBody::ToolCall {
                tool: call.kind,
                name: call.name,
                input: call.input,
                result: Some(ToolResult {
                    outcome,
                    preview: output.into(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                    images: Vec::new(),
                }),
                ended_ms: None,
                live_tail: None,
            };
            row
        };
        serve(
            cx,
            vec![
                patch(
                    0,
                    "tests/a.rs",
                    "src/a.rs\ntests/a.rs",
                    ToolOutcome::Success,
                ),
                patch(1, "other.rs", "permission denied", ToolOutcome::Error),
            ],
            None,
        );
        find(chat, "tests/a.rs", cx);
        assert_eq!(found(chat, cx).0.len(), 1);
        assert_eq!(
            current(chat, cx).2.as_deref(),
            Some("Update  src/a.rs\nAdd     tests/a.rs")
        );
        find(chat, "Edited 2 files", cx);
        assert_eq!(current(chat, cx).2.as_deref(), Some("Edited 2 files"));
        find(chat, "file_path", cx);
        assert!(found(chat, cx).0.is_empty());

        find(chat, "denied", cx);
        assert_eq!(current(chat, cx).2.as_deref(), Some("permission denied"));
    }

    #[gpui::test]
    fn page_reuses_tool_ranges_and_moves_the_current_highlight(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(10, 30, &[]);
        rows.push(command(60, "ls", "éKk", false));
        serve(cx, rows, Some(20));
        let chat = &chats[0];
        find(chat, "k", cx);
        let ranges = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| {
                let hits = &c.find.as_ref().unwrap().hits;
                let hit = hits.get(hits.len() - 1).unwrap();
                hits.rows[hit.row].1.paras.last().unwrap().ranges.clone()
            })
        };
        let original = ranges(cx);
        assert_eq!(&*original, &[2..5, 5..6]);
        let before = current(chat, cx).0;
        assert_eq!(before.range, 5..6);

        let mut earlier = turns(0, 10, &[]);
        earlier[0] = prompt(0, "k");
        add_page(cx, earlier);
        assert_eq!(found(chat, cx).1, Some(2));
        assert!(std::rc::Rc::ptr_eq(&original, &ranges(cx)));
        let after = current(chat, cx).0;
        assert_eq!(after.key, before.key);
        assert_ne!(after.para, before.para);
        let check = |offset, cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, cx| {
                let selection = c.selection.read(cx);
                let (_, pos, _) = selection.found_reveal().unwrap();
                assert_eq!(
                    pos,
                    Pos {
                        key: after.para,
                        offset
                    }
                );
                selection.found_in(after.para, 6)
            })
        };
        let last = check(5, cx);
        assert_ne!(last[0].1, last[1].1);
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        let first = check(2, cx);
        assert_eq!(first, [(2..5, last[1].1), (5..6, last[0].1)]);
    }

    #[gpui::test]
    fn a_changed_call_invalidates_a_closed_runs_miss(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{Op, Row, ServerMsg, SubId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = &chats[0];
        serve(
            cx,
            vec![command(0, "ls", "a", false), command(1, "ls", "b", false)],
            None,
        );
        find(chat, "z", cx);
        assert!(found(chat, cx).0.is_empty());

        let mut changed = command(1, "ls", "zzz", false);
        changed.rev.n += 1;
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let delta = Event::Topic {
            handle,
            msg: ServerMsg::Delta {
                sub: SubId(201),
                seq: 1,
                ops: vec![Op::Upsert(Box::new(Row::Item(changed)))],
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![delta], cx));
        frames(cx);
        assert_eq!(found(chat, cx).1, Some(2));
        let (hit, key, drawn) = current(chat, cx);
        assert_eq!(hit.key, key);
        assert_eq!(hit.range, 2..3);
        assert_eq!(drawn.as_deref(), Some("zzz"));
        for (key, start) in [("enter", 0), ("shift-enter", 2)] {
            cx.simulate_keystrokes(key);
            frames(cx);
            assert_eq!(current(chat, cx).0.range.start, start);
        }
    }

    #[gpui::test]
    fn finds_in_the_output_of_a_call_in_a_closed_run_and_opens_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(0, 3, &[]);
        rows.push(command(6, "ls", "a\nb", false));
        rows.push(command(7, "cargo test", "test failed: zebra\nok", false));
        rows.push(reply(8, "Done.", ItemStatus::Complete));
        serve(cx, rows, None);
        let chat = &chats[0];
        let run = chat.read_with(cx, |c, _| {
            (c.rows.iter().find(|r| matches!(r.key, RowKey::Run(..))))
                .map(|r| (r.key.clone(), r.members.len()))
        });
        let (run, members) = run.expect("the calls are a run");
        assert_eq!(members, 2);
        assert!(!chat.read_with(cx, |c, _| c.model.is_open(&run)));

        find(chat, "zebra", cx);
        let (hit, row, drawn) = current(chat, cx);
        // The run and the call opened, the call on a row of its own, and
        // the match is where the card draws it.
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&run)));
        assert!(hit.card && hit.well == Some(Well::Output));
        assert_eq!(row, hit.key);
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&hit.key)));
        let drawn = drawn.expect("the output was drawn");
        assert_eq!(&drawn[hit.range.clone()], "zebra");
        assert!(in_view(chat, hit.row, cx));
    }

    #[gpui::test]
    fn finds_a_calls_name_and_command_as_its_header_draws_them(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(0, 3, &[]);
        rows.push(command(6, "grep -r zebra src", "src/a.rs", false));
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (hit, row, drawn) = current(chat, cx);
        // Under its own run's row, an open card's header leaves the
        // command to its well.
        assert_eq!(
            (hit.para.1, hit.well, &row),
            (2, Some(Well::Input), &hit.key)
        );
        assert_eq!(drawn.as_deref(), Some("grep -r zebra src"));
        assert!(!chat.read_with(cx, |c, _| c.find.as_ref().unwrap().unread));

        find(chat, "bash", cx);
        let (hit, _, drawn) = current(chat, cx);
        assert_eq!(hit.para.1, 0);
        assert_eq!(drawn.as_deref(), Some("Bash"));
    }

    #[gpui::test]
    fn finds_the_command_of_a_call_with_nothing_to_open(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(0, 3, &[]);
        rows.push(command(6, "mkdir zebra", "", false));
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (hit, _, drawn) = current(chat, cx);
        assert_eq!(hit.para.1, 1);
        assert_eq!(drawn.as_deref(), Some("mkdir zebra"));
    }

    #[gpui::test]
    fn output_not_read_whole_is_searched_as_far_as_it_was(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(0, 3, &[]);
        let call = command(6, "make", "building zebra", true);
        let ItemBody::ToolCall {
            result: Some(result),
            ..
        } = &call.item.body
        else {
            unreachable!()
        };
        let full = result.full.clone().unwrap();
        let id = call.item.id.clone();
        rows.push(call);
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let found = chat.read_with(cx, |c, _| {
            let f = c.find.as_ref().unwrap();
            (f.hits.len(), f.unread)
        });
        assert_eq!(found, (1, true));

        // Loading the whole output doesn't change the timeline revision.
        chat.update(cx, |c, cx| {
            use chasm_protocol::{FetchBody, FetchId};
            c.outputs.start(id, full, FetchId(9));
            let text = "building zebra and zebra";
            c.outputs.answered(
                FetchId(9),
                &Ok(FetchBody::ItemContent {
                    text: text.into(),
                    offset: 0,
                    total: text.len() as u64,
                }),
            );
            c.invalidate(cx);
        });
        frames(cx);
        chat.read_with(cx, |c, _| {
            let f = c.find.as_ref().unwrap();
            assert_eq!((f.hits.len(), f.unread, f.current), (2, false, Some(0)));
        });
    }

    fn select_inline_output(
        chat: &Entity<ChatView>,
        output: &str,
        answer: &str,
        cx: &mut VisualTestContext,
    ) -> Vec<TimelineRow> {
        let running = running_live();
        let chasm_model::TurnState::Running { turn, .. } = running.state.turn else {
            unreachable!()
        };
        serve_live(
            cx,
            vec![(1, running), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        let mut rows = vec![
            prompt(0, "go"),
            command(1, "ls", output, false),
            reply(2, answer, ItemStatus::Streaming),
        ];
        for row in &mut rows {
            row.item.turn = Some(turn);
        }
        serve(cx, rows.clone(), None);
        find(chat, "zebra", cx);
        let (before, run, drawn) = current(chat, cx);
        assert!(matches!(run, RowKey::Run(..)));
        assert_eq!(before.key, run);
        assert_eq!(before.range, 9..14);
        assert_eq!(drawn.as_deref(), Some(output));
        assert_eq!(found(chat, cx), (vec![before.row; 2], Some(1), false));
        rows
    }

    fn finish_turn(mut rows: Vec<TimelineRow>, cx: &mut VisualTestContext) {
        rows[2].item.status = ItemStatus::Complete;
        rows[2].rev.n += 1;
        serve(cx, rows, None);
        serve_live(cx, vec![(1, live(1, ""))], 1);
        frames(cx);
    }

    #[gpui::test]
    fn a_selected_inline_output_stays_visible_when_the_turn_ends(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        let chat = &chats[0];
        let rows = select_inline_output(chat, "zebra é zebra", "Done.", cx);
        let before = current(chat, cx).0;
        finish_turn(rows, cx);
        let (after, item, drawn) = current(chat, cx);
        assert!(matches!(item, RowKey::Item(..)));
        assert_eq!(after.key, item);
        assert_ne!(after.para, before.para);
        assert_eq!(after.range, before.range);
        assert_eq!(drawn.as_deref(), Some("zebra é zebra"));
        assert_eq!(found(chat, cx), (vec![after.row; 2], Some(1), false));
        let ranges = chat.read_with(cx, |c, cx| {
            let selection = c.selection.read(cx);
            let (_, pos, rect) = selection.found_reveal().unwrap();
            let rect = rect.unwrap();
            for bounds in [
                c.list.viewport_bounds(),
                c.wells[&(item.clone(), Well::Output)].bounds(),
            ] {
                assert!(bounds.top() <= rect.top() && rect.bottom() <= bounds.bottom());
            }
            assert_eq!(
                pos,
                Pos {
                    key: after.para,
                    offset: 9
                }
            );
            let colors = selection.found_in(after.para, after.range.end);
            assert_eq!(colors.len(), 2);
            assert_eq!(colors[1].0, after.range);
            assert_ne!(colors[0].1, colors[1].1);
            c.find.as_ref().unwrap().hits.highlights[0].1.clone()
        });

        chat.update(cx, |c, cx| c.toggle(item.clone(), cx));
        frames(cx);
        chat.read_with(cx, |c, _| {
            assert!(!c.model.is_open(&item));
            let hits = &c.find.as_ref().unwrap().hits;
            assert!(std::rc::Rc::ptr_eq(&ranges, &hits.highlights[0].1));
        });
    }

    #[gpui::test]
    fn finishing_a_turn_keeps_the_selected_outputs_scroll_position(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        let chat = &chats[0];
        let output = format!("zebra é zebra{}", "\nmore".repeat(90));
        let rows = select_inline_output(chat, &output, "Done.", cx);
        let run = current(chat, cx).1;
        let offset = gpui::point(px(0.), px(-500.));
        chat.update(cx, |c, cx| {
            c.wells[&(run, Well::Output)].set_offset(offset);
            cx.notify();
        });
        frames(cx);
        finish_turn(rows, cx);
        let (hit, key, _) = current(chat, cx);
        assert_eq!(hit.range, 9..14);
        assert_eq!(
            chat.read_with(cx, |c, _| c.wells[&(key, Well::Output)].offset()),
            offset
        );
    }

    #[gpui::test]
    fn finishing_a_turn_does_not_scroll_back_to_an_open_card(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        let chat = &chats[0];
        let rows = select_inline_output(chat, "zebra é zebra", &"Next.\n\n".repeat(150), cx);
        chat.update(cx, |c, cx| {
            c.list.scroll_by(px(100000.));
            cx.notify();
        });
        frames(cx);
        assert!(!in_view(chat, current(chat, cx).0.row, cx));

        finish_turn(rows, cx);
        let (hit, key, _) = current(chat, cx);
        assert_eq!(hit.range, 9..14);
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&key)));
        assert!(!in_view(chat, hit.row, cx));
    }

    #[gpui::test]
    fn a_closed_inline_card_stays_closed_until_find_steps(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        let chat = &chats[0];
        let rows = select_inline_output(chat, "zebra é zebra", "Done.", cx);
        let run = current(chat, cx).1;
        chat.update(cx, |c, cx| c.toggle(run.clone(), cx));
        frames(cx);
        finish_turn(rows, cx);
        let (hit, key, drawn) = current(chat, cx);
        assert_eq!(key, run);
        assert!(matches!(hit.key, RowKey::Item(..)));
        assert_eq!(hit.range, 9..14);
        assert!(drawn.is_none());
        assert!(!chat.read_with(cx, |c, _| c.model.is_open(&run)));

        cx.simulate_keystrokes("enter");
        frames(cx);
        let (first, key, drawn) = current(chat, cx);
        assert_eq!(key, hit.key);
        assert_eq!(first.range, 0..5);
        assert_eq!(drawn.as_deref(), Some("zebra é zebra"));
        assert_eq!(found(chat, cx), (vec![first.row; 2], Some(0), false));
    }

    #[gpui::test]
    fn one_call_in_a_finished_turn_has_one_match_on_its_own_card(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = vec![
            prompt(0, "go"),
            command(1, "ls", "zebra", false),
            reply(2, "Done.", ItemStatus::Complete),
        ];
        for row in &mut rows {
            row.item.turn = Some(chasm_model::TurnId {
                run: chasm_model::RunSeq(1),
                n: 1,
            });
        }
        serve(cx, rows, None);
        let chat = &chats[0];
        find(chat, "zebra", cx);
        assert_eq!(found(chat, cx).0.len(), 1);
        let (hit, key, drawn) = current(chat, cx);
        assert!(matches!(key, RowKey::Item(..)));
        assert_eq!(hit.key, key);
        assert_eq!(drawn.as_deref(), Some("zebra"));

        // The separate card draws the command in both its header and well.
        find(chat, "ls", cx);
        assert_eq!(found(chat, cx).0.len(), 2);
        for n in [2, 1] {
            let (hit, _, drawn) = current(chat, cx);
            assert_eq!(hit.para.1, n);
            assert_eq!(drawn.as_deref(), Some("ls"));
            cx.simulate_keystrokes("shift-enter");
            frames(cx);
        }
    }

    #[gpui::test]
    fn an_empty_input_does_not_shift_the_output_highlight(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut row = command(0, "", "zebra", false);
        let ItemBody::ToolCall {
            tool, name, input, ..
        } = &mut row.item.body
        else {
            unreachable!()
        };
        *tool = chasm_model::ToolKind::Mcp;
        *name = "mcp__test__list".into();
        *input = serde_json::json!({});
        serve(cx, vec![row], None);
        let chat = &chats[0];
        find(chat, "zebra", cx);
        assert_eq!(current(chat, cx).2.as_deref(), Some("zebra"));
        find(chat, "{}", cx);
        assert!(found(chat, cx).0.is_empty());
    }

    #[gpui::test]
    fn a_new_query_cancels_a_pending_card_reveal(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        serve(
            cx,
            vec![
                prompt(0, "ok"),
                command(1, "ls", "zebra", false),
                command(2, "ls", "foo", false),
            ],
            None,
        );
        let chat = &chats[0];
        find(chat, "miss", cx);
        chat.update(cx, |c, cx| {
            let editor = c.find.as_ref().unwrap().editor.clone();
            editor.update(cx, |e, cx| e.set_text("zebra", cx));
            c.find_edited(cx);
            assert!(c.find.as_ref().unwrap().opening);
            editor.update(cx, |e, cx| e.set_text("ok", cx));
            c.find_edited(cx);
            assert!(!c.find.as_ref().unwrap().opening);
        });
    }

    #[gpui::test]
    fn unchanged_prompt_with_a_paste_reuses_ranges(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(10, 30, &[]);
        let mut row = prompt(60, "zebra @file");
        let ItemBody::UserMessage { attachments, .. } = &mut row.item.body else {
            unreachable!()
        };
        attachments.push(chasm_model::Attachment::Text {
            blob: "a".repeat(64).parse().unwrap(),
            bytes: 1,
            lines: 1,
            terminal: None,
        });
        rows.push(row);
        serve(cx, rows, Some(20));
        let chat = &chats[0];
        find(chat, "zebra", cx);
        let ranges = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| {
                let hits = &c.find.as_ref().unwrap().hits;
                hits.rows[hits.get(0).unwrap().row].1.paras[0]
                    .ranges
                    .clone()
            })
        };
        let old = ranges(cx);
        add_page(cx, turns(0, 10, &[]));
        assert!(std::rc::Rc::ptr_eq(&old, &ranges(cx)));
    }

    #[test]
    fn matches_either_case_without_overlapping() {
        assert_eq!(matches("Find the find", "FIND"), [0..4, 9..13]);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4]);
        assert!(matches("abc", "").is_empty());
        // Offsets are the text's own, however lowercasing changes lengths.
        assert!(matches("xİy straße", "STRASSE").is_empty());
        assert_eq!(matches("Ünïcode ÜNÏ", "ünï"), [0..5, 10..15]);
    }
}
