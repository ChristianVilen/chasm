//! One order over the pages several machines' histories were read to.

use std::cmp::Reverse;

use chasm_protocol::HistoryHit;

/// What is loaded of one machine's sessions, in the order it gave them.
pub struct Pages<'a> {
    pub rows: &'a [HistoryHit],
    /// More of them follow, and what comes after them waits for it, so
    /// that they don't show above rows already read.
    pub holds: bool,
}

/// The rows to show, each as its list's index and its own there: the
/// newest first, or with `best`, where the machines' scores don't compare,
/// each machine's best match, then each one's second. Ends where the next
/// row could be one not loaded yet.
pub fn merged(lists: &[Pages], best: bool) -> Vec<(usize, usize)> {
    let mut at = vec![0; lists.len()];
    let mut out = Vec::new();
    // One without rows has nothing to put them after.
    let ended = |at: &[usize]| {
        (lists.iter().zip(at)).any(|(l, &at)| l.holds && at > 0 && at == l.rows.len())
    };
    while !ended(&at) {
        // Each list's own order stays: only the first rows left compare.
        let first = (lists.iter().zip(&at).enumerate())
            .filter_map(|(ix, (l, &at))| Some((ix, at, l.rows.get(at)?)))
            .min_by_key(|(ix, at, hit)| {
                let rank = best.then_some((hit.missing.len(), *at));
                (rank, Reverse(hit.last_ms), *ix)
            });
        let Some((ix, row, _)) = first else {
            break;
        };
        out.push((ix, row));
        at[ix] += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use chasm_protocol::Harness;

    use super::*;

    fn hits(ages: &[i64]) -> Vec<HistoryHit> {
        (ages.iter())
            .map(|age| HistoryHit {
                profile: None,
                counts: None,
                harness: Harness::Claude,
                native_id: format!("s{age}"),
                title: String::new(),
                title_matches: Vec::new(),
                missing: Vec::new(),
                cwd: None,
                last_ms: 1000 - age,
                snippet: None,
                session: None,
                path: String::new(),
                resume_command: String::new(),
                no_fork: None,
                archived: None,
            })
            .collect()
    }

    fn ages(lists: &[(&[HistoryHit], bool)], best: bool) -> Vec<i64> {
        let pages: Vec<_> = (lists.iter())
            .map(|&(rows, holds)| Pages { rows, holds })
            .collect();
        (merged(&pages, best).into_iter())
            .map(|(list, row)| 1000 - lists[list].0[row].last_ms)
            .collect()
    }

    #[test]
    fn the_newest_of_every_machine_come_first() {
        let (a, b) = (hits(&[1, 4, 6]), hits(&[2, 3, 9]));
        assert_eq!(ages(&[(&a, false), (&b, false)], false), [1, 2, 3, 4, 6, 9]);
        // One machine's own order stays.
        let own = hits(&[5, 7, 1, 2]);
        assert_eq!(ages(&[(&own, true)], false), [5, 7, 1, 2]);
    }

    #[test]
    fn rows_past_what_a_machine_loaded_wait_for_its_next_page() {
        let (a, b) = (hits(&[1, 4]), hits(&[2, 3, 5, 9]));
        assert_eq!(ages(&[(&a, true), (&b, false)], false), [1, 2, 3, 4]);
        assert_eq!(ages(&[(&a, false), (&b, true)], false), [1, 2, 3, 4, 5, 9]);
        // A machine without a row yet holds none back.
        assert_eq!(ages(&[(&[], true), (&b, false)], false), [2, 3, 5, 9]);
    }

    #[test]
    fn the_best_matches_of_each_machine_take_turns() {
        let (mut a, b) = (hits(&[8, 1, 7]), hits(&[5, 6]));
        assert_eq!(ages(&[(&a, false), (&b, false)], true), [5, 8, 1, 6, 7]);
        // One that lacks a word of the query comes after those that don't.
        a[0].missing = vec!["yak".into()];
        a[1].missing = vec!["yak".into()];
        a[2].missing = vec!["yak".into()];
        assert_eq!(ages(&[(&a, false), (&b, false)], true), [5, 6, 8, 1, 7]);
    }
}
