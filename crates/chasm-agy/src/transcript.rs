//! agy's transcripts, as the lines its store writes: which file a
//! transcript is, and how one of its steps reads.
//!
//! A conversation keeps `brain/<id>/.system_generated/logs/`
//! `transcript_full.jsonl` and `transcript.jsonl`. Each line is one step:
//! `step_index`, `source`, `type`, `status`, `created_at`, `content`,
//! `thinking`, `tool_calls`, `model`, token counts, `exit_code`, `error`
//! and `truncated_fields`. The short transcript cuts long fields, ending
//! one with `\n<truncated N bytes>`, and writes every tool argument as a
//! JSON encoded string (`"Path": "\"/a\""`, `"WaitMs": "5000"`); the full
//! one writes arguments as plain JSON values. Some agy builds write
//! `step_index` and token counts as strings, and `tool_calls` as one
//! string.

use std::borrow::Cow;
use std::path::Path;

use chasm_model::{ModelCall, parse_time};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

/// Which of a conversation's transcripts a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transcript {
    /// `transcript_full.jsonl`.
    Full,
    /// `transcript.jsonl`: long fields cut, tool arguments JSON-encoded.
    Short,
}

impl Transcript {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Full => "transcript_full.jsonl",
            Self::Short => "transcript.jsonl",
        }
    }

    /// Which one `path` is, by its name.
    pub fn of(path: &Path) -> Self {
        if path
            .file_name()
            .is_some_and(|n| n == Self::Short.file_name())
        {
            Self::Short
        } else {
            Self::Full
        }
    }
}

/// One step of a transcript. Text fields borrow from the line where they
/// can; the fields agy has written in more than one shape are kept raw
/// and read by the methods, so a field of an unexpected shape costs that
/// field alone.
#[derive(Debug, Deserialize)]
pub struct Step<'a> {
    #[serde(borrow, default)]
    step_index: Option<&'a RawValue>,
    #[serde(borrow, default)]
    pub source: Option<Cow<'a, str>>,
    #[serde(rename = "type", borrow, default)]
    pub kind: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub status: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub created_at: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub content: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub thinking: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub model: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    input_tokens: Option<&'a RawValue>,
    #[serde(borrow, default)]
    cache_read_tokens: Option<&'a RawValue>,
    #[serde(borrow, default)]
    output_tokens: Option<&'a RawValue>,
    #[serde(borrow, default)]
    pub error: Option<Cow<'a, str>>,
    /// A command's exit status, on the step of its result.
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(borrow, default)]
    tool_calls: Option<&'a RawValue>,
    #[serde(default)]
    pub truncated_fields: Vec<String>,
}

/// A step's tool calls.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolCalls {
    Calls(Vec<ToolCall>),
    /// Written as one string (a Python repr of the list), kept as it is.
    Text(String),
}

impl ToolCalls {
    /// The tools called, in order. Read out of a [`Self::Text`] where it
    /// names them as `'name': '<tool>'`.
    pub fn names(&self) -> Vec<String> {
        match self {
            Self::Calls(calls) => calls.iter().map(|c| c.name.clone()).collect(),
            Self::Text(text) => {
                const KEY: &str = "'name': '";
                let mut names = Vec::new();
                let mut rest = text.as_str();
                while let Some(at) = rest.find(KEY) {
                    rest = &rest[at + KEY.len()..];
                    let Some(end) = rest.find('\'') else { break };
                    names.push(rest[..end].to_owned());
                    rest = &rest[end..];
                }
                names
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub name: String,
    /// Each argument as a plain JSON value, whichever transcript it was
    /// read from.
    pub args: Map<String, Value>,
}

impl<'a> Step<'a> {
    /// The step a line holds; `None` if it isn't a JSON object.
    pub fn decode(line: &'a [u8]) -> Option<Self> {
        serde_json::from_slice(line).ok()
    }

    pub fn step_index(&self) -> Option<u64> {
        count(self.step_index)
    }

    /// When the step was written, in Unix milliseconds.
    pub fn at_ms(&self) -> Option<i64> {
        self.created_at.as_deref().and_then(parse_time)
    }

    fn is(&self, source: &str, kind: &str) -> bool {
        self.source.as_deref() == Some(source) && self.kind.as_deref() == Some(kind)
    }

    /// A prompt the user typed.
    pub fn is_user_input(&self) -> bool {
        self.is("USER_EXPLICIT", "USER_INPUT")
    }

    /// A model call: its reply, thinking and tool calls.
    pub fn is_model_call(&self) -> bool {
        self.is("MODEL", "PLANNER_RESPONSE")
    }

    /// The prompt of a [`Self::is_user_input`] step, out of the envelope
    /// agy wraps it in.
    pub fn user_request(&self) -> Option<&str> {
        self.content.as_deref().map(user_request)
    }

    /// The model and tokens of a [`Self::is_model_call`] step that reports
    /// any.
    pub fn model_call(&self) -> Option<ModelCall> {
        if !self.is_model_call() {
            return None;
        }
        let call = ModelCall {
            step: self.step_index(),
            model: self.model.as_deref().map(str::to_owned),
            input_tokens: count(self.input_tokens),
            cache_read_tokens: count(self.cache_read_tokens),
            output_tokens: count(self.output_tokens),
        };
        let reported = call.model.is_some()
            || call.input_tokens.is_some()
            || call.cache_read_tokens.is_some()
            || call.output_tokens.is_some();
        reported.then_some(call)
    }

    /// The step's tool calls, read as `transcript` writes them; `None` if
    /// it has none or they don't read.
    pub fn tool_calls(&self, transcript: Transcript) -> Option<ToolCalls> {
        #[derive(Deserialize)]
        struct Call {
            name: String,
            #[serde(default)]
            args: Map<String, Value>,
        }
        let raw = self.tool_calls?;
        if let Ok(text) = serde_json::from_str::<String>(raw.get()) {
            return Some(ToolCalls::Text(text));
        }
        let calls = serde_json::from_str::<Vec<Call>>(raw.get()).ok()?;
        Some(ToolCalls::Calls(
            calls
                .into_iter()
                .map(|c| ToolCall {
                    name: c.name,
                    args: match transcript {
                        Transcript::Full => c.args,
                        Transcript::Short => c
                            .args
                            .into_iter()
                            .map(|(k, v)| (k, decode_arg(v)))
                            .collect(),
                    },
                })
                .collect(),
        ))
    }
}

/// A count written as a number or as a string of digits.
fn count(raw: Option<&RawValue>) -> Option<u64> {
    let raw = raw?.get();
    raw.parse().ok().or_else(|| {
        serde_json::from_str::<String>(raw)
            .ok()?
            .trim()
            .parse()
            .ok()
    })
}

/// Marks where the short transcript cut a field.
const TRUNCATED: &str = "\n<truncated ";

/// A short transcript's tool argument, a JSON value written as a string,
/// as that value. One the transcript cut (`"\"abc\n<truncated 9 bytes>"`)
/// is the string it starts, with the marker kept; one that doesn't read
/// stays the string it is.
fn decode_arg(v: Value) -> Value {
    let Value::String(s) = v else {
        return v;
    };
    if let Ok(v) = serde_json::from_str(&s) {
        return v;
    }
    let Some(cut) = s.rfind(TRUNCATED) else {
        return Value::String(s);
    };
    let (head, marker) = s.split_at(cut);
    let Some(body) = head.strip_prefix('"') else {
        return Value::String(s);
    };
    // The cut may split an escape: drop backslashes it leaves dangling.
    let mut body = body;
    loop {
        if let Ok(text) = serde_json::from_str::<String>(&format!("\"{body}\"")) {
            return Value::String(text + marker);
        }
        match body.rfind('\\') {
            Some(at) if body.len() - at <= 6 => body = &body[..at],
            _ => return Value::String(s),
        }
    }
}

/// Cuts a prompt out of the `<USER_REQUEST>` envelope agy wraps it in.
fn user_request(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    match content.find(OPEN) {
        Some(start) => {
            let rest = &content[start + OPEN.len()..];
            rest.rfind(CLOSE).map_or(rest, |end| &rest[..end])
        }
        None => content,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_cut_argument_inside_an_escape_drops_the_dangling_backslash() {
        assert_eq!(
            decode_arg(json!("\"a\\nb\\\n<truncated 3 bytes>")),
            json!("a\nb\n<truncated 3 bytes>")
        );
        // Not JSON and not cut: left alone.
        assert_eq!(decode_arg(json!("[{\"a\":")), json!("[{\"a\":"));
    }
}
