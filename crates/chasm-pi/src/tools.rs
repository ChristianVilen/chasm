//! Pi's tools as chasm renders them.

use chasm_model::{FileStat, StepKind, ToolKind};
use serde_json::Value;

/// Pi's input keys, and the key chasm's tool renderers read for each.
const INPUT_KEYS: &[(&str, &str)] = &[
    ("path", "file_path"),
    ("oldText", "old_string"),
    ("newText", "new_string"),
];

/// The tool family of Pi tool `name`: its built-in tools by name, others
/// by the names extensions commonly give theirs.
pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "bash" => ToolKind::Bash,
        "read" => ToolKind::Read,
        "edit" => ToolKind::Edit,
        "write" => ToolKind::Write,
        "find" | "ls" => ToolKind::Glob,
        "grep" => ToolKind::Grep,
        "web_search" => ToolKind::WebSearch,
        "web_fetch" | "fetch" => ToolKind::WebFetch,
        _ if name.starts_with("mcp_") || name.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

/// The kind of step a subagent's call of Pi tool `name` is, for its
/// task's tape.
pub fn step_kind(name: &str) -> StepKind {
    match name {
        "read" | "web_fetch" | "fetch" => StepKind::Read,
        "grep" | "find" | "ls" | "web_search" => StepKind::Search,
        "bash" => StepKind::Command,
        "edit" | "write" => StepKind::Edit,
        _ => StepKind::Other,
    }
}

/// Pi tool `name`'s input with its keys renamed to those chasm's renderers
/// read (`path` to `file_path`, and each of `edit`'s `edits` to
/// `old_string` and `new_string`). Other keys stay as they are, as does a
/// `path` that names a directory to search rather than a file, and a key
/// already present wins over a renamed one.
pub fn normalise_input(name: &str, raw: &Value) -> Value {
    if !matches!(name, "read" | "edit" | "write") {
        return raw.clone();
    }
    chasm_model::rename_object_keys(raw, INPUT_KEYS, &["edits"])
}

/// The lines an `edit` or `write` call's normalised input changes in its
/// file, or `None` for another tool or input without a path.
pub fn edit_stat(name: &str, input: &Value) -> Option<FileStat> {
    let path = input["file_path"].as_str().filter(|p| !p.is_empty())?;
    fn text<'a>(v: &'a Value, key: &str) -> &'a str {
        v[key].as_str().unwrap_or_default()
    }
    match name {
        "write" => {
            let added = text(input, "content").lines().count();
            Some(FileStat {
                path: path.to_owned(),
                added: u32::try_from(added).unwrap_or(u32::MAX),
                removed: 0,
            })
        }
        "edit" => {
            let edits: Vec<&Value> = match input["edits"].as_array() {
                Some(list) if !list.is_empty() => list.iter().collect(),
                _ => vec![input],
            };
            let (mut added, mut removed) = (0u32, 0u32);
            for edit in edits {
                let old = text(edit, "old_string");
                let new = text(edit, "new_string");
                if old.is_empty() && new.is_empty() {
                    continue;
                }
                removed =
                    removed.saturating_add(u32::try_from(old.lines().count()).unwrap_or(u32::MAX));
                added =
                    added.saturating_add(u32::try_from(new.lines().count()).unwrap_or(u32::MAX));
            }
            Some(FileStat {
                path: path.to_owned(),
                added,
                removed,
            })
        }
        _ => None,
    }
}

/// A short live activity label for a subagent's tool call.
pub fn activity(name: &str, input: &Value) -> Option<String> {
    let short_path = |key: &str| {
        input[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p))
    };
    match name {
        "read" => Some(match short_path("file_path") {
            Some(file) => format!("Reading {file}"),
            None => "Reading file".to_owned(),
        }),
        "edit" => Some(match short_path("file_path") {
            Some(file) => format!("Editing {file}"),
            None => "Editing file".to_owned(),
        }),
        "write" => Some(match short_path("file_path") {
            Some(file) => format!("Writing {file}"),
            None => "Writing file".to_owned(),
        }),
        "bash" => {
            let cmd = input["command"]
                .as_str()
                .map(chasm_model::one_line)
                .filter(|s| !s.is_empty());
            Some(match cmd {
                Some(cmd) => format!("Running {cmd}"),
                None => "Running command".to_owned(),
            })
        }
        "grep" | "find" | "ls" => Some(match input["pattern"].as_str().filter(|s| !s.is_empty()) {
            Some(pat) => format!("Searching {pat}"),
            None => "Searching".to_owned(),
        }),
        _ => Some(format!("Using {name}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn file_tools_name_their_file_as_chasm_renders_it() {
        assert_eq!(
            normalise_input("read", &json!({"path": "a.rs", "offset": 3})),
            json!({"file_path": "a.rs", "offset": 3})
        );
        assert_eq!(
            normalise_input(
                "edit",
                &json!({"path": "a.rs", "edits": [{"oldText": "x", "newText": "y"}]})
            ),
            json!({"file_path": "a.rs", "edits": [{"old_string": "x", "new_string": "y"}]})
        );
        // A search's path is where it looks, not a file.
        assert_eq!(
            normalise_input("grep", &json!({"pattern": "x", "path": "src"})),
            json!({"pattern": "x", "path": "src"})
        );
        assert_eq!(
            normalise_input("write", &json!({"path": "a", "file_path": "b"})),
            json!({"file_path": "b"})
        );
    }
}
