//! Answers `Find`: matches of a query in the lines `GetRows` serves, the
//! primary screen's scrollback and (unless the alternate screen is
//! active) its viewport.
//!
//! A match may span soft-wrapped rows but never a line break. Skipping
//! spacer cells counts each wide character once. Blanks after a line's
//! last text are left out, so they don't match.

use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use chasm_shim_protocol::{Event, FindMatch, FindQuery, Found, MAX_FIND_QUERY};
use regex::{Regex, RegexBuilder};

use crate::vt::Core;

/// Most matches one answer carries; past it the oldest are left out.
pub const MAX_MATCHES: usize = 10_000;
/// Most memory a compiled query may take.
const MAX_REGEX_SIZE: usize = 1 << 20;

/// Compiles `query`: as literal text unless it asks for a regular
/// expression, ignoring case unless it asks not to.
pub fn compile(query: &FindQuery) -> Result<Regex, String> {
    if query.query.len() > MAX_FIND_QUERY {
        return Err(format!("longer than {MAX_FIND_QUERY} bytes"));
    }
    let pattern = if query.regex {
        query.query.clone()
    } else {
        regex::escape(&query.query)
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!query.case_sensitive)
        .size_limit(MAX_REGEX_SIZE)
        .build()
        .map_err(|e| match e {
            regex::Error::Syntax(s) => s.lines().last().unwrap_or("invalid").trim().to_owned(),
            other => other.to_string(),
        })
}

/// Answers `query` against `core`, or with the error `compiled` holds.
pub fn find(core: &Core, query: &FindQuery, compiled: &Result<Regex, String>) -> Event {
    let mut found = Found {
        id: query.id,
        history_gen: core.history_gen(),
        ..Found::default()
    };
    match compiled {
        Err(e) => found.error = Some(e.clone()),
        Ok(_) if query.query.is_empty() => {}
        Ok(regex) => {
            let alt = core.mode().contains(TermMode::ALT_SCREEN);
            let (matches, truncated) =
                search(core.primary_grid(), core.history_start(), alt, regex);
            found.matches = matches;
            found.truncated = truncated;
        }
    }
    Event::Found(found)
}

/// Cells contributing text, with their original columns.
fn cells(row: &Row<Cell>) -> impl Iterator<Item = (usize, &Cell)> {
    row.into_iter().enumerate().filter(|(_, cell)| {
        !cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    })
}

/// Every match of `regex` in `grid`, whose oldest scrollback line is
/// numbered `start`, but in its viewport when `history_only`. Returns
/// whether some were left out.
fn search(
    grid: &Grid<Cell>,
    start: u64,
    history_only: bool,
    regex: &Regex,
) -> (Vec<FindMatch>, bool) {
    let history = grid.history_size() as i32;
    let bottom = if history_only {
        0
    } else {
        grid.screen_lines() as i32
    };
    let cols = grid.columns();
    let abs = |line: i32| start + (line + history) as u64;
    let mut out = std::collections::VecDeque::new();
    let mut truncated = false;
    let mut text = String::new();
    let mut line = -history;
    while line < bottom {
        text.clear();
        let first = line;
        // One logical line: rows until one that doesn't wrap.
        loop {
            let row = &grid[Line(line)];
            for (_, cell) in cells(row) {
                text.push(cell.c);
                for &z in cell.zerowidth().unwrap_or_default() {
                    text.push(z);
                }
            }
            let wraps = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            line += 1;
            if !wraps || line >= bottom {
                break;
            }
        }

        // Match endpoints arrive in order. Walk the cells only as far as
        // needed, keeping the current cell for matches within its combining
        // marks. Even a single line can wrap through the entire history.
        let mut positions = (first..line)
            .flat_map(|l| cells(&grid[Line(l)]).map(move |(col, cell)| (l, col, cell)))
            .scan(0usize, |end, (l, col, cell)| {
                *end += cell.c.len_utf8();
                for z in cell.zerowidth().unwrap_or_default() {
                    *end += z.len_utf8();
                }
                let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                Some((*end, (abs(l), col as u16, width)))
            })
            .peekable();
        let mut at = |byte: usize| {
            while positions.next_if(|&(end, _)| end <= byte).is_some() {}
            positions.peek().expect("match is within the line").1
        };
        for m in regex.find_iter(text.trim_end_matches(' ')) {
            if m.is_empty() {
                continue;
            }
            let (start_line, start_col, _) = at(m.start());
            let (end_line, last_col, wide) = at(m.end() - 1);
            if out.len() == MAX_MATCHES {
                out.pop_front();
                truncated = true;
            }
            out.push_back(FindMatch {
                start_line,
                start_col,
                end_line,
                end_col: last_col + wide,
            });
        }
    }
    (out.into(), truncated)
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::{Event, FindMatch, FindQuery, Found};

    use super::*;
    use crate::frames::get_rows;

    fn feed(core: &mut Core, bytes: &[u8]) {
        let mut out = Vec::new();
        core.feed(bytes, &mut out);
    }

    fn run(core: &Core, query: &str, regex: bool, case_sensitive: bool) -> Found {
        let query = FindQuery {
            id: 1,
            query: query.into(),
            regex,
            case_sensitive,
        };
        let Event::Found(found) = find(core, &query, &compile(&query)) else {
            unreachable!()
        };
        found
    }

    /// The text of line `abs`, as `GetRows` serves it.
    fn line_text(core: &Core, abs: u64) -> String {
        let Event::Rows { rows, .. } = get_rows(core, abs, 1) else {
            unreachable!()
        };
        rows[0].cells.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn finds_a_line_far_above_the_screen_as_get_rows_numbers_it() {
        let mut core = Core::new(40, 10);
        feed(&mut core, b"first\r\nthe Needle here\r\n");
        for i in 0..2000 {
            feed(&mut core, format!("filler {i}\r\n").as_bytes());
        }
        let found = run(&core, "needle", false, false);
        assert_eq!(found.history_gen, core.history_gen());
        assert_eq!(found.error, None);
        let [m] = found.matches[..] else {
            panic!("{:?}", found.matches)
        };
        assert_eq!((m.start_col, m.end_col), (4, 10));
        assert_eq!(m.start_line, m.end_line);
        assert!(m.start_line < core.history_start() + 10, "{m:?}");
        assert!(line_text(&core, m.start_line).starts_with("the Needle here"));
    }

    #[test]
    fn matches_run_across_wrapped_rows_but_not_line_breaks() {
        let mut core = Core::new(10, 5);
        // "abcdefghNEEDLE" wraps after 10 columns; the second copy is cut
        // by a line break.
        feed(&mut core, b"abcdefghNEEDLE\r\nxxxxxxxxNEE\r\nDLE\r\n");
        let found = run(&core, "needle", false, false);
        let start = core.history_start();
        let top = |m: &FindMatch| {
            (
                m.start_line - start,
                m.start_col,
                m.end_line - start,
                m.end_col,
            )
        };
        assert_eq!(
            found.matches.iter().map(top).collect::<Vec<_>>(),
            [(0, 8, 1, 4)]
        );
    }

    #[test]
    fn case_and_regex_are_asked_for() {
        let mut core = Core::new(40, 5);
        feed(&mut core, b"Foo foo f.o\r\n");
        assert_eq!(run(&core, "FOO", false, false).matches.len(), 2);
        assert_eq!(run(&core, "Foo", false, true).matches.len(), 1);
        // Literal text matches regex metacharacters as themselves.
        assert_eq!(run(&core, "f.o", false, false).matches.len(), 1);
        assert_eq!(run(&core, "f.o", true, false).matches.len(), 3);
        let bad = run(&core, "f(o", true, false);
        assert!(bad.matches.is_empty());
        assert!(bad.error.is_some());
        assert!(run(&core, "", false, false).matches.is_empty());
        // Blanks past the text don't match.
        assert!(run(&core, "o  ", false, false).matches.is_empty());
    }

    #[test]
    fn wide_characters_span_both_cells() {
        let mut core = Core::new(20, 5);
        feed(&mut core, "a日本b\r\n".as_bytes());
        let found = run(&core, "本b", false, false);
        let [m] = found.matches[..] else {
            panic!("{:?}", found.matches)
        };
        assert_eq!((m.start_col, m.end_col), (3, 6));
    }

    #[test]
    fn matches_can_share_a_cell_and_cross_wide_character_padding() {
        let mut core = Core::new(4, 3);
        // The wide character wraps, leaving padding in the last column.
        feed(&mut core, "abe\u{301}日x".as_bytes());
        let found = run(&core, "e|\u{301}日|x", true, true);
        let spans: Vec<_> = found
            .matches
            .iter()
            .map(|m| (m.start_line, m.start_col, m.end_line, m.end_col))
            .collect();
        assert_eq!(spans, [(0, 2, 0, 3), (0, 2, 1, 2), (1, 2, 1, 3)]);
    }

    #[test]
    fn a_long_wrapped_line_keeps_absolute_positions_after_eviction() {
        let mut core = Core::with_history(64, 3, 1_000);
        let text = "x".repeat(64 * 2_000 + 62) + "needle";
        feed(&mut core, text.as_bytes());
        assert!(core.history_start() > 0);
        let found = run(&core, "needle$", true, true);
        assert_eq!(
            found.matches,
            [FindMatch {
                start_line: 2_000,
                start_col: 62,
                end_line: 2_001,
                end_col: 4,
            }]
        );
    }

    #[test]
    fn the_alternate_screen_leaves_only_primary_history() {
        let mut core = Core::new(20, 3);
        feed(&mut core, b"old marker\r\n1\r\n2\r\n3\r\nlive marker");
        feed(&mut core, b"\x1b[?1049h\x1b[Halt marker");
        let found = run(&core, "marker", false, false);
        let [m] = found.matches[..] else {
            panic!("{:?}", found.matches)
        };
        assert!(line_text(&core, m.start_line).starts_with("old marker"));
    }

    #[test]
    fn the_newest_matches_are_kept() {
        let mut core = Core::with_history(20, 5, 20_000);
        for _ in 0..(MAX_MATCHES + 5) {
            feed(&mut core, b"x\r\n");
        }
        let found = run(&core, "x", false, false);
        assert!(found.truncated);
        assert_eq!(found.matches.len(), MAX_MATCHES);
        let last = found.matches.last().unwrap();
        let first = found.matches.first().unwrap();
        assert_eq!(last.start_line - first.start_line, MAX_MATCHES as u64 - 1);
        assert!(line_text(&core, last.start_line).starts_with('x'));
    }
}
