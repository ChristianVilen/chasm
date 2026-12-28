//! [`TerminalView`]: an entity holding a terminal's screen and painting it.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use chasm_client::terminal::{Damage, FindMatch, HistoryPage, Status, Updates, Viewer};
use chasm_shim_protocol::{
    DefaultColors, Frame, InputEvent, OutOfSync, Rgb, Row, RowShift, Screen,
};
use gpui::{
    App, Bounds, ClipboardItem, Context, Edges, EventEmitter, FocusHandle, Focusable, Font,
    FontFallbacks, FontFeatures, FontStyle, FontWeight, Hsla, InteractiveElement, IntoElement,
    LineLayout, ParentElement, Pixels, Point, Rems, Render, ShapedGlyph, ShapedRun, SharedString,
    Styled, TextRun, Window, WindowTextSystem, div, point, px,
};

use crate::element::{TerminalElement, font_metrics};
use crate::geometry::CellGeometry;
use crate::grid::{Grid, ShapeKey};
use crate::links::Target;
use crate::pointer::Pointer;
use crate::selection::{CopyText, Point as SelectionPoint, Selection};
use crate::theme::TerminalTheme;
use crate::viewport::{LineId, Links, Position, Scrollback, Slots};

/// Painted in place of a history row not fetched yet.
static BLANK: Row = Row {
    wrapped: false,
    cells: Vec::new(),
};

/// What a view's pointer handling needs from the terminal's connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewRequest {
    /// Input for the program: mouse reports.
    Input(InputEvent),
    /// The view moved or wants history rows: call
    /// [`TerminalView::request_history`].
    History,
    /// ⌘-click (Ctrl-click off macOS) on a link the view's
    /// [`LinkRouter`] opens; `inverted` when Shift was held too, which
    /// asks for the other place it opens.
    OpenLink { target: Target, inverted: bool },
    /// Right click where the program doesn't take it: offer the terminal's
    /// menu at `at` in the window, with `link`'s items first when it was on
    /// one, and Copy when text is selected.
    ContextMenu {
        link: Option<String>,
        selection: bool,
        at: Point<Pixels>,
    },
    /// A copy lacks lines of its selection. With [`Missing::All`] nothing
    /// was written.
    CopyMissing(Missing),
    /// Middle click in local mode: paste the primary selection.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    PastePrimary,
}

/// Which selection buffer(s) a copy writes once its rows are available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CopyTargets {
    pub(crate) clipboard: bool,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub(crate) primary: bool,
}

impl CopyTargets {
    pub(crate) const CLIPBOARD: Self = Self {
        clipboard: true,
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        primary: false,
    };

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub(crate) const fn selection(copy_on_select: bool) -> Self {
        Self {
            clipboard: copy_on_select,
            primary: true,
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    pub(crate) const fn selection(copy_on_select: bool) -> Self {
        Self {
            clipboard: copy_on_select,
        }
    }

    fn any(self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            self.clipboard || self.primary
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.clipboard
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[derive(Debug)]
struct PendingPrimary {
    text: CopyText,
    generation: u64,
}

/// A selection's text on its way to who asked for it.
#[derive(Debug)]
struct PendingText {
    text: CopyText,
    to: async_channel::Sender<SelectedText>,
}

/// The text of a selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedText {
    pub text: String,
    /// What of the selection it lacks, if anything.
    pub missing: Option<Missing>,
}

/// The lines of a selection that could no longer be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The older ones, which left the scrollback.
    Scrolled,
    /// Those the view didn't hold when the terminal ended.
    Ended,
    /// All that had text.
    All,
}

impl SelectedText {
    /// What `copy` took from a terminal that has `ended` or not.
    fn new(copy: CopyText, ended: bool) -> Self {
        let whole = copy.whole();
        let text = copy.into_text();
        let missing = (!whole).then(|| {
            if text.trim().is_empty() {
                Missing::All
            } else if ended {
                Missing::Ended
            } else {
                Missing::Scrolled
            }
        });
        Self { text, missing }
    }
}

/// Pending copies waiting for history rows, tracked independently per target
/// so a PRIMARY selection never cancels an explicit CLIPBOARD copy.
#[derive(Debug, Default)]
pub(crate) struct PendingCopies {
    clipboard: Option<CopyText>,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    primary: Option<PendingPrimary>,
    /// Asked for with [`TerminalView::selected_text`].
    asked: Option<PendingText>,
}

impl PendingCopies {
    /// The texts being copied.
    fn texts(&self) -> impl Iterator<Item = &CopyText> {
        let texts = self.clipboard.iter();
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let texts = texts.chain(self.primary.as_ref().map(|p| &p.text));
        texts.chain(self.asked.as_ref().map(|p| &p.text))
    }

    fn is_empty(&self) -> bool {
        self.texts().next().is_none()
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Clears state superseded when a new mouse selection starts.
    pub(crate) fn clear_for_new_selection(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            self.primary = None;
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.clipboard = None;
        }
    }

    /// The next missing line range to fetch from history.
    fn next_lines_left(&self) -> Option<Range<u64>> {
        self.texts().find_map(CopyText::lines_left)
    }

    /// Bounding range of all pending copy lines to keep pinned in cache.
    fn pinned_lines(&self) -> Option<Range<u64>> {
        (self.texts().filter_map(CopyText::lines_left))
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
    }

    /// Whether a copy to the clipboard or PRIMARY is waiting.
    fn copying(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if self.primary.is_some() {
            return true;
        }
        self.clipboard.is_some()
    }
}

/// Says where a ⌘-click on a link goes, for its hint, given whether
/// Shift inverts it: `None` for a link that doesn't open. Without one, a
/// view opens web and file URLs only.
pub type LinkRouter = Rc<dyn Fn(&Target, bool, &App) -> Option<SharedString>>;

/// The font a terminal paints with.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalFont {
    /// A monospaced family; its `m` sets the cell width.
    pub family: SharedString,
    /// Families tried, in order, for characters `family` lacks, before the
    /// system's own fallback.
    pub fallbacks: Vec<String>,
    pub size: Pixels,
    /// Line height as a multiple of `size`; never less than the font's
    /// ascent plus descent.
    pub line_height: f32,
}

impl Default for TerminalFont {
    fn default() -> Self {
        let font = chasm_config::TerminalFont::default();
        Self {
            family: chasm_ui::tokens::font::code_mono(),
            fallbacks: Vec::new(),
            size: gpui::px(font.size),
            line_height: font.line_height,
        }
    }
}

impl TerminalFont {
    /// The config's terminal font at the theme's terminal size: its first
    /// family, else the built-in one, with the rest as fallbacks.
    pub fn from_theme(cx: &App) -> Self {
        let font = chasm_ui::theme::terminal_font(cx);
        Self {
            family: font
                .family
                .first()
                .map_or_else(chasm_ui::tokens::font::code_mono, |f| f.clone().into()),
            fallbacks: font.family.iter().skip(1).cloned().collect(),
            size: gpui::px((font.size + chasm_ui::theme::terminal_offset(cx)).clamp(
                chasm_config::TerminalFont::MIN_SIZE,
                chasm_config::TerminalFont::MAX_SIZE,
            )),
            line_height: font.line_height,
        }
    }

    /// The font for a grapheme's style.
    pub fn font(&self, bold: bool, italic: bool) -> Font {
        Font {
            family: self.family.clone(),
            features: FontFeatures::disable_ligatures(),
            fallbacks: (!self.fallbacks.is_empty())
                .then(|| FontFallbacks::from_fonts(self.fallbacks.clone())),
            weight: if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }
}

/// A shaped grapheme.
#[derive(Clone)]
pub(crate) struct Shaped {
    pub layout: Arc<LineLayout>,
    /// Drawn by a fallback font, as an emoji or from the private use
    /// area, so it may not fit its cells.
    pub foreign: bool,
}

/// Where a view is and what it shows: a change in any of it repaints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    position: Position,
    size: (u16, u16),
    alt: bool,
    /// Rows of the live screen are on view.
    live: bool,
}

/// A terminal's screen, painted on a fixed cell grid.
pub struct TerminalView {
    /// `None` until the first screen arrives: only the background paints.
    pub(crate) screen: Option<Screen>,
    theme: TerminalTheme,
    font: TerminalFont,
    /// Space round the grid, painted by the view: see
    /// [`CellGeometry::padded`].
    padding: Edges<Rems>,
    focus_handle: FocusHandle,
    pub(crate) grid: Grid<Shaped>,
    /// The font `grid`'s shapes were made with.
    shaped_with: Option<TerminalFont>,
    pub(crate) geometry: Option<CellGeometry>,
    pub(crate) scroll: Scrollback,
    pub(crate) selection: Option<Selection>,
    pub(crate) pointer: Pointer,
    /// Pending copies waiting for history rows of the selection.
    pub(crate) copy: PendingCopies,
    /// What decided the rows the grid was last prepared from.
    prepared: Option<Slots>,
    /// Graphemes the last prepare shaped that no view had shaped.
    pub(crate) shaped: usize,
    /// Whether the program can take input: it hasn't exited and the
    /// connection hasn't failed. Otherwise the mouse stays local.
    pub(crate) takes_input: bool,
    /// Remote panes only accept input when the viewer is strictly `Ready`.
    pub(crate) remote_mode: bool,
    /// Whether the program has exited, after which no more rows come.
    exited: bool,
    /// The find bar's matches, highlighted.
    pub(crate) hits: Option<Hits>,
    pub(crate) link_router: Option<LinkRouter>,
}

/// A find's matches, as the shim numbered their lines, and the one the
/// find bar is at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hits {
    pub history_gen: u64,
    /// Oldest first.
    pub matches: Vec<FindMatch>,
    pub active: Option<usize>,
}

/// Cells to highlight on a displayed row: the row, its columns and whether
/// they are the active match's.
pub(crate) type FoundCells = (usize, Range<usize>, bool);

impl EventEmitter<ViewRequest> for TerminalView {}

impl TerminalView {
    pub fn new(screen: Screen, cx: &mut Context<Self>) -> Self {
        let mut view = Self::empty(cx);
        view.screen = Some(screen);
        view
    }

    /// A view with no screen yet.
    pub fn empty(cx: &mut Context<Self>) -> Self {
        Self {
            screen: None,
            theme: TerminalTheme::default(),
            font: TerminalFont::default(),
            padding: Edges::default(),
            focus_handle: cx.focus_handle(),
            grid: Grid::default(),
            shaped_with: None,
            geometry: None,
            scroll: Scrollback::default(),
            selection: None,
            pointer: Pointer::default(),
            link_router: None,
            copy: PendingCopies::default(),
            prepared: None,
            shaped: 0,
            takes_input: true,
            remote_mode: false,
            exited: false,
            hits: None,
        }
    }

    pub fn set_remote_mode(&mut self, remote: bool, cx: &mut Context<Self>) {
        if self.remote_mode != remote {
            self.remote_mode = remote;
            cx.notify();
        }
    }

    pub fn set_takes_input(&mut self, takes_input: bool, cx: &mut Context<Self>) {
        if self.takes_input != takes_input {
            self.takes_input = takes_input;
            if !takes_input {
                self.cancel_pointer(cx);
            }
            cx.notify();
        }
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    /// Applies a frame from the shim; on [`OutOfSync`] the screen is
    /// unchanged and the caller asks for a full frame.
    pub fn apply_frame(&mut self, frame: &Frame, cx: &mut Context<Self>) -> Result<(), OutOfSync> {
        match &mut self.screen {
            Some(screen) if !frame.full => {
                screen.apply(frame)?;
                self.shift_rows(frame.shift.as_slice());
                self.mark_screen_rows(frame.changed_rows().map(usize::from));
            }
            _ => {
                self.screen = Some(Screen::from_full(frame).ok_or(OutOfSync)?);
                self.grid.mark_all();
            }
        }
        self.sync_scroll(Vec::new(), true, cx);
        cx.notify();
        Ok(())
    }

    /// Takes the viewer's updates, bringing the screen up to date with
    /// only the rows that changed, and asks for the history rows the view
    /// needs. The view's screen must come from this viewer alone; it
    /// keeps the history pages.
    pub fn take_updates(&mut self, viewer: &Viewer, cx: &mut Context<Self>) -> Updates {
        let shown_before = self.shown();
        // Showing only history, the screen's rows aren't painted, but
        // its colours are.
        let colors_before = shown_before
            .is_some_and(|s| !s.live)
            .then(|| self.colors())
            .flatten();
        let mut updates = viewer.take_updates_into(&mut self.screen);
        if updates.damage != Damage::All {
            self.shift_rows(&updates.shifts);
        }
        match &updates.damage {
            Damage::None => {}
            Damage::Rows(rows) => self.mark_screen_rows(rows.iter().map(|r| usize::from(*r))),
            Damage::All => self.grid.mark_all(),
        }
        if !self.remote_mode {
            let takes_input = !matches!(updates.status, Status::Exited { .. } | Status::Failed(_));
            if takes_input != self.takes_input {
                self.takes_input = takes_input;
                if !takes_input {
                    self.cancel_pointer(cx);
                }
                cx.notify();
            }
        }
        self.exited = matches!(updates.status, Status::Exited { .. });
        let pages = std::mem::take(&mut updates.pages);
        self.sync_scroll(pages, updates.screen_changed, cx);
        // Scrolled back into history, output below the view changes
        // nothing painted. A history page alone can move the view.
        let shown = self.shown();
        let recolored = colors_before.is_some_and(|c| Some(c) != self.colors());
        if shown != shown_before
            || recolored
            || (updates.screen_changed && shown.is_some_and(|s| s.live))
        {
            cx.notify();
        }
        self.request_history(viewer);
        updates
    }

    /// Moves the prepared rows as `shifts` moved the screen's, while they
    /// are the live screen's rows.
    fn shift_rows(&mut self, shifts: &[RowShift]) {
        if !shifts.is_empty()
            && self.prepared == Some(Slots::Live)
            && self.scroll.position == Position::Live
        {
            self.grid.shift(shifts);
        }
    }

    /// Says rows of the live screen changed, marking the slots that show
    /// them. Slots other than those prepared may show other rows, so
    /// then all are marked.
    fn mark_screen_rows(&mut self, rows: impl Iterator<Item = usize>) {
        let Some(screen) = &self.screen else {
            return;
        };
        let scroll = &self.scroll;
        if self.prepared != Some(scroll.slots(screen)) {
            self.grid.mark_all();
            return;
        }
        (self.grid).mark_rows(rows.filter_map(|r| scroll.screen_slot(screen, r)));
    }

    /// What the view shows of the screen, beyond the rows' cells.
    fn shown(&self) -> Option<Shown> {
        let screen = self.screen.as_ref()?;
        Some(Shown {
            position: self.scroll.position,
            size: screen.size,
            alt: screen.alt_screen,
            live: self.scroll.shows_live(screen),
        })
    }

    /// The colours the program set: its default colours and palette.
    fn colors(&self) -> Option<(DefaultColors, BTreeMap<u8, Rgb>)> {
        let screen = self.screen.as_ref()?;
        Some((screen.default_colors, screen.palette.clone()))
    }

    /// Brings the scrollback, selection and pointer up to date with the
    /// screen, taking history `pages`.
    fn sync_scroll(&mut self, pages: Vec<HistoryPage>, changed: bool, cx: &mut Context<Self>) {
        let Some(screen) = &self.screen else {
            return;
        };
        // A copy holds the rows it has yet to take; a selection alone
        // holds none, its rows being fetched again to copy.
        let pin = self.copy.pinned_lines();
        let synced = self.scroll.sync(screen, pages, changed, pin);
        if self.exited {
            self.scroll.exited(screen);
        }
        if synced.renumbered {
            self.cancel_pointer(cx);
            if self.copy.copying() {
                cx.emit(ViewRequest::CopyMissing(Missing::All));
            }
            self.clear_selection();
            self.copy.clear();
        }
        if synced.rows_arrived || synced.renumbered {
            cx.notify();
        }
        // The rows the copy has taken go.
        if !self.copy.is_empty() {
            self.finish_copy(cx);
            if let Some(screen) = &self.screen {
                let pin = self.copy.pinned_lines();
                self.scroll.evict(screen, pin);
            }
        }
    }

    /// Asks `viewer` for the history rows the view is missing, if any.
    pub fn request_history(&mut self, viewer: &Viewer) {
        let Some(screen) = &self.screen else {
            return;
        };
        let must = self.copy.next_lines_left();
        self.scroll
            .request(screen, must, |from, count| viewer.get_rows(from, count));
    }

    /// Keeps the screen and where the view is, but lets go of what is
    /// held only to paint: prepared rows, shapes and, showing the live
    /// screen with no copy waiting, history rows. For a view its host
    /// stopped showing.
    pub fn park(&mut self) {
        self.grid.clear();
        self.shaped_with = None;
        if self.copy.is_empty() {
            self.scroll.trim();
        }
    }

    /// Shows the live screen again, as when the user types.
    pub fn follow_live(&mut self, cx: &mut Context<Self>) {
        if self.scroll.follow_live() {
            self.grid.mark_all();
            cx.notify();
        }
    }

    /// Whether the view shows the live screen rather than history.
    pub fn is_live(&self) -> bool {
        self.scroll.position == Position::Live
    }

    /// Copies the selection to the clipboard, once its rows are fetched.
    /// Lines that are gone are left out, which [`ViewRequest::CopyMissing`]
    /// tells of.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        self.copy_to(CopyTargets::CLIPBOARD, cx);
    }

    /// Copies the selection to `targets`, once its rows are fetched.
    pub(crate) fn copy_to(&mut self, targets: CopyTargets, cx: &mut Context<Self>) {
        if !targets.any() {
            return;
        }
        let Some(selection) = self.selection.clone().filter(|s| !s.is_empty()) else {
            return;
        };
        if targets.clipboard {
            self.copy.clipboard = Some(CopyText::new(selection.clone()));
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if targets.primary {
            let generation = chasm_editor::reserve_primary_generation(cx);
            self.copy.primary = Some(PendingPrimary {
                text: CopyText::new(selection),
                generation,
            });
        }
        if !self.finish_copy(cx) {
            cx.emit(ViewRequest::History);
        }
    }

    /// The selection's text as [`Self::copy`] copies it, once its rows are
    /// fetched; `None` when nothing is selected. The channel closes empty
    /// if the lines are renumbered first, or another text is asked for.
    pub fn selected_text(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<SelectedText>> {
        let selection = self.selection.clone().filter(|s| !s.is_empty())?;
        let (to, text) = async_channel::bounded(1);
        self.copy.asked = Some(PendingText {
            text: CopyText::new(selection),
            to,
        });
        if !self.finish_copy(cx) {
            cx.emit(ViewRequest::History);
        }
        Some(text)
    }

    /// Takes the rows each pending copy can, and writes it once it has all
    /// that are left: those the shim still has or, from a terminal that
    /// sends no more, those the view holds. Returns whether no pending
    /// copies remain.
    fn finish_copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(screen) = &self.screen else {
            self.copy.clear();
            return true;
        };
        let ended = !self.takes_input;
        let cols = usize::from(screen.size.0);
        let scroll = &self.scroll;
        let oldest = scroll.oldest(screen);
        let take = |copy: &mut CopyText| {
            let row = |line| scroll.row(screen, line).map(|(row, _)| row);
            copy.skip_gone(oldest);
            if ended {
                copy.finish(cols, row);
            }
            copy.advance(cols, row)
        };
        let clipboard = self.copy.clipboard.take_if(take);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let primary = self.copy.primary.take_if(|p| take(&mut p.text));
        let asked = self.copy.asked.take_if(|p| take(&mut p.text));
        if let Some(pending) = asked {
            let text = SelectedText::new(pending.text, ended);
            pending.to.try_send(text).ok();
        }
        // Both copies may be of one selection, whose loss is told once.
        let mut missing = None;
        if let Some(copy) = clipboard {
            let copied = SelectedText::new(copy, ended);
            if copied.missing != Some(Missing::All) {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.text));
            }
            missing = copied.missing;
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if let Some(pending) = primary {
            let copied = SelectedText::new(pending.text, ended);
            if copied.missing != Some(Missing::All) {
                chasm_editor::write_primary_text_if_current(cx, pending.generation, copied.text);
            }
            missing = missing.or(copied.missing);
        }
        if let Some(missing) = missing {
            cx.emit(ViewRequest::CopyMissing(missing));
        }
        self.copy.is_empty()
    }

    /// The primary line on the view's last row; past every line while it
    /// shows the alternate screen.
    pub(crate) fn bottom_line(&self) -> u64 {
        let Some(screen) = &self.screen else {
            return u64::MAX;
        };
        match self
            .scroll
            .line(screen, screen.rows.len().saturating_sub(1))
        {
            Some(LineId::Primary(n)) => n,
            _ => u64::MAX,
        }
    }

    /// Highlights `hits`, or nothing.
    pub fn set_hits(&mut self, hits: Option<Hits>, cx: &mut Context<Self>) {
        if self.hits != hits {
            self.hits = hits;
            cx.notify();
        }
    }

    /// Scrolls to show `m` unless it is on view already.
    pub fn reveal(&mut self, m: FindMatch, cx: &mut Context<Self>) {
        let Some(screen) = &self.screen else {
            return;
        };
        if self.scroll.reveal(screen, m.start_line, m.end_line) {
            self.grid.mark_all();
            cx.emit(ViewRequest::History);
            cx.notify();
        }
    }

    /// The highlighted cells on the first `rows` displayed rows, while the
    /// matches' line numbers are the screen's.
    pub(crate) fn found_cells(&self, rows: usize) -> Vec<FoundCells> {
        let mut out = Vec::new();
        let (Some(screen), Some(hits)) = (&self.screen, &self.hits) else {
            return out;
        };
        if screen.history_gen != Some(hits.history_gen) {
            return out;
        }
        let cols = usize::from(screen.size.0);
        for r in 0..rows {
            let Some(LineId::Primary(n)) = self.scroll.line(screen, r) else {
                continue;
            };
            let from = hits.matches.partition_point(|m| m.end_line < n);
            for (i, m) in hits.matches.iter().enumerate().skip(from) {
                if m.start_line > n {
                    break;
                }
                let start = if m.start_line == n {
                    usize::from(m.start_col)
                } else {
                    0
                };
                let end = if m.end_line == n {
                    usize::from(m.end_col)
                } else {
                    cols
                };
                let end = end.min(cols);
                if start < end {
                    out.push((r, start..end, hits.active == Some(i)));
                }
            }
        }
        out
    }

    /// Whether text is selected.
    pub fn has_selection(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// What is selected, to tell later whether it still is.
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref().filter(|s| !s.is_empty())
    }

    /// Lets go of the selection, unless it is no longer `selection`.
    pub fn deselect(&mut self, selection: &Selection, cx: &mut Context<Self>) {
        if self.selection.as_ref() == Some(selection) {
            self.clear_selection();
            self.grid.mark_all();
            cx.notify();
        }
    }

    /// Shows `text` on one row, selected, with older lines that left the
    /// scrollback if `lost`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn show_selected(&mut self, text: &str, lost: bool, cx: &mut Context<Self>) {
        use chasm_shim_protocol::{Cell, Color, Cursor, CursorShape, Width};
        let cell = |c: char| Cell {
            text: c.to_string().into(),
            width: Width::Single,
            fg: Color::fg(),
            bg: Color::bg(),
            underline: None,
            flags: 0,
            link: None,
        };
        let row = Row {
            wrapped: false,
            cells: text.chars().map(cell).collect(),
        };
        let first = 5;
        let cols = row.cells.len();
        let frame = Frame {
            stream_gen: 1,
            rev: 1,
            full: true,
            size: (cols as u16, 1),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
                blinking: false,
            },
            alt_screen: false,
            history_len: 0,
            rows: vec![(0, row)],
            palette: None,
            title: None,
            history_start: first,
            history_gen: Some(1),
            modes: None,
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
            shift: None,
            packed: None,
        };
        let _ = self.apply_frame(&frame, cx);
        let point = |line, col| SelectionPoint {
            line: LineId::Primary(line),
            col,
        };
        let start = if lost { first - 2 } else { first };
        self.selection = Some(Selection::between(point(start, 0), point(first, cols)));
        cx.notify();
    }

    /// Selects all the text of the screen shown: on the primary screen the
    /// scrollback too, down to the last row written or the cursor's.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(screen) = &self.screen else {
            return;
        };
        let written = (screen.rows.iter())
            .rposition(|row| !row.cells.iter().all(crate::selection::is_blank))
            .unwrap_or(0);
        let last = written.max(usize::from(screen.cursor.row));
        let (start, end) = if screen.alt_screen {
            (
                LineId::Alt(0),
                LineId::Alt(u16::try_from(last).unwrap_or(u16::MAX)),
            )
        } else {
            let top = screen.history_start + screen.history_len;
            // Once exited, the lines it had too, so that a copy tells that
            // they are gone.
            let oldest = if self.exited {
                screen.history_start
            } else {
                self.scroll.oldest(screen)
            };
            (LineId::Primary(oldest), LineId::Primary(top + last as u64))
        };
        let point = |line, col| SelectionPoint { line, col };
        let cols = usize::from(screen.size.0);
        self.selection = Some(Selection::between(point(start, 0), point(end, cols)));
        self.copy.clear_for_new_selection();
        self.grid.mark_all();
        cx.notify();
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection = None;
        self.copy.clear_for_new_selection();
    }

    /// A displayed row: its name, cells and link table.
    pub(crate) fn display_row(&self, r: usize) -> Option<(LineId, &Row, &Links)> {
        let screen = self.screen.as_ref()?;
        let line = self.scroll.line(screen, r)?;
        let (row, links) = self.scroll.row(screen, line)?;
        Some((line, row, links))
    }

    pub fn theme(&self) -> &TerminalTheme {
        &self.theme
    }

    /// The theme with the default colours the program changed.
    pub fn effective_theme(&self) -> TerminalTheme {
        let colors = self
            .screen
            .as_ref()
            .map(|s| s.default_colors)
            .unwrap_or_default();
        let mut theme = self.theme.clone();
        theme.foreground = colors.fg.unwrap_or(theme.foreground);
        theme.background = colors.bg.unwrap_or(theme.background);
        theme.cursor = colors.cursor.unwrap_or(theme.cursor);
        theme
    }

    /// Has `router` say which links open and where.
    pub fn set_link_router(&mut self, router: LinkRouter, cx: &mut Context<Self>) {
        self.link_router = Some(router);
        self.pointer.hover = None;
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn font(&self) -> &TerminalFont {
        &self.font
    }

    /// Sets the font; the next paint measures the cells again, which
    /// resizes the terminal's grid to fit.
    pub fn set_font(&mut self, font: TerminalFont, cx: &mut Context<Self>) {
        if self.font != font {
            self.font = font;
            cx.notify();
        }
    }

    /// Sets the least space round the grid; the cells' leftover space is
    /// shared between opposite edges on top of it.
    pub fn set_padding(&mut self, padding: Edges<Rems>, cx: &mut Context<Self>) {
        if self.padding != padding {
            self.padding = padding;
            cx.notify();
        }
    }

    /// Measures the grid for `bounds` and prepares the rows that changed.
    pub(crate) fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) -> CellGeometry {
        let rem = window.rem_size();
        let padding = &self.padding;
        let geometry = CellGeometry::padded(
            font_metrics(&self.font, window),
            bounds,
            Edges {
                top: padding.top.to_pixels(rem),
                right: padding.right.to_pixels(rem),
                bottom: padding.bottom.to_pixels(rem),
                left: padding.left.to_pixels(rem),
            },
            window.scale_factor(),
        );
        self.geometry = Some(geometry);
        if self.shaped_with.as_ref() != Some(&self.font) {
            self.grid.clear();
            self.shaped_with = Some(self.font.clone());
        }
        let Some(screen) = &self.screen else {
            return geometry;
        };
        // Slots show other lines or rows once these change: scrolled, or
        // history arrived or went. Live rows that move were shifted.
        let slots = self.scroll.slots(screen);
        if self.prepared != Some(slots) {
            self.grid.mark_all();
        }
        self.prepared = Some(slots);
        let scroll = &self.scroll;
        let row = |r: usize| {
            let line = scroll.line(screen, r);
            let row = line.and_then(|line| scroll.row(screen, line));
            (line, row.map_or(&BLANK, |(row, _)| row))
        };
        let cols = usize::from(screen.size.0);
        let text_system = window.text_system();
        let font = &self.font;
        let theme = self.effective_theme();
        let palette = &screen.palette;
        let mut shaped = 0;
        SHAPES.with_borrow_mut(|shapes| {
            let shapes = shapes.for_font(font);
            self.grid
                .sync_rows(screen.rows.len(), row, cols, palette, &theme, |key| {
                    shapes.get(key, |key, ascii| {
                        shaped += 1;
                        if let Some(i) = ascii_index(&key.text) {
                            let table = ascii.entry((key.bold, key.italic)).or_insert_with(|| {
                                shape_ascii(text_system, font, key.bold, key.italic)
                            });
                            if let Some(table) = table {
                                return table[i].clone();
                            }
                        }
                        shape(text_system, font, &key.text, key.bold, key.italic)
                    })
                })
        });
        self.shaped = shaped;
        geometry
    }

    /// Where the cells were last painted, for sizing the terminal to the
    /// view and hit-testing. `None` before the first paint.
    pub fn geometry(&self) -> Option<CellGeometry> {
        self.geometry
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window) && window.is_window_active();
        crate::pointer::pane_listeners(div(), &cx.entity())
            .track_focus(&self.focus_handle)
            .size_full()
            .child(TerminalElement::new(cx.entity(), focused))
    }
}

thread_local! {
    /// Graphemes shaped for any view, by font: a view opened later, or
    /// one that let go of its own while hidden, shapes only what no view
    /// has. Shaping happens on the main thread alone.
    static SHAPES: std::cell::RefCell<SharedShapes> = std::cell::RefCell::default();
}

/// Fonts whose shapes are kept; the least recently used goes first.
const SHAPED_FONTS: usize = 4;
/// Shapes a generation holds before it becomes the old one and the old
/// one is dropped: what any view still paints is soon in the new one.
const SHAPES_PER_GENERATION: usize = 4096;

/// Printable ASCII shaped at once for a style (bold, italic), or `None`
/// where the font doesn't draw it one glyph per character.
type AsciiTables = HashMap<(bool, bool), Option<Vec<Shaped>>>;

#[derive(Default)]
struct SharedShapes {
    /// The most recently used last.
    fonts: Vec<(TerminalFont, FontShapes)>,
}

impl SharedShapes {
    fn for_font(&mut self, font: &TerminalFont) -> &mut FontShapes {
        match self.fonts.iter().position(|(f, _)| f == font) {
            Some(i) => {
                let entry = self.fonts.remove(i);
                self.fonts.push(entry);
            }
            None => {
                if self.fonts.len() >= SHAPED_FONTS {
                    self.fonts.remove(0);
                }
                self.fonts.push((font.clone(), FontShapes::default()));
            }
        }
        &mut self.fonts.last_mut().expect("just pushed").1
    }
}

#[derive(Default)]
struct FontShapes {
    current: HashMap<ShapeKey, Shaped>,
    previous: HashMap<ShapeKey, Shaped>,
    ascii: AsciiTables,
}

impl FontShapes {
    /// `key`'s shape, made by `make` if no view has it.
    fn get(
        &mut self,
        key: &ShapeKey,
        make: impl FnOnce(&ShapeKey, &mut AsciiTables) -> Shaped,
    ) -> Shaped {
        if let Some(s) = self.current.get(key) {
            return s.clone();
        }
        let s = match self.previous.remove(key) {
            Some(s) => s,
            None => make(key, &mut self.ascii),
        };
        if self.current.len() >= SHAPES_PER_GENERATION {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key.clone(), s.clone());
        s
    }
}

/// The first and last printable ASCII characters: [`shape_ascii`]'s.
const ASCII: std::ops::RangeInclusive<u8> = b'!'..=b'~';

/// A grapheme's place in [`shape_ascii`]'s table.
fn ascii_index(text: &str) -> Option<usize> {
    match text.as_bytes() {
        [b] if ASCII.contains(b) => Some(usize::from(b - ASCII.start())),
        _ => None,
    }
}

/// Shapes one grapheme.
fn shape(
    text_system: &WindowTextSystem,
    font: &TerminalFont,
    text: &str,
    bold: bool,
    italic: bool,
) -> Shaped {
    let style = font.font(bold, italic);
    let primary = text_system.resolve_font(&style);
    let layout = text_system.layout_line(text, font.size, &[text_run(text, style)], None);
    // Private-use icons (Nerd Fonts) may overhang even in the primary
    // font.
    let foreign = text.chars().any(is_private_use)
        || layout
            .runs
            .iter()
            .any(|r| r.font_id != primary || r.glyphs.iter().any(|g| g.is_emoji));
    Shaped { layout, foreign }
}

/// Shapes every printable ASCII character of a style in one line, as
/// [`shape`] would one by one: laying out a line costs about as much for
/// one character as for all of them. Spaces part the characters, so no
/// pair kerns or forms a ligature. `None` unless the primary font draws
/// each with one glyph, left to right, all as wide: a monospaced font.
fn shape_ascii(
    text_system: &WindowTextSystem,
    font: &TerminalFont,
    bold: bool,
    italic: bool,
) -> Option<Vec<Shaped>> {
    let mut text = String::new();
    for c in ASCII.map(char::from) {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push(c);
    }
    let style = font.font(bold, italic);
    let primary = text_system.resolve_font(&style);
    let line = text_system.layout_line(&text, font.size, &[text_run(&text, style)], None);
    // By byte: each character's glyph, and where the space after it
    // starts.
    let mut glyphs: Vec<Option<ShapedGlyph>> = vec![None; ASCII.len()];
    let mut ends: Vec<Option<Pixels>> = vec![None; ASCII.len()];
    for run in &line.runs {
        if run.font_id != primary {
            return None;
        }
        for glyph in &run.glyphs {
            if glyph.is_emoji {
                return None;
            }
            let i = glyph.index / 2;
            if glyph.index % 2 == 1 {
                *ends.get_mut(i)? = Some(glyph.position.x);
                continue;
            }
            let slot = glyphs.get_mut(i)?;
            if slot.is_some() {
                return None;
            }
            *slot = Some(glyph.clone());
        }
    }
    let mut shaped = Vec::with_capacity(glyphs.len());
    let mut advance = None;
    for (i, glyph) in glyphs.into_iter().enumerate() {
        let glyph = glyph?;
        let end = if i + 1 == ASCII.len() {
            line.width
        } else {
            ends[i]?
        };
        let width = end - glyph.position.x;
        let first = *advance.get_or_insert(width);
        if width <= px(0.) || (width - first).abs() > px(0.01) {
            return None;
        }
        let layout = LineLayout {
            font_size: line.font_size,
            width,
            ascent: line.ascent,
            descent: line.descent,
            runs: vec![ShapedRun {
                font_id: primary,
                glyphs: vec![ShapedGlyph {
                    position: point(px(0.), glyph.position.y),
                    index: 0,
                    ..glyph
                }],
            }],
            len: 1,
        };
        shaped.push(Shaped {
            layout: Arc::new(layout),
            foreign: false,
        });
    }
    Some(shaped)
}

fn text_run(text: &str, font: Font) -> TextRun {
    TextRun {
        len: text.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}')
}

#[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
mod tests {
    use chasm_shim::frames::{ClientFrames, Snapshot};
    use chasm_shim::vt::Core;
    use chasm_shim_protocol::{Cell, Color, Features, Width};
    use gpui::{AppContext as _, TestAppContext};

    use super::*;
    use crate::selection::Mode;

    fn make_row(text: &str) -> Row {
        let mut cells: Vec<Cell> = text
            .chars()
            .map(|c| Cell {
                text: c.to_string().into(),
                width: Width::Single,
                fg: Color::fg(),
                bg: Color::bg(),
                underline: None,
                flags: 0,
                link: None,
            })
            .collect();
        cells.resize(
            20,
            Cell {
                text: " ".into(),
                width: Width::Single,
                fg: Color::fg(),
                bg: Color::bg(),
                underline: None,
                flags: 0,
                link: None,
            },
        );
        Row {
            wrapped: false,
            cells,
        }
    }

    fn view_with_scrollback(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<TerminalView>, u64, u64, Option<u64>) {
        let mut core = Core::new(20, 4);
        core.feed(
            b"line0\r\nline1\r\nline2\r\nline3\r\nline4\r\nline5",
            &mut Vec::new(),
        );
        let frame = ClientFrames::new(Features::EMPTY)
            .frame(&Snapshot::of(&mut core), || 1)
            .unwrap();
        let view = cx.new(|cx| {
            let mut view = TerminalView::empty(cx);
            view.apply_frame(&frame, cx).unwrap();
            view
        });
        let (first_live, evicted_before, history_gen) = view.read_with(cx, |v, _| {
            let screen = v.screen().unwrap();
            assert!(screen.history_len >= 2);
            (
                screen.history_start + screen.history_len,
                screen.history_start,
                screen.history_gen,
            )
        });
        (view, first_live, evicted_before, history_gen)
    }

    fn select_range(start_line: u64, end_line: u64, end_col: usize) -> Selection {
        let start = SelectionPoint {
            line: LineId::Primary(start_line),
            col: 0,
        };
        let end = SelectionPoint {
            line: LineId::Primary(end_line),
            col: end_col,
        };
        let mut sel = Selection::new(Mode::Cells, start, 0, 20, |_| None);
        sel.extend(end, end_col.saturating_sub(1), 20, |_| None);
        sel
    }

    #[gpui::test]
    fn select_all_copies_the_scrollback_and_the_screen(cx: &mut TestAppContext) {
        let (view, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        view.update(cx, |v, cx| {
            v.select_all(cx);
            assert!(v.has_selection());
            v.copy(cx);
        });
        assert_eq!(requests.try_recv().unwrap(), ViewRequest::History);
        let page = HistoryPage {
            from_abs_line: evicted_before,
            evicted_before,
            rows: (evicted_before..first_live)
                .map(|n| make_row(&format!("line{n}")))
                .collect(),
            history_gen,
            links: Vec::new(),
        };
        view.update(cx, |v, cx| v.sync_scroll(vec![page], false, cx));
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("line0\nline1\nline2\nline3\nline4\nline5")
        );
    }

    #[gpui::test]
    fn an_asked_for_text_waits_for_the_scrollback_and_leaves_the_clipboard(
        cx: &mut TestAppContext,
    ) {
        let (view, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        view.update(cx, |v, cx| assert!(v.selected_text(cx).is_none()));
        let text = view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 1, first_live, 5));
            let text = v.selected_text(cx).unwrap();
            // The text is of what was selected when it was asked for.
            v.clear_selection();
            text
        });
        assert_eq!(requests.try_recv().unwrap(), ViewRequest::History);
        assert!(text.try_recv().is_err());
        let page = |rows: &[&str]| HistoryPage {
            from_abs_line: first_live - 1,
            evicted_before,
            rows: rows.iter().map(|t| make_row(t)).collect(),
            history_gen,
            links: Vec::new(),
        };
        view.update(cx, |v, cx| v.sync_scroll(vec![page(&["hist1"])], false, cx));
        let whole = |text: &str| SelectedText {
            text: text.into(),
            missing: None,
        };
        assert_eq!(text.try_recv().unwrap(), whole("hist1\nline2"));
        assert!(cx.read_from_clipboard().is_none());

        // One whose rows are renumbered is given up, which its asker sees.
        let text = view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 2, first_live, 5));
            let text = v.selected_text(cx).unwrap();
            v.copy.clear();
            text
        });
        assert!(text.is_closed());
    }

    #[gpui::test]
    fn an_ended_terminal_gives_the_rows_it_holds(cx: &mut TestAppContext) {
        let (view, first_live, ..) = view_with_scrollback(cx);
        let text = view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 2, first_live, 5));
            let text = v.selected_text(cx).unwrap();
            assert!(text.try_recv().is_err());
            end(v, cx);
            text
        });
        let held = SelectedText {
            text: "line2".into(),
            missing: Some(Missing::Ended),
        };
        assert_eq!(text.try_recv().unwrap(), held);
    }

    /// Takes the terminal's exit, as [`TerminalView::take_updates`] does.
    fn end(view: &mut TerminalView, cx: &mut Context<TerminalView>) {
        view.takes_input = false;
        view.exited = true;
        view.sync_scroll(Vec::new(), false, cx);
    }

    fn set_clipboard(cx: &mut TestAppContext, text: &str) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    }

    fn clipboard(cx: &mut TestAppContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    /// What copies said they lack since last asked.
    fn missing(next: impl FnMut() -> Option<ViewRequest>) -> Vec<Missing> {
        std::iter::from_fn(next)
            .filter_map(|request| match request {
                ViewRequest::CopyMissing(missing) => Some(missing),
                _ => None,
            })
            .collect()
    }

    /// Whether the terminal ends before the copy or while it waits.
    #[gpui::test]
    fn a_copy_from_an_ended_terminal_takes_the_rows_it_holds(cx: &mut TestAppContext) {
        for ends_first in [true, false] {
            let (view, first_live, ..) = view_with_scrollback(cx);
            let mut requests = cx.events(&view);
            set_clipboard(cx, "before");
            view.update(cx, |v, cx| {
                v.selection = Some(select_range(first_live - 2, first_live, 5));
                if ends_first {
                    end(v, cx);
                    v.copy(cx);
                } else {
                    v.copy(cx);
                    end(v, cx);
                }
                assert!(v.copy.is_empty());
            });
            assert_eq!(clipboard(cx).as_deref(), Some("line2"));
            assert_eq!(missing(|| requests.try_recv().ok()), [Missing::Ended]);
        }
    }

    #[gpui::test]
    fn select_all_in_an_ended_terminal_tells_of_the_lines_it_had(cx: &mut TestAppContext) {
        let (view, ..) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        view.update(cx, |v, cx| {
            end(v, cx);
            v.select_all(cx);
            v.copy(cx);
        });
        assert_eq!(clipboard(cx).as_deref(), Some("line2\nline3\nline4\nline5"));
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::Ended]);
    }

    #[gpui::test]
    fn a_copy_with_nothing_left_says_so_and_leaves_the_clipboard(cx: &mut TestAppContext) {
        let (view, first_live, ..) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        set_clipboard(cx, "before");
        view.update(cx, |v, cx| {
            end(v, cx);
            v.selection = Some(select_range(first_live - 2, first_live - 1, 5));
            v.copy_to(CopyTargets::selection(true), cx);
        });
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        // Once, though it was for PRIMARY too where there is one.
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::All]);
    }

    #[gpui::test]
    fn a_selection_outlives_its_lines_leaving_the_scrollback(cx: &mut TestAppContext) {
        let (view, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        let last = first_live - 1;
        let page = |oldest: u64, rows: Vec<Row>| HistoryPage {
            from_abs_line: last,
            evicted_before: oldest,
            rows,
            history_gen,
            links: Vec::new(),
        };
        view.update(cx, |v, cx| {
            v.selection = Some(select_range(evicted_before, first_live, 5));
            v.copy(cx);
            // The first lines go while the copy waits for them.
            v.sync_scroll(vec![page(last, vec![make_row("line1")])], false, cx);
        });
        assert_eq!(clipboard(cx).as_deref(), Some("line1\nline2"));
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::Scrolled]);

        // The selection is there to copy again, until none of it is left.
        view.update(cx, |v, cx| v.copy(cx));
        assert_eq!(clipboard(cx).as_deref(), Some("line1\nline2"));
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::Scrolled]);
        set_clipboard(cx, "before");
        view.update(cx, |v, cx| {
            v.selection = Some(select_range(evicted_before, last, 5));
            v.sync_scroll(vec![page(first_live, Vec::new())], false, cx);
            assert!(v.has_selection());
            v.copy(cx);
        });
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::All]);
    }

    #[gpui::test]
    fn a_waiting_copy_whose_lines_are_renumbered_says_so(cx: &mut TestAppContext) {
        let (view, first_live, ..) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        set_clipboard(cx, "before");
        let mut core = Core::new(30, 4);
        core.feed(b"resized", &mut Vec::new());
        let frame = ClientFrames::new(Features::EMPTY)
            .frame(&Snapshot::of(&mut core), || 1)
            .unwrap();
        view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 1, first_live, 5));
            v.copy(cx);
            v.apply_frame(&frame, cx).unwrap();
            assert!(!v.has_selection());
        });
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        assert_eq!(missing(|| requests.try_recv().ok()), [Missing::All]);
    }

    #[gpui::test]
    fn async_scrollback_keeps_clipboard_and_primary_independent(cx: &mut TestAppContext) {
        let (view, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        let mut requests = cx.events(&view);
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("clipboard-kept".into()));
        });

        // PRIMARY-only scrollback copy never clobbers CLIPBOARD.
        view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 1, first_live, 5));
            v.copy_to(CopyTargets::selection(false), cx);
        });
        assert_eq!(requests.try_recv().unwrap(), ViewRequest::History);
        let page = HistoryPage {
            from_abs_line: first_live - 1,
            evicted_before,
            rows: vec![make_row("hist1")],
            history_gen,
            links: Vec::new(),
        };
        view.update(cx, |v, cx| v.sync_scroll(vec![page], false, cx));
        assert_eq!(
            cx.update(|cx| chasm_editor::read_primary_text(cx))
                .as_deref(),
            Some("hist1\nline2")
        );
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("clipboard-kept")
        );

        // Explicit CLIPBOARD copy of selection A, then Shift-click extend to selection B (PRIMARY only)
        // before history arrives: both targets receive their own selection.
        let (view2, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        view2.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 1, first_live, 5));
            v.copy(cx);
            v.selection = Some(select_range(first_live - 2, first_live, 5));
            v.copy_to(CopyTargets::selection(false), cx);
        });
        let page = HistoryPage {
            from_abs_line: first_live - 2,
            evicted_before,
            rows: vec![make_row("hist0"), make_row("hist1")],
            history_gen,
            links: Vec::new(),
        };
        view2.update(cx, |v, cx| v.sync_scroll(vec![page], false, cx));
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("hist1\nline2")
        );
        assert_eq!(
            cx.update(|cx| chasm_editor::read_primary_text(cx))
                .as_deref(),
            Some("hist0\nhist1\nline2")
        );
    }

    #[gpui::test]
    fn delayed_scrollback_primary_copy_does_not_clobber_newer_selection(cx: &mut TestAppContext) {
        let (view, first_live, evicted_before, history_gen) = view_with_scrollback(cx);
        view.update(cx, |v, cx| {
            v.selection = Some(select_range(first_live - 1, first_live, 5));
            v.copy_to(CopyTargets::selection(false), cx);
        });

        // A newer PRIMARY selection occurs elsewhere in Chasm before history arrives.
        cx.update(|cx| chasm_editor::write_primary_text(cx, "newer-selection"));

        let page = HistoryPage {
            from_abs_line: first_live - 1,
            evicted_before,
            rows: vec![make_row("stale-hist")],
            history_gen,
            links: Vec::new(),
        };
        view.update(cx, |v, cx| v.sync_scroll(vec![page], false, cx));
        assert_eq!(
            cx.update(|cx| chasm_editor::read_primary_text(cx))
                .as_deref(),
            Some("newer-selection")
        );
    }
}
