//! The two sides of a conflict git left in a file, read off its markers.

use super::review;
use crate::chat::diff::{Prepared, Sign};

/// Rows looked back over for the marker that opened a conflict.
const LOOK_BACK: usize = 2000;

/// The version of the lines in conflict a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// What HEAD has: in a rebase, the base with the commits moved so far.
    Head,
    /// What both came from, which git writes only when set to.
    Before,
    /// What the commit being applied has.
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The marker above a version.
    Label(Version),
    Line(Version),
    /// The marker that closes the conflict.
    End,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Open,
    Before,
    Middle,
    Close,
}

fn marker(text: &str) -> Option<Marker> {
    let first = text.chars().next()?;
    let rest = text.get(7..)?;
    if !text.starts_with(&first.to_string().repeat(7)) {
        return None;
    }
    match first {
        '=' if rest.trim_end().is_empty() => Some(Marker::Middle),
        _ if !(rest.trim_end().is_empty() || rest.starts_with(' ')) => None,
        '<' => Some(Marker::Open),
        '|' => Some(Marker::Before),
        '>' => Some(Marker::Close),
        _ => None,
    }
}

/// What row `row` of a file in conflict is; none outside a conflict.
pub fn part(rows: &Prepared, row: usize) -> Option<Part> {
    // A line that is gone from the file is in neither version.
    let read = |row: usize| review::line(rows, row).filter(|line| line.sign != Sign::Removed);
    let here = read(row)?;
    let this = marker(here.text);
    if this == Some(Marker::Open) {
        return Some(Part::Label(Version::Head));
    }
    // A gap between hunks can cut the lines both have, but never a marker.
    let mut above = (row.saturating_sub(LOOK_BACK)..row)
        .rev()
        .filter_map(|row| marker(read(row)?.text));
    let within = above.next()?;
    // A rule under a heading looks like the middle of one never opened.
    if within != Marker::Open
        && above.find(|m| matches!(m, Marker::Open | Marker::Close)) != Some(Marker::Open)
    {
        return None;
    }
    match (within, this) {
        (Marker::Close, _) => None,
        (_, Some(Marker::Close)) => Some(Part::End),
        (Marker::Open, Some(Marker::Before)) => Some(Part::Label(Version::Before)),
        (Marker::Open | Marker::Before, Some(Marker::Middle)) => Some(Part::Label(Version::Commit)),
        (Marker::Open, _) => Some(Part::Line(Version::Head)),
        (Marker::Before, _) => Some(Part::Line(Version::Before)),
        (Marker::Middle, _) => Some(Part::Line(Version::Commit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(lines: &[&str]) -> Vec<Option<Part>> {
        let hunk = chasm_model::Hunk {
            old_start: 1,
            new_start: 1,
            lines: lines.iter().map(|l| l.to_string()).collect(),
        };
        let rows = Prepared::new("a.rs", &crate::chat::diff::patch_hunks(&[hunk]));
        (0..lines.len()).map(|row| part(&rows, row)).collect()
    }

    #[test]
    fn the_markers_split_a_conflict_into_its_versions() {
        use Version::*;
        let (label, line) = (|v| Some(Part::Label(v)), |v| Some(Part::Line(v)));
        let read = parts(&[
            " above",
            "+<<<<<<< HEAD",
            " theirs",
            "-gone",
            "+=======",
            "+ours",
            "+>>>>>>> 7027ad0 (wait)",
            " below",
        ]);
        let end = Some(Part::End);
        let want = [
            None,
            label(Head),
            line(Head),
            None,
            label(Commit),
            line(Commit),
            end,
            None,
        ];
        assert_eq!(read, want);

        let read = parts(&[
            "+<<<<<<< HEAD",
            "+||||||| 1a2b3c4",
            "+old",
            "+=======",
            "+>>>>>>> x",
        ]);
        let want = [label(Head), label(Before), line(Before), label(Commit), end];
        assert_eq!(read, want);
    }

    #[test]
    fn a_rule_in_a_file_is_no_marker() {
        assert_eq!(
            parts(&["+Title", "+=======", "+>>>>>>>>>> more"]),
            [None; 3]
        );
    }
}
