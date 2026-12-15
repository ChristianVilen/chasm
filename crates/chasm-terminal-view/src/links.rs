//! Links in a terminal's text: OSC 8 hyperlinks, plain URLs and file
//! references.
//!
//! A plain URL or file reference is found in a whole line of text, so one
//! that soft-wraps over several rows is one link; rows that end in a hard
//! break are separate lines, since a link cut by a program's own line
//! break can't be told from two words. [`Link`] says where a link's cells
//! are, row by row, for underlining it.
//!
//! A file reference is a path as compilers, test runners and stack traces
//! print it, with the line and column they cite: `src/main.rs:12:5`,
//! `file.ts(12,5)`, `File "x.py", line 12`, or a quoted path with spaces.
//! Found here, it is only text that looks like a path: the view's
//! [`LinkRouter`](crate::view::LinkRouter) resolves it and says whether it
//! opens.

use std::ops::Range;

use chasm_shim_protocol::{Row, Width};

use crate::viewport::LineId;

/// Rows searched either side of the one under the pointer, which bounds
/// the text scanned for a line that wraps without end.
const MAX_WRAPPED_ROWS: usize = 32;

/// What a link points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// An OSC 8 hyperlink's URI or a plain URL.
    Url(String),
    /// A file reference: a path as printed, unresolved, with the line and
    /// column it cites, counted from 1.
    Path {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

impl Target {
    /// The link as the text says it, for its hint.
    pub fn shown(&self) -> String {
        match self {
            Self::Url(uri) => uri.clone(),
            Self::Path { path, line, col } => match (line, col) {
                (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
                (Some(l), None) => format!("{path}:{l}"),
                _ => path.clone(),
            },
        }
    }
}

/// A link and the cells it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub target: Target,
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

/// A file reference found in text: the bytes it covers, and what it
/// cites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathRef {
    pub range: Range<usize>,
    pub path: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

/// Longest path considered, in bytes.
const MAX_PATH: usize = 1024;

/// Characters of a path printed bare. Punctuation that quotes, brackets
/// or separates it (`:` before a line number, `,` and `(` in prose and
/// stack traces) ends it; a path with such characters is quoted.
fn in_bare_path(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '~' | '+' | '@' | '%')
}

/// Whether `text` may name a file: it has a directory separator or ends
/// in an extension with a letter, and holds a letter or digit.
fn looks_like_path(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_PATH || text.chars().any(char::is_control) {
        return false;
    }
    if !text.chars().any(char::is_alphanumeric) || text.starts_with(char::is_whitespace) {
        return false;
    }
    if text.contains('/') {
        return true;
    }
    let Some((stem, ext)) = text.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && (1..=10).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && ext.chars().any(|c| c.is_ascii_alphabetic())
}

/// The number at the start of `text` and the bytes it takes.
fn number(text: &str) -> Option<(u32, usize)> {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    let n = text[..len].parse().ok().filter(|n| *n > 0)?;
    Some((n, len))
}

/// The line and column cited right after a path, at the start of `text`,
/// and the bytes they take: `:12`, `:12:5`, `(12)`, `(12,5)`, `(12, 5)`,
/// `, line 12` or ` line 12`.
fn citation(text: &str) -> Option<(u32, Option<u32>, usize)> {
    if let Some(rest) = text.strip_prefix(':') {
        let (line, n) = number(rest)?;
        let mut end = 1 + n;
        let col = text[end..]
            .strip_prefix(':')
            .and_then(number)
            .map(|(col, n)| {
                end += 1 + n;
                col
            });
        return Some((line, col, end));
    }
    if let Some(rest) = text.strip_prefix('(') {
        let (line, n) = number(rest)?;
        let mut at = 1 + n;
        let mut col = None;
        if let Some(rest) = text[at..].strip_prefix(',') {
            let spaces = rest.len() - rest.trim_start_matches(' ').len();
            let (c, n) = number(&rest[spaces..])?;
            col = Some(c);
            at += 1 + spaces + n;
        }
        return text[at..].starts_with(')').then_some((line, col, at + 1));
    }
    for lead in [", line ", " line "] {
        if let Some(rest) = text.strip_prefix(lead) {
            let (line, n) = number(rest)?;
            return Some((line, None, lead.len() + n));
        }
    }
    None
}

/// A path's own trailing `:12` or `:12:5`, as one quoted whole might
/// end: the path without it, and the line and column.
pub fn split_citation(path: &str) -> (&str, Option<u32>, Option<u32>) {
    let mut cut = path;
    let mut nums = Vec::new();
    while nums.len() < 2
        && let Some((head, tail)) = cut.rsplit_once(':')
        && let Some((n, len)) = number(tail)
        && len == tail.len()
    {
        nums.push(n);
        cut = head;
    }
    match nums[..] {
        [line] => (cut, Some(line), None),
        [col, line] => (cut, Some(line), Some(col)),
        _ => (path, None, None),
    }
}

/// The file references in `text`, quoted ones first, each a candidate
/// only: whether the file exists is for the caller to tell.
///
/// A quoted reference is a path in `"` or `'` quotes, spaces and all,
/// with what it cites inside the quotes or after them. A `'` quote can't
/// open or close glued to a letter or digit, as in "don't". A bare path
/// runs over [`in_bare_path`] characters; a sentence's closing `.` is not
/// part of it.
pub fn paths(text: &str) -> Vec<PathRef> {
    let mut found = Vec::new();
    let glued = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut at = 0;
    while let Some(i) = text[at..].find(['"', '\'']).map(|i| at + i) {
        let quote = text[i..].chars().next().unwrap_or('"');
        at = i + 1;
        if quote == '\'' && glued(text[..i].chars().next_back()) {
            continue;
        }
        let Some(close) = text[at..].find(quote).map(|j| at + j) else {
            break;
        };
        if quote == '\'' && glued(text[close + 1..].chars().next()) {
            continue;
        }
        let inner = &text[at..close];
        let (path, line, col) = split_citation(inner);
        if looks_like_path(path) {
            let after = close + 1;
            let (line, col, end) = match (line, citation(&text[after..])) {
                (None, Some((l, c, n))) => (Some(l), c, after + n),
                _ => (line, col, after),
            };
            found.push(PathRef {
                range: i..end,
                path: path.to_owned(),
                line,
                col,
            });
        }
        at = close + 1;
    }
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (in_bare_path(c), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                start = None;
                let end = s + text[s..i].trim_end_matches('.').len();
                let path = &text[s..end];
                if !looks_like_path(path) {
                    continue;
                }
                let (line, col, cited) = match citation(&text[end..]) {
                    Some((l, c, n)) => (Some(l), c, n),
                    None => (None, None, 0),
                };
                found.push(PathRef {
                    range: s..end + cited,
                    path: path.to_owned(),
                    line,
                    col,
                });
            }
            _ => {}
        }
    }
    found
}

/// A cell's place in the text of a line.
struct Mark {
    /// Byte offset of the cell's text.
    at: usize,
    row: usize,
    col: usize,
    cols: usize,
}

/// The links that may be under column `col` of `rows[hit]`, where
/// `rows` are the rows of one line, joined by soft wraps, most likely
/// first: a URL, else file references, quoted ones first. Text in a URL
/// is never a file reference.
pub fn links_at(rows: &[(LineId, &Row)], hit: usize, col: usize) -> Vec<Link> {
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
    let Some(under) = marks
        .iter()
        .find(|m| m.row == hit && (m.col..m.col + m.cols).contains(&col))
    else {
        return Vec::new();
    };
    let spans = |range: &Range<usize>| {
        let mut spans: Vec<(LineId, Range<usize>)> = Vec::new();
        for m in marks.iter().filter(|m| range.contains(&m.at)) {
            let line = rows[m.row].0;
            match spans.last_mut() {
                Some((l, cols)) if *l == line => cols.end = m.col + m.cols,
                _ => spans.push((line, m.col..m.col + m.cols)),
            }
        }
        spans
    };
    let urls = urls(&text);
    if let Some(url) = urls.iter().find(|u| u.contains(&under.at)) {
        return vec![Link {
            target: Target::Url(text[url.clone()].to_owned()),
            spans: spans(url),
        }];
    }
    paths(&text)
        .into_iter()
        .filter(|p| p.range.contains(&under.at))
        .filter(|p| {
            !urls
                .iter()
                .any(|u| u.start < p.range.end && p.range.start < u.end)
        })
        .map(|p| Link {
            spans: spans(&p.range),
            target: Target::Path {
                path: p.path,
                line: p.line,
                col: p.col,
            },
        })
        .collect()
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
        links_at(&joined, hit, col).into_iter().next()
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
            assert_eq!(link.target, Target::Url(want.into()));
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
        assert_eq!(
            link.target,
            Target::Url("https://example.com/a/b/c/d/e/f/g".into())
        );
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
        assert_eq!(first.target, Target::Url("https://example.com/aaaa".into()));
        assert_eq!(first.spans.len(), 1);
        // The rest is a path-like word at most, not a URL.
        let rest = at(&rows, 11, 0).map(|l| l.target);
        assert!(!matches!(rest, Some(Target::Url(_))), "{rest:?}");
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
        assert_eq!(links_at(&rows, 0, 0), []);
        let link = links_at(&rows, 0, 3).remove(0);
        assert_eq!(link.target, Target::Url("https://example.com".into()));
        assert_eq!(link.spans, [(LineId::Primary(1), 3..22)]);
    }

    /// The file references in `text` as (covered text, path, line, col).
    fn refs(text: &str) -> Vec<(&str, &str, Option<u32>, Option<u32>)> {
        paths(text)
            .into_iter()
            .map(|p| {
                // The path is always text of the reference's own.
                let covered = &text[p.range];
                let at = covered.find(&p.path).unwrap();
                (covered, &covered[at..at + p.path.len()], p.line, p.col)
            })
            .collect()
    }

    #[test]
    fn finds_file_references_from_each_toolchain() {
        for (format, text, covered, path, line, col) in [
            (
                "rust",
                "  --> src/main.rs:12:5",
                "src/main.rs:12:5",
                "src/main.rs",
                Some(12),
                Some(5),
            ),
            (
                "rust panic",
                "thread 'main' panicked at src/lib.rs:2:5:",
                "src/lib.rs:2:5",
                "src/lib.rs",
                Some(2),
                Some(5),
            ),
            (
                "tsc",
                "src/app.ts(12,5): error TS2322: Type",
                "src/app.ts(12,5)",
                "src/app.ts",
                Some(12),
                Some(5),
            ),
            (
                "node stack",
                "    at render (/srv/web/app.js:12:5)",
                "/srv/web/app.js:12:5",
                "/srv/web/app.js",
                Some(12),
                Some(5),
            ),
            (
                "node stack, anonymous",
                "    at ./lib/util.mjs:40:17",
                "./lib/util.mjs:40:17",
                "./lib/util.mjs",
                Some(40),
                Some(17),
            ),
            (
                "python",
                "  File \"/srv/app/main.py\", line 12, in <module>",
                "\"/srv/app/main.py\", line 12",
                "/srv/app/main.py",
                Some(12),
                None,
            ),
            (
                "go build",
                "./main.go:12:5: undefined: foo",
                "./main.go:12:5",
                "./main.go",
                Some(12),
                Some(5),
            ),
            (
                "go panic",
                "\t/home/u/x/main.go:38 +0x1d",
                "/home/u/x/main.go:38",
                "/home/u/x/main.go",
                Some(38),
                None,
            ),
            (
                "go test",
                "    calc_test.go:9: got 3, want 4",
                "calc_test.go:9",
                "calc_test.go",
                Some(9),
                None,
            ),
            (
                "c#",
                "Program.cs(12,5): error CS1002: ; expected",
                "Program.cs(12,5)",
                "Program.cs",
                Some(12),
                Some(5),
            ),
            (
                "c# spaced",
                "Program.cs(12, 5): warning",
                "Program.cs(12, 5)",
                "Program.cs",
                Some(12),
                Some(5),
            ),
            (
                "gcc",
                "lib/a.c:7:3: error: expected ';'",
                "lib/a.c:7:3",
                "lib/a.c",
                Some(7),
                Some(3),
            ),
            (
                "perl",
                "Died at script.pl line 4.",
                "script.pl line 4",
                "script.pl",
                Some(4),
                None,
            ),
            (
                "bare, in a sentence",
                "see docs/setup.md.",
                "docs/setup.md",
                "docs/setup.md",
                None,
                None,
            ),
            (
                "home",
                "wrote ~/notes/today.txt",
                "~/notes/today.txt",
                "~/notes/today.txt",
                None,
                None,
            ),
        ] {
            assert_eq!(
                refs(text).first(),
                Some(&(covered, path, line, col)),
                "{format}: {text}"
            );
        }
    }

    #[test]
    fn finds_quoted_paths_with_spaces() {
        for (text, covered, path, line, col) in [
            (
                "error in \"My Docs/a b.ts\":3:9 here",
                "\"My Docs/a b.ts\":3:9",
                "My Docs/a b.ts",
                Some(3),
                Some(9),
            ),
            (
                "open '/tmp/my dir/x.rs:12:5'",
                "'/tmp/my dir/x.rs:12:5'",
                "/tmp/my dir/x.rs",
                Some(12),
                Some(5),
            ),
            (
                "  File \"/Users/a b/run.py\", line 8, in f",
                "\"/Users/a b/run.py\", line 8",
                "/Users/a b/run.py",
                Some(8),
                None,
            ),
            (
                "\"C Sharp/Program.cs\"(4,2): error",
                "\"C Sharp/Program.cs\"(4,2)",
                "C Sharp/Program.cs",
                Some(4),
                Some(2),
            ),
        ] {
            assert_eq!(
                refs(text).first(),
                Some(&(covered, path, line, col)),
                "{text}"
            );
        }
    }

    #[test]
    fn ignores_what_is_not_a_file_reference() {
        for text in [
            "",
            "hello world",
            "version 1.2.3 released",
            "ratio 3.5 and 10.25",
            "don't stop: it's fine",
            "'quoted words' and \"more words\"",
            "-->",
            "...",
            "a: 12:5",
            "foo.",
        ] {
            assert_eq!(refs(text), [], "{text}");
        }
        // A line of 0 isn't one; the path still is a link, without it.
        assert_eq!(refs("a.rs:0"), [("a.rs", "a.rs", None, None)]);
        // An apostrophe glued to a word doesn't open a quote.
        assert_eq!(
            refs("it's in src/x.rs's header"),
            [("src/x.rs", "src/x.rs", None, None)]
        );
    }

    #[test]
    fn a_reference_wrapped_over_rows_is_one_link() {
        let rows = wrap(
            "error at crates/chasm/src/really_long_name.rs:120:33 here",
            20,
        );
        let want = Target::Path {
            path: "crates/chasm/src/really_long_name.rs".into(),
            line: Some(120),
            col: Some(33),
        };
        for (line, col) in [(10, 9), (11, 3), (12, 10)] {
            let link = at(&rows, line, col).unwrap_or_else(|| panic!("{line}:{col}"));
            assert_eq!(link.target, want);
            assert_eq!(
                link.spans,
                [
                    (LineId::Primary(10), 9..20),
                    (LineId::Primary(11), 0..20),
                    (LineId::Primary(12), 0..12)
                ]
            );
        }
        assert_eq!(at(&rows, 10, 2), None);
        assert_eq!(at(&rows, 12, 13), None);
    }

    #[test]
    fn a_quoted_path_comes_before_its_words() {
        let mut rows = wrap("open \"my dir/a.rs\" now", 40);
        let row = rows.remove(&LineId::Primary(10)).unwrap();
        let rows = [(LineId::Primary(10), &row)];
        let found: Vec<Target> = links_at(&rows, 0, 9)
            .into_iter()
            .map(|l| l.target)
            .collect();
        let path = |p: &str| Target::Path {
            path: p.into(),
            line: None,
            col: None,
        };
        assert_eq!(found, [path("my dir/a.rs"), path("dir/a.rs")]);
    }

    #[test]
    fn a_url_is_never_a_file_reference() {
        let mut rows = wrap(
            "see https://example.com/a/b.html:3 and file:///x/y.rs:4",
            80,
        );
        let row = rows.remove(&LineId::Primary(10)).unwrap();
        let rows = [(LineId::Primary(10), &row)];
        for col in [6, 25, 45] {
            let found = links_at(&rows, 0, col);
            assert_eq!(found.len(), 1, "{col}");
            assert!(matches!(found[0].target, Target::Url(_)), "{col}");
        }
    }

    #[test]
    fn a_target_shows_as_cited() {
        let path = |line, col| Target::Path {
            path: "a.rs".into(),
            line,
            col,
        };
        assert_eq!(path(Some(1), Some(2)).shown(), "a.rs:1:2");
        assert_eq!(path(Some(1), None).shown(), "a.rs:1");
        assert_eq!(path(None, None).shown(), "a.rs");
        assert_eq!(Target::Url("http://x".into()).shown(), "http://x");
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
