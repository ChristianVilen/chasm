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

/// How well `query` matches `text` as a subsequence, ignoring case: the
/// best alignment's score, higher for matches at word starts and in runs,
/// lower for gaps. Ignoring the separators `-`, `_`, `.` and space, the
/// whole text scores highest, then a text the query starts, the shorter
/// the higher. `None` if it doesn't match; an empty query matches
/// everything equally.
pub fn score(query: &str, text: &str) -> Option<i32> {
    Matcher::new(query).score(text)
}

/// Which characters of `text`, by index, the best alignment of `query`
/// to it matches; none if it doesn't match.
pub fn positions(query: &str, text: &str) -> Vec<usize> {
    Matcher::new(query).positions(text)
}

/// How a query's characters fall in a text, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fit {
    /// Spread over the text, some of it inside words: "test" in
    /// "Troubleshooting".
    Scattered,
    /// In runs that each start a word: "sad" in "slack-agent-dev".
    Initials,
    /// In one run inside a word, separators aside: "est" in "test".
    Inside,
    /// In one run starting a word, separators aside: "repo" in
    /// "test-repo".
    WordStart,
    /// The text starts with it, separators aside.
    Prefix,
    /// It is the whole text, separators aside.
    Whole,
}

/// How a query matches a text: how it falls, its [`score`], and the
/// characters it matched, by index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub fit: Fit,
    pub score: i32,
    pub at: Vec<usize>,
}

/// How `query` matches `text`, ignoring case; `None` if it doesn't. A
/// run of the query's characters in the text, separators skipped, is
/// matched where it starts a word if it does anywhere, else where it
/// first is; otherwise the characters are [`positions`]'. An empty
/// query matches everything whole.
pub fn find(query: &str, text: &str) -> Option<Found> {
    Matcher::new(query).find(text)
}

/// How well a row of several texts matches a query of several words, the
/// greatest best: how its weakest word falls, how weighty the texts are that
/// the words matched, then their scores, a [`STEP`] apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    fit: Fit,
    weight: i32,
    score: i32,
}

/// The rank for `query` of a row called by `names`, the weightiest first,
/// at `path`. Each word has to match one of them by itself, a path only as
/// a run: letters are never gathered from several. `None` if a word
/// doesn't.
pub fn rank(query: &str, names: &[&str], path: Option<&str>) -> Option<Rank> {
    let mut rank = Rank {
        fit: Fit::Whole,
        weight: 0,
        score: 0,
    };
    for word in query.split_whitespace() {
        let named = (names.iter().enumerate())
            .filter_map(|(at, name)| Some((-(at as i32), find(word, name)?)));
        let path = (path.and_then(|path| find(word, path)))
            .filter(|f| f.fit >= Fit::Inside)
            .map(|f| (-(names.len() as i32), f));
        let (weight, found) = named
            .chain(path)
            .max_by_key(|(weight, f)| (f.fit, *weight, f.score))?;
        rank.fit = rank.fit.min(found.fit);
        rank.weight += weight;
        rank.score += found.score;
    }
    rank.score = rank.score.div_euclid(STEP);
    Some(rank)
}

/// The ranked rows, best first, equals in the order they came. Matches of
/// scattered letters stay only when nothing matches better.
pub fn best_first<T>(mut rows: Vec<(Rank, T)>) -> Vec<(Rank, T)> {
    if rows.iter().any(|(rank, _)| rank.fit > Fit::Scattered) {
        rows.retain(|(rank, _)| rank.fit > Fit::Scattered);
    }
    rows.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    rows
}

/// Whether `t` matches `q` in one run from `start`, skipping separators
/// after its first. `at` is then the characters it matched.
fn run(q: &[char], t: &[char], start: usize, at: &mut Vec<usize>) -> bool {
    if t[start] != q[0] {
        return false;
    }
    at.clear();
    at.push(start);
    let mut j = start + 1;
    for &c in &q[1..] {
        while t.get(j).is_some_and(|x| *x != c && is_separator(*x)) {
            j += 1;
        }
        if t.get(j) != Some(&c) {
            return false;
        }
        at.push(j);
        j += 1;
    }
    true
}

fn lower(c: char) -> char {
    match c.is_ascii() {
        true => c.to_ascii_lowercase(),
        false => c.to_lowercase().next().unwrap_or(c),
    }
}

fn is_separator(c: char) -> bool {
    matches!(c, '-' | '_' | '.' | ' ')
}

/// Whether the character at `j` starts a word: the text's first, one
/// after a separator, `/` or `:`, or a capital after a small letter.
fn boundary(raw: &[char], j: usize) -> bool {
    j == 0
        || matches!(raw[j - 1], '/' | '-' | '_' | '.' | ':' | ' ')
        || (raw[j - 1].is_lowercase() && raw[j].is_uppercase())
}

/// No alignment of the query ends here.
const NONE: i32 = i32::MIN / 2;

/// A query matched against the texts of a long list: what it works in is
/// kept from one text to the next, so a text costs no allocation.
pub struct Matcher {
    /// The query lowercased without its separators, which match none of the
    /// text's in particular, or whole if it has nothing else.
    q: Vec<char>,
    /// It has nothing but separators.
    bare: bool,
    raw: Vec<char>,
    /// `raw` lowercased.
    t: Vec<char>,
    /// `row[j]`: the best score of the query so far with its last character
    /// matched at `j`.
    row: Vec<i32>,
    next: Vec<i32>,
    /// For each of the query's characters after the first, where the best
    /// alignment matched the one before, a text's length each.
    back: Vec<usize>,
    run: Vec<usize>,
}

impl Matcher {
    pub fn new(query: &str) -> Self {
        let typed: Vec<char> = query.chars().map(lower).collect();
        let q: Vec<char> = (typed.iter().copied())
            .filter(|c| !is_separator(*c))
            .collect();
        let bare = q.is_empty();
        Self {
            q: if bare { typed } else { q },
            bare,
            raw: Vec::new(),
            t: Vec::new(),
            row: Vec::new(),
            next: Vec::new(),
            back: Vec::new(),
            run: Vec::new(),
        }
    }

    /// Whether the query has `c`, a lowercase character.
    pub fn has(&self, c: char) -> bool {
        self.q.contains(&c)
    }

    /// [`score`] of the query and `text`.
    pub fn score(&mut self, text: &str) -> Option<i32> {
        if self.q.is_empty() {
            return Some(0);
        }
        self.read(text).then(|| self.align(false).0)
    }

    /// [`positions`] of the query in `text`.
    pub fn positions(&mut self, text: &str) -> Vec<usize> {
        if self.q.is_empty() || !self.read(text) {
            return Vec::new();
        }
        let (_, end) = self.align(true);
        self.traced(end)
    }

    /// [`find`] of the query in `text`.
    pub fn find(&mut self, text: &str) -> Option<Found> {
        if self.bare {
            let score = self.score(text)?;
            return Some(Found {
                fit: Fit::Whole,
                score,
                at: Vec::new(),
            });
        }
        if !self.read(text) {
            return None;
        }
        // The first run, and the first that starts a word.
        let mut first: Option<Vec<usize>> = None;
        let mut starting = None;
        for start in 0..self.t.len() {
            if !run(&self.q, &self.t, start, &mut self.run) {
                continue;
            }
            if boundary(&self.raw, start) {
                starting = Some(self.run.clone());
                break;
            }
            first.get_or_insert_with(|| self.run.clone());
        }
        let (score, end) = self.align(starting.is_none() && first.is_none());
        let (fit, at) = match (starting, first) {
            (Some(at), first) => {
                let fit = match self.starts() {
                    Some(0) => Fit::Whole,
                    Some(_) if first.is_none() => Fit::Prefix,
                    _ => Fit::WordStart,
                };
                (fit, at)
            }
            (None, Some(at)) => (Fit::Inside, at),
            (None, None) => {
                let at = self.traced(end);
                let initials = (at.iter().enumerate())
                    .filter(|(i, j)| *i == 0 || at[i - 1] + 1 != **j)
                    .all(|(_, j)| boundary(&self.raw, *j));
                let fit = match initials {
                    true => Fit::Initials,
                    false => Fit::Scattered,
                };
                (fit, at)
            }
        };
        Some(Found { fit, score, at })
    }

    /// Takes in `text` if it has the query's characters in their order.
    fn read(&mut self, text: &str) -> bool {
        let mut rest = text.chars().map(lower);
        if !self.q.iter().all(|c| rest.any(|t| t == *c)) {
            return false;
        }
        self.raw.clear();
        self.raw.extend(text.chars());
        self.t.clear();
        self.t.extend(self.raw.iter().copied().map(lower));
        true
    }

    /// How many characters the text has beyond the query, separators aside,
    /// if it starts with it.
    fn starts(&self) -> Option<usize> {
        let mut text = self.t.iter().filter(|c| !is_separator(**c));
        let query = self.q.iter().filter(|_| !self.bare);
        for c in query {
            if text.next() != Some(c) {
                return None;
            }
        }
        Some(text.count())
    }

    /// The best alignment's score in the text read, and where it ends. With
    /// `trace`, [`Self::traced`] then tells the characters it matched.
    fn align(&mut self, trace: bool) -> (i32, usize) {
        let Self {
            q,
            raw,
            t,
            row,
            next,
            back,
            ..
        } = self;
        let bonus = |j: usize| if boundary(raw, j) { BOUNDARY } else { 0 };
        row.clear();
        row.extend((0..t.len()).map(|j| match t[j] == q[0] {
            true => MATCH + bonus(j) - (j as i32).min(8),
            false => NONE,
        }));
        back.clear();
        for &qc in &q[1..] {
            next.clear();
            next.resize(t.len(), NONE);
            let from = back.len();
            if trace {
                back.resize(from + t.len(), 0);
            }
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
                        back[from + j] = at;
                    }
                }
            }
            std::mem::swap(row, next);
        }
        let (end, best) = (row.iter().copied().enumerate())
            .max_by_key(|(j, s)| (*s, std::cmp::Reverse(*j)))
            .unwrap_or((0, NONE));
        // An exact or prefix match scores by its tier alone: where
        // separators fall in the text says nothing about how well it
        // matches.
        let base = TIER * self.q.len() as i32;
        let score = match self.starts() {
            Some(0) => base + EXACT,
            Some(beyond) => base + PREFIX - STEP * (beyond as i32).min(PREFIX / STEP / 2),
            None => best,
        };
        (score, end)
    }

    /// The characters the alignment ending at `end` matched.
    fn traced(&self, end: usize) -> Vec<usize> {
        let mut at = vec![end];
        let mut j = end;
        for from in self.back.chunks_exact(self.t.len()).rev() {
            j = from[j];
            at.push(j);
        }
        at.reverse();
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_rank_by_their_weakest_word_and_drop_scattered_letters() {
        let rows = [
            ["xfer-a", "big", "bigret"],
            ["xfer-b", "two", "main"],
            ["xfer-b", "big", "two-more"],
            ["here", "acme", "fix/flaky-area"],
        ];
        let best = |query: &str| -> Vec<usize> {
            let ranked = rows.iter().enumerate();
            let ranked = ranked.filter_map(|(ix, names)| Some((rank(query, names, None)?, ix)));
            let best = best_first(ranked.collect());
            best.into_iter().map(|(_, ix)| ix).collect()
        };
        assert_eq!(best("xfer-b two"), [1, 2]);
        assert_eq!(best("two xfer-b"), [1, 2]);
        assert_eq!(best("xfer-b"), [1, 2]);
        assert_eq!(best("xfer-a"), [0]);
        assert_eq!(best("xf"), [0, 1, 2]);
        // Nothing matches better.
        assert_eq!(best("fxflk"), [3]);
        assert!(best("xfer-b flaky").is_empty());
        // A path matches only as a run.
        assert!(rank("code/big", &["big"], Some("/home/dev/code/big")).is_some());
        assert_eq!(rank("hdb", &["two"], Some("/home/dev/code/big")), None);
    }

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

    #[test]
    fn find_says_how_the_query_falls() {
        let fit = |q: &str, t: &str| find(q, t).map(|f| f.fit);
        assert_eq!(fit("test", "test"), Some(Fit::Whole));
        assert_eq!(fit("testrepo", "test-repo"), Some(Fit::Whole));
        assert_eq!(fit("test", "test-repo"), Some(Fit::Prefix));
        assert_eq!(fit("test", "macos-test-speed"), Some(Fit::WordStart));
        assert_eq!(fit("test", "~/code/test-repo"), Some(Fit::WordStart));
        assert_eq!(fit("test", "contest"), Some(Fit::Inside));
        assert_eq!(fit("sad", "slack-agent-dev"), Some(Fit::Initials));
        assert_eq!(
            fit("test", "Troubleshooting Slow Font Loading"),
            Some(Fit::Scattered)
        );
        assert_eq!(fit("x", "test"), None);
        assert!(Fit::Scattered < Fit::Initials && Fit::Inside < Fit::WordStart);
    }

    #[test]
    fn find_marks_the_run_at_a_word_start_first() {
        let at = |q: &str, t: &str| find(q, t).map(|f| f.at).unwrap_or_default();
        // "contest-test": the run starting a word, not the earlier one.
        assert_eq!(at("test", "contest-test"), [8, 9, 10, 11]);
        assert_eq!(at("test", "contest"), [3, 4, 5, 6]);
        // Separators inside the run are skipped, not marked.
        assert_eq!(at("testrepo", "test-repo"), [0, 1, 2, 3, 5, 6, 7, 8]);
        // Scattered, as aligned.
        assert_eq!(at("sad", "slack-agent-dev"), [0, 6, 12]);
        assert_eq!(find("", "x").map(|f| f.fit), Some(Fit::Whole));
    }
}
