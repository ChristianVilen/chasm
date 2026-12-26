//! Query words, the FTS5 expressions they make, and where they match in a
//! text, for snippets and highlights.
//!
//! A word matches as typed and in the other spacings it may be written in:
//! `browser mcp` also as `browsermcp`, and `browsermcp` as `browser mcp`.

/// A token of the query, as the index's tokenizer splits it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub text: String,
    /// It is the word being typed: any indexed word starting with it
    /// matches.
    pub prefix: bool,
}

/// A whitespace-separated word of the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    /// As typed.
    pub typed: String,
    /// What it matches: each a run of tokens, as typed first.
    forms: Vec<Vec<Term>>,
}

/// Words of a query that are searched for.
const MAX_WORDS: usize = 8;
/// Characters of the parts a word is split in, at least.
const MIN_PART: usize = 2;
/// Characters of a word that is split: shorter ones split into words too
/// common to tell anything, longer ones are identifiers.
const SPLIT: std::ops::RangeInclusive<usize> = 5..=24;

impl Word {
    /// Its tokens as typed.
    pub fn terms(&self) -> &[Term] {
        &self.forms[0]
    }

    /// The FTS5 phrase of each form, `*` after one being typed.
    pub fn phrases(&self) -> impl Iterator<Item = String> + '_ {
        self.forms.iter().map(|form| phrase(form, false))
    }

    /// The FTS5 phrase of it joined to the word after it.
    pub fn joined(&self, next: &Word) -> String {
        phrase(&[join(self.terms().iter().chain(next.terms()))], false)
    }

    /// It is being typed and too short to tell sessions apart.
    pub fn is_stub(&self) -> bool {
        (self.terms().iter()).all(|t| t.prefix && t.text.chars().count() <= 2)
    }

    /// Every form is ASCII, which `LIKE` matches ignoring case.
    pub fn is_ascii(&self) -> bool {
        self.forms.iter().flatten().all(|t| t.text.is_ascii())
    }

    /// The longest token of each form.
    pub fn needles(&self) -> impl Iterator<Item = &str> {
        (self.forms.iter())
            .filter_map(|f| f.iter().map(|t| t.text.as_str()).max_by_key(|t| t.len()))
    }

    /// The word with `fold` applied to every token.
    pub fn map(&self, fold: impl Fn(&str) -> String) -> Word {
        let mut word = self.clone();
        for t in word.forms.iter_mut().flatten() {
            t.text = fold(&t.text);
        }
        word
    }
}

/// The tokens written together.
fn join<'a>(terms: impl Iterator<Item = &'a Term>) -> Term {
    let mut out = Term {
        text: String::new(),
        prefix: false,
    };
    for t in terms {
        out.text.push_str(&t.text);
        out.prefix = t.prefix;
    }
    out
}

/// Splits `query` into words of the tokens FTS5's `unicode61` tokenizer
/// would make. The last word matches as a prefix unless the query ends in
/// whitespace. A word is also split in two where `known` says both parts
/// are words themselves.
pub fn words(query: &str, known: impl Fn(&Term) -> bool) -> Vec<Word> {
    let typing = !query.ends_with(char::is_whitespace);
    let mut out: Vec<Word> = query
        .split_whitespace()
        .map(|w| Word {
            typed: w.to_owned(),
            forms: vec![
                w.split(|c: char| !c.is_alphanumeric())
                    .filter(|t| !t.is_empty())
                    .map(|t| Term {
                        text: t.to_lowercase(),
                        prefix: false,
                    })
                    .collect(),
            ],
        })
        .filter(|w| !w.terms().is_empty())
        .take(MAX_WORDS)
        .collect();
    if typing && let Some(last) = out.last_mut().and_then(|w| w.forms[0].last_mut()) {
        last.prefix = true;
    }
    let joined: Vec<Term> = (out.windows(2))
        .map(|pair| join(pair.iter().flat_map(Word::terms)))
        .collect();
    for (i, word) in out.iter_mut().enumerate() {
        match word.terms() {
            [term] => {
                let splits = split(term, &known);
                word.forms.extend(splits);
            }
            terms => {
                let whole = join(terms.iter());
                word.forms.push(vec![whole]);
            }
        }
        let before = i.checked_sub(1).and_then(|i| joined.get(i));
        for pair in before.into_iter().chain(joined.get(i)) {
            word.forms.push(vec![pair.clone()]);
        }
    }
    out
}

/// The two words `term` may be written as.
fn split(term: &Term, known: &impl Fn(&Term) -> bool) -> Vec<Vec<Term>> {
    let chars = term.text.chars().count();
    if !SPLIT.contains(&chars) {
        return Vec::new();
    }
    (term.text.char_indices().skip(MIN_PART))
        .take(chars + 1 - 2 * MIN_PART)
        .map(|(at, _)| {
            let (a, b) = term.text.split_at(at);
            let part = |text: &str, prefix| Term {
                text: text.to_owned(),
                prefix,
            };
            vec![part(a, false), part(b, term.prefix)]
        })
        .filter(|parts| parts.iter().all(known))
        .collect()
}

/// The FTS5 phrase of `form`, its last token whole if `exact`.
fn phrase(form: &[Term], exact: bool) -> String {
    let tokens: Vec<&str> = form.iter().map(|t| t.text.as_str()).collect();
    let star = match form.last() {
        Some(t) if t.prefix && !exact => "*",
        _ => "",
    };
    format!("\"{}\"{star}", tokens.join(" "))
}

/// The FTS5 expression any form of `word` matches.
pub fn word_expr(word: &Word, exact: bool) -> String {
    let forms: Vec<String> = word.forms.iter().map(|f| phrase(f, exact)).collect();
    match forms.as_slice() {
        [one] => one.clone(),
        _ => format!("({})", forms.join(" OR ")),
    }
}

/// The FTS5 expression matching every word, the one being typed only whole
/// if `exact`; `None` without a word.
pub fn fts_expr(words: &[Word], exact: bool) -> Option<String> {
    let parts: Vec<String> = words.iter().map(|w| word_expr(w, exact)).collect();
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

/// The byte range of each token of `text`.
fn tokens(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                start = None;
                out.push((s, i));
            }
            _ => {}
        }
    }
    out.extend(start.map(|s| (s, text.len())));
    out
}

/// Whether `form` matches the tokens of `text` from the first of `at` on.
fn matches_at(text: &str, at: &[(usize, usize)], form: &[Term]) -> bool {
    at.len() >= form.len()
        && (form.iter().zip(at)).all(|(term, &(s, e))| matched(&text[s..e], term).is_some())
}

/// Byte ranges of the tokens of `text` that a word matches.
pub fn matches(text: &str, words: &[Word]) -> Vec<(usize, usize)> {
    let at = tokens(text);
    let mut ends = vec![0; at.len()];
    for i in 0..at.len() {
        for form in words.iter().flat_map(|w| &w.forms) {
            if matches_at(text, &at[i..], form) {
                for (k, term) in form.iter().enumerate() {
                    let (s, e) = at[i + k];
                    let len = matched(&text[s..e], term).unwrap_or(0);
                    ends[i + k] = ends[i + k].max(s + len);
                }
            }
        }
    }
    (at.iter().zip(ends))
        .filter(|&(&(s, _), end)| end > s)
        .map(|(&(s, _), end)| (s, end))
        .collect()
}

/// Characters between two matches that read as one: `browser mcp`,
/// `browser-mcp`.
const JOINTS: [&str; 6] = [" ", "-", "_", ".", "/", ", "];
/// The most [`exact`] returns.
const MAX_EXACT: usize = 4;

/// What the words match in `text`, as written there, for a search of exact
/// text: the runs of matches next to each other that hold the most words,
/// the longest first, then the matches alone, as formatting may part a
/// run. Emphasis markers are left out ([`strip_emphasis`]).
pub fn exact(text: &str, words: &[Word]) -> Vec<String> {
    let text = &*strip_emphasis(text);
    let found = matches(text, words);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &(s, e) in &found {
        match runs.last_mut() {
            Some(run) if JOINTS.contains(&&text[run.1..s]) => run.1 = e,
            _ => runs.push((s, e)),
        }
    }
    let ranked = |mut ranges: Vec<(usize, usize)>| {
        ranges.sort_by_cached_key(|&(s, e)| {
            let part = &text[s..e];
            let held = held(part, words).count_ones();
            std::cmp::Reverse((held, part.chars().count()))
        });
        ranges
    };
    let mut out: Vec<String> = Vec::new();
    let mut add = |ranges: Vec<(usize, usize)>, most: usize| {
        for (s, e) in ranges {
            if out.len() == most {
                break;
            }
            let part = &text[s..e];
            if !out.iter().any(|o| o.to_lowercase() == part.to_lowercase()) {
                out.push(part.to_owned());
            }
        }
    };
    add(ranked(runs), MAX_EXACT / 2);
    add(ranked(found), MAX_EXACT);
    out
}

/// The words `text` holds, a bit for each by its place in `words`.
pub fn held(text: &str, words: &[Word]) -> u32 {
    let at = tokens(text);
    let every = (1 << words.len()) - 1;
    let mut held = 0;
    for i in 0..at.len() {
        for (k, word) in words.iter().enumerate() {
            if held & (1 << k) == 0 && word.forms.iter().any(|f| matches_at(text, &at[i..], f)) {
                held |= 1 << k;
            }
        }
        if held == every {
            break;
        }
    }
    held
}

/// Where the first token of `text` that a word matches starts.
fn first_match(text: &str, words: &[Word]) -> Option<usize> {
    let at = tokens(text);
    (0..at.len())
        .find(|&i| {
            (words.iter().flat_map(|w| &w.forms)).any(|form| matches_at(text, &at[i..], form))
        })
        .map(|i| at[i].0)
}

/// How much of `token` the term matches: all of it, or a prefix's typed
/// part.
fn matched(token: &str, t: &Term) -> Option<usize> {
    let n = t.text.len();
    let hit = if token.is_ascii() && t.text.is_ascii() {
        let w = token.as_bytes();
        w.len() >= n && w[..n].eq_ignore_ascii_case(t.text.as_bytes()) && (t.prefix || w.len() == n)
    } else {
        let lower = token.to_lowercase();
        match t.prefix {
            true => lower.starts_with(&t.text),
            false => lower == t.text,
        }
    };
    hit.then(|| match t.prefix {
        true if token.is_char_boundary(n.min(token.len())) => n.min(token.len()),
        _ => token.len(),
    })
}

/// Characters of context before the first match.
const BEFORE: usize = 40;
/// Characters a snippet runs to.
const LEN: usize = 200;

/// `text` without the Markdown emphasis markers that wrap text: a `**` or
/// `__` pair, the opener followed by a non-space and the closer preceded
/// by one. A `__` inside a word, as in `snake__case`, is not a marker, and
/// a marker with no partner stays.
pub fn strip_emphasis(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("**") && !text.contains("__") {
        return text.into();
    }
    let bytes = text.as_bytes();
    let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b >= 0x80);
    let space = |b: Option<&u8>| b.is_none_or(|b| b.is_ascii_whitespace());
    // Whether the marker at `i` can open (`closing` false) or close one.
    let fits = |i: usize, closing: bool| {
        let (before, after) = (i.checked_sub(1).map(|j| &bytes[j]), bytes.get(i + 2));
        let (inner, outer) = if closing {
            (before, after)
        } else {
            (after, before)
        };
        !space(inner) && !(bytes[i] == b'_' && word(outer))
    };
    let mut drop = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let marker = bytes[i];
        if (marker != b'*' && marker != b'_') || bytes[i + 1] != marker || !fits(i, false) {
            i += 1;
            continue;
        }
        let close = (i + 2..bytes.len().saturating_sub(1))
            .find(|&j| bytes[j] == marker && bytes[j + 1] == marker && fits(j, true));
        match close {
            Some(j) => {
                drop.extend([i, j]);
                i = j + 2;
            }
            None => i += 2,
        }
    }
    if drop.is_empty() {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for at in drop {
        out.push_str(&text[from..at]);
        from = at + 2;
    }
    out.push_str(&text[from..]);
    out.into()
}

/// A one-line excerpt of `text` around its first match, whitespace
/// collapsed and emphasis markers ([`strip_emphasis`]) removed, with the
/// matches in it; the start of `text` if nothing matches.
pub fn snippet(text: &str, words: &[Word]) -> (String, Vec<(usize, usize)>) {
    let text = &*strip_emphasis(text);
    let first = first_match(text, words).unwrap_or(0);
    // Back up to a word start about BEFORE characters earlier.
    let mut start = text[..first]
        .char_indices()
        .rev()
        .nth(BEFORE)
        .map_or(0, |(i, _)| i);
    if start > 0 {
        start = text[start..first]
            .find(char::is_whitespace)
            .map_or(start, |i| start + i);
    }
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut chars = 0;
    let mut space = false;
    let mut cut = false;
    for c in text[start..].chars() {
        if chars >= LEN {
            cut = true;
            break;
        }
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() && !out.ends_with('…') {
            out.push(' ');
            chars += 1;
        }
        space = false;
        out.push(c);
        chars += 1;
    }
    if cut {
        out.push('…');
    }
    let ranges = matches(&out, words);
    (out, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(q: &str) -> Vec<Word> {
        words(q, |_| false)
    }

    /// `text` with what `q` matches in brackets, `known` its known words.
    fn marked(text: &str, q: &str, known: &[&str]) -> String {
        let words = words(q, |t| known.contains(&t.text.as_str()));
        let mut out = text.to_owned();
        for (s, e) in matches(text, &words).into_iter().rev() {
            out.insert(e, ']');
            out.insert(s, '[');
        }
        out
    }

    #[test]
    fn the_last_word_is_a_prefix_while_typed() {
        let expr = |q| fts_expr(&terms(q), false);
        assert_eq!(expr("fo").unwrap(), r#""fo"*"#);
        assert_eq!(expr("fo ").unwrap(), r#""fo""#);
        assert_eq!(fts_expr(&terms("fo"), true).unwrap(), r#""fo""#);
        assert_eq!(expr("  \"* "), None);
    }

    #[test]
    fn words_match_written_together_and_apart() {
        assert_eq!(
            fts_expr(&terms("run_jsonl fo"), false).unwrap(),
            r#"("run jsonl" OR "runjsonl" OR "runjsonlfo"*) AND ("fo"* OR "runjsonlfo"*)"#
        );
        // Split only into known words.
        let split = words("browsermcp ", |t| {
            ["browser", "mcp"].contains(&t.text.as_str())
        });
        assert_eq!(
            fts_expr(&split, false).unwrap(),
            r#"("browsermcp" OR "browser mcp")"#
        );
    }

    #[test]
    fn highlights_mark_every_spacing() {
        let text = "BrowserMCP, browser-mcp, a browser, an mcp";
        assert_eq!(
            marked(text, "browser mcp", &[]),
            "[BrowserMCP], [browser]-[mcp], a [browser], an [mcp]"
        );
        // The parts of a word split match only next to each other.
        assert_eq!(
            marked(text, "browsermcp", &["browser", "mcp"]),
            "[BrowserMCP], [browser]-[mcp], a browser, an mcp"
        );
        assert_eq!(
            marked("Browser MCPs", "browsermcp", &["browser", "mcp"]),
            "[Browser] [MCP]s"
        );
        let words = terms("browser mcp audit ");
        assert_eq!(held("a browsermcp", &words), 0b011);
        assert_eq!(held("audits, Audit", &words), 0b100);
    }

    #[test]
    fn exact_text_is_what_matched_as_written() {
        let exact = |text, q| exact(text, &terms(q));
        // The query as it stands in the text, in the text's case.
        assert_eq!(
            exact("a retry. Then the Retry Budget ran out", "retry budget "),
            ["Retry Budget", "retry", "Budget"]
        );
        // Words apart from each other: the longest alone.
        assert_eq!(
            exact("the budget of each retry", "retry budget "),
            ["budget", "retry"]
        );
        // Another spacing, a prefix being typed and emphasis.
        assert_eq!(exact("use BrowserMCP", "browser mcp"), ["BrowserMCP"]);
        assert_eq!(exact("all audits pass", "audi"), ["audi"]);
        assert_eq!(
            exact("a **retry** budget", "retry budget "),
            ["retry budget", "budget", "retry"]
        );
        // Not across lines, nor without a match.
        assert_eq!(exact("retry\nbudget", "retry budget "), ["budget", "retry"]);
        assert_eq!(exact("nothing", "retry"), [""; 0]);
    }

    #[test]
    fn snippets_centre_the_first_match_and_mark_every_match() {
        let text = format!("{} needle here\n\nand Needles", "word ".repeat(30));
        let (s, r) = snippet(&text, &terms("needle"));
        assert!(s.starts_with('…'));
        let marked: Vec<&str> = r.iter().map(|&(a, b)| &s[a..b]).collect();
        assert_eq!(marked, ["needle", "Needle"]);
        assert!(s.ends_with("and Needles"));
    }

    #[test]
    fn emphasis_markers_wrapping_text_are_removed() {
        let s = |t| strip_emphasis(t).into_owned();
        assert_eq!(s("a **bold** and __also__ b"), "a bold and also b");
        assert_eq!(s("**Plan:** do it"), "Plan: do it");
        // No partner, inside a word, or spaced out: not emphasis.
        assert_eq!(s("2 ** 3 and **open"), "2 ** 3 and **open");
        assert_eq!(s("draftmux__worktrees/x__y"), "draftmux__worktrees/x__y");
        assert_eq!(s("a ** b ** c"), "a ** b ** c");
        assert_eq!(s("**é** ok"), "é ok");
    }

    #[test]
    fn matches_stay_on_their_words_after_emphasis_is_removed() {
        let (s, r) = snippet(
            "**Draftmux** needs __scales__ layout, so **scale**",
            &terms("scale"),
        );
        assert_eq!(s, "Draftmux needs scales layout, so scale");
        let marked: Vec<&str> = r.iter().map(|&(a, b)| &s[a..b]).collect();
        assert_eq!(marked, ["scale", "scale"]);
        let (s, r) = snippet("**é** é **needle**", &terms("needle"));
        assert_eq!(r.len(), 1);
        assert_eq!(&s[r[0].0..r[0].1], "needle");
    }

    #[test]
    fn a_snippet_without_a_match_is_the_start() {
        let (s, r) = snippet("hello   world", &terms("zzz"));
        assert_eq!((s.as_str(), r.len()), ("hello world", 0));
    }
}
