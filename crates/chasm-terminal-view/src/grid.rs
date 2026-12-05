//! What to paint for each row of a [`Screen`], kept between frames.
//!
//! A row is prepared again only when its cells, the theme or the palette
//! change. Rows the owner marks as changed are the only ones compared, so
//! a frame that moves only the cursor touches no row. Preparing a row shapes only graphemes not shaped before: shapes
//! are cached by grapheme and font style, not by colour or position, so a
//! grapheme seen anywhere on the grid is never shaped twice.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use compact_str::CompactString;
#[cfg(test)]
use chasm_shim_protocol::Screen;
use chasm_shim_protocol::{Cell, Rgb, Row, Width};
use gpui::Hsla;

use crate::theme::{DIM, TerminalTheme, hsla, mix};

/// Shapes kept before the cache starts over. Prepared rows hold their own
/// references, so clearing it never reshapes a row that hasn't changed.
const MAX_SHAPES: usize = 4096;

/// What a grapheme is shaped by: its text and font style.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShapeKey {
    pub text: CompactString,
    pub bold: bool,
    pub italic: bool,
}

/// Columns `col..col + cols` of a row in one colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub col: usize,
    pub cols: usize,
    pub color: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineKind {
    Single,
    Double,
    Curl,
    Dotted,
    Dashed,
}

/// A shaped grapheme and the cells it occupies.
#[derive(Clone, Debug)]
pub struct Glyph<S> {
    pub col: usize,
    /// 2 for a wide grapheme followed by its spacer, else 1.
    pub cols: usize,
    pub color: Hsla,
    pub shape: S,
}

#[derive(Clone, Debug)]
pub struct PreparedRow<S> {
    source: Row,
    /// Cells whose background isn't the theme's, merged left to right.
    pub backgrounds: Vec<Span>,
    /// In column order.
    pub glyphs: Vec<Glyph<S>>,
    pub underlines: Vec<(UnderlineKind, Span)>,
    pub strikes: Vec<Span>,
}

/// What a [`Grid::sync`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub rows_prepared: usize,
    pub shaped: usize,
}

/// The prepared rows of one screen. `S` is a shaped grapheme.
pub struct Grid<S> {
    rows: Vec<PreparedRow<S>>,
    shapes: HashMap<ShapeKey, S>,
    /// What the prepared rows were resolved with.
    colors: Option<(TerminalTheme, BTreeMap<u8, Rgb>, usize)>,
    /// Rows that may have changed since the last sync; `None` for any.
    dirty: Option<BTreeSet<usize>>,
}

impl<S> Default for Grid<S> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            shapes: HashMap::new(),
            colors: None,
            dirty: None,
        }
    }
}

impl<S: Clone> Grid<S> {
    pub fn rows(&self) -> &[PreparedRow<S>] {
        &self.rows
    }

    /// Forgets every shape and prepared row, for a font change.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Says rows of the screen may have changed.
    pub fn mark_rows(&mut self, rows: impl IntoIterator<Item = usize>) {
        if let Some(dirty) = &mut self.dirty {
            dirty.extend(rows);
        }
    }

    /// Says any row of the screen may have changed.
    pub fn mark_all(&mut self) {
        self.dirty = None;
    }

    /// [`sync_rows`](Self::sync_rows) for a screen's rows.
    #[cfg(test)]
    pub fn sync(
        &mut self,
        screen: &Screen,
        theme: &TerminalTheme,
        shape: impl FnMut(&ShapeKey) -> S,
    ) -> SyncStats {
        let rows: Vec<&Row> = screen.rows.iter().collect();
        let cols = usize::from(screen.size.0);
        self.sync_rows(&rows, cols, &screen.palette, theme, shape)
    }

    /// Prepares the displayed rows that changed since the last sync,
    /// among those marked, shaping graphemes with `shape`.
    pub fn sync_rows(
        &mut self,
        rows: &[&Row],
        cols: usize,
        palette: &BTreeMap<u8, Rgb>,
        theme: &TerminalTheme,
        mut shape: impl FnMut(&ShapeKey) -> S,
    ) -> SyncStats {
        let colors_changed = self
            .colors
            .as_ref()
            .is_none_or(|(t, p, c)| t != theme || p != palette || *c != cols);
        if colors_changed {
            self.colors = Some((theme.clone(), palette.clone(), cols));
            self.rows.clear();
        }
        self.rows.truncate(rows.len());
        let dirty = self
            .dirty
            .replace(BTreeSet::new())
            .filter(|_| self.rows.len() == rows.len());
        let mut stats = SyncStats::default();
        let mut shaped = 0;
        let mut shape = |key: ShapeKey| {
            if let Some(s) = self.shapes.get(&key) {
                return s.clone();
            }
            if self.shapes.len() >= MAX_SHAPES {
                self.shapes.clear();
            }
            shaped += 1;
            let s = shape(&key);
            self.shapes.insert(key, s.clone());
            s
        };
        for (i, &row) in rows.iter().enumerate() {
            let unmarked = dirty.as_ref().is_some_and(|d| !d.contains(&i));
            if unmarked || self.rows.get(i).is_some_and(|p| p.source == *row) {
                continue;
            }
            let prepared = prepare(row, cols, theme, palette, &mut shape);
            stats.rows_prepared += 1;
            if i < self.rows.len() {
                self.rows[i] = prepared;
            } else {
                self.rows.push(prepared);
            }
        }
        stats.shaped = shaped;
        stats
    }
}

fn prepare<S>(
    row: &Row,
    cols: usize,
    theme: &TerminalTheme,
    palette: &BTreeMap<u8, Rgb>,
    shape: &mut impl FnMut(ShapeKey) -> S,
) -> PreparedRow<S> {
    let mut out = PreparedRow {
        source: row.clone(),
        backgrounds: Vec::new(),
        glyphs: Vec::new(),
        underlines: Vec::new(),
        strikes: Vec::new(),
    };
    let blank = Cell {
        text: CompactString::const_new(" "),
        width: Width::Single,
        fg: chasm_shim_protocol::Color::fg(),
        bg: chasm_shim_protocol::Color::bg(),
        underline: None,
        flags: 0,
        link: None,
    };
    for col in 0..cols {
        let cell = row.cells.get(col).unwrap_or(&blank);
        let has = |flag: u16| cell.flags & flag != 0;
        let (fg, bg) = cell_colors(cell, theme, palette);
        if bg != theme.background {
            push_span(&mut out.backgrounds, col, hsla(bg));
        }
        if has(Cell::FLAG_HIDDEN) {
            continue;
        }
        let fg = hsla(fg);
        let text = cell.text.as_str();
        if cell.width != Width::Spacer && !text.trim().is_empty() {
            let wide = cell.width == Width::Wide
                && col + 1 < cols
                && row
                    .cells
                    .get(col + 1)
                    .is_some_and(|c| c.width == Width::Spacer);
            out.glyphs.push(Glyph {
                col,
                cols: if wide { 2 } else { 1 },
                color: fg,
                shape: shape(ShapeKey {
                    text: cell.text.clone(),
                    bold: has(Cell::FLAG_BOLD),
                    italic: has(Cell::FLAG_ITALIC),
                }),
            });
        }
        if let Some(kind) = underline_kind(cell.flags) {
            let color = cell
                .underline
                .map_or(fg, |c| hsla(theme.resolve(c, palette)));
            match out.underlines.last_mut() {
                Some((k, span))
                    if *k == kind && span.color == color && span.col + span.cols == col =>
                {
                    span.cols += 1;
                }
                _ => out.underlines.push((
                    kind,
                    Span {
                        col,
                        cols: 1,
                        color,
                    },
                )),
            }
        }
        if has(Cell::FLAG_STRIKEOUT) {
            push_span(&mut out.strikes, col, fg);
        }
    }
    out
}

/// The foreground and background `cell` is painted with.
pub fn cell_colors(cell: &Cell, theme: &TerminalTheme, palette: &BTreeMap<u8, Rgb>) -> (Rgb, Rgb) {
    let mut fg = theme.resolve(cell.fg, palette);
    let mut bg = theme.resolve(cell.bg, palette);
    if cell.flags & Cell::FLAG_INVERSE != 0 {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.flags & Cell::FLAG_DIM != 0 {
        fg = mix(bg, fg, DIM);
    }
    (fg, bg)
}

fn push_span(spans: &mut Vec<Span>, col: usize, color: Hsla) {
    match spans.last_mut() {
        Some(span) if span.color == color && span.col + span.cols == col => span.cols += 1,
        _ => spans.push(Span {
            col,
            cols: 1,
            color,
        }),
    }
}

/// The underline a cell's flags ask for. The terminal sets at most one;
/// a curl wins if several are set.
fn underline_kind(flags: u16) -> Option<UnderlineKind> {
    [
        (Cell::FLAG_UNDERCURL, UnderlineKind::Curl),
        (Cell::FLAG_DOUBLE_UNDERLINE, UnderlineKind::Double),
        (Cell::FLAG_DOTTED_UNDERLINE, UnderlineKind::Dotted),
        (Cell::FLAG_DASHED_UNDERLINE, UnderlineKind::Dashed),
        (Cell::FLAG_UNDERLINE, UnderlineKind::Single),
    ]
    .into_iter()
    .find(|(flag, _)| flags & flag != 0)
    .map(|(_, kind)| kind)
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::{Color, Cursor, CursorShape, Frame};

    use super::*;

    fn cell(text: &str) -> Cell {
        Cell {
            text: text.into(),
            width: Width::Single,
            fg: Color::fg(),
            bg: Color::bg(),
            underline: None,
            flags: 0,
            link: None,
        }
    }

    fn row(text: &str) -> Row {
        Row {
            wrapped: false,
            cells: text.chars().map(|c| cell(&c.to_string())).collect(),
        }
    }

    fn frame(rev: u64, full: bool, rows: Vec<(u16, Row)>) -> Frame {
        Frame {
            stream_gen: 1,
            rev,
            full,
            size: (8, 3),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
            },
            alt_screen: false,
            history_len: 0,
            rows,
            palette: None,
            title: None,
            history_start: 0,
            history_gen: None,
            modes: None,
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
        }
    }

    /// Syncs, recording the graphemes shaped.
    fn sync(grid: &mut Grid<u32>, screen: &Screen) -> (SyncStats, Vec<String>) {
        let mut shaped = Vec::new();
        let stats = grid.sync(screen, &TerminalTheme::default(), |key| {
            shaped.push(key.text.to_string());
            0
        });
        (stats, shaped)
    }

    #[test]
    fn changing_one_row_prepares_and_shapes_only_that_row() {
        let mut screen = Screen::from_full(&frame(
            1,
            true,
            vec![(0, row("abc")), (1, row("def")), (2, row("ghi"))],
        ))
        .unwrap();
        let mut grid = Grid::default();
        let (stats, _) = sync(&mut grid, &screen);
        assert_eq!(
            stats,
            SyncStats {
                rows_prepared: 3,
                shaped: 9
            }
        );

        // A delta changing row 1 to one new and two known graphemes, with
        // rows 1 and 2 marked.
        screen
            .apply(&frame(2, false, vec![(1, row("dXa"))]))
            .unwrap();
        grid.mark_rows([1, 2]);
        let (stats, shaped) = sync(&mut grid, &screen);
        assert_eq!(
            stats,
            SyncStats {
                rows_prepared: 1,
                shaped: 1
            }
        );
        assert_eq!(shaped, ["X"]);

        // A cursor-only delta prepares nothing.
        let mut moved = frame(3, false, Vec::new());
        moved.cursor.col = 2;
        screen.apply(&moved).unwrap();
        assert_eq!(sync(&mut grid, &screen).0, SyncStats::default());

        // A changed row that isn't marked is left as it was, until any row
        // may have changed.
        screen
            .apply(&frame(4, false, vec![(0, row("abX"))]))
            .unwrap();
        assert_eq!(sync(&mut grid, &screen).0, SyncStats::default());
        grid.mark_all();
        assert_eq!(
            sync(&mut grid, &screen).0,
            SyncStats {
                rows_prepared: 1,
                shaped: 0
            }
        );

        // A palette change recolours every row without shaping.
        let mut recolored = frame(5, false, Vec::new());
        recolored.palette = Some(vec![(1, Rgb { r: 1, g: 2, b: 3 })]);
        screen.apply(&recolored).unwrap();
        assert_eq!(
            sync(&mut grid, &screen).0,
            SyncStats {
                rows_prepared: 3,
                shaped: 0
            }
        );
    }

    #[test]
    fn styles_are_shaped_separately_and_colours_are_not() {
        let mut bold = cell("a");
        bold.flags = Cell::FLAG_BOLD;
        let mut red = cell("a");
        red.fg = Color::Indexed(1);
        let screen = Screen::from_full(&frame(
            1,
            true,
            vec![(
                0,
                Row {
                    wrapped: false,
                    cells: vec![cell("a"), red, bold],
                },
            )],
        ))
        .unwrap();
        let (stats, _) = sync(&mut Grid::default(), &screen);
        assert_eq!(stats.shaped, 2);
    }

    #[test]
    fn wide_graphemes_span_their_spacer_and_decorations_cover_it() {
        let mut wide = cell("中");
        wide.width = Width::Wide;
        wide.flags = Cell::FLAG_UNDERCURL;
        wide.underline = Some(Color::Indexed(1));
        wide.bg = Color::Indexed(4);
        let mut spacer = wide.clone();
        spacer.text = CompactString::default();
        spacer.width = Width::Spacer;
        let screen = Screen::from_full(&frame(
            1,
            true,
            vec![(
                0,
                Row {
                    wrapped: false,
                    cells: vec![wide, spacer, cell("x")],
                },
            )],
        ))
        .unwrap();
        let mut grid = Grid::default();
        sync(&mut grid, &screen);
        let row = &grid.rows()[0];
        let cols: Vec<_> = row.glyphs.iter().map(|g| (g.col, g.cols)).collect();
        assert_eq!(cols, [(0, 2), (2, 1)]);
        assert_eq!(row.backgrounds.len(), 1);
        assert_eq!((row.backgrounds[0].col, row.backgrounds[0].cols), (0, 2));
        let theme = TerminalTheme::default();
        assert_eq!(row.underlines.len(), 1);
        let (kind, span) = row.underlines[0];
        assert_eq!((kind, span.col, span.cols), (UnderlineKind::Curl, 0, 2));
        assert_eq!(span.color, hsla(theme.ansi[1]));
    }

    #[test]
    fn inverse_swaps_and_hidden_keeps_only_the_background() {
        let mut inverse = cell("i");
        inverse.flags = Cell::FLAG_INVERSE;
        let mut hidden = cell("h");
        hidden.flags = Cell::FLAG_HIDDEN | Cell::FLAG_UNDERLINE;
        hidden.bg = Color::Indexed(2);
        let screen = Screen::from_full(&frame(
            1,
            true,
            vec![(
                0,
                Row {
                    wrapped: false,
                    cells: vec![inverse, hidden],
                },
            )],
        ))
        .unwrap();
        let mut grid = Grid::default();
        sync(&mut grid, &screen);
        let theme = TerminalTheme::default();
        let row = &grid.rows()[0];
        assert_eq!(row.glyphs.len(), 1);
        assert_eq!(row.glyphs[0].color, hsla(theme.background));
        let bgs: Vec<_> = row.backgrounds.iter().map(|s| s.color).collect();
        assert_eq!(bgs, [hsla(theme.foreground), hsla(theme.ansi[2])]);
        assert!(row.underlines.is_empty());
    }
}
