//! Local text selection: by cells, words or lines, across soft wraps and
//! into scrollback.
//!
//! Endpoints are column boundaries on named rows ([`LineId`]), so a
//! selection stays on its text while output scrolls it into history. A
//! wide grapheme is selected whole when either of its cells is. Copied
//! text has a newline only where a line ended, not at a soft wrap, and no
//! padding blanks at the end of a line.

use std::ops::Range;

use chasm_shim_protocol::{Cell, Row, Width};

use crate::viewport::LineId;

/// A column boundary on a row: before column `col`, `0..=cols`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: LineId,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cells,
    Words,
    Lines,
}

/// Characters that end a word besides blanks, as in common terminals.
const SEPARATORS: &str = ",│`|:\"'()[]{}<>";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    mode: Mode,
    /// What the gesture started on: a point, a word or a line.
    anchor: (Point, Point),
    pub start: Point,
    pub end: Point,
}

impl Selection {
    /// A selection starting at boundary `at`, on cell `cell` of the same
    /// row. `rows` gives the rows around it, for words and lines.
    pub fn new<'a>(
        mode: Mode,
        at: Point,
        cell: usize,
        cols: usize,
        rows: impl Fn(LineId) -> Option<&'a Row>,
    ) -> Self {
        let anchor = range_at(mode, at, cell, cols, &rows);
        Self {
            mode,
            anchor,
            start: anchor.0,
            end: anchor.1,
        }
    }

    /// A selection of the cells from `start` to `end`.
    pub fn between(start: Point, end: Point) -> Self {
        Self {
            mode: Mode::Cells,
            anchor: (start, end),
            start,
            end,
        }
    }

    /// Extends the selection from its anchor to boundary `at`, on cell
    /// `cell`. A point on the other screen is ignored.
    pub fn extend<'a>(
        &mut self,
        at: Point,
        cell: usize,
        cols: usize,
        rows: impl Fn(LineId) -> Option<&'a Row>,
    ) {
        if !at.line.same_screen(self.anchor.0.line) {
            return;
        }
        let head = range_at(self.mode, at, cell, cols, &rows);
        self.start = self.anchor.0.min(head.0);
        self.end = self.anchor.1.max(head.1);
    }

    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// The cells selected on `line`, whole graphemes, as `col..end`.
    pub fn cells_on(&self, line: LineId, row: &Row, cols: usize) -> Option<Range<usize>> {
        if self.is_empty() || line < self.start.line || line > self.end.line {
            return None;
        }
        let mut c0 = if line == self.start.line {
            self.start.col
        } else {
            0
        };
        let mut c1 = if line == self.end.line {
            self.end.col
        } else {
            cols
        };
        let width = |c: usize| row.cells.get(c).map(|cell| cell.width);
        if c0 > 0 && width(c0) == Some(Width::Spacer) {
            c0 -= 1;
        }
        if c1 < cols && width(c1) == Some(Width::Spacer) {
            c1 += 1;
        }
        (c0 < c1.min(cols)).then_some(c0..c1.min(cols))
    }

    /// The selected text, or `None` when a row isn't available.
    #[cfg(test)]
    pub fn text<'a>(
        &self,
        cols: usize,
        rows: impl Fn(LineId) -> Option<&'a Row>,
    ) -> Option<String> {
        let mut copy = CopyText::new(self.clone());
        copy.advance(cols, rows).then(|| copy.into_text())
    }

    /// Appends the text of `line` to `out`, with the newline that ends it
    /// when it isn't the last.
    fn line_text(&self, line: LineId, row: &Row, cols: usize, out: &mut String) {
        let last = line == self.end.line;
        if let Some(cells) = self.cells_on(line, row, cols) {
            let mut text = String::new();
            for c in cells.clone() {
                match row.cells.get(c) {
                    Some(cell)
                        if cell.width == Width::Spacer
                            || cell.flags & Cell::FLAG_WRAP_PADDING != 0 => {}
                    Some(cell) if !cell.text.is_empty() => text.push_str(&cell.text),
                    _ => text.push(' '),
                }
            }
            let soft_wrap = row.wrapped && !last;
            let rest_blank = row.cells.iter().skip(cells.end).all(is_blank);
            if !soft_wrap && rest_blank {
                text.truncate(text.trim_end_matches(' ').len());
            }
            out.push_str(&text);
        }
        if !last && !row.wrapped {
            out.push('\n');
        }
    }
}

/// The text of a selection, built a line at a time as its rows become
/// available, so the rows already copied needn't stay around.
#[derive(Debug)]
pub struct CopyText {
    selection: Selection,
    /// The first line not yet copied; `None` once all are.
    next: Option<LineId>,
    text: String,
    /// Whether no line was left out.
    whole: bool,
}

impl CopyText {
    pub fn new(selection: Selection) -> Self {
        let next = (!selection.is_empty()).then_some(selection.start.line);
        Self {
            selection,
            next,
            text: String::new(),
            whole: true,
        }
    }

    /// Leaves out the primary lines before `oldest`, which are gone, with
    /// the text copied before them: lines on both sides of a gap would read
    /// as one text.
    pub fn skip_gone(&mut self, oldest: u64) {
        let Some(left) = self.lines_left().filter(|left| left.start < oldest) else {
            return;
        };
        self.whole = false;
        self.text.clear();
        self.next = (oldest < left.end).then_some(LineId::Primary(oldest));
    }

    /// The primary lines still to copy.
    pub fn lines_left(&self) -> Option<Range<u64>> {
        match (self.next?, self.selection.end.line) {
            (LineId::Primary(a), LineId::Primary(b)) => Some(a..b + 1),
            _ => None,
        }
    }

    /// Copies lines while `rows` has them. Returns whether every line is
    /// copied.
    pub fn advance<'a>(&mut self, cols: usize, rows: impl Fn(LineId) -> Option<&'a Row>) -> bool {
        while let Some(line) = self.next {
            let Some(row) = rows(line) else {
                return false;
            };
            self.selection.line_text(line, row, cols, &mut self.text);
            self.next = (line != self.selection.end.line)
                .then(|| line.next())
                .flatten();
        }
        true
    }

    /// Copies the lines `rows` has when no more will come: the last of them
    /// that follow one another.
    pub fn finish<'a>(&mut self, cols: usize, rows: impl Fn(LineId) -> Option<&'a Row>) {
        while !self.advance(cols, &rows) {
            self.whole = false;
            while let Some(line) = self.next.filter(|line| rows(*line).is_none()) {
                self.next = (line != self.selection.end.line)
                    .then(|| line.next())
                    .flatten();
            }
            // Lines on both sides of a gap would read as one text.
            if self.next.is_some() {
                self.text.clear();
            }
        }
    }

    /// Whether the text has every line of the selection, once copied.
    pub fn whole(&self) -> bool {
        self.whole
    }

    /// The text, once [`CopyText::advance`] returned true.
    pub fn into_text(self) -> String {
        self.text
    }
}

pub(crate) fn is_blank(cell: &Cell) -> bool {
    cell.width != Width::Spacer && cell.text.trim().is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Separator,
    Word,
}

fn class(cell: &Cell) -> Class {
    let text = cell.text.as_str();
    if text.trim().is_empty() {
        Class::Blank
    } else if text.chars().count() == 1 && SEPARATORS.contains(text) {
        Class::Separator
    } else {
        Class::Word
    }
}

/// What a gesture at `at` (on cell `cell`) covers in `mode`.
fn range_at<'a>(
    mode: Mode,
    at: Point,
    cell: usize,
    cols: usize,
    rows: &impl Fn(LineId) -> Option<&'a Row>,
) -> (Point, Point) {
    match mode {
        Mode::Cells => (at, at),
        Mode::Words => word_at(at.line, cell, cols, rows),
        Mode::Lines => {
            let mut first = at.line;
            while let Some(prev) = first.prev()
                && rows(prev).is_some_and(|r| r.wrapped)
            {
                first = prev;
            }
            let mut last = at.line;
            while rows(last).is_some_and(|r| r.wrapped)
                && let Some(next) = last.next()
                && rows(next).is_some()
            {
                last = next;
            }
            (
                Point {
                    line: first,
                    col: 0,
                },
                Point {
                    line: last,
                    col: cols,
                },
            )
        }
    }
}

/// The word, run of blanks or separator under a cell, across soft wraps.
fn word_at<'a>(
    line: LineId,
    col: usize,
    cols: usize,
    rows: &impl Fn(LineId) -> Option<&'a Row>,
) -> (Point, Point) {
    let cell_at = |line: LineId, col: usize| -> Option<&'a Cell> {
        let row = rows(line)?;
        let mut c = col;
        // A spacer belongs to the wide grapheme before it.
        while c > 0 && row.cells.get(c).is_some_and(|x| x.width == Width::Spacer) {
            c -= 1;
        }
        row.cells.get(c)
    };
    let fallback = (Point { line, col }, Point { line, col: col + 1 });
    let Some(origin) = cell_at(line, col) else {
        return fallback;
    };
    let kind = class(origin);
    if kind == Class::Separator {
        let mut end = col + 1;
        if rows(line).is_some_and(|r| r.cells.get(end).is_some_and(|c| c.width == Width::Spacer)) {
            end += 1;
        }
        return (Point { line, col }, Point { line, col: end });
    }
    let same = |line: LineId, col: usize| cell_at(line, col).is_some_and(|c| class(c) == kind);
    // The cell left empty at the end of a row a wide grapheme wrapped from.
    let padding = |line: LineId, col: usize| {
        rows(line)
            .and_then(|r| r.cells.get(col))
            .is_some_and(|c| c.flags & Cell::FLAG_WRAP_PADDING != 0)
    };
    // Backwards: to the previous cell, or the end of a row wrapping into
    // this one.
    let mut start = (line, col);
    loop {
        let prev = if start.1 > 0 {
            Some((start.0, start.1 - 1))
        } else {
            start
                .0
                .prev()
                .filter(|&p| rows(p).is_some_and(|r| r.wrapped))
                .map(|p| (p, cols - 1))
                .map(|(p, c)| {
                    (
                        p,
                        if padding(p, c) {
                            c.saturating_sub(1)
                        } else {
                            c
                        },
                    )
                })
        };
        match prev {
            Some((l, c)) if same(l, c) => start = (l, c),
            _ => break,
        }
    }
    let mut end = (line, col);
    loop {
        let next = if end.1 + 1 < cols && !padding(end.0, end.1 + 1) {
            Some((end.0, end.1 + 1))
        } else if rows(end.0).is_some_and(|r| r.wrapped) {
            end.0.next().map(|n| (n, 0))
        } else {
            None
        };
        match next {
            Some((l, c)) if same(l, c) => end = (l, c),
            _ => break,
        }
    }
    (
        Point {
            line: start.0,
            col: start.1,
        },
        Point {
            line: end.0,
            col: end.1 + 1,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chasm_shim_protocol::Color;

    use super::*;

    fn cell(text: &str, width: Width) -> Cell {
        Cell {
            text: text.into(),
            width,
            fg: Color::fg(),
            bg: Color::bg(),
            underline: None,
            flags: 0,
            link: None,
        }
    }

    /// A row of `cols` cells: `中` is wide, padded with blanks.
    fn row(text: &str, wrapped: bool, cols: usize) -> Row {
        let mut cells = Vec::new();
        for c in text.chars() {
            if c == '中' {
                cells.push(cell("中", Width::Wide));
                cells.push(cell("", Width::Spacer));
            } else {
                cells.push(cell(&c.to_string(), Width::Single));
            }
        }
        cells.resize(cols, cell(" ", Width::Single));
        Row { wrapped, cells }
    }

    fn lines(rows: &[(&str, bool)]) -> BTreeMap<LineId, Row> {
        rows.iter()
            .enumerate()
            .map(|(i, (t, w))| (LineId::Primary(100 + i as u64), row(t, *w, 8)))
            .collect()
    }

    fn p(line: u64, col: usize) -> Point {
        Point {
            line: LineId::Primary(line),
            col,
        }
    }

    #[test]
    fn soft_wraps_copy_without_a_newline_and_hard_breaks_with_one() {
        let rows = lines(&[("echo abc", true), ("def", false), ("next", false)]);
        let get = |l| rows.get(&l);
        let mut sel = Selection::new(Mode::Cells, p(100, 5), 5, 8, get);
        sel.extend(p(102, 2), 2, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "abcdef\nne");
        // Padding at the end of a line isn't copied; a partial end keeps
        // the spaces chosen inside the text.
        sel.extend(p(101, 8), 7, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "abcdef");
        // A row that isn't loaded yet makes the text unavailable.
        sel.extend(p(103, 1), 1, 8, get);
        assert_eq!(sel.text(8, get), None);
    }

    #[test]
    fn wide_graphemes_are_selected_whole() {
        let rows = lines(&[("a中b", false)]);
        let get = |l| rows.get(&l);
        // From the middle of the wide glyph (its spacer) to after `b`.
        let mut sel = Selection::new(Mode::Cells, p(100, 2), 2, 8, get);
        sel.extend(p(100, 4), 3, 8, get);
        assert_eq!(
            sel.cells_on(LineId::Primary(100), &rows[&LineId::Primary(100)], 8),
            Some(1..4)
        );
        assert_eq!(sel.text(8, get).unwrap(), "中b");
        // Ending in the middle of it takes it too.
        let mut sel = Selection::new(Mode::Cells, p(100, 0), 0, 8, get);
        sel.extend(p(100, 2), 2, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "a中");
    }

    #[test]
    fn padding_before_a_wrapped_wide_grapheme_is_not_copied() {
        let mut rows = lines(&[("abcdefg", true), ("中x", false)]);
        let first = rows.get_mut(&LineId::Primary(100)).unwrap();
        first.cells[7].flags = Cell::FLAG_WRAP_PADDING;
        let get = |l| rows.get(&l);
        let mut sel = Selection::new(Mode::Cells, p(100, 5), 5, 8, get);
        sel.extend(p(101, 3), 3, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "fg中x");
    }

    #[test]
    fn a_word_runs_on_past_the_padding_before_a_wrapped_wide_grapheme() {
        let mut rows = lines(&[("ab cdef", true), ("中x y", false)]);
        rows.get_mut(&LineId::Primary(100)).unwrap().cells[7].flags = Cell::FLAG_WRAP_PADDING;
        let get = |l| rows.get(&l);
        for (at, col) in [(p(100, 4), 4), (p(101, 0), 0), (p(101, 2), 2)] {
            let sel = Selection::new(Mode::Words, at, col, 8, get);
            assert_eq!(sel.text(8, get).unwrap(), "cdef中x", "from {at:?}");
        }
    }

    #[test]
    fn copy_takes_rows_as_they_come_and_lets_earlier_ones_go() {
        let mut rows = lines(&[
            ("one", false),
            ("twotwotw", true),
            ("three", false),
            ("four", false),
        ]);
        let all = rows.clone();
        let get = |l| all.get(&l);
        let mut sel = Selection::new(Mode::Cells, p(100, 1), 1, 8, get);
        sel.extend(p(103, 2), 2, 8, get);
        let mut copy = CopyText::new(sel);
        assert_eq!(copy.lines_left(), Some(100..104));
        // Only the first two rows are here.
        rows.retain(|l, _| *l < LineId::Primary(102));
        assert!(!copy.advance(8, |l| rows.get(&l)));
        assert_eq!(copy.lines_left(), Some(102..104));
        // They are let go; the rest arrives.
        rows = all.clone();
        rows.retain(|l, _| *l >= LineId::Primary(102));
        assert!(copy.advance(8, |l| rows.get(&l)));
        assert_eq!(copy.lines_left(), None);
        assert_eq!(copy.into_text(), "ne\ntwotwotwthree\nfo");
    }

    #[test]
    fn lines_gone_before_or_during_a_copy_are_left_out() {
        let rows = lines(&[("one", false), ("two", false), ("three", false)]);
        let get = |l| rows.get(&l);
        let all = Selection::between(p(100, 0), p(102, 8));
        let mut copy = CopyText::new(all.clone());
        copy.skip_gone(100);
        assert!(copy.whole());
        // `one` was copied; `two` goes before it is.
        assert!(!copy.advance(8, |l| get(l).filter(|_| l == LineId::Primary(100))));
        copy.skip_gone(102);
        assert!(copy.advance(8, get));
        assert!(!copy.whole());
        assert_eq!(copy.into_text(), "three");

        let mut copy = CopyText::new(all);
        copy.skip_gone(103);
        assert!(copy.advance(8, get));
        assert!(!copy.whole());
        assert_eq!(copy.into_text(), "");
    }

    #[test]
    fn words_and_lines_follow_soft_wraps() {
        let rows = lines(&[("x foobar", true), ("baz(1) y", false), ("z", false)]);
        let get = |l| rows.get(&l);
        let sel = Selection::new(Mode::Words, p(100, 4), 4, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "foobarbaz");
        let sel = Selection::new(Mode::Words, p(101, 3), 3, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "(");
        let mut sel = Selection::new(Mode::Lines, p(101, 1), 1, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "x foobarbaz(1) y");
        sel.extend(p(102, 0), 0, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "x foobarbaz(1) y\nz");
        // Dragging back above the anchor keeps the anchor line.
        let mut sel = Selection::new(Mode::Words, p(101, 7), 7, 8, get);
        sel.extend(p(101, 0), 0, 8, get);
        assert_eq!(sel.text(8, get).unwrap(), "foobarbaz(1) y");
    }
}
