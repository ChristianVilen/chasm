//! agy's quirks over ACP.

use chasm_acp::wire::RpcError;
use chasm_acp::{Dialect, acp_tool_kind};
use chasm_model::{AgentInfo, ItemBody, Question, StepKind, ToolKind};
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

/// The model a subagent is started on to run on its parent's.
const INHERIT: &str = "inherit";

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
    ("Pattern", "pattern"),
    // The directory a listing or search looks in.
    ("DirectoryPath", "path"),
    ("SearchPath", "path"),
    ("SearchDirectory", "path"),
    ("Url", "url"),
    // `edit_file`'s replacement, alone or each of several in `Edits`.
    ("Target", "old_string"),
    ("Replacement", "new_string"),
    ("TargetContent", "old_string"),
    ("ReplacementContent", "new_string"),
    ("Edits", "edits"),
    ("ReplacementChunks", "edits"),
    ("CodeContent", "content"),
];

impl Dialect for Agy {
    fn models(&self, models: &Value) -> Vec<chasm_model::ModelOption> {
        crate::models::from_acp(&models["availableModels"])
    }

    fn check_initialize(&self, result: &Value) -> Result<(), String> {
        gate::check(result).map_err(|e| e.to_string())
    }

    fn appends_system_prompt(&self, result: &Value) -> bool {
        crate::launch::appends_system_prompt(result)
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
        let input = raw.map_or(Value::Null, |raw| tool_input(name, raw));
        if name == "invoke_subagent" {
            let text = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| input[k].as_str().filter(|t| !t.trim().is_empty()))
                    .map(str::to_owned)
            };
            // agy 1.5 starts a subagent and completes the call at once,
            // with nothing to say; the subagent reports back by message.
            let detached =
                call["status"] == "completed" && chasm_acp::update_output(call).trim().is_empty();
            return ItemBody::Subagent {
                task: None,
                description: text(&["Role", "Description", "description", "TaskName"])
                    .or_else(|| call["title"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
                prompt: text(&["Prompt", "prompt", "Task", "task"]).unwrap_or_default(),
                result: None,
                ended_ms: None,
                agent: AgentInfo {
                    // `inherit` is what the agent chose, not a model.
                    model: text(&["Model"]).filter(|m| m != INHERIT),
                    // A built-in type (`research`) or one `define_subagent`
                    // named.
                    agent_type: text(&["TypeName"]),
                    call: call["toolCallId"].as_str().map(str::to_owned),
                    detached,
                    ..AgentInfo::default()
                },
            };
        }
        let tool = tool_kind(name, call["kind"].as_str());
        ItemBody::ToolCall {
            tool,
            name: tool_name(name).unwrap_or(name).to_owned(),
            input,
            result: None,
            ended_ms: None,
            live_tail: None,
            waited_ms: 0,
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

    fn answers(&self, questions: &[Question], content: &Value) -> Vec<String> {
        form::answers(questions, content)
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
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => ToolKind::Edit,
        "write_file" | "write_to_file" => ToolKind::Write,
        "find_by_name" | "list_dir" => ToolKind::Glob,
        "grep_search" => ToolKind::Grep,
        "search_web" => ToolKind::WebSearch,
        "read_url_content" => ToolKind::WebFetch,
        _ if name.starts_with("mcp_") => ToolKind::Mcp,
        _ => kind.map_or(ToolKind::Other, acp_tool_kind),
    }
}

/// The name chasm shows agy tool `name` by: that of Claude's tool of the
/// same family, so a call reads the same whichever agent made it. `None`
/// for a tool with no counterpart, which keeps agy's name.
pub fn tool_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "run_command" => "Bash",
        "read_file" | "view_file" => "Read",
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => "Edit",
        "write_file" | "write_to_file" => "Write",
        "find_by_name" => "Glob",
        "list_dir" => "List",
        "grep_search" => "Grep",
        "search_web" => "WebSearch",
        "read_url_content" => "WebFetch",
        _ => return None,
    })
}

/// The kind of step a subagent's call of agy tool `name` is, for its
/// task's tape.
pub fn step_kind(name: &str) -> StepKind {
    match tool_name(name).unwrap_or(name) {
        "Read" | "WebFetch" => StepKind::Read,
        "Glob" | "List" | "Grep" | "WebSearch" => StepKind::Search,
        "Bash" => StepKind::Command,
        "Edit" | "Write" => StepKind::Edit,
        _ => StepKind::Other,
    }
}

/// agy tool `name`'s input as chasm's renderers read it: its keys renamed
/// to the shared field names, a search's `Query` as its `pattern`, and a
/// read's `StartLine` and `EndLine`, inclusive and from 1, as Claude's
/// `offset` and `limit`.
pub fn tool_input(name: &str, raw: &Value) -> Value {
    let mut input = normalise_input(raw);
    let Some(obj) = input.as_object_mut() else {
        return input;
    };
    match name {
        "grep_search" if !obj.contains_key("pattern") => {
            if let Some(query) = obj.remove("query") {
                obj.insert("pattern".to_owned(), query);
            }
        }
        "read_file" | "view_file" if !obj.contains_key("offset") && !obj.contains_key("limit") => {
            let line = |obj: &mut Map<String, Value>, key: &str| {
                let n = obj.get(key).and_then(Value::as_u64).filter(|n| *n > 0);
                if n.is_some() {
                    obj.remove(key);
                }
                n
            };
            let start = line(obj, "StartLine");
            let end = line(obj, "EndLine");
            if let Some(start) = start.filter(|s| *s > 1 || end.is_some()) {
                obj.insert("offset".to_owned(), start.into());
            }
            if let Some(end) = end.filter(|e| *e >= start.unwrap_or(1)) {
                obj.insert("limit".to_owned(), (end - start.unwrap_or(1) + 1).into());
            }
        }
        _ => {}
    }
    input
}

/// agy's tool input with its keys renamed to those chasm's renderers read
/// (`CommandLine` to `command`, `Path` to `file_path`, …). Other keys stay
/// as they are, and a key already present wins over a renamed one. Each
/// of `edit_file`'s `Edits` is renamed the same way.
fn normalise_input(raw: &Value) -> Value {
    chasm_model::rename_object_keys(raw, INPUT_KEYS, &["Edits", "ReplacementChunks"])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The `initialize` result in a recording or scenario of agy.
    fn initialize_result(path: &str) -> Value {
        let script =
            std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        script
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|l| l["dir"] == "out" && l["msg"]["result"]["agentInfo"].is_object())
            .unwrap()["msg"]["result"]
            .take()
    }

    #[test]
    fn a_tool_kind_follows_the_tool_family() {
        for name in [
            "edit_file",
            "replace_file_content",
            "multi_replace_file_content",
        ] {
            assert_eq!(tool_kind(name, None), ToolKind::Edit, "{name}");
        }
        for name in ["write_file", "write_to_file"] {
            assert_eq!(tool_kind(name, None), ToolKind::Write, "{name}");
        }
        for name in ["find_by_name", "list_dir"] {
            assert_eq!(tool_kind(name, None), ToolKind::Glob, "{name}");
        }
        assert_eq!(tool_kind("mcp_server_tool", None), ToolKind::Mcp);
    }

    #[test]
    fn a_step_kind_follows_the_tool_family() {
        assert_eq!(step_kind("view_file"), StepKind::Read);
        assert_eq!(step_kind("read_url_content"), StepKind::Read);
        assert_eq!(step_kind("grep_search"), StepKind::Search);
        assert_eq!(step_kind("find_by_name"), StepKind::Search);
        assert_eq!(step_kind("list_dir"), StepKind::Search);
        assert_eq!(step_kind("run_command"), StepKind::Command);
        assert_eq!(step_kind("replace_file_content"), StepKind::Edit);
        assert_eq!(step_kind("write_to_file"), StepKind::Edit);
        assert_eq!(step_kind("send_message"), StepKind::Other);
    }

    #[test]
    fn agy_appends_to_its_system_prompt_when_initialize_says_so() {
        let recorded = initialize_result("fixtures/resume-1.ndjson");
        assert!(Agy.appends_system_prompt(&recorded));
        let without = initialize_result("scenarios/simple-turn.ndjson");
        assert!(!Agy.appends_system_prompt(&without));
    }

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
        assert_eq!(
            normalise_input(&json!({"TargetFile": "/w/a",
                "ReplacementChunks": [{"TargetContent": "x", "ReplacementContent": "y"}]})),
            json!({"file_path": "/w/a", "edits": [{"old_string": "x", "new_string": "y"}]})
        );
        assert_eq!(
            normalise_input(&json!({"TargetFile": "/w/a", "CodeContent": "one"})),
            json!({"file_path": "/w/a", "content": "one"})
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
                name: "Write".into(),
                input: json!({"file_path": "/w/note.txt", "content": "one"}),
                result: None,
                ended_ms: None,
                live_tail: None,
                waited_ms: 0,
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
                agent: AgentInfo {
                    call: Some("c".into()),
                    ..AgentInfo::default()
                },
            }
        );
    }

    fn subagent(call: Value) -> (String, AgentInfo) {
        match Agy.tool(&call) {
            ItemBody::Subagent {
                description, agent, ..
            } => (description, agent),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_subagent_is_its_role_and_detached_once_its_launch_completes_with_nothing() {
        let args = json!({"Model": "inherit", "Prompt": "review it", "Role": "Code Reviewer",
            "TypeName": "self"});
        let call = |status: &str| {
            json!({"toolCallId": "call_8", "name": "invoke_subagent", "status": status,
                "title": "Run invoke_subagent", "rawInput": args})
        };
        let (role, running) = subagent(call("in_progress"));
        assert_eq!(role, "Code Reviewer");
        assert_eq!(
            running,
            AgentInfo {
                call: Some("call_8".into()),
                agent_type: Some("self".into()),
                ..AgentInfo::default()
            }
        );
        assert!(subagent(call("completed")).1.detached);
        // A launch that failed, or a subagent whose call returned its
        // report, isn't detached.
        assert!(!subagent(call("failed")).1.detached);
        let mut reported = call("completed");
        reported["content"] =
            json!([{"type": "content", "content": {"type": "text", "text": "Found it."}}]);
        assert!(!subagent(reported).1.detached);
        // A named model is the subagent's own.
        let named = json!({"toolCallId": "c", "name": "invoke_subagent",
            "rawInput": {"Model": "gemini-4-neon-high", "Prompt": "p", "Description": "Look"}});
        let (description, agent) = subagent(named);
        assert_eq!(description, "Look");
        assert_eq!(agent.model.as_deref(), Some("gemini-4-neon-high"));
    }

    fn input(name: &str, args: Value) -> (String, Value) {
        let call = json!({"toolCallId": "c", "name": name, "rawInput": args});
        match Agy.tool(&call) {
            ItemBody::ToolCall { name, input, .. } => (name, input),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn known_tools_take_claude_s_names_and_keys() {
        for (agy, shown) in [
            ("run_command", "Bash"),
            ("read_file", "Read"),
            ("view_file", "Read"),
            ("edit_file", "Edit"),
            ("write_file", "Write"),
            ("grep_search", "Grep"),
            ("find_by_name", "Glob"),
            ("list_dir", "List"),
            ("search_web", "WebSearch"),
            ("read_url_content", "WebFetch"),
            ("update_steps", "update_steps"),
            ("mcp_github_list_issues", "mcp_github_list_issues"),
        ] {
            assert_eq!(input(agy, json!({})).0, shown, "{agy}");
        }
        assert_eq!(
            input(
                "grep_search",
                json!({"Query": "fn main", "SearchPath": "/w/src"})
            )
            .1,
            json!({"pattern": "fn main", "path": "/w/src"})
        );
        assert_eq!(
            input("list_dir", json!({"DirectoryPath": "/w/src"})).1,
            json!({"path": "/w/src"})
        );
        assert_eq!(
            input(
                "find_by_name",
                json!({"Pattern": "*.rs", "SearchDirectory": "/w"})
            )
            .1,
            json!({"pattern": "*.rs", "path": "/w"})
        );
    }

    #[test]
    fn a_read_s_lines_are_its_offset_and_limit() {
        let read = |args: Value| input("read_file", args).1;
        assert_eq!(
            read(json!({"Path": "/w/a.rs", "StartLine": 801, "EndLine": 1200})),
            json!({"file_path": "/w/a.rs", "offset": 801, "limit": 400})
        );
        assert_eq!(
            read(json!({"Path": "/w/a.rs", "StartLine": 801})),
            json!({"file_path": "/w/a.rs", "offset": 801})
        );
        assert_eq!(
            read(json!({"Path": "/w/a.rs", "EndLine": 40})),
            json!({"file_path": "/w/a.rs", "limit": 40})
        );
        // From the first line on is the whole file.
        assert_eq!(
            read(json!({"Path": "/w/a.rs", "StartLine": 1})),
            json!({"file_path": "/w/a.rs"})
        );
        assert_eq!(
            input(
                "view_file",
                json!({"AbsolutePath": "/w/a.rs", "StartLine": 5, "EndLine": 5})
            )
            .1,
            json!({"file_path": "/w/a.rs", "offset": 5, "limit": 1})
        );
    }

    #[test]
    fn failures_read_as_agy_reports_them() {
        let e = |code, message: &str| RpcError {
            code,
            message: message.into(),
            data: None,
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
