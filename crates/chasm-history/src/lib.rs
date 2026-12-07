//! Past sessions of every harness chasm knows, chasm-started or not, and the
//! full-text index over them.
//!
//! An [`Adapter`] knows one harness's files: where its transcripts are
//! ([`Adapter::discover`]), how to read one line of one into the common
//! [`Parsed`] model of titles, user prompts and assistant replies
//! ([`Adapter::line`]), and how to continue a session in the harness
//! ([`Adapter::resume`]). Tool calls, tool output and reasoning are never
//! read into it.
//!
//! [`index::Index`] keeps that model in SQLite with FTS5. It remembers how
//! far it read each file ([`cursor::Cursor`]), so a file that grew is read
//! from where it was left, and one rewritten is read again whole.
//! [`index::Searcher`] answers queries as the user types.
//!
//! The harnesses' files are only ever read.

pub mod adapters;
pub mod agy;
pub mod cursor;
pub mod index;
mod snippet;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use adapters::{Adapter, adapters};
pub use chasm_model::Harness;

/// Who said an indexed message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_i64(self) -> i64 {
        match self {
            Self::User => 0,
            Self::Assistant => 1,
        }
    }

    pub fn from_i64(n: i64) -> Self {
        if n == 0 { Self::User } else { Self::Assistant }
    }
}

/// Bytes of a message indexed; the rest of a longer one, a paste or an
/// attached file, isn't.
pub const MAX_TEXT: usize = 32 * 1024;

/// One user prompt or assistant reply, as plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub role: Role,
    /// When it was written, in Unix milliseconds, if the line says.
    pub at_ms: Option<i64>,
    pub text: String,
}

/// What lines of one transcript told: its session's identity and place,
/// and its messages, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The harness's own ID of the session.
    pub native_id: Option<String>,
    pub cwd: Option<String>,
    /// The session's name, the latest one given.
    pub title: Option<String>,
    pub items: Vec<Item>,
    /// The latest time any line carried, messages or not.
    pub last_ms: Option<i64>,
}

impl Parsed {
    fn saw(&mut self, at_ms: Option<i64>) {
        if let Some(at) = at_ms {
            self.last_ms = Some(self.last_ms.map_or(at, |l| l.max(at)));
        }
    }

    fn push(&mut self, role: Role, at_ms: Option<i64>, text: &str) {
        let mut text = text.trim();
        if text.len() > MAX_TEXT {
            let mut end = MAX_TEXT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text = &text[..end];
        }
        if !text.is_empty() {
            self.saw(at_ms);
            self.items.push(Item {
                role,
                at_ms,
                text: text.to_owned(),
            });
        }
    }
}

/// A transcript file an adapter found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub harness: Harness,
    pub path: PathBuf,
    /// zstd-compressed: it is read whole whenever it changes.
    pub compressed: bool,
    /// The session's ID when the file's place says it, before any line is
    /// read.
    pub native_id: Option<String>,
}

/// What an indexed session is, for continuing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRef<'a> {
    pub native_id: &'a str,
    pub cwd: Option<&'a str>,
    /// The file it was indexed from.
    pub path: &'a Path,
}

/// How a session continues.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resume {
    /// In a chasm Claude session, `claude --resume <native_id>`.
    Claude { native_id: String },
    /// In a terminal: `argv` in the session's directory.
    Command { argv: Vec<String> },
}

/// Whether `id` can be a harness's session ID: the characters of a UUID
/// or a file name stem, starting with a letter or digit, so it passes to a
/// resume command as one argument and never as an option.
pub fn native_id_ok(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// `argv` as one `sh -c` argument.
pub fn shell_command(argv: &[String]) -> String {
    argv.iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `s` as one word of a POSIX shell command line.
pub fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@%+,".contains(&b));
    if plain {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// `dir` with its symlinks resolved, as worktrees are listed, so a session
/// run through a link belongs where its target does. A directory that is
/// gone resolves through its deepest ancestor still there; a relative or
/// unresolvable one stays as it is.
pub fn canonical_dir(dir: &str) -> String {
    let path = Path::new(dir);
    if !path.is_absolute() {
        return dir.to_owned();
    }
    for base in path.ancestors() {
        if let Ok(real) = std::fs::canonicalize(base) {
            let rest = path.strip_prefix(base).expect("an ancestor");
            let real = if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            };
            return match real.into_os_string().into_string() {
                Ok(s) => s,
                Err(_) => dir.to_owned(),
            };
        }
    }
    dir.to_owned()
}

/// The user's home directory.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        let argv = ["pi", "--session", "/a b/it's.jsonl"].map(str::to_owned);
        assert_eq!(shell_command(&argv), r"pi --session '/a b/it'\''s.jsonl'");
        assert_eq!(shell_quote(""), "''");
    }
}
