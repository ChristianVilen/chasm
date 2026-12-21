//! One-shot read of a terminal's visible screen and scrollback, without
//! resizing, focusing, theming or sending input to the terminal.

use std::fmt;
use std::time::{Duration, Instant};

use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_shim_protocol::{Cell, Row, Screen, Width};

use super::{Failure, IO_TIMEOUT, SendError, ShimConnector, ShimSocket, Status, Target, Viewer};

/// Rows asked for per `GetRows` request; the shim clamps further to its
/// cell budget.
const READ_PAGE: u32 = 1000;
/// Retries if the terminal resizes or evicts mid-read while paging
/// scrollback.
const MAX_READ_RETRIES: usize = 5;

/// A point-in-time snapshot of a terminal's visible screen and scrollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// `(cols, rows)`.
    pub size: (u16, u16),
    pub alt_screen: bool,
    pub title: String,
    /// Total primary scrollback rows available when the snapshot was taken.
    pub history_len: u64,
    /// Scrollback rows above the visible screen, oldest first. Empty when
    /// `alt_screen` is set, `scrollback_lines == 0`, or the shim already
    /// exited and only its saved last frame remained.
    pub scrollback: Vec<Row>,
    /// Visible viewport rows, top to bottom.
    pub screen: Vec<Row>,
}

impl Snapshot {
    fn from_screen(screen: Screen, scrollback: Vec<Row>) -> Self {
        Self {
            size: screen.size,
            alt_screen: screen.alt_screen,
            title: screen.title,
            history_len: screen.history_len,
            scrollback,
            screen: screen.rows,
        }
    }

    /// Plain text of `scrollback` followed by `screen`, joining soft-wrapped
    /// rows, trimming trailing spaces from each logical line and dropping
    /// trailing blank lines.
    pub fn plain_text(&self) -> String {
        rows_to_text(self.scrollback.iter().chain(&self.screen))
    }
}

/// Why [`read`] or [`read_with`] could not capture a terminal's screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    Failed(Failure),
    /// The terminal exited and left no saved screen.
    NoScreen,
    /// Timed out waiting for the shim to send its screen or scrollback.
    TimedOut,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(failure) => write!(f, "{failure}"),
            Self::NoScreen => f.write_str("the terminal exited and left no saved screen"),
            Self::TimedOut => f.write_str("timed out waiting for the terminal"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Attaches passively to run `run` of `terminal` in `paths`' channel, reads
/// its visible screen and up to `scrollback_lines` scrollback rows above it,
/// and disconnects. Never resizes, focuses, themes or writes to the terminal.
pub fn read(
    paths: ChannelPaths,
    terminal: TerminalId,
    run: RunSeq,
    scrollback_lines: u64,
) -> Result<Snapshot, ReadError> {
    let target = Target::new(&paths, terminal, run);
    read_with(target, ShimSocket(paths), scrollback_lines, IO_TIMEOUT)
}

/// Like [`read`], through `connector` and with an explicit `timeout`.
pub fn read_with(
    target: Target,
    connector: impl ShimConnector,
    scrollback_lines: u64,
    timeout: Duration,
) -> Result<Snapshot, ReadError> {
    let viewer = Viewer::attach(target, connector, || {});
    let deadline = Instant::now() + timeout;

    // Wait for the initial full frame (or the saved last frame of an exited run).
    loop {
        let updates = viewer.take_updates();
        if viewer.with_screen(|s| s.is_some()) {
            break;
        }
        match updates.status {
            Status::Failed(failure) => return Err(ReadError::Failed(failure)),
            Status::Exited { .. } => return Err(ReadError::NoScreen),
            Status::Connecting | Status::Ready(_) => wait_until(&viewer, deadline)?,
        }
    }

    let mut retries = 0usize;
    'attempt: loop {
        let Some(snap_screen) = viewer.screen() else {
            return Err(ReadError::NoScreen);
        };
        if snap_screen.alt_screen
            || scrollback_lines == 0
            || snap_screen.history_len == 0
            || !matches!(viewer.status(), Status::Ready(_))
        {
            return Ok(Snapshot::from_screen(snap_screen, Vec::new()));
        }

        let vp_start = snap_screen
            .history_start
            .saturating_add(snap_screen.history_len);
        let want = scrollback_lines.min(snap_screen.history_len);
        let mut cursor = vp_start.saturating_sub(want);
        let expected_gen = (snap_screen.stream_gen, snap_screen.history_gen);
        let mut scrollback = Vec::with_capacity(usize::try_from(want).unwrap_or(0).min(1024));

        while cursor < vp_start {
            let remaining = (vp_start - cursor).min(u64::from(READ_PAGE)) as u32;
            match viewer.get_rows(cursor, remaining) {
                Ok(()) => {}
                Err(SendError::Exited) => {
                    let latest = viewer.screen().unwrap_or(snap_screen);
                    return Ok(Snapshot::from_screen(latest, Vec::new()));
                }
                Err(SendError::NotReady | SendError::Busy) => {
                    wait_until(&viewer, deadline)?;
                    let updates = viewer.take_updates();
                    if let Status::Failed(failure) = updates.status {
                        return Err(ReadError::Failed(failure));
                    }
                    if matches!(updates.status, Status::Exited { .. }) {
                        let latest = viewer.screen().unwrap_or(snap_screen);
                        return Ok(Snapshot::from_screen(latest, Vec::new()));
                    }
                    if current_gen(&viewer) != Some(expected_gen) {
                        if retries < MAX_READ_RETRIES {
                            retries += 1;
                            continue 'attempt;
                        }
                        let latest = viewer.screen().unwrap_or(snap_screen);
                        return Ok(Snapshot::from_screen(latest, Vec::new()));
                    }
                    continue;
                }
                Err(_) => return Ok(Snapshot::from_screen(snap_screen, Vec::new())),
            }

            let page = loop {
                let updates = viewer.take_updates();
                if let Some(page) = updates.pages.into_iter().next() {
                    break Some(page);
                }
                if let Status::Failed(failure) = updates.status {
                    return Err(ReadError::Failed(failure));
                }
                if matches!(updates.status, Status::Exited { .. }) {
                    let latest = viewer.screen().unwrap_or(snap_screen);
                    return Ok(Snapshot::from_screen(latest, Vec::new()));
                }
                if current_gen(&viewer) != Some(expected_gen) {
                    break None;
                }
                wait_until(&viewer, deadline)?;
            };

            let Some(page) = page else {
                if retries < MAX_READ_RETRIES {
                    retries += 1;
                    continue 'attempt;
                }
                let latest = viewer.screen().unwrap_or(snap_screen);
                return Ok(Snapshot::from_screen(latest, Vec::new()));
            };

            if page.rows.is_empty() || page.from_abs_line >= vp_start {
                break;
            }
            if page.from_abs_line > cursor && !scrollback.is_empty() {
                if retries < MAX_READ_RETRIES {
                    retries += 1;
                    continue 'attempt;
                }
                scrollback.clear();
            }
            let skip =
                usize::try_from(cursor.saturating_sub(page.from_abs_line)).unwrap_or(usize::MAX);
            let start_line = page.from_abs_line.saturating_add(skip as u64);
            let take = usize::try_from(vp_start.saturating_sub(start_line))
                .unwrap_or(usize::MAX)
                .min(page.rows.len().saturating_sub(skip));
            if take == 0 {
                break;
            }
            scrollback.extend(page.rows.into_iter().skip(skip).take(take));
            cursor = start_line.saturating_add(take as u64);
        }

        return Ok(Snapshot::from_screen(snap_screen, scrollback));
    }
}

fn current_gen(viewer: &Viewer) -> Option<(u64, Option<u64>)> {
    viewer.with_screen(|s| s.map(|s| (s.stream_gen, s.history_gen)))
}

fn wait_until(viewer: &Viewer, deadline: Instant) -> Result<(), ReadError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(ReadError::TimedOut);
    }
    viewer.wait(left);
    Ok(())
}

/// Renders terminal rows as plain text: joins soft-wrapped rows, drops wide
/// spacers and wrap padding, trims trailing spaces on each logical line and
/// drops trailing blank lines.
pub fn rows_to_text<'a>(rows: impl IntoIterator<Item = &'a Row>) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_wrapped = false;

    for row in rows {
        for cell in &row.cells {
            if cell.width == Width::Spacer || cell.flags & Cell::FLAG_WRAP_PADDING != 0 {
                continue;
            }
            if cell.text.is_empty() {
                current.push(' ');
            } else {
                current.push_str(&cell.text);
            }
        }
        if row.wrapped {
            in_wrapped = true;
        } else {
            current.truncate(current.trim_end_matches(' ').len());
            lines.push(std::mem::take(&mut current));
            in_wrapped = false;
        }
    }
    if in_wrapped {
        current.truncate(current.trim_end_matches(' ').len());
        lines.push(current);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::Color;

    use super::*;

    fn cell(text: &str, width: Width, flags: u16) -> Cell {
        Cell {
            text: text.into(),
            width,
            fg: Color::fg(),
            bg: Color::bg(),
            underline: None,
            flags,
            link: None,
        }
    }

    fn row(text: &str, cols: usize, wrapped: bool) -> Row {
        let mut cells: Vec<Cell> = text
            .chars()
            .map(|c| cell(&c.to_string(), Width::Single, 0))
            .collect();
        while cells.len() < cols {
            cells.push(cell(" ", Width::Single, 0));
        }
        Row { wrapped, cells }
    }

    #[test]
    fn snapshot_joins_a_wrap_across_scrollback_and_screen() {
        let snapshot = Snapshot {
            size: (6, 2),
            alt_screen: false,
            title: "title".into(),
            history_len: 1,
            scrollback: vec![row("hello ", 6, true)],
            screen: vec![row("world", 6, false), row("", 6, false)],
        };
        assert_eq!(snapshot.plain_text(), "hello world");
    }

    #[test]
    fn trims_trailing_spaces_and_trailing_blank_lines_but_keeps_internal_blanks() {
        let rows = [
            row("first", 10, false),
            row("", 10, false),
            row("third", 10, false),
            row("", 10, false),
            row("", 10, false),
        ];
        assert_eq!(rows_to_text(&rows), "first\n\nthird");
    }

    #[test]
    fn empty_screen_renders_empty_string() {
        let rows = [row("", 10, false), row("", 10, false)];
        assert_eq!(rows_to_text(&rows), "");
    }

    #[test]
    fn joins_soft_wrapped_rows_preserving_spaces_at_wrap_boundary() {
        let rows = [
            row("hello ", 6, true),
            row("world!", 6, true),
            row(" end", 6, false),
            row("", 6, false),
        ];
        assert_eq!(rows_to_text(&rows), "hello world! end");
    }

    #[test]
    fn drops_wide_spacers_and_wrap_padding() {
        let first = Row {
            wrapped: true,
            cells: vec![
                cell("a", Width::Single, 0),
                cell("b", Width::Single, 0),
                cell(" ", Width::Single, Cell::FLAG_WRAP_PADDING),
            ],
        };
        let second = Row {
            wrapped: false,
            cells: vec![
                cell("中", Width::Wide, 0),
                cell("", Width::Spacer, 0),
                cell("c", Width::Single, 0),
            ],
        };
        assert_eq!(rows_to_text(&[first, second]), "ab中c");
    }

    #[test]
    fn handles_trailing_wrapped_last_row() {
        let rows = [row("abcdef", 6, true)];
        assert_eq!(rows_to_text(&rows), "abcdef");
    }
}
