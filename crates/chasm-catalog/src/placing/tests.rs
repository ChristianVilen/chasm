use proptest::prelude::*;

use super::*;

fn lines(line: u32, start: Option<u32>, hunk: &str) -> Lines {
    Lines {
        old: false,
        start,
        line,
        commit: None,
        hunk: hunk.to_owned(),
    }
}

fn span(old: std::ops::Range<usize>, new: std::ops::Range<usize>) -> Span {
    Span { old, new }
}

#[test]
fn a_range_counts_only_if_its_text_is_the_hunks() {
    let file = ["a", "b", "c", "d"];
    let hunk = "@@ -1,3 +1,4 @@\n a\n-x\n+b\n+c";
    assert_eq!(written_on(&file, &lines(3, Some(2), hunk)), Some((1, 2)));
    // A first line GitHub kept from before is no reason to lose the last.
    let short = "@@ -1 +1 @@\n+c";
    assert_eq!(written_on(&file, &lines(3, Some(1), short)), Some((2, 2)));
    // The text there is another.
    assert_eq!(written_on(&file, &lines(4, None, hunk)), None);
    assert_eq!(written_on(&file, &lines(9, None, hunk)), None);
    assert_eq!(written_on(&file, &lines(0, None, hunk)), None);
}

#[test]
fn line_endings_and_a_missing_last_newline_are_no_other_text() {
    let hunk = "@@ -0,0 +1,2 @@\n+a\r\n+b\n\\ No newline at end of file";
    assert_eq!(
        written_on(&["a", "b"], &lines(2, Some(1), hunk)),
        Some((0, 1))
    );
}

/// With `X` gone, the line put in could be any of the three.
#[test]
fn a_change_in_between_does_not_hide_a_copy() {
    let before = ["a", "X", "a", "b"];
    let after = ["a", "a", "a", "b"];
    let above = [span(0..0, 0..1), span(1..2, 2..2)];
    assert_eq!(carry(&before, &after, &above, 2, 2), None);
    let below = [span(1..2, 1..1), span(3..3, 2..3)];
    assert_eq!(carry(&before, &after, &below, 2, 2), None);
}

#[test]
fn a_line_between_changed_ones_is_not_certain() {
    let before = ["a", "}", "c"];
    let after = ["A", "}", "C"];
    let spans = [span(0..1, 0..1), span(2..3, 2..3)];
    assert_eq!(carry(&before, &after, &spans, 1, 1), None);
}

/// A file and what became of it: runs kept, and runs of lines taken out
/// and put in between them.
fn edited() -> impl Strategy<Value = (Vec<u32>, Vec<u32>, Vec<Span>)> {
    let step = (1usize..5, 0usize..3, 0usize..3);
    (proptest::collection::vec(step, 1..6), 0usize..5).prop_map(|(steps, tail)| {
        let (mut before, mut after, mut spans) = (Vec::new(), Vec::new(), Vec::new());
        let mut next = 0;
        let mut line = || {
            next += 1;
            next
        };
        for (kept, out, into) in steps {
            for _ in 0..kept {
                let line = line();
                before.push(line);
                after.push(line);
            }
            let (old, new) = (before.len(), after.len());
            before.extend((0..out).map(|_| line()));
            after.extend((0..into).map(|_| line()));
            if out + into > 0 {
                spans.push(span(old..before.len(), new..after.len()));
            }
        }
        for _ in 0..tail {
            let line = line();
            before.push(line);
            after.push(line);
        }
        (before, after, spans)
    })
}

proptest! {
    /// Where every line is another, the lines found are the ones asked
    /// for, and they are found unless they or both around them changed.
    #[test]
    fn lines_found_are_the_ones_written_on(
        (before, after, spans) in edited(),
        at in any::<proptest::sample::Index>(),
        len in 0usize..4,
    ) {
        let first = at.index(before.len());
        let last = (first + len).min(before.len() - 1);
        let text = |lines: &[u32]| lines.iter().map(u32::to_string).collect::<Vec<_>>();
        let (old, new) = (text(&before), text(&after));
        let (old, new): (Vec<&str>, Vec<&str>) = (
            old.iter().map(String::as_str).collect(),
            new.iter().map(String::as_str).collect(),
        );
        let found = carry(&old, &new, &spans, first, last);
        if let Some((a, b)) = found {
            prop_assert_eq!(&after[a as usize - 1..b as usize], &before[first..=last]);
        }
        let whole = after.windows(last - first + 1).any(|w| w == &before[first..=last]);
        let wider = &before[first.saturating_sub(1)..(last + 2).min(before.len())];
        let around = after.windows(wider.len()).any(|w| w == wider);
        prop_assert!(whole || found.is_none());
        prop_assert!(!around || found.is_some());
    }

    /// Of few different lines, git can put a change in several places. The
    /// lines are found in the same place whichever it took, or nowhere.
    #[test]
    fn the_place_does_not_hang_on_where_git_puts_a_change(
        before in proptest::collection::vec(0u8..3, 2..12),
        added in proptest::collection::vec(0u8..3, 1..5),
        at in any::<proptest::sample::Index>(),
        line in any::<proptest::sample::Index>(),
        removes in any::<bool>(),
    ) {
        let at = at.index(before.len() + 1);
        let mut after = before.clone();
        after.splice(at..at, added.iter().copied());
        let n = added.len();
        // Every place that gives the same text.
        let places: Vec<usize> = (0..=before.len())
            .filter(|p| {
                let mut other = after.clone();
                other.drain(*p..p + n);
                other == before
            })
            .collect();
        let text = |lines: &[u8]| lines.iter().map(u8::to_string).collect::<Vec<_>>();
        let (short, long) = (text(&before), text(&after));
        let short: Vec<&str> = short.iter().map(String::as_str).collect();
        let long: Vec<&str> = long.iter().map(String::as_str).collect();
        let (from, to) = if removes { (&long, &short) } else { (&short, &long) };
        let line = line.index(from.len());
        let found: BTreeSet<_> = (places.iter())
            .map(|p| {
                let span = match removes {
                    true => span(*p..p + n, *p..*p),
                    false => span(*p..*p, *p..p + n),
                };
                carry(from, to, &[span], line, line)
            })
            .collect();
        prop_assert!(found.len() == 1 || places.len() == 1, "{found:?} of {places:?}");
    }
}
