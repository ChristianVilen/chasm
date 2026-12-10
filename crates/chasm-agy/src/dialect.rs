//! agy's quirks over ACP.

use chasm_acp::wire::RpcError;
use chasm_acp::{Dialect, acp_tool_kind};
use chasm_model::{ItemBody, Question, ToolKind};
use serde_json::{Map, Value};

use crate::{form, gate};

/// agy's [`Dialect`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Agy;

/// What agy's `session/new` and `session/prompt` answer with its account
/// signed out.
const SIGNED_OUT: i64 = -32000;

/// The assistant text agy writes for a model reply it couldn't use; agy
/// may retry after it.
const INVALID_OUTPUT: &str = "⚠ Model produced invalid output.";

/// agy's input keys, and the key chasm's tool renderers read for each.
const INPUT_KEYS: &[(&str, &str)] = &[
    ("CommandLine", "command"),
    ("commandLine", "command"),
    ("command_line", "command"),
    ("Cwd", "cwd"),
    ("WorkingDirectory", "cwd"),
    ("working_directory", "cwd"),
    ("Path", "file_path"),
    ("AbsolutePath", "file_path"),
    ("TargetFile", "file_path"),
    ("Content", "content"),
    ("Query", "query"),
    ("Url", "url"),
    // `edit_file`'s replacement, alone or each of several in `Edits`.
    ("Target", "old_string"),
    ("Replacement", "new_string"),
    ("Edits", "edits"),
];

impl Dialect for Agy {
    fn models(&self, models: &Value) -> Vec<chasm_model::ModelOption> {
        crate::models::from_acp(&models["availableModels"])
    }

    fn check_initialize(&self, result: &Value) -> Result<(), String> {
        gate::check(result).map_err(|e| e.to_string())
    }

    fn signed_out(&self, error: &RpcError) -> bool {
        error.code == SIGNED_OUT
    }

    fn error_message(&self, method: &str, error: &RpcError) -> String {
        match (method, error.code) {
            (_, SIGNED_OUT) => "agy is signed out — run `agy` once to log in".to_owned(),
            ("session/resume", _) => format!("agy can't resume this session: {}", error.message),
            _ => error.message.clone(),
        }
    }

    fn tool(&self, call: &Value) -> ItemBody {
        let name = call["name"]
            .as_str()
            .or_else(|| call["title"].as_str())
            .unwrap_or("tool");
        let raw = ["rawInput", "args"]
            .iter()
            .find_map(|k| call.get(k).filter(|v| !v.is_null()));
        let input = raw.map_or(Value::Null, normalise_input);
        if name == "invoke_subagent" {
            let text = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| input[k].as_str())
                    .map(str::to_owned)
            };
            return ItemBody::Subagent {
                task: None,
                description: text(&["Description", "description", "TaskName"])
                    .or_else(|| call["title"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
                prompt: text(&["Prompt", "prompt", "Task", "task"]).unwrap_or_default(),
                result: None,
                ended_ms: None,
                agent: Default::default(),
            };
        }
        ItemBody::ToolCall {
            tool: tool_kind(name, call["kind"].as_str()),
            name: name.to_owned(),
            input,
            result: None,
            ended_ms: None,
            live_tail: None,
        }
    }

    fn always_warning(&self, option: &Value) -> Option<String> {
        let warning = &option["_meta"]["agy.security.warning"];
        warning
            .as_str()
            .or_else(|| warning["message"].as_str())
            .map(str::to_owned)
    }

    fn questions(&self, params: &Value) -> Option<Vec<Question>> {
        form::questions(params)
    }

    /// A message that is agy's own notice, not one quoting it.
    fn turn_failure(&self, text: &str) -> Option<String> {
        let text = text.trim();
        text.starts_with(INVALID_OUTPUT).then(|| text.to_owned())
    }
}

/// The tool family of agy tool `name`, or of its ACP `kind` for a tool
/// chasm doesn't know by name.
pub fn tool_kind(name: &str, kind: Option<&str>) -> ToolKind {
    match name {
        "run_command" => ToolKind::Bash,
        "read_file" | "view_file" => ToolKind::Read,
        "edit_file" => ToolKind::Edit,
        "write_file" => ToolKind::Write,
        "list_dir" => ToolKind::Glob,
        "grep_search" => ToolKind::Grep,
        "search_web" => ToolKind::WebSearch,
        "read_url_content" => ToolKind::WebFetch,
        _ if name.starts_with("mcp_") => ToolKind::Mcp,
        _ => kind.map_or(ToolKind::Other, acp_tool_kind),
    }
}

/// agy's tool input with its keys renamed to those chasm's renderers read
/// (`CommandLine` to `command`, `Path` to `file_path`, …). Other keys stay
/// as they are, and a key already present wins over a renamed one. Each
/// of `edit_file`'s `Edits` is renamed the same way.
pub fn normalise_input(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return raw.clone();
    };
    let mut input = Map::new();
    for (key, value) in obj {
        let renamed = INPUT_KEYS
            .iter()
            .find(|(from, _)| from == key)
            .map_or(key.as_str(), |(_, to)| to);
        if renamed != key && obj.contains_key(renamed) {
            continue;
        }
        let value = match (key.as_str(), value) {
            ("Edits", Value::Array(edits)) => edits.iter().map(normalise_input).collect(),
            _ => value.clone(),
        };
        input.insert(renamed.to_owned(), value);
    }
    Value::Object(input)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn tools_are_known_by_name_before_their_acp_kind() {
        for (name, kind, expected) in [
            ("run_command", "execute", ToolKind::Bash),
            ("read_file", "read", ToolKind::Read),
            ("view_file", "read", ToolKind::Read),
            ("edit_file", "edit", ToolKind::Edit),
            // Recorded with kind `edit`.
            ("write_file", "edit", ToolKind::Write),
            ("list_dir", "read", ToolKind::Glob),
            ("grep_search", "search", ToolKind::Grep),
            ("search_web", "search", ToolKind::WebSearch),
            ("read_url_content", "fetch", ToolKind::WebFetch),
            ("mcp_github_list_issues", "other", ToolKind::Mcp),
            ("ask_question", "other", ToolKind::Other),
            ("new_tool", "execute", ToolKind::Bash),
            ("new_tool", "delete", ToolKind::Edit),
            ("new_tool", "move", ToolKind::Edit),
            ("new_tool", "fetch", ToolKind::WebFetch),
            ("new_tool", "think", ToolKind::Other),
        ] {
            assert_eq!(tool_kind(name, Some(kind)), expected, "{name} {kind}");
        }
    }

    #[test]
    fn input_keys_are_the_ones_chasm_renders() {
        assert_eq!(
            normalise_input(&json!({"CommandLine": "ls", "Cwd": "/w", "WaitMsBeforeAsync": 5000})),
            json!({"command": "ls", "cwd": "/w", "WaitMsBeforeAsync": 5000})
        );
        assert_eq!(
            normalise_input(&json!({"command_line": "ls", "WorkingDirectory": "/w"})),
            json!({"command": "ls", "cwd": "/w"})
        );
        assert_eq!(
            normalise_input(&json!({"Path": "/w/a", "Content": "x", "Overwrite": true})),
            json!({"file_path": "/w/a", "content": "x", "Overwrite": true})
        );
        // A canonical key the agent sent itself wins.
        assert_eq!(
            normalise_input(&json!({"Path": "/w/a", "file_path": "/w/b"})),
            json!({"file_path": "/w/b"})
        );
        assert_eq!(
            normalise_input(&json!({"Path": "/w/a", "Target": "x", "Replacement": "y"})),
            json!({"file_path": "/w/a", "old_string": "x", "new_string": "y"})
        );
        assert_eq!(
            normalise_input(&json!({"Path": "/w/a",
                "Edits": [{"Target": "x", "Replacement": "y"}]})),
            json!({"file_path": "/w/a", "edits": [{"old_string": "x", "new_string": "y"}]})
        );
        assert_eq!(normalise_input(&json!("x")), json!("x"));
    }

    #[test]
    fn tool_calls_take_agys_name_and_input() {
        let call = json!({"toolCallId": "c", "name": "write_file", "kind": "edit",
            "title": "File note.txt", "rawInput": {"Path": "/w/note.txt", "Content": "one"}});
        assert_eq!(
            Agy.tool(&call),
            ItemBody::ToolCall {
                tool: ToolKind::Write,
                name: "write_file".into(),
                input: json!({"file_path": "/w/note.txt", "content": "one"}),
                result: None,
                ended_ms: None,
                live_tail: None,
            }
        );
        let subagent = json!({"toolCallId": "c", "name": "invoke_subagent", "title": "Research",
            "args": {"Prompt": "find the bug"}});
        assert_eq!(
            Agy.tool(&subagent),
            ItemBody::Subagent {
                task: None,
                description: "Research".into(),
                prompt: "find the bug".into(),
                result: None,
                ended_ms: None,
                agent: Default::default(),
            }
        );
    }

    #[test]
    fn failures_read_as_agy_reports_them() {
        let e = |code, message: &str| RpcError {
            code,
            message: message.into(),
        };
        assert_eq!(
            Agy.error_message("session/new", &e(-32000, "Authentication required")),
            "agy is signed out — run `agy` once to log in"
        );
        assert_eq!(
            Agy.error_message("session/resume", &e(-32603, "Failed to read session x")),
            "agy can't resume this session: Failed to read session x"
        );
        assert_eq!(
            Agy.error_message("session/prompt", &e(-32002, "Session not found: x")),
            "Session not found: x"
        );
        assert_eq!(
            Agy.turn_failure("\n⚠ Model produced invalid output.\n"),
            Some(INVALID_OUTPUT.into())
        );
        assert_eq!(Agy.turn_failure("All done."), None);
        assert_eq!(
            Agy.turn_failure("agy says `⚠ Model produced invalid output.` when it retries."),
            None
        );
        let warned = json!({"optionId": "a", "kind": "allow_always",
            "_meta": {"agy.security.warning": "Allows any command"}});
        assert_eq!(
            Agy.always_warning(&warned),
            Some("Allows any command".into())
        );
    }
}
