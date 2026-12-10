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

use chasm_ui::tip::Beside as _;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ItemBody, ItemStatus, ScopeId};
use chasm_protocol::TimelineRow;
use chasm_ui::selectable::{Key, Pos};
use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyBinding, Subscription, Window,
    actions, div, prelude::*, px,
};

use super::ChatView;
use super::model::{Row, RowKey};
use super::rows::Well;
use crate::icons::{Icon, icon};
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
    let field = format!("{FIND_CONTEXT} > Editor");
    for ctx in [Some(FIND_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", FindNext, ctx),
            KeyBinding::new("shift-enter", FindPrevious, ctx),
            KeyBinding::new("escape", CloseFind, ctx),
        ]);
    }
}

/// One match: where it is in the transcript and in its paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    /// The row it is in, by index and key.
    pub row: usize,
    pub key: RowKey,
    /// Its paragraph's selection key.
    pub para: Key,
    /// Bytes of the paragraph's text.
    pub range: Range<usize>,
    /// In a folded prompt, how much of its text shows: up to its
    /// paragraph `.0`, of which the first `.1` bytes.
    pub folded: Option<(usize, usize)>,
    /// The tool card it is in, which opens to show it, if it is in one.
    /// A call of a closed run shows on a row of its own once the run
    /// opens; until then `key` is that row's and `row` the run's.
    pub card: bool,
    /// The well of `key`'s row it is in, which scrolls on its own.
    pub well: Option<Well>,
}

impl Hit {
    /// What identifies it across projections, whose row indexes differ.
    fn identity(&self) -> (RowKey, usize, usize, usize) {
        (
            self.key.clone(),
            self.para.0 % 2,
            self.para.1,
            self.range.start,
        )
    }
}

/// A match in a row's paragraph: the paragraph's index and the range.
type ParaMatch = (usize, Range<usize>);

/// A paragraph of a row's searchable text.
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
    paras: Vec<Para>,
    /// For a folded prompt, how much of its text shows, as in [`Hit`].
    folded: Option<(usize, usize)>,
    /// Whether it depends on more than the row's version, as a prompt's
    /// fold and a call's output do.
    volatile: bool,
    /// Whether a tool output in it is searched only as far as it was read.
    unread: bool,
    /// The last query's matches in `paras`.
    found: std::cell::RefCell<Option<(String, Vec<ParaMatch>)>>,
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

    /// The matches of `query` in its paragraphs.
    fn matches(&self, query: &str) -> Vec<ParaMatch> {
        let mut found = self.found.borrow_mut();
        if let Some((q, hits)) = &*found
            && q == query
        {
            return hits.clone();
        }
        let hits: Vec<_> = (self.paras.iter().enumerate())
            .flat_map(|(i, p)| matches(&p.text, query).into_iter().map(move |r| (i, r)))
            .collect();
        *found = Some((query.to_owned(), hits.clone()));
        hits
    }
}

pub(super) struct Find {
    editor: Entity<Editor>,
    query: String,
    pub hits: Vec<Hit>,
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
    /// Each row's text, by the row's version.
    texts: HashMap<RowKey, (u64, Rc<RowText>)>,
    /// What had focus when the bar opened.
    restore: Option<FocusHandle>,
    _edits: Subscription,
}

impl Find {
    fn new(cx: &mut Context<ChatView>) -> Self {
        let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| query_style(), cx));
        let edits = cx.subscribe(&editor, |this: &mut ChatView, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.find_edited(cx);
            }
        });
        Self {
            editor,
            query: String::new(),
            hits: Vec::new(),
            current: None,
            partial: false,
            unread: false,
            opening: false,
            texts_settled: 0,
            texts: HashMap::new(),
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
pub(super) fn matches(hay: &str, needle: &str) -> Vec<Range<usize>> {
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
        // A session not yet run has no transcript.
        if self.blank_facts(cx).is_some() {
            return;
        }
        // Not behind the image viewer.
        self.viewer = None;
        if self.find.is_none() {
            let mut find = Find::new(cx);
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
        self.selection
            .update(cx, |s, cx| s.set_found(Vec::new(), None, false, cx));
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
        self.reveal_found(cx);
    }

    fn find_edited(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        find.query = find.editor.read(cx).text().to_owned();
        find.current = None;
        self.search(cx);
        // A new query starts at the last match at or above the view's
        // bottom, nearest what was being read.
        let bottom = self.last_visible_row();
        let Some(find) = &mut self.find else { return };
        if !find.hits.is_empty() {
            let at = find.hits.partition_point(|h| h.row <= bottom);
            find.current = Some(at.saturating_sub(1));
            self.reveal_found(cx);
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
        let Some(find) = &self.find else { return };
        if find.query.is_empty() {
            return;
        }
        let was = find
            .current
            .and_then(|i| find.hits.get(i))
            .map(|h| (h.identity(), h.key.clone()));
        let had = !find.hits.is_empty();
        self.search(cx);
        let Some(find) = &mut self.find else { return };
        if !had && !find.hits.is_empty() {
            // The first matches, found on a page that came in: they are
            // gone to as a new query's are.
            let bottom = self.last_visible_row();
            let Some(find) = &mut self.find else { return };
            let at = find.hits.partition_point(|h| h.row <= bottom);
            find.current = Some(at.saturating_sub(1));
            self.reveal_found(cx);
            return;
        }
        // The match being read stays current while it is there; gone, the
        // next one in its row or after, by row identity.
        find.current = was.and_then(|(identity, key)| {
            let hits = &find.hits;
            hits.iter()
                .position(|h| h.identity() == identity)
                .or_else(|| {
                    let row = self.rows.iter().position(|r| r.key == key)?;
                    let at = hits.partition_point(|h| h.row < row);
                    (!hits.is_empty()).then(|| at.min(hits.len() - 1))
                })
        });
        let opening = std::mem::take(&mut find.opening);
        if opening && find.current.is_some() {
            self.reveal_found(cx);
            return;
        }
        self.publish_found(false, cx);
    }

    /// Finds the query in every row, loading the next earlier page of
    /// the main scope if there is one.
    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.find.as_ref().map(|f| f.query.clone()) else {
            return;
        };
        let older = self.has_older(cx);
        let mut hits = Vec::new();
        let mut unread = false;
        if !query.is_empty() {
            let rows = std::mem::take(&mut self.rows);
            let mut old = std::mem::take(&mut self.find.as_mut().unwrap().texts);
            let mut texts = HashMap::with_capacity(rows.len());
            for (ix, row) in rows.iter().enumerate() {
                let text = match old.remove(&row.key) {
                    Some((ver, text)) if ver == row.ver => text,
                    _ => Rc::new(self.row_text(row, cx)),
                };
                for (i, range) in text.matches(&query) {
                    let para = &text.paras[i];
                    hits.push(Hit {
                        row: ix,
                        key: para.card.clone().unwrap_or_else(|| row.key.clone()),
                        para: (ix * 2 + para.slot, para.n),
                        range,
                        folded: text.folded,
                        card: para.card.is_some(),
                        well: para.well,
                    });
                }
                unread |= text.unread;
                if !text.volatile {
                    texts.insert(row.key.clone(), (row.ver, text));
                }
            }
            self.rows = rows;
            if let Some(find) = &mut self.find {
                find.texts = texts;
            }
            if older {
                self.load_older(&ScopeId::Main {}, cx);
            }
        }
        if let Some(find) = &mut self.find {
            find.hits = hits;
            find.partial = older && !query.is_empty();
            find.unread = unread;
        }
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
            RowKey::Run(scope, _) => return self.run_text(row, scope, cx),
            _ => return RowText::default(),
        };
        let hub = self.hub.clone();
        let Some(item) = self.view(hub.read(cx), scope).and_then(|v| v.get(id)) else {
            return RowText::default();
        };
        let streaming = item.item.status == ItemStatus::Streaming;
        match &item.item.body {
            // A skill's call and a heartbeat's set-up draw rows of their
            // own, not a card.
            ItemBody::ToolCall {
                tool: chasm_model::ToolKind::Skill,
                ..
            } => RowText::default(),
            body @ ItemBody::ToolCall { .. } if super::heartbeats::wake_up_set(body).is_some() => {
                RowText::default()
            }
            ItemBody::ToolCall { .. } => {
                let item = item.clone();
                self.calls_text(&[(&item, row.key.clone())])
            }
            ItemBody::UserMessage {
                text,
                source,
                attachments,
                ..
            } => {
                let attachments = attachments.clone();
                // A heartbeat's bubble shows only the agent's words as text.
                let text = match source {
                    Some(chasm_model::PromptSource::Chasm {
                        reason: chasm_model::ChasmSource::Heartbeat { .. },
                    }) => super::heartbeats::wake_parts(text).1.to_owned(),
                    _ => text.clone(),
                };
                let text = text.as_str();
                let open = self.model.is_open(&row.key);
                // The paragraphs as the bubble draws them, with its
                // mentions' chips.
                let mut paras = |text: &str| -> Vec<String> {
                    let doc = self.prompt_docs.get(text);
                    let shown = self.prompt_decorations(&doc, cx);
                    if shown.is_empty() {
                        return chasm_markup_view::doc_texts(&doc);
                    }
                    let blocks = super::markdown::reword(&doc.blocks, &|run| {
                        let segments = shown.get(&run.as_ptr())?;
                        Some(segments.iter().map(|s| s.text.as_ref()).collect())
                    });
                    chasm_markup_view::doc_texts(&markup::Document { blocks })
                };
                let full = paras(text);
                // Where the folded text ends: its last paragraph and that
                // paragraph's length.
                let folded = (!open)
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
                    });
                // Its open pasted texts, as far as their panels show them.
                let mut paras = RowText::numbered(0, full);
                for (i, a) in attachments.iter().enumerate() {
                    if !self.pasted.contains(&(row.key.clone(), i)) {
                        continue;
                    }
                    if let super::attachments::Pasted::Shown(shown) =
                        super::attachments::shown_text(a.blob(), cx)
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
                    volatile: true,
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

    /// The text of run row `row`: its call's card, for a run of one, or
    /// the cards its calls show on rows of their own once it opens. An
    /// open run of several has none, its calls being rows themselves.
    fn run_text(&mut self, row: &Row, scope: &ScopeId, cx: &mut Context<Self>) -> RowText {
        let hub = self.hub.clone();
        let Some(view) = self.view(hub.read(cx), scope) else {
            return RowText::default();
        };
        let calls: Vec<_> = match row.members.as_slice() {
            [one] => (view.get(one).map(|m| (m.clone(), row.key.clone())))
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
        let mut text = RowText {
            volatile: true,
            ..RowText::default()
        };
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
            let edit = super::diff::Edit {
                id: &item.id,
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
        let (mut ranges, mut current) = (Vec::new(), None);
        for (i, h) in self.find.iter().flat_map(|f| f.hits.iter().enumerate()) {
            // A call of a closed run draws none of its paragraphs.
            if self.rows.get(h.row).is_some_and(|r| r.key != h.key) {
                continue;
            }
            if self.find.as_ref().and_then(|f| f.current) == Some(i) {
                current = Some(ranges.len());
            }
            let at = |offset| Pos {
                key: h.para,
                offset,
            };
            ranges.push((at(h.range.start), at(h.range.end)));
        }
        self.selection
            .update(cx, |s, cx| s.set_found(ranges, current, reveal, cx));
    }

    /// Scrolls to the current match: opens the prompt it is folded in or
    /// the card and run it is in, brings its row into view and, once laid
    /// out, centers it, scrolling the well it is in first.
    fn reveal_found(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self
            .find
            .as_ref()
            .and_then(|f| f.hits.get(f.current?).cloned())
        else {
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
        let bar = div()
            .id("chat-find")
            .key_context(FIND_CONTEXT)
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::close_find))
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_previous))
            .occlude()
            .h(style::height::H32)
            .pl(style::space::S10)
            .pr(style::space::S4)
            .flex()
            .items_center()
            .gap(style::space::S2)
            .bg(style::panel2())
            .border_1()
            .border_color(if focused {
                style::accent()
            } else {
                style::edge()
            })
            .rounded(style::radius::R8)
            .shadow_lg()
            .text_color(style::faint())
            .child(icon(Icon::Search, style::icon::I13).text_color(style::faint()))
            .child(
                div()
                    .w(style::r(190.))
                    .ml(style::space::S6)
                    .overflow_hidden()
                    .child(find.editor.clone()),
            )
            .child(
                div()
                    .min_w(style::r(52.))
                    .mr(style::space::S4)
                    .flex_none()
                    .whitespace_nowrap()
                    .text_right()
                    .ty(style::ty::CAPTION)
                    .children(find.count().map(|(label, none)| {
                        if none {
                            div().text_color(style::fail()).child(label)
                        } else {
                            div().ty(style::ty::CAPTION.mono()).child(label)
                        }
                    })),
            )
            .child(
                button("find-previous", Icon::ChevronDown, style::icon::I12, true)
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::command("Previous match", crate::prefix::Cmd::FindPrev, cx)
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step_find(false, cx))),
            )
            .child(
                button("find-next", Icon::ChevronDown, style::icon::I12, false)
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::command("Next match", crate::prefix::Cmd::FindNext, cx)
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step_find(true, cx))),
            )
            .child(
                button("find-close", Icon::X, style::icon::I11, false)
                    .tooltip_beside(|_, cx| crate::tooltip::keyed("Close", Some("esc"), cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_find(&CloseFind, window, cx)
                    })),
            );
        Some(
            div()
                .absolute()
                .top(style::space::S10)
                .right(style::r(42.))
                .flex()
                .flex_col()
                .items_end()
                .gap(style::space::S4)
                .child(bar)
                .children(unread),
        )
    }

    /// Whether the find bar's query has focus.
    pub(super) fn find_focused(&self, window: &Window, cx: &App) -> bool {
        self.find
            .as_ref()
            .is_some_and(|f| f.editor.focus_handle(cx).contains_focused(window, cx))
    }
}

/// A square button of the bar showing `glyph`, turned over if `up`.
fn button(id: &'static str, glyph: Icon, size: gpui::Rems, up: bool) -> gpui::Stateful<gpui::Div> {
    let mut glyph = icon(glyph, size).text_color(style::muted());
    if up {
        glyph = glyph.with_transformation(gpui::Transformation::rotate(gpui::radians(
            std::f32::consts::PI,
        )));
    }
    div()
        .id(id)
        .flex_none()
        .size(style::height::H24)
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(glyph)
}

pub(super) fn query_style() -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: gpui::font(chasm_editor::platform::ui_font()),
        font_size: style::ty::LABEL.design_size(),
        line_height: style::ty::LABEL.design_line(),
        padding_x: px(0.),
        padding_top: px(0.),
        padding_bottom: px(0.),
        text: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((1, 1)),
        ..palette.editor_style()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use chasm_model::{Item, ItemBody, ItemId, ItemStatus, ScopeId};
    use chasm_protocol::{ItemRev, PageCursor, TimelinePos, TimelineRow};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::tests::{live, mount_split, reply, serve_live, session};
    use super::super::{ChatView, timeline};
    use super::*;
    use crate::sync::SyncHub;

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

    #[gpui::test]
    fn a_query_loads_earlier_pages_until_the_start(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        // The latest 20 turns show; 10 earlier ones are on a page.
        serve(cx, turns(10, 30, &[25]), Some(20));
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, _, partial) = found(chat, cx);
        assert_eq!(rows.len(), 1);
        assert!(partial, "the earlier page isn't searched yet");

        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let page = Event::Topic {
            handle,
            msg: ServerMsg::PageAdded {
                sub: SubId(201),
                seq: 1,
                rows: turns(0, 10, &[2]),
                older: None,
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![page], cx));
        cx.run_until_parked();
        let (rows, current, partial) = found(chat, cx);
        assert_eq!(rows.len(), 2, "the page's match is found");
        assert!(!partial);
        // The match being read stays the current one.
        assert_eq!(current, Some(1));
    }

    #[gpui::test]
    fn a_first_match_on_an_earlier_page_is_gone_to(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        // The latest 20 turns show; 10 earlier ones are on a page.
        serve(cx, turns(10, 30, &[]), Some(20));
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, current, partial) = found(chat, cx);
        assert_eq!((rows.len(), current, partial), (0, None, true));

        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let page = Event::Topic {
            handle,
            msg: ServerMsg::PageAdded {
                sub: SubId(201),
                seq: 1,
                rows: turns(0, 10, &[2]),
                older: None,
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![page], cx));
        frames(cx);
        let (rows, current, partial) = found(chat, cx);
        assert_eq!((rows.len(), current, partial), (1, Some(0), false));
        assert!(in_view(chat, rows[0], cx), "row {} isn't in view", rows[0]);
    }

    #[gpui::test]
    fn a_match_in_a_folded_prompt_opens_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let long: String = (0..20).map(|i| format!("line {i}\n")).collect();
        let mut rows = turns(0, 3, &[]);
        rows.push(prompt(6, &format!("{long}the zebra at the end")));
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let (rows, current, _) = found(chat, cx);
        assert_eq!((rows.len(), current), (1, Some(0)));
        let key = chat.read_with(cx, |c, _| c.rows[rows[0]].key.clone());
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&key)));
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
    fn command(pos: u64, command: &str, output: &str, cut: bool) -> TimelineRow {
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
            let hit = f.hits[f.current.unwrap()].clone();
            let row = c.rows[hit.row].key.clone();
            let drawn = (c.selection.read(cx).paragraphs())
                .find(|(key, _)| *key == hit.para)
                .map(|(_, text)| text.to_owned());
            (hit, row, drawn)
        })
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
        rows.push(command(6, "make", "building zebra", true));
        serve(cx, rows, None);
        let chat = &chats[0];

        find(chat, "zebra", cx);
        let found = chat.read_with(cx, |c, _| {
            let f = c.find.as_ref().unwrap();
            (f.hits.len(), f.unread)
        });
        assert_eq!(found, (1, true));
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
