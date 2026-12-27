//! What the composer completes as the user types, without GPUI: a
//! command after a `/` that starts the prompt, a file of the session's
//! worktree, a chat or a worktree after an `@` that starts a word, or a
//! pull request or issue after a `#` that does.
//!
//! [`trigger`] finds the word being completed, [`commands`], [`files`] and
//! [`super::references`] list what may complete it, and [`Choice::accept`]
//! says how the text changes when one is chosen.

use std::ops::Range;
use std::sync::LazyLock;

use chasm_core::fuzzy::{Matcher, positions, score};
use chasm_model::{AgentCommand, CommandKind, CommandSource, Harness};

use super::mentions::mentionable;
use crate::file_search::{path_hits, path_score};
use crate::files::Listing;

/// The most choices a search offers.
pub const LIMIT: usize = 50;
/// The most entries of one directory listed.
const LISTED: usize = 500;

/// The commands that start a new conversation in place of the open one,
/// which Chasm carries out.
const CLEAR: [(&str, &str); 2] = [
    ("clear", "Start a new conversation with empty context"),
    ("new", "Start a new conversation with empty context"),
];

fn built_in((name, description): (&str, &str)) -> AgentCommand {
    AgentCommand {
        kind: CommandKind::Command,
        name: name.into(),
        description: Some(description.into()),
        argument_hint: None,
        source: Some(CommandSource::BuiltIn),
    }
}

/// The app-server lists skills separately from its native thread
/// operations, which Chasm carries out.
pub(super) static CODEX_COMMANDS: LazyLock<[AgentCommand; 3]> = LazyLock::new(|| {
    [
        ("compact", "Summarize the conversation to free up context"),
        CLEAR[0],
        CLEAR[1],
    ]
    .map(built_in)
});

/// Antigravity lists no command for a new conversation over ACP; Chasm
/// opens a new session in it.
pub(super) static AGY_COMMANDS: LazyLock<[AgentCommand; 2]> = LazyLock::new(|| CLEAR.map(built_in));

/// Skills chasmd expands before the harness receives the prompt.
pub(super) static CHASM_SKILLS: LazyLock<[AgentCommand; 5]> = LazyLock::new(|| {
    [
        (
            "merge",
            "Commit any changes and merge this worktree into its base",
            "[--keep]",
        ),
        (
            "rebase",
            "Rebase this worktree onto its base or another branch",
            "[target]",
        ),
        (
            "pr",
            "Commit, push and open a pull request for this worktree's branch",
            "[--draft] [notes]",
        ),
        (
            "worktree",
            "Start each task in a new worktree with its own agent",
            "[-a agent] [--merge] <tasks>",
        ),
        (
            "coordinator",
            "Coordinate this project's work across agents for you",
            "[first request]",
        ),
    ]
    .map(|(name, description, hint)| AgentCommand {
        kind: CommandKind::Command,
        name: name.into(),
        description: Some(description.into()),
        argument_hint: Some(hint.into()),
        source: Some(CommandSource::BuiltIn),
    })
});

/// The commands available in Chasm input. Pi can prefix skill names with
/// `skill:`, and Claude plugins qualify them with the plugin name.
pub(super) fn prompt_commands(reported: &[AgentCommand]) -> impl Iterator<Item = &AgentCommand> {
    reported
        .iter()
        .filter(|c| {
            let name = c.name.strip_prefix("skill:").unwrap_or(&c.name);
            let name = name
                .strip_prefix("workmux-status:")
                .or_else(|| name.strip_prefix("workmux:"))
                .unwrap_or(name);
            c.kind == CommandKind::Agent || !CHASM_SKILLS.iter().any(|skill| skill.name == name)
        })
        .chain(CHASM_SKILLS.iter())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The agent's commands, skills and agents, after a `/` at the start.
    Command,
    /// The worktree's files and directories, then chats and worktrees,
    /// after an `@`.
    Mention,
    /// Pull requests and issues, after a `#`. A `#` is often no reference,
    /// so nothing is chosen until the user moves to a row, and a list
    /// without matches doesn't show.
    Item,
}

/// The word the caret is in, which a choice replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    /// The whole word, its `/`, `@` or `#` included, in UTF-8 bytes.
    pub range: Range<usize>,
    /// What is typed between the `/`, `@` or `#` and the caret.
    pub query: String,
}

/// The word being completed in `text` with `selection`, if any: a word
/// starting with `/` at the start of the text, or a word starting with
/// `@` anywhere or with `#` outside code, with the caret after its first
/// character. A quoted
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
        '@' => Kind::Mention,
        '#' if !in_code(&text[..start]) => Kind::Item,
        _ => return None,
    };
    // A path isn't a command.
    if caret == start || (kind == Kind::Command && text[start + 1..caret].contains('/')) {
        return None;
    }
    Some(Trigger {
        kind,
        range: start..end,
        query: text[start + 1..caret].to_owned(),
    })
}

/// Whether what follows `before` is in a Markdown code block or in inline
/// code: a fence, or a backtick on the line, is open.
fn in_code(before: &str) -> bool {
    let (above, line) = before.rsplit_once('\n').unwrap_or(("", before));
    let mut fence: Option<&str> = None;
    for l in above.lines().map(str::trim_start) {
        let mark = |c| &l[..l.len() - l.trim_start_matches(c).len()];
        let run = [mark('`'), mark('~')].into_iter().find(|m| m.len() >= 3);
        match (fence, run) {
            (None, Some(run)) => fence = Some(run),
            // Closed by as many of the same mark or more, alone.
            (Some(open), Some(run)) if run.starts_with(open) && l.trim_end() == run => fence = None,
            _ => {}
        }
    }
    fence.is_some() || line.matches('`').count() % 2 == 1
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
        kind: Kind::Mention,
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
    Reference(Box<super::references::Listed>),
}

impl Choice {
    /// What it puts in the prompt: a command, skill or agent as
    /// `harness` names it ([`AgentCommand::invocation`]), and `@path` for a
    /// file, relative to `cwd_in_root` (the session's directory relative
    /// to the worktree), quoted if it would read as something else.
    pub fn insert(&self, cwd_in_root: &str, harness: Harness) -> String {
        match self {
            Choice::Command(c) => c.invocation(harness),
            Choice::Reference(l) => l.reference.mention.clone(),
            Choice::File(path) => {
                let path = relative(path, cwd_in_root);
                if super::mentions::needs_quotes(&path) {
                    format!("@\"{path}\"")
                } else {
                    format!("@{path}")
                }
            }
        }
    }

    /// Whether it is a directory, which a choice can open.
    pub fn is_dir(&self) -> bool {
        matches!(self, Choice::File(path) if path.ends_with('/'))
    }

    /// The edit choosing it makes to `text`: the range to replace, what
    /// replaces it, and where the caret goes after. The word is replaced
    /// whole, and a space follows it unless one does already; the caret
    /// lands after the space. A directory chosen to `open` takes no space,
    /// so the menu goes on to what it holds.
    pub fn accept(
        &self,
        text: &str,
        trigger: &Trigger,
        cwd_in_root: &str,
        open: bool,
        harness: Harness,
    ) -> (Range<usize>, String, usize) {
        let mut insert = self.insert(cwd_in_root, harness);
        if open && self.is_dir() {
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

/// The path a mention of `path` names, relative to the worktree:
/// mentions are relative to `cwd_in_root`, a bare name included.
pub fn mentioned(path: &str, cwd_in_root: &str) -> String {
    resolve(&format!("./{path}"), cwd_in_root)
}

/// A heading over the choices that follow it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub text: String,
    /// It names a directory, drawn as code.
    pub code: bool,
}

/// A choice as the menu shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub choice: Choice,
    /// The heading over it, on the first of a section.
    pub heading: Option<Heading>,
    /// Which characters of its name the query matched, by index: of a
    /// command's name or a reference's, or of a file's whole path.
    pub hits: Vec<usize>,
}

/// Where a command comes from, as the menu groups them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Project,
    User,
    Plugin,
    Synced,
    /// Defined somewhere the agent doesn't say.
    Other,
    Agent,
    BuiltIn,
}

impl Group {
    pub fn of(command: &AgentCommand) -> Self {
        if command.kind == CommandKind::Agent {
            return Group::Agent;
        }
        match command.source {
            Some(CommandSource::Project) => Group::Project,
            Some(CommandSource::User) => Group::User,
            Some(CommandSource::Plugin { .. }) => Group::Plugin,
            Some(CommandSource::Synced) => Group::Synced,
            Some(CommandSource::BuiltIn) => Group::BuiltIn,
            None => Group::Other,
        }
    }

    fn heading(self) -> Option<&'static str> {
        Some(match self {
            Group::Project => "Project",
            Group::User => "User",
            Group::Plugin => "Plugins",
            Group::Synced => "claude.ai",
            Group::Agent => "Agents",
            Group::BuiltIn => "Built-in",
            Group::Other => return None,
        })
    }
}

/// The commands matching `query`, best first. An empty query lists them
/// all, the user's own before the agent's built-ins, under headings.
pub fn commands(list: &[AgentCommand], query: &str) -> Vec<Entry> {
    if query.is_empty() {
        let mut all: Vec<&AgentCommand> = list.iter().collect();
        // Stable, so each group keeps the agent's order.
        all.sort_by_key(|c| Group::of(c));
        let headed = all.first().map(|c| Group::of(c)) != all.last().map(|c| Group::of(c));
        let mut last = None;
        return all
            .into_iter()
            .map(|c| {
                let group = Group::of(c);
                let heading = (headed && last != Some(group))
                    .then(|| group.heading())
                    .flatten()
                    .map(|text| Heading {
                        text: text.to_owned(),
                        code: false,
                    });
                last = Some(group);
                Entry {
                    choice: Choice::Command(c.clone()),
                    heading,
                    hits: Vec::new(),
                }
            })
            .collect();
    }
    let mut hits: Vec<(i32, &AgentCommand)> = list
        .iter()
        .filter_map(|c| Some((score(query, &c.name)?, c)))
        .collect();
    // Stable, so ties keep the agent's order.
    hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    hits.into_iter()
        .take(LIMIT)
        .map(|(_, c)| Entry {
            choice: Choice::Command(c.clone()),
            heading: None,
            hits: positions(query, &c.name),
        })
        .collect()
}

/// The paths of `listing` matching `query`, relative to the worktree,
/// leaving out those a mention can't name ([`mentionable`]). An
/// empty query lists the files changed in the worktree, then what is at
/// its top; one naming a directory, ending in `/`, lists what it holds.
/// Either lists directories first. Any other is searched: by name, or by
/// the whole path when the query has a `/` or the name doesn't match,
/// with shorter paths first among equals.
pub fn files(listing: &Listing, query: &str) -> Vec<Entry> {
    let heading = |text: &str, code| {
        Some(Heading {
            text: text.to_owned(),
            code,
        })
    };
    if query.is_empty() {
        let changed = listing
            .changed
            .iter()
            .filter(|c| mentionable(&c.path))
            .take(LIMIT)
            .enumerate()
            .map(|(n, c)| Entry {
                choice: Choice::File(c.path.clone()),
                heading: if n == 0 {
                    heading("Changed in this worktree", false)
                } else {
                    None
                },
                hits: Vec::new(),
            });
        let mut out: Vec<Entry> = changed.collect();
        out.extend(children(listing, "", heading("Files", false)));
        return out;
    }
    if query.ends_with('/') && listing.contains(query) {
        return children(listing, query, heading(query, true));
    }
    let mut matcher = Matcher::new(query);
    let mut hits: Vec<(i32, &str)> = listing
        .iter()
        .filter_map(|p| Some((path_score(&mut matcher, p)?, p)))
        .filter(|(_, p)| mentionable(p))
        .collect();
    let depth = |p: &str| p.trim_end_matches('/').matches('/').count();
    let order = |(a, pa): &(i32, &str), (b, pb): &(i32, &str)| {
        b.cmp(a)
            .then_with(|| depth(pa).cmp(&depth(pb)))
            .then_with(|| pa.len().cmp(&pb.len()))
            .then_with(|| pa.cmp(pb))
    };
    // A letter or two match nearly every path: only the best are sorted.
    if hits.len() > LIMIT {
        hits.select_nth_unstable_by(LIMIT, order);
        hits.truncate(LIMIT);
    }
    hits.sort_unstable_by(order);
    hits.into_iter()
        .map(|(_, p)| Entry {
            choice: Choice::File(p.to_owned()),
            heading: None,
            hits: path_hits(query, p),
        })
        .collect()
}

/// What directory `dir` (empty for the worktree) holds, directories first,
/// under `heading`.
fn children(listing: &Listing, dir: &str, heading: Option<Heading>) -> Vec<Entry> {
    let mut kids: Vec<&str> = listing
        .iter()
        .filter(|p| {
            p.len() > dir.len()
                && p.starts_with(dir)
                && mentionable(p)
                && !p[dir.len()..].trim_end_matches('/').contains('/')
        })
        .collect();
    kids.sort_by(|a, b| {
        b.ends_with('/')
            .cmp(&a.ends_with('/'))
            .then_with(|| a.cmp(b))
    });
    let mut heading = heading;
    kids.into_iter()
        .take(LISTED)
        .map(|p| Entry {
            choice: Choice::File(p.to_owned()),
            heading: heading.take(),
            hits: Vec::new(),
        })
        .collect()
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
        // A path isn't a command.
        assert_eq!(at("/usr/bin", 8), None);
    }

    #[test]
    fn an_at_triggers_at_the_start_of_any_word() {
        let t = at("read @src/ma and", 12).unwrap();
        assert_eq!(t.kind, Kind::Mention);
        assert_eq!(t.range, 5..12);
        assert_eq!(t.query, "src/ma");
        assert_eq!(at("@", 1).map(|t| t.query), Some(String::new()));
        assert_eq!(at("x\n@a", 4).map(|t| t.range), Some(2..4));
        // Mid-word, as in an address, it doesn't.
        assert_eq!(at("mail me@host", 12), None);
        // Nor once the word is done.
        assert_eq!(at("@a b", 4), None);
        // An `@` in a command's arguments does.
        assert_eq!(at("/review @a", 10).map(|t| t.kind), Some(Kind::Mention));
    }

    #[test]
    fn a_hash_triggers_at_the_start_of_a_word_outside_code() {
        let query = |text: &str| at(text, text.len()).map(|t| (t.kind, t.query));
        let refers = |q: &str| Some((Kind::Item, q.to_owned()));
        assert_eq!(query("#"), refers(""));
        assert_eq!(query("ask #log"), refers("log"));
        assert_eq!(query("a `b` #log"), refers("log"));
        assert_eq!(query("```\nx\n```\n#log"), refers("log"));
        for text in [
            "# ",
            "## Heading",
            "#1 priority",
            "issue#12",
            "https://a.b/#log",
            "https://a.b/ x#log",
            "`git log #a",
            "```sh\n#log",
            "```sh\nls\n  #log",
            "~~~\n```\n#log",
            "````\n```\n#log",
        ] {
            assert_eq!(query(text), None, "{text}");
        }
    }

    #[test]
    fn the_whole_word_is_replaced_from_inside_it() {
        // The caret after `@sr`, in `@srx`.
        let t = at("read @srx next", 8).unwrap();
        assert_eq!((t.range.clone(), t.query.as_str()), (5..9, "sr"));
        let choice = Choice::File("src/main.rs".into());
        let (range, insert, caret) =
            choice.accept("read @srx next", &t, "", false, Harness::Claude);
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
                source: None,
            })
        };
        assert_eq!(
            command(CommandKind::Command, "compact").insert("", Harness::Claude),
            "/compact"
        );
        assert_eq!(
            command(CommandKind::Agent, "Explore").insert("", Harness::Claude),
            "@agent-Explore"
        );
        // Codex names a skill with `$`; Claude and Pi with `/`.
        let skill = command(CommandKind::Skill, "lint");
        assert_eq!(skill.insert("", Harness::Codex), "$lint");
        assert_eq!(skill.insert("", Harness::Claude), "/lint");
        assert_eq!(
            command(CommandKind::Command, "prompts:review").insert("", Harness::Codex),
            "/prompts:review"
        );
        let file = |p: &str| Choice::File(p.into());
        assert_eq!(
            file("docs/a b.md").insert("", Harness::Claude),
            "@\"docs/a b.md\""
        );
        assert_eq!(file("src/").insert("", Harness::Claude), "@src/");
        // From a session in a subdirectory of the worktree.
        assert_eq!(
            file("crates/app/src/x.rs").insert("crates/app", Harness::Claude),
            "@src/x.rs"
        );
        assert_eq!(
            file("README.md").insert("crates/app", Harness::Claude),
            "@../../README.md"
        );
        assert_eq!(
            file("crates/core/y.rs").insert("crates/app/", Harness::Claude),
            "@../core/y.rs"
        );

        let t = at("see @sr", 7).unwrap();
        let (range, insert, caret) = file("src/").accept("see @sr", &t, "", true, Harness::Claude);
        assert_eq!((range, insert.as_str(), caret), (4..7, "@src/", 9));
        // Mentioned rather than opened, a directory is done.
        let (_, insert, caret) = file("src/").accept("see @sr", &t, "", false, Harness::Claude);
        assert_eq!((insert.as_str(), caret), ("@src/ ", 10));

        let t = at("/co", 3).unwrap();
        let (range, insert, caret) =
            command(CommandKind::Command, "compact").accept("/co", &t, "", true, Harness::Claude);
        assert_eq!((range, insert.as_str(), caret), (0..3, "/compact ", 9));
    }

    #[test]
    fn a_quoted_mention_is_one_word() {
        let text = "see @\"docs/a b.md\" now";
        // The caret after `a`, before the space inside the quotes.
        let t = at(text, 12).unwrap();
        assert_eq!(
            (t.kind, t.range.clone(), t.query.as_str()),
            (Kind::Mention, 4..18, "docs/a")
        );
        let (range, insert, _) =
            Choice::File("docs/a c.md".into()).accept(text, &t, "", false, Harness::Claude);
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
    fn choosing_steps_over_a_wide_space() {
        let text = "/co\u{3000}args";
        let t = at(text, 3).unwrap();
        let (_, insert, caret) =
            Choice::File("a".into()).accept(text, &t, "", false, Harness::Claude);
        assert_eq!(insert, "@a");
        assert!(text.replacen("/co", &insert, 1).is_char_boundary(caret));
        assert_eq!(caret, 2 + '\u{3000}'.len_utf8());
    }

    #[test]
    fn chasm_skills_have_one_invocation_on_every_harness() {
        let reported = [
            "merge",
            "skill:merge",
            "workmux-status:merge",
            "other:merge",
            "rebase",
            "skill:rebase",
            "workmux-status:rebase",
            "skill:workmux:rebase",
            "other:rebase",
            "pr",
            "skill:pr",
            "other:pr",
            "worktree",
            "workmux:worktree",
            "other:worktree",
            "coordinator",
            "skill:workmux:coordinator",
            "chasm:chasm-coordinator",
        ]
        .map(|name| AgentCommand {
            kind: CommandKind::Skill,
            name: name.into(),
            ..CHASM_SKILLS[0].clone()
        });
        for harness in Harness::ALL {
            let commands: Vec<_> = prompt_commands(&reported).collect();
            assert_eq!(commands.len(), 10);
            assert_eq!(commands[0].name, "other:merge");
            assert_eq!(commands[1].name, "other:rebase");
            assert_eq!(commands[2].name, "other:pr");
            assert_eq!(commands[3].name, "other:worktree");
            // The skill that teaches coordinating isn't the role.
            assert_eq!(commands[4].name, "chasm:chasm-coordinator");
            assert_eq!(commands[5].invocation(harness), "/merge");
            assert_eq!(commands[6].invocation(harness), "/rebase");
            assert_eq!(commands[7].invocation(harness), "/pr");
            assert_eq!(commands[8].invocation(harness), "/worktree");
            assert_eq!(commands[9].invocation(harness), "/coordinator");
        }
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
                source: None,
            })
            .collect();
        let names = |list: &[AgentCommand], q: &str| chosen(commands(list, q));
        assert_eq!(names(&list, ""), ["review", "compact", "context", "commit"]);
        // Nowhere to say they come from, they have no headings.
        assert!(commands(&list, "").iter().all(|e| e.heading.is_none()));
        // Of names the query starts, the shorter first.
        assert_eq!(names(&list, "com"), ["commit", "compact"]);
        // A run beats a gap; a shorter gap beats a longer one.
        assert_eq!(names(&list, "cot"), ["context", "commit", "compact"]);
        assert_eq!(names(&list, "zz"), Vec::<String>::new());
        assert_eq!(commands(&list, "cot")[0].hits, [0, 1, 3]);

        // Unfiltered, the user's own come first, by where they are from.
        let from = |name: &str, kind, source| AgentCommand {
            kind,
            name: name.into(),
            description: None,
            argument_hint: None,
            source,
        };
        let list = [
            from(
                "compact",
                CommandKind::Command,
                Some(CommandSource::BuiltIn),
            ),
            from("Explore", CommandKind::Agent, None),
            from("mine", CommandKind::Command, Some(CommandSource::User)),
            from("ours", CommandKind::Command, Some(CommandSource::Project)),
            from("clear", CommandKind::Command, Some(CommandSource::BuiltIn)),
        ];
        let all = commands(&list, "");
        assert_eq!(
            chosen(all.clone()),
            ["ours", "mine", "Explore", "compact", "clear"]
        );
        let headings: Vec<_> = all
            .iter()
            .map(|e| e.heading.as_ref().map(|h| h.text.as_str()))
            .collect();
        assert_eq!(
            headings,
            [
                Some("Project"),
                Some("User"),
                Some("Agents"),
                Some("Built-in"),
                None
            ]
        );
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
        let listing = Listing::new(paths, Vec::new());
        let found = |q: &str| chosen(files(&listing, q));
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
        // The name's letters are what matched.
        let hits = &files(&listing, "main")[0].hits;
        assert_eq!(hits, &[15, 16, 17, 18]);
        assert_eq!(
            files(&listing, "chat/comp")[0].hits[..5],
            [15, 16, 17, 18, 19]
        );
    }

    #[test]
    fn unicode_paths_keep_directory_boundaries_and_character_highlights() {
        let paths = ["文庫/猫.txt", "a", "文庫/", "文庫/猫.txt.bak"].map(str::to_owned);
        let listing = Listing::new(paths.into(), Vec::new());
        assert!(listing.contains("文庫/猫.txt"));
        assert!(!listing.contains("文庫/猫"));
        assert_eq!(
            chosen(files(&listing, "文庫/")),
            ["文庫/猫.txt", "文庫/猫.txt.bak"]
        );
        let hits = files(&listing, "猫");
        assert_eq!(hits[0].hits, [3]);
        assert_eq!(chosen(hits)[0], "文庫/猫.txt");
    }

    #[test]
    fn browsing_lists_changes_then_a_directory_dirs_first() {
        let paths = [
            "docs/",
            "src/",
            "src/deep/",
            "Cargo.toml",
            "docs/a.md",
            "src/b.rs",
            "src/deep/c.rs",
        ]
        .map(str::to_owned)
        .to_vec();
        let changed = vec![crate::files::Changed {
            path: "src/b.rs".into(),
            added: false,
            modified: None,
        }];
        let listing = Listing::new(paths, changed);
        let top = files(&listing, "");
        assert_eq!(
            chosen(top.clone()),
            ["src/b.rs", "docs/", "src/", "Cargo.toml"]
        );
        let headings: Vec<_> = top
            .iter()
            .map(|e| e.heading.as_ref().map(|h| h.text.as_str()))
            .collect();
        assert_eq!(
            headings,
            [Some("Changed in this worktree"), Some("Files"), None, None]
        );
        let src = files(&listing, "src/");
        assert_eq!(chosen(src.clone()), ["src/deep/", "src/b.rs"]);
        assert_eq!(
            src[0].heading,
            Some(Heading {
                text: "src/".into(),
                code: true
            })
        );
        // A name ending in `/` that isn't a directory is searched.
        assert_eq!(
            chosen(files(&listing, "rc/")),
            ["src/", "src/b.rs", "src/deep/", "src/deep/c.rs"]
        );
    }

    #[test]
    fn a_path_no_mention_can_name_isnt_offered() {
        let paths = ["a\"b.rs", "q\"/", "q\"/x.rs", "ab.rs"]
            .map(str::to_owned)
            .to_vec();
        let changed = vec![crate::files::Changed {
            path: "a\"b.rs".into(),
            added: false,
            modified: None,
        }];
        let listing = Listing::new(paths, changed);
        assert_eq!(chosen(files(&listing, "")), ["ab.rs"]);
        assert_eq!(chosen(files(&listing, "b")), ["ab.rs"]);
        assert_eq!(chosen(files(&listing, "x")), Vec::<String>::new());
    }

    fn chosen(entries: Vec<Entry>) -> Vec<String> {
        entries
            .into_iter()
            .map(|e| match e.choice {
                Choice::Command(c) => c.name,
                Choice::File(p) => p,
                Choice::Reference(l) => l.reference.name,
            })
            .collect()
    }
}
