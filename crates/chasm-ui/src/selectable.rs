//! Text selection across the paragraphs of rendered markup, the way a browser
//! selects text on a page.
//!
//! A [`TextSelection`] belongs to one surface, such as the preview or the
//! chat. Its paragraphs are [`InlineText`](crate::inline_text::InlineText)s
//! marked selectable with a [`Select`]; each registers its text and a hit test
//! while it prepaints. [`area`] wraps the surface: a press starts a selection
//! at the nearest text, dragging extends it across
//! paragraphs, a double click selects a word and a triple click a paragraph.
//! Dragging past the top or bottom of the surface scrolls it, faster the
//! farther the pointer is. ⌘C copies the selected text and ⌘A selects
//! everything. Pressing outside the
//! surface clears the selection.
//!
//! A surface can draw its paragraphs in two columns side by side
//! ([`TextSelection::set_columns`]). A selection then stays in the column its
//! press was in, wherever the pointer goes; only selecting all takes both.
//!
//! Text of other kinds among a surface's own, such as comments between lines
//! of code, has a selection apart from it: a [`layer`] inside the surface's
//! [`area`], in which each [`part`] starts selections that stay in it.
//!
//! Besides the selection, a surface can tint what a search found
//! ([`TextSelection::set_found`]) and report where the match the search is
//! at was placed, to scroll to it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Hsla, KeyBinding,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollHandle, SharedString, Window, actions, canvas, div, point, prelude::*, px,
};

actions!(selectable, [CopySelection, SelectAllText]);

pub const KEY_CONTEXT: &str = "SelectableText";
/// How often a drag past the edge scrolls.
const AUTOSCROLL_TICK: Duration = Duration::from_millis(16);
/// How far the pointer moves with the button down before a press is a drag.
const DRAG_SLOP: Pixels = px(3.);
/// The most a drag past the edge scrolls in one tick.
const AUTOSCROLL_MAX_STEP: Pixels = px(40.);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(editor::secondary!("c"), CopySelection, Some(KEY_CONTEXT)),
        KeyBinding::new(editor::secondary!("a"), SelectAllText, Some(KEY_CONTEXT)),
    ]);
}

/// A paragraph's place on its surface: the body it belongs to, such as a chat
/// message, then its order in the body. Keys order paragraphs as they read.
pub type Key = (usize, usize);

/// One of two columns side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Left,
    Right,
}

/// The line a paragraph of a surface with columns is on, and the column it is
/// in, or none if it spans both. A line's paragraphs follow each other in key
/// order, and one in both columns has the same text in each.
pub type ColumnOf = fn(Key) -> (usize, Option<Column>);

/// Paragraph text collected while constructing a virtualized body, including
/// paragraphs whose elements will not be laid out or painted.
pub type TextRegistry = Rc<RefCell<BTreeMap<Key, SharedString>>>;

/// A byte offset in a paragraph's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub key: Key,
    pub offset: usize,
}

impl Pos {
    /// Before every paragraph of `body`.
    fn start_of(body: usize) -> Self {
        Pos {
            key: (body, 0),
            offset: 0,
        }
    }

    /// Past every paragraph of `body`.
    fn end_of(body: usize) -> Self {
        Pos {
            key: (body, usize::MAX),
            offset: 0,
        }
    }
}

/// What marks an [`InlineText`](crate::inline_text::InlineText) selectable:
/// the surface's selection, the paragraph's key and the highlight colour.
#[derive(Clone)]
pub struct Select {
    pub state: Entity<TextSelection>,
    pub key: Key,
    pub color: Hsla,
    pub registry: Option<TextRegistry>,
}

impl Select {
    /// Overlay for an image that occupies a range in a selectable paragraph.
    /// Its two halves hit the byte boundaries on either side of the alt text.
    pub fn replacement(self, range: Range<usize>) -> impl IntoElement {
        let key = self.key;
        let Range { start, end } = range;
        let state = self.state.clone();
        canvas(
            move |bounds, window, cx| {
                let shown = bounds.intersect(&window.content_mask().bounds);
                state.update(cx, |state, _| {
                    state.painted.push(Painted {
                        key,
                        bounds,
                        shown,
                        hit: Rc::new(move |p| if p.x < bounds.center().x { start } else { end }),
                    });
                    if state
                        .current_found_in(key)
                        .is_some_and(|at| range.contains(&at))
                    {
                        state.placed_found(bounds);
                    }
                })
            },
            move |bounds, (), window, cx| {
                let color = self.state.update(cx, |state, _| {
                    if state.range_in(key, end).is_some_and(|r| r.end > start) {
                        state.painted_selection(key, bounds);
                        return Some(self.color);
                    }
                    state
                        .found_in(key, end)
                        .into_iter()
                        .filter(|(r, _)| r.end > start)
                        .max_by_key(|(r, _)| Some(r.start) == state.current_found_in(key))
                        .map(|(_, color)| color)
                });
                if let Some(color) = color {
                    window.paint_quad(gpui::fill(bounds, color));
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

/// What scrolls the surface, so a drag past its edge can.
#[derive(Clone)]
pub enum Scroller {
    Handle(ScrollHandle),
    List(ListState),
}

impl Scroller {
    fn viewport(&self) -> Bounds<Pixels> {
        match self {
            Scroller::Handle(handle) => handle.bounds(),
            Scroller::List(list) => list.viewport_bounds(),
        }
    }

    /// Moves the view `distance` toward the top, or toward the bottom when
    /// negative.
    fn scroll_by(&self, distance: Pixels) {
        match self {
            // The offset is zero at the top and negative below it.
            Scroller::Handle(handle) => {
                let offset = handle.offset();
                let y = (offset.y + distance).clamp(-handle.max_offset().y, px(0.));
                handle.set_offset(point(offset.x, y));
            }
            // The list scrolls down by a positive distance.
            Scroller::List(list) => list.scroll_by(-distance),
        }
    }
}

/// The selection changed; the range is in each end's paragraph.
pub struct SelectionChanged;

/// The button was released on a selection made with a press of `clicks`
/// clicks: 2 for a word, 3 for a paragraph.
pub struct SelectionFinished {
    pub clicks: usize,
}

/// A press started a new selection.
pub struct SelectionStarted;

pub struct TextSelection {
    focus: FocusHandle,
    /// The text of every paragraph registered since the content was last
    /// reset, including ones scrolled out of a list since.
    texts: BTreeMap<Key, SharedString>,
    /// The text bodies were typed as, by body, which a selection of a whole
    /// body copies in place of its paragraphs, drawn or not.
    sources: BTreeMap<usize, SharedString>,
    /// Paragraphs painted in the current frame, in paint order.
    painted: Vec<Painted>,
    /// Where the current frame painted the selection, one rectangle per
    /// line fragment, with its paragraph.
    rects: Vec<(Key, Bounds<Pixels>)>,
    anchor: Option<Pos>,
    head: Option<Pos>,
    /// Tells the columns apart, on a surface that has them.
    columns: Option<ColumnOf>,
    /// The column the selection is in; none if it takes every paragraph
    /// between its ends.
    column: Option<Column>,
    /// The bodies of the [`part`] the last press was in, which a selection
    /// stays in.
    part: Option<Range<usize>>,
    found: Found,
    /// While the button is down: what the drag extends by and the unit it
    /// started on, which stays selected whichever way it goes.
    dragging: Option<(Unit, Pos, Pos)>,
    scroller: Option<Scroller>,
    /// Where the pointer last was during a drag.
    pointer: Point<Pixels>,
    /// Whether a drag past the edge is scrolling.
    autoscrolling: bool,
    /// The clicks of the press that started the selection being made.
    clicks: usize,
    /// Where the last press landed, and whether the pointer has since moved
    /// far enough from it, with the button down, to be a drag.
    press: Point<Pixels>,
    moved: bool,
}

/// A paragraph's nonempty, ordered, non-overlapping byte ranges.
pub type FoundRanges = Rc<[Range<usize>]>;
/// One entry per matching paragraph in strictly increasing key order.
pub type FoundParagraphs = Rc<[(Key, FoundRanges)]>;

/// What a search found in the surface's text.
#[derive(Default)]
struct Found {
    /// In reading order, without overlaps.
    ranges: FoundParagraphs,
    /// Start of the match the search is at.
    current: Option<Pos>,
    /// The tint of `ranges`, and of the current one.
    colors: (Hsla, Hsla),
    /// How many times the current range was asked to be scrolled to.
    reveal: u64,
    /// Where the current frame placed the start of the current range.
    rect: Option<Bounds<Pixels>>,
}

struct Painted {
    key: Key,
    bounds: Bounds<Pixels>,
    /// The part of `bounds` not clipped, such as by a box scrolled inside
    /// the surface.
    shown: Bounds<Pixels>,
    hit: Rc<dyn Fn(Point<Pixels>) -> usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Char,
    Word,
    Paragraph,
}

impl EventEmitter<SelectionChanged> for TextSelection {}
impl EventEmitter<SelectionStarted> for TextSelection {}
impl EventEmitter<SelectionFinished> for TextSelection {}

impl gpui::Focusable for TextSelection {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextSelection {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            texts: BTreeMap::new(),
            sources: BTreeMap::new(),
            painted: Vec::new(),
            rects: Vec::new(),
            anchor: None,
            head: None,
            columns: None,
            column: None,
            part: None,
            found: Found::default(),
            dragging: None,
            scroller: None,
            pointer: Point::default(),
            autoscrolling: false,
            clicks: 0,
            press: Point::default(),
            moved: false,
        }
    }

    /// Lets a drag past the surface's edge scroll it with `scroller`.
    pub fn set_scroller(&mut self, scroller: Option<Scroller>) {
        self.scroller = scroller;
    }

    /// Has `columns` tell the surface's columns apart, or draws it as one,
    /// forgetting the paragraphs and the selection of the other layout. A
    /// surface with columns needs a scroller, whose middle divides them.
    pub fn set_columns(&mut self, columns: Option<ColumnOf>, cx: &mut Context<Self>) {
        self.columns = columns;
        self.texts.clear();
        self.clear(cx);
    }

    /// The column `point` is in, on a surface with columns.
    fn column_at(&self, point: Point<Pixels>) -> Option<Column> {
        self.columns?;
        let middle = self.scroller.as_ref()?.viewport().center().x;
        Some(match point.x < middle {
            true => Column::Left,
            false => Column::Right,
        })
    }

    /// Paragraph `key` is in `column`, or anywhere with none, and in the part
    /// selected in.
    fn is_in(&self, key: Key, column: Option<Column>) -> bool {
        if (self.part.as_ref()).is_some_and(|part| !part.contains(&key.0)) {
            return false;
        }
        match (self.columns, column) {
            (Some(of), Some(_)) => of(key).1 == column,
            _ => true,
        }
    }

    /// Forgets the paragraphs and the selection, for new content whose
    /// paragraphs reuse the old keys.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.texts.clear();
        self.sources.clear();
        self.found.ranges = FoundParagraphs::default();
        self.found.current = None;
        self.clear(cx);
    }

    /// Tints `ranges`, grouped by paragraph in reading order, as
    /// what a search found, and the one at `current` as the match the
    /// search is at; `reveal` asks the surface to scroll to that one.
    pub fn set_found(
        &mut self,
        ranges: FoundParagraphs,
        current: Option<Pos>,
        reveal: bool,
        cx: &mut Context<Self>,
    ) {
        let reveal = reveal && current.is_some();
        if !reveal && self.found.ranges == ranges && self.found.current == current {
            return;
        }
        self.found.ranges = ranges;
        self.found.current = current;
        self.found.reveal += u64::from(reveal);
        cx.notify();
    }

    /// The tint of what a search found, and of the match it is at.
    pub fn set_found_colors(&mut self, found: Hsla, current: Hsla) {
        self.found.colors = (found, current);
    }

    /// The found parts of paragraph `key`, whose text is `len` bytes long,
    /// each with its tint.
    pub fn found_in(&self, key: Key, len: usize) -> Vec<(Range<usize>, Hsla)> {
        let ranges = &self.found.ranges;
        let Ok(at) = ranges.binary_search_by_key(&key, |(k, _)| *k) else {
            return Vec::new();
        };
        let current = self.current_found_in(key);
        ranges[at]
            .1
            .iter()
            .take_while(|r| r.start < len)
            .map(|r| {
                let color = if current == Some(r.start) {
                    self.found.colors.1
                } else {
                    self.found.colors.0
                };
                (r.start..r.end.min(len), color)
            })
            .collect()
    }

    /// Where the match the search is at starts, if in paragraph `key`.
    pub(crate) fn current_found_in(&self, key: Key) -> Option<usize> {
        let start = self.found.current?;
        (start.key == key).then_some(start.offset)
    }

    pub(crate) fn placed_found(&mut self, rect: Bounds<Pixels>) {
        self.found.rect = Some(rect);
    }

    /// The request to scroll to the match the search is at: a serial that
    /// differs for each request, where the match starts, and where this
    /// frame's prepaint placed that, if it laid it out.
    pub fn found_reveal(&self) -> Option<(u64, Pos, Option<Bounds<Pixels>>)> {
        let start = self.found.current?;
        (self.found.reveal > 0).then_some((self.found.reveal, start, self.found.rect))
    }

    /// Selects from `start` to `end`.
    pub fn select(&mut self, start: Pos, end: Pos, cx: &mut Context<Self>) {
        self.dragging = None;
        self.column = None;
        self.anchor = Some(start);
        self.head = Some(end);
        cx.emit(SelectionChanged);
        cx.notify();
    }

    /// Ends a drag.
    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        let made = self.dragging.take().is_some();
        if made && self.range().is_some() {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            editor::write_primary_text(cx, self.selected_text());
            cx.emit(SelectionFinished {
                clicks: self.clicks,
            });
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.dragging = None;
        if self.anchor.take().is_some() | self.head.take().is_some() {
            cx.emit(SelectionChanged);
            cx.notify();
        }
    }

    /// Has the paragraph at each key go to `to` of it, or be dropped with
    /// none, for content that moved to other keys in the same order. The
    /// selection goes with its ends, or is cleared if one is dropped.
    pub fn move_keys(&mut self, to: impl Fn(Key) -> Option<Key>, cx: &mut Context<Self>) {
        self.texts = (std::mem::take(&mut self.texts).into_iter())
            .filter_map(|(key, text)| Some((to(key)?, text)))
            .collect();
        let moved = |pos: Option<Pos>| {
            let pos = pos?;
            Some(Pos {
                key: to(pos.key)?,
                ..pos
            })
        };
        let (anchor, head) = (moved(self.anchor), moved(self.head));
        if anchor.is_some() && head.is_some() {
            (self.anchor, self.head) = (anchor, head);
        } else {
            self.clear(cx);
        }
    }

    /// Drops the paragraphs of `bodies`, for a body drawn again with fewer;
    /// those it draws register again as they prepaint.
    pub fn forget_body(&mut self, bodies: Range<usize>) {
        self.texts.retain(|key, _| !bodies.contains(&key.0));
        self.sources.retain(|body, _| !bodies.contains(body));
    }

    /// Sets the paragraphs of `body` to `texts`, in order from key 0, for a
    /// body drawn a few paragraphs at a time, as a list of lines: a
    /// selection across paragraphs never drawn copies them too.
    pub fn set_paragraphs(&mut self, body: usize, texts: impl IntoIterator<Item = SharedString>) {
        self.texts.retain(|key, _| key.0 != body);
        (self.texts).extend(texts.into_iter().enumerate().map(|(n, t)| ((body, n), t)));
    }

    /// The bodies of the [`part`] the selection is in.
    pub fn part(&self) -> Option<Range<usize>> {
        self.part.clone()
    }

    /// Sets the paragraphs of the part selected in to `texts`, all it has,
    /// drawn or not.
    pub fn know(&mut self, texts: BTreeMap<Key, SharedString>) {
        if let Some(part) = &self.part {
            self.texts.retain(|key, _| !part.contains(&key.0));
            self.texts.extend(texts);
        }
    }

    /// Clears the selection, if paragraphs of its part
    /// aren't those of `texts` any more, which are all of it.
    pub fn keep_part(&mut self, texts: &BTreeMap<Key, SharedString>, cx: &mut Context<Self>) {
        let Some(part) = &self.part else { return };
        let known = self.texts.range((part.start, 0)..(part.end, 0));
        if !known.eq(texts.iter()) {
            self.part = None;
            self.texts.clear();
            self.clear(cx);
        }
    }

    /// Sets the text body `body` was typed as, such as a prompt's markdown,
    /// which copying the whole body copies; `None` copies what it shows.
    /// A body with a source is selected and copied whole even where none
    /// of it was drawn, as in a list scrolled away from it.
    pub fn set_source(&mut self, body: usize, source: Option<SharedString>) {
        match source {
            Some(source) => self.sources.insert(body, source),
            None => self.sources.remove(&body),
        };
    }

    /// Called by a selectable paragraph as it prepaints.
    pub(crate) fn register(
        &mut self,
        key: Key,
        text: SharedString,
        bounds: Bounds<Pixels>,
        shown: Bounds<Pixels>,
        hit: Rc<dyn Fn(Point<Pixels>) -> usize>,
    ) {
        self.texts.insert(key, text);
        self.painted.push(Painted {
            key,
            bounds,
            shown,
            hit,
        });
    }

    pub(crate) fn painted_selection(&mut self, key: Key, rect: Bounds<Pixels>) {
        self.rects.push((key, rect));
    }

    /// Window-space rectangles of the selection as last painted, in
    /// reading order, each with its paragraph, for anchoring popovers.
    pub fn selection_rects(&self) -> &[(Key, Bounds<Pixels>)] {
        &self.rects
    }

    /// Whether a drag that started on this selection's text is under way.
    pub fn dragging(&self) -> bool {
        self.dragging.is_some()
    }

    /// Whether the last press dragged rather than clicked, until the next
    /// press; a control in the surface can ignore a click that ends one.
    pub fn moved(&self) -> bool {
        self.moved
    }

    /// The selected start and end, in reading order; `None` when nothing is
    /// selected.
    pub fn range(&self) -> Option<(Pos, Pos)> {
        let (anchor, head) = (self.anchor?, self.head?);
        (anchor != head).then(|| (anchor.min(head), anchor.max(head)))
    }

    /// The selected part of paragraph `key`, whose text is `len` bytes long.
    pub fn range_in(&self, key: Key, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.range()?;
        (self.is_in(key, self.column)).then(|| part_in(start, end, key, len))?
    }

    /// The text of every registered paragraph, in reading order.
    pub fn paragraphs(&self) -> impl Iterator<Item = (Key, &str)> {
        self.texts.iter().map(|(key, text)| (*key, text.as_ref()))
    }

    /// The selected text, with a line break between paragraphs.
    pub fn selected_text(&self) -> String {
        let Some((start, end)) = self.range() else {
            return String::new();
        };
        // Whether the selection takes all of `body`: its paragraphs, or a
        // body none of which was drawn.
        let whole = |body: usize| {
            let mut paragraphs = self.texts.range((body, 0)..=(body, usize::MAX));
            let first = paragraphs.next();
            let last = paragraphs.next_back().or(first);
            let (first, last) = match first.zip(last) {
                Some(((first, _), (last, text))) => (
                    Pos {
                        key: *first,
                        offset: 0,
                    },
                    Pos {
                        key: *last,
                        offset: text.len(),
                    },
                ),
                None => (Pos::start_of(body), Pos::end_of(body)),
            };
            start <= first && last <= end
        };
        let bodies: std::collections::BTreeSet<usize> = (self.texts.range(start.key..=end.key))
            .map(|(key, _)| key.0)
            .chain(self.sources.range(start.key.0..=end.key.0).map(|(b, _)| *b))
            .collect();
        let mut out = Vec::new();
        let mut last_line = None;
        for body in bodies {
            if let Some(source) = self.sources.get(&body).filter(|_| whole(body)) {
                out.push(source.as_ref());
                continue;
            }
            let paragraphs = self.texts.range((body, 0)..=(body, usize::MAX));
            for (key, text) in paragraphs.filter(|(key, _)| (start.key..=end.key).contains(key)) {
                if !self.is_in(*key, self.column) {
                    continue;
                }
                // A line in both columns is copied once.
                let line = self.columns.map(|of| of(*key).0);
                if line.is_some() && std::mem::replace(&mut last_line, line) == line {
                    continue;
                }
                if let Some(range) = self.range_in(*key, text.len()) {
                    let range = floor_boundary(text, range.start)..floor_boundary(text, range.end);
                    out.push(&text[range]);
                } else {
                    out.push("");
                }
            }
        }
        // A selection from a gap starts at the end of the paragraph above
        // and adds nothing from it.
        let first = out.iter().position(|text| !text.is_empty()).unwrap_or(0);
        let last = out
            .iter()
            .rposition(|text| !text.is_empty())
            .map_or(0, |ix| ix + 1);
        out[first..last.max(first)].join("\n")
    }

    /// Where `point` falls in the painted paragraphs of `column`, or in all
    /// with none, and whether it is level with one: in the one whose
    /// lines it is level with, else at the end of the nearest one above it,
    /// else at the start of the first. Only lines that show count, so text
    /// scrolled out of a box inside the surface doesn't take the point from
    /// what shows there; lines past the surface's viewport do, so a drag
    /// past its edge reaches them as it scrolls. In a column with nothing
    /// painted, it falls between the paragraphs known above and below.
    fn pos_at(&self, point: Point<Pixels>, column: Option<Column>) -> Option<(Pos, bool)> {
        let viewport = self.scroller.as_ref().map(Scroller::viewport);
        let mut painted: Vec<(&Painted, Pixels, Pixels)> = (self.painted.iter())
            .filter(|p| self.is_in(p.key, column))
            .map(|p| {
                let (mut top, mut bottom) = (p.shown.top(), p.shown.bottom());
                if let Some(viewport) = viewport {
                    if top <= viewport.top() {
                        top = p.bounds.top();
                    }
                    if bottom >= viewport.bottom() {
                        bottom = p.bounds.bottom();
                    }
                }
                (p, top, bottom.min(p.bounds.bottom()))
            })
            .filter(|(_, top, bottom)| top < bottom)
            .collect();
        painted.sort_by_key(|(p, ..)| p.key);
        let level = painted
            .iter()
            .filter(|(_, top, bottom)| *top <= point.y && point.y < *bottom)
            .min_by(|(a, ..), (b, ..)| {
                distance_x(a.bounds, point.x)
                    .partial_cmp(&distance_x(b.bounds, point.x))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        if let Some((p, ..)) = level {
            let pos = Pos {
                key: p.key,
                offset: (p.hit)(point),
            };
            return Some((pos, true));
        }
        let start_of = |key: Key| Pos { key, offset: 0 };
        let end_of = |key: Key| Pos {
            key,
            offset: self.texts.get(&key).map_or(0, |text| text.len()),
        };
        let above = painted.iter().rev().find(|(_, top, _)| *top <= point.y);
        let pos = match (above, painted.first()) {
            (Some((p, ..)), _) => end_of(p.key),
            (None, Some((p, ..))) => start_of(p.key),
            (None, None) => {
                column?;
                let shown = self.painted.iter().map(|p| p.key).min()?;
                let known = |key: &&Key| self.is_in(**key, column);
                let mut before = self.texts.range(..shown).map(|(key, _)| key).rev();
                let mut after = self.texts.range(shown..).map(|(key, _)| key);
                (before.find(known).map(|key| end_of(*key)))
                    .or_else(|| after.find(known).map(|key| start_of(*key)))?
            }
        };
        Some((pos, false))
    }

    /// What a press or drag of `unit` takes at a position that is `level`
    /// with text or not: beside a column's blanks, no word or paragraph.
    fn unit_at(&self, unit: Unit, level: bool) -> Unit {
        match level || self.column.is_none() {
            true => unit,
            false => Unit::Char,
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.press = event.position;
        self.pointer = event.position;
        self.moved = false;
        // Shift-click extends the selection from its anchor, in its column.
        let extends = (self.anchor).filter(|_| event.click_count == 1 && event.modifiers.shift);
        let column = (extends.and(self.column)).or_else(|| self.column_at(event.position));
        let Some((pos, level)) = self.pos_at(event.position, column) else {
            // A column can be empty beside one with text.
            if !self.painted.is_empty() {
                window.focus(&self.focus, cx);
            }
            self.clear(cx);
            return;
        };
        window.focus(&self.focus, cx);
        cx.emit(SelectionStarted);
        self.clicks = event.click_count;
        self.column = column;
        let unit = match event.click_count {
            1 => Unit::Char,
            2 => Unit::Word,
            _ => Unit::Paragraph,
        };
        let unit = self.unit_at(unit, level);
        let (start, end, head) = match extends {
            Some(anchor) => (anchor, anchor, pos),
            _ => {
                let (start, end) = self.expand(pos, unit);
                (start, end, end)
            }
        };
        self.dragging = Some((unit, start, end));
        self.anchor = Some(start);
        self.head = Some(head);
        cx.emit(SelectionChanged);
        cx.notify();
    }

    fn mouse_drag(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((unit, start, end)) = self.dragging else {
            return;
        };
        self.pointer = point;
        let (dx, dy) = (point.x - self.press.x, point.y - self.press.y);
        if dx.abs() > DRAG_SLOP || dy.abs() > DRAG_SLOP {
            self.moved = true;
        }
        if !self.autoscrolling && self.autoscroll_step() != px(0.) {
            self.autoscrolling = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTOSCROLL_TICK).await;
                    let more = this.update(cx, |this, cx| this.autoscroll(cx));
                    if !matches!(more, Ok(true)) {
                        break;
                    }
                }
            })
            .detach();
        }
        let Some((pos, level)) = self.pos_at(point, self.column) else {
            return;
        };
        let reached = self.unit_at(unit, level);
        let (anchor, head) = if pos < start {
            (end, self.expand(pos, reached).0)
        } else {
            (start, self.expand(pos, reached).1)
        };
        if (self.anchor, self.head) != (Some(anchor), Some(head)) {
            self.anchor = Some(anchor);
            self.head = Some(head);
            cx.emit(SelectionChanged);
            cx.notify();
        }
    }

    /// How far to scroll this tick: up (positive) with the pointer above the
    /// viewport, down below it, nothing inside it.
    fn autoscroll_step(&self) -> Pixels {
        let Some(viewport) = self.scroller.as_ref().map(Scroller::viewport) else {
            return px(0.);
        };
        let y = self.pointer.y;
        let past = if y < viewport.top() {
            viewport.top() - y
        } else if y > viewport.bottom() {
            viewport.bottom() - y
        } else {
            return px(0.);
        };
        // A quarter of the distance past the edge, so the speed follows the
        // pointer.
        (past / 4.).clamp(-AUTOSCROLL_MAX_STEP, AUTOSCROLL_MAX_STEP)
    }

    /// Scrolls one tick and extends the selection to the text now under the
    /// pointer. Returns whether to keep going.
    fn autoscroll(&mut self, cx: &mut Context<Self>) -> bool {
        let step = self.autoscroll_step();
        let scroller = match (&self.scroller, self.dragging) {
            (Some(scroller), Some(_)) if step != px(0.) => scroller.clone(),
            _ => {
                self.autoscrolling = false;
                return false;
            }
        };
        scroller.scroll_by(step);
        // The paragraphs are where the last frame painted them; the next
        // tick sees them moved.
        self.mouse_drag(self.pointer, cx);
        cx.notify();
        true
    }

    /// The word or paragraph around `pos`, or `pos` itself.
    fn expand(&self, pos: Pos, unit: Unit) -> (Pos, Pos) {
        let text = self.texts.get(&pos.key).map_or("", |text| text.as_ref());
        let range = match unit {
            Unit::Char => pos.offset..pos.offset,
            Unit::Word => word_at(text, pos.offset),
            Unit::Paragraph => 0..text.len(),
        };
        (
            Pos {
                offset: range.start,
                ..pos
            },
            Pos {
                offset: range.end,
                ..pos
            },
        )
    }

    /// Selects every paragraph drawn so far and every body with a source, of
    /// the part selected in.
    fn select_all(&mut self, cx: &mut Context<Self>) {
        let all = || self.texts.iter().filter(|(key, _)| self.is_in(**key, None));
        let first = (all().next())
            .map(|(key, _)| Pos {
                key: *key,
                offset: 0,
            })
            .into_iter()
            .chain(self.sources.keys().next().map(|b| Pos::start_of(*b)))
            .min();
        let last = (all().next_back())
            .map(|(key, text)| Pos {
                key: *key,
                offset: text.len(),
            })
            .into_iter()
            .chain(self.sources.keys().next_back().map(|b| Pos::end_of(*b)))
            .max();
        let (Some(first), Some(last)) = (first, last) else {
            return;
        };
        self.select(first, last, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

/// Wraps `content`, whose paragraphs are selectable with `state`, in what
/// drives the selection: presses, drags, copying and selecting all. Controls
/// in `content` that stop their mouse-down's propagation don't start a
/// selection.
pub fn area(state: &Entity<TextSelection>, cx: &App) -> Div {
    let state = state.clone();
    surface(&state, |_| true, cx).on_mouse_down(MouseButton::Left, move |event, window, cx| {
        state.update(cx, |this, cx| {
            this.part = None;
            this.mouse_down(event, window, cx)
        })
    })
}

/// Wraps text selectable with `state` as the bodies `bodies` of a [`layer`],
/// one part of what the layer has. A press in it selects nothing of what is
/// around it.
pub fn part(state: &Entity<TextSelection>, bodies: Range<usize>) -> Div {
    let state = state.clone();
    div().on_mouse_down(MouseButton::Left, move |event, window, cx| {
        cx.stop_propagation();
        state.update(cx, |this, cx| {
            // One in another part is no start to extend from.
            if this.part.as_ref() != Some(&bodies) {
                this.clear(cx);
                this.part = Some(bodies.clone());
            }
            this.mouse_down(event, window, cx)
        })
    })
}

/// [`area`] for `content` in which only its [`part`]s start a selection. While
/// another thing in it has the keys, copying and selecting all are of what is
/// around it.
pub fn layer(state: &Entity<TextSelection>, cx: &App) -> Div {
    let focus = state.read(cx).focus.clone();
    surface(state, move |window| focus.is_focused(window), cx)
}

/// What drives the selection of `state` but for presses. It copies and
/// selects all while `own` says that is asked of it.
fn surface(
    state: &Entity<TextSelection>,
    own: impl Fn(&Window) -> bool + Clone + 'static,
    cx: &App,
) -> Div {
    let focus = state.read(cx).focus.clone();
    let frame = state.clone();
    div()
        .track_focus(&focus)
        .key_context(KEY_CONTEXT)
        .on_action({
            let (state, own) = (state.clone(), own.clone());
            move |_: &CopySelection, window, cx| match own(window) {
                true => state.update(cx, |this, cx| this.copy(cx)),
                false => cx.propagate(),
            }
        })
        .on_action({
            let state = state.clone();
            move |_: &SelectAllText, window, cx| match own(window) {
                true => state.update(cx, |this, cx| this.select_all(cx)),
                false => cx.propagate(),
            }
        })
        .on_mouse_down_out({
            let state = state.clone();
            move |_, _, cx| state.update(cx, |this, cx| this.clear(cx))
        })
        // Laid out first, so it forgets the last frame's paragraphs before
        // this frame's register; while dragging it follows the pointer
        // anywhere in the window.
        .child(
            canvas(
                {
                    let state = frame.clone();
                    move |_, _, cx| {
                        state.update(cx, |this, _| {
                            this.painted.clear();
                            this.rects.clear();
                            this.found.rect = None;
                        })
                    }
                },
                move |_, _, window, _| {
                    // A drag can start and finish between frames. Check for
                    // the press at dispatch so a click handler sees the drag.
                    let state = frame.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase.capture()
                            && event.pressed_button == Some(MouseButton::Left)
                            && state.read(cx).dragging.is_some()
                        {
                            state.update(cx, |this, cx| this.mouse_drag(event.position, cx));
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase.capture()
                            && event.button == MouseButton::Left
                            && frame.read(cx).dragging.is_some()
                        {
                            frame.update(cx, |this, cx| this.mouse_up(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
}

/// Text selectable on its own, as a paragraph of a selection it keeps
/// while it is drawn: for text outside any larger selectable surface, such
/// as a log or a command in a panel. Its `id` must be unique among what is
/// drawn with it.
#[derive(IntoElement)]
pub struct SelectableText {
    id: gpui::ElementId,
    text: SharedString,
}

impl SelectableText {
    pub fn new(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

impl RenderOnce for SelectableText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, cx| TextSelection::new(cx));
        let text = crate::inline_text::InlineText::new(vec![crate::inline_text::Segment {
            text: self.text,
            ..Default::default()
        }])
        .selectable(Some(Select {
            state: state.clone(),
            key: (0, 0),
            color: crate::theme::Palette::current().selection,
            registry: None,
        }));
        area(&state, cx).min_w_0().child(text)
    }
}

/// The part of paragraph `key`, `len` bytes long, from `start` to `end`.
fn part_in(start: Pos, end: Pos, key: Key, len: usize) -> Option<Range<usize>> {
    if key < start.key || key > end.key {
        return None;
    }
    let from = if key == start.key { start.offset } else { 0 };
    let to = if key == end.key { end.offset } else { len };
    let range = from.min(len)..to.min(len);
    (!range.is_empty()).then_some(range)
}

fn distance_x(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
    if x < bounds.left() {
        f32::from(bounds.left() - x)
    } else if x > bounds.right() {
        f32::from(x - bounds.right())
    } else {
        0.
    }
}

/// The run of word characters, or of other non-space characters, around
/// `offset`; an empty range between spaces.
fn word_at(text: &str, offset: usize) -> Range<usize> {
    let offset = floor_boundary(text, offset.min(text.len()));
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' || c == '\'' || c == '’' {
            1
        } else if c.is_whitespace() {
            0
        } else {
            2
        }
    };
    // The character after the offset, or before it at the end.
    let Some(here) = text[offset..]
        .chars()
        .next()
        .or_else(|| text[..offset].chars().next_back())
    else {
        return offset..offset;
    };
    let kind = class(here);
    if kind == 0 {
        return offset..offset;
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| class(c) == kind)
        .last()
        .map_or(offset, |(ix, _)| ix);
    let end = text[offset..]
        .char_indices()
        .find(|&(_, c)| class(c) != kind)
        .map_or(text.len(), |(ix, _)| offset + ix);
    start..end
}

fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Content put between the selected paragraphs leaves the selection on
    /// the same text; a selected paragraph that goes takes it along.
    #[gpui::test]
    fn a_selection_goes_with_paragraphs_that_move(cx: &mut gpui::TestAppContext) {
        let state = cx.new(TextSelection::new);
        let at = |y: f32| Bounds::new(point(px(0.), px(y)), gpui::size(px(100.), px(10.)));
        state.update(cx, |s, cx| {
            for (body, text) in ["one", "two", "three"].into_iter().enumerate() {
                let at = at(body as f32 * 10.);
                s.register((body, 0), text.into(), at, at, Rc::new(|_| 0));
            }
            let pos = |body, offset| {
                Some(Pos {
                    key: (body, 0),
                    offset,
                })
            };
            (s.anchor, s.head) = (pos(1, 1), pos(2, 3));
            let before = s.selected_text();
            assert!(before.starts_with("wo"), "{before}");
            s.move_keys(|key| Some((key.0 + 5, key.1)), cx);
            assert_eq!(s.anchor, pos(6, 1));
            assert_eq!(s.head, pos(7, 3));
            assert_eq!(s.selected_text(), before);
            s.move_keys(|key| (key.0 != 7).then_some(key), cx);
            assert_eq!(s.selected_text(), "");
        });
    }

    /// A box scrolled inside the surface paints its text past its clip; a
    /// point beside what shows lands in what shows, not in the hidden text.
    #[gpui::test]
    fn text_scrolled_out_of_a_box_takes_no_point(cx: &mut gpui::TestAppContext) {
        let state = cx.new(TextSelection::new);
        let at = |y: f32, h: f32| Bounds::new(point(px(0.), px(y)), gpui::size(px(100.), px(h)));
        state.update(cx, |s, _| {
            // A well 100 tall showing 20..40 of output that runs 0..200.
            s.register(
                (0, 0),
                "output".into(),
                at(0., 200.),
                at(20., 20.),
                Rc::new(|_| 1),
            );
            // A reply below the well.
            s.register(
                (2, 0),
                "reply".into(),
                at(60., 20.),
                at(60., 20.),
                Rc::new(|_| 2),
            );
        });
        state.read_with(cx, |s, _| {
            let pos = |y: f32| s.pos_at(point(px(10.), px(y)), None).map(|(pos, _)| pos);
            assert_eq!(
                pos(30.),
                Some(Pos {
                    key: (0, 0),
                    offset: 1
                })
            );
            assert_eq!(
                pos(70.),
                Some(Pos {
                    key: (2, 0),
                    offset: 2
                })
            );
            // Between them, the end of the output above.
            assert_eq!(
                pos(50.),
                Some(Pos {
                    key: (0, 0),
                    offset: 6
                })
            );
            // Above both, the start of the first.
            assert_eq!(
                pos(10.),
                Some(Pos {
                    key: (0, 0),
                    offset: 0
                })
            );
        });
    }

    #[gpui::test]
    fn a_whole_body_copies_its_source(cx: &mut gpui::TestAppContext) {
        let selection = cx.new(TextSelection::new);
        let pos = |key, offset| Pos { key, offset };
        let copied = |start, end, cx: &mut gpui::TestAppContext| {
            selection.update(cx, |s, cx| {
                s.select(start, end, cx);
                s.selected_text()
            })
        };
        selection.update(cx, |s, _| {
            let texts = [((0, 1), "ls"), ((2, 1), "run"), ((2, 2), "ls *.rs")];
            let texts = texts.into_iter().map(|(k, t)| (k, SharedString::from(t)));
            s.texts = texts.collect();
            s.set_source(2, Some("run\n```\nls *.rs\n```".into()));
        });
        assert_eq!(
            copied(pos((0, 1), 0), pos((2, 2), 7), cx),
            "ls\nrun\n```\nls *.rs\n```"
        );
        // Part of it copies what shows.
        assert_eq!(copied(pos((2, 1), 0), pos((2, 2), 2), cx), "run\nls");
    }

    #[gpui::test]
    fn select_all_takes_bodies_never_drawn(cx: &mut gpui::TestAppContext) {
        let selection = cx.new(TextSelection::new);
        let all = |cx: &mut gpui::TestAppContext| {
            selection.update(cx, |s, cx| {
                s.select_all(cx);
                s.selected_text()
            })
        };
        // Bodies 1 to 4 have sources; only 3 was drawn, and 5, which has
        // none.
        selection.update(cx, |s, _| {
            for body in 1..=4 {
                s.set_source(body, Some(format!("body {body}").into()));
            }
            let texts = [((3, 0), "body"), ((3, 1), "3"), ((5, 0), "drawn")];
            let texts = texts.into_iter().map(|(k, t)| (k, SharedString::from(t)));
            s.texts = texts.collect();
        });
        assert_eq!(all(cx), "body 1\nbody 2\nbody 3\nbody 4\ndrawn");
        // Whatever was drawn since.
        selection.update(cx, |s, _| {
            s.texts = [((3, 0), SharedString::from("body"))].into();
        });
        assert_eq!(all(cx), "body 1\nbody 2\nbody 3\nbody 4");
        // A selection from inside one body to inside another takes the
        // bodies between whole.
        let text = selection.update(cx, |s, cx| {
            s.texts = [((1, 0), "one".into()), ((4, 0), "four".into())].into();
            let pos = |key, offset| Pos { key, offset };
            s.select(pos((1, 0), 1), pos((4, 0), 2), cx);
            s.selected_text()
        });
        assert_eq!(text, "ne\nbody 2\nbody 3\nfo");
    }

    /// A body given its lines copies all of them, though a list drew only
    /// some, and loses the ones it had once given others.
    #[gpui::test]
    fn a_body_s_paragraphs_set_at_once_copy_undrawn(cx: &mut gpui::TestAppContext) {
        let selection = cx.new(TextSelection::new);
        let lines = |n: usize| (1..=n).map(|n| SharedString::from(format!("line {n}")));
        let text = selection.update(cx, |s, cx| {
            s.texts = [((1, 0), "other".into())].into();
            s.set_paragraphs(0, lines(5));
            s.select_all(cx);
            s.selected_text()
        });
        assert_eq!(text, "line 1\nline 2\nline 3\nline 4\nline 5\nother");
        let text = selection.update(cx, |s, cx| {
            s.set_paragraphs(0, lines(2));
            let pos = |key, offset| Pos { key, offset };
            s.select(pos((0, 0), 5), pos((0, 1), 4), cx);
            assert_eq!(s.paragraphs().count(), 3);
            s.selected_text()
        });
        assert_eq!(text, "1\nline");
    }

    #[test]
    fn word_at_finds_words_and_punctuation_runs() {
        let text = "it’s a well-known fact";
        assert_eq!(&text[word_at(text, 1)], "it’s");
        assert_eq!(&text[word_at(text, 9)], "well");
        assert_eq!(&text[word_at(text, 13)], "-");
        assert_eq!(&text[word_at(text, 7)], "a");
        assert_eq!(word_at(text, 6), 6..6);
        assert_eq!(&text[word_at(text, text.len())], "fact");
        assert_eq!(word_at("", 0), 0..0);
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[gpui::test]
    fn mouse_selection_writes_primary_and_select_all_does_not(cx: &mut gpui::TestAppContext) {
        let state = cx.new(TextSelection::new);
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(120.), px(20.)));
        let register = |cx: &mut gpui::VisualTestContext| {
            state.update(cx, |s, _| {
                s.register(
                    (0, 0),
                    "hello world".into(),
                    bounds,
                    bounds,
                    Rc::new(|p| ((f32::from(p.x) / 10.).round() as usize).min(11)),
                );
            });
        };
        let primary = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| cx.read_from_primary().and_then(|item| item.text()))
        };
        let clipboard = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };

        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("clipboard-kept".into()));
        });
        register(cx);

        // Mouse drag writes PRIMARY without touching CLIPBOARD.
        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(0.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_drag(point(px(50.), px(10.)), cx);
                s.mouse_up(cx);
            });
        });
        assert_eq!(primary(cx).as_deref(), Some("hello"));
        assert_eq!(clipboard(cx).as_deref(), Some("clipboard-kept"));

        // Double-click word writes PRIMARY.
        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(70.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 2,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_up(cx);
            });
        });
        assert_eq!(primary(cx).as_deref(), Some("world"));

        // Triple-click paragraph writes PRIMARY.
        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(20.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 3,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_up(cx);
            });
        });
        assert_eq!(primary(cx).as_deref(), Some("hello world"));

        // Plain click (empty selection) leaves PRIMARY intact.
        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(20.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_up(cx);
            });
        });
        assert_eq!(primary(cx).as_deref(), Some("hello world"));

        // Shift-click extends selection and updates PRIMARY.
        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(0.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_up(cx);
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(80.), px(10.)),
                        modifiers: gpui::Modifiers::shift(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.mouse_up(cx);
            });
        });
        assert_eq!(primary(cx).as_deref(), Some("hello wo"));

        // SelectAllText must NOT clobber PRIMARY, even mid-drag.
        cx.update(|_, cx| {
            editor::write_primary_text(cx, "user-primary");
        });
        state.update(cx, |s, cx| s.select_all(cx));
        assert_eq!(state.read_with(cx, |s, _| s.selected_text()), "hello world");
        assert_eq!(primary(cx).as_deref(), Some("user-primary"));

        cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(0.), px(10.)),
                        modifiers: gpui::Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                s.select_all(cx);
                s.mouse_up(cx);
            });
        });
        assert_eq!(state.read_with(cx, |s, _| s.selected_text()), "hello world");
        assert_eq!(primary(cx).as_deref(), Some("user-primary"));
    }
}
