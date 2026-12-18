//! Commands and skills as the agents' files define them: Claude's command
//! and skill directories, Codex's custom prompts, and Antigravity's skills.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::{AgentCommand, CommandKind, CommandSource, Harness};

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
    /// `disable-slash-command: true`: Antigravity's `/` menu leaves it out.
    pub no_slash: bool,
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
    let fields = chasm_config::yaml_flat_mapping(yaml);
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
        no_slash: get("disable-slash-command").is_some_and(|v| v.eq_ignore_ascii_case("true")),
    };
    (front, body)
}

/// Claude's configuration directory in `env`: `$CLAUDE_CONFIG_DIR`, else
/// `~/.claude`.
pub(crate) fn claude_config(env: &BTreeMap<String, String>) -> PathBuf {
    Harness::Claude.config_dir_from_env(env, &home(env))
}

/// Pi's agent directory in `env`: `$PI_CODING_AGENT_DIR`, else
/// `~/.pi/agent`.
pub(crate) fn pi_agent_dir(env: &BTreeMap<String, String>) -> PathBuf {
    Harness::Pi.config_dir_from_env(env, &home(env))
}

/// Codex's home in `env`: `$CODEX_HOME`, else `~/.codex`.
pub(crate) fn codex_home(env: &BTreeMap<String, String>) -> PathBuf {
    Harness::Codex.config_dir_from_env(env, &home(env))
}

fn home(env: &BTreeMap<String, String>) -> PathBuf {
    PathBuf::from(
        env.get("HOME")
            .filter(|h| !h.is_empty())
            .map_or("/", String::as_str),
    )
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

/// The directories of a workspace that hold Antigravity's customizations,
/// each with its skills in `skills`.
const AGY_WORKSPACE_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

/// Antigravity's own slash commands, which it lists before any skill.
const AGY_COMMANDS: &[(&str, &str)] = &[
    (
        "goal",
        "Run until the specified goal is completely finished.",
    ),
    (
        "compact",
        "Compact the conversation now (summarize history to free up the context window).",
    ),
    (
        "schedule",
        "Run an instruction on a recurring schedule or as a one-time timer.",
    ),
    ("browser", "Invoke a browser agent for web tasks."),
    ("plan", "Plan carefully before executing a task."),
    ("grill-me", "Interview me to align on a plan."),
    (
        "teamwork",
        "Invoke a team of agents to autonomously tackle large projects.",
    ),
    (
        "learn",
        "Reflect on recent successes or corrections to capture reusable skills or rules.",
    ),
    (
        "boost",
        "Invoke the Boost multi-agent orchestrator for complex tasks.",
    ),
    ("usage", "Show session token usage and account quota"),
];

/// The skills Antigravity mounts by name from those it ships, which its
/// `/` menu lists.
const AGY_SKILLS: &[(&str, &str)] = &[
    (
        "agy-customizations",
        "Guide and reference for the Antigravity Customization System.",
    ),
    (
        "antigravity-guide",
        "Guide and live docs workflow for Google Antigravity.",
    ),
    (
        "run-workflow",
        "How to write and run a dynamic workflow script with the `run_workflow` tool.",
    ),
    (
        "swarm",
        "Run a swarm: several agents working in parallel on one task.",
    ),
];

/// Where Antigravity looks for the skills of a session.
pub(crate) struct AgyPaths {
    /// The workspace root: the nearest directory up from the session's
    /// that holds `.git`, else the session's own.
    root: PathBuf,
    /// The directories from [`AgyPaths::root`] down to the session's.
    workspace: Vec<PathBuf>,
    home: PathBuf,
    /// `~/.gemini/config`.
    config: PathBuf,
    /// chasm's guide, which agy takes as a workspace root of its own.
    guide: Option<PathBuf>,
}

impl AgyPaths {
    pub(crate) fn new(env: &BTreeMap<String, String>, cwd: &Path, guide: Option<PathBuf>) -> Self {
        let root = cwd
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(cwd)
            .to_owned();
        let mut workspace: Vec<PathBuf> = cwd
            .ancestors()
            .take_while(|dir| dir.starts_with(&root))
            .map(Path::to_owned)
            .collect();
        workspace.reverse();
        let home = home(env);
        Self {
            root,
            workspace,
            config: home.join(".gemini/config"),
            home,
            guide,
        }
    }
}

/// What Antigravity lists in its `/` menu before a session opens, as its
/// files define it: its own commands, then the skills of the workspace
/// from its root down, chasm's guide, the user's in `~/.gemini/config`
/// and `~/.agents`, the enabled plugins' and those agy ships, by name. A
/// name is listed once, where it's found first. A workspace skill linked
/// from outside the workspace isn't listed, nor is one without front
/// matter or with `disable-slash-command: true`.
pub(crate) fn agy(paths: &AgyPaths) -> Vec<AgentCommand> {
    let mut seen = HashSet::new();
    let mut commands = Vec::new();
    for (name, description) in AGY_COMMANDS {
        seen.insert((*name).to_owned());
        commands.push(built_in(CommandKind::Command, name, description));
    }
    let mut skills = Vec::new();
    let mut add = |found: Vec<AgentCommand>, source: CommandSource| {
        for mut skill in found {
            if seen.insert(skill.name.clone()) {
                skill.source = Some(source.clone());
                skills.push(skill);
            }
        }
    };
    let root = fs::canonicalize(&paths.root).unwrap_or_else(|_| paths.root.clone());
    for dir in &paths.workspace {
        for custom in AGY_WORKSPACE_DIRS {
            let found = agy_skills(&dir.join(custom).join("skills"), Some(&root));
            add(found, CommandSource::Project);
        }
    }
    if let Some(guide) = &paths.guide {
        add(
            agy_skills(&guide.join(".agents/skills"), None),
            CommandSource::User,
        );
    }
    add(
        agy_skills(&paths.config.join("skills"), None),
        CommandSource::User,
    );
    add(
        agy_skills(&paths.home.join(".agents/skills"), None),
        CommandSource::User,
    );
    let settings = read(&paths.config.join("config.json"))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut plugins: Vec<PathBuf> = fs::read_dir(paths.config.join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .take(MAX_ENTRIES)
        .map(|e| e.path())
        .collect();
    plugins.sort();
    for plugin in plugins {
        let Some(name) = plugin.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if agy_plugin_enabled(&settings, name, &plugin) {
            let found = agy_skills(&plugin.join("skills"), None);
            add(
                found,
                CommandSource::Plugin {
                    name: name.to_owned(),
                },
            );
        }
    }
    for (name, description) in AGY_SKILLS {
        if seen.insert((*name).to_owned()) {
            skills.push(built_in(CommandKind::Skill, name, description));
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    commands.extend(skills);
    commands
}

/// What [`agy`] reads, as [`HarnessDriver::command_sources`](crate::harness::HarnessDriver::command_sources)
/// lists them. chasm's guide changes only with chasmd.
pub(crate) fn agy_sources(paths: &AgyPaths) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = paths
        .workspace
        .iter()
        .flat_map(|dir| AGY_WORKSPACE_DIRS.map(|custom| dir.join(custom).join("skills")))
        .collect();
    out.extend([
        paths.config.join("skills"),
        paths.home.join(".agents/skills"),
        paths.config.join("config.json"),
        // Last, as the largest.
        paths.config.join("plugins"),
    ]);
    out
}

fn built_in(kind: CommandKind, name: &str, description: &str) -> AgentCommand {
    AgentCommand {
        kind,
        name: name.to_owned(),
        description: Some(description.to_owned()),
        argument_hint: None,
        source: Some(CommandSource::BuiltIn),
    }
}

/// Whether Antigravity loads plugin `name` in `dir`: as `config.json`'s
/// `plugins` says, else unless its `plugin.json` says it's `disabled`.
fn agy_plugin_enabled(settings: &serde_json::Value, name: &str, dir: &Path) -> bool {
    if let Some(enabled) = settings["plugins"][name]["enabled"].as_bool() {
        return enabled;
    }
    let manifest: Option<serde_json::Value> =
        read(&dir.join("plugin.json")).and_then(|text| serde_json::from_str(&text).ok());
    manifest.is_none_or(|m| m["disabled"] != true)
}

/// The skills in `dir` Antigravity's `/` menu lists: each directory whose
/// `SKILL.md` has front matter, named by it or the directory, and not
/// `disable-slash-command`. Only those whose `SKILL.md` resolves inside
/// `within`, if given.
fn agy_skills(dir: &Path, within: Option<&Path>) -> Vec<AgentCommand> {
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
            let file = skill.join("SKILL.md");
            if let Some(root) = within {
                let real = fs::canonicalize(&file).ok()?;
                if !real.starts_with(root) {
                    return None;
                }
            }
            let text = read(&file)?;
            let (front, body) = front_matter(&text);
            let has_front = body.len() < text.trim_start_matches('\u{feff}').len();
            if !has_front || front.no_slash {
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
                argument_hint: None,
                source: None,
            })
        })
        .collect()
}

/// The text of regular file `path`, if it is no longer than [`MAX_FILE`].
fn read(path: &Path) -> Option<String> {
    use std::io::Read as _;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    // Not blocking on a FIFO, and checked as opened.
    #[cfg(unix)]
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    #[cfg(windows)]
    let file = fs::File::open(path).ok()?;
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
                no_slash: false,
            }
        );
        assert_eq!(body, "Do it.\n");
        let (front, body) = front_matter("No front matter.\n");
        assert_eq!((front, body), (Front::default(), "No front matter.\n"));
        let (front, _) = front_matter("---\ndescription: 'It''s plain'\n  and goes on\n---\n");
        assert_eq!(front.description.as_deref(), Some("It's plain"));
        let (front, _) = front_matter("---\ndescription: Goes\n  on\n---\n");
        assert_eq!(front.description.as_deref(), Some("Goes on"));
        let (front, _) = front_matter("---\ndescription: |\n  line one\n  line two\n---\n");
        assert_eq!(front.description.as_deref(), Some("line one\nline two"));
        let (front, _) = front_matter("---\ndescription: >\n  folded\n  lines\n---\n");
        assert_eq!(front.description.as_deref(), Some("folded lines"));
        // Bracketed argument hints (parsed as flow sequences) are preserved as strings.
        let (front, _) = front_matter("---\nargument-hint: [filename]\n---\n");
        assert_eq!(front.argument_hint.as_deref(), Some("[filename]"));
        let (front, _) = front_matter("---\nargument-hint: [a, b]\n---\n");
        assert_eq!(front.argument_hint.as_deref(), Some("[a, b]"));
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
        // Non-mapping front matter yields default Front.
        let (front, body) = front_matter("---\n- item\n---\nBody\n");
        assert_eq!(front, Front::default());
        assert_eq!(body, "Body\n");
    }

    #[test]
    fn front_matter_preserves_hidden_on_scan_error_and_rejects_bombs() {
        // An unquoted `:` in a sibling field must not wipe `user-invocable: false`.
        let (front, body) =
            front_matter("---\ndescription: Run: tests\nuser-invocable: false\n---\nBody\n");
        assert_eq!(front.description.as_deref(), Some("Run: tests"));
        assert!(front.hidden);
        assert_eq!(body, "Body\n");

        // YAML alias bomb ("billion laughs") is rejected without expansion.
        let bomb = "---\n\
            a: &a [\"lol\", \"lol\", \"lol\", \"lol\", \"lol\"]\n\
            b: &b [*a, *a, *a, *a, *a]\n\
            c: &c [*b, *b, *b, *b, *b]\n\
            d: &d [*c, *c, *c, *c, *c]\n\
            description: boom\n\
            ---\nBody\n";
        let (front, body) = front_matter(bomb);
        assert_eq!(front, Front::default());
        assert_eq!(body, "Body\n");

        // Deep nesting beyond the iterative cap is rejected cleanly.
        let deep = format!(
            "---\na: {}{}\ndescription: deep\n---\nBody\n",
            "[".repeat(64),
            "]".repeat(64)
        );
        let (front, body) = front_matter(&deep);
        assert_eq!(front, Front::default());
        assert_eq!(body, "Body\n");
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

    fn skill(dir: &Path, front: &str) {
        write(&dir.join("SKILL.md"), &format!("---\n{front}\n---\nBody\n"));
    }

    fn agy_listed(paths: &AgyPaths) -> Vec<(String, Option<String>, CommandSource)> {
        agy(paths)
            .into_iter()
            .filter(|c| c.source != Some(CommandSource::BuiltIn))
            .map(|c| (c.name, c.description, c.source.unwrap()))
            .collect()
    }

    #[test]
    fn agy_lists_workspace_skills_from_the_repository_root_down() {
        let tmp = tempfile::tempdir().unwrap();
        let (above, home) = (tmp.path().join("above"), tmp.path().join("home"));
        let repo = above.join("repo");
        let cwd = repo.join("sub/deep");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        skill(
            &above.join(".agents/skills/above"),
            "description: past the root",
        );
        skill(&repo.join(".agents/skills/dots"), "description: .agents");
        skill(&repo.join(".agent/skills/dot"), "description: .agent");
        skill(&repo.join("_agents/skills/unders"), "description: _agents");
        skill(&repo.join("_agent/skills/under"), "description: _agent");
        skill(&repo.join(".agents/skills/dup"), "description: the root's");
        skill(&cwd.join(".agents/skills/dup"), "description: the cwd's");
        skill(
            &cwd.join(".agents/skills/dir"),
            "name: named\ndescription: by front matter",
        );
        skill(&repo.join("sub/.agents/skills/mid"), "argument-hint: <x>");
        skill(
            &repo.join(".agents/skills/off"),
            "description: x\ndisable-slash-command: True",
        );
        skill(
            &repo.join(".agents/skills/model"),
            "description: m\nuser-invocable: false",
        );
        skill(
            &repo.join(".agents/skills/nest/deeper"),
            "description: nested",
        );
        skill(&repo.join(".claude/skills/claude"), "description: Claude's");
        write(
            &repo.join(".agents/skills/plain/SKILL.md"),
            "No front matter.\n",
        );
        // Linked from inside the workspace, and from outside it.
        skill(&repo.join("vendor/inside"), "name: inside");
        skill(&tmp.path().join("outside"), "name: outside");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(
                repo.join("vendor/inside"),
                repo.join(".agents/skills/inside"),
            )
            .unwrap();
            symlink(
                tmp.path().join("outside"),
                repo.join(".agents/skills/outside"),
            )
            .unwrap();
        }
        let paths = AgyPaths::new(
            &BTreeMap::from([("HOME".to_owned(), home.display().to_string())]),
            &cwd,
            None,
        );
        use CommandSource::Project;
        let s = |v: &str| Some(v.to_owned());
        let mut want = vec![
            ("dot".into(), s(".agent"), Project),
            ("dots".into(), s(".agents"), Project),
            ("dup".into(), s("the root's"), Project),
            ("mid".into(), None, Project),
            ("model".into(), s("m"), Project),
            ("named".into(), s("by front matter"), Project),
            ("under".into(), s("_agent"), Project),
            ("unders".into(), s("_agents"), Project),
        ];
        if cfg!(unix) {
            want.insert(3, ("inside".into(), None, Project));
        }
        assert_eq!(agy_listed(&paths), want);
        assert!(agy_sources(&paths).contains(&repo.join("sub/_agent/skills")));
        assert!(!agy_sources(&paths).contains(&above.join(".agents/skills")));

        // Outside a repository, only the session's own directory.
        let lone = tmp.path().join("lone/a");
        skill(
            &tmp.path().join("lone/.agents/skills/parent"),
            "name: parent",
        );
        skill(&lone.join(".agents/skills/own"), "name: own");
        let paths = AgyPaths::new(&BTreeMap::new(), &lone, None);
        let names: Vec<_> = agy_listed(&paths).into_iter().map(|c| c.0).collect();
        assert_eq!(names, ["own"]);
    }

    #[test]
    fn agy_lists_its_commands_then_the_users_and_plugins_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, cwd, guide) = (
            tmp.path().join("home"),
            tmp.path().join("cwd"),
            tmp.path().join("guide"),
        );
        let config = home.join(".gemini/config");
        fs::create_dir_all(&cwd).unwrap();
        skill(
            &cwd.join(".agents/skills/mine"),
            "description: the project's",
        );
        skill(
            &config.join("skills/mine"),
            "description: the user's, shadowed",
        );
        skill(&config.join("skills/global"), "description: config");
        skill(
            &home.join(".agents/skills/agents"),
            "description: ~/.agents",
        );
        skill(
            &guide.join(".agents/skills/chasm"),
            "description: the guide",
        );
        skill(
            &config.join("plugins/on/skills/on-skill"),
            "description: on",
        );
        write(&config.join("plugins/on/plugin.json"), r#"{"name": "on"}"#);
        skill(
            &config.join("plugins/off/skills/off-skill"),
            "description: off",
        );
        write(
            &config.join("plugins/off/plugin.json"),
            r#"{"disabled": true}"#,
        );
        skill(
            &config.join("plugins/forced/skills/forced"),
            "description: f",
        );
        write(
            &config.join("plugins/forced/plugin.json"),
            r#"{"disabled": true}"#,
        );
        skill(&config.join("plugins/cut/skills/cut"), "description: cut");
        write(
            &config.join("config.json"),
            r#"{"plugins": {"forced": {"enabled": true}, "cut": {"enabled": false}}}"#,
        );
        skill(
            &config.join("skills/plan"),
            "description: the built-in wins",
        );
        // The user's skills may be linked from anywhere.
        skill(&tmp.path().join("elsewhere"), "name: linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            tmp.path().join("elsewhere"),
            home.join(".agents/skills/linked"),
        )
        .unwrap();
        let paths = AgyPaths::new(
            &BTreeMap::from([("HOME".to_owned(), home.display().to_string())]),
            &cwd,
            Some(guide),
        );
        let all = agy(&paths);
        let names: Vec<_> = all.iter().map(|c| c.name.as_str()).collect();
        // agy's own commands first, as it lists them.
        let own: Vec<_> = AGY_COMMANDS.iter().map(|c| c.0).collect();
        assert_eq!(names[..AGY_COMMANDS.len()], own);
        assert!(all[..AGY_COMMANDS.len()].iter().all(|c| c.kind == CommandKind::Command
            && c.source == Some(CommandSource::BuiltIn)));
        assert!(names.contains(&"swarm"));
        use CommandSource::{Plugin, Project, User};
        let s = |v: &str| Some(v.to_owned());
        let plugin = |name: &str| Plugin { name: name.into() };
        let mut want = vec![
            ("agents".into(), s("~/.agents"), User),
            ("chasm".into(), s("the guide"), User),
            ("forced".into(), s("f"), plugin("forced")),
            ("global".into(), s("config"), User),
            ("mine".into(), s("the project's"), Project),
            ("on-skill".into(), s("on"), plugin("on")),
        ];
        if cfg!(unix) {
            want.insert(4, ("linked".into(), None, User));
        }
        assert_eq!(agy_listed(&paths), want);
        assert!(
            all.iter()
                .all(|c| c.kind == CommandKind::Skill || c.source == Some(CommandSource::BuiltIn))
        );
        let sources = agy_sources(&paths);
        for path in [
            cwd.join(".agents/skills"),
            config.join("skills"),
            home.join(".agents/skills"),
            config.join("config.json"),
            config.join("plugins"),
        ] {
            assert!(sources.contains(&path), "{path:?}");
        }
    }
}
