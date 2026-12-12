//! Codex's items that run something, as chasm's tool calls.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_model::{Hunk, ToolKind, ToolOutcome};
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
    Path::new(cwd)
        .join(path)
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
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
    for flag in [" -lc ", " -c "] {
        let Some((shell, quoted)) = command.split_once(flag) else {
            continue;
        };
        let shell = shell.rsplit('/').next().unwrap_or(shell);
        if !matches!(shell, "sh" | "bash" | "zsh") {
            continue;
        }
        if let Some(script) = single_quoted(quoted) {
            return script;
        }
    }
    command.to_owned()
}

/// The text of `quoted`, one shell word in single quotes, with `'\''`
/// standing for a quote.
fn single_quoted(quoted: &str) -> Option<String> {
    let inner = quoted.strip_prefix('\'')?.strip_suffix('\'')?;
    // Any other quote ends the word early: there is more than one word.
    (!inner.replace(r"'\''", "").contains('\'')).then(|| inner.replace(r"'\''", "'"))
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

/// The hunks of unified diff `diff`, by their `@@` headers' counts.
pub fn hunks(diff: &str) -> Vec<Hunk> {
    let mut out = Vec::new();
    let mut lines = diff.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((old_start, old_len, new_start, new_len)) = header(line) else {
            continue;
        };
        let (mut old_left, mut new_left) = (old_len, new_len);
        // A zero-length range names the line before the insertion.
        let mut hunk = Hunk {
            old_start: old_start.saturating_add(u32::from(old_len == 0)),
            new_start: new_start.saturating_add(u32::from(new_len == 0)),
            lines: Vec::new(),
        };
        while old_left > 0 || new_left > 0 {
            let Some(line) = lines.next() else { break };
            match line.as_bytes().first() {
                Some(b'+') => new_left = new_left.saturating_sub(1),
                Some(b'-') => old_left = old_left.saturating_sub(1),
                Some(b'\\') => {}
                _ => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
            }
            hunk.lines.push(line.to_owned());
        }
        if let Some(marker) = lines.next_if(|line| line.starts_with('\\')) {
            hunk.lines.push(marker.to_owned());
        }
        out.push(hunk);
    }
    out
}

/// A hunk header `@@ -a[,b] +c[,d] @@`: its starts and counts.
fn header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let (old_start, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some((old_start, old_len, new_start, new_len))
}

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
    }

    #[test]
    fn hunks_follow_their_headers_counts() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n@@ -9 +9,2 @@\n--x\n+-x\n+y\n";
        let got = hunks(diff);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].old_start, got[0].new_start), (1, 1));
        assert_eq!(got[0].lines, [" a", "-b", "+c"]);
        assert_eq!(got[1].lines, ["--x", "+-x", "+y"]);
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
}
