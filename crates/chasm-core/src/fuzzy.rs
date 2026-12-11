//! Fuzzy matching for chasm's filter lists: a query matches a text as a
//! subsequence, ignoring case, so its characters may be spread across the
//! text's words and separators ("slackagentdev" finds "slack-agent-dev").
//!
//! Scores rank, best first: the whole text, separators aside; then a text
//! the query starts, the shorter the higher; then the rest by alignment,
//! matches at word starts and in runs over loose ones.

/// Each character matched.
const MATCH: i32 = 16;
/// A character matched at the start of a word.
const BOUNDARY: i32 = 24;
/// A character matched right after the one before.
const CONSECUTIVE: i32 = 16;
/// Each character skipped between two matched ones.
const GAP: i32 = 1;
/// Over the most any alignment of a query scores, per character.
const TIER: i32 = 64;
/// The query is the whole text, separators aside: over any prefix.
pub const EXACT: i32 = 8192;
/// The query starts the text, separators aside: over any other match,
/// less [`STEP`] for each character the text has beyond it.
const PREFIX: i32 = 4096;
/// How much worse a prefix match is per character beyond the query, and
/// the least difference between two scores that ranks one over the other
/// where ties go to recency.
pub const STEP: i32 = 32;

/// `text` lowercased without the separators `-`, `_`, `.` and space.
fn compact(text: &[char]) -> Vec<char> {
    text.iter()
        .copied()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .collect()
}

/// How well `query` matches `text` as a subsequence, ignoring case: the
/// best alignment's score, higher for matches at word starts and in runs,
/// lower for gaps. Ignoring the separators `-`, `_`, `.` and space, the
/// whole text scores highest, then a text the query starts, the shorter
/// the higher. `None` if it doesn't match; an empty query matches
/// everything equally.
pub fn score(query: &str, text: &str) -> Option<i32> {
    align(query, text, false).map(|(s, _)| s)
}

/// Which characters of `text`, by index, the best alignment of `query`
/// to it matches; none if it doesn't match.
pub fn positions(query: &str, text: &str) -> Vec<usize> {
    align(query, text, true)
        .map(|(_, at)| at)
        .unwrap_or_default()
}

/// [`score`], and with `trace` the characters it matched.
fn align(query: &str, text: &str, trace: bool) -> Option<(i32, Vec<usize>)> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let typed: Vec<char> = query.chars().map(lower).collect();
    // The query's separators match none of the text's in particular.
    let q = match compact(&typed) {
        q if q.is_empty() => typed,
        q => q,
    };
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let raw: Vec<char> = text.chars().collect();
    let t: Vec<char> = raw.iter().copied().map(lower).collect();
    if q.len() > t.len() {
        return None;
    }
    let bonus = |j: usize| {
        let boundary = j == 0
            || matches!(raw[j - 1], '/' | '-' | '_' | '.' | ':' | ' ')
            || (raw[j - 1].is_lowercase() && raw[j].is_uppercase());
        if boundary { BOUNDARY } else { 0 }
    };
    const NONE: i32 = i32::MIN / 2;
    // `row[j]`: the best score of the query so far with its last
    // character matched at `j`.
    let mut row: Vec<i32> = (0..t.len())
        .map(|j| {
            if t[j] == q[0] {
                MATCH + bonus(j) - (j as i32).min(8)
            } else {
                NONE
            }
        })
        .collect();
    // With `trace`, where each character's best alignment matched the
    // one before.
    let mut back: Vec<Vec<usize>> = Vec::new();
    for &qc in &q[1..] {
        let mut next = vec![NONE; t.len()];
        let mut from = vec![0; if trace { t.len() } else { 0 }];
        // The best of `row[k] + GAP * k` for `k` before the previous
        // character, to score a gap from it in constant time.
        let (mut far, mut far_at) = (NONE, 0);
        for j in 1..t.len() {
            if j >= 2 {
                let k = row[j - 2].saturating_add(GAP * (j as i32 - 2));
                if k > far {
                    (far, far_at) = (k, j - 2);
                }
            }
            if t[j] != qc {
                continue;
            }
            let run = row[j - 1].saturating_add(CONSECUTIVE);
            let gap = far.saturating_sub(GAP * (j as i32 - 1));
            let (best, at) = if run >= gap {
                (run, j - 1)
            } else {
                (gap, far_at)
            };
            if best > NONE / 2 {
                next[j] = best + MATCH + bonus(j);
                if trace {
                    from[j] = at;
                }
            }
        }
        row = next;
        if trace {
            back.push(from);
        }
    }
    let (end, best) = row
        .into_iter()
        .enumerate()
        .filter(|(_, s)| *s > NONE / 2)
        .max_by_key(|(j, s)| (*s, std::cmp::Reverse(*j)))?;
    let mut at = Vec::new();
    if trace {
        at.push(end);
        let mut j = end;
        for from in back.iter().rev() {
            j = from[j];
            at.push(j);
        }
        at.reverse();
    }
    // An exact or prefix match scores by its tier alone: where separators
    // fall in the text says nothing about how well it matches.
    let (whole, query) = (compact(&t), compact(&q));
    let base = TIER * q.len() as i32;
    let best = if whole == query {
        base + EXACT
    } else if whole.starts_with(&query) {
        let beyond = (whole.len() - query.len()) as i32;
        base + PREFIX - STEP * beyond.min(PREFIX / STEP / 2)
    } else {
        best
    };
    Some((best, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_favour_whole_starts_runs_and_word_starts() {
        assert!(score("compact", "compact") > score("comp", "compact"));
        assert!(score("comp", "compact") > score("cmpt", "compact"));
        assert!(score("cmpt", "compact").is_some());
        assert_eq!(score("x", "compact"), None);
        assert_eq!(score("compacts", "compact"), None);
        // Case doesn't matter.
        assert_eq!(score("EXP", "Explore"), score("exp", "explore"));
        // Word starts beat letters inside words.
        assert!(score("fd", "frontend-design") > score("fd", "elfdom"));
        assert!(score("gp", "general-purpose") > score("gp", "debug-panel"));
        assert_eq!(score("", "anything"), Some(0));
        assert!(score("İ", "İ").is_some());
        // Separators aside: the whole text, then one it starts, shortest
        // first, then any other match, however its boundaries fall.
        let exact = score("acmeagent", "acme-agent");
        let short = score("acmeagent", "acme-agent-dev");
        let long = score("acmeagent", "acme-agent-temp-copy");
        let inside = score("acmeagent", "ds-acme-agent");
        assert!(
            exact > short && short > long && long > inside,
            "{exact:?} {short:?} {long:?} {inside:?}"
        );
        assert_eq!(score("acme_agent", "Acme.Agent"), exact);
    }

    #[test]
    fn a_query_matches_across_separators() {
        for text in [
            "slack-agent-dev",
            "slack_agent_dev",
            "slack/agent/dev",
            "slack.agent.dev",
            "slack agent dev",
        ] {
            assert!(score("slackagentdev", text).is_some(), "{text}");
        }
        assert_eq!(score("slackagentdev", "slack-agent"), None);
    }

    #[test]
    fn exact_then_prefix_then_word_starts_then_loose() {
        let q = "sad";
        let exact = score(q, "s-a-d");
        let prefix = score(q, "sad-panda");
        let boundary = score(q, "slack-agent-dev");
        let loose = score(q, "seashade");
        assert!(
            exact > prefix && prefix > boundary && boundary > loose,
            "{exact:?} {prefix:?} {boundary:?} {loose:?}"
        );
    }

    #[test]
    fn positions_mark_the_matched_characters() {
        assert_eq!(
            positions("slackagentdev", "slack-agent-dev"),
            [0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 12, 13, 14]
        );
        // Word starts are preferred over earlier letters inside words.
        assert_eq!(positions("sad", "slack-agent-dev"), [0, 6, 12]);
        assert!(positions("x", "slack-agent-dev").is_empty());
    }
}
