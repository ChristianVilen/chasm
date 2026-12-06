//! What the composer completes as the user types, without GPUI: a
//! command after a `/` that starts the prompt, or a file of the session's
//! worktree after an `@` that starts a word.
//!
//! [`trigger`] finds the word being completed, [`commands`] and [`files`]
//! rank what may complete it, and [`Choice::accept`] says how the text
//! changes when one is chosen.

use std::ops::Range;

use chasm_model::{AgentCommand, CommandKind};

/// The most choices a menu offers.
pub const LIMIT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The agent's commands, skills and agents, after a `/` at the start.
    Command,
    /// The worktree's files and directories, after an `@`.
    File,
}

/// The word the caret is in, which a choice replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    /// The whole word, its `/` or `@` included, in UTF-8 bytes.
    pub range: Range<usize>,
    /// What is typed between the `/` or `@` and the caret.
    pub query: String,
}

/// The word being completed in `text` with `selection`, if any: a word
/// starting with `/` at the start of the text, or a word starting with
/// `@` anywhere, with the caret after its first character. A quoted
/// mention, `@"…"`, is one word up to its closing quote, spaces and all.
/// A selection that isn't empty completes nothing.
pub fn trigger(text: &str, selection: Range<usize>) -> Option<Trigger> {
    if !selection.is_empty() || !text.is_char_boundary(selection.end) {
        return None;
    }
    let caret = selection.end;
    if let Some(quoted) = quoted(text, caret) {
        return Some(quoted);
    }
    let start = text[..caret]
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[caret..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| caret + i);
    let kind = match text[start..].chars().next()? {
        '/' if start == 0 => Kind::Command,
        '@' => Kind::File,
        _ => return None,
    };
    if caret == start {
        return None;
    }
    Some(Trigger {
        kind,
        range: start..end,
        query: text[start + 1..caret].to_owned(),
    })
}

/// The quoted mention the caret is in, after its opening quote.
fn quoted(text: &str, caret: usize) -> Option<Trigger> {
    let line = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let start = line + text[line..caret].rfind("@\"")?;
    let opened = start + 2;
    let at_word = text[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    if !at_word || caret < opened || text[opened..caret].contains('"') {
        return None;
    }
    let rest = &text[caret..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let end = match rest[..line_end].find('"') {
        Some(i) => caret + i + 1,
        None => caret + rest.find(char::is_whitespace).unwrap_or(rest.len()),
    };
    Some(Trigger {
        kind: Kind::File,
        range: start..end,
        query: text[opened..caret].to_owned(),
    })
}

/// Something the menu offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Command(AgentCommand),
    /// A file, or a directory ending in `/`, relative to the worktree.
    File(String),
}

impl Choice {
    /// What it puts in the prompt: `/name` for a command or skill,
    /// `@agent-name` for an agent, and `@path` for a file, relative to
    /// `cwd_in_root` (the session's directory relative to the worktree),
    /// quoted if it has whitespace.
    pub fn insert(&self, cwd_in_root: &str) -> String {
        match self {
            Choice::Command(c) => match c.kind {
                CommandKind::Command => format!("/{}", c.name),
                CommandKind::Agent => format!("@agent-{}", c.name),
            },
            Choice::File(path) => {
                let path = relative(path, cwd_in_root);
                if path.contains(char::is_whitespace) {
                    format!("@\"{path}\"")
                } else {
                    format!("@{path}")
                }
            }
        }
    }

    /// The edit choosing it makes to `text`: the range to replace, what
    /// replaces it, and where the caret goes after. The word is replaced
    /// whole, and a space follows it unless one does already; the caret
    /// lands after the space. A directory takes no space, so the menu goes
    /// on to what it holds.
    pub fn accept(
        &self,
        text: &str,
        trigger: &Trigger,
        cwd_in_root: &str,
    ) -> (Range<usize>, String, usize) {
        let mut insert = self.insert(cwd_in_root);
        if matches!(self, Choice::File(path) if path.ends_with('/')) {
            // Inside a quoted directory's closing quote.
            let caret = trigger.range.start + insert.trim_end_matches('"').len();
            return (trigger.range.clone(), insert, caret);
        }
        let after = text[trigger.range.end..]
            .chars()
            .next()
            .filter(|c| c.is_whitespace());
        if after.is_none() {
            insert.push(' ');
        }
        let caret = trigger.range.start + insert.len() + after.map_or(0, char::len_utf8);
        (trigger.range.clone(), insert, caret)
    }

    /// Its name in the menu, and what follows it there: a command's
    /// description, or the directory holding a file.
    pub fn label(&self) -> (String, Option<String>) {
        match self {
            Choice::Command(c) => {
                let name = match c.kind {
                    CommandKind::Command => format!("/{}", c.name),
                    CommandKind::Agent => c.name.clone(),
                };
                (name, c.description.clone())
            }
            Choice::File(path) => {
                let trimmed = path.trim_end_matches('/');
                let (dir, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
                let name = format!("{name}{}", &path[trimmed.len()..]);
                (name, (!dir.is_empty()).then(|| dir.to_owned()))
            }
        }
    }
}

/// `path`, relative to the worktree, as seen from `dir`, also relative
/// to it; `./` for `dir` itself.
fn relative(path: &str, dir: &str) -> String {
    let dir = dir.trim_matches('/');
    if dir.is_empty() {
        return path.to_owned();
    }
    let mut ups = dir.split('/').collect::<Vec<_>>();
    let mut rest = path;
    // Strip the directories the two share.
    while let Some((first, tail)) = rest.split_once('/')
        && ups.first() == Some(&first)
    {
        ups.remove(0);
        rest = tail;
    }
    if ups.is_empty() && rest.is_empty() {
        return "./".to_owned();
    }
    format!("{}{rest}", "../".repeat(ups.len()))
}

/// `query`, typed relative to `cwd_in_root` as mentions are, relative to
/// the worktree as the paths searched are. A query without a `/` is a
/// name to find anywhere, and is kept.
pub fn resolve(query: &str, cwd_in_root: &str) -> String {
    let Some((dirs, last)) = query.rsplit_once('/') else {
        return query.to_owned();
    };
    let mut parts: Vec<&str> = cwd_in_root.split('/').filter(|p| !p.is_empty()).collect();
    for dir in dirs.split('/') {
        match dir {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            dir => parts.push(dir),
        }
    }
    parts.push(last);
    parts.join("/")
}

/// The commands matching `query`, best first. An empty query lists them
/// all as the agent reported them.
pub fn commands(list: &[AgentCommand], query: &str) -> Vec<Choice> {
    let mut hits: Vec<(i32, &AgentCommand)> = list
        .iter()
        .filter_map(|c| Some((score(query, &c.name)?, c)))
        .collect();
    // Stable, so ties keep the agent's order.
    hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    hits.into_iter()
        .take(LIMIT)
        .map(|(_, c)| Choice::Command(c.clone()))
        .collect()
}

/// The paths matching `query`, best first: by their name, or by the
/// whole path when the query has a `/` or the name doesn't match, with
/// shorter paths first among equals. An empty query lists the shallowest.
/// A query naming a directory lists what it holds, not it.
pub fn files(paths: &[String], query: &str) -> Vec<Choice> {
    let mut hits: Vec<(i32, &String)> = paths
        .iter()
        .filter(|p| !(query.ends_with('/') && *p == query))
        .filter_map(|p| Some((path_score(query, p)?, p)))
        .collect();
    let depth = |p: &str| p.trim_end_matches('/').matches('/').count();
    hits.sort_by(|(a, pa), (b, pb)| {
        b.cmp(a)
            .then_with(|| depth(pa).cmp(&depth(pb)))
            .then_with(|| pa.len().cmp(&pb.len()))
            .then_with(|| pa.cmp(pb))
    });
    hits.into_iter()
        .take(LIMIT)
        .map(|(_, p)| Choice::File(p.clone()))
        .collect()
}

/// How well `query` matches `path`: its name scores higher than the rest.
fn path_score(query: &str, path: &str) -> Option<i32> {
    let trimmed = path.trim_end_matches('/');
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let whole = score(query, path);
    if query.contains('/') {
        return whole;
    }
    match (score(query, name), whole) {
        (Some(s), Some(w)) if w > s => Some(w),
        (Some(s), _) => Some(s + NAME),
        (None, whole) => whole,
    }
}

/// A match on a path's name, over one anywhere in it.
const NAME: i32 = 64;
/// Each character matched.
const MATCH: i32 = 16;
/// A character matched at the start of a word.
const BOUNDARY: i32 = 24;
/// A character matched right after the one before.
const CONSECUTIVE: i32 = 16;
/// Each character skipped between two matched ones.
const GAP: i32 = 1;
/// The query is the whole text, or starts it.
const EXACT: i32 = 1000;
const PREFIX: i32 = 500;

/// How well `query` matches `text` as a subsequence, ignoring case: the
/// best alignment's score, higher for matches at word starts and in runs,
/// lower for gaps, highest for the whole text or its start. `None` if it
/// doesn't match; an empty query matches everything equally.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let q: Vec<char> = query.chars().map(lower).collect();
    if q.is_empty() {
        return Some(0);
    }
    let raw: Vec<char> = text.chars().collect();
    let t: Vec<char> = raw.iter().copied().map(lower).collect();
    if q.len() > t.len() {
        return None;
    }
    let bonus = |j: usize| {
        let boundary = j == 0
            || matches!(raw[j - 1], '/' | '-' | '_' | '.' | ':' | ' ')
            || (raw[j - 1].is_lowercase() && raw[j].is_uppercase());
        if boundary { BOUNDARY } else { 0 }
    };
    const NONE: i32 = i32::MIN / 2;
    // `row[j]`: the best score of the query so far with its last
    // character matched at `j`.
    let mut row: Vec<i32> = (0..t.len())
        .map(|j| {
            if t[j] == q[0] {
                MATCH + bonus(j) - (j as i32).min(8)
            } else {
                NONE
            }
        })
        .collect();
    for &qc in &q[1..] {
        let mut next = vec![NONE; t.len()];
        // The best of `row[k] + GAP * k` for `k` before the previous
        // character, to score a gap from it in constant time.
        let mut far = NONE;
        for j in 1..t.len() {
            if j >= 2 {
                far = far.max(row[j - 2].saturating_add(GAP * (j as i32 - 2)));
            }
            if t[j] != qc {
                continue;
            }
            let run = row[j - 1].saturating_add(CONSECUTIVE);
            let gap = far.saturating_sub(GAP * (j as i32 - 1));
            let best = run.max(gap);
            if best > NONE / 2 {
                next[j] = best + MATCH + bonus(j);
            }
        }
        row = next;
    }
    let best = row.into_iter().max().filter(|s| *s > NONE / 2)?;
    let whole: String = t.iter().collect();
    let query: String = q.iter().collect();
    Some(if whole == query {
        best + EXACT
    } else if whole.starts_with(&query) {
        best + PREFIX
    } else {
        best
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, caret: usize) -> Option<Trigger> {
        trigger(text, caret..caret)
    }

    #[test]
    fn a_slash_triggers_only_at_the_start() {
        assert_eq!(
            at("/comp", 5),
            Some(Trigger {
                kind: Kind::Command,
                range: 0..5,
                query: "comp".into()
            })
        );
        assert_eq!(at("/", 1).map(|t| t.query), Some(String::new()));
        // Before the slash, after the word, or later in the text.
        assert_eq!(at("/comp", 0), None);
        assert_eq!(at("/comp args", 10), None);
        assert_eq!(at("hi /comp", 8), None);
        assert_eq!(at(" /comp", 6), None);
        assert_eq!(at("hi\n/comp", 8), None);
    }

    #[test]
    fn an_at_triggers_at_the_start_of_any_word() {
        let t = at("read @src/ma and", 12).unwrap();
        assert_eq!(t.kind, Kind::File);
        assert_eq!(t.range, 5..12);
        assert_eq!(t.query, "src/ma");
        assert_eq!(at("@", 1).map(|t| t.query), Some(String::new()));
        assert_eq!(at("x\n@a", 4).map(|t| t.range), Some(2..4));
        // Mid-word, as in an address, it doesn't.
        assert_eq!(at("mail me@host", 12), None);
        // Nor once the word is done.
        assert_eq!(at("@a b", 4), None);
        // An `@` in a command's arguments does.
        assert_eq!(at("/review @a", 10).map(|t| t.kind), Some(Kind::File));
    }

    #[test]
    fn the_whole_word_is_replaced_from_inside_it() {
        // The caret after `@sr`, in `@srx`.
        let t = at("read @srx next", 8).unwrap();
        assert_eq!((t.range.clone(), t.query.as_str()), (5..9, "sr"));
        let choice = Choice::File("src/main.rs".into());
        let (range, insert, caret) = choice.accept("read @srx next", &t, "");
        assert_eq!((range, insert.as_str()), (5..9, "@src/main.rs"));
        // The space after it is kept, and the caret goes past it.
        assert_eq!(caret, 5 + "@src/main.rs".len() + 1);
    }

    #[test]
    fn a_trigger_needs_an_empty_selection_and_a_char_boundary() {
        assert_eq!(trigger("/comp", 1..3), None);
        assert_eq!(at("é @a", 5).map(|t| t.range), Some(3..5));
        assert_eq!(at("é/a", 1), None);
        assert_eq!(at("/a", 9), None);
    }

    #[test]
    fn choices_insert_what_claude_reads() {
        let command = |kind, name: &str| {
            Choice::Command(AgentCommand {
                kind,
                name: name.into(),
                description: None,
                argument_hint: None,
            })
        };
        assert_eq!(
            command(CommandKind::Command, "compact").insert(""),
            "/compact"
        );
        assert_eq!(
            command(CommandKind::Agent, "Explore").insert(""),
            "@agent-Explore"
        );
        let file = |p: &str| Choice::File(p.into());
        assert_eq!(file("docs/a b.md").insert(""), "@\"docs/a b.md\"");
        assert_eq!(file("src/").insert(""), "@src/");
        // From a session in a subdirectory of the worktree.
        assert_eq!(
            file("crates/app/src/x.rs").insert("crates/app"),
            "@src/x.rs"
        );
        assert_eq!(file("README.md").insert("crates/app"), "@../../README.md");
        assert_eq!(
            file("crates/core/y.rs").insert("crates/app/"),
            "@../core/y.rs"
        );

        let t = at("see @sr", 7).unwrap();
        let (range, insert, caret) = file("src/").accept("see @sr", &t, "");
        assert_eq!((range, insert.as_str(), caret), (4..7, "@src/", 9));
        assert_eq!(
            file("src/deep/").label(),
            ("deep/".into(), Some("src".into()))
        );
        assert_eq!(file("a.rs").label(), ("a.rs".into(), None));

        let t = at("/co", 3).unwrap();
        let (range, insert, caret) = command(CommandKind::Command, "compact").accept("/co", &t, "");
        assert_eq!((range, insert.as_str(), caret), (0..3, "/compact ", 9));
    }

    #[test]
    fn a_quoted_mention_is_one_word() {
        let text = "see @\"docs/a b.md\" now";
        // The caret after `a`, before the space inside the quotes.
        let t = at(text, 12).unwrap();
        assert_eq!(
            (t.kind, t.range.clone(), t.query.as_str()),
            (Kind::File, 4..18, "docs/a")
        );
        let (range, insert, _) = Choice::File("docs/a c.md".into()).accept(text, &t, "");
        assert_eq!((range, insert.as_str()), (4..18, "@\"docs/a c.md\""));
        // Still open, its word runs to the next space.
        assert_eq!(
            at("@\"my do", 7).map(|t| (t.range, t.query)),
            Some((0..7, "my do".into()))
        );
        // After the closing quote it is done.
        assert_eq!(at("@\"a b\" x", 8), None);
        // A quote inside a word isn't a mention.
        assert_eq!(at("x@\"a b", 6), None);
    }

    #[test]
    fn a_chosen_directory_goes_on_to_what_it_holds() {
        let file = |p: &str| Choice::File(p.into());
        // A quoted directory leaves the caret inside its quotes.
        let t = at("@my", 3).unwrap();
        let (_, insert, caret) = file("my docs/").accept("@my", &t, "");
        assert_eq!((insert.as_str(), caret), ("@\"my docs/\"", 10));
        assert_eq!(at(&insert, caret).map(|t| t.query), Some("my docs/".into()));
        // The session's own directory.
        assert_eq!(file("crates/app/").insert("crates/app"), "@./");
        // What it inserts finds what the directory holds.
        assert_eq!(resolve("../core/", "crates/app"), "crates/core/");
        assert_eq!(resolve("./", "crates/app"), "crates/app/");
        assert_eq!(resolve("src/ma", "crates/app"), "crates/app/src/ma");
        assert_eq!(resolve("src/", ""), "src/");
        assert_eq!(resolve("main", "crates/app"), "main");
        let paths: Vec<String> = ["src/", "src/main.rs"].map(str::to_owned).to_vec();
        assert_eq!(files(&paths, "src/"), [file("src/main.rs")]);
    }

    #[test]
    fn choosing_steps_over_a_wide_space() {
        let text = "/co\u{3000}args";
        let t = at(text, 3).unwrap();
        let (_, insert, caret) = Choice::File("a".into()).accept(text, &t, "");
        assert_eq!(insert, "@a");
        assert!(text.replacen("/co", &insert, 1).is_char_boundary(caret));
        assert_eq!(caret, 2 + '\u{3000}'.len_utf8());
    }

    #[test]
    fn scores_favour_whole_starts_runs_and_word_starts() {
        assert!(score("compact", "compact") > score("comp", "compact"));
        assert!(score("comp", "compact") > score("cmpt", "compact"));
        assert!(score("cmpt", "compact").is_some());
        assert_eq!(score("x", "compact"), None);
        assert_eq!(score("compacts", "compact"), None);
        // Case doesn't matter.
        assert_eq!(score("EXP", "Explore"), score("exp", "explore"));
        // Word starts beat letters inside words.
        assert!(score("fd", "frontend-design") > score("fd", "elfdom"));
        assert!(score("gp", "general-purpose") > score("gp", "debug-panel"));
        assert_eq!(score("", "anything"), Some(0));
        assert!(score("İ", "İ").is_some());
    }

    #[test]
    fn commands_rank_best_first_and_keep_their_order_unfiltered() {
        let list: Vec<AgentCommand> = ["review", "compact", "context", "commit"]
            .iter()
            .map(|n| AgentCommand {
                kind: CommandKind::Command,
                name: (*n).into(),
                description: None,
                argument_hint: None,
            })
            .collect();
        let names = |q: &str| {
            commands(&list, q)
                .into_iter()
                .map(|c| match c {
                    Choice::Command(c) => c.name,
                    Choice::File(_) => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["review", "compact", "context", "commit"]);
        assert_eq!(names("com"), ["compact", "commit"]);
        // A run beats a gap; a shorter gap beats a longer one.
        assert_eq!(names("cot"), ["context", "commit", "compact"]);
        assert_eq!(names("zz"), Vec::<String>::new());
    }

    #[test]
    fn files_rank_names_over_paths_and_shallow_over_deep() {
        let paths: Vec<String> = [
            "crates/app/src/chat/composer.rs",
            "crates/app/src/composer_test.rs",
            "docs/composing.md",
            "composer.rs",
            "crates/",
            "crates/app/src/main.rs",
        ]
        .iter()
        .map(|p| (*p).to_owned())
        .collect();
        let found = |q: &str| {
            files(&paths, q)
                .into_iter()
                .map(|c| match c {
                    Choice::File(p) => p,
                    Choice::Command(_) => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found("composer.rs"),
            [
                "composer.rs",
                "crates/app/src/chat/composer.rs",
                "crates/app/src/composer_test.rs"
            ]
        );
        // A `/` matches against the whole path.
        assert_eq!(found("chat/comp"), ["crates/app/src/chat/composer.rs"]);
        // A name matches before a directory that merely holds the letters.
        assert_eq!(found("main")[0], "crates/app/src/main.rs");
        // Unfiltered, the shallowest and shortest come first.
        assert_eq!(found("")[..2], ["crates/", "composer.rs"]);
        assert_eq!(files(&paths, "").len(), paths.len());
    }
}
