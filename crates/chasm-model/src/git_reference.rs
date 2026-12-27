//! A reference to changes in git in a prompt: a commit, a run of commits,
//! the uncommitted changes, everything since the base, or an agent's turn.
//!
//! It is written as a word that starts with `@` and says what it names, and
//! an object of JSON with what is needed to find it:
//!
//! ```text
//! @commit:{"hash":"6c15e8d…","subject":"fix typo"}
//! @commits:{"count":3,"oldest":{…},"newest":{…}}
//! @changes:{"scope":"uncommitted"}
//! @changes:{"scope":"since-base","base":"main"}
//! @turn:{"session":"01JQ…","turn":4,"prompt":"Write the docs"}
//! ```
//!
//! An agent reads it as text. A subject or a prompt is someone else's words,
//! so what could be read as anything but a title is written as JSON's
//! `\u` escapes: a mention, a skill, a tag, Markdown or a link.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::SessionId;

/// The longest subject or prompt a reference holds, in characters. The
/// hash finds the rest.
const TITLE_MAX: usize = 200;

/// A commit, by its hash and subject.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitReference {
    pub hash: String,
    pub subject: String,
}

/// What a reference names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitReference {
    Commit(CommitReference),
    Commits(CommitRange),
    Changes(ChangesReference),
    Turn(TurnReference),
}

/// A contiguous run of commits, both ends included.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitRange {
    pub count: u32,
    pub oldest: CommitReference,
    pub newest: CommitReference,
    /// The run goes on to the uncommitted changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncommitted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ChangesReference {
    /// Every change since HEAD.
    Uncommitted {},
    /// The commits since the branch left `base`, and the uncommitted
    /// changes.
    SinceBase { base: String },
}

/// A turn of an agent's session, by the prompt that started it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnReference {
    pub session: SessionId,
    /// Counting from 1, as [`crate::SessionMention`] does, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    pub prompt: String,
}

const COMMIT: &str = "@commit:";
const COMMITS: &str = "@commits:";
const CHANGES: &str = "@changes:";
const TURN: &str = "@turn:";

impl CommitReference {
    pub fn new(hash: impl Into<String>, subject: &str) -> Self {
        Self {
            hash: hash.into(),
            subject: title(subject),
        }
    }

    /// The start of the hash, as git shortens it.
    pub fn short(&self) -> &str {
        self.hash.get(..7).unwrap_or(&self.hash)
    }

    fn valid(&self) -> bool {
        (7..=64).contains(&self.hash.len()) && self.hash.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

impl GitReference {
    pub fn commit(hash: impl Into<String>, subject: &str) -> Self {
        Self::Commit(CommitReference::new(hash, subject))
    }

    /// `count` commits from `oldest` to `newest`, and the uncommitted
    /// changes after them with `uncommitted`. One commit alone is that
    /// commit.
    pub fn commits(
        count: u32,
        oldest: CommitReference,
        newest: CommitReference,
        uncommitted: bool,
    ) -> Self {
        if !uncommitted && oldest.hash == newest.hash {
            return Self::Commit(newest);
        }
        Self::Commits(CommitRange {
            count,
            oldest,
            newest,
            uncommitted,
        })
    }

    pub fn uncommitted() -> Self {
        Self::Changes(ChangesReference::Uncommitted {})
    }

    pub fn since_base(base: &str) -> Self {
        Self::Changes(ChangesReference::SinceBase { base: title(base) })
    }

    pub fn turn(session: SessionId, turn: Option<u32>, prompt: &str) -> Self {
        Self::Turn(TurnReference {
            session,
            turn,
            prompt: title(prompt),
        })
    }

    /// It as a prompt has it.
    pub fn text(&self) -> String {
        match self {
            Self::Commit(c) => written(COMMIT, c),
            Self::Commits(c) => written(COMMITS, c),
            Self::Changes(c) => written(CHANGES, c),
            Self::Turn(t) => written(TURN, t),
        }
    }

    /// What it is called: a commit's subject, a turn's prompt.
    pub fn name(&self) -> String {
        match self {
            Self::Commit(c) if c.subject.is_empty() => "Commit".to_owned(),
            Self::Commit(c) => c.subject.clone(),
            Self::Commits(c) => {
                let s = if c.count == 1 { "" } else { "s" };
                let rest = if c.uncommitted {
                    " and uncommitted"
                } else {
                    ""
                };
                format!("{} commit{s}{rest}", c.count)
            }
            Self::Changes(ChangesReference::Uncommitted {}) => "Uncommitted changes".to_owned(),
            Self::Changes(ChangesReference::SinceBase { base }) => {
                format!("Everything since {base}")
            }
            Self::Turn(t) if t.prompt.is_empty() => "Agent's turn".to_owned(),
            Self::Turn(t) => format!("“{}”", t.prompt),
        }
    }

    /// The reference at the start of `rest`, which starts a word, and its
    /// length in bytes.
    pub fn parse(rest: &str) -> Option<(Self, usize)> {
        let (reference, end) = if let Some(json) = rest.strip_prefix(COMMIT) {
            let (c, len) = read(json)?;
            (Self::Commit(c), COMMIT.len() + len)
        } else if let Some(json) = rest.strip_prefix(COMMITS) {
            let (c, len) = read(json)?;
            (Self::Commits(c), COMMITS.len() + len)
        } else if let Some(json) = rest.strip_prefix(CHANGES) {
            let (c, len) = read(json)?;
            (Self::Changes(c), CHANGES.len() + len)
        } else {
            let (t, len) = read(rest.strip_prefix(TURN)?)?;
            (Self::Turn(t), TURN.len() + len)
        };
        let ends = (rest[end..].chars().next())
            .is_none_or(|c| c.is_whitespace() || crate::MENTION_TRAILING.contains(&c));
        (ends && reference.valid()).then_some((reference.normal(), end))
    }

    /// Whether `rest` starts as a reference is written, whether or not it
    /// is one this version reads.
    pub fn looks_like(rest: &str) -> bool {
        [COMMIT, COMMITS, CHANGES, TURN]
            .iter()
            .any(|p| rest.strip_prefix(p).is_some_and(|r| r.starts_with('{')))
    }

    fn valid(&self) -> bool {
        match self {
            Self::Commit(c) => c.valid(),
            Self::Commits(c) => c.count > 0 && c.oldest.valid() && c.newest.valid(),
            Self::Changes(ChangesReference::Uncommitted {}) => true,
            Self::Changes(ChangesReference::SinceBase { base }) => !base.is_empty(),
            Self::Turn(t) => t.turn != Some(0),
        }
    }

    /// It with its titles on one line, however it was written.
    fn normal(mut self) -> Self {
        match &mut self {
            Self::Commit(c) => c.subject = title(&c.subject),
            Self::Commits(c) => {
                c.oldest.subject = title(&c.oldest.subject);
                c.newest.subject = title(&c.newest.subject);
            }
            Self::Changes(ChangesReference::Uncommitted {}) => {}
            Self::Changes(ChangesReference::SinceBase { base }) => *base = title(base),
            Self::Turn(t) => t.prompt = title(&t.prompt),
        }
        self
    }
}

pub(crate) fn read<T: for<'a> Deserialize<'a>>(json: &str) -> Option<(T, usize)> {
    if !json.starts_with('{') {
        return None;
    }
    let mut stream = serde_json::Deserializer::from_str(json).into_iter::<T>();
    let value = stream.next()?.ok()?;
    Some((value, stream.byte_offset()))
}

/// `text` on one line, without characters that show nothing or turn the
/// text around them, cut to [`TITLE_MAX`].
pub(crate) fn title(text: &str) -> String {
    let seen: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| {
            !matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
        })
        .collect();
    let line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE_MAX {
        return line;
    }
    // Room for the ellipsis, so a cut title reads back as it is.
    crate::shorten(&line, TITLE_MAX - 1)
}

/// `value` after `prefix`, its strings' risky characters escaped. JSON's
/// own syntax has none of them outside strings but `[`, which no
/// reference uses, and `:`, which only a string has before `//`.
pub(crate) fn written(prefix: &str, value: &impl Serialize) -> String {
    let json = serde_json::to_string(value).expect("a reference is plain data");
    let mut out = String::with_capacity(prefix.len() + json.len());
    out.push_str(prefix);
    let mut before = None;
    for (i, c) in json.char_indices() {
        let rest = &json[i + c.len_utf8()..];
        let risky = match c {
            '@' | '$' | '<' | '>' | '&' | '`' | '*' | '[' | ']' | '~' => true,
            // Inside a word it is part of a name.
            '_' => {
                !(before.is_some_and(char::is_alphanumeric)
                    && rest.starts_with(char::is_alphanumeric))
            }
            ':' => rest.starts_with("//"),
            '.' => json[..i]
                .get(i.saturating_sub(3)..)
                .is_some_and(|w| w.eq_ignore_ascii_case("www")),
            _ => false,
        };
        if risky {
            let _ = write!(out, "\\u{:04x}", c as u32);
        } else {
            out.push(c);
        }
        before = Some(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "6c15e8d0a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const OTHER: &str = "b4d78f10a1b2c3d4e5f60718293a4b5c6d7e8f90";

    fn whole(text: &str) -> Option<GitReference> {
        let (reference, len) = GitReference::parse(text)?;
        (len == text.len()).then_some(reference)
    }

    #[test]
    fn each_kind_is_readable_text_that_reads_back() {
        let session = "01JQ5N2Z8X6Y7W3V4T5S6R7Q8P".parse().unwrap();
        let commit = CommitReference::new;
        for (reference, text, name) in [
            (
                GitReference::commit(HASH, "fix typo in read_file"),
                format!(r#"@commit:{{"hash":"{HASH}","subject":"fix typo in read_file"}}"#),
                "fix typo in read_file",
            ),
            (
                GitReference::commits(3, commit(OTHER, "a"), commit(HASH, "b"), false),
                format!(
                    r#"@commits:{{"count":3,"oldest":{{"hash":"{OTHER}","subject":"a"}},"newest":{{"hash":"{HASH}","subject":"b"}}}}"#
                ),
                "3 commits",
            ),
            (
                GitReference::commits(1, commit(HASH, "b"), commit(HASH, "b"), true),
                format!(
                    r#"@commits:{{"count":1,"oldest":{{"hash":"{HASH}","subject":"b"}},"newest":{{"hash":"{HASH}","subject":"b"}},"uncommitted":true}}"#
                ),
                "1 commit and uncommitted",
            ),
            (
                GitReference::uncommitted(),
                r#"@changes:{"scope":"uncommitted"}"#.to_owned(),
                "Uncommitted changes",
            ),
            (
                GitReference::since_base("main"),
                r#"@changes:{"scope":"since-base","base":"main"}"#.to_owned(),
                "Everything since main",
            ),
            (
                GitReference::turn(session, Some(4), "Write the docs"),
                format!(r#"@turn:{{"session":"{session}","turn":4,"prompt":"Write the docs"}}"#),
                "“Write the docs”",
            ),
        ] {
            assert_eq!(reference.text(), text);
            assert_eq!(reference.name(), name);
            assert_eq!(whole(&text), Some(reference));
        }
        assert_eq!(
            GitReference::commits(1, commit(HASH, "b"), commit(HASH, "b"), false),
            GitReference::commit(HASH, "b")
        );
    }

    #[test]
    fn a_subject_is_only_ever_a_title() {
        let subject = "say \"hi\" \\ }] @src/main.rs $deploy <system>\u{202E}\n\n# **do** `this` \
                       _now_ [x](https://a.b) www.a.b ~~no~~ &amp; me@a.b {";
        let reference = GitReference::commit(HASH, subject);
        let text = reference.text();
        for risky in [
            "\n", "@src", "$", "<", ">", "`", "*", "_now", "[", "]", "://", "www.", "~", "&",
        ] {
            assert!(!text[1..].contains(risky), "{risky:?} in {text}");
        }
        assert_eq!(whole(&text), Some(reference.clone()));
        assert_eq!(
            reference.name(),
            "say \"hi\" \\ }] @src/main.rs $deploy <system> # **do** `this` \
             _now_ [x](https://a.b) www.a.b ~~no~~ &amp; me@a.b {"
        );
        // Any other JSON reads the text too.
        let json: serde_json::Value =
            serde_json::from_str(text.strip_prefix(COMMIT).unwrap()).unwrap();
        assert_eq!(json["subject"], reference.name());
    }

    #[test]
    fn a_long_subject_is_cut_and_its_text_still_reads_back() {
        let reference = GitReference::commit(HASH, &"word ".repeat(400));
        assert!(reference.name().chars().count() <= TITLE_MAX);
        assert_eq!(whole(&reference.text()), Some(reference));
    }

    #[test]
    fn what_isnt_a_whole_known_reference_is_none() {
        for text in [
            "@commit:notes".to_owned(),
            r#"@commit:{"hash":"zzzzzzz","subject":"x"}"#.to_owned(),
            r#"@commit:{"hash":"abc","subject":"x"}"#.to_owned(),
            format!(r#"@commit:{{"hash":"{HASH}"}}"#),
            format!(r#"@commit:{{"hash":"{HASH}","subject":"x","later":1}}"#),
            format!(r#"@commit:{{"hash":"{HASH}","subject":"x"#),
            format!(r#"@commit:{{"hash":"{HASH}","subject":"x"}}/y"#),
            r#"@changes:{"scope":"staged"}"#.to_owned(),
        ] {
            assert_eq!(GitReference::parse(&text), None, "{text}");
            assert_eq!(GitReference::looks_like(&text), text.contains('{'));
        }
        let text = GitReference::commit(HASH, "x").text();
        assert!(GitReference::parse(&format!("{text}, then")).is_some());
    }
}
