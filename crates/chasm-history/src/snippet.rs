//! Query terms, the FTS5 expression they make, and where they match in a
//! text, for snippets and highlights.

/// A word of the query, as the index's tokenizer splits it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub text: String,
    /// It is the word being typed: any indexed word starting with it
    /// matches.
    pub prefix: bool,
}

/// Splits `query` into the tokens FTS5's `unicode61` tokenizer would,
/// grouped by the whitespace-separated word they came from. The last
/// word matches as a prefix unless the query ends in whitespace.
pub fn words(query: &str) -> Vec<Vec<Term>> {
    let typing = !query.ends_with(char::is_whitespace);
    let mut out: Vec<Vec<Term>> = query
        .split_whitespace()
        .map(|w| {
            w.split(|c: char| !c.is_alphanumeric())
                .filter(|t| !t.is_empty())
                .map(|t| Term {
                    text: t.to_lowercase(),
                    prefix: false,
                })
                .collect::<Vec<_>>()
        })
        .filter(|w| !w.is_empty())
        .take(8)
        .collect();
    if typing && let Some(last) = out.last_mut().and_then(|w| w.last_mut()) {
        last.prefix = true;
    }
    out
}

/// The FTS5 expression matching every word: each a quoted phrase of its
/// tokens, the last with `*` while it is being typed.
pub fn fts_expr(words: &[Vec<Term>]) -> Option<String> {
    let mut parts = Vec::new();
    for w in words {
        let phrase = w
            .iter()
            .map(|t| t.text.replace('"', ""))
            .collect::<Vec<_>>()
            .join(" ");
        let star = if w.last().is_some_and(|t| t.prefix) {
            "*"
        } else {
            ""
        };
        parts.push(format!("\"{phrase}\"{star}"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Byte ranges of the words of `text` that a term matches.
pub fn matches(text: &str, terms: &[Term]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    scan(text, terms, &mut |m| {
        out.push(m);
        true
    });
    out
}

/// Whether a word of `text` matches `term`.
pub fn holds(text: &str, term: &Term) -> bool {
    first_match(text, std::slice::from_ref(term)).is_some()
}

/// The first word of `text` a term matches.
fn first_match(text: &str, terms: &[Term]) -> Option<(usize, usize)> {
    let mut first = None;
    scan(text, terms, &mut |m| {
        first = Some(m);
        false
    });
    first
}

/// How much of `word` a term matches: all of it, or a prefix's typed part.
fn matched(word: &str, terms: &[Term]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for t in terms {
        let n = t.text.len();
        let hit = if word.is_ascii() && t.text.is_ascii() {
            let w = word.as_bytes();
            w.len() >= n
                && w[..n].eq_ignore_ascii_case(t.text.as_bytes())
                && (t.prefix || w.len() == n)
        } else {
            let lower = word.to_lowercase();
            if t.prefix {
                lower.starts_with(&t.text)
            } else {
                lower == t.text
            }
        };
        if hit {
            let len = if t.prefix && word.is_char_boundary(n.min(word.len())) {
                n.min(word.len())
            } else {
                word.len()
            };
            best = Some(best.map_or(len, |b| b.max(len)));
        }
    }
    best
}

/// Calls `found` with each matching word's range, while it returns true.
fn scan(text: &str, terms: &[Term], found: &mut dyn FnMut((usize, usize)) -> bool) {
    let mut start = None;
    let mut check = |s: usize, e: usize| match matched(&text[s..e], terms) {
        Some(n) => found((s, s + n)),
        None => true,
    };
    for (i, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                start = None;
                if !check(s, i) {
                    return;
                }
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        check(s, text.len());
    }
}

/// Characters of context before the first match.
const BEFORE: usize = 40;
/// Characters a snippet runs to.
const LEN: usize = 200;

/// A one-line excerpt of `text` around its first match, whitespace
/// collapsed, with the matches in it; the start of `text` if nothing
/// matches.
pub fn snippet(text: &str, terms: &[Term]) -> (String, Vec<(usize, usize)>) {
    let first = first_match(text, terms).map_or(0, |m| m.0);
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
    let ranges = matches(&out, terms);
    (out, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_word_is_a_prefix_while_typed() {
        let w = words("run_jsonl fo");
        assert_eq!(fts_expr(&w).unwrap(), r#""run jsonl" "fo"*"#);
        assert_eq!(fts_expr(&words("fo ")).unwrap(), r#""fo""#);
        assert_eq!(fts_expr(&words("  \"* ")), None);
    }

    fn terms(q: &str) -> Vec<Term> {
        words(q).into_iter().flatten().collect()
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
    fn a_snippet_without_a_match_is_the_start() {
        let (s, r) = snippet("hello   world", &terms("zzz"));
        assert_eq!((s.as_str(), r.len()), ("hello world", 0));
    }
}
