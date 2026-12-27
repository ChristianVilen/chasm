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

/// Row `row` of a file's diff as comments see it; none for the gap
/// between hunks.
pub fn line(rows: &Prepared, row: usize) -> Option<Line<'_>> {
    let Some(Row::Line { sign, at, hunk, .. }) = rows.rows.get(row) else {
        return None;
    };
    Some(Line {
        sign: *sign,
        old: at.0,
        new: at.1,
        hunk: *hunk,
        text: rows.text(row)?,
    })
}

/// A column of side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
pub fn anchor(rows: &Prepared, a: usize, b: usize, side: Option<Side>) -> Option<Anchor> {
    let picked: Vec<Line> = (a..=b)
        .filter_map(|row| line(rows, row))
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
pub fn row_of(rows: &Prepared, id: (Option<u32>, Option<u32>)) -> Option<usize> {
    (0..rows.rows.len()).find(|&row| line(rows, row).is_some_and(|l| l.id() == id))
}

/// The row of the line numbered `number` in the new file, or of the line
/// of the new file nearest it; none if no row has a line of the new file.
pub fn nearest_row(rows: &Prepared, number: u32) -> Option<usize> {
    (0..rows.rows.len())
        .filter_map(|row| Some((row, line(rows, row)?.new?)))
        .min_by_key(|(_, new)| new.abs_diff(number))
        .map(|(row, _)| row)
}

/// Where `anchor` is in `rows`: none when its lines aren't in them.
pub fn place(rows: &Prepared, anchor: &Anchor) -> Option<Placed> {
    let a = row_of(rows, anchor.first)?;
    let b =
        (a..rows.rows.len()).find(|&row| line(rows, row).is_some_and(|l| l.id() == anchor.last))?;
    let lines = (a..=b)
        .filter_map(|row| line(rows, row))
        .filter(|l| l.on(anchor.side))
        .map(|l| l.text);
    let stale = !lines.eq(anchor.lines.iter().map(String::as_str));
    Some(Placed { a, b, stale })
}

/// Where `anchor` is in `rows` by its numbers in the new file alone, for
/// rows of a diff against another old file: none if an end of it is only
/// in the old one.
pub fn place_new(rows: &Prepared, anchor: &Anchor) -> Option<Placed> {
    if anchor.side == Some(Side::Old) {
        return None;
    }
    let row = |number: u32| {
        (0..rows.rows.len()).find(|&row| line(rows, row).is_some_and(|l| l.new == Some(number)))
    };
    let (a, b) = (row(anchor.first.1?)?, row(anchor.last.1?)?);
    let lines = (a..=b)
        .filter_map(|row| line(rows, row))
        .filter(|l| l.on(anchor.side))
        .map(|l| l.text);
    let stale = !lines.eq(anchor.lines.iter().map(String::as_str));
    Some(Placed { a, b, stale })
}

/// The first and last rows of the lines `anchor` was written on, by their
/// text: none if it is there more than once, or is blank.
pub fn find(rows: &Prepared, anchor: &Anchor) -> Option<(usize, usize)> {
    if anchor.lines.iter().all(|l| l.trim().is_empty()) {
        return None;
    }
    let lines: Vec<(usize, Line)> = (0..rows.rows.len())
        .filter_map(|row| Some((row, line(rows, row)?)))
        .filter(|(_, l)| l.on(anchor.side))
        .collect();
    let mut found = lines.windows(anchor.lines.len()).filter(|run| {
        run[0].1.hunk == run[run.len() - 1].1.hunk
            && (run.iter().map(|(_, l)| l.text)).eq(anchor.lines.iter().map(String::as_str))
    });
    let run = found.next()?;
    (found.next().is_none()).then(|| (run[0].0, run[run.len() - 1].0))
}

/// Row `row`, drawn in column `column` (none when stacked), is one of the
/// lines of the anchor placed at `placed` and picked on `side`.
pub fn covers(
    rows: &Prepared,
    placed: Placed,
    side: Option<Side>,
    row: usize,
    column: Option<Side>,
) -> bool {
    !placed.stale
        && (placed.a..=placed.b).contains(&row)
        && line(rows, row).is_some_and(|l| l.on(side))
        && (column.is_none() || side.is_none() || side == column)
}

/// The row a pick that started at row `from` reaches when the pointer is
/// at row `to`: kept in the hunk it started in, since lines past a gap
/// aren't next to it.
pub fn reach(rows: &Prepared, from: usize, to: usize) -> usize {
    let Some(hunk) = line(rows, from).map(|l| l.hunk) else {
        return from;
    };
    let within = |row: usize| line(rows, row).is_some_and(|l| l.hunk == hunk);
    let mut to = to.min(rows.rows.len().saturating_sub(1));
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
/// after it, lines alike in one row, a line on both sides in both, a gap as
/// a pair of nothing.
pub fn pairs(rows: &Prepared) -> Vec<Pair> {
    let mut out = Vec::new();
    let mut row = 0;
    let sign = |row: usize| line(rows, row).map(|l| l.sign);
    while row < rows.rows.len() {
        match sign(row) {
            Some(sign @ (Sign::Removed | Sign::Added)) => match rows.beside(row) {
                Some(block) => {
                    let from = out.len();
                    out.extend(block.map(|(old, new)| Pair { old, new }));
                    row += (out[from..].iter())
                        .map(|p| usize::from(p.old.is_some()) + usize::from(p.new.is_some()))
                        .sum::<usize>();
                }
                // Lines only one side has.
                None => {
                    out.push(match sign {
                        Sign::Removed => Pair {
                            old: Some(row),
                            new: None,
                        },
                        _ => Pair {
                            old: None,
                            new: Some(row),
                        },
                    });
                    row += 1;
                }
            },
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

/// Changed lines a hunk of a modified file holds, as an estimate: the
/// count that best fits typical edits to code.
const LINES_PER_HUNK: u64 = 16;

/// git's lines of context either side of a hunk's changes.
const CONTEXT: u64 = 3;

/// Rows a patch read is cut to; chasmd cuts at the same.
const MOST_ROWS: u64 = 20_000;

/// The rows a file's diff will likely have, from its status and its
/// lines `(added, deleted)`, before its patch is read: stacked, or side
/// by side, where a deleted line and an added one share a row. A new or
/// deleted file is one hunk with no context; a modified one has
/// [`CONTEXT`] either side of each hunk, and a row for the unchanged lines
/// between hunks, before the first and after the last.
pub fn estimated_rows(status: char, (added, deleted): (u64, u64), split: bool) -> usize {
    let changed = match split {
        true => added.max(deleted),
        false => added + deleted,
    };
    let rows = match status {
        'A' | 'D' => changed,
        _ => {
            let hunks = (added + deleted).div_ceil(LINES_PER_HUNK).max(1);
            changed + hunks * 2 * CONTEXT + (hunks + 1)
        }
    };
    rows.clamp(1, MOST_ROWS) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::diff::patch_hunks;

    #[test]
    fn rows_are_estimated_from_the_lines_counted() {
        // A new file is its lines.
        assert_eq!(estimated_rows('A', (40, 0), false), 40);
        assert_eq!(estimated_rows('D', (0, 12), true), 12);
        // A small change is one hunk with context either side.
        assert_eq!(estimated_rows('M', (2, 0), false), 2 + 6 + 2);
        assert_eq!(estimated_rows('M', (1, 1), false), 2 + 6 + 2);
        // Side by side, a deleted line and its replacement share a row.
        assert_eq!(estimated_rows('M', (1, 1), true), 1 + 6 + 2);
        // A larger one is several hunks, with a gap around each.
        assert_eq!(estimated_rows('M', (20, 12), false), 32 + 2 * 6 + 3);
        // Never nothing, and never past what is read.
        assert_eq!(estimated_rows('M', (0, 0), false), 6 + 2);
        assert_eq!(estimated_rows('A', (0, 0), false), 1);
        assert_eq!(estimated_rows('A', (90_000, 0), false), 20_000);
    }

    /// A modified file's estimate is the rows its patch prepares to when
    /// its hunks hold [`LINES_PER_HUNK`] changed lines each.
    #[test]
    fn estimate_matches_a_patch_of_typical_hunks() {
        let hunk: Vec<String> = (0..16)
            .map(|i| match i {
                3..8 => format!("-old {i}"),
                8..13 => format!("+new {i}"),
                _ => format!(" same {i}"),
            })
            .collect();
        let hunk: Vec<&str> = hunk.iter().map(String::as_str).collect();
        let patch = rows(&[((10, 10), &hunk), ((200, 200), &hunk)]);
        // And the unchanged lines before the first and after the last.
        assert_eq!(estimated_rows('M', (10, 10), false), patch.rows.len() + 2);
    }

    /// A diff of hunks, each its old and new start and its lines as a
    /// patch prints them, read as chasmd's patches are.
    fn rows(hunks: &[((u32, u32), &[&str])]) -> Prepared {
        let hunks: Vec<chasm_model::Hunk> = (hunks.iter())
            .map(|((old_start, new_start), lines)| chasm_model::Hunk {
                old_start: *old_start,
                new_start: *new_start,
                lines: lines.iter().map(|l| l.to_string()).collect(),
            })
            .collect();
        Prepared::new("a.rs", &patch_hunks(&hunks))
    }

    /// Two hunks, so a gap at row 5.
    fn sample() -> Prepared {
        rows(&[
            (
                (10, 10),
                &[
                    " fn a() {",
                    "-    old();",
                    "-    older();",
                    "+    new();",
                    " }",
                ],
            ),
            ((40, 41), &[" fn b() {", "+    b();", " }"]),
        ])
    }

    #[test]
    fn a_range_cites_new_numbers_and_counts_the_removed_lines_in_it() {
        let rows = sample();
        let one = anchor(&rows, 3, 3, None).unwrap();
        assert_eq!(one.range, "11");
        assert_eq!(one.excerpt, ["+    new();"]);
        let mixed = anchor(&rows, 0, 4, None).unwrap();
        assert_eq!(mixed.range, "10-12 (+2 removed)");
        assert_eq!(mixed.first, (Some(10), Some(10)));
        assert_eq!(mixed.last, (Some(13), Some(12)));
    }

    #[test]
    fn removed_lines_alone_cite_old_numbers_as_does_the_old_column() {
        let rows = sample();
        assert_eq!(anchor(&rows, 1, 2, None).unwrap().range, "11-12 (removed)");
        let old = anchor(&rows, 0, 2, Some(Side::Old)).unwrap();
        assert_eq!(old.range, "10-12 (old file)");
        // The added line isn't in the old column.
        let skipped = anchor(&rows, 2, 4, Some(Side::Old)).unwrap();
        assert_eq!(skipped.lines, ["    older();", "}"]);
        assert_eq!(
            anchor(&rows, 1, 2, Some(Side::Old)).unwrap().range,
            "11-12 (removed)"
        );
        assert_eq!(anchor(&rows, 3, 3, Some(Side::Old)), None);
    }

    #[test]
    fn a_long_range_quotes_seven_lines_then_an_ellipsis() {
        let lines = ["+a", "+b", "+c", "+d", "+e", "+f", "+g", "+h", "+i"];
        let rows = rows(&[((1, 1), &lines)]);
        let long = anchor(&rows, 0, 8, None).unwrap();
        assert_eq!(long.range, "1-9");
        assert_eq!(long.excerpt.len(), 8);
        assert_eq!(long.excerpt[7], "…");
        assert_eq!(anchor(&rows, 0, 7, None).unwrap().excerpt.len(), 8);
    }

    #[test]
    fn an_anchor_finds_its_lines_wherever_they_are_and_goes_stale_when_they_change() {
        let rows = sample();
        let on = anchor(&rows, 6, 7, None).unwrap();
        // The same lines with another hunk shown before them, and its gap.
        let more = self::rows(&[
            ((2, 2), &[" x"]),
            (
                (10, 10),
                &[
                    " fn a() {",
                    "-    old();",
                    "-    older();",
                    "+    new();",
                    " }",
                ],
            ),
            ((40, 41), &[" fn b() {", "+    b();", " }"]),
        ]);
        assert_eq!(
            place(&more, &on),
            Some(Placed {
                a: 8,
                b: 9,
                stale: false
            })
        );
        // Their text changed.
        let edited = self::rows(&[((40, 41), &[" fn b() {", "+    c();"])]);
        assert_eq!(
            place(&edited, &on),
            Some(Placed {
                a: 0,
                b: 1,
                stale: true
            })
        );
        // Not in the diff.
        let other = self::rows(&[((1, 1), &[" x", "+y"])]);
        assert_eq!(place(&other, &on), None);
    }

    #[test]
    fn a_comment_covers_its_lines_in_its_column_only() {
        let rows = sample();
        let on = anchor(&rows, 2, 4, Some(Side::Old)).unwrap();
        let placed = place(&rows, &on).unwrap();
        assert!(covers(&rows, placed, on.side, 2, Some(Side::Old)));
        assert!(!covers(&rows, placed, on.side, 3, None));
        assert!(covers(&rows, placed, on.side, 4, Some(Side::Old)));
        assert!(!covers(&rows, placed, on.side, 4, Some(Side::New)));
        assert!(!covers(&rows, placed, on.side, 5, None));
    }

    #[test]
    fn a_pick_stays_in_the_hunk_it_started_in() {
        let rows = sample();
        assert_eq!(reach(&rows, 1, 3), 3);
        assert_eq!(reach(&rows, 1, 8), 4);
        assert_eq!(reach(&rows, 7, 0), 6);
        assert_eq!(reach(&rows, 7, 99), 8);
    }

    #[test]
    fn side_by_side_pairs_each_removed_run_with_the_added_run_after_it() {
        let rows = sample();
        let pair = |old, new| Pair { old, new };
        assert_eq!(
            pairs(&rows),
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
