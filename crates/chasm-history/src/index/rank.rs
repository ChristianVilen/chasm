//! Ranking the sessions a query matches, best first.
//!
//! A session matches with any word of the query, in any spacing
//! ([`crate::snippet`]). Its score is the sum over the words it holds, each
//! worth more the fewer sessions hold it: how much of the session the word
//! makes up (BM25, from `sessions_text`), the same of its title, and
//! whether words next to each other in the query are near each other in the
//! session. A session missing words loses part of its score with them, and
//! the leading ones gain for a prompt that holds the words.
//!
//! Every session holding every word is listed, however weak; one missing a
//! word only while it scores near the best ([`NEAR_BEST`]).

use std::collections::{HashMap, HashSet};

use rusqlite::params;

use super::{Order, Result, Role, Searcher, TitleMatch};
use crate::snippet::{self, Word};

/// What a word in the title counts, against 1 for a session full of it.
const TITLE: f64 = 2.0;
/// The directory's part in a title match.
const PLACE: f64 = 0.3;
/// What two neighbouring words found near each other count, against the
/// mean of what the words do.
const NEAR: f64 = 1.0;
/// Tokens between words near each other, at most.
const NEAR_TOKENS: usize = 10;
/// The power of the share of the query's weight a session holds that its
/// score is multiplied by.
const COVERAGE: f64 = 0.5;
/// What the best prompt counts.
const PROMPT: f64 = 1.0;
/// Characters of prompt that halve the square of what it counts: words in
/// a long one say less.
const PROMPT_CHARS: f64 = 2000.0;
/// The leading sessions whose prompts are read, how many of each, and how
/// much of each prompt.
const PROMPT_SESSIONS: usize = 60;
const PROMPTS: i64 = 12;
const PROMPT_READ: i64 = 4000;
/// The share of the best score a session missing a word needs to be
/// listed, and how many such sessions are.
const NEAR_BEST: f64 = 0.4;
const MAX_PARTIAL: usize = 100;
/// BM25's `k1 + 1`, as FTS5 has it: the most a word's frequency counts.
const MAX_FREQUENCY: f64 = 2.2;

/// A session a query matched.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ranked {
    pub id: i64,
    pub last_ms: i64,
    /// It is in the filter's scope, not only mentioning its directory.
    pub inside: bool,
    /// Millionths, so a [`super::Position`] holds it exactly.
    pub score: i64,
    /// The words it holds, a bit for each.
    pub held: u32,
}

/// The sessions a query and filter matched, in order.
pub(super) struct Ranking {
    pub query: String,
    pub filter: super::Filter,
    pub order: Order,
    pub words: Vec<Word>,
    /// What each word counts.
    pub weights: Vec<f64>,
    pub rows: Vec<Ranked>,
}

/// A session a query may match, as it is scored.
pub(super) struct Candidate {
    pub last_ms: i64,
    pub inside: bool,
    score: f64,
    held: u32,
}

impl Candidate {
    pub fn new(last_ms: i64, inside: bool) -> Self {
        Self {
            last_ms,
            inside,
            score: 0.0,
            held: 0,
        }
    }
}

/// How often a word is in each session, 0 to 1.
type Frequencies = HashMap<i64, f64>;

/// What a word held by `n` of `total` sessions counts.
fn weight(n: usize, total: f64) -> f64 {
    let n = n as f64;
    (1.0 + (total - n + 0.5).max(0.0) / (n + 0.5)).ln()
}

impl Searcher {
    /// Scores `candidates` for `words`: those listed in no order, and what
    /// each word counts.
    pub(super) fn score(
        &self,
        words: &[Word],
        titles: &[TitleMatch],
        mut candidates: HashMap<i64, Candidate>,
    ) -> Result<(Vec<Ranked>, Vec<f64>)> {
        let total: i64 =
            (self.conn).query_row("SELECT COUNT(*) FROM sessions_text_docsize", [], |r| {
                r.get(0)
            })?;
        let total = total as f64;
        let mut weights = Vec::with_capacity(words.len());
        let mut common = Vec::with_capacity(words.len());
        for (k, word) in words.iter().enumerate() {
            let text = self.frequencies(word, "sessions_text", "bm25(sessions_text)", total)?;
            let weight = weight(text.len(), total);
            for (id, often) in text.iter() {
                if let Some(c) = candidates.get_mut(id) {
                    c.held |= 1 << k;
                    c.score += weight * often;
                }
            }
            let rank = format!("bm25(sessions_fts, 1.0, {PLACE})");
            for (id, often) in self.frequencies(word, "sessions_fts", &rank, total)? {
                if let Some(c) = candidates.get_mut(&id) {
                    c.score += weight * TITLE * often;
                }
            }
            common.push(word.is_stub() || text.len() as f64 > total / 2.0);
            weights.push(weight);
        }
        self.score_names(titles, &weights, &mut candidates)?;
        for (k, pair) in words.windows(2).enumerate() {
            // Words most sessions hold are near each other in most.
            if common[k] || common[k + 1] {
                continue;
            }
            let bonus = NEAR * (weights[k] + weights[k + 1]) / 2.0;
            for id in self.near(&pair[0], &pair[1])? {
                if let Some(c) = candidates.get_mut(&id) {
                    c.score += bonus;
                }
            }
        }

        let every = (1 << words.len()) - 1;
        let sum: f64 = weights.iter().sum();
        let holds = |held: u32| -> f64 {
            (weights.iter().enumerate())
                .filter(|(k, _)| held & (1 << k) != 0)
                .map(|(_, w)| w)
                .sum()
        };
        let mut found: Vec<(f64, i64, Candidate)> = (candidates.into_iter())
            .filter(|(_, c)| c.held != 0)
            .map(|(id, c)| (c.score * (holds(c.held) / sum).powf(COVERAGE), id, c))
            .collect();
        let best_first = |a: &(f64, i64, Candidate), b: &(f64, i64, Candidate)| {
            (b.0.total_cmp(&a.0)).then_with(|| (b.2.last_ms, b.1).cmp(&(a.2.last_ms, a.1)))
        };
        found.sort_unstable_by(best_first);
        for (score, id, _) in found.iter_mut().take(PROMPT_SESSIONS) {
            *score += PROMPT * self.best_prompt(*id, words, holds)?;
        }
        found.sort_unstable_by(best_first);

        let floor = found.first().map_or(0.0, |f| f.0 * NEAR_BEST);
        let mut partial = 0;
        let rows = (found.into_iter())
            .filter(|(score, _, c)| {
                c.held == every || {
                    partial += 1;
                    *score >= floor && partial <= MAX_PARTIAL
                }
            })
            .map(|(score, id, c)| Ranked {
                id,
                last_ms: c.last_ms,
                inside: c.inside,
                score: (score * 1e6) as i64,
                held: c.held,
            })
            .collect();
        Ok((rows, weights))
    }

    /// How often `word` is in each session of the FTS table `table`, in
    /// the form it is most.
    fn frequencies(&self, word: &Word, table: &str, rank: &str, total: f64) -> Result<Frequencies> {
        // Nearly every session holds one, and counting how often is slow.
        let rank = if word.is_stub() { "0.0" } else { rank };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT rowid, {rank} FROM {table} WHERE {table} MATCH ?1"
        ))?;
        let mut out = Frequencies::new();
        for phrase in word.phrases() {
            let rows: Vec<(i64, f64)> = stmt
                .query_map([phrase], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_>>()?;
            // FTS5 multiplies by what the phrase counts among its rows,
            // which the word's other forms don't share.
            let n = rows.len() as f64;
            let counted = match ((total - n + 0.5) / (n + 0.5)).ln() {
                idf if idf > 0.0 => idf,
                _ => 1e-6,
            };
            for (id, rank) in rows {
                let often = match word.is_stub() {
                    true => 1.0,
                    false => (-rank / counted).clamp(0.0, MAX_FREQUENCY),
                } / MAX_FREQUENCY;
                let most = out.entry(id).or_insert(0.0);
                *most = often.max(*most);
            }
        }
        Ok(out)
    }

    /// Counts the words chasm's names of the sessions hold as their
    /// titles'.
    fn score_names(
        &self,
        titles: &[TitleMatch],
        weights: &[f64],
        candidates: &mut HashMap<i64, Candidate>,
    ) -> Result<()> {
        if titles.is_empty() {
            return Ok(());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id, n.value ->> 'matched' FROM json_each(?1) n JOIN sessions s \
             ON s.harness = n.value ->> 'harness' AND s.native_id = n.value ->> 'native_id' \
             AND s.profile_id = n.value ->> 'profile'",
        )?;
        let names = serde_json::to_string(titles).expect("strings encode");
        let mut rows = stmt.query([names])?;
        while let Some(r) = rows.next()? {
            let matched: u32 = r.get(1)?;
            let Some(c) = candidates.get_mut(&r.get(0)?) else {
                continue;
            };
            for (k, weight) in weights.iter().enumerate() {
                if matched & (1 << k) != 0 {
                    c.held |= 1 << k;
                    c.score += weight * TITLE / MAX_FREQUENCY;
                }
            }
        }
        Ok(())
    }

    /// The sessions holding `a` near `b`, or the two as one word.
    fn near(&self, a: &Word, b: &Word) -> Result<HashSet<i64>> {
        let (Some(x), Some(y)) = (a.phrases().next(), b.phrases().next()) else {
            return Ok(HashSet::new());
        };
        let joined = a.joined(b);
        let mut stmt = self
            .conn
            .prepare_cached("SELECT rowid FROM sessions_text WHERE sessions_text MATCH ?1")?;
        stmt.query_map([format!("NEAR({x} {y}, {NEAR_TOKENS}) OR {joined}")], |r| {
            r.get(0)
        })?
        .collect()
    }

    /// The most the words in one of the session's first prompts count.
    fn best_prompt(&self, session: i64, words: &[Word], holds: impl Fn(u32) -> f64) -> Result<f64> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT substr(text, 1, ?3) FROM items INDEXED BY items_session \
             WHERE session_id = ?1 AND role = ?2 ORDER BY id LIMIT ?4",
        )?;
        let args = params![session, Role::User.as_i64(), PROMPT_READ, PROMPTS];
        let mut rows = stmt.query(args)?;
        let mut best = 0.0_f64;
        while let Some(r) = rows.next()? {
            let text = r.get_ref(0)?.as_str()?;
            let count = holds(snippet::held(text, words));
            best = best.max(count / (1.0 + text.len() as f64 / PROMPT_CHARS).sqrt());
        }
        Ok(best)
    }
}
