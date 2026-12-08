//! Commands and skills as the agents' files define them: Claude's command
//! and skill directories, and Codex's custom prompts.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::{AgentCommand, CommandKind, CommandSource};

/// The deepest a command directory is walked.
const MAX_DEPTH: usize = 8;
/// The most entries read from one tree of commands or skills.
const MAX_ENTRIES: usize = 1000;
/// The largest command or skill file read.
const MAX_FILE: u64 = 256 * 1024;

/// What a Markdown file's YAML front matter says of its command.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Front {
    pub name: Option<String>,
    pub description: Option<String>,
    pub argument_hint: Option<String>,
    /// `user-invocable: false`: the user can't name it.
    pub hidden: bool,
}

/// The front matter of `text`, and the text after it.
pub(crate) fn front_matter(text: &str) -> (Front, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (Front::default(), text);
    };
    // Up to a line of just `---`.
    let mut at = 0;
    let (yaml, body) = loop {
        let Some(line) = rest[at..].split_inclusive('\n').next() else {
            return (Front::default(), text);
        };
        if line.trim_end() == "---" {
            break (&rest[..at], &rest[at + line.len()..]);
        }
        at += line.len();
    };
    let fields = fields(yaml);
    let get = |key: &str| {
        fields
            .get(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let front = Front {
        name: get("name"),
        description: get("description"),
        argument_hint: get("argument-hint").or_else(|| get("argument_hint")),
        hidden: get("user-invocable").is_some_and(|v| v.eq_ignore_ascii_case("false")),
    };
    (front, body)
}

/// The top-level `key: value` fields of a YAML mapping, with quoted
/// values unquoted, block scalars (`>`, `|`) and indented continuation
/// lines joined.
fn fields(yaml: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut lines = yaml.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with([' ', '\t', '#']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = uncomment(value.trim());
        let mut continued = Vec::new();
        while let Some(next) = lines.peek() {
            if !(next.starts_with([' ', '\t']) || next.trim().is_empty()) {
                break;
            }
            continued.push(next.trim());
            lines.next();
        }
        let value = match value.chars().next() {
            Some('|') if block(value) => continued.join("\n").trim().to_owned(),
            Some('>') if block(value) => continued.join(" ").trim().to_owned(),
            Some(q @ ('"' | '\'')) if value.len() >= 2 && value.ends_with(q) => {
                let inner = &value[1..value.len() - 1];
                match q {
                    '"' => inner.replace("\\\"", "\"").replace("\\n", "\n"),
                    _ => inner.replace("''", "'"),
                }
            }
            _ => std::iter::once(value)
                .chain(continued)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
        };
        out.insert(key.trim().to_owned(), value);
    }
    out
}

/// `value` without a comment after it: ` #` and what follows, outside
/// quotes.
fn uncomment(value: &str) -> &str {
    let from = match value.chars().next() {
        Some(q @ ('"' | '\'')) => value[1..].find(q).map_or(0, |end| end + 2),
        _ => 0,
    };
    match value[from..].find(" #") {
        Some(at) => value[..from + at].trim_end(),
        None => value,
    }
}

/// Whether `value` opens a block scalar: `|` or `>`, a chomping
/// indicator and an indentation one.
fn block(value: &str) -> bool {
    let rest = &value[1..];
    rest.len() <= 2 && rest.chars().all(|c| matches!(c, '-' | '+' | '1'..='9'))
}

/// Claude's configuration directory in `env`: `$CLAUDE_CONFIG_DIR`, else
/// `~/.claude`.
pub(crate) fn claude_config(env: &BTreeMap<String, String>) -> PathBuf {
    match env.get("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home(env).join(".claude"),
    }
}

/// Pi's agent directory in `env`: `$PI_CODING_AGENT_DIR`, else
/// `~/.pi/agent`.
pub(crate) fn pi_agent_dir(env: &BTreeMap<String, String>) -> PathBuf {
    match env.get("PI_CODING_AGENT_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home(env).join(".pi").join("agent"),
    }
}

/// Codex's home in `env`: `$CODEX_HOME`, else `~/.codex`.
pub(crate) fn codex_home(env: &BTreeMap<String, String>) -> PathBuf {
    match env.get("CODEX_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home(env).join(".codex"),
    }
}

fn home(env: &BTreeMap<String, String>) -> PathBuf {
    PathBuf::from(env.get("HOME").map_or("/", String::as_str))
}

/// What Claude's files define in `cwd`, with `config` its configuration
/// directory: the project's commands and skills, then the user's. A name
/// is listed once, the project's first; a skill the user can't invoke
/// isn't.
pub(crate) fn claude(cwd: &Path, config: &Path) -> Vec<AgentCommand> {
    let project = cwd.join(".claude");
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (dir, source) in [
        (&project, CommandSource::Project),
        (&config.to_owned(), CommandSource::User),
    ] {
        let found = commands(&dir.join("commands"))
            .into_iter()
            .chain(skills(&dir.join("skills"), false));
        for mut command in found {
            if seen.insert(command.name.clone()) {
                command.source = Some(source.clone());
                out.push(command);
            }
        }
    }
    out
}

/// What [`claude`] reads, as [`HarnessDriver::command_sources`](crate::harness::HarnessDriver::command_sources)
/// lists them, with Claude's settings and installed plugins.
pub(crate) fn claude_sources(cwd: &Path, config: &Path) -> Vec<PathBuf> {
    let project = cwd.join(".claude");
    vec![
        project.join("commands"),
        project.join("skills"),
        project.join("settings.json"),
        project.join("settings.local.json"),
        config.join("commands"),
        config.join("skills"),
        config.join("settings.json"),
        config.join("plugins/installed_plugins.json"),
    ]
}

/// The names of the skills in `dirs`, the user can invoke or not.
pub(crate) fn claude_skills(dirs: &[PathBuf]) -> HashSet<String> {
    dirs.iter()
        .flat_map(|dir| skills(dir, true))
        .map(|skill| skill.name)
        .collect()
}

/// The commands under `dir`: each Markdown file, named by its path with
/// `:` between directories.
fn commands(dir: &Path) -> Vec<AgentCommand> {
    let mut files = Vec::new();
    let mut budget = MAX_ENTRIES;
    walk(dir, 0, &mut budget, &mut files);
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let rel = path.strip_prefix(dir).ok()?.with_extension("");
            let name = (rel.iter())
                .map(|part| part.to_str())
                .collect::<Option<Vec<_>>>()?
                .join(":");
            let text = read(&path)?;
            let (front, _) = front_matter(&text);
            Some(AgentCommand {
                kind: CommandKind::Command,
                name,
                description: front.description,
                argument_hint: front.argument_hint,
                source: None,
            })
        })
        .collect()
}

/// The Markdown files under `dir`, not following linked directories.
fn walk(dir: &Path, depth: usize, budget: &mut usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, depth + 1, budget, out);
        } else if path.extension().is_some_and(|e| e == "md") && (kind.is_file() || path.is_file())
        {
            out.push(path);
        }
    }
}

/// The skills in `dir`: each directory with a `SKILL.md`, named by its
/// front matter or the directory; those the user can't invoke if
/// `hidden`.
fn skills(dir: &Path, hidden: bool) -> Vec<AgentCommand> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .take(MAX_ENTRIES)
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .filter_map(|skill| {
            let text = read(&skill.join("SKILL.md"))?;
            let (front, _) = front_matter(&text);
            if front.hidden && !hidden {
                return None;
            }
            let name = match front.name {
                Some(name) => name,
                None => skill.file_name()?.to_str()?.to_owned(),
            };
            Some(AgentCommand {
                kind: CommandKind::Skill,
                name,
                description: front.description,
                argument_hint: front.argument_hint,
                source: None,
            })
        })
        .collect()
}

/// Codex's custom prompts in `home`: each Markdown file of its `prompts`,
/// named `prompts:<name>` as Codex's terminal UI names them.
pub(crate) fn codex_prompts(home: &Path) -> Vec<AgentCommand> {
    let Ok(entries) = fs::read_dir(home.join("prompts")) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .take(MAX_ENTRIES)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md") && p.is_file())
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?.to_owned();
            let text = read(&path)?;
            let (front, _) = front_matter(&text);
            Some(AgentCommand {
                kind: CommandKind::Command,
                name: format!("{CODEX_PROMPTS}{name}"),
                description: front.description,
                argument_hint: front.argument_hint,
                source: Some(CommandSource::User),
            })
        })
        .collect()
}

/// The longest a custom prompt expands to, in bytes.
const MAX_EXPANDED: usize = 1 << 20;

/// What names a Codex custom prompt.
pub(crate) const CODEX_PROMPTS: &str = "prompts:";

/// `text` with a Codex custom prompt it starts with, `/prompts:<name>`
/// then its arguments, replaced by the prompt in `home`, as Codex's
/// terminal UI does: `$1` to `$9` take the arguments by position,
/// `$ARGUMENTS` all of them, `$NAME` the value of a `NAME=value` argument,
/// and `$$` is `$`. `None` if it starts with none there is.
pub(crate) fn expand_codex_prompt(home: &Path, text: &str) -> Option<String> {
    let rest = text.strip_prefix('/')?.strip_prefix(CODEX_PROMPTS)?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, args) = (&rest[..end], rest[end..].trim());
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return None;
    }
    let file = read(&home.join("prompts").join(format!("{name}.md")))?;
    let (_, body) = front_matter(&file);
    let words: Vec<&str> = args.split_whitespace().collect();
    let named: BTreeMap<&str, &str> = words.iter().filter_map(|w| w.split_once('=')).collect();
    let mut out = String::with_capacity(body.len() + args.len());
    let mut chars = body.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if out.len() > MAX_EXPANDED {
            return None;
        }
        if c != '$' {
            out.push(c);
            continue;
        }
        let after = &body[i + 1..];
        if after.starts_with('$') {
            out.push('$');
            chars.next();
        } else if let Some(d) = after.chars().next().filter(|d| ('1'..='9').contains(d)) {
            let ix = d.to_digit(10).unwrap() as usize - 1;
            out.push_str(words.get(ix).copied().unwrap_or(""));
            chars.next();
        } else {
            let len = after
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(after.len());
            let key = &after[..len];
            match key {
                "" => out.push('$'),
                "ARGUMENTS" => out.push_str(args),
                _ => match named.get(key) {
                    Some(value) => out.push_str(value),
                    None => {
                        out.push('$');
                        out.push_str(key);
                    }
                },
            }
            for _ in 0..key.chars().count() {
                chars.next();
            }
        }
    }
    Some(out.trim().to_owned())
}

/// The text of regular file `path`, if it is no longer than [`MAX_FILE`].
fn read(path: &Path) -> Option<String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt;
    // Not blocking on a FIFO, and checked as opened.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_FILE).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn front_matter_reads_names_descriptions_hints_and_hiding() {
        let (front, body) = front_matter(
            "---\nname: deploy\ndescription: >\n  Ship it\n  to prod\nargument-hint: \"<env>\"\n\
             user-invocable: false\nallowed-tools: [Bash]\n---\nDo it.\n",
        );
        assert_eq!(
            front,
            Front {
                name: Some("deploy".into()),
                description: Some("Ship it to prod".into()),
                argument_hint: Some("<env>".into()),
                hidden: true,
            }
        );
        assert_eq!(body, "Do it.\n");
        let (front, body) = front_matter("No front matter.\n");
        assert_eq!((front, body), (Front::default(), "No front matter.\n"));
        let (front, _) = front_matter("---\ndescription: 'It''s plain'\n  and goes on\n---\n");
        assert_eq!(front.description.as_deref(), Some("It's plain"));
        let (front, _) = front_matter("---\ndescription: Goes\n  on\n---\n");
        assert_eq!(front.description.as_deref(), Some("Goes on"));
        // Only a line of `---` ends it; a comment isn't part of a value.
        let (front, body) = front_matter(
            "---\nargument-hint: >file\nuser-invocable: False # internal\n\
             description: \"a # b\" # c\n---x\n---\nBody\n---\nmore\n",
        );
        assert_eq!(front.argument_hint.as_deref(), Some(">file"));
        assert_eq!(front.description.as_deref(), Some("a # b"));
        assert!(front.hidden);
        assert_eq!(body, "Body\n---\nmore\n");
        assert_eq!(
            front_matter("---\n---\nBody\n"),
            (Front::default(), "Body\n")
        );
    }

    #[test]
    fn claude_lists_project_then_user_commands_and_skills() {
        let dir = tempfile::tempdir().unwrap();
        let (cwd, config) = (dir.path().join("proj"), dir.path().join("config"));
        write(
            &cwd.join(".claude/commands/hello.md"),
            "---\ndescription: Say hi\nargument-hint: <who>\n---\nhi\n",
        );
        write(&cwd.join(".claude/commands/git/push.md"), "push\n");
        write(&cwd.join(".claude/commands/notes.txt"), "not a command\n");
        write(
            &cwd.join(".claude/skills/zed/SKILL.md"),
            "---\nname: zed\ndescription: Zed skill\n---\n",
        );
        write(
            &cwd.join(".claude/skills/quiet/SKILL.md"),
            "---\ndescription: Model only\nuser-invocable: false\n---\n",
        );
        write(&cwd.join(".claude/skills/nofile/README.md"), "no skill\n");
        write(&config.join("commands/hello.md"), "the user's, shadowed\n");
        write(
            &config.join("skills/mine/SKILL.md"),
            "---\ndescription: Mine\n---\n",
        );
        let listed: Vec<_> = claude(&cwd, &config)
            .into_iter()
            .map(|c| {
                (
                    c.kind,
                    c.name,
                    c.description,
                    c.argument_hint,
                    c.source.unwrap(),
                )
            })
            .collect();
        use CommandKind::{Command, Skill};
        use CommandSource::{Project, User};
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            listed,
            [
                (Command, "git:push".into(), None, None, Project),
                (Command, "hello".into(), s("Say hi"), s("<who>"), Project),
                (Skill, "zed".into(), s("Zed skill"), None, Project),
                (Skill, "mine".into(), s("Mine"), None, User),
            ]
        );
    }

    #[test]
    fn codex_prompts_are_listed_and_expanded() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        write(
            &home.join("prompts/review.md"),
            "---\ndescription: Review a file\nargument-hint: FILE=<path>\n---\n\
             Review $FILE ($1) for $ARGUMENTS; cost $$5, $OTHER $\n",
        );
        write(&home.join("prompts/plain.md"), "Just text\n");
        let names: Vec<_> = codex_prompts(home)
            .into_iter()
            .map(|c| (c.name, c.description))
            .collect();
        assert_eq!(
            names,
            [
                ("prompts:plain".into(), None),
                ("prompts:review".into(), Some("Review a file".into())),
            ]
        );
        assert_eq!(
            expand_codex_prompt(home, "/prompts:review FILE=a.rs fast").as_deref(),
            Some("Review a.rs (FILE=a.rs) for FILE=a.rs fast; cost $5, $OTHER $")
        );
        assert_eq!(
            expand_codex_prompt(home, "/prompts:plain").as_deref(),
            Some("Just text")
        );
        assert_eq!(expand_codex_prompt(home, "/prompts:missing"), None);
        assert_eq!(expand_codex_prompt(home, "/prompts:../x"), None);
        assert_eq!(expand_codex_prompt(home, "plain text"), None);
    }
}
