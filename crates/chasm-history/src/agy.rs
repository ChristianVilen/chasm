//! Antigravity CLI's store (`~/.gemini/antigravity-cli`): where a
//! conversation's transcript is, how one of its lines reads, which
//! conversations agy still lists, and their titles and directories.
//!
//! A conversation keeps `brain/<id>/.system_generated/logs/`
//! `transcript_full.jsonl` and `transcript.jsonl`. Each line is one step:
//! `step_index`, `source`, `type`, `status`, `created_at`, `content`,
//! `thinking`, `tool_calls`, `model`, token counts, `error` and
//! `truncated_fields`. The short transcript cuts long fields, ending one
//! with `\n<truncated N bytes>`, and writes every tool argument as a JSON
//! encoded string (`"Path": "\"/a\""`, `"WaitMs": "5000"`); the full one
//! writes arguments as plain JSON values. Some agy builds write
//! `step_index` and token counts as strings, and `tool_calls` as one
//! string.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use chasm_model::ModelCall;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::adapters::{Metadata, parse_time};

/// The store under the user's home.
pub const STORE: &str = ".gemini/antigravity-cli";

/// Names a store to read instead of the user's, as for a demo.
pub const STORE_ENV: &str = "CHASM_AGY_STORE";

/// The store named by [`STORE_ENV`], else that of the user whose home is
/// [`crate::home`].
pub fn root() -> Option<PathBuf> {
    match std::env::var_os(STORE_ENV).filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => crate::home().map(|h| h.join(STORE)),
    }
}

/// Conversation `id`'s directory, which agy leaves behind when it cleans
/// the conversation.
pub fn brain(root: &Path, id: &str) -> PathBuf {
    root.join("brain").join(id)
}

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

/// The transcript of the conversation in `brain` to read: the full one,
/// else the short one, if either is a file.
pub fn transcript_in(brain: &Path) -> Option<PathBuf> {
    let logs = brain.join(".system_generated/logs");
    [Transcript::Full, Transcript::Short]
        .into_iter()
        .map(|t| logs.join(t.file_name()))
        .find(|p| p.is_file())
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

/// The conversations agy lists: those whose `conversations/<id>.db` or
/// `.pb` is there. `agy conversations clean` deletes those files and
/// leaves the brain directory. `None` if the directory can't be listed,
/// so which are listed isn't known.
pub fn listed(root: &Path) -> Option<HashSet<String>> {
    let entries = fs::read_dir(root.join("conversations")).ok()?;
    let mut ids = HashSet::new();
    for entry in entries {
        let path = entry.ok()?.path();
        let ext = path.extension().and_then(|e| e.to_str());
        if matches!(ext, Some("db" | "pb"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            ids.insert(stem.to_owned());
        }
    }
    Some(ids)
}

/// Whether agy still lists conversation `id`, as [`listed`] says, with
/// one look; `None` if there's no `conversations` directory.
pub fn is_listed(root: &Path, id: &str) -> Option<bool> {
    let dir = root.join("conversations");
    if !dir.is_dir() {
        return None;
    }
    Some(
        ["db", "pb"]
            .iter()
            .any(|ext| dir.join(format!("{id}.{ext}")).is_file()),
    )
}

/// Titles and directories of top-level conversations, from
/// `conversation_summaries.db`; `None` if it can't be read. With `id`,
/// only that conversation's.
pub fn metadata(root: &Path, id: Option<&str>) -> Option<Vec<Metadata>> {
    let db = root.join("conversation_summaries.db");
    if !db.is_file() {
        return None;
    }
    let read = || -> rusqlite::Result<Vec<Metadata>> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let conn = rusqlite::Connection::open_with_flags(&db, flags)?;
        conn.busy_timeout(std::time::Duration::from_millis(200))?;
        let select = "SELECT conversation_id, title, workspace_uris FROM conversation_summaries \
                      WHERE nesting_depth = 0";
        let mut stmt = match id {
            Some(_) => conn.prepare(&format!("{select} AND conversation_id = ?1"))?,
            None => conn.prepare(select)?,
        };
        let rows = stmt.query_map(rusqlite::params_from_iter(id), |r| {
            let id: String = r.get(0)?;
            let title: Option<String> = r.get(1)?;
            let uris: Option<String> = r.get(2)?;
            let cwd = uris
                .and_then(|u| serde_json::from_str::<Vec<String>>(&u).ok())
                .and_then(|u| u.into_iter().next())
                .and_then(|u| u.strip_prefix("file://").map(percent_decode));
            Ok(Metadata {
                native_id: id,
                title: title.filter(|t| !t.trim().is_empty()),
                cwd,
            })
        })?;
        rows.collect()
    };
    read().ok()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const PLANNER: &[u8] = b"PLANNER_RESPONSE";

/// The lines a file gained since the last read, read on from where it
/// stopped. A file replaced, cut short, or given up for another path is
/// read again from its start; a line agy is still writing is read once it
/// ends.
#[derive(Debug, Default)]
pub struct Tail {
    path: Option<PathBuf>,
    /// The file's identity and length when last read.
    stat: Option<(u64, u64, u64)>,
    /// Where the first line not read yet starts.
    offset: u64,
}

impl Tail {
    /// Calls `line` with each whole line `path` gained since the last
    /// read. Returns `true` if it read `path` from its start, and nothing
    /// read before counts.
    pub fn read(&mut self, path: &Path, mut line: impl FnMut(&[u8])) -> io::Result<bool> {
        let file = File::open(path)?;
        let stat = file_id(&file.metadata()?);
        let same_file = self.path.as_deref() == Some(path)
            && self
                .stat
                .is_some_and(|s| (s.0, s.1) == (stat.0, stat.1) && stat.2 >= self.offset);
        if !same_file {
            *self = Self {
                path: Some(path.to_owned()),
                ..Self::default()
            };
        }
        if self.stat == Some(stat) {
            return Ok(!same_file);
        }
        let mut file = BufReader::new(file);
        file.seek(SeekFrom::Start(self.offset))?;
        let mut rest = file.take(stat.2 - self.offset);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = rest.read_until(b'\n', &mut buf)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break;
            }
            self.offset += n as u64;
            line(&buf);
        }
        self.stat = Some(stat);
        Ok(!same_file)
    }
}

/// The latest model call one conversation's transcript records, read on
/// from where the last read stopped ([`Tail`]).
#[derive(Debug, Default)]
pub struct LatestCall {
    tail: Tail,
    call: Option<ModelCall>,
}

impl LatestCall {
    /// The latest call recorded in the conversation in `brain`, reading
    /// what was added since the last read.
    pub fn read(&mut self, brain: &Path) -> io::Result<Option<&ModelCall>> {
        let Some(path) = transcript_in(brain) else {
            *self = Self::default();
            return Ok(None);
        };
        let mut latest = None;
        let fresh = self.tail.read(&path, |line| {
            // Most lines are tool output, too long to decode for nothing.
            if line.windows(PLANNER.len()).any(|w| w == PLANNER)
                && let Some(call) = Step::decode(line).and_then(|s| s.model_call())
            {
                latest = Some(call);
            }
        })?;
        if fresh {
            self.call = None;
        }
        if latest.is_some() {
            self.call = latest;
        }
        Ok(self.call.as_ref())
    }
}

/// Where agy keeps conversation `id`'s own records of its subagents and
/// messages, under its brain directory.
pub fn system_dir(root: &Path, id: &str) -> PathBuf {
    brain(root, id).join(".system_generated")
}

/// The subagents conversation `id` started: `subagents/<child>.json`.
pub fn subagents_dir(root: &Path, id: &str) -> PathBuf {
    system_dir(root, id).join("subagents")
}

/// Conversation `id`'s inbox: one `<message id>.json` per message sent
/// to it, beside `read.json`, its read receipts.
pub fn inbox_dir(root: &Path, id: &str) -> PathBuf {
    system_dir(root, id).join("messages")
}

/// The name of an inbox's read receipts, which aren't a message.
pub const READ_RECEIPTS: &str = "read.json";

/// A message in a conversation's inbox: from another conversation (a
/// subagent's report, its parent's assignment), the user, the runtime
/// (`system`), or a background command (`<conversation>/task-<n>`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub recipient: String,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub source_metadata: SourceMetadata,
}

/// What sent a message: the conversation, and the tool call, if one did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceMetadata {
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub tool: Option<SourceTool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceTool {
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub tool_call: Option<SourceCall>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SourceCall {
    pub id: String,
    pub name: String,
}

impl Message {
    /// The message a file holds; `None` if it doesn't read as one, as
    /// while agy still writes it.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    /// When it was sent, in Unix milliseconds.
    pub fn at_ms(&self) -> Option<i64> {
        self.timestamp.as_deref().and_then(parse_time)
    }

    /// The tool call conversation `from` sent it with, if it did.
    pub fn call_from(&self, from: &str) -> Option<&SourceCall> {
        let tool = self.source_metadata.tool.as_ref()?;
        let by = tool.conversation_id.as_deref().unwrap_or(&self.sender);
        (self.sender == from && by == from)
            .then_some(tool.tool_call.as_ref())
            .flatten()
    }
}

/// What a conversation records of a subagent it started, in
/// `subagents/<child>.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRecord {
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// `SUBAGENT_STATE_ALIVE`, or `SUBAGENT_STATE_KILLED` once stopped.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub subagent_descriptor: Option<Descriptor>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Descriptor {
    #[serde(default)]
    pub role: Option<String>,
}

impl SubagentRecord {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    /// Whether its parent stopped it.
    pub fn killed(&self) -> bool {
        self.state.as_deref() == Some("SUBAGENT_STATE_KILLED")
    }
}

#[cfg(unix)]
fn file_id(meta: &fs::Metadata) -> (u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino(), meta.len())
}

#[cfg(not(unix))]
fn file_id(meta: &fs::Metadata) -> (u64, u64, u64) {
    (0, 0, meta.len())
}

#[cfg(test)]
mod tests;
