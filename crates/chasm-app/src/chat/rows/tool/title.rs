use super::*;
use chasm_ui::beside::Beside;

/// A tool call's name, as its header shows it: Claude's `ToolSearch` by
/// what it does.
pub(crate) fn tool_name(tool: ToolKind, name: &str) -> Div {
    name_of(tool_call_title(tool, name))
}

/// A header's name, from its `title`.
pub(in crate::chat::rows) fn name_of(title: String) -> Div {
    tool_name_box().child(SharedString::from(title))
}

/// [`name_of`] selectable as `select`.
pub(in crate::chat::rows) fn selectable_name_of(title: String, select: Select) -> Div {
    tool_name_box().child(plain(title).selectable(Some(select)))
}

pub(in crate::chat) fn tool_name_box() -> Div {
    div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .ty(style::ty::LABEL)
        .text_color(style::soft())
}

/// A recognized built-in tool's stable label, independent of its harness.
pub(in crate::chat) fn tool_call_title(tool: ToolKind, name: &str) -> String {
    match tool {
        ToolKind::Bash => "Bash".to_owned(),
        ToolKind::Read => "Read".to_owned(),
        ToolKind::Edit => "Edit".to_owned(),
        ToolKind::Write => "Write".to_owned(),
        ToolKind::Glob if matches!(name, "ls" | "List") => "List".to_owned(),
        ToolKind::Glob => "Glob".to_owned(),
        ToolKind::Grep => "Grep".to_owned(),
        ToolKind::WebFetch => "WebFetch".to_owned(),
        ToolKind::WebSearch => "WebSearch".to_owned(),
        _ => tool_title(name),
    }
}

/// A tool's name as its card's header shows it: an MCP tool's as its
/// server and tool, "github · list issues".
pub(in crate::chat) fn tool_title(name: &str) -> String {
    match name {
        TOOL_SEARCH => "tool search".to_owned(),
        _ => mcp_title(name).unwrap_or_else(|| name.to_owned()),
    }
}

/// The server and tool an MCP tool `name` names, in words: Claude's and
/// Codex's `mcp__<server>__<tool>`, or agy's and Pi's `mcp_<tool>`, which
/// may run the server into the tool. `None` for a tool not from MCP.
pub(in crate::chat) fn mcp_title(name: &str) -> Option<String> {
    let words = |s: &str| s.replace(['_', '-'], " ").trim().to_owned();
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__")?;
        // Claude names a claude.ai connector's server `claude_ai_<name>`.
        let server = server.strip_prefix("claude_ai_").unwrap_or(server);
        let (server, tool) = (words(server), words(tool));
        return (!server.is_empty() && !tool.is_empty()).then(|| format!("{server}{DOT}{tool}"));
    }
    let tool = words(name.strip_prefix("mcp_")?);
    (!tool.is_empty()).then_some(tool)
}

/// Claude's tool that loads the tools it holds back, by a `query` of
/// `select:Name` or keywords.
pub(in crate::chat::rows) const TOOL_SEARCH: &str = "ToolSearch";

/// What a tool search (its input, `query` and `max_results`) looks for: the
/// tools its `select:` names, or its keywords.
pub(in crate::chat::rows) fn tool_search(input: &serde_json::Value) -> Option<String> {
    let input = input.as_object()?;
    if !input.keys().all(|k| k == "query" || k == "max_results") {
        return None;
    }
    let query = input.get("query")?.as_str()?;
    Some(query.strip_prefix("select:").unwrap_or(query).to_owned())
}

/// A header's summary line, from its `arg`, beside its name.
pub(in crate::chat) fn summary_of(arg: String) -> Beside {
    ellipsis(arg)
        .flex_1()
        .text_color(style::muted())
        .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
}

/// A call's summary line selectable as `select`: clipped rather than
/// ellipsized, as selectable text is.
pub(crate) fn selectable_tool_summary(
    tool: ToolKind,
    input: &serde_json::Value,
    dirs: &[String],
    select: Select,
) -> Beside {
    selectable_summary_of(tool_arg(tool, input, dirs), select)
}

/// [`summary_of`] selectable as `select`.
pub(in crate::chat::rows) fn selectable_summary_of(arg: String, select: Select) -> Beside {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(plain(arg).selectable(Some(select)))
        .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
}

/// What a call works on, for its one-line header.
pub(crate) fn tool_arg(tool: ToolKind, input: &serde_json::Value, dirs: &[String]) -> String {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let arg = match tool {
        ToolKind::Bash => field("command").map(|c| shown_command(&c, dirs)),
        ToolKind::Read => field("file_path").map(|path| {
            format!(
                "{}{}",
                crate::paths::shown_path(&path, dirs),
                read_range(input)
            )
        }),
        ToolKind::Edit | ToolKind::Write => field("file_path")
            .map(|path| crate::paths::shown_path(&path, dirs))
            .or_else(|| {
                let paths = input["file_paths"].as_array()?;
                Some(
                    paths
                        .iter()
                        .filter_map(|path| path.as_str())
                        .map(|path| crate::paths::shown_path(path, dirs))
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            }),
        // A search by what it looks for, a listing by where.
        ToolKind::Glob | ToolKind::Grep => field("pattern")
            .or_else(|| field("path").map(|path| crate::paths::shown_path(&path, dirs))),
        ToolKind::WebFetch => field("url"),
        ToolKind::WebSearch => field("query"),
        ToolKind::Skill => field("skill").map(|skill| match field("args") {
            Some(args) if !args.trim().is_empty() => format!("{skill} {args}"),
            _ => skill,
        }),
        ToolKind::Agents => Some(agent_names(input).join(", ")),
        ToolKind::Mcp | ToolKind::Other => tool_questions(input)
            .map(|qs| questions_summary(qs.iter().map(|q| q.text.as_str())))
            .or_else(|| tool_search(input))
            .or_else(|| main_arg(input)),
    };
    let arg = arg.unwrap_or_else(|| {
        if no_input(input) {
            return String::new();
        }
        let json = input.to_string();
        if json.len() > 200 {
            format!("{}…", &json[..json.floor_char_boundary(200)])
        } else {
            json
        }
    });
    // Only the first line fits the header.
    crate::paths::tilde_in(arg.lines().next().unwrap_or(""))
}

/// The lines a read read, as `:801–1200` after its path, from its input's
/// `offset` (the first line, from 1) and `limit` (how many); nothing for
/// a read of the whole file.
pub(in crate::chat::rows) fn read_range(input: &serde_json::Value) -> String {
    let number = |k: &str| {
        let v = input.get(k)?;
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    let start = number("offset").filter(|n| *n > 0);
    match (start, number("limit").filter(|n| *n > 0)) {
        (start, Some(limit)) => {
            let start = start.unwrap_or(1);
            format!(":{start}–{}", start.saturating_add(limit - 1))
        }
        (Some(start), None) if start > 1 => format!(":{start}–"),
        _ => String::new(),
    }
}

/// Input keys whose value says what a call works on, first first.
pub(in crate::chat::rows) const MAIN_KEYS: &[&str] = &[
    "query",
    "url",
    "path",
    "file_path",
    "command",
    "commands",
    "title",
    "name",
];

/// The longest argument [`main_arg`] picks for not being under a main key.
pub(in crate::chat::rows) const SHORT_ARG: usize = 80;

/// The argument that says most of what a call of a tool Chasm doesn't know
/// works on, its first line that isn't blank: a lone argument's value; a
/// string under one of [`MAIN_KEYS`]; else the first short string.
pub(in crate::chat::rows) fn main_arg(input: &serde_json::Value) -> Option<String> {
    let map = input.as_object()?;
    let first_line = |s: &str| s.lines().find(|l| !l.trim().is_empty()).map(str::to_owned);
    if let [(_, value)] = map.iter().collect::<Vec<_>>().as_slice() {
        return match value {
            serde_json::Value::String(s) => first_line(s),
            serde_json::Value::Null => None,
            value => Some(value.to_string()),
        };
    }
    let text = |v: &serde_json::Value| v.as_str().and_then(first_line);
    MAIN_KEYS
        .iter()
        .find_map(|k| map.get(*k).and_then(text))
        .or_else(|| {
            map.values()
                .filter_map(|v| v.as_str())
                .find(|s| {
                    !s.trim().is_empty() && !s.contains('\n') && s.chars().count() <= SHORT_ARG
                })
                .map(|s| s.trim().to_owned())
        })
}

/// A command as a card shows it: without a `cd` into the session's own
/// directory, which only repeats where it runs.
pub(in crate::chat) fn shown_command(command: &str, dirs: &[String]) -> String {
    crate::paths::without_cd(command, dirs).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_tool_labels_are_consistent_across_harnesses() {
        for (tool, names, title) in [
            (ToolKind::Bash, ["bash", "Bash"], "Bash"),
            (ToolKind::Read, ["read", "Read"], "Read"),
            (ToolKind::Edit, ["edit", "Edit"], "Edit"),
            (ToolKind::Write, ["write", "Write"], "Write"),
            (ToolKind::Grep, ["grep", "Grep"], "Grep"),
            (ToolKind::WebFetch, ["web_fetch", "WebFetch"], "WebFetch"),
            (
                ToolKind::WebSearch,
                ["web_search", "WebSearch"],
                "WebSearch",
            ),
        ] {
            for name in names {
                assert_eq!(tool_call_title(tool, name), title, "{name}");
            }
        }
        assert_eq!(tool_call_title(ToolKind::Glob, "find"), "Glob");
        assert_eq!(tool_call_title(ToolKind::Glob, "ls"), "List");
        assert_eq!(tool_call_title(ToolKind::Other, "bash"), "bash");
    }

    /// An MCP call's card lists its arguments, a string's lines as lines
    /// and anything else as JSON on one.
    #[test]
    fn an_mcp_call_lists_its_arguments() {
        let input = serde_json::json!({"commands": "a\nb\n", "n": 2, "opts": {"k": [1]}});
        // In the input's order, which serde_json may sort.
        let mut fields = input_fields(&input).unwrap();
        fields.sort();
        assert_eq!(
            fields,
            [
                ("commands".to_owned(), "a\nb".to_owned()),
                ("n".to_owned(), "2".to_owned()),
                ("opts".to_owned(), r#"{"k":[1]}"#.to_owned()),
            ]
        );
        assert_eq!(input_fields(&serde_json::json!({})), None);
        assert_eq!(input_fields(&serde_json::json!("text")), None);
    }

    /// A call whose input hasn't streamed in (null, `{}`, or missing its
    /// field) never prints "null" on its card.
    #[test]
    fn a_call_without_its_input_has_a_blank_summary() {
        for tool in [
            ToolKind::Bash,
            ToolKind::Read,
            ToolKind::Grep,
            ToolKind::Other,
        ] {
            assert_eq!(tool_arg(tool, &serde_json::Value::Null, &[]), "");
            assert_eq!(tool_arg(tool, &serde_json::json!({}), &[]), "");
        }
        let command = serde_json::json!({"command": "ls"});
        assert_eq!(tool_arg(ToolKind::Bash, &command, &[]), "ls");
        // Nor in its body: such a call has no input well.
        assert!(no_input(&serde_json::Value::Null));
        assert!(no_input(&serde_json::json!({})));
        assert!(!no_input(&command));
    }

    #[test]
    fn read_ranges_saturate_at_the_last_line_number() {
        for (offset, limit) in [(1, u64::MAX), (u64::MAX, 1), (u64::MAX, 2)] {
            let input = serde_json::json!({"file_path": "a.rs", "offset": offset, "limit": limit});
            assert_eq!(
                tool_arg(ToolKind::Read, &input, &[]),
                format!("a.rs:{offset}–{}", u64::MAX)
            );
        }
    }

    #[test]
    fn open_code_summaries_use_native_read_and_patch_paths() {
        use serde_json::{Value, json};
        let render = |name, input| {
            let (tool, input) = chasm_opencode::tool_fields(name, input, &Value::Null);
            tool_arg(tool, &input, &["/work".to_owned()])
        };
        assert_eq!(
            render(
                "read",
                json!({"path": "/work/smoke.txt", "offset": 3, "limit": 4})
            ),
            "smoke.txt:3–6"
        );
        assert_eq!(
            render(
                "apply_patch",
                json!({"patchText": concat!(
                    "*** Begin Patch\n",
                    "*** Update File: /work/old.txt\n",
                    "*** Move to: /work/new.txt\n",
                    "@@\n",
                    "+*** Add File: not-a-header.txt\n",
                    "*** Delete File: /work/discard.txt\n",
                    "*** End Patch",
                )})
            ),
            "old.txt, new.txt, discard.txt"
        );
    }

    /// A path reads from the session's directory, and a read in part says
    /// which lines.
    #[test]
    fn a_call_s_path_is_the_session_s_and_a_read_says_its_lines() {
        let dirs = ["/w/wt-1".to_owned()];
        let read = |input: serde_json::Value| tool_arg(ToolKind::Read, &input, &dirs);
        let path = "/w/wt-1/crates/app/src/rewind.rs";
        assert_eq!(
            read(serde_json::json!({"file_path": path})),
            "crates/app/src/rewind.rs"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 801, "limit": 400})),
            "crates/app/src/rewind.rs:801–1200"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 801})),
            "crates/app/src/rewind.rs:801–"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "limit": 50})),
            "crates/app/src/rewind.rs:1–50"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 1})),
            "crates/app/src/rewind.rs"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": "/elsewhere/a.rs"})),
            "/elsewhere/a.rs"
        );
        let edit = serde_json::json!({"file_path": "/w/wt-1/docs/ui.md"});
        assert_eq!(tool_arg(ToolKind::Edit, &edit, &dirs), "docs/ui.md");
        let listing = serde_json::json!({"path": "/w/wt-1/crates"});
        assert_eq!(tool_arg(ToolKind::Glob, &listing, &dirs), "crates");
        // Parts of one file are one file read.
        let parts = [
            serde_json::json!({"file_path": path, "offset": 1, "limit": 10}),
            serde_json::json!({"file_path": path, "offset": 11, "limit": 10}),
        ];
        assert_eq!(
            calls_sentence(parts.iter().map(|i| (ToolKind::Read, "Read", i, false))),
            "Read 1 file"
        );
    }
}
