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
pub fn snippet(text: &str, terms: &[Term]) -> (String, Vec<(usize, usize)>) {
    let text = &*strip_emphasis(text);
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
