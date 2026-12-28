//! What Claude Code's tools mean to the transcript.

use chasm_model::preview;
use chasm_model::{
    AgentInfo, FileStat, Hunk, ItemBody, ItemKind, Question, QuestionOption, StepKind, Todo,
    TodoOp, TodoStatus, ToolKind, ToolOutcome, ToolResult,
};
use serde_json::Value;

/// Bytes of an edit's reported hunks kept on its result; the lines past
/// them are dropped, so a large rewrite's diff shows its start.
pub const PATCH_MAX: usize = 256 * 1024;

/// The efforts an `Agent` call may name that are steps from the effort
/// the agent would otherwise run at, not levels.
const RELATIVE_EFFORTS: [&str; 2] = ["lower", "higher"];

/// What `tool_use` block `name` with `input` becomes: a subagent (`Agent`,
/// or `Task` before Claude Code renamed it), a todo list (`TodoWrite`), a
/// plan (`ExitPlanMode`), or a plain tool call.
pub fn body(name: &str, input: &Value) -> ItemBody {
    let text = |key: &str| input[key].as_str().map(str::to_owned);
    match name {
        "Agent" | "Task" => ItemBody::Subagent {
            task: None,
            description: text("description").unwrap_or_default(),
            prompt: text("prompt").unwrap_or_default(),
            result: None,
            ended_ms: None,
            agent: AgentInfo {
                requested_model: text("model").filter(|m| !m.is_empty()),
                // A level it names is the one it runs at; `lower` and
                // `higher` are steps from one Claude doesn't report.
                effort: text("effort")
                    .filter(|e| !e.is_empty() && !RELATIVE_EFFORTS.contains(&e.as_str())),
                agent_type: text("subagent_type").filter(|t| !t.is_empty()),
                background: input["run_in_background"] == true,
                ..Default::default()
            },
        },
        "TodoWrite" if let Some(todos) = todos(&input["todos"]) => ItemBody::TodoList { todos },
        "ExitPlanMode" if let Some(markdown) = text("plan") => ItemBody::Plan { markdown },
        _ => ItemBody::ToolCall {
            tool: tool_kind(name),
            name: name.to_owned(),
            input: input.clone(),
            result: None,
            ended_ms: None,
            live_tail: None,
            waited_ms: 0,
        },
    }
}

/// The kind of item a streamed `tool_use` block will be, before its input
/// is known. Must agree with [`body`] for well-formed input.
pub fn kind(name: &str) -> ItemKind {
    match name {
        "Agent" | "Task" => ItemKind::Subagent {},
        "TodoWrite" => ItemKind::TodoList {},
        "ExitPlanMode" => ItemKind::Plan {},
        _ => ItemKind::ToolCall {
            tool: tool_kind(name),
            name: name.to_owned(),
        },
    }
}

/// The tool family of Claude Code tool `name`.
pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" => ToolKind::Bash,
        "Read" => ToolKind::Read,
        "Edit" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Write" => ToolKind::Write,
        "Glob" => ToolKind::Glob,
        "Grep" => ToolKind::Grep,
        "WebFetch" => ToolKind::WebFetch,
        "WebSearch" => ToolKind::WebSearch,
        "Skill" => ToolKind::Skill,
        name if name.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

/// The kind of step a subagent's call of tool `name` is, for its
/// task's tape.
pub fn step_kind(name: &str) -> StepKind {
    match name {
        "Read" | "NotebookRead" | "WebFetch" => StepKind::Read,
        "Grep" | "Glob" | "LS" | "WebSearch" | "ToolSearch" => StepKind::Search,
        "Bash" | "BashOutput" | "KillShell" | "KillBash" | "Monitor" => StepKind::Command,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => StepKind::Edit,
        _ => StepKind::Other,
    }
}

/// The lines an `Edit`, `MultiEdit` or `Write` call's input changes in
/// its file, or `None` for another tool or input without a path. An
/// `Edit` with `replace_all` counts one replacement, and a `Write` its
/// whole content as added: the input doesn't say how many places matched
/// or what the file held.
pub fn edit_stat(name: &str, input: &Value) -> Option<FileStat> {
    let path = input["file_path"].as_str().filter(|p| !p.is_empty())?;
    fn text<'a>(v: &'a Value, key: &str) -> &'a str {
        v[key].as_str().unwrap_or_default()
    }
    let edits = match name {
        "Edit" => vec![input],
        "MultiEdit" => input["edits"].as_array()?.iter().collect(),
        "Write" => {
            let added = text(input, "content").lines().count();
            return Some(FileStat {
                path: path.to_owned(),
                added: u32::try_from(added).unwrap_or(u32::MAX),
                removed: 0,
            });
        }
        _ => return None,
    };
    let (mut added, mut removed) = (0u32, 0u32);
    for edit in edits {
        let (a, r) = changed_lines(text(edit, "old_string"), text(edit, "new_string"));
        added = added.saturating_add(a);
        removed = removed.saturating_add(r);
    }
    Some(FileStat {
        path: path.to_owned(),
        added,
        removed,
    })
}

/// Lines added and removed going from `old` to `new`: those outside a
/// longest common subsequence of their lines. Past [`DIFF_CELLS`], the
/// lines between their common start and end count whole.
fn changed_lines(old: &str, new: &str) -> (u32, u32) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[head..], &new[head..]);
    let tail = (old.iter().rev())
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, new) = (&old[..old.len() - tail], &new[..new.len() - tail]);
    let common = if old.len().saturating_mul(new.len()) <= DIFF_CELLS {
        let mut row = vec![0usize; new.len() + 1];
        for a in old {
            let mut diagonal = 0;
            for (j, b) in new.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = if a == b {
                    diagonal + 1
                } else {
                    above.max(row[j])
                };
                diagonal = above;
            }
        }
        row[new.len()]
    } else {
        0
    };
    let count = |n: usize| u32::try_from(n - common).unwrap_or(u32::MAX);
    (count(new.len()), count(old.len()))
}

/// The most line pairs [`changed_lines`] compares one by one.
const DIFF_CELLS: usize = 1 << 20;

/// `TodoWrite`'s `todos`, or `None` if they aren't the shape it takes.
fn todos(list: &Value) -> Option<Vec<Todo>> {
    list.as_array()?
        .iter()
        .map(|todo| {
            let status = todo_status(&todo["status"])?;
            Some(Todo {
                content: todo["content"].as_str()?.to_owned(),
                status,
                active_form: todo["activeForm"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

fn todo_status(status: &Value) -> Option<TodoStatus> {
    match status.as_str()? {
        "pending" => Some(TodoStatus::Pending),
        "in_progress" => Some(TodoStatus::InProgress),
        "completed" => Some(TodoStatus::Completed),
        _ => None,
    }
}

/// Whether tool `name` changes the agent's task list: `TodoWrite` writes
/// it whole, `TaskCreate` and `TaskUpdate` a step at a time.
pub fn changes_todos(name: &str) -> bool {
    matches!(name, "TodoWrite" | "TaskCreate" | "TaskUpdate")
}

/// What a successful call of a [`changes_todos`] tool did to the list:
/// `input` is the call's, `applied` the `tool_use_result` Claude reported
/// with its result (`Null` if none), `text` the result's text.
pub fn todo_op(name: &str, input: &Value, applied: &Value, text: &str) -> Option<TodoOp> {
    let str_of = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let field = |key: &str| input[key].as_str().map(str::to_owned);
    match name {
        "TodoWrite" => {
            // What Claude stored, else what the agent asked for.
            let todos = todos(&applied["newTodos"]).or_else(|| todos(&input["todos"]))?;
            Some(TodoOp::Replace { todos })
        }
        "TaskCreate" => {
            let id = str_of(&applied["task"]["id"]).or_else(|| {
                // `Task #3 created successfully: ...`
                let rest = text.strip_prefix("Task #")?;
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                (end > 0).then(|| rest[..end].to_owned())
            })?;
            let content = applied["task"]["subject"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| field("subject"))?;
            Some(TodoOp::Create {
                id,
                todo: Todo {
                    content,
                    status: TodoStatus::Pending,
                    active_form: field("activeForm"),
                },
            })
        }
        "TaskUpdate" => {
            // Refused, such as for a task that doesn't exist or by a hook.
            if applied["success"] == false {
                return None;
            }
            let id = str_of(&applied["taskId"]).or_else(|| str_of(&input["taskId"]))?;
            let status = applied["statusChange"]["to"]
                .as_str()
                .or(input["status"].as_str());
            if status == Some("deleted") {
                return Some(TodoOp::Delete { id });
            }
            let (content, active_form) = (field("subject"), field("activeForm"));
            let status = status.and_then(|s| todo_status(&Value::from(s)));
            // Changes the list doesn't show, such as the owner or blockers.
            if content.is_none() && status.is_none() && active_form.is_none() {
                return None;
            }
            Some(TodoOp::Update {
                id,
                content,
                status,
                active_form,
            })
        }
        _ => None,
    }
}

/// The hunks of the `structuredPatch` an edit's `tool_use_result` reports
/// (`Edit`, `MultiEdit`, and `Write` over an existing file); empty if it
/// has none, as a `Write` that created its file doesn't, or one it can't
/// read. At most [`PATCH_MAX`] bytes of lines.
pub fn patch(applied: &Value) -> Vec<Hunk> {
    let hunks = applied["structuredPatch"].as_array().map(Vec::as_slice);
    let mut left = PATCH_MAX;
    let mut out = Vec::new();
    for hunk in hunks.unwrap_or_default() {
        let start = |key: &str| u32::try_from(hunk[key].as_u64()?).ok();
        let (Some(old_start), Some(new_start), Some(lines)) = (
            start("oldStart"),
            start("newStart"),
            hunk["lines"].as_array(),
        ) else {
            return Vec::new();
        };
        let mut kept = Vec::new();
        for line in lines {
            let Some(line) = line.as_str() else {
                return Vec::new();
            };
            if line.len() > left {
                left = 0;
                break;
            }
            left -= line.len();
            kept.push(line.to_owned());
        }
        if !kept.is_empty() {
            out.push(Hunk {
                old_start,
                new_start,
                lines: kept,
            });
        }
        if left == 0 {
            break;
        }
    }
    out
}

/// `AskUserQuestion`'s questions, or `None` if there are none it can ask.
pub fn questions(input: &Value) -> Option<Vec<Question>> {
    let questions = input["questions"]
        .as_array()?
        .iter()
        .map(|question| {
            Some(Question {
                id: None,
                question: question["question"].as_str()?.to_owned(),
                header: question["header"].as_str().map(str::to_owned),
                options: question["options"]
                    .as_array()?
                    .iter()
                    .map(|option| {
                        Some(QuestionOption {
                            label: option["label"].as_str()?.to_owned(),
                            description: option["description"].as_str().map(str::to_owned),
                        })
                    })
                    .collect::<Option<_>>()?,
                multi_select: question["multiSelect"] == true,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!questions.is_empty()).then_some(questions)
}

/// What an answered `AskUserQuestion` input, `{"questions", "answers":
/// {question: answer}}`, says of each question, in the questions' order:
/// an empty string for one it has no answer to.
pub fn answers(input: &Value) -> Vec<String> {
    let answers = &input["answers"];
    let answers: Vec<String> = (input["questions"].as_array().into_iter().flatten())
        .map(|q| {
            let question = q["question"].as_str().unwrap_or_default();
            answers[question].as_str().unwrap_or_default().to_owned()
        })
        .collect();
    match answers.iter().all(String::is_empty) {
        true => Vec::new(),
        false => answers,
    }
}

/// A `tool_result` block's outcome and output preview. `cut` is set when
/// the preview leaves out some of the output: it is too long, or has blocks
/// a preview can't show.
pub fn result(block: &Value) -> (ToolResult, bool) {
    let (output, partial) = split_content(&block["content"]);
    let outcome = if block["is_error"] == true {
        ToolOutcome::Error
    } else {
        ToolOutcome::Success
    };
    let exit_code = match outcome {
        ToolOutcome::Error => exit_code(&output),
        _ => None,
    };
    let (preview, cut) = preview(&output);
    (
        ToolResult {
            outcome,
            preview: preview.to_owned(),
            full: None,
            patch: Vec::new(),
            exit_code,
            images: Vec::new(),
        },
        cut || partial,
    )
}

/// The exit status a failed command's output starts with.
fn exit_code(output: &str) -> Option<i32> {
    output
        .lines()
        .next()?
        .trim()
        .strip_prefix("Exit code ")?
        .parse()
        .ok()
}

/// The text of message `content`: a string, or its text blocks joined by
/// newlines, with a placeholder for each image.
pub fn content_text(content: &Value) -> String {
    split_content(content).0
}

/// [`content_text`], and whether `content` has blocks it leaves out.
fn split_content(content: &Value) -> (String, bool) {
    match content {
        Value::String(text) => (text.clone(), false),
        Value::Array(blocks) => {
            let mut partial = false;
            let text = blocks
                .iter()
                .filter_map(|block| match block["type"].as_str() {
                    Some("text") => block["text"].as_str().map(str::to_owned),
                    Some("image") => Some("[image]".to_owned()),
                    // A tool ToolSearch loaded.
                    Some("tool_reference") => block["tool_name"].as_str().map(str::to_owned),
                    _ => {
                        partial = true;
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            (text, partial)
        }
        _ => (String::new(), false),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_answered_input_says_each_question_s_answer_in_order() {
        let input = json!({
            "questions": [
                {"question": "Colour?", "options": [{"label": "Red"}, {"label": "Blue"}]},
                {"question": "Pets?", "multiSelect": true,
                 "options": [{"label": "Cats"}, {"label": "Dogs"}]},
                {"question": "Name?", "options": []},
                {"question": "Skipped?", "options": []}
            ],
            "answers": {"Name?": "Rex the second", "Colour?": "Red", "Pets?": "Cats, Dogs"}
        });
        assert_eq!(answers(&input), ["Red", "Cats, Dogs", "Rex the second", ""]);
        // An input with no answers says nothing.
        let unanswered = json!({"questions": input["questions"], "answers": {}});
        assert!(answers(&unanswered).is_empty());
        assert!(answers(&json!({})).is_empty());
    }

    #[test]
    fn a_subagent_call_keeps_its_type_model_and_background_flag() {
        let input = json!({"description": "d", "prompt": "p", "subagent_type": "Explore",
            "model": "haiku", "run_in_background": true});
        let ItemBody::Subagent { agent, .. } = body("Agent", &input) else {
            panic!("not a subagent");
        };
        assert_eq!(agent.agent_type.as_deref(), Some("Explore"));
        assert_eq!(agent.requested_model.as_deref(), Some("haiku"));
        assert!(agent.background);
        assert_eq!(agent.effort, None);
        let ItemBody::Subagent { agent, .. } = body("Task", &json!({"prompt": "p"})) else {
            panic!("not a subagent");
        };
        assert!(agent.is_empty());
    }

    /// A level an `Agent` call names is its effort; a step from the one
    /// it would otherwise run at names none.
    #[test]
    fn a_subagent_call_keeps_the_effort_level_it_names() {
        let effort = |e: &str| {
            let input = json!({"description": "d", "prompt": "p", "effort": e});
            match body("Agent", &input) {
                ItemBody::Subagent { agent, .. } => agent.effort,
                _ => panic!("not a subagent"),
            }
        };
        assert_eq!(effort("xhigh").as_deref(), Some("xhigh"));
        assert_eq!(effort("lower"), None);
        assert_eq!(effort("higher"), None);
        assert_eq!(effort(""), None);
    }

    #[test]
    fn an_edit_counts_only_the_lines_it_changes() {
        let edit = |old: &str, new: &str| {
            let input = json!({"file_path": "f", "old_string": old, "new_string": new});
            let stat = edit_stat("Edit", &input).unwrap();
            (stat.added, stat.removed)
        };
        assert_eq!(edit("a\nsame\nb", "A\nsame\nB"), (2, 2));
        assert_eq!(edit("alpha", "gamma"), (1, 1));
        assert_eq!(edit("x\ny", "x\nnew\ny"), (1, 0));
        assert_eq!(edit("same", "same"), (0, 0));
        let multi = json!({"file_path": "f", "edits": [
            {"old_string": "a", "new_string": "b"},
            {"old_string": "c\nd", "new_string": ""},
        ]});
        let stat = edit_stat("MultiEdit", &multi).unwrap();
        assert_eq!((stat.added, stat.removed), (1, 3));
        let write = json!({"file_path": "f", "content": "1\n2\n3\n"});
        let stat = edit_stat("Write", &write).unwrap();
        assert_eq!((stat.added, stat.removed), (3, 0));
        assert_eq!(edit_stat("Read", &json!({"file_path": "f"})), None);
        assert_eq!(edit_stat("Edit", &json!({"old_string": "a"})), None);
    }

    #[test]
    fn a_failed_command_s_exit_code_leads_its_output() {
        let block = |text: &str, error: bool| json!({"content": text, "is_error": error});
        assert_eq!(
            result(&block("Exit code 101\nfailed", true)).0.exit_code,
            Some(101)
        );
        assert_eq!(result(&block("Exit code 1", false)).0.exit_code, None);
        assert_eq!(result(&block("no such file", true)).0.exit_code, None);
    }

    #[test]
    fn a_patch_keeps_its_first_bytes() {
        let line = format!("+{}", "x".repeat(1023));
        let lines = vec![line.clone(); PATCH_MAX / line.len() + 10];
        let applied = json!({"structuredPatch": [
            {"oldStart": 1, "newStart": 1, "lines": lines},
            {"oldStart": 900, "newStart": 900, "lines": ["+y"]},
        ]});
        let patch = patch(&applied);
        assert_eq!(patch.len(), 1);
        assert_eq!(patch[0].lines.len(), PATCH_MAX / line.len());
    }

    #[test]
    fn specialized_tools_fall_back_to_a_tool_call() {
        let todos = json!({"todos": [
            {"content": "write tests", "status": "in_progress", "activeForm": "Writing tests"},
            {"content": "ship it", "status": "pending"},
        ]});
        assert_eq!(
            body("TodoWrite", &todos),
            ItemBody::TodoList {
                todos: vec![
                    Todo {
                        content: "write tests".into(),
                        status: TodoStatus::InProgress,
                        active_form: Some("Writing tests".into()),
                    },
                    Todo {
                        content: "ship it".into(),
                        status: TodoStatus::Pending,
                        active_form: None,
                    },
                ]
            }
        );
        for (name, input) in [
            (
                "TodoWrite",
                json!({"todos": [{"content": "x", "status": "blocked"}]}),
            ),
            ("ExitPlanMode", json!({"planFilePath": "/tmp/plan.md"})),
        ] {
            assert!(
                matches!(body(name, &input), ItemBody::ToolCall { .. }),
                "{name}"
            );
        }
        assert_eq!(
            kind("mcp__github__search"),
            ItemKind::ToolCall {
                tool: ToolKind::Mcp,
                name: "mcp__github__search".to_owned(),
            }
        );
    }

    #[test]
    fn questions_need_every_field_they_ask_with() {
        let input = json!({"questions": [{"question": "Which?", "header": "Color",
            "options": [{"label": "Red", "description": "warm"}], "multiSelect": false}]});
        let questions = questions(&input).unwrap();
        assert_eq!(questions[0].options[0].label, "Red");
        assert_eq!(super::questions(&json!({"questions": []})), None);
        assert_eq!(
            super::questions(&json!({"questions": [{"question": "q"}]})),
            None
        );
    }
}
