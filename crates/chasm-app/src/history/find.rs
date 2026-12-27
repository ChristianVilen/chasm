//! Find in the preview, and the match a session was found by.
//!
//! A session found by a message shows at that message, its match tinted:
//! the page that holds it is asked for first, and nothing is drawn until
//! it is in view. `find` opens the bar over the preview's top right corner
//! on the phrase tinted; ↵ steps to the next match down, ⇧↵ to the one up,
//! and Esc closes it and gives the keys back to the query.
//!
//! It searches what the preview shows as selectable text: prompts and
//! replies, what each tool call works on and the notices, a folded prompt
//! whole and the calls of a closed run too. Going to a match opens what
//! hides it. While the bar is open, the earlier messages load page after
//! page.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use chasm_editor::{Editor, EditorEvent};
use chasm_model::ItemStatus;
use chasm_protocol::HistoryHit;
use chasm_ui::find_bar::{self, query_style};
use chasm_ui::selectable::{FoundParagraphs, Pos};
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, ListOffset, Subscription, Window, actions,
    canvas, div, prelude::*, px,
};
use markup::Document;

use super::{HistoryBrowser, Preview, Shown};
use crate::chat::find::matches;
use crate::chat::folded_prompt;
use crate::chooser::{Next, Previous};
use crate::style;

actions!(
    history,
    [
        /// Opens the preview's find bar, or selects its query.
        Find,
        /// The next match down.
        FindNext,
        /// The next match up.
        FindPrevious,
        /// Closes the find bar.
        CloseFind,
    ]
);

const FIND_CONTEXT: &str = "HistoryFind";

/// How much before the message sought is read, as [`HistoryMessage::id`]
/// counts time, for what led to it.
///
/// [`HistoryMessage::id`]: chasm_protocol::HistoryMessage::id
const BEFORE: i64 = (10 * 60 * 1000) << 16;

/// Binds the find bar's keys, over History's own.
pub(super) fn init(cx: &mut App) {
    find_bar::bind_keys(cx, FIND_CONTEXT, FindNext, FindPrevious, CloseFind);
}

/// The message a session was found by, and what matched there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Aim {
    message: i64,
    find: Vec<String>,
}

impl Aim {
    pub fn of(hit: &HistoryHit) -> Option<Self> {
        let snippet = hit.snippet.as_ref()?;
        let message = snippet.message.filter(|_| !snippet.find.is_empty())?;
        Some(Self {
            message,
            find: snippet.find.clone(),
        })
    }

    /// The message the page asked for reaches back to.
    pub fn until(&self) -> i64 {
        self.message.saturating_sub(BEFORE)
    }
}

struct Hit {
    /// Its paragraph's selection key: its message's ID and its number.
    key: (usize, usize),
    range: Range<usize>,
}

struct Bar {
    editor: Entity<Editor>,
    _edits: Subscription,
}

/// What is found in a preview.
#[derive(Default)]
pub(super) struct Finding {
    /// What the session was found by, whether it was gone to or not.
    pub aim: Option<Aim>,
    /// The aim's message is still to load.
    pub seeking: bool,
    query: String,
    hits: Vec<Hit>,
    current: Option<usize>,
    bar: Option<Bar>,
    /// The reveal last done, as the selection counts them, and how often
    /// the one after was tried.
    reveal: Rc<Cell<(u64, u8)>>,
    /// Nothing is drawn until the first match is in view.
    hidden: bool,
}

impl Finding {
    pub fn new(aim: Option<Aim>) -> Self {
        Self {
            seeking: aim.is_some(),
            hidden: aim.is_some(),
            aim,
            ..Self::default()
        }
    }

    pub fn bar_open(&self) -> bool {
        self.bar.is_some()
    }

    fn count(&self, partial: bool) -> Option<(String, bool)> {
        if self.hits.is_empty() && partial && !self.query.is_empty() {
            return Some(("Searching…".to_owned(), false));
        }
        find_bar::format_count(&self.query, self.current, self.hits.len()).map(|(label, none)| {
            let more = if partial { "+" } else { "" };
            (label + more, none)
        })
    }
}

impl HistoryBrowser {
    /// Goes to the message the selected session was found by once the page
    /// that holds it is there, asking for it until then.
    pub(super) fn seek_aim(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.preview else { return };
        let Some(aim) = p.finding.aim.clone().filter(|_| p.finding.seeking) else {
            return;
        };
        if !p.answered {
            return;
        }
        if !p.messages.iter().any(|m| m.id == aim.message) {
            let before = p.messages.first().is_some_and(|m| aim.message < m.id);
            if before && p.earlier && !p.earlier_failed {
                return self.earlier(cx);
            }
            p.finding.seeking = false;
            p.finding.hidden = false;
            return cx.notify();
        }
        p.finding.seeking = false;
        let body = aim.message as usize;
        for phrase in &aim.find {
            self.search(phrase.clone(), cx);
            let Some(p) = &mut self.preview else { return };
            let at = p.finding.hits.iter().position(|h| h.key.0 == body);
            if at.is_some() {
                p.finding.current = at;
                return self.show_match(cx);
            }
        }
        // Drawn otherwise than it is written, it is gone to all the same.
        self.search(String::new(), cx);
        if let Some(p) = &mut self.preview {
            p.finding.hidden = false;
            if let Some(ix) = p.line_of(aim.message) {
                p.scroll_to(ix);
            }
        }
        cx.notify();
    }

    /// Follows what the selected session is found by now, where the
    /// preview stays: another query may match another message in it.
    pub(super) fn aim_again(&mut self, cx: &mut Context<Self>) {
        let aim = (self.selected_hit()).and_then(|hit| Aim::of(&hit.value));
        let Some(p) = &mut self.preview else { return };
        if p.finding.aim == aim || p.finding.bar_open() {
            return;
        }
        p.finding.seeking = aim.is_some();
        p.finding.hidden &= aim.is_some();
        p.finding.aim = aim;
        if p.finding.seeking {
            self.seek_aim(cx);
        } else {
            self.search(String::new(), cx);
        }
        cx.notify();
    }

    /// Searches the messages loaded for `query`, keeping the match it is
    /// at while that is still one.
    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let dirs = self.dirs();
        let (home, zoom) = (self.home(), self.zoom);
        let Some(p) = &mut self.preview else { return };
        let was = (p.finding.current.and_then(|i| p.finding.hits.get(i)))
            .filter(|_| p.finding.query == query)
            .map(|h| (h.key, h.range.start));
        let mut hits = Vec::new();
        let mut found = Vec::new();
        if !query.is_empty() {
            for at in 0..p.messages.len() {
                for (key, text) in p.paragraphs(at, &dirs, home.as_deref(), zoom, cx) {
                    let ranges = matches(&text, &query);
                    if ranges.is_empty() {
                        continue;
                    }
                    hits.extend(ranges.iter().map(|range| Hit {
                        key,
                        range: range.clone(),
                    }));
                    found.push((key, ranges.into()));
                }
            }
        }
        p.finding.current = was.and_then(|was| {
            hits.iter()
                .position(|h| (h.key, h.range.start) == was)
                .or_else(|| (!hits.is_empty()).then_some(0))
        });
        p.finding.hits = hits;
        p.finding.query = query;
        style::refresh_found_colors(&p.selection, cx);
        p.publish(found.into(), false, cx);
    }

    /// Searches again once more messages came, and asks for those before
    /// them while the bar is open.
    pub(super) fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.preview else { return };
        if p.finding.query.is_empty() {
            return;
        }
        let fresh = p.finding.current.is_none();
        self.search(p.finding.query.clone(), cx);
        let Some(p) = &mut self.preview else { return };
        if !p.finding.bar_open() {
            return;
        }
        if fresh && !p.finding.hits.is_empty() {
            p.finding.current = Some(p.finding.hits.len() - 1);
            self.show_match(cx);
        }
        self.find_earlier(cx);
    }

    fn find_earlier(&mut self, cx: &mut Context<Self>) {
        let more = (self.preview.as_ref()).is_some_and(|p| {
            p.finding.bar_open() && !p.finding.query.is_empty() && !p.earlier_failed
        });
        if more {
            self.earlier(cx);
        }
    }

    /// Opens what hides the current match and scrolls to it.
    fn show_match(&mut self, cx: &mut Context<Self>) {
        let dirs = self.dirs();
        let (home, zoom) = (self.home(), self.zoom);
        let Some(p) = &mut self.preview else { return };
        let Some(hit) = p.finding.current.and_then(|i| p.finding.hits.get(i)) else {
            return;
        };
        let (key, range) = (hit.key, hit.range.clone());
        let Some(ix) = p.line_of(key.0 as i64) else {
            return;
        };
        let closed = match &p.rows[ix - 1] {
            Shown::Calls(calls) if calls.len() > 1 => {
                Some(p.messages[calls.start].id).filter(|id| !p.open.contains(id))
            }
            Shown::Calls(_) => None,
            Shown::Message(at) => {
                let m = p.messages[*at].clone();
                (folded_prompt(&m.text).filter(|_| m.user && !p.open.contains(&m.id)))
                    .filter(|folded| {
                        let shown = p.prompt_texts(folded, &dirs, home.as_deref(), zoom, cx);
                        let whole = p.prompt_texts(&m.text, &dirs, home.as_deref(), zoom, cx);
                        // Markup cut by the fold can read otherwise.
                        let same = |n: usize| shown.get(n) == whole.get(n);
                        !(same(key.1 - 1)
                            || shown.get(key.1 - 1).is_some_and(|s| {
                                range.end <= s.len() && whole[key.1 - 1].starts_with(s.as_str())
                            }))
                    })
                    .map(|_| m.id)
            }
        };
        if let Some(id) = closed {
            self.toggle_open(id, cx);
        }
        let Some(p) = &mut self.preview else { return };
        // Laid out in this frame already, where it was far from view.
        if p.list.bounds_for_item(ix).is_none() {
            p.scroll_to(ix);
        }
        let reveal = &p.finding.reveal;
        reveal.set((reveal.get().0, 0));
        let ranges = p.finding.paragraphs();
        p.publish(ranges, true, cx);
        cx.notify();
    }

    pub(super) fn step_find(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(p) = &mut self.preview else { return };
        let n = p.finding.hits.len();
        if n == 0 || !p.finding.bar_open() {
            return;
        }
        p.finding.current = Some(match (p.finding.current, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        self.show_match(cx);
    }

    /// Opens the bar on the phrase tinted, or selects its query if open.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.preview else { return };
        if p.finding.bar.is_none() {
            let query = p.finding.query.clone();
            let editor = cx.new(|cx| chasm_ui::theme::editor(&query, |_| query_style(), cx));
            let edits = cx.subscribe(&editor, |this, editor, event, cx| {
                if matches!(event, EditorEvent::Edited) {
                    this.find_edited(editor.read(cx).text().to_owned(), cx);
                }
            });
            p.finding.bar = Some(Bar {
                editor,
                _edits: edits,
            });
        }
        if let Some(bar) = &p.finding.bar {
            let editor = bar.editor.clone();
            let len = editor.read(cx).text().len();
            editor.update(cx, |e, cx| e.select_range(0..len, cx));
            window.focus(&editor.focus_handle(cx), cx);
        }
        self.find_earlier(cx);
        cx.notify();
    }

    fn find_edited(&mut self, query: String, cx: &mut Context<Self>) {
        self.search(query, cx);
        let Some(p) = &mut self.preview else { return };
        // The last match at or above the line at the view's top, nearest
        // what was being read; the first one otherwise.
        let top = p.list.logical_scroll_top().item_ix.max(1);
        let from = (p.rows.get(top - 1)).map_or(usize::MAX, |r| p.first_id(r) as usize);
        let hits = &p.finding.hits;
        let next = hits.partition_point(|h| h.key.0 < from);
        p.finding.current = (!hits.is_empty()).then(|| next.min(hits.len() - 1));
        self.show_match(cx);
        self.find_earlier(cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.preview else { return };
        if p.finding.bar.take().is_none() {
            return;
        }
        self.search(String::new(), cx);
        // Held on, Esc doesn't go on to clear the query.
        self.escape_down = true;
        window.focus(&self.query_focus(cx), cx);
        cx.notify();
    }

    /// The bar, over the preview's top right corner; its field gives way in
    /// a narrow preview.
    pub(super) fn find_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.preview.as_ref()?;
        let bar = p.finding.bar.as_ref()?;
        let count = p.finding.count(p.earlier && !p.earlier_failed);
        let bar = find_bar::compose(find_bar::FindBar {
            id: "history-find",
            context: FIND_CONTEXT,
            focused: bar.editor.focus_handle(cx).contains_focused(window, cx),
            editor: bar.editor.clone().into_any_element(),
            count: count.map(|(label, none)| (label.into(), none)),
            count_selector: None,
            toggles: Vec::new(),
            previous_id: "history-find-previous",
            previous_tooltip: Box::new(|_, cx| {
                crate::tooltip::command("Previous match", crate::prefix::Cmd::FindPrev, cx)
            }),
            on_previous: Box::new(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
            next_id: "history-find-next",
            next_tooltip: Box::new(|_, cx| {
                crate::tooltip::command("Next match", crate::prefix::Cmd::FindNext, cx)
            }),
            on_next: Box::new(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
            close_id: "history-find-close",
            on_close: Box::new(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
        })
        .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
        .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step_find(true, cx)))
        .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.step_find(false, cx)))
        // The arrows stay with what has the keys: another session would
        // take the bar away.
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step_find(true, cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step_find(false, cx)))
        .on_action(|_: &super::DeleteSelected, window, cx| {
            window.dispatch_action(Box::new(chasm_editor::DeleteToLineStart), cx)
        })
        .min_w_0();
        Some(
            div()
                .absolute()
                .top(style::space::S10)
                .left(style::space::S10)
                .right(style::r(18.))
                .flex()
                .justify_end()
                .child(bar)
                .into_any_element(),
        )
    }

    /// Whether the preview's messages are drawn yet; asks for frames until
    /// the match they show first is in view.
    pub(super) fn preview_drawn(&mut self, window: &mut Window, cx: &App) -> bool {
        let Some(p) = &mut self.preview else {
            return true;
        };
        if p.finding.hidden && !p.finding.seeking {
            let wanted = p.selection.read(cx).found_reveal();
            if wanted.is_none_or(|(serial, ..)| p.finding.reveal.get().0 == serial) {
                p.finding.hidden = false;
            } else {
                window.request_animation_frame();
            }
        }
        !p.finding.hidden
    }

    /// Laid out after the preview's lines, so it sees where this frame
    /// placed the match to scroll to: it centers that match, or scrolls to
    /// its line while that isn't laid out.
    pub(super) fn reveal_match(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let p = self.preview.as_ref()?;
        let (list, selection) = (p.list.clone(), p.selection.clone());
        let reveal = p.finding.reveal.clone();
        let hit = p.finding.current.and_then(|i| p.finding.hits.get(i));
        let ix = hit.and_then(|h| p.line_of(h.key.0 as i64));
        let view = cx.entity_id();
        let place = move |window: &mut Window, cx: &mut App| {
            let Some((serial, _, rect)) = selection.read(cx).found_reveal() else {
                return;
            };
            let (done, tries) = reveal.get();
            if serial == done {
                return;
            }
            let viewport = list.viewport_bounds();
            match (rect, ix) {
                (Some(rect), _) => {
                    // Clear of the find bar above.
                    let shown = tries == 0
                        && rect.top() > viewport.top() + px(56.)
                        && rect.bottom() < viewport.bottom() - px(24.);
                    if !shown {
                        list.scroll_by(rect.center().y - viewport.center().y);
                    }
                    reveal.set((serial, 0));
                }
                (None, Some(item_ix)) if tries < 3 => {
                    list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                    reveal.set((done, tries + 1));
                }
                _ => reveal.set((serial, 0)),
            }
            window.on_next_frame(move |_, cx| cx.notify(view));
        };
        Some(
            canvas(move |_, window, cx| place(window, cx), |_, _, _, _| {})
                .absolute()
                .size_0(),
        )
    }
}

impl Finding {
    fn paragraphs(&self) -> FoundParagraphs {
        (self.hits.chunk_by(|a, b| a.key == b.key))
            .map(|hits| {
                let ranges = hits.iter().map(|h| h.range.clone()).collect();
                (hits[0].key, ranges)
            })
            .collect()
    }
}

impl Preview {
    /// The list's line that shows message `id`.
    fn line_of(&self, id: i64) -> Option<usize> {
        let at = self.messages.binary_search_by_key(&id, |m| m.id).ok()?;
        let row = self.rows.iter().position(|row| match row {
            Shown::Message(m) => *m == at,
            Shown::Calls(calls) => calls.contains(&at),
        })?;
        Some(row + 1)
    }

    fn scroll_to(&self, item_ix: usize) {
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
    }

    fn publish(&self, found: FoundParagraphs, reveal: bool, cx: &mut App) {
        let hit = self.finding.current.and_then(|i| self.finding.hits.get(i));
        let current = hit.map(|h| Pos {
            key: h.key,
            offset: h.range.start,
        });
        (self.selection).update(cx, |s, cx| s.set_found(found, current, reveal, cx));
    }

    /// A prompt's paragraphs as its bubble draws them, with its mentions'
    /// chips.
    fn prompt_texts(
        &mut self,
        text: &str,
        dirs: &[String],
        home: Option<&std::path::Path>,
        zoom: f32,
        cx: &mut App,
    ) -> Vec<String> {
        let doc = self.prompt_docs.get(text);
        let cwd = dirs.first().map(std::path::Path::new);
        let chips: HashMap<_, _> =
            crate::chat::file_mention::prompt_chips(&doc, cwd, home, zoom, cx);
        if chips.is_empty() {
            return chasm_markup_view::doc_texts(&doc);
        }
        let blocks = crate::chat::reword(&doc.blocks, &|run| {
            let segments = chips.get(&run.as_ptr())?;
            Some(segments.iter().map(|s| s.text.as_ref()).collect())
        });
        chasm_markup_view::doc_texts(&Document { blocks })
    }

    /// The paragraphs message `at` draws, unfolded, with their selection
    /// keys.
    fn paragraphs(
        &mut self,
        at: usize,
        dirs: &[String],
        home: Option<&std::path::Path>,
        zoom: f32,
        cx: &mut App,
    ) -> Vec<((usize, usize), String)> {
        let m = &self.messages[at];
        let body = m.id as usize;
        if let Some(t) = &m.tool {
            return vec![((body, 0), crate::chat::tool_arg(t.tool, &t.input, dirs))];
        }
        if let Some(notice) = &m.notice {
            let text = crate::chat::context_text(notice, ItemStatus::Complete).0;
            return vec![((body, 0), text)];
        }
        let texts = if m.user {
            let text = m.text.clone();
            self.prompt_texts(&text, dirs, home, zoom, cx)
        } else {
            let doc = (self.docs.entry(m.id))
                .or_insert_with(|| Rc::new(markup::github::parse_reply(&m.text)));
            chasm_markup_view::doc_texts(doc)
        };
        (texts.into_iter().enumerate())
            .map(|(i, text)| ((body, i + 1), text))
            .collect()
    }
}
