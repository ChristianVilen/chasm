//! Links in a terminal's text: OSC 8 hyperlinks and plain URLs.
//!
//! A plain URL is found in a whole line of text, so one that soft-wraps
//! over several rows is one link; rows that end in a hard break are
//! separate lines, since a URL cut by a program's own line break can't be
//! told from two words. [`Link`] says where a link's cells are, row by
//! row, for underlining it.

use std::ops::Range;

use chasm_shim_protocol::{Row, Width};

use crate::viewport::LineId;

/// Rows searched either side of the one under the pointer, which bounds
/// the text scanned for a line that wraps without end.
const MAX_WRAPPED_ROWS: usize = 32;

/// A link and the cells it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub uri: String,
    /// The columns it covers on each row, top to bottom.
    pub spans: Vec<(LineId, Range<usize>)>,
}

/// Whether `uri` may be opened: web and file links only.
pub fn openable(uri: &str) -> bool {
    let scheme = uri.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https" | "file"))
}

const SCHEMES: [&str; 3] = ["https://", "http://", "file://"];

/// Characters a URL never contains in a terminal: space and control
/// characters end it, as do those that quote or bracket it in prose.
fn ends_url(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c, '<' | '>' | '"' | '`' | '\\' | '^' | '{' | '|' | '}')
}

/// The byte ranges of the URLs in `text`.
///
/// A URL starts with `http://`, `https://` or `file://` (any case) not
/// glued to a letter or digit, and runs to a space or a character that never
/// belongs. Punctuation that ends a sentence around it (`.,:;!?'`) and a
/// closing `)` or `]` with no opening one in the URL are not part of it.
pub fn urls(text: &str) -> Vec<Range<usize>> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if !text.is_char_boundary(at) {
            at += 1;
            continue;
        }
        let glued = text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
        let scheme = SCHEMES
            .iter()
            .find(|s| lower[at..].starts_with(**s))
            .filter(|_| !glued);
        let Some(scheme) = scheme else {
            at += 1;
            continue;
        };
        let body = at + scheme.len();
        let mut end = body;
        for (i, c) in text[body..].char_indices() {
            if ends_url(c) {
                break;
            }
            end = body + i + c.len_utf8();
        }
        end = trim_end(&text[..end], body);
        if end > body {
            found.push(at..end);
        }
        at = end.max(at + 1);
    }
    found
}

/// Where the URL ending at the end of `text` really ends, without the
/// trailing punctuation that isn't part of it; its body starts at `body`.
fn trim_end(text: &str, body: usize) -> usize {
    let mut end = text.len();
    while end > body {
        let Some(last) = text[..end].chars().next_back() else {
            break;
        };
        let url = &text[body..end];
        let unmatched =
            |open: char, close: char| url.matches(close).count() > url.matches(open).count();
        let strip = match last {
            '.' | ',' | ':' | ';' | '!' | '?' | '\'' => true,
            ')' => unmatched('(', ')'),
            ']' => unmatched('[', ']'),
            _ => false,
        };
        if !strip {
            break;
        }
        end -= last.len_utf8();
    }
    end
}

/// A cell's place in the text of a line.
struct Mark {
    /// Byte offset of the cell's text.
    at: usize,
    row: usize,
    col: usize,
    cols: usize,
}

/// The URL under column `col` of `rows[hit]`, where `rows` are the rows
/// of one line, joined by soft wraps.
pub fn url_at(rows: &[(LineId, &Row)], hit: usize, col: usize) -> Option<Link> {
    let mut text = String::new();
    let mut marks = Vec::new();
    for (row, (_, r)) in rows.iter().enumerate() {
        for (col, cell) in r.cells.iter().enumerate() {
            let cols = match cell.width {
                Width::Spacer => continue,
                Width::Wide => 2,
                Width::Single => 1,
            };
            marks.push(Mark {
                at: text.len(),
                row,
                col,
                cols,
            });
            if cell.text.is_empty() {
                text.push(' ');
            } else {
                text.push_str(&cell.text);
            }
        }
    }
    let under = marks
        .iter()
        .find(|m| m.row == hit && (m.col..m.col + m.cols).contains(&col))?;
    let url = urls(&text).into_iter().find(|u| u.contains(&under.at))?;
    let mut spans: Vec<(LineId, Range<usize>)> = Vec::new();
    for m in marks.iter().filter(|m| url.contains(&m.at)) {
        let line = rows[m.row].0;
        match spans.last_mut() {
            Some((l, cols)) if *l == line => cols.end = m.col + m.cols,
            _ => spans.push((line, m.col..m.col + m.cols)),
        }
    }
    Some(Link {
        uri: text[url].to_owned(),
        spans,
    })
}

/// The rows of the line holding `line`, joined by soft wraps, and the
/// index of `line` among them. `row` gives the rows the view has.
pub fn wrapped_rows<'a>(
    line: LineId,
    row: impl Fn(LineId) -> Option<&'a Row>,
) -> Option<(Vec<(LineId, &'a Row)>, usize)> {
    let mut above = Vec::new();
    let mut at = line;
    while above.len() < MAX_WRAPPED_ROWS {
        let Some(prev) = at.prev() else { break };
        match row(prev) {
            Some(r) if r.wrapped => above.push((prev, r)),
            _ => break,
        }
        at = prev;
    }
    above.reverse();
    let hit = above.len();
    let mut rows = above;
    rows.push((line, row(line)?));
    let mut at = line;
    let mut below = 0;
    while below < MAX_WRAPPED_ROWS && rows.last().is_some_and(|(_, r)| r.wrapped) {
        let Some(next) = at.next() else { break };
        let Some(r) = row(next) else { break };
        rows.push((next, r));
        at = next;
        below += 1;
    }
    Some((rows, hit))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chasm_shim_protocol::{Cell, Color};

    use super::*;

    fn found(text: &str) -> Vec<&str> {
        urls(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn finds_web_and_file_urls() {
        assert_eq!(
            found("go to https://example.com/a?b=1#c now"),
            ["https://example.com/a?b=1#c"]
        );
        assert_eq!(found("HTTP://EXAMPLE.COM/x"), ["HTTP://EXAMPLE.COM/x"]);
        assert_eq!(
            found("open file:///tmp/a%20b.txt"),
            ["file:///tmp/a%20b.txt"]
        );
        assert_eq!(
            found("http://a.example and https://b.example/x"),
            ["http://a.example", "https://b.example/x"]
        );
        assert_eq!(found("http://localhost:3000/"), ["http://localhost:3000/"]);
    }

    #[test]
    fn leaves_out_trailing_punctuation() {
        for (text, url) in [
            ("see https://example.com.", "https://example.com"),
            ("see https://example.com, then", "https://example.com"),
            ("(https://example.com)", "https://example.com"),
            ("(see https://example.com/a)", "https://example.com/a"),
            ("[https://example.com]", "https://example.com"),
            ("https://example.com/a;", "https://example.com/a"),
            ("https://example.com/a!?", "https://example.com/a"),
            ("https://example.com/a).", "https://example.com/a"),
            ("'https://example.com/a'", "https://example.com/a"),
            ("\"https://example.com/a\"", "https://example.com/a"),
            ("<https://example.com/a>", "https://example.com/a"),
            ("[x](https://example.com/a)", "https://example.com/a"),
        ] {
            assert_eq!(found(text), [url], "{text}");
        }
    }

    #[test]
    fn keeps_balanced_brackets_and_inner_punctuation() {
        assert_eq!(
            found("https://example.com/wiki/A_(b)"),
            ["https://example.com/wiki/A_(b)"]
        );
        assert_eq!(
            found("(https://example.com/wiki/A_(b))"),
            ["https://example.com/wiki/A_(b)"]
        );
        assert_eq!(
            found("https://example.com/a.b,c;d:e"),
            ["https://example.com/a.b,c;d:e"]
        );
        assert_eq!(
            found("https://user@example.com:80/p"),
            ["https://user@example.com:80/p"]
        );
    }

    #[test]
    fn ignores_what_is_not_a_url() {
        assert!(found("https://").is_empty());
        assert!(found("https://.").is_empty());
        assert!(found("nothttps://example.com").is_empty());
        assert!(found("ftp://example.com javascript:alert(1)").is_empty());
        assert!(found("example.com/path").is_empty());
        assert!(found("").is_empty());
    }

    #[test]
    fn handles_multibyte_text() {
        assert_eq!(
            found("é https://example.com/é。 ü"),
            ["https://example.com/é。"]
        );
        assert_eq!(found("中https://example.com"), ["https://example.com"]);
    }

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

    /// Rows of `cols` cells from `text`, cut every `cols` characters;
    /// every row but the last soft-wraps.
    fn wrap(text: &str, cols: usize) -> BTreeMap<LineId, Row> {
        let chars: Vec<char> = text.chars().collect();
        let chunks: Vec<&[char]> = chars.chunks(cols).collect();
        chunks
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let mut cells: Vec<Cell> = chunk
                    .iter()
                    .map(|c| cell(&c.to_string(), Width::Single))
                    .collect();
                cells.resize(cols, cell(" ", Width::Single));
                let wrapped = i + 1 < chunks.len();
                (LineId::Primary(10 + i as u64), Row { wrapped, cells })
            })
            .collect()
    }

    fn at(rows: &BTreeMap<LineId, Row>, line: u64, col: usize) -> Option<Link> {
        let line = LineId::Primary(line);
        let (joined, hit) = wrapped_rows(line, |l| rows.get(&l))?;
        url_at(&joined, hit, col)
    }

    #[test]
    fn a_url_wrapped_over_rows_is_one_link() {
        let rows = wrap(
            "Login at: https://example.com/auth?uuid=ABCDEFGHIJKLMNOP now",
            24,
        );
        let want = "https://example.com/auth?uuid=ABCDEFGHIJKLMNOP";
        // Hovering any row of it finds the whole.
        for (line, col) in [(10, 10), (10, 23), (11, 0), (11, 5), (12, 7)] {
            let link = at(&rows, line, col).unwrap_or_else(|| panic!("{line}:{col}"));
            assert_eq!(link.uri, want);
            assert_eq!(
                link.spans,
                [
                    (LineId::Primary(10), 10..24),
                    (LineId::Primary(11), 0..24),
                    (LineId::Primary(12), 0..8)
                ]
            );
        }
        // The text before and after it isn't.
        assert_eq!(at(&rows, 10, 3), None);
        assert_eq!(at(&rows, 12, 8), None);
        assert_eq!(at(&rows, 12, 15), None);
    }

    #[test]
    fn a_wrapped_url_leaves_out_what_ends_a_sentence() {
        let rows = wrap("(see https://example.com/a/b/c/d/e/f/g).", 20);
        let link = at(&rows, 11, 2).unwrap();
        assert_eq!(link.uri, "https://example.com/a/b/c/d/e/f/g");
        // The `)` and `.` stay plain: they're past the last span.
        let (line, cols) = link.spans.last().unwrap();
        assert_eq!(*line, LineId::Primary(11));
        assert_eq!(cols.end, 18);
    }

    #[test]
    fn rows_cut_by_a_hard_break_are_separate_lines() {
        let mut rows = wrap("https://example.com/aaaaaaaa/bbbbbbbb", 24);
        rows.get_mut(&LineId::Primary(10)).unwrap().wrapped = false;
        let first = at(&rows, 10, 0).unwrap();
        assert_eq!(first.uri, "https://example.com/aaaa");
        assert_eq!(first.spans.len(), 1);
        assert_eq!(at(&rows, 11, 0), None);
    }

    #[test]
    fn a_wide_character_is_two_columns_of_one_char() {
        let mut cells = vec![cell("中", Width::Wide), cell("", Width::Spacer)];
        for c in " https://example.com".chars() {
            cells.push(cell(&c.to_string(), Width::Single));
        }
        let row = Row {
            wrapped: false,
            cells,
        };
        let rows = [(LineId::Primary(1), &row)];
        // Columns count the spacer: the URL starts at column 3.
        assert_eq!(url_at(&rows, 0, 0), None);
        let link = url_at(&rows, 0, 3).unwrap();
        assert_eq!(link.uri, "https://example.com");
        assert_eq!(link.spans, [(LineId::Primary(1), 3..22)]);
    }

    #[test]
    fn only_web_and_file_links_open() {
        assert!(openable("https://example.com"));
        assert!(openable("HTTP://example.com"));
        assert!(openable("file:///etc/hosts"));
        assert!(!openable("javascript:alert(1)"));
        assert!(!openable("ssh://host"));
        assert!(!openable("no scheme"));
    }
}
