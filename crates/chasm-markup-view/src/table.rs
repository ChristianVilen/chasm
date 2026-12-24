//! How a table too wide for the body is laid out: columns sized by what
//! they hold, a wider table on request, and a card per row where the
//! columns are too narrow to read prose in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::Pixels;

/// The widths a surface gives its bodies' tables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// The body's width.
    pub column: Pixels,
    /// The widest a table may get, centred on the body.
    pub pane: Pixels,
}

/// What the user chose for one table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// Cards or the table, where the user switched.
    pub cards: Option<bool>,
    /// Widened past the body.
    pub wide: bool,
}

/// A table of a surface: its body's id, hashed, and its place among the
/// tables of that body.
pub type Key = (u64, usize);

/// A surface's tables: the room they have and what the user chose for
/// each. The surface keeps it, so a choice outlives the table's elements.
#[derive(Clone, Default)]
pub struct Tables(Rc<Shared>);

#[derive(Default)]
struct Shared {
    room: Cell<Option<Room>>,
    choices: RefCell<HashMap<Key, Choice>>,
}

impl Tables {
    /// Says what room the bodies rendered from now on have. Without any,
    /// tables share the body's width as plain grids.
    pub fn set_room(&self, room: Option<Room>) {
        self.0.room.set(room);
    }

    pub fn room(&self) -> Option<Room> {
        self.0.room.get()
    }

    pub fn choice(&self, key: Key) -> Choice {
        (self.0.choices.borrow().get(&key).copied()).unwrap_or_default()
    }

    pub fn choose(&self, key: Key, choice: Choice) {
        let mut choices = self.0.choices.borrow_mut();
        if choice == Choice::default() {
            choices.remove(&key);
        } else {
            choices.insert(key, choice);
        }
    }
}

/// How a piece of a cell's text is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Plain,
    Strong,
    Code,
}

/// A run of a cell's text in one face.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Piece {
    pub text: String,
    pub face: Face,
}

/// The longest line of a cell in a table at the body's width, in
/// characters, and in one widened or with room to spare.
const MEASURE: f32 = 64.;
/// The least a column of long words narrows to before the table scrolls
/// sideways, in characters.
const FLOOR: f32 = 8.;
/// A column never claims more than this for its longest word, in
/// characters.
const WORD: f32 = 26.;
/// How much room widening must gain to be offered.
const GAIN: f32 = 40.;
/// The lines of its tallest cell past which a table of prose gives way to
/// its cards: its columns are then too narrow to read.
const TALL: f32 = 14.;

/// A cell's text, measured.
struct Text {
    /// Each forced line's words: the space before each, and its width.
    lines: Vec<Vec<(f32, f32)>>,
}

impl Text {
    fn line_widths(&self) -> impl Iterator<Item = f32> + '_ {
        (self.lines.iter()).map(|line| line.iter().map(|(space, word)| space + word).sum())
    }

    fn widest(&self) -> f32 {
        self.line_widths().fold(0., f32::max)
    }

    fn total(&self) -> f32 {
        self.line_widths().sum()
    }

    fn word(&self) -> f32 {
        (self.lines.iter().flatten())
            .map(|(_, word)| *word)
            .fold(0., f32::max)
    }

    /// How many lines the cell takes at `width`, as a fraction so that
    /// widening always helps.
    fn height(&self, width: f32) -> f32 {
        self.line_widths().map(|l| (l / width).max(1.)).sum()
    }

    /// The lines the cell wraps to at `width`.
    fn wrapped(&self, width: f32) -> f32 {
        let width = width.max(1.);
        let mut lines = 0.;
        for line in &self.lines {
            lines += 1.;
            let mut x = 0.;
            for (space, word) in line {
                if x > 0. && x + space + word > width {
                    lines += 1.;
                    x = 0.;
                }
                x += if x > 0. { space + word } else { *word };
                // A word longer than the line breaks inside.
                while x > width {
                    lines += 1.;
                    x -= width;
                }
            }
        }
        lines
    }
}

/// The sizes of a table's parts that its text's layout depends on.
#[derive(Clone, Copy, Debug)]
pub struct Sizes {
    /// A cell's horizontal padding.
    pub pad: f32,
    /// An average character of prose.
    pub ch: f32,
    /// The padding on each side of a piece of code.
    pub chip: f32,
}

/// How a table that doesn't fit the body unwrapped is laid out.
#[derive(Debug, PartialEq)]
pub struct Plan {
    /// Each column's text width at the body's width.
    pub widths: Vec<f32>,
    /// The table's width with those.
    pub outer: f32,
    /// The same for the table widened, where that gains room.
    pub wide: Option<(Vec<f32>, f32)>,
    /// Whether its cells hold prose, which reads as cards too.
    pub stackable: bool,
    /// Whether it shows as cards unless the user says otherwise.
    pub cards: bool,
}

/// What a table's text needs.
pub struct Metrics {
    /// Header first, then the body rows.
    rows: Vec<Vec<Text>>,
    columns: usize,
    sizes: Sizes,
    /// The latest plan and the room it is for: a table is planned once,
    /// not in every frame that draws it.
    planned: RefCell<Option<(Room, Option<Rc<Plan>>)>>,
}

impl Metrics {
    /// The measure of `rows`, the header first, of `columns` cells each,
    /// with `width` giving a word's width in its face.
    pub fn of(
        rows: &[Vec<Vec<Piece>>],
        columns: usize,
        sizes: Sizes,
        width: &mut dyn FnMut(&str, Face) -> f32,
    ) -> Self {
        let mut text = |pieces: &Vec<Piece>| {
            let mut lines = vec![Vec::<(f32, f32)>::new()];
            // The space before the word being read, and whether the word
            // goes on from the piece before.
            let (mut space, mut open) = (0f32, false);
            for piece in pieces {
                let pad = if piece.face == Face::Code {
                    sizes.chip
                } else {
                    0.
                };
                let blank = width(" ", piece.face);
                let mut first = true;
                for (ix, line) in piece.text.split('\n').enumerate() {
                    if ix > 0 {
                        lines.push(Vec::new());
                        (space, open) = (0., false);
                    }
                    let mut rest = line;
                    while !rest.is_empty() {
                        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                        let (word, after) = rest.split_at(end);
                        if !word.is_empty() {
                            // The chip's padding goes with its first and
                            // last words.
                            let mut w = width(word, piece.face);
                            w += if first { pad } else { 0. };
                            first = false;
                            let line = lines.last_mut().unwrap();
                            match line.last_mut() {
                                Some(last) if open => last.1 += w,
                                _ => line.push((space, w)),
                            }
                            (space, open) = (0., true);
                        }
                        let blanks = after.len() - after.trim_start().len();
                        if blanks > 0 {
                            space += blank * after[..blanks].chars().count() as f32;
                            open = false;
                        }
                        rest = &after[blanks..];
                    }
                }
                if !first && let Some(last) = lines.last_mut().and_then(|l| l.last_mut()) {
                    last.1 += pad;
                }
            }
            Text { lines }
        };
        let rows = (rows.iter())
            .map(|row| row.iter().map(&mut text).collect())
            .collect();
        Self {
            rows,
            columns,
            sizes,
            planned: RefCell::default(),
        }
    }

    /// A cell's padding and border.
    fn chrome(&self) -> f32 {
        self.sizes.pad * 2. + 1.
    }

    fn column(&self, ix: usize) -> impl Iterator<Item = &Text> {
        self.rows.iter().filter_map(move |row| row.get(ix))
    }

    /// The table's width with no cell wrapped.
    pub fn natural(&self) -> f32 {
        (0..self.columns)
            .map(|ix| self.column(ix).map(Text::widest).fold(0., f32::max) + self.chrome())
            .sum::<f32>()
            + 1.
    }

    /// The width past which the table gains nothing: every column at its
    /// widest line or at [`MEASURE`], whichever is less.
    fn wanted(&self) -> f32 {
        self.outer(&self.limits().iter().map(|l| l.1).collect::<Vec<_>>())
    }

    /// Each column's least and greatest text width.
    fn limits(&self) -> Vec<(f32, f32)> {
        let ch = self.sizes.ch;
        (0..self.columns)
            .map(|ix| {
                let widest = self.column(ix).map(Text::widest).fold(0., f32::max);
                // Slack for what the measure leaves out, so a column that
                // should fit on a line does.
                let max = (widest * 1.01 + 2.).ceil().min(MEASURE * ch);
                let word = self.column(ix).map(Text::word).fold(0., f32::max);
                let min = (word * 1.01 + 2.).ceil().min(WORD * ch);
                (min.min(max), max)
            })
            .collect()
    }

    /// The table's height in lines with text widths `widths`, as a
    /// fraction.
    fn height(&self, widths: &[f32]) -> f32 {
        (self.rows.iter())
            .map(|row| {
                (row.iter().zip(widths))
                    .map(|(cell, w)| cell.height(*w))
                    .fold(1., f32::max)
            })
            .sum()
    }

    /// The lines of the tallest cell with text widths `widths`.
    fn tallest(&self, widths: &[f32]) -> f32 {
        (self.rows.iter())
            .flat_map(|row| row.iter().zip(widths))
            .map(|(cell, w)| cell.wrapped(*w))
            .fold(1., f32::max)
    }

    /// Whether cells hold prose rather than values: a body cell runs past
    /// a line and a half of a body `column` wide.
    fn prose(&self, column: f32) -> bool {
        (self.rows.iter().skip(1).flatten()).any(|cell| cell.total() > column * 1.5)
    }

    /// Text widths for the columns of a table `outer` wide, sized to make
    /// it as short as possible: each starts at its longest word, and the
    /// rest goes, a step at a time, to the column whose widening shortens
    /// the table most. No column passes [`MEASURE`]. The widths may sum to
    /// less than `outer` offers, or to more when even a few characters a
    /// column don't fit.
    fn fit(&self, outer: f32) -> Vec<f32> {
        let limits = self.limits();
        let avail = outer - self.chrome() * self.columns as f32 - 1.;
        let most: f32 = limits.iter().map(|l| l.1).sum();
        if most <= avail {
            return limits.iter().map(|l| l.1).collect();
        }
        let mut widths: Vec<f32> = limits.iter().map(|l| l.0).collect();
        let mut left = avail - widths.iter().sum::<f32>();
        if left <= 0. {
            // Long words break before the table scrolls sideways: the
            // columns give up their words' widths evenly, down to a few
            // characters each.
            let floor = FLOOR * self.sizes.ch;
            let floors: Vec<f32> = widths.iter().map(|w| w.min(floor)).collect();
            let (least, words) = (floors.iter().sum::<f32>(), widths.iter().sum::<f32>());
            let keep = ((avail - least) / (words - least).max(1.)).clamp(0., 1.);
            for (w, floor) in widths.iter_mut().zip(floors) {
                *w = (floor + (*w - floor) * keep).floor();
            }
            return widths;
        }
        let step = (left / 160.).max(1.);
        while left > 0. {
            let now = self.height(&widths);
            let mut best: Option<(usize, f32)> = None;
            for ix in 0..self.columns {
                if widths[ix] >= limits[ix].1 {
                    continue;
                }
                widths[ix] += step;
                // A column's own lines count a little too: it breaks the
                // ties where no single column shortens the table, and keeps
                // a column beside a longer one from being left a sliver.
                let lines = |w: f32| self.column(ix).map(|c| c.height(w)).sum::<f32>();
                let own = lines(widths[ix] - step) - lines(widths[ix]);
                let gain = now - self.height(&widths) + own * 0.25;
                widths[ix] -= step;
                if best.is_none_or(|(_, g)| gain > g) {
                    best = Some((ix, gain));
                }
            }
            let Some((ix, _)) = best else { break };
            let add = step.min(left).min(limits[ix].1 - widths[ix]).max(0.01);
            widths[ix] += add;
            left -= add;
        }
        widths.iter().map(|w| w.floor()).collect()
    }

    /// The outer width of a table whose columns' text is `widths` wide.
    fn outer(&self, widths: &[f32]) -> f32 {
        widths.iter().sum::<f32>() + self.chrome() * self.columns as f32 + 1.
    }

    /// A cell's width, padding and border included, for text `width` wide.
    pub fn cell(&self, width: f32) -> f32 {
        width + self.chrome()
    }

    /// How the table is laid out in `room`, or `None` if it fits the body
    /// with no cell wrapped.
    pub fn plan(&self, room: Room) -> Option<Rc<Plan>> {
        let mut planned = self.planned.borrow_mut();
        if let Some((for_room, plan)) = &*planned
            && *for_room == room
        {
            return plan.clone();
        }
        let plan = self.plan_afresh(room).map(Rc::new);
        *planned = Some((room, plan.clone()));
        plan
    }

    fn plan_afresh(&self, room: Room) -> Option<Plan> {
        let (column, pane) = (f32::from(room.column), f32::from(room.pane));
        if self.columns < 2 || self.rows.len() < 2 || self.natural() <= column {
            return None;
        }
        let widths = self.fit(self.wanted().min(column));
        let outer = self.outer(&widths);
        let wide = Some(self.fit(self.wanted().min(pane.max(column))))
            .map(|widths| (self.outer(&widths), widths))
            .filter(|(wide, _)| *wide > outer + GAIN && *wide <= pane)
            .map(|(wide, widths)| (widths, wide));
        let stackable = self.prose(column);
        let cards = stackable && self.tallest(&widths) > TALL;
        Some(Plan {
            widths,
            outer,
            wide,
            stackable,
            cards,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    const SIZES: Sizes = Sizes {
        pad: 13.,
        ch: 8.,
        chip: 5.,
    };

    /// The metrics of a table whose cells are `rows`, at 8 px a character.
    fn metrics(rows: &[&[&str]]) -> Metrics {
        let rows: Vec<Vec<Vec<Piece>>> = (rows.iter())
            .map(|row| {
                (row.iter())
                    .map(|text| {
                        vec![Piece {
                            text: (*text).to_owned(),
                            face: Face::Plain,
                        }]
                    })
                    .collect()
            })
            .collect();
        let columns = rows[0].len();
        Metrics::of(&rows, columns, SIZES, &mut |text, _| {
            text.chars().count() as f32 * 8.
        })
    }

    fn room(column: f32, pane: f32) -> Room {
        Room {
            column: px(column),
            pane: px(pane),
        }
    }

    #[test]
    fn a_table_that_fits_is_left_alone() {
        let m = metrics(&[&["Key", "Value"], &["A", "1"]]);
        assert!(m.natural() < 200.);
        assert_eq!(m.plan(room(700., 1300.)), None);
    }

    #[test]
    fn a_pane_wider_than_the_body_offers_a_wider_table() {
        let long = "word ".repeat(60);
        let m = metrics(&[&["Id", "Problem", "Notes"], &["#1", &long, &long]]);
        let plan = m.plan(room(700., 1300.)).unwrap();
        let (widths, outer) = plan.wide.as_ref().unwrap();
        assert!(*outer > plan.outer + 300. && *outer <= 1300., "{outer}");
        // No column is wider than a comfortable line.
        assert!(widths.iter().all(|w| *w <= 64. * 8.), "{widths:?}");
    }

    #[test]
    fn prose_shows_as_cards_only_where_its_columns_are_too_narrow() {
        let long = "word ".repeat(60);
        let rows: &[&[&str]] = &[
            &["Id", "Problem", "Plan", "Notes"],
            &["#1", &long, &long, &long],
            &["#2", &long, &long, &long],
        ];
        let m = metrics(rows);
        let wide = m.plan(room(1200., 1200.)).unwrap();
        assert!(wide.stackable && !wide.cards);
        let narrow = m.plan(room(420., 420.)).unwrap();
        assert!(narrow.stackable && narrow.cards);
        // Values compare across rows, so they stay a table however narrow.
        let values = metrics(&[
            &["Benchmark", "Before", "After", "Change", "Runs", "Noise"],
            &["parse_large", "12.4 ms", "9.1 ms", "-27%", "200", "1.2%"],
        ]);
        let plan = values.plan(room(300., 300.)).unwrap();
        assert!(!plan.stackable && !plan.cards);
    }

    #[test]
    fn words_wrap_whole_and_break_only_when_longer_than_the_line() {
        let m = metrics(&[&["a"], &["one two three\nfour abcdefghijklmnop"]]);
        let cell = &m.rows[1][0];
        assert_eq!(cell.widest(), 21. * 8.);
        assert_eq!(cell.word(), 16. * 8.);
        // "one two" / "three" / "four" / the long word over two lines.
        assert_eq!(cell.wrapped(8. * 8.), 5.);
        assert_eq!(cell.wrapped(200.), 2.);
    }

    #[test]
    fn a_word_set_in_two_faces_is_one_word() {
        let cell = vec![
            Piece {
                text: "see ".into(),
                face: Face::Plain,
            },
            Piece {
                text: "main".into(),
                face: Face::Code,
            },
            Piece {
                text: "? yes".into(),
                face: Face::Plain,
            },
        ];
        let m = Metrics::of(&[vec![cell]], 1, SIZES, &mut |text, _| {
            text.chars().count() as f32 * 8.
        });
        // "main" with its chip's padding, and the "?" after it.
        assert_eq!(m.rows[0][0].word(), 4. * 8. + 10. + 8.);
        assert_eq!(m.rows[0][0].lines[0].len(), 3);
    }

    #[test]
    fn remembers_a_choice_until_it_is_undone() {
        let tables = Tables::default();
        let wide = Choice {
            cards: None,
            wide: true,
        };
        tables.choose((7, 0), wide);
        assert_eq!(tables.choice((7, 0)), wide);
        assert_eq!(tables.choice((7, 1)), Choice::default());
        tables.choose((7, 0), Choice::default());
        assert!(tables.0.choices.borrow().is_empty());
    }

    #[test]
    fn a_table_is_planned_once_for_each_room() {
        let long = "several words that go on and on for a while in this cell";
        let table = metrics(&[&["a", "b"], &[long, long], &["x", long]]);
        let narrow = table.plan(room(400., 900.)).unwrap();
        assert!(Rc::ptr_eq(&narrow, &table.plan(room(400., 900.)).unwrap()));
        let wider = table.plan(room(600., 900.)).unwrap();
        assert!(wider.outer > narrow.outer);
        // One that fits the room needs no plan, kept or not.
        assert_eq!(table.plan(room(4000., 4000.)), None);
        assert_eq!(table.plan(room(400., 900.)), Some(narrow));
    }
}
