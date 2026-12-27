//! Which rows a terminal view shows: the live screen, or a place in the
//! primary screen's scrollback, fetched from the shim in pages.
//!
//! Rows are named by [`LineId`]: primary rows by absolute line number,
//! which stays the row's name while output scrolls it into history, and
//! alternate-screen rows by viewport row. Painting, hit testing, selection
//! and links all resolve a displayed row through [`Scrollback::line`] and
//! [`Scrollback::row`], so they agree on what is under the pointer.
//!
//! Scrolled back, the view holds its top line while output arrives. On the
//! alternate screen, scrolling back shows primary history alone: the
//! hidden primary viewport isn't served, and history never continues into
//! the alternate screen's rows.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use chasm_client::terminal::{HistoryPage, SendError};
use chasm_shim_protocol::{MAX_CELLS, MAX_COLS, Row, Screen, packed};

/// A hyperlink table: URIs by the IDs cells carry.
pub type Links = BTreeMap<u32, String>;

/// A row the view can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LineId {
    /// A primary-screen line by absolute number: scrollback, then the
    /// viewport.
    Primary(u64),
    /// An alternate-screen viewport row.
    Alt(u16),
}

impl LineId {
    pub fn next(self) -> Option<Self> {
        match self {
            LineId::Primary(n) => n.checked_add(1).map(LineId::Primary),
            LineId::Alt(r) => r.checked_add(1).map(LineId::Alt),
        }
    }

    pub fn prev(self) -> Option<Self> {
        match self {
            LineId::Primary(n) => n.checked_sub(1).map(LineId::Primary),
            LineId::Alt(r) => r.checked_sub(1).map(LineId::Alt),
        }
    }

    /// Whether both name rows of the same screen.
    pub fn same_screen(self, other: Self) -> bool {
        matches!(
            (self, other),
            (LineId::Primary(_), LineId::Primary(_)) | (LineId::Alt(_), LineId::Alt(_))
        )
    }
}

/// Where the view is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Position {
    /// Showing the live screen.
    #[default]
    Live,
    /// Scrolled back: the top row is this primary line.
    At(u64),
}

/// Rows asked for at once, within what the shim sends in one page.
const PAGE: u64 = 200;
/// Cells of history kept; rows furthest from the view go first.
const MAX_CACHED_CELLS: usize = 500_000;

/// Keep distant rows in the same lossless format as terminal frames.
/// A read expands just that row, shared by paint, selection and links.
#[derive(Debug)]
enum CachedRow {
    Plain(Row),
    Packed {
        cells: usize,
        bytes: Box<[u8]>,
        decoded: OnceCell<Row>,
    },
}

impl CachedRow {
    /// The heap bytes it takes: packed bytes, and the row they decode to
    /// while it is read.
    fn held_bytes(&self) -> usize {
        match self {
            Self::Plain(row) => row.held_bytes(),
            Self::Packed { bytes, decoded, .. } => {
                bytes.len() + decoded.get().map_or(0, Row::held_bytes)
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Plain(row) => row.cells.len(),
            Self::Packed { cells, .. } => *cells,
        }
    }

    fn get(&self) -> &Row {
        match self {
            Self::Plain(row) => row,
            Self::Packed { bytes, decoded, .. } => decoded.get_or_init(|| {
                let mut rows = Vec::new();
                packed::unpack_rows(bytes, &mut rows)
                    .expect("packed locally within decoder limits");
                rows.pop().expect("one row").1
            }),
        }
    }

    fn compact(&mut self) {
        match self {
            Self::Packed { decoded, .. } => {
                decoded.take();
            }
            Self::Plain(row) => {
                // History can arrive unpacked, outside the frame codec's limits.
                let cells = row.cells.len();
                if cells > usize::from(MAX_COLS).min(MAX_CELLS)
                    || row.cells.iter().any(|c| c.text.len() > packed::MAX_TEXT)
                {
                    return;
                }
                let mut bytes = Vec::with_capacity(cells);
                packed::pack_rows([(0, &*row)], &mut bytes);
                *self = Self::Packed {
                    cells,
                    bytes: bytes.into_boxed_slice(),
                    decoded: OnceCell::new(),
                };
            }
        }
    }
}

/// What line numbers mean: rows cached under another key name other rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    /// The frame stream, when the shim doesn't track history generations.
    stream: Option<u64>,
    history_gen: Option<u64>,
    cols: u16,
}

impl Key {
    fn of(screen: &Screen) -> Self {
        Self {
            stream: screen.history_gen.is_none().then_some(screen.stream_gen),
            history_gen: screen.history_gen,
            cols: screen.size.0,
        }
    }
}

/// What [`Scrollback::sync`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    /// Line numbers changed meaning, or the screen switched: rows named
    /// before are gone.
    pub renumbered: bool,
    /// History rows arrived.
    pub rows_arrived: bool,
}

/// What decides the line and row each slot of the view shows, beside the
/// live screen's cells: views with the same slots show the same rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slots {
    /// The live screen, row for slot.
    Live,
    /// Scrolled back to `top`, the live screen starting at `live_top` (or
    /// anywhere below the view, at its end), with the history rows as
    /// they were at `history` changes.
    Back {
        top: u64,
        live_top: u64,
        history: u64,
    },
}

/// The view's position and the history rows it has.
#[derive(Debug, Default)]
pub struct Scrollback {
    pub position: Position,
    key: Option<Key>,
    alt: bool,
    rows: BTreeMap<u64, (CachedRow, Arc<Links>)>,
    /// Top line when distant decoded rows were last released.
    compacted_at: Option<u64>,
    /// Counts the changes to `rows`.
    changes: u64,
    cells: usize,
    /// Lines below this are gone from the shim's history.
    floor: u64,
    /// The start of a request whose page didn't bring it, until something
    /// changes; also the start of the request in flight.
    asked: Option<u64>,
    /// The live top when the last request was sent. Rows from there on
    /// were live rows when the shim read them and may have changed before
    /// scrolling into history.
    limit: Option<u64>,
}

/// The first line after the history: the live viewport's top, or (on the
/// alternate screen) where the hidden primary viewport would start.
fn live_top(screen: &Screen) -> u64 {
    screen.history_start + screen.history_len
}

/// Rows asked for at once on a screen `cols` wide.
fn page_rows(cols: u16) -> u64 {
    PAGE.min(MAX_CELLS as u64 / u64::from(cols.max(1))).max(1)
}

/// How far from `top..bottom` line `l` is.
fn distance(l: u64, view: &Range<u64>) -> u64 {
    if l < view.start {
        view.start - l
    } else {
        l.saturating_sub(view.end.saturating_sub(1))
    }
}

impl Scrollback {
    /// Drop history when following live. Otherwise keep it packed so
    /// returning to a parked view needs no round trip to the shim.
    pub fn trim(&mut self) {
        if self.position == Position::Live {
            self.rows = BTreeMap::new();
            self.changes += 1;
            self.cells = 0;
            self.asked = None;
            self.limit = None;
        } else {
            for (row, _) in self.rows.values_mut() {
                row.compact();
            }
        }
    }

    /// The heap bytes the cached history takes, near enough: its rows and
    /// the map's entries. Walks at most [`MAX_CACHED_CELLS`] cells' rows.
    pub fn held_bytes(&self) -> usize {
        let entry = size_of::<(u64, (CachedRow, Arc<Links>))>();
        (self.rows.values())
            .map(|(row, _)| entry + row.held_bytes())
            .sum()
    }

    /// Drops rows over the cache budget, keeping those inside `pin`.
    pub fn evict(&mut self, screen: &Screen, pin: Option<Range<u64>>) {
        self.evict_over_budget(screen, pin.as_ref());
    }

    /// Brings the view up to date with `screen` and takes `pages`.
    /// `changed`: the screen changed since the last sync. Rows inside
    /// `pin` (a selection being copied) are kept over others.
    pub fn sync(
        &mut self,
        screen: &Screen,
        pages: Vec<HistoryPage>,
        changed: bool,
        pin: Option<Range<u64>>,
    ) -> Synced {
        let mut synced = Synced::default();
        let key = Key::of(screen);
        if self.key != Some(key) {
            synced.renumbered = self.key.is_some();
            self.key = Some(key);
            self.rows.clear();
            self.changes += 1;
            self.cells = 0;
            self.floor = 0;
            self.position = Position::Live;
            self.asked = None;
            self.limit = None;
        }
        if self.alt != screen.alt_screen {
            self.alt = screen.alt_screen;
            self.position = Position::Live;
            synced.renumbered = true;
        }
        self.evict_below(screen.history_start);
        let history_end = live_top(screen).min(self.limit.unwrap_or(u64::MAX));
        let delivered = !pages.is_empty();
        for page in pages {
            if page.history_gen != screen.history_gen {
                continue;
            }
            self.evict_below(page.evicted_before);
            let links: Arc<Links> =
                Arc::new(page.links.into_iter().map(|l| (l.id, l.uri)).collect());
            for (abs, row) in (page.from_abs_line..).zip(page.rows) {
                if abs < self.floor || abs >= history_end {
                    continue;
                }
                self.cells += row.cells.len();
                if let Some((old, _)) = self
                    .rows
                    .insert(abs, (CachedRow::Plain(row), links.clone()))
                {
                    self.cells -= old.len();
                }
                synced.rows_arrived = true;
                self.changes += 1;
            }
        }
        // Asked again unless a page came and didn't bring the line: a wake
        // without a page may mean the reply was dropped as stale, and a
        // request still in flight is refused as busy.
        let unmet = self
            .asked
            .is_some_and(|l| l >= self.floor && !self.rows.contains_key(&l));
        if changed || !delivered || !unmet {
            self.asked = None;
        }
        self.clamp(screen);
        self.evict_over_budget(screen, pin.as_ref());
        if synced.rows_arrived {
            self.compact_distant(screen, pin.as_ref());
        }
        synced
    }

    fn compact_distant(&mut self, screen: &Screen, pin: Option<&Range<u64>>) {
        let top = match self.position {
            Position::At(top) => top,
            Position::Live => live_top(screen),
        };
        let margin = Self::margin(screen);
        let near = top.saturating_sub(margin)..top + screen.rows.len() as u64 + margin;
        for (&line, (row, _)) in &mut self.rows {
            if !near.contains(&line) && !pin.is_some_and(|p| p.contains(&line)) {
                row.compact();
            }
        }
        self.compacted_at = Some(top);
    }

    fn evict_below(&mut self, line: u64) {
        if line <= self.floor {
            return;
        }
        self.floor = line;
        let kept = self.rows.split_off(&line);
        let gone = std::mem::replace(&mut self.rows, kept);
        if !gone.is_empty() {
            self.changes += 1;
        }
        for (row, _) in gone.values() {
            self.cells -= row.len();
        }
    }

    /// Drops the rows furthest from the view while over budget. Rows the
    /// view would fetch stay: [`Self::margin`] keeps them within budget.
    fn evict_over_budget(&mut self, screen: &Screen, pin: Option<&Range<u64>>) {
        let view = match self.position {
            Position::At(top) => top..top + screen.rows.len() as u64,
            Position::Live => u64::MAX..u64::MAX,
        };
        let pinned = |l: u64| pin.is_some_and(|p| p.contains(&l));
        while self.cells > MAX_CACHED_CELLS {
            let (Some(&first), Some(&last)) = (
                self.rows.first_key_value().map(|(k, _)| k),
                self.rows.last_key_value().map(|(k, _)| k),
            ) else {
                return;
            };
            let far = if distance(first, &view) >= distance(last, &view) {
                [first, last]
            } else {
                [last, first]
            };
            let Some(victim) = far.into_iter().find(|&l| !pinned(l)) else {
                return;
            };
            if let Some((row, _)) = self.rows.remove(&victim) {
                self.changes += 1;
                self.cells -= row.len();
            }
        }
    }

    /// Forgets the lines above the rows held without a gap up from the
    /// view, once the terminal has exited and sends no more: scrolling would
    /// show them blank.
    pub fn exited(&mut self, screen: &Screen) {
        let live = live_top(screen);
        let mut first = match self.position {
            Position::At(top) => self.rows.range(top..).next().map_or(live, |(l, _)| *l),
            Position::Live => live,
        };
        while first > 0 && self.rows.contains_key(&(first - 1)) {
            first -= 1;
        }
        self.evict_below(first);
        self.clamp(screen);
    }

    /// Whether the shim may still have `line`.
    pub fn exists(&self, screen: &Screen, line: LineId) -> bool {
        match line {
            LineId::Primary(n) => n >= self.oldest(screen),
            LineId::Alt(_) => true,
        }
    }

    /// The oldest line the shim still has.
    pub(crate) fn oldest(&self, screen: &Screen) -> u64 {
        self.floor.max(screen.history_start)
    }

    /// The top line at which scrolled-back history ends: on primary the
    /// live top itself (which is following live), on the alternate screen
    /// the newest full page of history.
    fn newest_top(&self, screen: &Screen, rows: usize) -> u64 {
        let live = live_top(screen);
        if screen.alt_screen {
            live.saturating_sub(rows as u64).max(self.oldest(screen))
        } else {
            live
        }
    }

    fn clamp(&mut self, screen: &Screen) {
        let Position::At(top) = self.position else {
            return;
        };
        let live = live_top(screen);
        let oldest = self.oldest(screen);
        let rows = screen.rows.len();
        self.position = if oldest >= live {
            Position::Live
        } else if screen.alt_screen {
            Position::At(top.clamp(oldest, self.newest_top(screen, rows)))
        } else if top >= live {
            Position::Live
        } else {
            Position::At(top.max(oldest))
        };
    }

    /// Scrolls `lines` towards history (negative: towards live). Returns
    /// whether the view moved.
    pub fn scroll(&mut self, screen: &Screen, lines: i64) -> bool {
        let before = self.position;
        let live = live_top(screen);
        let oldest = self.oldest(screen);
        if oldest >= live || lines == 0 {
            return false;
        }
        let newest = self.newest_top(screen, screen.rows.len());
        let top = match self.position {
            // A first step back on the alternate screen shows the newest
            // page of history.
            Position::Live if screen.alt_screen => {
                if lines > 0 {
                    self.position = Position::At(newest);
                }
                return self.position != before;
            }
            Position::Live => live,
            Position::At(top) => top,
        };
        let moved = i128::from(top) - i128::from(lines);
        let past_history = if screen.alt_screen {
            moved > i128::from(newest)
        } else {
            moved >= i128::from(live)
        };
        self.position = if past_history {
            Position::Live
        } else {
            Position::At(moved.max(i128::from(oldest)) as u64)
        };
        self.position != before
    }

    /// Moves the view to show primary lines `first..=last`, unless it
    /// shows them already: `first` a third of the way down where it can.
    /// Returns whether the view moved.
    pub fn reveal(&mut self, screen: &Screen, first: u64, last: u64) -> bool {
        let rows = screen.rows.len() as u64;
        let shown = match self.position {
            Position::Live if screen.alt_screen => 0..0,
            Position::Live => live_top(screen)..live_top(screen) + rows,
            Position::At(top) => top..top + rows,
        };
        if shown.contains(&first) && shown.contains(&last) {
            return false;
        }
        let before = self.position;
        // A third down, unless that cuts off the end; a match taller than
        // the view shows its start.
        let top = first
            .saturating_sub(rows / 3)
            .max((last + 1).saturating_sub(rows))
            .min(first);
        self.position = Position::At(top);
        self.clamp(screen);
        self.position != before
    }

    /// Whether the view shows rows of the live screen, which change with
    /// output; scrolled back above them, it shows only history.
    pub fn shows_live(&self, screen: &Screen) -> bool {
        match self.position {
            Position::Live => true,
            Position::At(top) => {
                !screen.alt_screen && top + screen.rows.len() as u64 > live_top(screen)
            }
        }
    }

    /// Back to the live screen. Returns whether the view moved.
    pub fn follow_live(&mut self) -> bool {
        std::mem::replace(&mut self.position, Position::Live) != Position::Live
    }

    /// What decides the line and row each slot shows.
    pub fn slots(&self, screen: &Screen) -> Slots {
        match self.position {
            Position::Live => Slots::Live,
            Position::At(top) => Slots::Back {
                top,
                live_top: live_top(screen).min(top + screen.rows.len() as u64),
                history: self.changes,
            },
        }
    }

    /// The slot showing row `r` of the live screen, if the view shows it.
    pub fn screen_slot(&self, screen: &Screen, r: usize) -> Option<usize> {
        let slot = match self.position {
            Position::Live => r,
            Position::At(_) if screen.alt_screen => return None,
            Position::At(top) => {
                usize::try_from((live_top(screen) + r as u64).checked_sub(top)?).ok()?
            }
        };
        (slot < screen.rows.len()).then_some(slot)
    }

    /// The row displayed in slot `r`, or `None` for a blank slot.
    pub fn line(&self, screen: &Screen, r: usize) -> Option<LineId> {
        let live = live_top(screen);
        match self.position {
            Position::Live if r < screen.rows.len() => Some(if screen.alt_screen {
                LineId::Alt(u16::try_from(r).ok()?)
            } else {
                LineId::Primary(live + r as u64)
            }),
            Position::Live => None,
            Position::At(top) => {
                let line = top + r as u64;
                (r < screen.rows.len() && !(screen.alt_screen && line >= live))
                    .then_some(LineId::Primary(line))
            }
        }
    }

    /// A row and the link table its cells' links resolve in, if the view
    /// has it.
    pub fn row<'a>(&'a self, screen: &'a Screen, line: LineId) -> Option<(&'a Row, &'a Links)> {
        let live = live_top(screen);
        match line {
            LineId::Primary(n) if n >= live => {
                if screen.alt_screen {
                    return None;
                }
                let r = usize::try_from(n - live).ok()?;
                screen.rows.get(r).map(|row| (row, &screen.links))
            }
            LineId::Primary(n) => self.rows.get(&n).map(|(row, links)| (row.get(), &**links)),
            LineId::Alt(r) if screen.alt_screen => screen
                .rows
                .get(usize::from(r))
                .map(|row| (row, &screen.links)),
            LineId::Alt(_) => None,
        }
    }

    /// Asks for the first history rows the view is missing: those of
    /// `must` (a copy waiting for rows), then the displayed ones, then a
    /// page either side.
    pub fn request(
        &mut self,
        screen: &Screen,
        must: Option<Range<u64>>,
        get_rows: impl FnOnce(u64, u32) -> Result<(), SendError>,
    ) {
        // Scrolling back through an already cached region unpacks rows
        // without receiving pages. Release them a page at a time too.
        if let Position::At(top) = self.position
            && self
                .compacted_at
                .is_some_and(|last| last.abs_diff(top) >= page_rows(screen.size.0))
        {
            self.compact_distant(screen, must.as_ref());
        }
        let Some(from) = self.wanted(screen, must) else {
            return;
        };
        if self.asked == Some(from) {
            return;
        }
        let live = live_top(screen);
        let count = page_rows(screen.size.0).min(live - from);
        // `Busy`: asked again on the wake its reply brings.
        if get_rows(from, count as u32).is_ok() {
            self.asked = Some(from);
            self.limit = Some(live);
        }
    }

    /// Rows fetched beyond each edge of the view, so that the view, both
    /// margins and the page overshooting either fit in the cache.
    fn margin(screen: &Screen) -> u64 {
        let cols = screen.size.0.max(1);
        let budget = MAX_CACHED_CELLS as u64 / u64::from(cols);
        let spare = budget.saturating_sub(screen.rows.len() as u64) / 2;
        spare.saturating_sub(page_rows(cols)).min(PAGE)
    }

    fn wanted(&self, screen: &Screen, must: Option<Range<u64>>) -> Option<u64> {
        let available = self.oldest(screen)..live_top(screen);
        let missing = |range: Range<u64>| {
            (range.start.max(available.start)..range.end.min(available.end))
                .find(|l| !self.rows.contains_key(l))
        };
        if let Some(line) = must.and_then(missing) {
            return Some(line);
        }
        let Position::At(top) = self.position else {
            return None;
        };
        let bottom = top + screen.rows.len() as u64;
        if let Some(line) = missing(top..bottom) {
            return Some(line);
        }
        let margin = Self::margin(screen);
        let above = top.saturating_sub(margin).max(available.start)..top.min(available.end);
        if let Some(line) = above.rev().find(|l| !self.rows.contains_key(l)) {
            let count = page_rows(screen.size.0);
            return Some((line + 1).saturating_sub(count).max(available.start));
        }
        missing(bottom..bottom + margin)
    }
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::{Cell, Cursor, CursorShape, Frame, Hyperlink};

    use super::*;

    fn row(text: &str) -> Row {
        Row {
            wrapped: false,
            cells: text
                .chars()
                .map(|c| Cell {
                    text: c.to_string().into(),
                    width: Default::default(),
                    fg: chasm_shim_protocol::Color::fg(),
                    bg: chasm_shim_protocol::Color::bg(),
                    underline: None,
                    flags: 0,
                    link: None,
                })
                .collect(),
        }
    }

    /// A 4x3 screen with `history_len` lines of history from line 10.
    fn screen(history_len: u64, alt: bool, history_gen: u64) -> Screen {
        Screen::from_full(&Frame {
            stream_gen: 1,
            rev: 1,
            full: true,
            size: (4, 3),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
                blinking: false,
            },
            alt_screen: alt,
            history_len,
            rows: (0..3).map(|r| (r, row(&format!("v{r}")))).collect(),
            palette: None,
            title: None,
            history_start: 10,
            history_gen: Some(history_gen),
            modes: None,
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
            shift: None,
            packed: None,
        })
        .unwrap()
    }

    fn page(from: u64, n: u64, history_gen: u64) -> HistoryPage {
        HistoryPage {
            from_abs_line: from,
            evicted_before: 10,
            rows: (from..from + n).map(|l| row(&format!("h{l}"))).collect(),
            history_gen: Some(history_gen),
            links: vec![Hyperlink {
                id: 1,
                uri: format!("https://example.com/{from}"),
            }],
        }
    }

    fn text(sb: &Scrollback, s: &Screen) -> Vec<String> {
        (0..3)
            .map(|r| match sb.line(s, r).and_then(|l| sb.row(s, l)) {
                Some((row, _)) => row.cells.iter().map(|c| c.text.as_str()).collect(),
                None => "-".into(),
            })
            .collect()
    }

    #[test]
    fn distant_rows_expand_locally_with_styles_links_and_wraps_intact() {
        use chasm_shim_protocol::{Color, Width};

        let s = screen(1000, false, 1);
        let mut sb = Scrollback::default();
        sb.sync(&s, vec![], true, None);
        sb.position = Position::At(900);
        let mut page = page(10, 800, 1);
        let mut styled = row("日 x ");
        styled.wrapped = true;
        styled.cells[0].width = Width::Wide;
        styled.cells[0].link = Some(1);
        styled.cells[1].width = Width::Spacer;
        styled.cells[1].text.clear();
        styled.cells[2].text.push('\u{301}');
        styled.cells[3].bg = Color::Indexed(3);
        styled.cells[3].flags = Cell::FLAG_BOLD;
        page.rows[0] = styled.clone();
        let cells = page.rows.iter().map(|r| r.cells.len()).sum::<usize>();
        sb.sync(&s, vec![page], false, Some(12..14));
        assert!(matches!(sb.rows[&12].0, CachedRow::Plain(_)));
        assert!(matches!(sb.rows[&809].0, CachedRow::Plain(_)));
        let packed = |sb: &Scrollback| matches!(&sb.rows[&10].0, CachedRow::Packed { decoded, .. } if decoded.get().is_none());
        assert!(packed(&sb));
        for top in [10, 450, 10] {
            sb.position = Position::At(top);
            sb.request(&s, None, |_, _| panic!("already cached"));
            if top == 10 {
                let (row, links) = sb.row(&s, LineId::Primary(10)).unwrap();
                assert_eq!(row, &styled);
                assert_eq!(links[&1], "https://example.com/10");
                assert!(!packed(&sb));
            } else {
                assert!(packed(&sb));
            }
        }
        sb.trim();
        assert!(packed(&sb));
        assert_eq!(sb.cells, cells);
        sb.evict_below(11);
        assert_eq!(sb.cells, cells - styled.cells.len());
    }

    #[test]
    fn held_bytes_follow_the_cached_history() {
        let s = screen(1000, false, 1);
        let mut sb = Scrollback::default();
        assert_eq!(sb.held_bytes(), 0);
        sb.sync(&s, vec![page(10, 100, 1)], false, None);
        let some = sb.held_bytes();
        assert!(some > 0);
        sb.sync(&s, vec![page(110, 100, 1)], false, None);
        let more = sb.held_bytes();
        assert!(more > some, "{more} > {some}");
        sb.evict_below(110);
        assert!(sb.held_bytes() < more);
        // A new generation drops what was cached for the old one.
        sb.sync(&screen(1000, false, 2), vec![], true, None);
        assert_eq!(sb.held_bytes(), 0);
    }

    #[test]
    fn unpacked_history_outside_frame_limits_stays_readable() {
        let mut long = row("x");
        long.cells[0].text.push_str(&"\u{301}".repeat(1024));
        for original in [long, row(&"x".repeat(usize::from(MAX_COLS) + 1))] {
            let mut cached = CachedRow::Plain(original.clone());
            cached.compact();
            assert_eq!(cached.get(), &original);
        }
    }

    #[test]
    fn parking_keeps_cached_navigation_until_the_view_follows_live() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, vec![page(10, 20, 1)], true, None);
        sb.scroll(&s, 8);
        sb.trim();
        assert_eq!(text(&sb, &s), ["h22", "h23", "h24"]);
        sb.scroll(&s, 3);
        assert_eq!(text(&sb, &s), ["h19", "h20", "h21"]);
        sb.request(&s, None, |_, _| panic!("history was already cached"));

        sb.follow_live();
        sb.trim();
        assert!(sb.rows.is_empty());
        assert_eq!(sb.cells, 0);
    }

    #[test]
    fn scrolled_back_the_view_holds_its_rows_while_output_arrives() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        assert!(sb.scroll(&s, 2));
        assert_eq!(sb.position, Position::At(28));
        // Missing rows are blank until their page arrives.
        assert_eq!(text(&sb, &s), ["-", "-", "v0"]);
        let mut asked = None;
        sb.request(&s, None, |from, count| {
            asked = Some((from, count));
            Ok(())
        });
        // Only history: rows from the live top on are the live screen's.
        assert_eq!(asked, Some((28, 2)));
        // The same request isn't made twice while nothing changes.
        sb.request(&s, None, |_, _| panic!("asked again"));
        sb.sync(&s, vec![page(20, 10, 1)], false, None);
        assert_eq!(text(&sb, &s), ["h28", "h29", "v0"]);
        assert!(sb.shows_live(&s));

        // Five more lines scroll into history: the view stays on line 28,
        // and the row that left the viewport comes from the shim.
        let s = screen(25, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        assert_eq!(sb.position, Position::At(28));
        assert_eq!(text(&sb, &s), ["h28", "h29", "-"]);
        // Above the live screen now, output changes nothing on view.
        assert!(!sb.shows_live(&s));

        // Scrolling down to the live top follows live again.
        assert!(sb.scroll(&s, -10));
        assert_eq!(sb.position, Position::Live);
    }

    #[test]
    fn slots_change_only_when_the_view_or_its_history_does() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        assert_eq!(sb.slots(&s), Slots::Live);
        assert_eq!(sb.screen_slot(&s, 1), Some(1));
        assert!(sb.scroll(&s, 2));
        let back = sb.slots(&s);
        // Output that leaves the view where it was keeps its slots.
        sb.sync(&s, Vec::new(), true, None);
        assert_eq!(sb.slots(&s), back);
        // Live row 0 shows in the last slot; rows below the view in none.
        assert_eq!(sb.screen_slot(&s, 0), Some(2));
        assert_eq!(sb.screen_slot(&s, 2), None);
        // History arriving changes them.
        sb.sync(&s, vec![page(20, 10, 1)], false, None);
        let arrived = sb.slots(&s);
        assert_ne!(arrived, back);
        // So does the live screen moving down off the view, but not on
        // below it.
        let s = screen(25, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        let moved = sb.slots(&s);
        assert_ne!(moved, arrived);
        assert_eq!(sb.screen_slot(&s, 0), None);
        let s = screen(26, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        assert_eq!(sb.slots(&s), moved);
        // Scrolling changes them.
        assert!(sb.scroll(&s, 1));
        assert_ne!(sb.slots(&s), moved);
    }

    #[test]
    fn reveal_moves_only_to_show_what_is_off_view() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        // Lines 30-32 are the live screen.
        assert!(!sb.reveal(&s, 31, 31));
        assert!(sb.reveal(&s, 12, 12));
        assert_eq!(sb.position, Position::At(11));
        assert!(!sb.reveal(&s, 13, 13));
        // A match wrapped past the view's bottom.
        assert!(sb.reveal(&s, 13, 14));
        assert_eq!(sb.position, Position::At(12));
        // A match as tall as the view, whole.
        assert!(sb.reveal(&s, 20, 22));
        assert_eq!(sb.position, Position::At(20));
        // Near the oldest line, near the live screen.
        assert!(sb.reveal(&s, 10, 10));
        assert_eq!(sb.position, Position::At(10));
        assert!(sb.reveal(&s, 32, 32));
        assert_eq!(sb.position, Position::Live);
        // On the alternate screen only history can be shown.
        let alt = screen(20, true, 1);
        sb.sync(&alt, Vec::new(), true, None);
        assert_eq!(sb.position, Position::Live);
        assert!(sb.reveal(&alt, 29, 29));
        assert_eq!(sb.position, Position::At(27));
    }

    #[test]
    fn an_exited_terminal_scrolls_only_over_the_rows_it_holds() {
        // Following live, no history is held: there is nowhere to scroll.
        let s = screen(10, false, 1);
        let mut sb = Scrollback::default();
        sb.sync(&s, Vec::new(), true, None);
        sb.exited(&s);
        assert!(!sb.scroll(&s, 5));

        // Scrolled back, the rows on view stay and end the scrolling.
        let mut sb = Scrollback::default();
        sb.sync(&s, Vec::new(), true, None);
        sb.scroll(&s, 5);
        sb.sync(&s, vec![page(13, 7, 1)], false, None);
        sb.exited(&s);
        assert_eq!(sb.position, Position::At(15));
        sb.scroll(&s, 100);
        assert_eq!(sb.position, Position::At(13));

        // Rows left from an earlier look further up don't count: there is
        // a gap below them.
        let mut sb = Scrollback::default();
        sb.sync(&s, Vec::new(), true, None);
        sb.sync(&s, vec![page(10, 3, 1), page(18, 2, 1)], false, None);
        sb.exited(&s);
        sb.scroll(&s, 100);
        assert_eq!(sb.position, Position::At(18));
    }

    #[test]
    fn eviction_clamps_and_a_new_generation_returns_to_live() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, vec![page(10, 20, 1)], true, None);
        sb.scroll(&s, 100);
        assert_eq!(sb.position, Position::At(10));
        let mut evicted = page(15, 5, 1);
        evicted.evicted_before = 15;
        sb.sync(&s, vec![evicted], false, None);
        assert_eq!(sb.position, Position::At(15));
        assert!(sb.row(&s, LineId::Primary(14)).is_none());
        // A stale page (old generation) is dropped; a new one renumbers.
        let s2 = screen(20, false, 2);
        let synced = sb.sync(&s2, vec![page(10, 5, 1)], true, None);
        assert!(synced.renumbered && !synced.rows_arrived);
        assert_eq!(sb.position, Position::Live);
        assert!(sb.row(&s2, LineId::Primary(15)).is_none());
    }

    #[test]
    fn alternate_screen_history_is_a_window_of_its_own() {
        let mut sb = Scrollback::default();
        let s = screen(20, true, 1);
        sb.sync(&s, vec![page(10, 20, 1)], true, None);
        assert_eq!(text(&sb, &s), ["v0", "v1", "v2"]);
        assert_eq!(sb.line(&s, 0), Some(LineId::Alt(0)));
        // The first step back shows the newest full page of history.
        assert!(sb.scroll(&s, 3));
        assert_eq!(sb.position, Position::At(27));
        assert_eq!(text(&sb, &s), ["h27", "h28", "h29"]);
        assert!(sb.scroll(&s, 1));
        assert!(sb.scroll(&s, -1));
        assert_eq!(sb.position, Position::At(27));
        assert!(sb.scroll(&s, -1));
        assert_eq!(sb.position, Position::Live);
        // Leaving the alternate screen returns to live.
        sb.scroll(&s, 5);
        let synced = sb.sync(&screen(20, false, 1), Vec::new(), true, None);
        assert!(synced.renumbered);
        assert_eq!(sb.position, Position::Live);
    }

    #[test]
    fn pages_keep_their_own_link_tables_and_skip_live_rows() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, vec![page(10, 10, 1), page(20, 15, 1)], true, None);
        let uri = |l| sb.row(&s, LineId::Primary(l)).unwrap().1[&1].clone();
        assert_eq!(uri(12), "https://example.com/10");
        assert_eq!(uri(25), "https://example.com/20");
        // Line 30 on is the live viewport, not the page's copy.
        let (live, _) = sb.row(&s, LineId::Primary(30)).unwrap();
        assert_eq!(live.cells[0].text.as_str(), "v");
    }

    #[test]
    fn rows_read_while_live_are_not_kept_as_history() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        sb.scroll(&s, 2);
        sb.request(&s, None, |_, _| Ok(()));
        // The reply also carries live rows 30..33, which the program
        // rewrites and scrolls into history before the view takes it.
        let s = screen(25, false, 1);
        sb.sync(&s, vec![page(28, 5, 1)], true, None);
        assert!(sb.row(&s, LineId::Primary(29)).is_some());
        assert!(sb.row(&s, LineId::Primary(30)).is_none());
        let mut asked = None;
        sb.request(&s, None, |from, _| {
            asked = Some(from);
            Ok(())
        });
        assert_eq!(asked, Some(30));
    }

    #[test]
    fn a_dropped_reply_is_asked_for_again() {
        let mut sb = Scrollback::default();
        let s = screen(20, false, 1);
        sb.sync(&s, Vec::new(), true, None);
        sb.scroll(&s, 2);
        sb.request(&s, None, |_, _| Ok(()));
        // Woken without the page and with no change to the screen.
        sb.sync(&s, Vec::new(), false, None);
        let mut asked = false;
        sb.request(&s, None, |_, _| {
            asked = true;
            Ok(())
        });
        assert!(asked);
        // A page that doesn't bring the line isn't asked for in a loop.
        sb.sync(&s, vec![page(10, 5, 1)], false, None);
        sb.request(&s, None, |_, _| panic!("asked again"));
    }

    /// A screen `cols` wide and `rows` high with `history` lines of
    /// history from line 0.
    fn wide(cols: u16, rows: u16, history: u64) -> Screen {
        let line = |c: char| row(&c.to_string().repeat(usize::from(cols)));
        Screen::from_full(&Frame {
            stream_gen: 1,
            rev: 1,
            full: true,
            size: (cols, rows),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
                blinking: false,
            },
            alt_screen: false,
            history_len: history,
            rows: (0..rows).map(|r| (r, line('v'))).collect(),
            palette: None,
            title: None,
            history_start: 0,
            history_gen: Some(1),
            modes: None,
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
            shift: None,
            packed: None,
        })
        .unwrap()
    }

    /// Serves the view's requests until it stops asking. Returns how many
    /// it made.
    fn serve(sb: &mut Scrollback, s: &Screen) -> usize {
        let cols = usize::from(s.size.0);
        for n in 0..50 {
            let mut asked = None;
            sb.request(s, None, |from, count| {
                asked = Some((from, count));
                Ok(())
            });
            let Some((from, count)) = asked else {
                return n;
            };
            let page = HistoryPage {
                from_abs_line: from,
                evicted_before: 0,
                rows: (0..count).map(|_| row(&"h".repeat(cols))).collect(),
                history_gen: Some(1),
                links: Vec::new(),
            };
            sb.sync(s, vec![page], false, None);
        }
        panic!("still asking after 50 requests");
    }

    #[test]
    fn fetching_settles_when_the_cache_is_full() {
        let mut sb = Scrollback::default();
        let s = wide(1000, 100, 100_000);
        sb.sync(&s, Vec::new(), true, None);
        sb.scroll(&s, 95_000);
        serve(&mut sb, &s);
        assert!(sb.cells <= MAX_CACHED_CELLS);
        for lines in [-1, -100, 1, 250] {
            sb.scroll(&s, lines);
            serve(&mut sb, &s);
            let Position::At(top) = sb.position else {
                panic!("followed live");
            };
            assert!((top..top + 100).all(|l| sb.rows.contains_key(&l)));
        }
    }

    /// The copy loop of the view: ask for the rows the copy still needs,
    /// sync holding them, take what arrived, drop what is over budget.
    #[test]
    fn copying_deep_history_stays_within_the_cache_budget() {
        use crate::selection::{CopyText, Mode, Point, Selection};
        let (cols, history) = (100, 8_000);
        let mut sb = Scrollback::default();
        let s = wide(cols, 10, history);
        sb.sync(&s, Vec::new(), true, None);
        let at = |line, col| Point {
            line: LineId::Primary(line),
            col,
        };
        let mut sel = Selection::new(Mode::Cells, at(0, 0), 0, 100, |_| None);
        sel.extend(at(history - 1, 100), 99, 100, |_| None);
        let mut copy = CopyText::new(sel);
        let mut peak = 0;
        for _ in 0..1000 {
            let mut asked = None;
            sb.request(&s, copy.lines_left(), |from, count| {
                asked = Some((from, count));
                Ok(())
            });
            let Some((from, count)) = asked else {
                break;
            };
            let page = HistoryPage {
                from_abs_line: from,
                evicted_before: 0,
                rows: (0..count).map(|_| row(&"h".repeat(100))).collect(),
                history_gen: Some(1),
                links: Vec::new(),
            };
            sb.sync(&s, vec![page], false, copy.lines_left());
            peak = peak.max(sb.cells);
            copy.advance(100, |l| sb.row(&s, l).map(|(row, _)| row));
            sb.evict(&s, copy.lines_left());
        }
        assert_eq!(copy.lines_left(), None, "copy unfinished");
        assert_eq!(copy.into_text().len(), 101 * history as usize - 1);
        assert!(peak <= MAX_CACHED_CELLS + MAX_CELLS, "peak {peak} cells");
    }
}
