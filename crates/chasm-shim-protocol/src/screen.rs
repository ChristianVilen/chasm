//! A client's copy of a PTY shim's terminal, built from [`Frame`]s.

use std::collections::BTreeMap;

use crate::{Cursor, Frame, Rgb, Row};

/// The terminal as the frames received so far describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub stream_gen: u64,
    pub rev: u64,
    /// `(cols, rows)`.
    pub size: (u16, u16),
    pub cursor: Cursor,
    pub alt_screen: bool,
    pub history_len: u64,
    pub history_start: u64,
    /// One entry per viewport row.
    pub rows: Vec<Row>,
    /// Palette entries the program changed from the theme.
    pub palette: BTreeMap<u8, Rgb>,
    pub title: String,
}

/// A frame that doesn't follow the client's state. The client asks for a
/// full frame with `Request::Attach`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfSync;

impl Screen {
    /// The state a full frame describes, or `None` for a delta.
    pub fn from_full(frame: &Frame) -> Option<Self> {
        if !frame.full {
            return None;
        }
        let mut rows = vec![
            Row {
                wrapped: false,
                cells: Vec::new()
            };
            usize::from(frame.size.1)
        ];
        for (i, row) in &frame.rows {
            if let Some(slot) = rows.get_mut(usize::from(*i)) {
                *slot = row.clone();
            }
        }
        Some(Self {
            stream_gen: frame.stream_gen,
            rev: frame.rev,
            size: frame.size,
            cursor: frame.cursor,
            alt_screen: frame.alt_screen,
            history_len: frame.history_len,
            history_start: frame.history_start,
            rows,
            palette: frame.palette.iter().flatten().copied().collect(),
            title: frame.title.clone().unwrap_or_default(),
        })
    }

    /// Applies a frame. A full frame replaces the state; a delta must
    /// directly follow the last frame applied, in the same stream.
    pub fn apply(&mut self, frame: &Frame) -> Result<(), OutOfSync> {
        if let Some(screen) = Self::from_full(frame) {
            *self = screen;
            return Ok(());
        }
        if frame.stream_gen != self.stream_gen
            || frame.rev != self.rev + 1
            || frame.size != self.size
            || frame
                .rows
                .iter()
                .any(|(i, _)| usize::from(*i) >= self.rows.len())
        {
            return Err(OutOfSync);
        }
        self.rev = frame.rev;
        self.cursor = frame.cursor;
        self.alt_screen = frame.alt_screen;
        self.history_len = frame.history_len;
        self.history_start = frame.history_start;
        for (i, row) in &frame.rows {
            self.rows[usize::from(*i)] = row.clone();
        }
        self.palette.extend(frame.palette.iter().flatten().copied());
        if let Some(title) = &frame.title {
            self.title.clone_from(title);
        }
        Ok(())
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
