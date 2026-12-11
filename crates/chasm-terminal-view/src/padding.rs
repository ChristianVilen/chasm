//! What colours the padding round a terminal's grid, after Ghostty's
//! `window-padding-color`.
//!
//! The padding is the terminal's background, which is the program's own
//! when it set one (OSC 11). Extending, each edge's padding takes the
//! background of the cells beside it: the space left and right of a row
//! takes its first and last cells' backgrounds, and the space above the
//! first row and below the last, those rows' backgrounds column by column.
//! `extend` leaves the space above or below a row the terminal's
//! background unless the whole row has one background that isn't the
//! terminal's and no powerline glyph, so prompts, status lines and text on
//! the terminal's background don't spread into it. Only the edge cells of
//! the prepared rows are read.

use chasm_config::PaddingColor;
use gpui::Hsla;

use crate::grid::{PreparedRow, Span};

/// What to paint over the terminal's background in the padding.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PaddingFill {
    /// The first row's backgrounds, stretched over the space above it.
    pub top: Vec<Span>,
    /// The last row's backgrounds, stretched over the space below it.
    pub bottom: Vec<Span>,
    /// Beside each row, its first and last cells' backgrounds; `None` for
    /// the terminal's.
    pub sides: Vec<(Option<Hsla>, Option<Hsla>)>,
}

/// The padding of `rows`, `cols` cells wide.
pub(crate) fn fill<S>(mode: PaddingColor, rows: &[PreparedRow<S>], cols: usize) -> PaddingFill {
    if mode == PaddingColor::Background || cols == 0 {
        return PaddingFill::default();
    }
    let vertical = |row: Option<&PreparedRow<S>>| match row {
        Some(row) if mode == PaddingColor::ExtendAlways || uniform(row, cols) => {
            row.backgrounds.clone()
        }
        _ => Vec::new(),
    };
    PaddingFill {
        top: vertical(rows.first()),
        bottom: vertical(rows.last()),
        sides: rows
            .iter()
            .map(|row| {
                let first = row.backgrounds.first().filter(|s| s.col == 0);
                let last = row.backgrounds.last().filter(|s| s.col + s.cols >= cols);
                (first.map(|s| s.color), last.map(|s| s.color))
            })
            .collect(),
    }
}

/// Whether `row`'s background may spread above or below it under
/// `extend`: one colour across every cell, not the terminal's, and no
/// powerline glyph.
fn uniform<S>(row: &PreparedRow<S>, cols: usize) -> bool {
    !row.powerline && matches!(row.backgrounds.as_slice(), [s] if s.col == 0 && s.cols >= cols)
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::{
        Cell, Color, Cursor, CursorShape, DefaultColors, Frame, Rgb, Row, Screen, Width,
    };

    use super::*;
    use crate::grid::Grid;
    use crate::theme::{TerminalTheme, hsla};

    const COLS: u16 = 4;
    const BLUE: Rgb = Rgb {
        r: 0x1a,
        g: 0x1b,
        b: 0x25,
    };
    const RED: Rgb = Rgb {
        r: 0x80,
        g: 0,
        b: 0,
    };

    fn cell(text: &str, bg: Option<Rgb>) -> Cell {
        Cell {
            text: text.into(),
            width: Width::Single,
            fg: Color::fg(),
            bg: bg.map_or(Color::bg(), Color::Rgb),
            underline: None,
            flags: 0,
            link: None,
        }
    }

    /// A row of `COLS` cells: `text`'s characters, padded with spaces, on
    /// the backgrounds `bg` gives each column.
    fn row(text: &str, bg: impl Fn(usize) -> Option<Rgb>) -> Row {
        let chars: Vec<char> = text.chars().collect();
        Row {
            wrapped: false,
            cells: (0..usize::from(COLS))
                .map(|c| cell(&chars.get(c).unwrap_or(&' ').to_string(), bg(c)))
                .collect(),
        }
    }

    fn on(color: Rgb) -> impl Fn(usize) -> Option<Rgb> {
        move |_| Some(color)
    }

    /// The padding of a screen of `rows`, the program's background `bg`
    /// (OSC 11) over the theme's.
    fn padding(mode: PaddingColor, rows: Vec<Row>, bg: Option<Rgb>) -> (PaddingFill, Hsla) {
        let frame = Frame {
            stream_gen: 1,
            rev: 1,
            full: true,
            size: (COLS, rows.len() as u16),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
                blinking: false,
            },
            alt_screen: true,
            history_len: 0,
            rows: (0..).zip(rows).collect(),
            palette: None,
            title: None,
            history_start: 0,
            history_gen: None,
            modes: None,
            palette_resets: Vec::new(),
            default_colors: Some(DefaultColors {
                bg,
                ..DefaultColors::default()
            }),
            links: Vec::new(),
            shift: None,
            packed: None,
        };
        let screen = Screen::from_full(&frame).unwrap();
        // The view's theme with the program's default colours.
        let mut theme = TerminalTheme::default();
        theme.background = screen.default_colors.bg.unwrap_or(theme.background);
        let mut grid = Grid::<u32>::default();
        grid.sync(&screen, 0, &theme, |_| 0);
        let fill = fill(mode, grid.rows(), usize::from(COLS));
        (fill, hsla(theme.background))
    }

    fn whole(color: Rgb) -> Vec<Span> {
        vec![Span {
            col: 0,
            cols: usize::from(COLS),
            color: hsla(color),
        }]
    }

    #[test]
    fn uniform_edge_rows_extend_into_every_edge() {
        let rows = vec![row("", on(BLUE)), row("text", on(BLUE)), row(":", on(BLUE))];
        let (fill, _) = padding(PaddingColor::Extend, rows, None);
        assert_eq!(fill.top, whole(BLUE));
        assert_eq!(fill.bottom, whole(BLUE));
        assert_eq!(fill.sides, vec![(Some(hsla(BLUE)), Some(hsla(BLUE))); 3]);
    }

    #[test]
    fn mixed_or_default_edge_rows_keep_the_background_above_and_below() {
        let status = |c: usize| Some(if c < 2 { RED } else { BLUE });
        let prompt = |c: usize| (c == 0).then_some(RED);
        let rows = vec![row("tabs", status), row("", on(BLUE)), row("$", prompt)];
        let (fill, _) = padding(PaddingColor::Extend, rows.clone(), None);
        assert!(fill.top.is_empty() && fill.bottom.is_empty());
        // The sides still take each row's edge cells, the terminal's
        // background where they have it.
        assert_eq!(
            fill.sides,
            [
                (Some(hsla(RED)), Some(hsla(BLUE))),
                (Some(hsla(BLUE)), Some(hsla(BLUE))),
                (Some(hsla(RED)), None),
            ]
        );
        // `extend-always` stretches them column by column regardless.
        let (always, _) = padding(PaddingColor::ExtendAlways, rows, None);
        let cols = |spans: &[Span]| spans.iter().map(|s| (s.col, s.cols)).collect::<Vec<_>>();
        assert_eq!(cols(&always.top), [(0, 2), (2, 2)]);
        assert_eq!(cols(&always.bottom), [(0, 1)]);
    }

    #[test]
    fn a_powerline_glyph_keeps_its_row_from_extending() {
        let rows = vec![row("a\u{e0b0}", on(BLUE)), row("", on(BLUE))];
        let (fill, _) = padding(PaddingColor::Extend, rows, None);
        assert!(fill.top.is_empty());
        assert_eq!(fill.bottom, whole(BLUE));
    }

    #[test]
    fn background_mode_paints_only_the_background() {
        let rows = vec![row("", on(BLUE))];
        let (fill, _) = padding(PaddingColor::Background, rows, None);
        assert_eq!(fill, PaddingFill::default());
    }

    #[test]
    fn the_programs_background_is_the_padding_and_counts_as_the_default() {
        // OSC 11: the padding is the program's background, and cells on
        // it, set or not, are on the terminal's background.
        let rows = vec![row("", on(BLUE)), row("", |_| None)];
        let (fill, background) = padding(PaddingColor::Extend, rows.clone(), Some(BLUE));
        assert_eq!(background, hsla(BLUE));
        assert_eq!(fill.top, []);
        assert_eq!(fill.sides, [(None, None); 2]);
        // Reset (OSC 111): the theme's again, and those cells stand out.
        let (fill, background) = padding(PaddingColor::Extend, rows, None);
        assert_eq!(background, hsla(TerminalTheme::default().background));
        assert_eq!(fill.top, whole(BLUE));
    }
}
