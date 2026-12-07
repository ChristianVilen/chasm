//! Codex's skills, as `skills/list` lists them. A prompt names one as
//! `$name`.

use chasm_model::{AgentCommand, CommandKind, CommandSource};
use serde_json::{Value, json};

/// The request listing the skills Codex loads in `cwd`, read again from
/// disk rather than from its cache.
pub fn list(id: &str, cwd: &str) -> Value {
    json!({
        "id": id,
        "method": "skills/list",
        "params": {"cwds": [cwd], "forceReload": true},
    })
}

/// The enabled skills of `result`, an answer to [`list`] for `cwd`: those
/// of its entry for `cwd`, or of every entry if none is.
pub fn parse(result: &Value, cwd: &str) -> Vec<AgentCommand> {
    let entries = result["data"].as_array().map_or(&[][..], Vec::as_slice);
    let matching: Vec<&Value> = match entries.iter().find(|e| e["cwd"] == cwd) {
        Some(entry) => vec![entry],
        None => entries.iter().collect(),
    };
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    matching
        .into_iter()
        .flat_map(|entry| entry["skills"].as_array().into_iter().flatten())
        .filter(|skill| skill["enabled"] != false)
        .filter_map(|skill| {
            Some(AgentCommand {
                kind: CommandKind::Skill,
                name: text(&skill["name"])?,
                description: text(&skill["shortDescription"])
                    .or_else(|| text(&skill["interface"]["shortDescription"]))
                    .or_else(|| text(&skill["description"])),
                argument_hint: None,
                source: match skill["scope"].as_str() {
                    Some("repo") => Some(CommandSource::Project),
                    Some("user") => Some(CommandSource::User),
                    Some("system") => Some(CommandSource::BuiltIn),
                    _ => None,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_skills_of_the_directory_are_listed_with_their_scope() {
        let result = json!({"data": [
            {"cwd": "/other", "skills": [{"name": "elsewhere", "enabled": true}]},
            {"cwd": "/proj", "errors": [], "skills": [
                {"name": "lint", "description": "Long text", "shortDescription": "Lint it",
                 "path": "/proj/.agents/skills/lint/SKILL.md", "scope": "repo", "enabled": true},
                {"name": "mine", "description": "My skill", "scope": "user", "enabled": true},
                {"name": "off", "description": "Disabled", "scope": "user", "enabled": false},
                {"name": "sys", "interface": {"shortDescription": "Built in"}, "scope": "system"},
            ]},
        ]});
        let listed: Vec<_> = parse(&result, "/proj")
            .into_iter()
            .map(|c| (c.kind, c.name, c.description, c.source))
            .collect();
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            listed,
            [
                (
                    CommandKind::Skill,
                    "lint".into(),
                    s("Lint it"),
                    Some(CommandSource::Project)
                ),
                (
                    CommandKind::Skill,
                    "mine".into(),
                    s("My skill"),
                    Some(CommandSource::User)
                ),
                (
                    CommandKind::Skill,
                    "sys".into(),
                    s("Built in"),
                    Some(CommandSource::BuiltIn)
                ),
            ]
        );
        assert_eq!(parse(&result, "/nowhere").len(), 5 - 1);
    }
}
