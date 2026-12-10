//! What a prompt names, without GPUI: its command, `/name` as its first
//! word, and its mentions, `@path`, `@"a path"` or `@agent-name` starting
//! a word. The composer draws the ones that exist as pills, and the
//! transcript draws them in a sent prompt.

use std::ops::Range;

use chasm_model::{AgentCommand, CommandKind, Harness};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `/name` or `$name`, the prompt's first word, as typed.
    Command(String),
    /// `@agent-name`.
    Agent(String),
    /// `@path` or `@"path"`, as typed: relative to the session's directory.
    Path(String),
}

/// A token and where it is in the text, in UTF-8 bytes, its `/` or `@`
/// and quotes included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub range: Range<usize>,
    pub kind: Token,
}

/// Punctuation that ends a sentence after a mention, not part of it.
const TRAILING: &[char] = &[',', ';', ':', '!', '?', ')', ']', '}', '.', '\''];

/// The command and mentions in `text`, in order.
pub fn tokens(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut words = text.char_indices().peekable();
    let mut at_word = true;
    while let Some((i, c)) = words.next() {
        if c.is_whitespace() {
            at_word = true;
            continue;
        }
        if !at_word {
            continue;
        }
        at_word = false;
        let rest = &text[i..];
        if i == 0 && (c == '/' || c == '$') {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let name = &rest[1..end];
            if !name.is_empty() && !name.contains('/') {
                out.push(Found {
                    range: 0..end,
                    kind: Token::Command(rest[..end].to_owned()),
                });
            }
            continue;
        }
        if c != '@' {
            continue;
        }
        if let Some(quoted) = rest.strip_prefix("@\"") {
            let Some(close) = quoted
                .find(['"', '\n'])
                .filter(|&j| quoted[j..].starts_with('"'))
            else {
                continue;
            };
            let end = i + 2 + close + 1;
            if close > 0 {
                out.push(Found {
                    range: i..end,
                    kind: Token::Path(quoted[..close].to_owned()),
                });
            }
            // Skip past the closing quote.
            while words.peek().is_some_and(|(j, _)| *j < end) {
                words.next();
            }
            continue;
        }
        let word = &rest[1..rest.find(char::is_whitespace).unwrap_or(rest.len())];
        let word = word.trim_end_matches(TRAILING);
        if word.is_empty() || word.contains('@') {
            continue;
        }
        let range = i..i + 1 + word.len();
        // An agent's name has no `/` or `.`, which a file's path has.
        let kind = match word.strip_prefix("agent-") {
            Some(name) if !name.is_empty() && !name.contains(['/', '.']) => {
                Token::Agent(name.to_owned())
            }
            _ => Token::Path(word.to_owned()),
        };
        out.push(Found { range, kind });
    }
    out
}

/// Whether a mention can name `path`. A quote or a new line can't be in
/// one: a quote would end a quoted mention early or start one, a mention
/// ends at a new line, and mentions have no escapes.
pub fn mentionable(path: &str) -> bool {
    !path.contains(['"', '\n'])
}

/// Whether `@path` would read as something else, so its mention needs
/// quotes: whitespace or `@` in it, punctuation ending it, or a name like
/// an agent's.
pub fn needs_quotes(path: &str) -> bool {
    path.contains(|c: char| c.is_whitespace() || c == '@')
        || path.ends_with(TRAILING)
        || path
            .strip_prefix("agent-")
            .is_some_and(|name| !name.contains(['/', '.']))
}

/// Whether `typed` names one of the agent's commands or skills as
/// `harness` takes it.
pub fn has_command(commands: &[AgentCommand], typed: &str, harness: Harness) -> bool {
    command(commands, typed, harness).is_some()
}

/// The agent's command or skill `typed` names as `harness` takes it.
pub fn command<'a>(
    commands: &'a [AgentCommand],
    typed: &str,
    harness: Harness,
) -> Option<&'a AgentCommand> {
    commands
        .iter()
        .find(|c| c.kind != CommandKind::Agent && c.invocation(harness) == typed)
}

/// Whether the agent has subagent `name`.
pub fn has_agent(commands: &[AgentCommand], name: &str) -> bool {
    commands
        .iter()
        .any(|c| c.kind == CommandKind::Agent && c.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(&str, Token)> {
        tokens(text)
            .into_iter()
            .map(|f| (&text[f.range.clone()], f.kind))
            .collect()
    }

    #[test]
    fn a_prompt_names_its_command_and_mentions() {
        assert_eq!(
            found("/review @src/main.rs, and @agent-Explore"),
            [
                ("/review", Token::Command("/review".into())),
                ("@src/main.rs", Token::Path("src/main.rs".into())),
                ("@agent-Explore", Token::Agent("Explore".into())),
            ]
        );
        assert_eq!(
            found("see @\"docs/a b.md\" then @x"),
            [
                ("@\"docs/a b.md\"", Token::Path("docs/a b.md".into())),
                ("@x", Token::Path("x".into())),
            ]
        );
        // Only the first word is a command, and a path isn't one.
        assert_eq!(found("hi /review"), []);
        assert_eq!(found("/usr/bin"), []);
        // Mid-word, as in an address, an `@` mentions nothing.
        assert_eq!(found("mail me@host"), []);
        assert_eq!(found("@ @\"open"), []);
        assert_eq!(found("é @a"), [("@a", Token::Path("a".into()))]);
        // A path that starts like an agent's name is still a path.
        assert_eq!(
            found("@agent-cli/main.rs @agent-notes.md"),
            [
                (
                    "@agent-cli/main.rs",
                    Token::Path("agent-cli/main.rs".into())
                ),
                ("@agent-notes.md", Token::Path("agent-notes.md".into())),
            ]
        );
    }

    #[test]
    fn a_path_the_tokens_would_misread_needs_quotes() {
        for path in ["a b.md", "notes!", "a@b.txt", "agent-build", "x)"] {
            assert!(needs_quotes(path), "{path}");
        }
        for path in ["src/main.rs", "agent-cli/", "agent-notes.md", "docs/"] {
            assert!(!needs_quotes(path), "{path}");
        }
    }

    #[test]
    fn a_path_with_a_quote_cant_be_mentioned() {
        // Quoted, the mention would end at the path's own quote.
        assert_eq!(
            found("@\"a\"b c.rs\""),
            [("@\"a\"", Token::Path("a".into()))]
        );
        assert!(!mentionable("a\"b.rs"));
        assert!(!mentionable("a\nb.rs"));
        assert!(mentionable("a b.rs"));
    }
}
