//! What a prompt names, without GPUI: its command, `/name` as its first
//! word, and its mentions, `@path`, `@"a path"`, `@agent-name`,
//! `@session:<id>`, `@session:<id>#<turn>`, `@worktree:{…}`, a reference
//! to changes in git ([`GitReference`]) or to an issue or pull request
//! ([`GithubMention`]) starting a word, and links to
//! sessions of this installation's channel, `chasm://session/<id>[#<turn>]`
//! ([`chasm_model::link`]), which another channel's scheme isn't. The composer and transcript draw these as chips
//! or pills over the text, which stays as written.

use std::ops::Range;

use chasm_model::mentioned_session as session_id;
use chasm_model::{
    AgentCommand, CommandKind, GitReference, GithubMention, Harness, SessionMention,
    WorktreeMention,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `/name` or `$name`, the prompt's first word, as typed.
    Command(String),
    /// `@agent-name`.
    Agent(String),
    /// `@path` or `@"path"`, as typed: relative to the session's directory.
    Path(String),
    /// `@session:<id>`, another Chasm session, by its whole ID, or
    /// `@session:<id>#<turn>`, one turn of its conversation.
    Session(SessionMention),
    Worktree(WorktreeMention),
    /// A commit, a run of them, other changes or an agent's turn.
    Git(GitReference),
    /// An issue or pull request on GitHub.
    Github(GithubMention),
}

/// A token and where it is in the text, in UTF-8 bytes, its `/` or `@`
/// and quotes included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub range: Range<usize>,
    pub kind: Token,
}

/// Punctuation that ends a sentence after a mention, not part of it.
const TRAILING: &[char] = chasm_model::MENTION_TRAILING;

/// The command and mentions in `text`, in order.
pub fn tokens(text: &str) -> Vec<Found> {
    tokens_in(text, chasm_model::link::scheme())
}

/// [`tokens`], with session links of `scheme`, if any.
fn tokens_in(text: &str, scheme: Option<&str>) -> Vec<Found> {
    let links: Vec<_> = scheme
        .map(|scheme| chasm_model::link::session_links(text, scheme))
        .unwrap_or_default()
        .into_iter()
        .map(|(range, mention)| Found {
            range,
            kind: Token::Session(mention),
        })
        .collect();
    if links.is_empty() {
        return prefixed_tokens(text);
    }
    let mut out: Vec<_> = (prefixed_tokens(text).into_iter())
        .filter(|t| {
            !links
                .iter()
                .any(|l| t.range.start < l.range.end && l.range.start < t.range.end)
        })
        .collect();
    out.extend(links);
    out.sort_by_key(|t| t.range.start);
    out
}

/// Where `text` needs a space for each of `held`, ranges that are mentions
/// on their own, to be one in it, ascending. Text after a mention is set
/// apart from the punctuation that may follow one, too: `@a.rs,b` becomes
/// `@a.rs, b`, but `@a.rs's` becomes `@a.rs 's`.
pub fn gaps(text: &str, held: &[Range<usize>]) -> Vec<usize> {
    let mut out = Vec::new();
    let found = tokens(text);
    for range in held {
        // A quoted path is a mention with text right after it, too, but
        // chips take text alike.
        let runs_on = text[range.end..].starts_with(|c: char| {
            text[..range.end].ends_with('"') && !c.is_whitespace() && !TRAILING.contains(&c)
        });
        if !runs_on && found.iter().any(|t| t.range == *range) {
            continue;
        }
        let spaced = |at: usize| {
            text[..at].ends_with(char::is_whitespace) || text[at..].starts_with(char::is_whitespace)
        };
        if range.start > 0
            && !spaced(range.start)
            && tokens(&text[..range.end])
                .last()
                .is_none_or(|t| t.range != *range)
        {
            out.push(range.start);
        }
        let whole = 0..range.len();
        if runs_on || (tokens(&text[range.start..]).first()).is_none_or(|t| t.range != whole) {
            let after = &text[range.end..];
            let mark = after.len() - after.trim_start_matches(TRAILING).len();
            let at = match after[..mark].contains('\'') {
                true => range.end,
                false => range.end + mark,
            };
            if at < text.len() && !spaced(at) {
                out.push(at);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// [`tokens`], with those of `held` that text being composed touches still
/// mentions.
pub fn tokens_held(text: &str, held: &[Range<usize>]) -> Vec<Found> {
    let gaps = gaps(text, held);
    if gaps.is_empty() {
        return tokens(text);
    }
    let mut spaced = text.to_owned();
    for &at in gaps.iter().rev() {
        spaced.insert(at, ' ');
    }
    // The nth space is at its gap and the n spaces before it.
    let back = |offset: usize| {
        let before = (gaps.iter().enumerate())
            .filter(|(n, at)| **at + n < offset)
            .count();
        offset - before
    };
    (tokens(&spaced).into_iter())
        .map(|t| Found {
            range: back(t.range.start)..back(t.range.end),
            ..t
        })
        .collect()
}

/// The sessions, worktrees, git references and GitHub items in `text`, which nothing but
/// a mention is written like. A path's `@name` may be part of an address.
pub fn whole_references(text: &str) -> Vec<Range<usize>> {
    (tokens(text).into_iter())
        .filter(|t| {
            matches!(
                t.kind,
                Token::Session(_) | Token::Worktree(_) | Token::Git(_) | Token::Github(_)
            )
        })
        .map(|t| t.range)
        .collect()
}

fn prefixed_tokens(text: &str) -> Vec<Found> {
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
        let object = WorktreeMention::parse(rest)
            .map(|(mention, len)| (Token::Worktree(mention), len))
            .or_else(|| GitReference::parse(rest).map(|(r, len)| (Token::Git(r), len)))
            .or_else(|| GithubMention::parse(rest).map(|(m, len)| (Token::Github(m), len)));
        if let Some((kind, len)) = object {
            out.push(Found {
                range: i..i + len,
                kind,
            });
            while words.peek().is_some_and(|(j, _)| *j < i + len) {
                words.next();
            }
            continue;
        }
        // One written in a way this version doesn't read is text, no path.
        if GitReference::looks_like(rest) || GithubMention::looks_like(rest) {
            continue;
        }
        if rest.starts_with("@\"") {
            let Some((path, len)) = chasm_model::quoted_path(rest) else {
                continue;
            };
            let end = i + len;
            if !path.is_empty() {
                out.push(Found {
                    range: i..end,
                    kind: Token::Path(path.to_owned()),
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
        let kind = match (session_id(word), word.strip_prefix("agent-")) {
            (Some(id), _) => Token::Session(id),
            // An agent's name has no `/` or `.`, which a file's path has.
            (None, Some(name)) if !name.is_empty() && !name.contains(['/', '.']) => {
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
/// an agent's or a session's.
pub fn needs_quotes(path: &str) -> bool {
    path.contains(|c: char| c.is_whitespace() || c == '@')
        || path.ends_with(TRAILING)
        || session_id(path).is_some()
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
    fn worktree_mentions_keep_quoted_paths_and_detached_checkouts_whole() {
        for branch in [Some("feature/é@2".to_owned()), None] {
            let mention = WorktreeMention {
                project: "Other project".into(),
                branch,
                path: if cfg!(windows) {
                    r"C:\my repos\@other\copy".into()
                } else {
                    "/my repos/@other/\"copy\"".into()
                },
            };
            if mention.branch.is_none() {
                let expected = if cfg!(windows) { "copy" } else { "\"copy\"" };
                assert_eq!(mention.name(), format!("{expected} (detached)"));
            }
            let text = mention.text();
            assert_eq!(
                found(&format!("see {text}, @file")),
                [
                    (text.as_str(), Token::Worktree(mention)),
                    ("@file", Token::Path("file".into())),
                ]
            );
        }
        assert_eq!(
            found("@worktree:notes"),
            [("@worktree:notes", Token::Path("worktree:notes".into()))]
        );
    }

    #[test]
    fn a_git_reference_is_one_token_whatever_its_subject_holds() {
        let commit = GitReference::commit(
            "6c15e8d0a1b2",
            "@src/x \"q\" @session:01JQ5N2Z8X6Y7W3V4T5S6R7Q8P",
        );
        let text = commit.text();
        assert_eq!(
            found(&format!("squash {text}, then @file")),
            [
                (text.as_str(), Token::Git(commit)),
                ("@file", Token::Path("file".into())),
            ]
        );
        // A form this version doesn't know is text.
        for unknown in [
            r#"@commit:{"hash":"6c15e8d0","subject":"fix it","signed":true}"#,
            r#"@changes:{"scope":"staged"}"#,
        ] {
            assert_eq!(found(unknown), []);
        }
        assert_eq!(
            found("@commit:notes"),
            [("@commit:notes", Token::Path("commit:notes".into()))]
        );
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
    fn a_session_is_mentioned_by_its_whole_id() {
        const ID: &str = "01JQ5N2Z8X6Y7W3V4T5S6R7Q8P";
        let id: chasm_model::SessionId = ID.parse().unwrap();
        let whole = SessionMention {
            session: id,
            turn: None,
        };
        assert_eq!(chasm_model::session_mention(id), format!("@session:{ID}"));
        assert_eq!(
            found(&format!("ask @session:{ID}, then @session:{ID}#12.")),
            [
                (&*format!("@session:{ID}"), Token::Session(whole)),
                (
                    &*format!("@session:{ID}#12"),
                    Token::Session(SessionMention::turn(id, 12))
                ),
            ]
        );
        // Anything else after `session:` is a path: a short or lowercase
        // ID, more after it, or nothing.
        let lower = ID.to_ascii_lowercase();
        for text in [
            "@session:01JQ5N2Z".to_owned(),
            format!("@session:{lower}"),
            format!("@session:{ID}/x"),
            format!("@session:{ID}#0"),
            format!("@session:{ID}#"),
            "@session:".to_owned(),
        ] {
            assert!(matches!(found(&text)[..], [(_, Token::Path(_))]), "{text}");
        }
        // Mid-word, or quoted, it is no session.
        assert_eq!(found(&format!("x@session:{ID}")), []);
        assert_eq!(
            found(&format!("@\"session:{ID}\"")),
            [(
                &*format!("@\"session:{ID}\""),
                Token::Path(format!("session:{ID}"))
            )]
        );
        assert!(needs_quotes(&format!("session:{ID}")));
        assert!(needs_quotes(&format!("session:{ID}#2")));
        assert!(!needs_quotes("session:notes.md"));
    }

    #[test]
    fn a_session_link_of_this_channel_is_a_session() {
        const ID: &str = "01JQ5N2Z8X6Y7W3V4T5S6R7Q8P";
        let id: chasm_model::SessionId = ID.parse().unwrap();
        let link = format!("chasm-dev://session/{ID}");
        let turn = format!("chasm-dev://session/{ID}#3");
        let text = format!("see ({link}), then {turn}. @notes chasm://session/{ID} `{link}`");
        let found: Vec<_> = (tokens_in(&text, Some("chasm-dev")).into_iter())
            .map(|f| (&text[f.range.clone()], f.kind))
            .collect();
        assert_eq!(
            found,
            [
                (
                    link.as_str(),
                    Token::Session(SessionMention {
                        session: id,
                        turn: None
                    })
                ),
                (turn.as_str(), Token::Session(SessionMention::turn(id, 3))),
                ("@notes", Token::Path("notes".into())),
            ]
        );
        // Stable's link, in another channel, is text.
        assert_eq!(tokens_in(&text, None).len(), 1);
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

    fn spaced(text: &str, chip: &str) -> String {
        let at = text.find(chip).unwrap();
        let mut out = text.to_owned();
        let held = at..at + chip.len();
        for gap in gaps(text, std::slice::from_ref(&held)).into_iter().rev() {
            out.insert(gap, ' ');
        }
        out
    }

    #[test]
    fn a_held_mention_gets_only_the_spaces_it_needs() {
        let session = "@session:01JQ5N2Z8X6Y7W3V4T5S6R7Q8P";
        let commit = GitReference::commit("6c15e8d0a1b2", "fix it").text();
        for chip in ["@src/a.rs", "@\"a b.md\"", session, &commit] {
            for (before, after, want) in [
                ("", "", "{}"),
                ("see ", " now", "see {} now"),
                ("see ", ", now", "see {}, now"),
                ("work", "", "work {}"),
                ("(", ")", "( {})"),
                ("work", "work", "work {} work"),
                ("é", "é", "é {} é"),
                ("a\n", "\nb", "a\n{}\nb"),
            ] {
                let text = format!("{before}{chip}{after}");
                let out = spaced(&text, chip);
                assert_eq!(out, want.replace("{}", chip));
                assert!(found(&out).iter().any(|(t, _)| *t == chip), "{out}");
            }
        }
        // Punctuation that would become part of the path or the ID.
        for chip in ["@src/a.rs", session] {
            assert_eq!(spaced(&format!("{chip},b"), chip), format!("{chip}, b"));
            assert_eq!(spaced(&format!("{chip}'s"), chip), format!("{chip} 's"));
            assert_eq!(spaced(&format!("{chip}#3"), chip), format!("{chip} #3"));
        }
        // Two against each other share one space.
        assert_eq!(gaps("@a.rs@b.rs", &[0..5, 5..10]), [5]);
    }

    #[test]
    fn a_held_mention_that_text_touches_is_found_where_it_is() {
        let text = "wo@a.rs@b.rs";
        assert_eq!(tokens(text), []);
        let ranges: Vec<_> = (tokens_held(text, &[2..7, 7..12]).into_iter())
            .map(|t| t.range)
            .collect();
        assert_eq!(ranges, [2..7, 7..12]);
    }

    #[test]
    fn a_quote_opened_before_a_mention_leaves_it_one() {
        let commit = GitReference::commit("6c15e8d0a1b2", "fix it").text();
        for mention in ["@\"a b.md\"", &commit] {
            let text = format!("@\" {mention}");
            assert_eq!(found(&text).len(), 1);
            assert_eq!(found(&text)[0].0, mention);
        }
    }
}
