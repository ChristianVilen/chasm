//! OpenCode 2.x over ACP. Model IDs and effort variants belong to a session.
use chasm_acp::{Dialect, Route, acp_tool_kind, wire::RpcError};
use chasm_model::{
    AgentInfo, CanonicalEvent as Event, ItemBody, ItemId, ModelOption, Question, QuestionOption,
    RunTracker, TaskId, ToolKind, ToolOutcome, ToolResult,
};
use serde_json::{Map, Value, json};

#[cfg(test)]
mod tests;

mod live;
pub use live::capabilities;

#[derive(Default)]
pub struct OpenCode(live::Live);

/// Whether OpenCode accepts this session ID for resume.
pub fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id
            .strip_prefix("ses_")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn running_shell(meta: &Value) -> Option<&str> {
    meta["shellID"]
        .as_str()
        .filter(|id| !id.is_empty() && meta["status"] == "running")
}

const DENIED: &str = "The user declined this tool call";

/// The denial receipt survives in the preview of live, replayed and imported calls.
pub fn permission_denied(result: &ToolResult) -> bool {
    result.outcome == ToolOutcome::Error && result.exit_code.is_none() && result.preview == DENIED
}

fn patch_paths(patch: &str) -> Vec<&str> {
    let mut lines = patch.lines();
    if lines.next() != Some("*** Begin Patch") {
        return Vec::new();
    }
    let mut paths = Vec::new();
    for line in lines.take_while(|line| *line != "*** End Patch") {
        if let Some(path) = [
            "*** Add File: ",
            "*** Delete File: ",
            "*** Update File: ",
            "*** Move to: ",
        ]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .filter(|path| !path.trim().is_empty() && !path.contains(char::is_control))
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

/// Normalize the native fields used by live and historical tool cards.
pub fn tool_fields(name: &str, mut input: Value, meta: &Value) -> (ToolKind, Value) {
    let tool = match name {
        "shell" | "bash" => ToolKind::Bash,
        "read" => ToolKind::Read,
        "write" => ToolKind::Write,
        "edit" | "patch" | "apply_patch" => ToolKind::Edit,
        "glob" => ToolKind::Glob,
        "grep" => ToolKind::Grep,
        "websearch" => ToolKind::WebSearch,
        "webfetch" => ToolKind::WebFetch,
        "skill" => ToolKind::Skill,
        _ => ToolKind::Other,
    };
    if let Some(obj) = input.as_object_mut() {
        // Foreground commands can time out into the background. The
        // receipt, not the requested timeout, tells what happened.
        if tool == ToolKind::Bash
            && let Some(shell) = running_shell(meta)
        {
            obj.insert("background".into(), json!(true));
            obj.insert("shellID".into(), json!(shell));
        }
        for (from, to) in [
            ("filePath", "file_path"),
            ("oldString", "old_string"),
            ("newString", "new_string"),
        ] {
            if let Some(v) = obj.remove(from) {
                obj.insert(to.into(), v);
            }
        }
        if matches!(tool, ToolKind::Read | ToolKind::Edit | ToolKind::Write)
            && !obj.contains_key("file_path")
        {
            if let Some(path) = obj.get("path").and_then(Value::as_str) {
                obj.insert("file_path".into(), json!(path));
            } else if tool == ToolKind::Edit
                && let Some(patch) = obj.get("patchText").and_then(Value::as_str)
            {
                let paths = patch_paths(patch);
                let (key, value) = match paths.as_slice() {
                    [] => return (tool, input),
                    [path] => ("file_path", json!(path)),
                    _ => ("file_paths", json!(paths)),
                };
                obj.insert(key.into(), value);
            }
        }
    }
    (tool, input)
}

fn supported(version: &str) -> bool {
    let Some(core) = version.split(['-', '+']).next() else {
        return false;
    };
    let mut parts = core.split('.');
    parts.next() == Some("2")
        && parts.next().is_some_and(|s| s.parse::<u32>().is_ok())
        && parts.next().is_some_and(|s| s.parse::<u32>().is_ok())
        && parts.next().is_none()
}

impl Dialect for OpenCode {
    fn negotiated(&mut self, client: &Value, result: &Value) {
        self.0.children_enabled = client["_meta"][live::CHILDREN] == true
            && result["agentCapabilities"]["_meta"][live::CHILDREN] == true;
    }

    fn unbounded_wakes(&self) -> bool {
        true
    }

    fn notification(
        &mut self,
        run: &RunTracker,
        method: &str,
        params: &Value,
        at_ms: i64,
        out: &mut Vec<Event>,
    ) -> Route {
        self.0.notification(run, method, params, at_ms, out)
    }

    fn request_scope(&self, run: &RunTracker, params: &Value) -> Option<chasm_model::ScopeId> {
        self.0.request_scope(run, params)
    }

    fn background_shell(&self, call: &Value) -> bool {
        matches!(call["name"].as_str(), Some("shell" | "bash"))
            && running_shell(&call["rawOutput"]["metadata"]).is_some()
    }

    fn permission_denied(&self, call: &Value) -> bool {
        call["status"] == "failed" && call["rawOutput"]["error"] == DENIED
    }

    fn exit_code(&self, call: &Value) -> Option<i32> {
        if !matches!(call["name"].as_str(), Some("shell" | "bash"))
            || call["rawOutput"]["metadata"]["status"] != "completed"
        {
            return None;
        }
        i32::try_from(call["rawOutput"]["metadata"]["exit"].as_i64()?).ok()
    }

    fn background_launch(
        &mut self,
        run: chasm_model::RunSeq,
        call: &Value,
        id: &ItemId,
        parent: Option<&TaskId>,
        out: &mut Vec<Event>,
    ) -> Option<TaskId> {
        self.0.launch(run, call, id, parent, out)
    }

    fn prompt_finished(
        &mut self,
        result: Result<&Value, &RpcError>,
        at_ms: i64,
        out: &mut Vec<Event>,
    ) {
        self.0.prompt_finished(result, at_ms, out);
    }

    fn check_initialize(&self, result: &Value) -> Result<(), String> {
        let version = result["agentInfo"]["version"].as_str().unwrap_or("unknown");
        if result["protocolVersion"] != chasm_acp::wire::PROTOCOL_VERSION
            || result["agentInfo"]["name"] != "OpenCode"
            || !supported(version)
        {
            return Err(format!(
                "Expected OpenCode 2.x with ACP v1, got {} {version} with ACP {}. Install OpenCode 2.x or set CHASM_OPENCODE_BIN.",
                result["agentInfo"]["name"], result["protocolVersion"]
            ));
        }
        let caps = &result["agentCapabilities"];
        for key in ["resume", "fork"] {
            if !caps["sessionCapabilities"][key].is_object() {
                return Err(format!(
                    "OpenCode {version} lacks session/{key}. Update OpenCode."
                ));
            }
        }
        if caps["promptCapabilities"]["image"] != true
            || result["_meta"]["steering"]["supported"] != true
        {
            return Err(format!(
                "OpenCode {version} needs image and steering support. Update OpenCode."
            ));
        }
        Ok(())
    }

    fn error_message(&self, method: &str, error: &RpcError) -> String {
        if error.code == -32000 || error.data.as_ref().is_some_and(|d| d["status"] == 401) {
            return format!(
                "{} — run `opencode auth login` in a terminal",
                error.message
            );
        }
        if method == "session/set_config_option" {
            return format!(
                "OpenCode rejected a setting: {}. Check the selected model, mode and effort before continuing.",
                error.message
            );
        }
        if let Some(data) = &error.data
            && let Some(kind) = data["errorName"]
                .as_str()
                .filter(|s| s.starts_with("provider."))
        {
            let message = error
                .message
                .strip_prefix("Internal error: ")
                .unwrap_or(&error.message);
            return format!("OpenCode {kind}: {message}");
        }
        format!("OpenCode {method}: {}", error.message)
    }

    fn config_models(&self, options: &Value) -> Vec<ModelOption> {
        models(options)
    }

    fn effort_id(&self) -> &'static str {
        "effort"
    }

    fn mode<'a>(&self, mode: &'a str) -> &'a str {
        if mode == "build" { "default" } else { mode }
    }

    fn tool(&self, call: &Value) -> ItemBody {
        let name = call["name"]
            .as_str()
            .or_else(|| call["title"].as_str())
            .unwrap_or("tool");
        if self.0.children_enabled && name == "subagent" {
            let input = &call["rawInput"];
            return ItemBody::Subagent {
                task: None,
                description: input["description"]
                    .as_str()
                    .unwrap_or("Subagent")
                    .to_owned(),
                prompt: input["prompt"].as_str().unwrap_or_default().to_owned(),
                result: None,
                ended_ms: None,
                agent: AgentInfo {
                    agent_type: input["agent"].as_str().map(str::to_owned),
                    ..AgentInfo::default()
                },
            };
        }
        let (mut tool, input) = tool_fields(
            name,
            call["rawInput"].clone(),
            &call["rawOutput"]["metadata"],
        );
        // Code mode can invoke multiple tools. Keep its actual input visible.
        if tool == ToolKind::Other && name != "execute" {
            tool = call["kind"].as_str().map_or(ToolKind::Other, acp_tool_kind);
        }
        ItemBody::ToolCall {
            tool,
            name: name.into(),
            input,
            result: None,
            ended_ms: None,
            live_tail: None,
            waited_ms: 0,
        }
    }

    fn questions(&self, params: &Value) -> Option<Vec<Question>> {
        if params["mode"] != "form" {
            return None;
        }
        let props = params["requestedSchema"]["properties"].as_object()?;
        let mut questions = Vec::new();
        let mut fields = 0;
        while let Some(field) = props.get(&format!("q{}", questions.len())) {
            let key = format!("q{}", questions.len());
            let multi_select = field["type"] == "array";
            let choices = match field["type"].as_str()? {
                "array" => field["items"]["anyOf"].as_array()?.as_slice(),
                "string" if field.get("oneOf").is_none() => &[],
                "string" => field["oneOf"].as_array()?.as_slice(),
                _ => return None,
            };
            let options = choices
                .iter()
                .map(|o| {
                    Some(QuestionOption {
                        label: o["const"].as_str()?.into(),
                        description: o["description"].as_str().map(str::to_owned),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let custom = format!("{key}_custom");
            let has_custom = props.get(&custom).is_some_and(|f| f["type"] == "string");
            fields += 1 + usize::from(has_custom);
            questions.push(Question {
                id: Some(if has_custom { custom } else { key }),
                question: field["description"]
                    .as_str()
                    .or_else(|| field["title"].as_str())?
                    .into(),
                header: field["title"].as_str().map(str::to_owned),
                options,
                multi_select,
            });
        }
        // Chasm answers by question text. Distinguish repeated prompts
        // without changing their native field names.
        let mut seen = std::collections::HashSet::new();
        if questions.iter().any(|q| !seen.insert(&q.question)) {
            for (i, q) in questions.iter_mut().enumerate() {
                q.question = format!("{}. {}", i + 1, q.question);
            }
        }
        (!questions.is_empty() && fields == props.len()).then_some(questions)
    }

    fn answers(&self, questions: &[Question], content: &Value) -> Vec<String> {
        questions
            .iter()
            .map(|q| {
                let id = q.id.as_deref().unwrap_or_default();
                let key = id.trim_end_matches("_custom");
                let value = &content[key];
                let mut labels: Vec<_> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if let Some(label) = value.as_str() {
                    labels.push(label);
                }
                if key != id
                    && let Some(text) = content[id].as_str()
                {
                    labels.push(text);
                }
                labels.join(", ")
            })
            .collect()
    }
}

/// A selected option is its literal label. Free text goes to a separate
/// field when offered, alongside the selected values for a multiselect.
pub fn answer(
    content: &mut Map<String, Value>,
    q: &Question,
    labels: &[String],
    text: Option<&str>,
) -> Option<()> {
    let id = q.id.as_deref()?;
    let key = id.trim_end_matches("_custom");
    if q.multi_select {
        content.insert(key.into(), json!(labels));
    } else if let Some(label) = labels.first() {
        content.insert(key.into(), json!(label));
    }
    if let Some(text) = text.filter(|s| !s.is_empty()) {
        if !q.options.is_empty() && key == id {
            return None;
        }
        content.insert(id.into(), json!(text));
    }
    Some(())
}

pub fn selected_effort(options: &Value) -> Option<String> {
    options.as_array()?.iter().find(|o| o["id"] == "effort")?["currentValue"]
        .as_str()
        .map(str::to_owned)
}

/// OpenCode advertises effort only for the selected model. Switching
/// models returns a new configOptions list, including its variants.
pub fn models(options: &Value) -> Vec<ModelOption> {
    let option = |id: &str| options.as_array()?.iter().find(|o| o["id"] == id);
    let Some(model) = option("model") else {
        return vec![];
    };
    let effort = option("effort");
    model["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["value"].as_str()?;
            let selected = model["currentValue"] == id;
            let variants = effort.filter(|_| selected);
            Some(ModelOption {
                description: None,
                resolved: None,
                id: id.into(),
                name: m["name"].as_str().unwrap_or(id).into(),
                provider: id.split_once('/').map(|(p, _)| p.into()),
                default: selected,
                efforts: variants
                    .and_then(|v| v["options"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|o| Some(o["value"].as_str()?.into()))
                    .collect(),
                default_effort: variants.map(|_| "default".into()),
                speeds: vec![],
            })
        })
        .collect()
}
