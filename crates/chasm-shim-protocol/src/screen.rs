//! A client's copy of a PTY shim's terminal, built from [`Frame`]s.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Cursor, DefaultColors, Frame, Modes, Rgb, Row};

/// The terminal as the frames received so far describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub stream_gen: u64,
    pub rev: u64,
    /// `(cols, rows)`.
    pub size: (u16, u16),
    pub cursor: Cursor,
    pub alt_screen: bool,
    /// `None` when the shim doesn't report modes.
    pub modes: Option<Modes>,
    pub history_len: u64,
    pub history_start: u64,
    /// `None` when the shim doesn't track history generations.
    pub history_gen: Option<u64>,
    /// One entry per viewport row.
    pub rows: Vec<Row>,
    /// Palette entries the program changed from the theme.
    pub palette: BTreeMap<u8, Rgb>,
    pub default_colors: DefaultColors,
    /// URIs of the hyperlinks viewport cells refer to.
    pub links: BTreeMap<u32, String>,
    pub title: String,
}

/// A frame that doesn't follow the client's state. The client asks for a
/// full frame with `Request::Attach`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfSync;

impl Screen {
    /// The heap bytes its rows take: see [`Row::held_bytes`].
    pub fn held_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<Row>()
            + self.rows.iter().map(Row::held_bytes).sum::<usize>()
    }

    /// The state a full frame describes, or `None` for a delta.
    pub fn from_full(frame: &Frame) -> Option<Self> {
        let mut screen = Self::full_state(frame)?;
        for (i, row) in &frame.rows {
            if let Some(slot) = screen.rows.get_mut(usize::from(*i)) {
                *slot = row.clone();
            }
        }
        Some(screen)
    }

    /// Like [`Self::from_full`], but swaps in the frame's rows, leaving
    /// their indices intact for damage tracking.
    pub fn from_full_swapping_rows(frame: &mut Frame) -> Option<Self> {
        let mut screen = Self::full_state(frame)?;
        for (i, row) in &mut frame.rows {
            if let Some(slot) = screen.rows.get_mut(usize::from(*i)) {
                std::mem::swap(slot, row);
            }
        }
        Some(screen)
    }

    fn full_state(frame: &Frame) -> Option<Self> {
        if !frame.full {
            return None;
        }
        let rows = vec![
            Row {
                wrapped: false,
                cells: Vec::new()
            };
            usize::from(frame.size.1)
        ];
        Some(Self {
            stream_gen: frame.stream_gen,
            rev: frame.rev,
            size: frame.size,
            cursor: frame.cursor,
            alt_screen: frame.alt_screen,
            modes: frame.modes,
            history_len: frame.history_len,
            history_start: frame.history_start,
            history_gen: frame.history_gen,
            rows,
            palette: frame.palette.iter().flatten().copied().collect(),
            default_colors: frame.default_colors.unwrap_or_default(),
            links: frame.links.iter().map(|l| (l.id, l.uri.clone())).collect(),
            title: frame.title.clone().unwrap_or_default(),
        })
    }

    /// Applies a frame. A full frame replaces the state; a delta must
    /// directly follow the last frame applied, in the same stream. A frame
    /// that doesn't apply leaves the state as it was.
    pub fn apply(&mut self, frame: &Frame) -> Result<(), OutOfSync> {
        if let Some(screen) = Self::from_full(frame) {
            *self = screen;
            return Ok(());
        }
        self.prepare_delta(frame)?;
        let mut dropped_link = false;
        for (i, row) in &frame.rows {
            let slot = &mut self.rows[usize::from(*i)];
            dropped_link = dropped_link || slot.cells.iter().any(|c| c.link.is_some());
            *slot = row.clone();
        }
        if dropped_link {
            self.prune_links();
        }
        Ok(())
    }

    /// Like [`Self::apply`], but swaps in the frame's rows on success.
    /// The indices remain available for [`Frame::changed_rows`].
    pub fn apply_swapping_rows(&mut self, frame: &mut Frame) -> Result<(), OutOfSync> {
        if let Some(screen) = Self::from_full_swapping_rows(frame) {
            *self = screen;
            return Ok(());
        }
        self.prepare_delta(frame)?;
        let mut dropped_link = false;
        for (i, row) in &mut frame.rows {
            let slot = &mut self.rows[usize::from(*i)];
            dropped_link = dropped_link || slot.cells.iter().any(|c| c.link.is_some());
            std::mem::swap(slot, row);
        }
        if dropped_link {
            self.prune_links();
        }
        Ok(())
    }

    fn prepare_delta(&mut self, frame: &Frame) -> Result<(), OutOfSync> {
        let len = self.rows.len();
        if frame.stream_gen != self.stream_gen
            || frame.rev != self.rev + 1
            || frame.size != self.size
            || frame.rows.iter().any(|(i, _)| usize::from(*i) >= len)
        {
            return Err(OutOfSync);
        }
        if let Some(shift) = frame.shift {
            // Every row the shift exposes has to be replaced.
            let valid = u16::try_from(len).is_ok_and(|n| shift.is_valid(n))
                && shift
                    .exposed()
                    .all(|r| frame.rows.iter().any(|(i, _)| *i == r));
            if !valid {
                return Err(OutOfSync);
            }
        }
        self.rev = frame.rev;
        self.cursor = frame.cursor;
        self.alt_screen = frame.alt_screen;
        self.history_len = frame.history_len;
        self.history_start = frame.history_start;
        if frame.modes.is_some() {
            self.modes = frame.modes;
        }
        if frame.history_gen.is_some() {
            self.history_gen = frame.history_gen;
        }
        if let Some(colors) = frame.default_colors {
            self.default_colors = colors;
        }
        // The rows a shift moves out of its region come round to the rows
        // it exposes, which the frame replaces (checked above).
        if let Some(shift) = frame.shift {
            shift.apply(&mut self.rows);
        }
        for index in &frame.palette_resets {
            self.palette.remove(index);
        }
        self.palette.extend(frame.palette.iter().flatten().copied());
        self.links
            .extend(frame.links.iter().map(|l| (l.id, l.uri.clone())));
        if let Some(title) = &frame.title {
            self.title.clone_from(title);
        }
        Ok(())
    }

    fn prune_links(&mut self) {
        // Forget links no viewport cell refers to any more, as a full
        // frame of the same state wouldn't carry them. Only a replaced row
        // can have held a link's last reference.
        let used: BTreeSet<u32> = self
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .filter_map(|c| c.link)
            .collect();
        self.links.retain(|id, _| used.contains(id));
    }

    /// The text of viewport row `i`, with trailing blanks removed.
    pub fn row_text(&self, i: usize) -> String {
        let Some(row) = self.rows.get(i) else {
            return String::new();
        };
        let text: String = row.cells.iter().map(|c| c.text.as_str()).collect();
        text.trim_end().to_owned()
    }

    /// The text of every viewport row.
    pub fn text(&self) -> Vec<String> {
        (0..self.rows.len()).map(|i| self.row_text(i)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, CursorShape, Hyperlink, RowShift, Width};

    fn rgb(v: u8) -> Rgb {
        Rgb { r: v, g: v, b: v }
    }

    fn row(text: &str, link: Option<u32>) -> Row {
        Row {
            wrapped: false,
            cells: text
                .chars()
                .map(|c| Cell {
                    text: c.to_string().into(),
                    width: Width::Single,
                    fg: crate::Color::fg(),
                    bg: crate::Color::bg(),
                    underline: None,
                    flags: 0,
                    link,
                })
                .collect(),
        }
    }

    fn link(id: u32) -> Hyperlink {
        Hyperlink {
            id,
            uri: format!("https://example.com/{id}"),
        }
    }

    fn full(rows: Vec<Row>) -> Frame {
        Frame {
            stream_gen: 1,
            rev: 1,
            full: true,
            size: (2, rows.len() as u16),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
                blinking: false,
            },
            alt_screen: false,
            history_len: 0,
            rows: (0..).zip(rows).collect(),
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
        }
    }

    fn delta(prev: &Frame) -> Frame {
        Frame {
            full: false,
            rev: prev.rev + 1,
            rows: Vec::new(),
            palette: None,
            title: None,
            history_gen: None,
            modes: None,
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
            shift: None,
            ..prev.clone()
        }
    }

    #[test]
    fn held_bytes_count_every_rows_cells() {
        let small = Screen::from_full(&full(vec![row("ab", None)])).unwrap();
        let big = Screen::from_full(&full(vec![row("ab", None); 3])).unwrap();
        assert!(small.held_bytes() >= 2 * size_of::<Cell>() + size_of::<Row>());
        assert!(
            big.held_bytes() >= 3 * small.held_bytes(),
            "{}",
            big.held_bytes()
        );
    }

    /// Applying deltas reaches the state a full frame of the end result
    /// describes: modes, colors, links and history generation included.
    #[test]
    fn deltas_converge_with_a_fresh_full_frame() {
        let mut first = full(vec![
            row("ab", Some(1)),
            row("cd", Some(1)),
            row("ef", Some(2)),
        ]);
        first.modes = Some(Modes(Modes::MOUSE_CLICK | Modes::BRACKETED_PASTE));
        first.palette = Some(vec![(1, rgb(1)), (2, rgb(2))]);
        first.default_colors = Some(DefaultColors {
            fg: Some(rgb(9)),
            bg: Some(rgb(8)),
            cursor: None,
        });
        first.links = vec![link(1), link(2)];
        let mut screen = Screen::from_full(&first).unwrap();

        // State only: modes off, a palette entry and a default color reset,
        // a new history generation.
        let mut d1 = delta(&first);
        d1.modes = Some(Modes::default());
        d1.palette_resets = vec![1];
        d1.default_colors = Some(DefaultColors {
            fg: Some(rgb(9)),
            ..DefaultColors::default()
        });
        d1.history_gen = Some(2);
        screen.apply(&d1).unwrap();

        // Row 0 loses link 1, which row 1 still uses; row 2 drops link 2
        // for a new link 3.
        let mut d2 = delta(&d1);
        d2.rows = vec![(0, row("xy", None)), (2, row("zz", Some(3)))];
        d2.links = vec![link(3)];
        screen.apply(&d2).unwrap();

        let mut fresh = full(vec![
            row("xy", None),
            row("cd", Some(1)),
            row("zz", Some(3)),
        ]);
        fresh.stream_gen = first.stream_gen;
        fresh.rev = d2.rev;
        fresh.modes = Some(Modes::default());
        fresh.palette = Some(vec![(2, rgb(2))]);
        fresh.default_colors = Some(DefaultColors {
            fg: Some(rgb(9)),
            ..DefaultColors::default()
        });
        fresh.history_gen = Some(2);
        fresh.links = vec![link(1), link(3)];
        assert_eq!(screen, Screen::from_full(&fresh).unwrap());
    }

    #[test]
    fn delta_without_state_fields_keeps_them() {
        let mut first = full(vec![row("ab", None)]);
        first.modes = Some(Modes(Modes::FOCUS_REPORTING));
        first.default_colors = Some(DefaultColors {
            bg: Some(rgb(3)),
            ..DefaultColors::default()
        });
        let mut screen = Screen::from_full(&first).unwrap();
        let before = screen.clone();
        let d = delta(&first);
        screen.apply(&d).unwrap();
        assert_eq!(
            screen,
            Screen {
                rev: d.rev,
                ..before
            }
        );
    }

    #[test]
    fn a_shift_moves_rows_before_rows_replace_them() {
        let first = full(vec![
            row("h0", None),
            row("a1", Some(1)),
            row("b2", None),
            row("c3", None),
            row("f4", None),
        ]);
        let mut screen = Screen::from_full(&first).unwrap();
        screen.links.insert(1, "https://example.com/1".into());

        // Rows 1..4 scroll up two: a1 and b2 leave, c3 moves to row 1.
        let mut up = delta(&first);
        up.shift = Some(RowShift {
            top: 1,
            bottom: 4,
            delta: 2,
        });
        up.rows = vec![(2, row("n2", None)), (3, row("n3", None))];
        let mut replay = screen.clone();
        replay.apply(&up).unwrap();
        screen.apply_swapping_rows(&mut up).unwrap();
        assert_eq!(screen, replay);
        assert_eq!(screen.text(), ["h0", "c3", "n2", "n3", "f4"]);
        // The link's only row left the screen.
        assert!(screen.links.is_empty());
        assert_eq!(up.changed_rows().collect::<Vec<_>>(), [1, 2, 3, 2, 3]);

        // And down one, as a reverse index does.
        let mut down = delta(&up);
        down.shift = Some(RowShift {
            top: 0,
            bottom: 5,
            delta: -1,
        });
        down.rows = vec![(0, row("t0", None))];
        screen.apply(&down).unwrap();
        assert_eq!(screen.text(), ["t0", "h0", "c3", "n2", "n3"]);
    }

    #[test]
    fn a_shift_must_fit_and_have_its_exposed_rows_replaced() {
        let first = full(vec![row("a", None), row("b", None), row("c", None)]);
        let screen = Screen::from_full(&first).unwrap();
        let bad = [
            // Exposed row 2 isn't replaced.
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: 1,
                },
                vec![],
            ),
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: 2,
                },
                vec![2],
            ),
            // Exposed row 0 isn't replaced.
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: -1,
                },
                vec![1],
            ),
            // Past the screen, empty, moving nothing or everything.
            (
                RowShift {
                    top: 1,
                    bottom: 4,
                    delta: 1,
                },
                vec![3],
            ),
            (
                RowShift {
                    top: 2,
                    bottom: 2,
                    delta: 1,
                },
                vec![1],
            ),
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: 0,
                },
                vec![],
            ),
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: 3,
                },
                vec![0, 1, 2],
            ),
            (
                RowShift {
                    top: 0,
                    bottom: 3,
                    delta: i16::MIN,
                },
                vec![0, 1, 2],
            ),
        ];
        for (shift, replaced) in bad {
            let mut d = delta(&first);
            d.shift = Some(shift);
            d.rows = replaced.into_iter().map(|i| (i, row("z", None))).collect();
            let mut after = screen.clone();
            assert_eq!(after.apply(&d), Err(OutOfSync), "{shift:?}");
            assert_eq!(after, screen, "{shift:?}");
            let original = d.clone();
            assert_eq!(after.apply_swapping_rows(&mut d), Err(OutOfSync));
            assert_eq!(after, screen);
            assert_eq!(d, original);
        }
    }

    #[test]
    fn rejected_delta_changes_nothing() {
        let first = full(vec![row("ab", None)]);
        let mut screen = Screen::from_full(&first).unwrap();
        let before = screen.clone();
        let mut d = delta(&first);
        d.rev += 1;
        d.modes = Some(Modes(Modes::APP_CURSOR));
        d.palette_resets = vec![0];
        d.links = vec![link(5)];
        assert_eq!(screen.apply(&d), Err(OutOfSync));
        assert_eq!(screen, before);
    }
}
