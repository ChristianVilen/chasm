//! What each harness's logs say its model calls used.
//!
//! A log is any file of a session that tells of model calls: its
//! transcript, and those of its subagents, which the history doesn't list.
//! [`logs`] finds them, and [`line`] reads one line of one into a [`Call`]
//! if it tells of one. A call has a key that stays the same wherever it is
//! written: a fork's log repeats the calls of its source, and a transcript
//! repeats a call for each part of its reply, with its tokens so far.
//!
//! - **Claude**: a call's message carries its tokens, which of the cache
//!   writes last an hour among them, and no cost. Subagents' transcripts are
//!   in a directory named as the session, beside its transcript.
//! - **Codex**: after each call the thread's total and the call's own tokens,
//!   told apart by both together and the turn. A fork copies its source's
//!   lines under new times, but keeps the turns' IDs. Its input includes what
//!   was cached. A subagent's thread names the one that started it.
//! - **Pi**: a call's message carries its tokens and cost. So do the entries
//!   of compactions and summaries of branches, results of tools that called
//!   a model, and entries of type `usage`, of which only the last names its
//!   model. The cost is 0 for a model whose price Pi doesn't know.
//! - **Antigravity**: a call's step carries its tokens. A subagent is
//!   a conversation of its own, which only the one that started it tells of
//!   ([`agy_parents`]).
//! - **OpenCode**: keeps its messages in a database ([`opencode`]).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chasm_model::parse_time;
use memchr::memmem;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::adapters::{Adapter, Stores};
use crate::{Harness, Source};

/// The tokens of one model call, or of several together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Input neither read from the cache nor written to it.
    pub input: u64,
    pub cache_read: u64,
    /// Input written to the cache, `cache_write_1h` included.
    pub cache_write: u64,
    /// What was written to be kept for an hour rather than minutes.
    pub cache_write_1h: u64,
    pub output: u64,
}

impl Tokens {
    pub fn is_zero(&self) -> bool {
        self.input + self.cache_read + self.cache_write + self.output == 0
    }
}

/// One model call.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// The same wherever the call is written.
    pub key: i64,
    pub at_ms: i64,
    /// '' where the log doesn't name it.
    pub model: String,
    pub tokens: Tokens,
    /// Whether the provider served it faster, at a price of its own; `None`
    /// if at a speed whose price isn't known.
    pub fast: Option<bool>,
    /// What the harness says it cost.
    pub cost_usd: Option<f64>,
}

/// What a log's lines so far say of those after them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The harness's ID of the session that started this one as a subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Codex: the model of the calls that follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// Codex: the turn that the calls that follow are of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<String>,
    /// Codex: what tells the counts of the call before, which the next turn
    /// may repeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    counts: Option<i64>,
    /// Codex: the service tier of the calls that follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tier: Option<String>,
}

/// Every log there is, of the harnesses that keep files, with the ID of the
/// session whose calls it tells of.
pub fn logs(adapters: &[Box<dyn Adapter>], stores: &Stores) -> Vec<Source> {
    let mut out = Vec::new();
    for adapter in adapters {
        adapter.discover(&mut out);
    }
    out.retain(|s| s.native_id.as_deref().is_some_and(crate::native_id_ok));
    for root in stores.roots(Harness::Claude) {
        for project in dirs(&root.join("projects")) {
            for session in dirs(&project) {
                let Some(id) = session.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if crate::native_id_ok(id) {
                    nested(&session.join("subagents"), id, 4, &mut out);
                }
            }
        }
    }
    out
}

/// The conversation that started each of Antigravity's subagents, by the
/// subagent's, in the store at `root`.
pub fn agy_parents(root: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for brain in dirs(&root.join("brain")) {
        let Some(parent) = brain.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let children = std::fs::read_dir(crate::agy::subagents_dir(root, parent));
        for child in children.into_iter().flatten().flatten() {
            if let Some(child) = (child.file_name().to_str())
                .and_then(|n| n.strip_suffix(".json"))
                .filter(|id| crate::native_id_ok(id))
            {
                out.insert(child.to_owned(), parent.to_owned());
            }
        }
    }
    out
}

fn dirs(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// The transcripts of the subagents of Claude session `id` in `dir`, up to
/// `depth` directories down.
fn nested(dir: &Path, id: &str, depth: u32, out: &mut Vec<Source>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if depth > 0 {
                nested(&path, id, depth - 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            out.push(Source {
                harness: Harness::Claude,
                path,
                compressed: false,
                native_id: Some(id.to_owned()),
            });
        }
    }
}

fn key(parts: &[&str]) -> i64 {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let hash = hash.finalize();
    i64::from_le_bytes(hash[..8].try_into().expect("a hash is longer"))
}

/// The call that `line` of `source` tells of, if it tells of one.
pub fn line(source: &Source, line: &[u8], state: &mut State) -> Option<Call> {
    let call = match source.harness {
        Harness::Claude => claude(line, state),
        Harness::Codex => codex(source, line, state),
        Harness::Pi => pi(line, state),
        Harness::Agy => agy(source, line),
        Harness::OpenCode => None,
    };
    call.filter(|c| !c.tokens.is_zero())
}

fn has(line: &[u8], needle: &str) -> bool {
    memmem::find(line, needle.as_bytes()).is_some()
}

fn claude(line: &[u8], state: &mut State) -> Option<Call> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(rename = "type", borrow)]
        kind: Cow<'a, str>,
        #[serde(borrow, default)]
        timestamp: Cow<'a, str>,
        #[serde(borrow, default)]
        cwd: Option<Cow<'a, str>>,
        #[serde(borrow)]
        message: Message<'a>,
    }
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow, default)]
        id: Cow<'a, str>,
        #[serde(borrow, default)]
        model: Cow<'a, str>,
        #[serde(default)]
        usage: Usage,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Usage {
        input_tokens: u64,
        cache_read_input_tokens: u64,
        cache_creation_input_tokens: u64,
        output_tokens: u64,
        cache_creation: Option<Writes>,
        speed: Option<String>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Writes {
        ephemeral_1h_input_tokens: u64,
    }
    if !has(line, "\"assistant\"") || !has(line, "\"usage\"") {
        return None;
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let message = line.message;
    // Claude's own words, such as an error's, call no model.
    if line.kind != "assistant" || message.id.is_empty() || message.model == "<synthetic>" {
        return None;
    }
    if state.cwd.is_none() {
        state.cwd = line.cwd.map(Cow::into_owned);
    }
    let usage = message.usage;
    let fast = Some(usage.speed.as_deref() == Some("fast"));
    Some(Call {
        key: key(&["claude", &message.id]),
        at_ms: parse_time(&line.timestamp)?,
        model: message.model.into_owned(),
        tokens: Tokens {
            input: usage.input_tokens,
            cache_read: usage.cache_read_input_tokens,
            cache_write: usage.cache_creation_input_tokens,
            cache_write_1h: (usage
                .cache_creation
                .unwrap_or_default()
                .ephemeral_1h_input_tokens)
                .min(usage.cache_creation_input_tokens),
            output: usage.output_tokens,
        },
        fast,
        cost_usd: None,
    })
}

fn codex(source: &Source, line: &[u8], state: &mut State) -> Option<Call> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(borrow, default)]
        timestamp: Cow<'a, str>,
        #[serde(rename = "type", borrow, default)]
        kind: Cow<'a, str>,
        #[serde(borrow)]
        payload: Payload<'a>,
    }
    #[derive(Deserialize)]
    struct Payload<'a> {
        #[serde(borrow, default)]
        cwd: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        model: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        turn_id: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        parent_thread_id: Option<Cow<'a, str>>,
        #[serde(default)]
        info: Option<Info>,
        #[serde(borrow, default)]
        thread_settings: Option<Settings<'a>>,
    }
    #[derive(Deserialize)]
    struct Settings<'a> {
        #[serde(borrow, default)]
        service_tier: Option<Cow<'a, str>>,
    }
    #[derive(Deserialize)]
    struct Info {
        total_token_usage: Usage,
        last_token_usage: Usage,
    }
    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    struct Usage {
        input_tokens: u64,
        cached_input_tokens: u64,
        cache_write_input_tokens: u64,
        output_tokens: u64,
        reasoning_output_tokens: u64,
    }
    if ![
        "\"token_count\"",
        "\"turn_context\"",
        "\"session_meta\"",
        "\"thread_settings_applied\"",
    ]
    .iter()
    .any(|kind| has(line, kind))
    {
        return None;
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let payload = line.payload;
    match &*line.kind {
        "session_meta" => {
            // A fork's log repeats its source's.
            if state.cwd.is_none() {
                state.cwd = payload.cwd.map(Cow::into_owned);
                state.parent = payload.parent_thread_id.map(Cow::into_owned);
            }
            None
        }
        "turn_context" => {
            state.model = payload.model.map(Cow::into_owned).or(state.model.take());
            state.turn = payload.turn_id.map(Cow::into_owned);
            None
        }
        _ => {
            if let Some(settings) = payload.thread_settings {
                state.tier = settings.service_tier.map(Cow::into_owned);
                return None;
            }
            let Info {
                total_token_usage: total,
                last_token_usage: last,
            } = payload.info?;
            let cached = last.cached_input_tokens + last.cache_write_input_tokens;
            let counts = format!("{total:?}{last:?}");
            let told = Some(key(&[&counts]));
            if state.counts == told {
                return None;
            }
            state.counts = told;
            let of = (state.turn.as_deref()).or(source.native_id.as_deref())?;
            Some(Call {
                key: key(&["codex", of, &counts]),
                at_ms: parse_time(&line.timestamp)?,
                model: state.model.clone().unwrap_or_default(),
                tokens: Tokens {
                    input: last.input_tokens.saturating_sub(cached),
                    cache_read: last.cached_input_tokens,
                    cache_write: last.cache_write_input_tokens,
                    cache_write_1h: 0,
                    output: last.output_tokens,
                },
                fast: match state.tier.as_deref() {
                    Some("priority" | "fast") => Some(true),
                    Some("ultrafast") => None,
                    _ => Some(false),
                },
                cost_usd: None,
            })
        }
    }
}

fn pi(line: &[u8], state: &mut State) -> Option<Call> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(rename = "type", borrow, default)]
        kind: Cow<'a, str>,
        #[serde(borrow, default)]
        id: Cow<'a, str>,
        #[serde(borrow, default)]
        timestamp: Cow<'a, str>,
        #[serde(borrow, default)]
        cwd: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        message: Option<Message<'a>>,
        #[serde(borrow, default)]
        provider: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        model: Option<Cow<'a, str>>,
        #[serde(default)]
        usage: Option<Usage>,
    }
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow, default)]
        role: Cow<'a, str>,
        #[serde(borrow, default)]
        provider: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        model: Option<Cow<'a, str>>,
        #[serde(default)]
        usage: Option<Usage>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Usage {
        input: u64,
        cache_read: u64,
        cache_write: u64,
        output: u64,
        cost: Option<Cost>,
    }
    #[derive(Deserialize)]
    struct Cost {
        total: f64,
    }
    let first = state.cwd.is_none() && has(line, "\"session\"");
    if !first && !has(line, "\"usage\"") {
        return None;
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    if line.kind == "session" {
        state.cwd = line.cwd.map(Cow::into_owned);
        return None;
    }
    let (provider, model, usage) = match &*line.kind {
        "message" => (line.message)
            .filter(|m| matches!(&*m.role, "assistant" | "toolResult"))
            .map(|m| (m.provider, m.model, m.usage))?,
        "compaction" | "branch_summary" | "usage" => (line.provider, line.model, line.usage),
        _ => return None,
    };
    let usage = usage?;
    Some(Call {
        key: key(&["pi", &line.id, &line.timestamp]),
        at_ms: parse_time(&line.timestamp)?,
        model: match (provider, model) {
            (Some(provider), Some(model)) => format!("{provider}/{model}"),
            _ => String::new(),
        },
        tokens: Tokens {
            input: usage.input,
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            cache_write_1h: 0,
            output: usage.output,
        },
        fast: Some(false),
        cost_usd: usage.cost.map(|c| c.total).filter(|c| *c > 0.),
    })
}

fn agy(source: &Source, line: &[u8]) -> Option<Call> {
    if !has(line, "_tokens\"") {
        return None;
    }
    let step = crate::agy::Step::decode(line)?;
    let call = step.model_call()?;
    let number = call.step.map(|n| n.to_string()).unwrap_or_default();
    Some(Call {
        key: key(&[
            "agy",
            source.native_id.as_deref()?,
            &number,
            step.created_at.as_deref()?,
        ]),
        at_ms: step.at_ms()?,
        model: call.model.unwrap_or_default(),
        tokens: Tokens {
            input: call.input_tokens.unwrap_or(0),
            cache_read: call.cache_read_tokens.unwrap_or(0),
            cache_write: 0,
            cache_write_1h: 0,
            output: call.output_tokens.unwrap_or(0),
        },
        fast: Some(false),
        cost_usd: None,
    })
}

/// A session of a harness's database, for [`opencode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub native_id: String,
    pub parent: Option<String>,
    pub cwd: String,
    /// When it was made: a fork, after its source.
    pub created_ms: i64,
}

/// The calls OpenCode's database at `path` holds from `since_ms` on, each
/// with its session. A compaction's message tells of the call that wrote it.
///
/// A fork copies its source's messages under new IDs, but keeps their places
/// in the session, times and contents. A copied call is its source's, and
/// has the same key there and in every fork.
pub fn opencode(
    path: &Path,
    since_ms: i64,
    each: &mut dyn FnMut(&Stored, Call),
) -> rusqlite::Result<()> {
    struct Session {
        stored: Stored,
        /// The session it is a fork of.
        fork_of: Option<String>,
    }
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        cost: Option<f64>,
        #[serde(default)]
        tokens: Option<Used>,
        #[serde(default)]
        model: Option<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        #[serde(rename = "providerID")]
        provider: String,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Used {
        input: u64,
        output: u64,
        reasoning: u64,
        cache: Cache,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Cache {
        read: u64,
        write: u64,
    }
    let db: Connection = crate::opencode::open(path)?;
    let sessions: HashMap<String, Session> = db
        .prepare("SELECT id, parent_id, directory, fork_session_id, time_created FROM session_v2")?
        .query_map([], |r| {
            let native_id: String = r.get(0)?;
            let session = Session {
                stored: Stored {
                    native_id: native_id.clone(),
                    parent: r.get(1)?,
                    cwd: r.get(2)?,
                    created_ms: r.get(4)?,
                },
                fork_of: r.get(3)?,
            };
            Ok((native_id, session))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = db.prepare(
        "SELECT session_id, seq, time_created, data FROM session_message \
         WHERE time_created >= ?1 AND type IN ('assistant', 'compaction')",
    )?;
    let mut rows = stmt.query([since_ms])?;
    while let Some(row) = rows.next()? {
        let (mut id, at_ms): (String, i64) = (row.get(0)?, row.get(2)?);
        let Some(mut session) = sessions.get(&id) else {
            continue;
        };
        let Ok(message) = serde_json::from_str::<Message>(&row.get::<_, String>(3)?) else {
            continue;
        };
        // What is older than a fork was copied into it. The source may be
        // deleted, and still gives the call its key.
        let mut hops = 0;
        while let Some(source) = &session.fork_of
            && at_ms < session.stored.created_ms
            && hops < sessions.len()
        {
            hops += 1;
            id.clone_from(source);
            match sessions.get(source) {
                Some(source) => session = source,
                None => break,
            }
        }
        let used = message.tokens.unwrap_or_default();
        let call = Call {
            key: key(&[
                "opencode",
                &id,
                &row.get::<_, i64>(1)?.to_string(),
                &at_ms.to_string(),
            ]),
            at_ms,
            model: (message.model).map_or_else(String::new, |m| format!("{}/{}", m.provider, m.id)),
            tokens: Tokens {
                input: used.input,
                cache_read: used.cache.read,
                cache_write: used.cache.write,
                cache_write_1h: 0,
                output: used.output + used.reasoning,
            },
            fast: Some(false),
            // It says nothing for a model whose price it doesn't know.
            cost_usd: message.cost.filter(|c| *c > 0.),
        };
        if !call.tokens.is_zero() {
            each(&session.stored, call);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
