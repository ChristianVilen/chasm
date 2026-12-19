//! Chasm links: URLs that bring an installation's app to a session, one
//! turn of it, or a folder.
//!
//! | URL | Destination |
//! | --- | --- |
//! | `chasm://session/<id>` | the session with that whole ID |
//! | `chasm://session/<id>#<turn>` | the start of turn `<turn>` of it, from 1 |
//! | `chasm://open?path=<path>` | the checkout or folder holding that absolute path |
//!
//! Each channel has its own scheme ([`scheme_for_channel`]): `chasm` for
//! stable, `chasm-<channel>` for any other, so a link opens in the
//! installation it was copied from and no other. The packaging scripts
//! (scripts/url-scheme) map a channel to its scheme the same way.
//!
//! Parsing is strict: a link is one of the shapes above, read as written,
//! with no other fields, no user, port or empty parts, and a path that is
//! absolute and valid UTF-8 once its escapes are decoded, which happens
//! once. A `+` is a plus, not a space. Nothing in a path is expanded or
//! interpreted.

use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::SessionMention;

/// Stable's scheme, and the start of every other channel's.
pub const STABLE_SCHEME: &str = "chasm";

/// The longest link parsed, in bytes: room for a long path with every
/// byte escaped.
pub const MAX_LINK_LEN: usize = 16 * 1024;

const SESSION_ROUTE: &str = "session/";
const OPEN_ROUTE: &str = "open?path=";

/// The URL scheme of `channel`'s installation: `chasm` for stable,
/// `chasm-<channel>` for any other, each `_` of the channel's name a `.`,
/// which schemes allow and channel names don't, so two channels never
/// share a scheme.
pub fn scheme_for_channel(channel: &str) -> String {
    match channel {
        "stable" => STABLE_SCHEME.to_owned(),
        other => format!("{STABLE_SCHEME}-{}", other.replace('_', ".")),
    }
}

/// Where a link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A session, or one turn of it.
    Session(SessionMention),
    /// The checkout or folder holding an absolute path, as written.
    Open(PathBuf),
}

/// Why text isn't a link of a scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// Longer than [`MAX_LINK_LEN`].
    TooLong,
    /// A link of another scheme, which another installation opens.
    OtherScheme(String),
    /// Not a link of any shape this scheme has.
    Malformed(&'static str),
    /// A path a link can't carry as it is.
    Unrepresentable(&'static str),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "the link is too long"),
            Self::OtherScheme(scheme) => {
                write!(f, "the link is for another Chasm installation ({scheme}:)")
            }
            Self::Malformed(why) => write!(f, "not a Chasm link: {why}"),
            Self::Unrepresentable(why) => write!(f, "no link can name the path: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}

impl Link {
    /// The link of this destination in `scheme`. A path must be absolute
    /// and valid UTF-8.
    pub fn format(&self, scheme: &str) -> Result<String, LinkError> {
        match self {
            Self::Session(mention) => Ok(session_link(scheme, *mention)),
            Self::Open(path) => open_link(scheme, path),
        }
    }

    /// `text`, a whole link of `scheme`, read strictly as the module says.
    pub fn parse(scheme: &str, text: &str) -> Result<Self, LinkError> {
        if text.len() > MAX_LINK_LEN {
            return Err(LinkError::TooLong);
        }
        let Some((given, rest)) = text.split_once("://") else {
            return Err(LinkError::Malformed("no scheme"));
        };
        if !given.eq_ignore_ascii_case(scheme) {
            return Err(if is_scheme(given) && starts_chasm(given) {
                LinkError::OtherScheme(given.to_ascii_lowercase())
            } else {
                LinkError::Malformed("not a Chasm scheme")
            });
        }
        if let Some(rest) = rest.strip_prefix(SESSION_ROUTE) {
            return parse_session(rest).map(Self::Session);
        }
        if let Some(value) = rest.strip_prefix(OPEN_ROUTE) {
            return parse_path(value).map(Self::Open);
        }
        Err(LinkError::Malformed("unsupported link"))
    }
}

/// The link of `mention` in `scheme`.
pub fn session_link(scheme: &str, mention: SessionMention) -> String {
    match mention.turn {
        Some(turn) => format!("{scheme}://{SESSION_ROUTE}{}#{turn}", mention.session),
        None => format!("{scheme}://{SESSION_ROUTE}{}", mention.session),
    }
}

/// The link of the folder `path` in `scheme`: absolute, valid UTF-8,
/// without NUL and short enough for [`Link::parse`], or it can't be one.
pub fn open_link(scheme: &str, path: &Path) -> Result<String, LinkError> {
    let Some(text) = path.to_str() else {
        return Err(LinkError::Unrepresentable("not valid UTF-8"));
    };
    if !path.is_absolute() {
        return Err(LinkError::Unrepresentable("not an absolute path"));
    }
    if text.contains('\0') {
        return Err(LinkError::Unrepresentable("a NUL in the path"));
    }
    let mut out = format!("{scheme}://{OPEN_ROUTE}");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    if out.len() > MAX_LINK_LEN {
        return Err(LinkError::TooLong);
    }
    Ok(out)
}

fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn starts_chasm(scheme: &str) -> bool {
    let lower = scheme.to_ascii_lowercase();
    lower == STABLE_SCHEME || lower.starts_with(&format!("{STABLE_SCHEME}-"))
}

fn parse_session(rest: &str) -> Result<SessionMention, LinkError> {
    let (id, turn) = match rest.split_once('#') {
        Some((id, turn)) => (id, Some(turn)),
        None => (rest, None),
    };
    let session = id
        .parse()
        .map_err(|_| LinkError::Malformed("not a whole session ID"))?;
    let turn = match turn {
        None => None,
        Some(turn) => Some(
            crate::session_mention::parse_turn(turn)
                .filter(|&t| t > 0)
                .ok_or(LinkError::Malformed("not a turn number"))?,
        ),
    };
    Ok(SessionMention { session, turn })
}

/// Characters a path's value may hold unescaped: those of a query,
/// RFC 3986, but the ones that would start another field or a fragment.
fn plain_in_value(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~!$'()*+,;:@/".contains(&byte)
}

fn parse_path(value: &str) -> Result<PathBuf, LinkError> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut raw = value.bytes();
    while let Some(byte) = raw.next() {
        match byte {
            b'%' => {
                let hex = |b: Option<u8>| {
                    b.and_then(|b| (b as char).to_digit(16))
                        .ok_or(LinkError::Malformed("an invalid escape"))
                };
                let high = hex(raw.next())?;
                let low = hex(raw.next())?;
                bytes.push((high * 16 + low) as u8);
            }
            b'&' | b'=' => return Err(LinkError::Malformed("more than one field")),
            b'#' => return Err(LinkError::Malformed("a fragment")),
            byte if plain_in_value(byte) => bytes.push(byte),
            _ => return Err(LinkError::Malformed("a character that must be escaped")),
        }
    }
    if bytes.contains(&0) {
        return Err(LinkError::Malformed("a NUL in the path"));
    }
    let path = String::from_utf8(bytes).map_err(|_| LinkError::Malformed("not UTF-8"))?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(LinkError::Malformed("not an absolute path"));
    }
    Ok(path)
}

static SCHEME: OnceLock<String> = OnceLock::new();

/// Makes `scheme` the one this process's text recognizes session links
/// of ([`session_mentions`](crate::session_mentions)); called once, as a
/// process learns its channel. Without it, no link is recognized.
pub fn set_scheme(scheme: String) {
    let _ = SCHEME.set(scheme);
}

/// The scheme [`set_scheme`] gave this process.
pub fn scheme() -> Option<&'static str> {
    SCHEME.get().map(String::as_str)
}

/// Characters that may come right before a link in text: none, or one
/// that can't continue a scheme.
fn starts_word(before: Option<char>) -> bool {
    before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '+' | '-' | '.' | '/' | '@')))
}

/// The session links of `scheme` in `text`, where each is, in order. A
/// link ends at whitespace, less any [`MENTION_TRAILING`]
/// (crate::MENTION_TRAILING) punctuation after it, and starts a word or
/// follows punctuation that can't be part of a scheme. Text that starts
/// like one but isn't a whole link stays text.
pub fn session_links(text: &str, scheme: &str) -> Vec<(Range<usize>, SessionMention)> {
    let prefix = format!("{scheme}://{SESSION_ROUTE}").to_ascii_lowercase();
    // A scheme is any case; lowering ASCII keeps every byte where it is.
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = lower[at..].find(&prefix) {
        let start = at + found;
        at = start + prefix.len();
        if !starts_word(text[..start].chars().next_back()) {
            continue;
        }
        let rest = &text[start..];
        let word = &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())];
        let word = word.trim_end_matches(crate::MENTION_TRAILING);
        if let Ok(Link::Session(mention)) = Link::parse(scheme, word) {
            out.push((start..start + word.len(), mention));
            at = start + word.len();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01JQ5N2Z8X6Y7W3V4T5S6R7Q8P";

    fn mention(turn: Option<u32>) -> SessionMention {
        SessionMention {
            session: ID.parse().unwrap(),
            turn,
        }
    }

    #[test]
    fn each_channel_has_its_own_scheme() {
        assert_eq!(scheme_for_channel("stable"), "chasm");
        assert_eq!(scheme_for_channel("preview"), "chasm-preview");
        assert_eq!(scheme_for_channel("dev-my-repo"), "chasm-dev-my-repo");
        assert_eq!(scheme_for_channel("a_b"), "chasm-a.b");
        // Underscores and hyphens stay apart.
        assert_ne!(scheme_for_channel("a_b"), scheme_for_channel("a-b"));
        assert!(is_scheme(&scheme_for_channel("0day_x-1")));
    }

    #[test]
    fn session_links_round_trip() {
        for turn in [None, Some(1), Some(42), Some(u32::MAX)] {
            let link = Link::Session(mention(turn));
            let text = link.format("chasm-preview").unwrap();
            assert_eq!(Link::parse("chasm-preview", &text), Ok(link));
        }
        assert_eq!(
            Link::Session(mention(Some(3))).format("chasm").unwrap(),
            format!("chasm://session/{ID}#3")
        );
    }

    #[test]
    fn path_links_round_trip_every_character() {
        for path in [
            "/Users/raine/code/chasm",
            "/a b/c+d/e%f/g#h/i&j/k=l/m?n",
            "/ünïcödé/日本語/🦀",
            "/quote\"s/back\\slash/'single'/new\nline/tab\t",
            "/",
        ] {
            let link = Link::Open(PathBuf::from(path));
            let text = link.format("chasm").unwrap();
            assert!(!text[8..].contains(['/', ' ', '+', '#', '&']), "{text}");
            assert_eq!(Link::parse("chasm", &text), Ok(link), "{text}");
        }
        assert_eq!(
            open_link("chasm", Path::new("/Users/raine/code/chasm")).unwrap(),
            "chasm://open?path=%2FUsers%2Fraine%2Fcode%2Fchasm"
        );
    }

    #[test]
    fn plus_is_literal_and_escapes_decode_once() {
        assert_eq!(
            Link::parse("chasm", "chasm://open?path=/a+b/%2541"),
            Ok(Link::Open("/a+b/%41".into()))
        );
        // Written by hand, unescaped slashes read as they are.
        assert_eq!(
            Link::parse("chasm", "chasm://open?path=/Users/me/code"),
            Ok(Link::Open("/Users/me/code".into()))
        );
    }

    #[test]
    fn paths_a_link_cant_carry_are_reported() {
        assert!(matches!(
            open_link("chasm", Path::new("relative/dir")),
            Err(LinkError::Unrepresentable(_))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let bad = std::ffi::OsStr::from_bytes(b"/a\xff");
            assert!(matches!(
                open_link("chasm", Path::new(bad)),
                Err(LinkError::Unrepresentable(_))
            ));
        }
        // What the parser would refuse isn't made.
        assert!(matches!(
            open_link("chasm", Path::new("/a\0b")),
            Err(LinkError::Unrepresentable(_))
        ));
        let long = format!("/{}", "a".repeat(MAX_LINK_LEN));
        assert_eq!(
            open_link("chasm", Path::new(&long)),
            Err(LinkError::TooLong)
        );
    }

    #[test]
    fn anything_else_is_rejected() {
        let long = format!("chasm://open?path=/{}", "a".repeat(MAX_LINK_LEN));
        let cases = [
            "chasm:session/X".to_owned(),
            format!("chasm://session/{}", ID.to_ascii_lowercase()),
            format!("chasm://session/{ID}/"),
            format!("chasm://session/{ID}?x=1"),
            format!("chasm://session/{ID}#"),
            format!("chasm://session/{ID}#0"),
            format!("chasm://session/{ID}#01"),
            format!("chasm://session/{ID}#4294967296"),
            format!("chasm://session/{ID}#1#2"),
            format!("chasm://user@session/{ID}"),
            format!("chasm://session:80/{ID}"),
            format!("chasm:///session/{ID}"),
            "chasm://open?path=relative".to_owned(),
            "chasm://open?path=".to_owned(),
            "chasm://open?path=%2Fa&path=%2Fb".to_owned(),
            "chasm://open?path=%2Fa&x=1".to_owned(),
            "chasm://open?path=%2Fa#frag".to_owned(),
            "chasm://open?path=%2Fa%2".to_owned(),
            "chasm://open?path=%2Fa%zz".to_owned(),
            "chasm://open?path=%2Fa%00b".to_owned(),
            "chasm://open?path=%2Fa%FF".to_owned(),
            "chasm://open?path=/a b".to_owned(),
            "chasm://open?path=/a=b".to_owned(),
            "chasm://open/?path=%2Fa".to_owned(),
            "chasm://open?dir=%2Fa".to_owned(),
            "chasm://open?path=%2Fa&".to_owned(),
            "chasm://OPEN?path=%2Fa".to_owned(),
            "chasm://run?cmd=ls".to_owned(),
            "chasm://open?path=$HOME".to_owned(),
            "https://open?path=%2Fa".to_owned(),
            long,
        ];
        for text in cases {
            let parsed = Link::parse("chasm", &text);
            assert!(parsed.is_err(), "{text}: {parsed:?}");
        }
        assert_eq!(
            Link::parse("chasm", &format!("chasm-preview://session/{ID}")),
            Err(LinkError::OtherScheme("chasm-preview".into()))
        );
        assert_eq!(
            Link::parse("chasm-preview", &format!("chasm://session/{ID}")),
            Err(LinkError::OtherScheme("chasm".into()))
        );
        // A scheme reads the same in any case.
        assert!(Link::parse("chasm", &format!("CHASM://session/{ID}")).is_ok());
    }

    #[test]
    fn links_in_text_keep_their_punctuation() {
        let a = format!("chasm://session/{ID}");
        let b = format!("chasm://session/{ID}#7");
        let text = format!(
            "see ({a}), {b}. and xchasm://session/{ID} or `{a}` chasm-preview://session/{ID} {a}"
        );
        let found: Vec<_> = session_links(&text, "chasm")
            .into_iter()
            .map(|(r, m)| (&text[r], m))
            .collect();
        assert_eq!(
            found,
            [
                (a.as_str(), mention(None)),
                (b.as_str(), mention(Some(7))),
                (a.as_str(), mention(None)),
            ]
        );
        assert!(session_links(&format!("chasm://session/{ID}x"), "chasm").is_empty());
        // As the parser reads a scheme in any case, so does text.
        let upper = format!("see CHASM://session/{ID}#2");
        assert_eq!(
            session_links(&upper, "chasm"),
            [(4..upper.len(), mention(Some(2)))]
        );
        assert!(session_links(&text, "chasm-other").is_empty());
    }
}
