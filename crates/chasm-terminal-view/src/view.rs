//! [`TerminalView`]: an entity holding a terminal's screen and painting it.

use std::sync::Arc;

use chasm_client::terminal::{Damage, HistoryPage, Status, Updates, Viewer};
use chasm_shim_protocol::{Frame, InputEvent, OutOfSync, Row, Screen};
use gpui::{
    Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, FontFallbacks,
    FontFeatures, FontStyle, FontWeight, Hsla, InteractiveElement, IntoElement, LineLayout,
    ParentElement, Pixels, Render, SharedString, Styled, TextRun, Window, div,
};

use crate::element::{TerminalElement, font_metrics};
use crate::geometry::CellGeometry;
use crate::grid::Grid;
use crate::pointer::Pointer;
use crate::selection::Selection;
use crate::theme::TerminalTheme;
use crate::viewport::{LineId, Links, Position, Scrollback};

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
}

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
        Self {
            family: chasm_ui::tokens::font::mono(),
            fallbacks: Vec::new(),
            size: chasm_ui::tokens::text::S12,
            line_height: chasm_ui::tokens::text::LINE_HEIGHT,
        }
    }
}

impl TerminalFont {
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

/// A terminal's screen, painted on a fixed cell grid.
pub struct TerminalView {
    /// `None` until the first screen arrives: only the background paints.
    pub(crate) screen: Option<Screen>,
    theme: TerminalTheme,
    font: TerminalFont,
    focus_handle: FocusHandle,
    pub(crate) grid: Grid<Shaped>,
    /// The font `grid`'s shapes were made with.
    shaped_with: Option<TerminalFont>,
    geometry: Option<CellGeometry>,
    pub(crate) scroll: Scrollback,
    pub(crate) selection: Option<Selection>,
    pub(crate) pointer: Pointer,
    /// A copy waits for history rows of the selection.
    copy_pending: bool,
    /// Whether the grid was last prepared from the live screen.
    prepared_live: bool,
    /// Whether the program can take input: it hasn't exited and the
    /// connection hasn't failed. Otherwise the mouse stays local.
    pub(crate) takes_input: bool,
}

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
            focus_handle: cx.focus_handle(),
            grid: Grid::default(),
            shaped_with: None,
            geometry: None,
            scroll: Scrollback::default(),
            selection: None,
            pointer: Pointer::default(),
            copy_pending: false,
            prepared_live: true,
            takes_input: true,
        }
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    pub fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = Some(screen);
        self.grid.mark_all();
        self.sync_scroll(Vec::new(), true, cx);
        cx.notify();
    }

    /// Applies a frame from the shim; on [`OutOfSync`] the screen is
    /// unchanged and the caller asks for a full frame.
    pub fn apply_frame(&mut self, frame: &Frame, cx: &mut Context<Self>) -> Result<(), OutOfSync> {
        match &mut self.screen {
            Some(screen) if !frame.full => {
                screen.apply(frame)?;
                self.grid
                    .mark_rows(frame.rows.iter().map(|(i, _)| usize::from(*i)));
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
        let mut updates = viewer.take_updates_into(&mut self.screen);
        match &updates.damage {
            Damage::None => {}
            Damage::Rows(rows) => self.grid.mark_rows(rows.iter().map(|r| usize::from(*r))),
            Damage::All => self.grid.mark_all(),
        }
        let takes_input = !matches!(updates.status, Status::Exited { .. } | Status::Failed(_));
        if takes_input != self.takes_input {
            self.takes_input = takes_input;
            if !takes_input {
                self.cancel_pointer(cx);
            }
            cx.notify();
        }
        let pages = std::mem::take(&mut updates.pages);
        self.sync_scroll(pages, updates.screen_changed, cx);
        if updates.screen_changed {
            cx.notify();
        }
        self.request_history(viewer);
        updates
    }

    /// Brings the scrollback, selection and pointer up to date with the
    /// screen, taking history `pages`.
    fn sync_scroll(&mut self, pages: Vec<HistoryPage>, changed: bool, cx: &mut Context<Self>) {
        let Some(screen) = &self.screen else {
            return;
        };
        let pin = self.selection.as_ref().and_then(Selection::primary_lines);
        let synced = self.scroll.sync(screen, pages, changed, pin);
        // A selection starting on a row the shim no longer has can't be
        // copied.
        let gone = self
            .selection
            .as_ref()
            .is_some_and(|s| !self.scroll.exists(screen, s.start.line));
        if synced.renumbered {
            self.cancel_pointer(cx);
        }
        if synced.renumbered || gone {
            self.clear_selection();
        }
        if synced.rows_arrived || synced.renumbered || gone {
            cx.notify();
        }
        if self.copy_pending {
            self.finish_copy(cx);
        }
    }

    /// Asks `viewer` for the history rows the view is missing, if any.
    pub fn request_history(&mut self, viewer: &Viewer) {
        let Some(screen) = &self.screen else {
            return;
        };
        let must = self
            .copy_pending
            .then(|| self.selection.as_ref().and_then(Selection::primary_lines))
            .flatten();
        self.scroll
            .request(screen, must, |from, count| viewer.get_rows(from, count));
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
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if self.selection.as_ref().is_none_or(Selection::is_empty) {
            return;
        }
        self.copy_pending = true;
        if !self.finish_copy(cx) {
            cx.emit(ViewRequest::History);
        }
    }

    /// Writes a pending copy if every row is here. Returns whether done.
    fn finish_copy(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(screen), Some(selection)) = (&self.screen, &self.selection) else {
            self.copy_pending = false;
            return true;
        };
        let cols = usize::from(screen.size.0);
        let rows = |line| self.scroll.row(screen, line).map(|(row, _)| row);
        let Some(text) = selection.text(cols, rows) else {
            return false;
        };
        self.copy_pending = false;
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection = None;
        self.copy_pending = false;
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

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn font(&self) -> &TerminalFont {
        &self.font
    }

    pub fn set_font(&mut self, font: TerminalFont, cx: &mut Context<Self>) {
        self.font = font;
        cx.notify();
    }

    /// Measures the grid for `bounds` and prepares the rows that changed.
    pub(crate) fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) -> CellGeometry {
        let geometry = CellGeometry::new(
            font_metrics(&self.font, window),
            bounds,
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
        let live = self.scroll.position == Position::Live;
        if !live || !self.prepared_live {
            self.grid.mark_all();
        }
        self.prepared_live = live;
        let rows: Vec<&Row> = (0..screen.rows.len())
            .map(|r| {
                self.scroll
                    .line(screen, r)
                    .and_then(|line| self.scroll.row(screen, line))
                    .map_or(&BLANK, |(row, _)| row)
            })
            .collect();
        let cols = usize::from(screen.size.0);
        let text_system = window.text_system();
        let font = &self.font;
        let theme = self.effective_theme();
        let palette = &screen.palette;
        self.grid.sync_rows(&rows, cols, palette, &theme, |key| {
            let style = font.font(key.bold, key.italic);
            let primary = text_system.resolve_font(&style);
            let run = TextRun {
                len: key.text.len(),
                font: style,
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let layout = text_system.layout_line(&key.text, font.size, &[run], None);
            // Private-use icons (Nerd Fonts) may overhang even in the
            // primary font.
            let foreign = key.text.chars().any(is_private_use)
                || layout
                    .runs
                    .iter()
                    .any(|r| r.font_id != primary || r.glyphs.iter().any(|g| g.is_emoji));
            Shaped { layout, foreign }
        });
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

fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}')
}
