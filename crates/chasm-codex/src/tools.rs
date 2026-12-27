//! Codex's items that run something, as chasm's tool calls.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_model::{Encoded, Hunk, SpoolPos, ToolImage, ToolKind, ToolOutcome};
use serde_json::{Value, json};

/// A tool call as chasm renders it.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub kind: ToolKind,
    pub name: String,
    pub input: Value,
}

/// How a tool call ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub outcome: ToolOutcome,
    pub output: String,
    pub patch: Vec<Hunk>,
    /// A command's exit status.
    pub exit_code: Option<i32>,
}

/// Item types that aren't tool calls: the conversation's messages and
/// reasoning, which the mapper reads itself, and Codex's markers.
const NOT_TOOLS: &[&str] = &[
    "userMessage",
    "hookPrompt",
    "agentMessage",
    "reasoning",
    "plan",
    "contextCompaction",
    "enteredReviewMode",
    "exitedReviewMode",
    "functionCallOutput",
];

/// Codex item `item` as a tool call, or `None` for an item that isn't
/// one.
pub fn call(item: &Value) -> Option<Call> {
    let kind = item["type"].as_str()?;
    if NOT_TOOLS.contains(&kind) {
        return None;
    }
    let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
    Some(match kind {
        "commandExecution" => Call {
            kind: ToolKind::Bash,
            name: "Bash".to_owned(),
            input: json!({"command": script(&text("command")), "cwd": item["cwd"]}),
        },
        "fileChange" => file_change(&item["changes"]),
        "mcpToolCall" => Call {
            kind: ToolKind::Mcp,
            name: format!("mcp__{}__{}", text("server"), text("tool")),
            input: item["arguments"].clone(),
        },
        "dynamicToolCall" => Call {
            kind: ToolKind::Other,
            name: text("tool"),
            input: item["arguments"].clone(),
        },
        "webSearch" => Call {
            kind: ToolKind::WebSearch,
            name: "WebSearch".to_owned(),
            input: json!({"query": item["query"]}),
        },
        "imageView" => Call {
            kind: ToolKind::Read,
            name: "Read".to_owned(),
            input: json!({"file_path": item["path"]}),
        },
        other => {
            let mut input = item.clone();
            if let Some(obj) = input.as_object_mut() {
                for key in ["id", "type", "status", "startedAtMs", "completedAtMs"] {
                    obj.remove(key);
                }
                // The image itself, in base64.
                if other == "imageGeneration" {
                    obj.remove("result");
                }
            }
            Call {
                kind: ToolKind::Other,
                name: other.to_owned(),
                input,
            }
        }
    })
}

/// Whether completed `item` holds all of its tool's output: a command's
/// only where Codex gathered it, an MCP or dynamic tool's always.
pub fn whole(item: &Value) -> bool {
    item["aggregatedOutput"].is_string()
        || matches!(
            item["type"].as_str(),
            Some("mcpToolCall" | "dynamicToolCall")
        )
}

/// How the tool call `item`, completed, ended. `streamed` is the output
/// Codex streamed of it, which a command's own `aggregatedOutput`
/// replaces when it has one.
pub fn outcome(item: &Value, streamed: &str) -> Outcome {
    let status = item["status"].as_str().unwrap_or("completed");
    let failed = matches!(status, "failed" | "declined");
    let mut patch = Vec::new();
    let mut exit_code = None;
    let (ok, output) = match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => {
            let output = item["aggregatedOutput"]
                .as_str()
                .map_or_else(|| streamed.to_owned(), str::to_owned);
            let exit = item["exitCode"].as_i64();
            exit_code = exit.and_then(|c| i32::try_from(c).ok());
            (!failed && exit.is_none_or(|c| c == 0), output)
        }
        "fileChange" => {
            let changes = item["changes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            if let [change] = changes {
                let diff = change["diff"].as_str().unwrap_or_default();
                match change["kind"]["type"].as_str() {
                    Some("update") => patch = hunks(diff),
                    Some("delete") if !diff.is_empty() => {
                        let mut lines: Vec<_> =
                            diff.lines().map(|line| format!("-{line}")).collect();
                        if !diff.ends_with('\n') {
                            lines.push("\\ No newline at end of file".to_owned());
                        }
                        patch.push(Hunk {
                            old_start: 1,
                            new_start: 1,
                            lines,
                        });
                    }
                    _ => {}
                }
            }
            let output = changes
                .iter()
                .filter_map(|c| c["path"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            (status == "completed", output)
        }
        "mcpToolCall" => match item["error"]["message"].as_str() {
            Some(message) => (false, message.to_owned()),
            None => (!failed, content_text(&item["result"]["content"])),
        },
        "dynamicToolCall" => (
            !failed && item["success"] != false,
            content_text(&item["contentItems"]),
        ),
        _ => (!failed, streamed.to_owned()),
    };
    let output = match (output.is_empty(), status) {
        (true, "declined") => "Declined".to_owned(),
        _ => output,
    };
    Outcome {
        outcome: if ok {
            ToolOutcome::Success
        } else {
            ToolOutcome::Error
        },
        output,
        patch,
        exit_code,
    }
}

/// The images completed `item` holds.
pub(crate) fn encoded_images(item: &Value) -> Vec<Encoded<'_>> {
    match item["type"].as_str() {
        Some("mcpToolCall") => chasm_model::encoded_images(&item["result"]["content"]),
        Some("dynamicToolCall") => chasm_model::encoded_images(&item["contentItems"]),
        Some("imageGeneration") => {
            let data = item["result"].as_str().filter(|data| !data.is_empty());
            data.map(|data| Encoded { data }).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// The images `item`, completed as `outcome` in the line at `at`, showed
/// the agent. An image view names its file alone.
pub(crate) fn images(item: &Value, outcome: ToolOutcome, at: &SpoolPos) -> Vec<ToolImage> {
    match item["type"].as_str() {
        Some("imageView") => {
            let input = json!({"file_path": item["path"]});
            chasm_model::read_image(ToolKind::Read, &input, outcome)
        }
        _ => chasm_model::output_images(&encoded_images(item), at),
    }
}

/// A patch awaiting approval names every file together. On completion
/// the mapper calls this separately for each file.
fn file_change(changes: &Value) -> Call {
    let list = changes.as_array().map(Vec::as_slice).unwrap_or(&[]);
    match list {
        [change] if change["kind"]["type"] == "add" => Call {
            kind: ToolKind::Write,
            name: "Write".to_owned(),
            input: json!({"file_path": change["path"], "content": change["diff"]}),
        },
        [change] => Call {
            kind: ToolKind::Edit,
            name: "Edit".to_owned(),
            input: json!({
                "file_path": change["path"],
                "kind": change["kind"]["type"],
                "diff": change["diff"],
            }),
        },
        _ => Call {
            kind: ToolKind::Other,
            name: "apply_patch".to_owned(),
            input: json!({"changes": list
                .iter()
                .map(|c| json!({"file_path": c["path"], "kind": c["kind"]["type"]}))
                .collect::<Vec<_>>()}),
        },
    }
}

pub(crate) fn edit_path(cwd: &str, path: &str) -> String {
    let joined = Path::new(cwd)
        .join(path)
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned();
    // Replayed Unix sessions use slash paths in both events and diff headers.
    #[cfg(windows)]
    if (cwd.starts_with('/') || (cwd.is_empty() && path.starts_with('/'))) && !cwd.starts_with("//")
    {
        return joined.replace('\\', "/");
    }
    joined
}

/// Select the unified sections for successful edits. Codex uses paths
/// relative to the thread inside its workspace, and e.g. a//other/file
/// outside it. A basename or suffix alone can't identify the file.
pub(crate) fn turn_files(diff: &str, paths: &[String], cwd: &str) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut starts = diff
        .match_indices("diff --git ")
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || diff.as_bytes()[i - 1] == b'\n')
        .chain([diff.len()]);
    let Some(mut start) = starts.next() else {
        return files;
    };
    for end in starts {
        let section = &diff[start..end];
        start = end;
        let mut lines = section.lines().skip_while(|line| !line.starts_with("--- "));
        let Some(old) = lines.next().and_then(|l| l.strip_prefix("--- ")) else {
            continue;
        };
        let Some(new) = lines.next().and_then(|l| l.strip_prefix("+++ ")) else {
            continue;
        };
        let Some(path) = new.strip_prefix("b/").or_else(|| old.strip_prefix("a/")) else {
            continue;
        };
        if !lines.next().is_some_and(|l| header(l).is_some()) {
            continue;
        }
        let path = edit_path(cwd, path);
        if paths.contains(&path) {
            files.insert(path, section.to_owned());
        }
    }
    files
}

/// The script of a command Codex runs through a login shell
/// (`/bin/zsh -lc '<script>'`), else the command as it is.
pub fn script(command: &str) -> String {
    if let Some([shell, flag, script]) = shlex::split(command).as_deref() {
        let shell = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
        if matches!(shell, "sh" | "bash" | "zsh") && matches!(flag.as_str(), "-lc" | "-c") {
            return script.clone();
        }
    }
    command.to_owned()
}

/// The text of an MCP result's or a dynamic tool's content blocks,
/// joined: a text block's text, an embedded resource's text or else its
/// URI, a linked resource's URI, and a placeholder for each image.
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| match c["type"].as_str() {
            Some("image") => Some("[image]"),
            Some("resource") => (c["resource"]["text"].as_str()).or(c["resource"]["uri"].as_str()),
            Some("resource_link") => c["uri"].as_str(),
            _ => c["text"].as_str(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub use chasm_model::diff::header;
pub use chasm_model::hunks;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_shell_command_shows_its_script() {
        assert_eq!(script("/bin/zsh -lc 'touch b.txt'"), "touch b.txt");
        assert_eq!(script(r"/bin/bash -lc 'echo '\''hi'\'''"), "echo 'hi'");
        assert_eq!(script("ls -la"), "ls -la");
        assert_eq!(script("/bin/zsh -lc 'a' 'b'"), "/bin/zsh -lc 'a' 'b'");
        assert_eq!(script("python -c 'x'"), "python -c 'x'");
        assert_eq!(script(r#"/bin/zsh -lc "echo 'hi'""#), "echo 'hi'");
        assert_eq!(script(r#"/bin/zsh -lc "'hello"'!world'"#), "'hello!world");
        assert_eq!(script("sh -c 'a' b"), "sh -c 'a' b");
    }

    #[test]
    fn a_patch_is_a_write_an_edit_or_several() {
        let add = json!([{"path": "/w/c.txt", "kind": {"type": "add"}, "diff": "hi\n"}]);
        let call = file_change(&add);
        assert_eq!(
            (call.kind, call.input["content"].as_str()),
            (ToolKind::Write, Some("hi\n"))
        );
        let update = json!([{"path": "/w/c.txt", "kind": {"type": "update", "move_path": null}, "diff": "@@ -1 +1 @@\n-a\n+b\n"}]);
        assert_eq!(file_change(&update).kind, ToolKind::Edit);
        let item = json!({"type": "fileChange", "status": "completed", "changes": update});
        assert_eq!(outcome(&item, "").patch.len(), 1);
        let two = json!([add[0], update[0]]);
        assert_eq!(file_change(&two).name, "apply_patch");
    }

    #[test]
    fn turn_sections_match_full_paths_including_additions_and_deletions() {
        assert_eq!(edit_path("/w", "./sub/x y"), edit_path("/w", "/w/sub/x y"));
        let a =
            "diff --git a/sub/x y b/sub/x y\n--- /dev/null\n+++ b/sub/x y\n@@ -0,0 +1 @@\n+new\n";
        let b = "diff --git a//other/sub/x y b//other/sub/x y\n--- a//other/sub/x y\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
        let paths = [
            "/other/sub/x y".into(),
            "/w/sub/x y".into(),
            "/w/x y".into(),
        ];
        let files = turn_files(&format!("{a}{b}"), &paths, "/w");
        assert_eq!(files.len(), 2);
        assert_eq!(files["/w/sub/x y"], a);
        assert_eq!(files["/other/sub/x y"], b);
    }

    #[test]
    fn a_command_fails_on_its_exit_code_or_status() {
        let item = |status: &str, exit: Value| json!({"type": "commandExecution", "status": status, "exitCode": exit, "aggregatedOutput": null});
        assert_eq!(
            outcome(&item("completed", json!(0)), "out").outcome,
            ToolOutcome::Success
        );
        assert_eq!(outcome(&item("completed", json!(0)), "out").output, "out");
        assert_eq!(
            outcome(&item("completed", json!(2)), "").outcome,
            ToolOutcome::Error
        );
        let declined = outcome(&item("declined", Value::Null), "");
        assert_eq!(
            (declined.outcome, declined.output.as_str()),
            (ToolOutcome::Error, "Declined")
        );
    }

    #[test]
    fn the_images_of_a_completed_item() {
        let data = "iVBORw0KGgoAAAANSUhEUgAAACAAAAAQ";
        let count = |item: Value| encoded_images(&item).len();
        assert_eq!(
            count(json!({"type": "mcpToolCall", "result": {"content": [
                {"type": "text", "text": "Took a screenshot"},
                {"type": "image", "mimeType": "image/png", "data": data}]}})),
            1
        );
        assert_eq!(
            count(json!({"type": "dynamicToolCall", "contentItems": [
                {"type": "inputImage", "imageUrl": format!("data:image/png;base64,{data}")}]})),
            1
        );
        let made = json!({"type": "imageGeneration", "id": "g", "status": "completed",
            "revisedPrompt": "A tide clock", "result": data});
        assert_eq!(encoded_images(&made)[0].size(), Some((32, 16)));
        assert_eq!(
            call(&made).unwrap().input,
            json!({"revisedPrompt": "A tide clock"})
        );
        assert_eq!(count(json!({"type": "imageGeneration", "result": ""})), 0);
    }
}
