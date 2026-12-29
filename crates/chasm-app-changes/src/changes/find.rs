//! Find in the panel: `find` while it has focus opens the find bar over
//! the top right corner of what it shows.
//!
//! It searches the lines of the file shown whole, or the rows of the diff
//! shown: one file's, or every file's in the one scroll, whose patches
//! are read for it. Every match is tinted and the one the search is at
//! filled, and where they are shows down the right edge. ↵ steps to the
//! next match and ⇧↵ to the one before, wrapping, each scrolled into
//! view. Esc closes the bar and gives the panel the keys.
//!
//! A query that starts with a colon is a line's number instead: the file
//! goes to that line, marked, or a diff to the nearest line it has. ↵
//! then closes the bar.

use chasm_editor::{Editor, EditorEvent};
use chasm_ui::find_bar;
use chasm_ui::selectable::{FoundRanges, Key, Pos};
use gpui::Subscription;

use super::*;

/// For each row of a file, whether the split view draws it on the old
/// side and on the new; `None` where the file isn't drawn split.
type Sides = Option<HashMap<usize, (bool, bool)>>;

actions!(
    changes,
    [
        /// Opens the panel's find bar, or selects its query.
        Find,
        /// The next match down.
        FindNext,
        /// The next match up.
        FindPrevious,
        /// Closes the find bar.
        CloseFind,
    ]
);

/// The find bar's key context.
const FIND_CONTEXT: &str = "ChangesFind";

/// The lines kept above a match scrolled to.
const FOUND_ABOVE: usize = 3;

/// The marks down the edge at most: matches closer than a mark's height
/// share one.
const TICKS: usize = 300;

/// Binds the find bar's keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub(super) fn init(cx: &mut App) {
    find_bar::bind_keys(cx, FIND_CONTEXT, FindNext, FindPrevious, CloseFind);
}

/// One match: its row and where it is in the row's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    /// The changed file whose diff it is in, by index; none in the file
    /// shown whole.
    pub file: Option<usize>,
    /// The row, or the block of a file shown rendered.
    pub row: usize,
    /// In a block, its paragraph, counted from 1.
    pub para: usize,
    pub range: Range<usize>,
}

/// The panel's find bar: what it looks for and where that is.
pub(super) struct Bar {
    pub editor: Entity<Editor>,
    pub query: String,
    /// The matches, in reading order.
    pub hits: Vec<Hit>,
    pub current: Option<usize>,
    /// The line a `:line` query went to and, of a whole file, how many
    /// lines it has.
    pub line: Option<(u32, Option<u32>)>,
    /// How far down what is shown each mark of the edge is, from 0 to 1,
    /// and whether it is the current match's.
    pub ticks: Vec<(f32, bool)>,
    _edits: Subscription,
}

impl Bar {
    /// The line a query asks for, if it is one of the form `:line`.
    fn asks_line(query: &str) -> Option<Option<u32>> {
        let number = query.strip_prefix(':')?;
        Some(number.trim().parse().ok().filter(|n| *n > 0))
    }

    /// The count to show, and whether it says nothing matches.
    pub fn count(&self) -> Option<(String, bool)> {
        if self.query.is_empty() {
            return None;
        }
        if Self::asks_line(&self.query).is_some() {
            return self.line.map(|line| match line {
                (line, Some(of)) => (format!("line {line} of {of}"), false),
                (line, None) => (format!("line {line}"), false),
            });
        }
        find_bar::format_count(&self.query, self.current, self.hits.len())
    }
}

impl ChangesView {
    /// Opens the find bar, or selects its query if open; with `text`, it
    /// holds that instead, the caret after it.
    pub(super) fn open_find(
        &mut self,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.folder.is_some() && self.viewing.is_none() {
            return;
        }
        let find = self.find.get_or_insert_with(|| {
            let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| find_bar::query_style(), cx));
            let edits = cx.subscribe(&editor, |this: &mut Self, _, event, cx| {
                if matches!(event, EditorEvent::Edited) {
                    this.find_edited(cx);
                }
            });
            Bar {
                editor,
                query: String::new(),
                hits: Vec::new(),
                current: None,
                line: None,
                ticks: Vec::new(),
                _edits: edits,
            }
        });
        let editor = find.editor.clone();
        match text {
            Some(text) => editor.update(cx, |e, cx| {
                e.set_text(text, cx);
                e.select_range(text.len()..text.len(), cx);
            }),
            None => {
                let len = editor.read(cx).text().len();
                editor.update(cx, |e, cx| e.select_range(0..len, cx));
            }
        }
        window.focus(&editor.focus_handle(cx), cx);
        if text.is_some() {
            self.find_edited(cx);
        }
        // Every file's rows are searched, so every file's are read.
        if self.one_scroll() {
            for index in self.shown_files() {
                self.want(index, cx);
            }
        }
        cx.notify();
    }

    /// Whether the find bar is open.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finding(&self) -> bool {
        self.find.is_some()
    }

    /// Closes the find bar and gives the panel the keys.
    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_find(cx);
        window.focus(&self.focus, cx);
    }

    /// Closes the find bar, untinting what it found.
    pub(super) fn drop_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.publish_found(false, cx);
            cx.notify();
        }
    }

    /// Searches for the query as typed, going to its first match from the
    /// row at the top on; or to the line it names.
    fn find_edited(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.editor.read(cx).text().to_owned();
        if query == find.query {
            return;
        }
        find.query = query.clone();
        find.line = None;
        if let Some(line) = Bar::asks_line(&query) {
            find.hits.clear();
            find.current = None;
            let went = line.and_then(|line| self.go_to_line(line, cx));
            if let Some(find) = &mut self.find {
                find.line = went;
            }
            return self.publish_found(false, cx);
        }
        let hits = self.search(&query);
        let top = self.shown_list().logical_scroll_top().item_ix;
        let current = (!hits.is_empty()).then(|| {
            (hits.iter())
                .position(|hit| self.hit_item(hit).is_some_and(|item| item >= top))
                .unwrap_or(0)
        });
        if let Some(find) = &mut self.find {
            find.hits = hits;
            find.current = current;
        }
        self.publish_found(true, cx);
    }

    /// Searches again, what is shown having changed: the search stays at
    /// the match it was at, by its place in the order.
    pub(super) fn refind(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        if Bar::asks_line(&find.query).is_some() {
            return;
        }
        let hits = self.search(&find.query);
        if let Some(find) = &mut self.find {
            let last = hits.len().checked_sub(1);
            find.current = match (find.current, last) {
                (_, None) => None,
                (Some(i), Some(last)) => Some(i.min(last)),
                (None, Some(_)) => Some(0),
            };
            find.hits = hits;
        }
        self.publish_found(false, cx);
    }

    /// Searches again after the rows of the file at `index` went to `rows`,
    /// staying at the very match it was at.
    pub(super) fn refind_moved(
        &mut self,
        index: usize,
        rows: &[Option<usize>],
        cx: &mut Context<Self>,
    ) {
        let at = (self.find.as_ref())
            .and_then(|find| find.hits.get(find.current?).cloned())
            .and_then(|mut hit| {
                if hit.file == Some(index) {
                    hit.row = (*rows.get(hit.row)?)?;
                }
                Some(hit)
            });
        self.refind(cx);
        if let (Some(find), Some(at)) = (&mut self.find, at)
            && let Some(now) = find.hits.iter().position(|hit| *hit == at)
            && find.current != Some(now)
        {
            find.current = Some(now);
            self.publish_found(false, cx);
        }
    }

    /// The matches of `query` in what is shown, in reading order.
    fn search(&self, query: &str) -> Vec<Hit> {
        let matches = crate::chat::find::matches;
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        let mut rows = |file: Option<usize>, prepared: &Prepared| {
            for row in 0..prepared.rows.len() {
                let Some(text) = prepared.text(row) else {
                    continue;
                };
                hits.extend(matches(text, query).into_iter().map(|range| Hit {
                    file,
                    row,
                    para: 0,
                    range,
                }));
            }
        };
        if let Some(rendered) = self.rendered() {
            return (rendered.search(query).into_iter())
                .map(|(row, para, range)| Hit {
                    file: None,
                    row,
                    para,
                    range,
                })
                .collect();
        }
        if let Some(viewing) = self.whole() {
            if let Some(Patch::Ready { prepared, .. }) = &viewing.patch {
                rows(None, prepared);
            }
            return hits;
        }
        for index in self.shown_files() {
            let Some(file) = self.files().get(index) else {
                continue;
            };
            if self.one_scroll() && self.folded.contains(&file.path) {
                continue;
            }
            if let Some(Patch::Ready { prepared, .. }) = self.patches.get(&file.path) {
                rows(Some(index), prepared);
            }
        }
        hits
    }

    /// The item of the list shown that draws `hit`'s row.
    fn hit_item(&self, hit: &Hit) -> Option<usize> {
        match hit.file {
            None => Some(hit.row),
            Some(index) => self.item_of(index, &self.files().get(index)?.path, hit.row),
        }
    }

    /// The paragraphs `hit`'s row is drawn as: one, or side by side, one
    /// in each column it shows in. `sides` holds each file's row table,
    /// built on first use.
    fn hit_keys(&self, hit: &Hit, sides: &mut HashMap<usize, Sides>) -> Vec<Key> {
        let Some(index) = hit.file else {
            return match self.rendered() {
                Some(_) => vec![(hit.row, hit.para)],
                None => vec![(hit.row << 2, 0)],
            };
        };
        let key = |bit: usize| ((index << 40) | (hit.row << 2) | bit, 0);
        let table = sides.entry(index).or_insert_with(|| {
            let pairs = (self.files().get(index)).and_then(|f| self.pairs.get(&f.path));
            let pairs = pairs.filter(|_| self.split_on)?;
            let mut rows: HashMap<usize, (bool, bool)> = HashMap::new();
            for pair in pairs {
                if let Some(old) = pair.old {
                    rows.entry(old).or_default().0 = true;
                }
                if let Some(new) = pair.new {
                    rows.entry(new).or_default().1 = true;
                }
            }
            Some(rows)
        });
        let Some(rows) = table else {
            return vec![key(0)];
        };
        let (old, new) = rows.get(&hit.row).copied().unwrap_or_default();
        let mut keys = Vec::new();
        if old {
            keys.push(key(1));
        }
        if new {
            keys.push(key(2));
        }
        keys
    }

    /// Moves to the next match down, or up, wrapping. On a line's number,
    /// it closes the bar.
    pub(super) fn step_find(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let n = find.hits.len();
        if n == 0 {
            return;
        }
        find.current = Some(match (find.current, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        self.publish_found(true, cx);
    }

    /// Tints the matches in what is shown and marks where they are down
    /// the edge; scrolls to the one the search is at if `reveal` and it
    /// isn't in view.
    fn publish_found(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let (hits, current) = match &self.find {
            Some(find) => (find.hits.clone(), find.current),
            None => (Vec::new(), None),
        };
        let mut sides = HashMap::new();
        let mut found: std::collections::BTreeMap<Key, Vec<Range<usize>>> = Default::default();
        for hit in &hits {
            for key in self.hit_keys(hit, &mut sides) {
                found.entry(key).or_default().push(hit.range.clone());
            }
        }
        let found: Vec<(Key, FoundRanges)> = (found.into_iter())
            .map(|(key, ranges)| (key, ranges.into()))
            .collect();
        let at = current.and_then(|i| hits.get(i));
        if let Some(hit) = at.filter(|_| reveal)
            && let Some(rendered) = self.rendered()
        {
            rendered.reveal(hit.row, hit.para);
        }
        let pos = at.and_then(|hit| {
            Some(Pos {
                key: *self.hit_keys(hit, &mut sides).first()?,
                offset: hit.range.start,
            })
        });
        let whole = match self.rendered() {
            Some(rendered) => Some(rendered.selection.clone()),
            None => self.whole().map(|v| v.selection.clone()),
        };
        let none = || (Vec::new().into(), None);
        let (in_file, in_diff) = match whole.is_some() {
            true => ((found.into(), pos), none()),
            false => (none(), (found.into(), pos)),
        };
        if let Some(selection) = &whole {
            selection.update(cx, |s, cx| s.set_found(in_file.0, in_file.1, false, cx));
        }
        (self.selection).update(cx, |s, cx| s.set_found(in_diff.0, in_diff.1, false, cx));

        // Where each match is down the list, the current one's last so
        // it is the one a shared mark shows.
        let total = self.shown_list().item_count().max(1) as f32;
        let mut ticks: Vec<(usize, bool)> = Vec::new();
        let slot = |item: usize| (item as f32 / total * TICKS as f32) as usize;
        let items: HashMap<(usize, usize), usize> = match whole.is_some() {
            true => HashMap::new(),
            false => (self.items.iter().enumerate())
                .flat_map(|(ix, item)| match *item {
                    Item::Row(f, r) => vec![((f, r), ix)],
                    Item::Pair(f, k) => {
                        let pair = (self.files().get(f))
                            .and_then(|file| self.pairs.get(&file.path))
                            .and_then(|pairs| pairs.get(k));
                        (pair.into_iter())
                            .flat_map(|p| [p.old, p.new])
                            .flatten()
                            .map(|r| ((f, r), ix))
                            .collect()
                    }
                    _ => Vec::new(),
                })
                .collect(),
        };
        let item_of = |hit: &Hit| match hit.file {
            None => Some(hit.row),
            Some(f) => items.get(&(f, hit.row)).copied(),
        };
        for hit in &hits {
            if let Some(item) = item_of(hit)
                && ticks.last().is_none_or(|(last, _)| *last != slot(item))
            {
                ticks.push((slot(item), false));
            }
        }
        if let Some(item) = at.and_then(item_of) {
            ticks.retain(|(s, _)| *s != slot(item));
            ticks.push((slot(item), true));
        }
        if let Some(find) = &mut self.find {
            find.ticks = (ticks.into_iter())
                .map(|(slot, current)| (slot as f32 / TICKS as f32, current))
                .collect();
        }

        if let Some(hit) = at.filter(|_| reveal)
            && let Some(item) = self.hit_item(hit)
        {
            let list = self.shown_list().clone();
            let viewport = list.viewport_bounds();
            let shown = list.bounds_for_item(item).is_some_and(|row| {
                row.top() >= viewport.top() && row.bottom() <= viewport.bottom()
            });
            if !shown {
                // The file clicked in the list is left behind.
                self.settling = None;
                self.went_to = None;
                list.scroll_to(ListOffset {
                    item_ix: item.saturating_sub(FOUND_ABOVE),
                    offset_in_item: px(0.),
                });
            }
            // A match off to the side of long lines comes into view.
            if !self.wrap_on && self.rendered().is_none() {
                let text = match hit.file {
                    None => self.whole().and_then(|v| v.patch.as_ref()),
                    Some(f) => (self.files().get(f)).and_then(|f| self.patches.get(&f.path)),
                };
                let before = match text {
                    Some(Patch::Ready { prepared, .. }) => (prepared.text(hit.row))
                        .and_then(|text| text.get(..hit.range.start))
                        .map_or(0, |text| text.chars().count()),
                    _ => 0,
                };
                let x = self.ch * before as f32;
                let room = (self.width - self.ch * (GUTTER + 12.)).max(px(0.));
                if x < self.scroll_x || x > self.scroll_x + room {
                    self.scroll_x = (x - room / 3.).max(px(0.));
                }
            }
        }
        cx.notify();
    }

    /// `body`, what the panel shows, with the find bar over its top right
    /// corner and the matches' marks down its right edge.
    pub(super) fn searched(
        &self,
        body: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bar = self.find.as_ref().map(|find| {
            let focused = find.editor.focus_handle(cx).contains_focused(window, cx);
            find_bar::compose(find_bar::FindBar {
                id: "changes-find",
                context: FIND_CONTEXT,
                focused,
                editor: find.editor.clone().into_any_element(),
                count: find.count().map(|(label, none)| (label.into(), none)),
                count_selector: Some("changes-find-count"),
                toggles: Vec::new(),
                previous_id: "changes-find-previous",
                previous_tooltip: Box::new(|_, cx| {
                    crate::tooltip::command("Previous match", crate::prefix::Cmd::FindPrev, cx)
                }),
                on_previous: Box::new(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                next_id: "changes-find-next",
                next_tooltip: Box::new(|_, cx| {
                    crate::tooltip::command("Next match", crate::prefix::Cmd::FindNext, cx)
                }),
                on_next: Box::new(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                close_id: "changes-find-close",
                on_close: Box::new(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            })
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                // A line's number is gone to already.
                let line = (this.find.as_ref()).is_some_and(|f| Bar::asks_line(&f.query).is_some());
                match line {
                    true => this.close_find(window, cx),
                    false => this.step_find(true, cx),
                }
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.step_find(false, cx)))
            .absolute()
            .top(style::space::S8)
            .right(style::r(18.))
        });
        let ticks = (self.find.as_ref())
            .filter(|find| !find.ticks.is_empty())
            .map(|find| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(style::r(6.))
                    .children(find.ticks.iter().map(|(at, current)| {
                        div()
                            .absolute()
                            .left(px(1.))
                            .right(px(1.))
                            .top(relative(*at))
                            .h(px(if *current { 3. } else { 2. }))
                            .bg(match current {
                                true => style::wait(),
                                false => style::alpha(style::wait(), 0.55),
                            })
                    }))
            });
        div()
            .relative()
            .flex_1()
            // The list under it never takes the file's header.
            .min_h(style::height::H30)
            .flex()
            .flex_col()
            .child(body)
            .children(ticks)
            .children(bar.map(crate::icons::covers_ink))
            .into_any_element()
    }
}
