use super::*;
pub(in crate::chat) use chasm_model::mcp_title;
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
