//! What the composer completes as the user types, without GPUI: a
//! command after a `/` that starts the prompt, or a file of the session's
//! worktree after an `@` that starts a word.
//!
//! [`trigger`] finds the word being completed, [`commands`] and [`files`]
//! list what may complete it, and [`Choice::accept`] says how the text
//! changes when one is chosen.

use std::ops::Range;

use chasm_model::{AgentCommand, CommandKind, CommandSource, Harness};

use super::mentions::mentionable;
use crate::files::Listing;

/// The most choices a search offers.
pub const LIMIT: usize = 50;
/// The most entries of one directory listed.
const LISTED: usize = 500;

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
    /// What it puts in the prompt: a command, skill or agent as
    /// `harness` names it ([`AgentCommand::invocation`]), and `@path` for a
    /// file, relative to `cwd_in_root` (the session's directory relative
    /// to the worktree), quoted if it would read as something else.
    pub fn insert(&self, cwd_in_root: &str, harness: Harness) -> String {
        match self {
            Choice::Command(c) => c.invocation(harness),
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
    /// command's name, or of a file's whole path.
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
        out.extend(children(listing, "", heading("Worktree", false)));
        return out;
    }
    if query.ends_with('/') && listing.contains(query) {
        return children(listing, query, heading(query, true));
    }
    let mut hits: Vec<(i32, &String)> = listing
        .paths
        .iter()
        .filter(|p| mentionable(p))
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
        .map(|(_, p)| Entry {
            choice: Choice::File(p.clone()),
            heading: None,
            hits: path_hits(query, p),
        })
        .collect()
}

/// What directory `dir` (empty for the worktree) holds, directories first,
/// under `heading`.
fn children(listing: &Listing, dir: &str, heading: Option<Heading>) -> Vec<Entry> {
    let mut kids: Vec<&String> = listing
        .paths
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
            choice: Choice::File(p.clone()),
            heading: heading.take(),
            hits: Vec::new(),
        })
        .collect()
}

/// Which characters of `path` [`path_score`] matched `query` to.
fn path_hits(query: &str, path: &str) -> Vec<usize> {
    let trimmed = path.trim_end_matches('/');
    let (dir, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
    let base = if dir.is_empty() {
        0
    } else {
        dir.chars().count() + 1
    };
    if !query.contains('/') {
        let whole = score(query, path);
        if let Some(s) = score(query, name)
            && whole.is_none_or(|w| w <= s)
        {
            return positions(query, name)
                .into_iter()
                .map(|i| i + base)
                .collect();
        }
    }
    positions(query, path)
}

/// How well `query` matches `path`: its name scores higher than the rest.
fn path_score(query: &str, path: &str) -> Option<i32> {
    let trimmed = path.trim_end_matches('/');
    let name = crate::paths::basename(trimmed);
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
/// Over the most any alignment of a query scores, per character.
const TIER: i32 = 64;
/// The query is the whole text, separators aside: over any prefix.
pub const EXACT: i32 = 8192;
/// The query starts the text, separators aside: over any other match,
/// less [`STEP`] for each character the text has beyond it.
const PREFIX: i32 = 4096;
/// How much worse a prefix match is per character beyond the query, and
/// the least difference between two scores that ranks one over the other
/// where ties go to recency.
pub const STEP: i32 = 32;

/// `text` lowercased without the separators `-`, `_`, `.` and space.
fn compact(text: &[char]) -> Vec<char> {
    text.iter()
        .copied()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .collect()
}

/// How well `query` matches `text` as a subsequence, ignoring case: the
/// best alignment's score, higher for matches at word starts and in runs,
/// lower for gaps. Ignoring the separators `-`, `_`, `.` and space, the
/// whole text scores highest, then a text the query starts, the shorter
/// the higher. `None` if it doesn't match; an empty query matches
/// everything equally.
pub fn score(query: &str, text: &str) -> Option<i32> {
    align(query, text, false).map(|(s, _)| s)
}

/// Which characters of `text`, by index, the best alignment of `query`
/// to it matches; none if it doesn't match.
pub fn positions(query: &str, text: &str) -> Vec<usize> {
    align(query, text, true)
        .map(|(_, at)| at)
        .unwrap_or_default()
}

/// [`score`], and with `trace` the characters it matched.
fn align(query: &str, text: &str, trace: bool) -> Option<(i32, Vec<usize>)> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let typed: Vec<char> = query.chars().map(lower).collect();
    // The query's separators match none of the text's in particular.
    let q = match compact(&typed) {
        q if q.is_empty() => typed,
        q => q,
    };
    if q.is_empty() {
        return Some((0, Vec::new()));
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
    // With `trace`, where each character's best alignment matched the
    // one before.
    let mut back: Vec<Vec<usize>> = Vec::new();
    for &qc in &q[1..] {
        let mut next = vec![NONE; t.len()];
        let mut from = vec![0; if trace { t.len() } else { 0 }];
        // The best of `row[k] + GAP * k` for `k` before the previous
        // character, to score a gap from it in constant time.
        let (mut far, mut far_at) = (NONE, 0);
        for j in 1..t.len() {
            if j >= 2 {
                let k = row[j - 2].saturating_add(GAP * (j as i32 - 2));
                if k > far {
                    (far, far_at) = (k, j - 2);
                }
            }
            if t[j] != qc {
                continue;
            }
            let run = row[j - 1].saturating_add(CONSECUTIVE);
            let gap = far.saturating_sub(GAP * (j as i32 - 1));
            let (best, at) = if run >= gap {
                (run, j - 1)
            } else {
                (gap, far_at)
            };
            if best > NONE / 2 {
                next[j] = best + MATCH + bonus(j);
                if trace {
                    from[j] = at;
                }
            }
        }
        row = next;
        if trace {
            back.push(from);
        }
    }
    let (end, best) = row
        .into_iter()
        .enumerate()
        .filter(|(_, s)| *s > NONE / 2)
        .max_by_key(|(j, s)| (*s, std::cmp::Reverse(*j)))?;
    let mut at = Vec::new();
    if trace {
        at.push(end);
        let mut j = end;
        for from in back.iter().rev() {
            j = from[j];
            at.push(j);
        }
        at.reverse();
    }
    // An exact or prefix match scores by its tier alone: where separators
    // fall in the text says nothing about how well it matches.
    let (whole, query) = (compact(&t), compact(&q));
    let base = TIER * q.len() as i32;
    let best = if whole == query {
        base + EXACT
    } else if whole.starts_with(&query) {
        let beyond = (whole.len() - query.len()) as i32;
        base + PREFIX - STEP * beyond.min(PREFIX / STEP / 2)
    } else {
        best
    };
    Some((best, at))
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
            (Kind::File, 4..18, "docs/a")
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
    fn a_chosen_directory_goes_on_to_what_it_holds() {
        let file = |p: &str| Choice::File(p.into());
        // A quoted directory leaves the caret inside its quotes.
        let t = at("@my", 3).unwrap();
        let (_, insert, caret) = file("my docs/").accept("@my", &t, "", true, Harness::Claude);
        assert_eq!((insert.as_str(), caret), ("@\"my docs/\"", 10));
        assert_eq!(at(&insert, caret).map(|t| t.query), Some("my docs/".into()));
        // The session's own directory.
        assert_eq!(
            file("crates/app/").insert("crates/app", Harness::Claude),
            "@./"
        );
        // What it inserts finds what the directory holds.
        assert_eq!(resolve("../core/", "crates/app"), "crates/core/");
        assert_eq!(resolve("./", "crates/app"), "crates/app/");
        assert_eq!(resolve("src/ma", "crates/app"), "crates/app/src/ma");
        assert_eq!(resolve("src/", ""), "src/");
        assert_eq!(resolve("main", "crates/app"), "main");
        // A mention is always relative to the session's directory.
        assert_eq!(mentioned("main.rs", "crates/app"), "crates/app/main.rs");
        assert_eq!(mentioned("docs/", ""), "docs/");
        assert_eq!(mentioned("../core/", "crates/app"), "crates/core/");
        let listing = Listing::new(
            ["src/", "src/main.rs"].map(str::to_owned).to_vec(),
            Vec::new(),
        );
        assert_eq!(chosen(files(&listing, "src/")), ["src/main.rs"]);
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
        // Separators aside: the whole text, then one it starts, shortest
        // first, then any other match, however its boundaries fall.
        let exact = score("acmeagent", "acme-agent");
        let short = score("acmeagent", "acme-agent-dev");
        let long = score("acmeagent", "acme-agent-temp-copy");
        let inside = score("acmeagent", "ds-acme-agent");
        assert!(
            exact > short && short > long && long > inside,
            "{exact:?} {short:?} {long:?} {inside:?}"
        );
        assert_eq!(score("acme_agent", "Acme.Agent"), exact);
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
            [
                Some("Changed in this worktree"),
                Some("Worktree"),
                None,
                None
            ]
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
            })
            .collect()
    }
}
