//! YAML parsing and display for `editor`.

pub use chasm_model::config::editor::{Editor, Fill, Place, Template};

use crate::yaml::{Kind, Node};
use crate::{boolean, command, scalar};

/// Reads `editor`: a command, or a mapping.
pub(crate) fn parse(node: &Node) -> Result<Editor, String> {
    let Kind::Map(fields) = &node.kind else {
        return Ok(Editor {
            command: Some(command(node)?),
            ..Editor::default()
        });
    };
    let mut editor = Editor::default();
    for field in fields.iter().filter(|f| !f.value.is_null()) {
        let value = &field.value;
        let result = match field.key.as_str() {
            "command" => command(value).map(|c| editor.command = Some(c)),
            "file" => command(value)
                .and_then(|c| Template::parse(&c))
                .map(|t| editor.file = Some(t)),
            "in" => scalar(value, "a place")
                .and_then(|text| Place::named(text.trim()))
                .map(|p| editor.place = p),
            "keep" => boolean(value).map(|k| editor.keep = k),
            "size" => crate::sections::size(value, true).map(|s| editor.size = Some(s)),
            _ => Err("unknown key; expected command, file, in, keep or size".to_owned()),
        };
        result.map_err(|e| format!("{}: {e}", field.key))?;
    }
    Ok(editor)
}

/// `editor` as `chasm config show` writes it; `None` when nothing is set.
pub(crate) fn show(editor: &Editor) -> Option<String> {
    if *editor == Editor::default() {
        return None;
    }
    let only_command = Editor {
        command: None,
        ..editor.clone()
    } == Editor::default();
    if only_command {
        return editor.command.clone();
    }
    let mut fields = Vec::new();
    if let Some(command) = &editor.command {
        fields.push(format!("command: {}", flow_scalar(command)));
    }
    if let Some(file) = &editor.file {
        fields.push(format!("file: {}", flow_scalar(&file.text)));
    }
    if editor.place != Place::Auto {
        fields.push(format!("in: {}", editor.place.name()));
    }
    if editor.keep {
        fields.push("keep: true".to_owned());
    }
    if let Some(size) = &editor.size {
        fields.push(format!("size: {}", crate::popups::show_size(size)));
    }
    Some(format!("{{ {} }}", fields.join(", ")))
}

/// `text` as a value in a YAML flow mapping: double-quoted unless it
/// reads back as itself unquoted.
fn flow_scalar(text: &str) -> String {
    let plain = !text.is_empty()
        && text.trim() == text
        && !text.starts_with(|c: char| "-?!&*|>%@`'\"".contains(c))
        && !text.contains(|c: char| "{}[],#:'\"".contains(c) || c.is_control());
    if plain {
        return text.to_owned();
    }
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
