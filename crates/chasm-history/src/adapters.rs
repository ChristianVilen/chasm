//! One [`Adapter`] per harness: where its transcripts are, how a line of
//! one reads into [`Parsed`], and how a session of it continues.
//!
//! Lines are decoded into structs naming only the fields used, so the
//! bulk of a transcript (tool output, request dumps) is skipped by the
//! JSON scanner without being built.

use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::de::{self, Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::{Harness, Parsed, Resume, Role, SessionRef, Source, home};

/// What an adapter carries from one line of a file to the next, kept with
/// the file's cursor so an append is read on from where it was left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineState {
    /// Claude: the last assistant text indexed, as its message ID and a
    /// hash of the text, so a streamed message repeating it is skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<(String, u64)>,
    /// Claude: the user named the session; generated titles no longer
    /// replace that name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub named: bool,
}

/// A session's name and directory, kept by its harness outside its
/// transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub native_id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
}

pub trait Adapter: Send + Sync {
    fn harness(&self) -> Harness;

    /// Appends every transcript of the harness to `out`. A missing root
    /// is no transcripts.
    fn discover(&self, out: &mut Vec<Source>);

    /// Reads one line, without its newline, into `out`. A line that isn't
    /// JSON, or that says nothing indexed, leaves it as it was.
    fn line(&self, line: &[u8], state: &mut LineState, out: &mut Parsed);

    /// Sessions' names and directories the harness keeps outside its
    /// transcripts, read once per discovery.
    fn metadata(&self) -> Vec<Metadata> {
        Vec::new()
    }

    /// Whether the harness may change a transcript's earlier bytes in
    /// place, so an append is trusted only once every byte read before is
    /// checked.
    fn rewrites_in_place(&self) -> bool {
        false
    }

    fn resume(&self, session: &SessionRef<'_>) -> Resume;
}

/// Every harness's adapter, its files found under the user's home or the
/// directories the harness's own variables name.
pub fn adapters() -> Vec<Box<dyn Adapter>> {
    let Some(home) = home() else {
        return Vec::new();
    };
    let env_dir = |var: &str| {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    vec![
        Box::new(Claude {
            root: env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
        }),
        Box::new(Pi {
            root: env_dir("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi/agent")),
        }),
        Box::new(Agy {
            root: home.join(".gemini/antigravity-cli"),
        }),
        Box::new(Codex {
            root: env_dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
        }),
    ]
}

/// The adapter of `harness` among [`adapters`].
pub fn adapter(harness: Harness) -> Option<Box<dyn Adapter>> {
    adapters().into_iter().find(|a| a.harness() == harness)
}

/// The entries of `dir`, or none if it can't be listed.
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e == ext)
}

fn stem(path: &Path) -> Option<String> {
    path.file_stem()?.to_str().map(str::to_owned)
}

/// Message content: a string, or blocks of which only the text blocks
/// are kept.
#[derive(Debug, Default)]
struct Content(Vec<(String, String)>);

impl Content {
    /// The text of blocks of a type in `kinds`, a string counting as text.
    fn text(&self, kinds: &[&str]) -> String {
        self.text_where(kinds, |_| true)
    }

    /// [`Self::text`] of the blocks whose text passes `keep`.
    fn text_where(&self, kinds: &[&str], keep: impl Fn(&str) -> bool) -> String {
        let mut out = String::new();
        for (kind, text) in &self.0 {
            if kinds.contains(&kind.as_str()) && keep(text) {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(text);
            }
        }
        out
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Content;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a string or content blocks")
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Content, E> {
                Ok(Content(vec![("text".to_owned(), s.to_owned())]))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Content, E> {
                Ok(Content::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Content, A::Error> {
                #[derive(Deserialize)]
                struct Block {
                    #[serde(rename = "type", default)]
                    kind: Option<String>,
                    #[serde(default)]
                    text: Option<String>,
                }
                let mut out = Vec::new();
                while let Some(block) = seq.next_element::<Option<Block>>()? {
                    if let Some(Block {
                        kind: Some(kind),
                        text: Some(text),
                    }) = block
                    {
                        out.push((kind, text));
                    }
                }
                Ok(Content(out))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Content, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Content::default())
            }
        }
        d.deserialize_any(V)
    }
}

/// Unix milliseconds of an RFC 3339 UTC time such as
/// `2026-12-06T06:51:11.998Z`; offsets other than `Z` are honoured.
pub fn parse_time(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse().ok() };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut ms = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = &s[start..i];
        let digits: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = digits.parse().ok()?;
    }
    let offset_min = match b.get(i) {
        Some(b'Z') | None => 0,
        Some(sign @ (b'+' | b'-')) => {
            let oh = num(i + 1..i + 3)?;
            let om = num(i + 4..i + 6)?;
            let o = oh * 60 + om;
            if *sign == b'+' { o } else { -o }
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + se - offset_min * 60;
    Some(secs * 1000 + ms)
}

fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Whether bytes `needle` occur in `hay`.
fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------- Claude

/// Claude Code: `<config>/projects/<cwd slug>/<session uuid>.jsonl`.
pub struct Claude {
    pub root: PathBuf,
}

/// Prompts Claude Code writes as user lines that the user didn't type.
const CLAUDE_GENERATED: &[&str] = &[
    "<local-command",
    "<command-",
    "<task-notification",
    "<system-reminder",
    "<bash-",
    "<user-prompt-submit-hook",
    "Caveat: ",
    "This session is being continued",
    "[Request interrupted",
];

impl Adapter for Claude {
    fn harness(&self) -> Harness {
        Harness::Claude
    }

    fn discover(&self, out: &mut Vec<Source>) {
        for dir in entries(&self.root.join("projects")) {
            for path in entries(&dir) {
                if has_ext(&path, "jsonl") {
                    out.push(Source {
                        harness: Harness::Claude,
                        native_id: stem(&path),
                        path,
                        compressed: false,
                    });
                }
            }
        }
    }

    fn line(&self, line: &[u8], state: &mut LineState, out: &mut Parsed) {
        // Most bytes are tool output and tool calls; lines with no text
        // block are skipped before they are decoded.
        if contains(line, br#""tool_result""#) && !contains(line, br#""type":"text""#) {
            return;
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Line<'a> {
            #[serde(rename = "type", borrow)]
            kind: Option<Cow<'a, str>>,
            #[serde(default)]
            is_sidechain: bool,
            #[serde(default)]
            is_meta: bool,
            #[serde(borrow)]
            session_id: Option<Cow<'a, str>>,
            #[serde(borrow)]
            cwd: Option<Cow<'a, str>>,
            #[serde(borrow)]
            timestamp: Option<Cow<'a, str>>,
            message: Option<Message>,
            ai_title: Option<String>,
            custom_title: Option<String>,
            summary: Option<String>,
        }
        #[derive(Deserialize)]
        struct Message {
            id: Option<String>,
            content: Option<Content>,
        }
        let Ok(l) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        if out.native_id.is_none() {
            out.native_id = l.session_id.map(Cow::into_owned);
        }
        if out.cwd.is_none() {
            out.cwd = l.cwd.map(Cow::into_owned);
        }
        let at = l.timestamp.as_deref().and_then(parse_time);
        match l.kind.as_deref() {
            Some("custom-title") => {
                if let Some(t) = l.custom_title.filter(|t| !t.trim().is_empty()) {
                    state.named = true;
                    out.title = Some(t);
                }
            }
            Some("ai-title") if !state.named => {
                if let Some(t) = l.ai_title.filter(|t| !t.trim().is_empty()) {
                    out.title = Some(t);
                }
            }
            Some("summary") if !state.named && out.title.is_none() => {
                out.title = l.summary.filter(|t| !t.trim().is_empty());
            }
            Some("user") if !l.is_sidechain && !l.is_meta => {
                let Some(content) = l.message.and_then(|m| m.content) else {
                    return;
                };
                let text = content.text_where(&["text"], |t| {
                    let t = t.trim_start();
                    !CLAUDE_GENERATED.iter().any(|p| t.starts_with(p))
                });
                out.push(Role::User, at, &text);
            }
            Some("assistant") if !l.is_sidechain => {
                let Some(m) = l.message else { return };
                let text = m.content.map(|c| c.text(&["text"])).unwrap_or_default();
                if text.trim().is_empty() {
                    out.saw(at);
                    return;
                }
                let key = (m.id.unwrap_or_default(), fnv(&text));
                if state.last_reply.as_ref() == Some(&key) {
                    return;
                }
                state.last_reply = Some(key);
                out.push(Role::Assistant, at, &text);
            }
            _ => out.saw(at),
        }
    }

    fn resume(&self, session: &SessionRef<'_>) -> Resume {
        Resume::Claude {
            native_id: session.native_id.to_owned(),
        }
    }
}

// ---------------------------------------------------------------- Pi

/// Pi: `<agent dir>/sessions/--<cwd slug>--/<time>_<session uuid>.jsonl`.
/// Pi may rewrite a file in place rather than append to it.
pub struct Pi {
    pub root: PathBuf,
}

impl Adapter for Pi {
    fn harness(&self) -> Harness {
        Harness::Pi
    }

    fn discover(&self, out: &mut Vec<Source>) {
        for dir in entries(&self.root.join("sessions")) {
            for path in entries(&dir) {
                if has_ext(&path, "jsonl") {
                    let native_id =
                        stem(&path).and_then(|s| s.rsplit_once('_').map(|(_, id)| id.to_owned()));
                    out.push(Source {
                        harness: Harness::Pi,
                        native_id,
                        path,
                        compressed: false,
                    });
                }
            }
        }
    }

    fn line(&self, line: &[u8], _state: &mut LineState, out: &mut Parsed) {
        #[derive(Deserialize)]
        struct Line<'a> {
            #[serde(rename = "type", borrow)]
            kind: Option<Cow<'a, str>>,
            id: Option<String>,
            cwd: Option<String>,
            name: Option<String>,
            #[serde(borrow)]
            timestamp: Option<Cow<'a, str>>,
            message: Option<Message>,
        }
        #[derive(Deserialize)]
        struct Message {
            role: Option<String>,
            content: Option<Content>,
        }
        let Ok(l) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        let at = l.timestamp.as_deref().and_then(parse_time);
        match l.kind.as_deref() {
            Some("session") => {
                out.native_id = l.id.or(out.native_id.take());
                out.cwd = l.cwd.or(out.cwd.take());
                out.saw(at);
            }
            Some("session_info") => {
                if let Some(name) = l.name.filter(|n| !n.trim().is_empty()) {
                    out.title = Some(name);
                }
            }
            Some("message") => {
                let Some(m) = l.message else { return };
                let role = match m.role.as_deref() {
                    Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    _ => return out.saw(at),
                };
                let text = m.content.map(|c| c.text(&["text"])).unwrap_or_default();
                if text.trim().is_empty() {
                    out.saw(at);
                } else {
                    out.push(role, at, &text);
                }
            }
            _ => out.saw(at),
        }
    }

    fn rewrites_in_place(&self) -> bool {
        true
    }

    fn resume(&self, session: &SessionRef<'_>) -> Resume {
        Resume::Command {
            argv: vec![
                "pi".to_owned(),
                "--session".to_owned(),
                session.path.to_string_lossy().into_owned(),
            ],
        }
    }
}

// ---------------------------------------------------------------- agy

/// Antigravity CLI: `brain/<conversation uuid>/.system_generated/logs/`
/// `transcript_full.jsonl`, or `transcript.jsonl`, which shortens long
/// messages. Titles and directories are in `conversation_summaries.db`.
pub struct Agy {
    pub root: PathBuf,
}

/// Cuts a prompt out of the envelope agy wraps it in.
fn agy_request(content: &str) -> &str {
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

impl Adapter for Agy {
    fn harness(&self) -> Harness {
        Harness::Agy
    }

    fn discover(&self, out: &mut Vec<Source>) {
        for dir in entries(&self.root.join("brain")) {
            let logs = dir.join(".system_generated/logs");
            let full = logs.join("transcript_full.jsonl");
            let path = if full.is_file() {
                full
            } else {
                let short = logs.join("transcript.jsonl");
                if !short.is_file() {
                    continue;
                }
                short
            };
            out.push(Source {
                harness: Harness::Agy,
                native_id: dir.file_name().and_then(|n| n.to_str()).map(str::to_owned),
                path,
                compressed: false,
            });
        }
    }

    fn line(&self, line: &[u8], _state: &mut LineState, out: &mut Parsed) {
        #[derive(Deserialize)]
        struct Line<'a> {
            #[serde(borrow)]
            source: Option<Cow<'a, str>>,
            #[serde(rename = "type", borrow)]
            kind: Option<Cow<'a, str>>,
            #[serde(borrow)]
            created_at: Option<Cow<'a, str>>,
            content: Option<String>,
        }
        let Ok(l) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        let at = l.created_at.as_deref().and_then(parse_time);
        match (l.source.as_deref(), l.kind.as_deref(), l.content) {
            (Some("USER_EXPLICIT"), Some("USER_INPUT"), Some(c)) => {
                out.push(Role::User, at, agy_request(&c));
            }
            (Some("MODEL"), Some("PLANNER_RESPONSE"), Some(c)) => {
                out.push(Role::Assistant, at, &c);
            }
            _ => out.saw(at),
        }
    }

    fn metadata(&self) -> Vec<Metadata> {
        let db = self.root.join("conversation_summaries.db");
        if !db.is_file() {
            return Vec::new();
        }
        let read = || -> rusqlite::Result<Vec<Metadata>> {
            use rusqlite::OpenFlags;
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
            let uri = format!("file:{}?mode=ro", db.display());
            let conn = rusqlite::Connection::open_with_flags(uri, flags)?;
            conn.busy_timeout(std::time::Duration::from_millis(200))?;
            let mut stmt = conn.prepare(
                "SELECT conversation_id, title, workspace_uris FROM conversation_summaries \
                 WHERE nesting_depth = 0",
            )?;
            let rows = stmt.query_map([], |r| {
                let id: String = r.get(0)?;
                let title: String = r.get(1)?;
                let uris: String = r.get(2)?;
                let cwd = serde_json::from_str::<Vec<String>>(&uris)
                    .ok()
                    .and_then(|u| u.into_iter().next())
                    .and_then(|u| u.strip_prefix("file://").map(percent_decode));
                Ok(Metadata {
                    native_id: id,
                    title: Some(title).filter(|t| !t.trim().is_empty()),
                    cwd,
                })
            })?;
            rows.collect()
        };
        read().unwrap_or_default()
    }

    fn resume(&self, session: &SessionRef<'_>) -> Resume {
        Resume::Command {
            argv: vec![
                "agy".to_owned(),
                "--conversation".to_owned(),
                session.native_id.to_owned(),
            ],
        }
    }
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

// ---------------------------------------------------------------- Codex

/// Codex: `sessions/YYYY/MM/DD/rollout-<time>-<uuid>.jsonl`, older ones
/// zstd-compressed as `.jsonl.zst`, and `archived_sessions/`.
pub struct Codex {
    pub root: PathBuf,
}

/// The session ID at the end of a rollout file's name.
fn rollout_id(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let name = name.strip_suffix(".jsonl")?;
    // A UUID is the last 36 characters.
    let id = name.get(name.len().checked_sub(36)?..)?;
    (id.len() == 36 && id.as_bytes()[8] == b'-').then(|| id.to_owned())
}

impl Codex {
    fn rollouts(dir: &Path, depth: u32, out: &mut Vec<Source>) {
        for path in entries(dir) {
            if depth > 0 {
                if path.is_dir() {
                    Self::rollouts(&path, depth - 1, out);
                }
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("rollout-") {
                continue;
            }
            let compressed = name.ends_with(".jsonl.zst");
            if compressed || name.ends_with(".jsonl") {
                out.push(Source {
                    harness: Harness::Codex,
                    native_id: rollout_id(&path),
                    path,
                    compressed,
                });
            }
        }
    }
}

/// Text Codex sends as user messages that the user didn't type: its
/// context blocks, tagged in snake_case or kebab-case (unlike the markup a
/// prompt may start with), image wrappers and a few fixed lines.
fn codex_generated(text: &str) -> bool {
    const FIXED: &[&str] = &["# AGENTS.md instructions", "<no retained ", "</"];
    let t = text.trim_start();
    if FIXED.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    let Some(rest) = t.strip_prefix('<') else {
        return false;
    };
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    let closed = after.starts_with(|c: char| c == '>' || c.is_whitespace());
    closed && (name.contains(['_', '-']) || matches!(name, "image" | "skill"))
}

impl Adapter for Codex {
    fn harness(&self) -> Harness {
        Harness::Codex
    }

    fn discover(&self, out: &mut Vec<Source>) {
        Self::rollouts(&self.root.join("sessions"), 3, out);
        Self::rollouts(&self.root.join("archived_sessions"), 0, out);
    }

    fn line(&self, line: &[u8], _state: &mut LineState, out: &mut Parsed) {
        #[derive(Deserialize)]
        struct Line<'a> {
            #[serde(rename = "type", borrow)]
            kind: Option<Cow<'a, str>>,
            #[serde(borrow)]
            timestamp: Option<Cow<'a, str>>,
            payload: Option<Payload>,
        }
        #[derive(Deserialize)]
        struct Payload {
            #[serde(rename = "type")]
            kind: Option<String>,
            id: Option<String>,
            cwd: Option<String>,
            role: Option<String>,
            content: Option<Content>,
        }
        // Tool calls and their output carry no text the user reads.
        if contains(line, br#""payload":{"type":"custom_tool_call"#)
            || contains(line, br#""payload":{"type":"function_call"#)
        {
            return;
        }
        let Ok(l) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        let at = l.timestamp.as_deref().and_then(parse_time);
        let Some(p) = l.payload else {
            return out.saw(at);
        };
        match (l.kind.as_deref(), p.kind.as_deref()) {
            (Some("session_meta"), _) => {
                out.native_id = p.id.or(out.native_id.take());
                out.cwd = p.cwd.or(out.cwd.take());
                out.saw(at);
            }
            (Some("response_item"), Some("message")) => {
                let Some(content) = p.content else { return };
                match p.role.as_deref() {
                    Some("user") => {
                        let text = content.text_where(&["input_text"], |t| !codex_generated(t));
                        out.push(Role::User, at, &text);
                    }
                    Some("assistant") => {
                        out.push(Role::Assistant, at, &content.text(&["output_text"]));
                    }
                    _ => out.saw(at),
                }
            }
            _ => out.saw(at),
        }
    }

    fn resume(&self, session: &SessionRef<'_>) -> Resume {
        Resume::Command {
            argv: vec![
                "codex".to_owned(),
                "resume".to_owned(),
                session.native_id.to_owned(),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
