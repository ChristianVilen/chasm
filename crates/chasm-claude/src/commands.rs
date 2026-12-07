//! The commands, skills and agents a prompt can name, as Claude lists
//! them: described in its answer to `initialize`, and named in
//! `system/init` and `system/commands_changed` frames, which also tell
//! skills from commands.

use std::collections::{HashMap, HashSet};

use chasm_model::{AgentCommand, CommandKind, CommandSource};
use serde_json::Value;

/// A run's commands as Claude last described and listed them.
///
/// `initialize` describes commands and agents; the stream frames list the
/// commands in force by name, marking skills. Once a frame lists them, its
/// names decide which commands there are, in its order, each with what
/// the latest description says of it, and the described agents follow.
#[derive(Debug, Default)]
pub(crate) struct Catalog {
    described: Vec<AgentCommand>,
    listed: Option<Listed>,
    reported: Option<Vec<AgentCommand>>,
}

#[derive(Debug)]
struct Listed {
    names: Vec<String>,
    skills: HashSet<String>,
}

impl Catalog {
    /// Takes `described`, an `initialize` answer's list, and returns the
    /// commands if they changed.
    pub fn described(&mut self, described: Vec<AgentCommand>) -> Option<Vec<AgentCommand>> {
        self.described = described;
        self.report()
    }

    /// Takes a `system` frame, and returns the commands if it changed
    /// them: `init` and `commands_changed` name the commands in force in
    /// `slash_commands` and the skills among them in `skills`; a
    /// `commands_changed` may instead describe them, as `initialize` does,
    /// in `commands`.
    pub fn frame(&mut self, frame: &Value) -> Option<Vec<AgentCommand>> {
        if let Some(listed) = frame["slash_commands"].as_array() {
            self.listed = Some(Listed {
                names: names(listed),
                skills: names(frame["skills"].as_array().map_or(&[][..], |s| s))
                    .into_iter()
                    .collect(),
            });
        } else if frame["subtype"] == "commands_changed"
            && let Some(commands) = initialize_commands(&serde_json::json!({
                "commands": frame["commands"].as_array()?,
            }))
        {
            let names: Vec<String> = commands.iter().map(|c| c.name.clone()).collect();
            // A name not listed as a command before is a skill: Claude adds
            // skills as they load.
            if let Some(listed) = &mut self.listed {
                let was_command: HashSet<&String> = (listed.names.iter())
                    .filter(|n| !listed.skills.contains(*n))
                    .collect();
                listed.skills = (names.iter())
                    .filter(|n| !was_command.contains(n))
                    .cloned()
                    .collect();
                listed.names = names;
            }
            let agents = self
                .described
                .drain(..)
                .filter(|c| c.kind == CommandKind::Agent);
            self.described = commands
                .into_iter()
                .chain(agents.collect::<Vec<_>>())
                .collect();
        } else {
            return None;
        }
        self.report()
    }

    /// The commands, if they differ from those last reported.
    fn report(&mut self) -> Option<Vec<AgentCommand>> {
        let commands = self.commands();
        if self.reported.as_ref() == Some(&commands) {
            return None;
        }
        self.reported = Some(commands.clone());
        Some(commands)
    }

    fn commands(&self) -> Vec<AgentCommand> {
        let Some(listed) = &self.listed else {
            return self.described.clone();
        };
        let by_name: HashMap<&str, &AgentCommand> = (self.described.iter())
            .filter(|c| c.kind != CommandKind::Agent)
            .map(|c| (c.name.as_str(), c))
            .collect();
        let rows = listed.names.iter().map(|name| {
            let mut row = match by_name.get(name.as_str()) {
                Some(described) => (*described).clone(),
                // The stream names a claude.ai skill `anthropic-skills:x`
                // where `initialize` describes `x`, which Claude takes too.
                None => match name.strip_prefix(SYNCED_SKILL).filter(|bare| {
                    by_name.contains_key(bare) && !listed.names.iter().any(|n| n == bare)
                }) {
                    Some(bare) => (*by_name[bare]).clone(),
                    None => AgentCommand {
                        kind: CommandKind::Command,
                        name: name.clone(),
                        description: None,
                        argument_hint: None,
                        source: None,
                    },
                },
            };
            row.kind = match listed.skills.contains(name) {
                true => CommandKind::Skill,
                false => CommandKind::Command,
            };
            // A skill named like a built-in is the user's.
            if row.kind == CommandKind::Skill && row.source == Some(CommandSource::BuiltIn) {
                row.source = None;
            }
            row
        });
        let agents = self
            .described
            .iter()
            .filter(|c| c.kind == CommandKind::Agent);
        rows.chain(agents.cloned()).collect()
    }
}

/// How the stream names a skill synced from claude.ai.
const SYNCED_SKILL: &str = "anthropic-skills:";

/// The names in `list`, each once, in order: non-empty strings without
/// whitespace.
fn names(list: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    list.iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.contains(char::is_whitespace))
        .filter(|n| seen.insert(*n))
        .map(str::to_owned)
        .collect()
}

/// The commands, skills and agents an `initialize` answer lists; `None`
/// for an answer that lists neither.
pub fn initialize_commands(answer: &Value) -> Option<Vec<AgentCommand>> {
    if !answer["commands"].is_array() && !answer["agents"].is_array() {
        return None;
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let list = |key: &str, kind: CommandKind| {
        answer[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(move |c| {
                let name = text(&c["name"])?;
                let (description, source) = match kind {
                    CommandKind::Command | CommandKind::Skill => provenance(
                        &name,
                        text(&c["description"]),
                        c["builtin"].as_bool() == Some(true),
                    ),
                    CommandKind::Agent => (text(&c["description"]), None),
                };
                Some(AgentCommand {
                    kind,
                    name,
                    description,
                    argument_hint: text(&c["argumentHint"]),
                    source,
                })
            })
    };
    Some(
        list("commands", CommandKind::Command)
            .chain(list("agents", CommandKind::Agent))
            .collect(),
    )
}

/// Where command `name` is defined, from how Claude marks it, and its
/// description without the mark: built-ins say so, the user's, the
/// project's and those synced from claude.ai end in `(user)`, `(project)`
/// or `(claude.ai sync)`, and a plugin's are named `plugin:name` and start
/// with `(plugin)`.
fn provenance(
    name: &str,
    description: Option<String>,
    builtin: bool,
) -> (Option<String>, Option<CommandSource>) {
    if builtin {
        return (description, Some(CommandSource::BuiltIn));
    }
    let Some(text) = description else {
        return (None, None);
    };
    let tidy = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    for (mark, source) in [
        ("(user)", CommandSource::User),
        ("(project)", CommandSource::Project),
        ("(claude.ai sync)", CommandSource::Synced),
    ] {
        // The mark follows the description, or is all of it.
        if let Some(rest) = text.strip_suffix(mark)
            && (rest.is_empty() || rest.ends_with(' '))
        {
            return (tidy(rest), Some(source));
        }
    }
    if let Some((plugin, _)) = name.split_once(':')
        && let Some(rest) = text.strip_prefix(&format!("({plugin})"))
    {
        let source = CommandSource::Plugin {
            name: plugin.to_owned(),
        };
        return (tidy(rest), Some(source));
    }
    (Some(text), None)
}
