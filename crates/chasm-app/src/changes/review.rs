//! What a review comment is on, and how the diff's rows are read for it.
//!
//! A comment sits on lines, not on rows: its first and last line by their
//! old and new numbers, the side it was picked on in side by side, and the
//! text of its lines. It shows wherever those lines are in the diff, in any
//! scope and with whitespace shown or hidden, and is outdated once their
//! text differs.

use crate::chat::diff::{Prepared, Row, Sign};

/// Lines of a range the prompt quotes; past them, `…`.
const QUOTED: usize = 8;

/// One row of a file's diff as comments see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line<'a> {
    pub sign: Sign,
    /// Its number in the old file, unless it was added.
    pub old: Option<u32>,
    /// Its number in the new file, unless it was removed.
    pub new: Option<u32>,
    /// The hunk it is in.
    pub hunk: usize,
    pub text: &'a str,
}

/// A file's diff, row by row; a row with no line is the gap between
/// hunks.
pub trait Rows {
    fn len(&self) -> usize;
    fn line(&self, row: usize) -> Option<Line<'_>>;
}

impl Rows for Prepared {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn line(&self, row: usize) -> Option<Line<'_>> {
        let Some(Row::Line { sign, at, hunk, .. }) = self.rows.get(row) else {
            return None;
        };
        Some(Line {
            sign: *sign,
            old: at.0,
            new: at.1,
            hunk: *hunk,
            text: self.text(row)?,
        })
    }
}

impl Rows for [Option<Line<'_>>] {
    fn len(&self) -> usize {
        <[_]>::len(self)
    }

    fn line(&self, row: usize) -> Option<Line<'_>> {
        self.get(row).copied().flatten()
    }
}

/// A column of side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Old,
    New,
}

impl Line<'_> {
    /// The line is in `side`'s column, or anywhere with no side.
    fn on(&self, side: Option<Side>) -> bool {
        match side {
            None => true,
            Some(Side::Old) => self.old.is_some(),
            Some(Side::New) => self.new.is_some(),
        }
    }

    fn id(&self) -> (Option<u32>, Option<u32>) {
        (self.old, self.new)
    }
}

/// The lines a comment is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The column it was picked in, in side by side.
    pub side: Option<Side>,
    /// Its first and last lines' old and new numbers.
    pub first: (Option<u32>, Option<u32>),
    pub last: (Option<u32>, Option<u32>),
    /// The text of its lines on its side.
    pub lines: Vec<String>,
    /// Where it is in its file, as the prompt cites it: `12-14`,
    /// `12 (+2 removed)`, `7-8 (removed)` or `7 (old file)`.
    pub range: String,
    /// Its lines as a diff prints them, at most [`QUOTED`] and then `…`.
    pub excerpt: Vec<String>,
}

/// The lines from row `a` to row `b` that are on `side`, as an anchor;
/// none if no line of them is.
pub fn anchor(
    rows: &(impl Rows + ?Sized),
    a: usize,
    b: usize,
    side: Option<Side>,
) -> Option<Anchor> {
    let picked: Vec<Line> = (a..=b)
        .filter_map(|row| rows.line(row))
        .filter(|line| line.on(side))
        .collect();
    let (first, last) = (picked.first()?, picked.last()?);
    let news: Vec<u32> = picked.iter().filter_map(|l| l.new).collect();
    let olds: Vec<u32> = picked.iter().filter_map(|l| l.old).collect();
    let old = side == Some(Side::Old) || news.is_empty();
    let numbers = if old { &olds } else { &news };
    let mut range = match (numbers.first(), numbers.last()) {
        (Some(lo), Some(hi)) if lo != hi => format!("{lo}-{hi}"),
        (Some(lo), _) => lo.to_string(),
        (None, _) => String::new(),
    };
    // New-file numbers can't name removed lines, so a range that has some
    // counts them.
    let removed = picked.iter().filter(|l| l.sign == Sign::Removed).count();
    if !old && removed > 0 {
        range.push_str(&format!(" (+{removed} removed)"));
    } else if old && removed == picked.len() {
        range.push_str(" (removed)");
    } else if old {
        range.push_str(" (old file)");
    }
    let mut excerpt: Vec<String> = picked
        .iter()
        .map(|l| {
            let sign = match l.sign {
                Sign::Added => '+',
                Sign::Removed => '-',
                Sign::Same => ' ',
            };
            format!("{sign}{}", l.text)
        })
        .collect();
    if excerpt.len() > QUOTED {
        excerpt.truncate(QUOTED - 1);
        excerpt.push("…".into());
    }
    Some(Anchor {
        side,
        first: first.id(),
        last: last.id(),
        lines: picked.iter().map(|l| l.text.to_owned()).collect(),
        range,
        excerpt,
    })
}

/// Where an anchor is in a file's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Its first and last rows.
    pub a: usize,
    pub b: usize,
    /// Its lines' text changed since it was written.
    pub stale: bool,
}

/// The row of the line numbered `id`.
pub fn row_of(rows: &(impl Rows + ?Sized), id: (Option<u32>, Option<u32>)) -> Option<usize> {
    (0..rows.len()).find(|&row| rows.line(row).is_some_and(|l| l.id() == id))
}

/// The row of the line numbered `line` in the new file, or of the line
/// of the new file nearest it; none if no row has a line of the new file.
pub fn nearest_row(rows: &(impl Rows + ?Sized), line: u32) -> Option<usize> {
    (0..rows.len())
        .filter_map(|row| Some((row, rows.line(row)?.new?)))
        .min_by_key(|(_, new)| new.abs_diff(line))
        .map(|(row, _)| row)
}

/// Where `anchor` is in `rows`: none when its lines aren't in them.
pub fn place(rows: &(impl Rows + ?Sized), anchor: &Anchor) -> Option<Placed> {
    let a = row_of(rows, anchor.first)?;
    let b = (a..rows.len()).find(|&row| rows.line(row).is_some_and(|l| l.id() == anchor.last))?;
    let lines = (a..=b)
        .filter_map(|row| rows.line(row))
        .filter(|l| l.on(anchor.side))
        .map(|l| l.text);
    let stale = !lines.eq(anchor.lines.iter().map(String::as_str));
    Some(Placed { a, b, stale })
}

/// Row `row`, drawn in column `column` (none when stacked), is one of the
/// lines of the anchor placed at `placed` and picked on `side`.
pub fn covers(
    rows: &(impl Rows + ?Sized),
    placed: Placed,
    side: Option<Side>,
    row: usize,
    column: Option<Side>,
) -> bool {
    !placed.stale
        && (placed.a..=placed.b).contains(&row)
        && rows.line(row).is_some_and(|l| l.on(side))
        && (column.is_none() || side.is_none() || side == column)
}

/// The row a pick that started at row `from` reaches when the pointer is
/// at row `to`: kept in the hunk it started in, since lines past a gap
/// aren't next to it.
pub fn reach(rows: &(impl Rows + ?Sized), from: usize, to: usize) -> usize {
    let Some(hunk) = rows.line(from).map(|l| l.hunk) else {
        return from;
    };
    let within = |row: usize| rows.line(row).is_some_and(|l| l.hunk == hunk);
    let mut to = to.min(rows.len().saturating_sub(1));
    while to > from && !within(to) {
        to -= 1;
    }
    while to < from && !within(to) {
        to += 1;
    }
    to
}

/// One row of side by side: a removed or same line on the left, an added
/// or same line on the right, either empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub old: Option<usize>,
    pub new: Option<usize>,
}

/// `rows` side by side: each run of removed lines beside the added run
/// after it, a line on both sides in both, a gap as a pair of nothing.
pub fn pairs(rows: &(impl Rows + ?Sized)) -> Vec<Pair> {
    let mut out = Vec::new();
    let mut row = 0;
    let sign = |row: usize| rows.line(row).map(|l| l.sign);
    while row < rows.len() {
        match sign(row) {
            Some(Sign::Removed | Sign::Added) => {
                let removed = row;
                while sign(row) == Some(Sign::Removed) {
                    row += 1;
                }
                let added = row;
                while sign(row) == Some(Sign::Added) {
                    row += 1;
                }
                let (olds, news) = (added - removed, row - added);
                out.extend((0..olds.max(news)).map(|k| Pair {
                    old: (k < olds).then_some(removed + k),
                    new: (k < news).then_some(added + k),
                }));
            }
            Some(Sign::Same) => {
                out.push(Pair {
                    old: Some(row),
                    new: Some(row),
                });
                row += 1;
            }
            None => {
                out.push(Pair {
                    old: Some(row),
                    new: Some(row),
                });
                row += 1;
            }
        }
    }
    out
}

/// Directories whose files are tests, fixtures or snapshots.
const TEST_DIRS: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "spec",
    "specs",
    "e2e",
    "fixture",
    "fixtures",
    "testdata",
    "__snapshots__",
    "snapshots",
    "__mocks__",
    "mock",
    "mocks",
];

/// `path` is a test file: in a test or fixture directory, or named as
/// tests are (`*.test.*`, `*.spec.*`, `*_test.*`, `test_*.py`,
/// `conftest.py`, `*.snap`). t3code's rule, cut to what a worktree holds.
pub fn is_test(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let name = parts.pop().unwrap_or_default().to_lowercase();
    if parts.iter().any(|dir| TEST_DIRS.contains(dir)) {
        return true;
    }
    if name == "conftest.py" || name.ends_with(".snap") {
        return true;
    }
    if name.len() > "test_.py".len() && name.starts_with("test_") && name.ends_with(".py") {
        return true;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty()
        && [".test", ".spec", ".e2e", "_test", "_tests", "_spec"]
            .iter()
            .any(|end| stem.ends_with(end) && stem.len() > end.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows from a patch's lines: `@@` for a gap, then a sign and text.
    fn rows(patch: &[&'static str], start: (u32, u32)) -> Vec<Option<Line<'static>>> {
        let (mut old, mut new) = start;
        let mut hunk = 0;
        let mut out = Vec::new();
        for line in patch {
            if let Some(at) = line.strip_prefix("@@") {
                let (o, n) = at.trim().split_once(' ').unwrap();
                (old, new) = (o.parse().unwrap(), n.parse().unwrap());
                hunk += 1;
                out.push(None);
                continue;
            }
            let (sign, text) = line.split_at(1);
            let sign = match sign {
                "+" => Sign::Added,
                "-" => Sign::Removed,
                _ => Sign::Same,
            };
            out.push(Some(Line {
                sign,
                old: (sign != Sign::Added).then_some(old),
                new: (sign != Sign::Removed).then_some(new),
                hunk,
                text,
            }));
            old += u32::from(sign != Sign::Added);
            new += u32::from(sign != Sign::Removed);
        }
        out
    }

    fn sample() -> Vec<Option<Line<'static>>> {
        rows(
            &[
                " fn a() {",
                "-    old();",
                "-    older();",
                "+    new();",
                " }",
                "@@ 40 41",
                " fn b() {",
                "+    b();",
                " }",
            ],
            (10, 10),
        )
    }

    #[test]
    fn a_range_cites_new_numbers_and_counts_the_removed_lines_in_it() {
        let rows = sample();
        let one = anchor(&rows[..], 3, 3, None).unwrap();
        assert_eq!(one.range, "11");
        assert_eq!(one.excerpt, ["+    new();"]);
        let mixed = anchor(&rows[..], 0, 4, None).unwrap();
        assert_eq!(mixed.range, "10-12 (+2 removed)");
        assert_eq!(mixed.first, (Some(10), Some(10)));
        assert_eq!(mixed.last, (Some(13), Some(12)));
    }

    #[test]
    fn removed_lines_alone_cite_old_numbers_as_does_the_old_column() {
        let rows = sample();
        assert_eq!(
            anchor(&rows[..], 1, 2, None).unwrap().range,
            "11-12 (removed)"
        );
        let old = anchor(&rows[..], 0, 2, Some(Side::Old)).unwrap();
        assert_eq!(old.range, "10-12 (old file)");
        // The added line isn't in the old column.
        let skipped = anchor(&rows[..], 2, 4, Some(Side::Old)).unwrap();
        assert_eq!(skipped.lines, ["    older();", "}"]);
        assert_eq!(
            anchor(&rows[..], 1, 2, Some(Side::Old)).unwrap().range,
            "11-12 (removed)"
        );
        assert_eq!(anchor(&rows[..], 3, 3, Some(Side::Old)), None);
    }

    #[test]
    fn a_long_range_quotes_seven_lines_then_an_ellipsis() {
        let lines: Vec<&'static str> =
            ["+a", "+b", "+c", "+d", "+e", "+f", "+g", "+h", "+i"].into();
        let rows = rows(&lines, (1, 1));
        let long = anchor(&rows[..], 0, 8, None).unwrap();
        assert_eq!(long.range, "1-9");
        assert_eq!(long.excerpt.len(), 8);
        assert_eq!(long.excerpt[7], "…");
        assert_eq!(anchor(&rows[..], 0, 7, None).unwrap().excerpt.len(), 8);
    }

    #[test]
    fn an_anchor_finds_its_lines_wherever_they_are_and_goes_stale_when_they_change() {
        let rows = sample();
        let on = anchor(&rows[..], 6, 7, None).unwrap();
        // The same lines with another hunk shown before them.
        let mut more = rows.clone();
        more.splice(0..0, [None, None]);
        assert_eq!(
            place(&more[..], &on),
            Some(Placed {
                a: 8,
                b: 9,
                stale: false
            })
        );
        // Their text changed.
        let edited = self::rows(&["@@ 40 41", " fn b() {", "+    c();"], (1, 1));
        assert_eq!(
            place(&edited[..], &on),
            Some(Placed {
                a: 1,
                b: 2,
                stale: true
            })
        );
        // Not in the diff.
        let other = self::rows(&[" x", "+y"], (1, 1));
        assert_eq!(place(&other[..], &on), None);
    }

    #[test]
    fn a_comment_covers_its_lines_in_its_column_only() {
        let rows = sample();
        let on = anchor(&rows[..], 2, 4, Some(Side::Old)).unwrap();
        let placed = place(&rows[..], &on).unwrap();
        assert!(covers(&rows[..], placed, on.side, 2, Some(Side::Old)));
        assert!(!covers(&rows[..], placed, on.side, 3, None));
        assert!(covers(&rows[..], placed, on.side, 4, Some(Side::Old)));
        assert!(!covers(&rows[..], placed, on.side, 4, Some(Side::New)));
        assert!(!covers(&rows[..], placed, on.side, 5, None));
    }

    #[test]
    fn a_pick_stays_in_the_hunk_it_started_in() {
        let rows = sample();
        assert_eq!(reach(&rows[..], 1, 3), 3);
        assert_eq!(reach(&rows[..], 1, 8), 4);
        assert_eq!(reach(&rows[..], 7, 0), 6);
        assert_eq!(reach(&rows[..], 7, 99), 8);
    }

    #[test]
    fn side_by_side_pairs_each_removed_run_with_the_added_run_after_it() {
        let rows = sample();
        let pair = |old, new| Pair { old, new };
        assert_eq!(
            pairs(&rows[..]),
            [
                pair(Some(0), Some(0)),
                pair(Some(1), Some(3)),
                pair(Some(2), None),
                pair(Some(4), Some(4)),
                pair(Some(5), Some(5)),
                pair(Some(6), Some(6)),
                pair(None, Some(7)),
                pair(Some(8), Some(8)),
            ]
        );
    }

    #[test]
    fn test_files_are_known_by_their_directory_or_their_name() {
        for path in [
            "tests/login.rs",
            "crates/app/tests/x.rs",
            "src/__tests__/a.ts",
            "pkg/testdata/in.json",
            "web/login.test.tsx",
            "web/Login.Spec.ts",
            "src/parse_test.go",
            "src/parse_tests.rs",
            "py/test_parse.py",
            "py/conftest.py",
            "ui/__snapshots__/a.snap",
            "ui/a.snap",
        ] {
            assert!(is_test(path), "{path}");
        }
        for path in [
            "src/testing.rs",
            "src/contest.py",
            "src/test.rs",
            "latest/a.rs",
            "src/test_.py",
            "README.md",
            ".test",
        ] {
            assert!(!is_test(path), "{path}");
        }
    }
}
