//! A mention of another chasm session in a prompt, `@session:<id>` with
//! the session's whole ID, and how a title made of a prompt names it: by
//! the mentioned session's title, quoted, as a reader would.

use std::ops::Range;

use crate::SessionId;

/// What starts a mention of a session, before its ID.
pub const SESSION_PREFIX: &str = "@session:";

/// Punctuation that ends a sentence after a mention, not part of it.
pub const MENTION_TRAILING: &[char] = &[',', ';', ':', '!', '?', ')', ']', '}', '.', '\''];

/// The longest title of a mentioned session [`with_session_titles`] puts
/// in, in characters before its ellipsis.
const TITLE_MAX: usize = 40;

/// How a prompt mentions `session`: `@session:<id>`.
pub fn session_mention(session: SessionId) -> String {
    format!("{SESSION_PREFIX}{session}")
}

/// The session `word`, a mention without its `@`, names: `session:` and
/// a whole ID in its canonical spelling, nothing else.
pub fn mentioned_session(word: &str) -> Option<SessionId> {
    word.strip_prefix(&SESSION_PREFIX[1..])?.parse().ok()
}

/// The mentions of sessions in `text`, where each is, in order. A mention
/// starts a word and may be followed by [`MENTION_TRAILING`] punctuation.
pub fn session_mentions(text: &str) -> Vec<(Range<usize>, SessionId)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find(SESSION_PREFIX) {
        let start = at + found;
        at = start + SESSION_PREFIX.len();
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        {
            continue;
        }
        let rest = &text[start + 1..];
        let word = &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())];
        let word = word.trim_end_matches(MENTION_TRAILING);
        if let Some(id) = mentioned_session(word) {
            out.push((start..start + 1 + word.len(), id));
        }
    }
    out
}

/// How a title names a mentioned session: its title, `title`, quoted and
/// cut to [`TITLE_MAX`] characters; one without a title, or unknown, by
/// the start of its ID.
pub fn mentioned_title(session: SessionId, title: Option<&str>) -> String {
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("“{}”", crate::shorten(title, TITLE_MAX)),
        None => {
            let id = session.to_string();
            format!("session {}", &id[..8])
        }
    }
}

/// `text` with each mention of a session read as [`mentioned_title`] of
/// the title `title_of` gives it, and `ranges`, byte ranges of `text`,
/// moved to where their text is now. A range that overlaps a mention is
/// dropped.
pub fn with_session_titles_mapped(
    text: &str,
    ranges: &[(usize, usize)],
    title_of: impl Fn(SessionId) -> Option<String>,
) -> (String, Vec<(usize, usize)>) {
    let mentions = session_mentions(text);
    if mentions.is_empty() {
        return (text.to_owned(), ranges.to_vec());
    }
    let mut out = String::with_capacity(text.len());
    // Each mention's range in `text`, and how much longer `out` is than
    // `text` after it.
    let mut moved = Vec::with_capacity(mentions.len());
    let mut at = 0;
    for (range, id) in mentions {
        out.push_str(&text[at..range.start]);
        out.push_str(&mentioned_title(id, title_of(id).as_deref()));
        at = range.end;
        moved.push((range, out.len() as isize - at as isize));
    }
    out.push_str(&text[at..]);
    let ranges = (ranges.iter())
        .filter(|(s, e)| !moved.iter().any(|(m, _)| *s < m.end && m.start < *e))
        .map(|&(s, e)| {
            let shift = (moved.iter().rev())
                .find(|(m, _)| m.end <= s)
                .map_or(0, |(_, by)| *by);
            ((s as isize + shift) as usize, (e as isize + shift) as usize)
        })
        .collect();
    (out, ranges)
}

/// `text` with each mention of a session read as [`mentioned_title`] of
/// the title `title_of` gives it.
pub fn with_session_titles(text: &str, title_of: impl Fn(SessionId) -> Option<String>) -> String {
    with_session_titles_mapped(text, &[], title_of).0
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "01JQ5N2Z8X6Y7W3V4T5S6R7Q8P";
    const B: &str = "01M9WR912210MT5GXRN049K4BZ";

    fn id(s: &str) -> SessionId {
        s.parse().unwrap()
    }

    #[test]
    fn mentions_are_whole_ids_starting_a_word() {
        let text = format!("ask @session:{A}, then x@session:{B} and @session:{B}/x.");
        assert_eq!(
            session_mentions(&text),
            [(4..4 + SESSION_PREFIX.len() + 26, id(A))]
        );
        let lower = A.to_ascii_lowercase();
        assert!(session_mentions(&format!("@session:{lower}")).is_empty());
        assert!(session_mentions("@session:01JQ5N2Z").is_empty());
        assert_eq!(session_mentions(&format!("@session:{B}"))[0].1, id(B));
    }

    #[test]
    fn a_mention_reads_as_the_sessions_title_else_its_id() {
        let text = format!("ask @session:{A} what @session:{B} found");
        let titled = |s: SessionId| (s == id(A)).then(|| "list the files".to_owned());
        assert_eq!(
            with_session_titles(&text, titled),
            "ask “list the files” what session 01M9WR91 found"
        );
        let long = "a very long title that goes on and on past where it is cut";
        assert_eq!(
            with_session_titles(&format!("@session:{A}"), |_| Some(long.into())),
            "“a very long title that goes on and on…”"
        );
        assert_eq!(with_session_titles("no mention", |_| None), "no mention");
    }

    #[test]
    fn ranges_follow_their_text_and_those_on_a_mention_drop() {
        let text = format!("fix @session:{A} bug");
        let mention_at = 4;
        let bug = text.find("bug").unwrap();
        let (out, ranges) = with_session_titles_mapped(
            &text,
            &[(0, 3), (mention_at + 2, mention_at + 5), (bug, bug + 3)],
            |_| Some("x".into()),
        );
        assert_eq!(out, "fix “x” bug");
        let bug_now = out.find("bug").unwrap();
        assert_eq!(ranges, [(0, 3), (bug_now, bug_now + 3)]);
    }
}
