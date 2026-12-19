//! A mention of another chasm session in a prompt, `@session:<id>` with
//! the session's whole ID, or of one turn of its conversation,
//! `@session:<id>#<turn>`, and how a title made of a prompt names it: by
//! the mentioned session's title, quoted, as a reader would.
//!
//! A turn is a prompt of the session's main conversation and what
//! followed it until the next prompt, numbered from 1 in the order the
//! session's timeline holds its prompts: the chat's own count, which
//! `chasm agent read <id>#<turn>` reads by.

use std::fmt;
use std::ops::Range;

use crate::SessionId;

/// What starts a mention of a session, before its ID.
pub const SESSION_PREFIX: &str = "@session:";

/// Punctuation that ends a sentence after a mention, not part of it.
pub const MENTION_TRAILING: &[char] = &[',', ';', ':', '!', '?', ')', ']', '}', '.', '\''];

/// The longest title of a mentioned session [`with_session_titles`] puts
/// in, in characters before its ellipsis.
const TITLE_MAX: usize = 40;

/// What separates a mentioned session's ID from the turn it names.
pub const TURN_MARK: char = '#';

/// What a mention names: a session, or one turn of its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionMention {
    pub session: SessionId,
    /// The turn, counting from 1.
    pub turn: Option<u32>,
}

impl SessionMention {
    /// `turn` of `session`.
    pub fn turn(session: SessionId, turn: u32) -> Self {
        Self {
            session,
            turn: Some(turn),
        }
    }

    /// The mention without its `@`, `session:<id>` or
    /// `session:<id>#<turn>`, or an address `chasm agent read` takes,
    /// `<id>#<turn>`: a whole ID in its canonical spelling and a turn
    /// counting from 1, written without leading zeros.
    pub fn parse(word: &str) -> Option<Self> {
        let word = word.strip_prefix(&SESSION_PREFIX[1..]).unwrap_or(word);
        let (id, turn) = match word.split_once(TURN_MARK) {
            Some((id, turn)) => (id, Some(parse_turn(turn)?)),
            None => (word, None),
        };
        Some(Self {
            session: id.parse().ok()?,
            turn,
        })
    }
}

/// `address` split into what comes before a turn written after it,
/// `<address>#<turn>`, and the turn; `None` when it ends in no turn.
pub fn split_turn(address: &str) -> Option<(&str, u32)> {
    let (address, turn) = address.rsplit_once(TURN_MARK)?;
    Some((address, parse_turn(turn)?))
}

/// `@session:<id>`, or `@session:<id>#<turn>`.
impl fmt::Display for SessionMention {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SESSION_PREFIX}{}", self.session)?;
        match self.turn {
            Some(turn) => write!(f, "{TURN_MARK}{turn}"),
            None => Ok(()),
        }
    }
}

/// A turn as a mention writes it: digits, from 1, no leading zero.
pub(crate) fn parse_turn(text: &str) -> Option<u32> {
    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// How a prompt mentions `session`: `@session:<id>`.
pub fn session_mention(session: SessionId) -> String {
    format!("{SESSION_PREFIX}{session}")
}

/// What `word`, a mention without its `@`, names: `session:`, a whole ID
/// in its canonical spelling, and maybe `#` and a turn; nothing else.
pub fn mentioned_session(word: &str) -> Option<SessionMention> {
    word.strip_prefix(&SESSION_PREFIX[1..])?;
    SessionMention::parse(word)
}

/// The mentions of sessions and their turns in `text`, where each is, in
/// order: `@session:` mentions, and links of the scheme this process
/// recognizes ([`crate::link::set_scheme`]). A mention starts a word and
/// may be followed by [`MENTION_TRAILING`] punctuation.
pub fn session_mentions(text: &str) -> Vec<(Range<usize>, SessionMention)> {
    session_mentions_in(text, crate::link::scheme())
}

/// Whether `text` may mention a session, as [`session_mentions`] reads
/// it: a quick check before reading it.
pub fn may_mention_session(text: &str) -> bool {
    text.contains(SESSION_PREFIX)
        || crate::link::scheme().is_some_and(|scheme| {
            // A scheme is any case.
            let prefix = format!("{scheme}://");
            (text.as_bytes().windows(prefix.len()))
                .any(|w| w.eq_ignore_ascii_case(prefix.as_bytes()))
        })
}

/// [`session_mentions`] with links of `scheme`, if any.
pub fn session_mentions_in(
    text: &str,
    scheme: Option<&str>,
) -> Vec<(Range<usize>, SessionMention)> {
    let mut out = scheme.map_or_else(Vec::new, |scheme| crate::link::session_links(text, scheme));
    out.extend(prefixed_mentions(text));
    out.sort_by_key(|(range, _)| range.start);
    out
}

fn prefixed_mentions(text: &str) -> Vec<(Range<usize>, SessionMention)> {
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
/// the start of its ID. A turn of it reads as `turn <n> of` that.
pub fn mentioned_title(mention: SessionMention, title: Option<&str>) -> String {
    let session = match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("“{}”", crate::shorten(title, TITLE_MAX)),
        None => {
            let id = mention.session.to_string();
            format!("session {}", &id[..8])
        }
    };
    match mention.turn {
        Some(turn) => format!("turn {turn} of {session}"),
        None => session,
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
    for (range, mention) in mentions {
        out.push_str(&text[at..range.start]);
        let title = title_of(mention.session);
        out.push_str(&mentioned_title(mention, title.as_deref()));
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
        let whole = |s| SessionMention {
            session: id(s),
            turn: None,
        };
        assert_eq!(
            session_mentions(&text),
            [(4..4 + SESSION_PREFIX.len() + 26, whole(A))]
        );
        let lower = A.to_ascii_lowercase();
        assert!(session_mentions(&format!("@session:{lower}")).is_empty());
        assert!(session_mentions("@session:01JQ5N2Z").is_empty());
        assert_eq!(session_mentions(&format!("@session:{B}"))[0].1, whole(B));
    }

    #[test]
    fn a_turn_follows_the_id_after_a_hash() {
        let text = format!("see @session:{A}#12. and @session:{B}#3");
        let found: Vec<_> = (session_mentions(&text).into_iter())
            .map(|(r, m)| (text[r].to_owned(), m))
            .collect();
        assert_eq!(
            found,
            [
                (format!("@session:{A}#12"), SessionMention::turn(id(A), 12)),
                (format!("@session:{B}#3"), SessionMention::turn(id(B), 3)),
            ]
        );
        for bad in ["#", "#0", "#012", "#-1", "#1x", "#1#2", "#99999999999"] {
            assert!(
                session_mentions(&format!("@session:{A}{bad}")).is_empty(),
                "{bad}"
            );
        }
        let mention = SessionMention::turn(id(A), 7);
        assert_eq!(mention.to_string(), format!("@session:{A}#7"));
        assert_eq!(
            SessionMention::parse(&mention.to_string()[1..]),
            Some(mention)
        );
        // As `chasm agent read` takes it, without the prefix.
        assert_eq!(SessionMention::parse(&format!("{A}#7")), Some(mention));
        assert_eq!(mentioned_session(&format!("{A}#7")), None);
        assert_eq!(split_turn("feature-x#3"), Some(("feature-x", 3)));
        assert_eq!(split_turn("feature-x"), None);
        assert_eq!(split_turn("feature-x#03"), None);
    }

    #[test]
    fn links_and_mentions_read_alike() {
        let text = format!("as in chasm://session/{A}#4, and @session:{B} (chasm://session/{B})");
        let found: Vec<_> = (session_mentions_in(&text, Some("chasm")).into_iter())
            .map(|(r, m)| (text[r].to_owned(), m))
            .collect();
        assert_eq!(
            found.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(),
            [
                format!("chasm://session/{A}#4"),
                format!("@session:{B}"),
                format!("chasm://session/{B}"),
            ]
        );
        assert_eq!(found[0].1, SessionMention::turn(id(A), 4));
        // Another installation's links stay text.
        assert_eq!(session_mentions_in(&text, Some("chasm-dev")).len(), 1);
        assert_eq!(session_mentions_in(&text, None).len(), 1);
    }

    #[test]
    fn a_mentioned_turn_reads_as_the_turn_of_its_session() {
        let text = format!("as in @session:{A}#4, and @session:{B}#12");
        let titled = |s: SessionId| (s == id(A)).then(|| "list the files".to_owned());
        assert_eq!(
            with_session_titles(&text, titled),
            "as in turn 4 of “list the files”, and turn 12 of session 01M9WR91"
        );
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
