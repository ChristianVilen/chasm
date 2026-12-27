//! What a session's agent used: the tokens, and their cost where the agent
//! gives one, that its runs' stdout reports, kept in `chat_usage`.
//!
//! It is counted apart from the projection ([`crate::projector`]), as a
//! rewind takes evidence out of the timeline but not off the bill. [`count`]
//! reads each run's stdout once: how far it got is written with the rows it
//! added, so nothing is counted twice however often it is called, and
//! a session it never read is counted from its first run.
//!
//! # What agents report
//!
//! - **Claude**: with each turn's `result`, the running total of every
//!   model it called (`modelUsage`), subagents and compactions included.
//!   The result's own `usage` is the turn's in the main conversation alone.
//!   A process that resumes a session may go on from the session's total or
//!   start from nothing, as may a fork from its source's.
//!   A turn that was stopped has no result, but each model call's message
//!   gives its tokens, without a cost. They are open until a total covers
//!   them, as the next one does if the session is resumed. A call that an
//!   interrupt cut off is in no total. A subagent's messages say too little
//!   output, which only a total puts right.
//! - **Codex**: after each model call, the call's tokens (`last`) and the
//!   thread's total, which a fork takes over and a resumed thread repeats.
//!   Subagents are threads of their own. Its input includes what was cached.
//! - **Pi**: each model call's tokens and cost, with its message. So do
//!   results of tools that called a model, compactions, and the entries of
//!   type `usage` that extensions add. The cost is 0 for a model whose price
//!   Pi doesn't know.
//! - **ACP agents**: each prompt's tokens, with its answer. Antigravity also
//!   gives the prompt's running total after each model call.

use std::collections::BTreeMap;
use std::io;

use chasm_model::{Harness, RunSeq};
use chasm_protocol::ChatUsage;
use chasm_run::lines::{LineSplitter, Record};
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::source::RunSource;
use crate::spool::Follower;

/// Tokens, and what they cost if that is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Tokens {
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    cost: Option<f64>,
}

impl Tokens {
    fn is_zero(&self) -> bool {
        self.count() == 0 && self.cost.is_none_or(|c| c <= 0.)
    }

    fn plus(self, o: Self) -> Self {
        Self {
            input: self.input + o.input,
            cache_read: self.cache_read + o.cache_read,
            cache_write: self.cache_write + o.cache_write,
            output: self.output + o.output,
            cost: match (self.cost, o.cost) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
            },
        }
    }

    /// The most of each token that `self` or `o` has.
    fn most(self, o: Self) -> Self {
        Self {
            input: self.input.max(o.input),
            cache_read: self.cache_read.max(o.cache_read),
            cache_write: self.cache_write.max(o.cache_write),
            output: self.output.max(o.output),
            cost: None,
        }
    }

    /// The tokens `self` has beyond those of `o`.
    fn beyond(self, o: Self) -> Self {
        Self {
            input: self.input.saturating_sub(o.input),
            cache_read: self.cache_read.saturating_sub(o.cache_read),
            cache_write: self.cache_write.saturating_sub(o.cache_write),
            output: self.output.saturating_sub(o.output),
            cost: None,
        }
    }

    fn count(self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output
    }

    /// `self` less `o`; `None` if `o` has more of any token.
    fn minus(self, o: Self) -> Option<Self> {
        Some(Self {
            input: self.input.checked_sub(o.input)?,
            cache_read: self.cache_read.checked_sub(o.cache_read)?,
            cache_write: self.cache_write.checked_sub(o.cache_write)?,
            output: self.output.checked_sub(o.output)?,
            cost: (self.cost).map(|c| (c - o.cost.unwrap_or(0.)).max(0.)),
        })
    }
}

type Models = BTreeMap<String, Tokens>;

/// What one report adds, by model; '' for one it doesn't name.
type Used = Vec<(String, Tokens)>;

/// A line of a run's stdout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    run: u32,
    offset: u64,
    end: u64,
}

/// What reports are told apart from earlier ones by.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct State {
    /// Claude's running total, as last reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude: Option<Models>,
    /// The latest model call of each of Claude's conversations in this run,
    /// by the tool call that started a subagent's; '' for the main one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    calls: BTreeMap<String, Call>,
    /// What the main conversation's calls used since the last result.
    #[serde(default)]
    main: Tokens,
    /// What Claude's calls used that no total covers yet, by model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    open: BTreeMap<String, Open>,
    /// The running total of the ACP prompt being answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<Tokens>,
    /// Codex's threads, by ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    threads: BTreeMap<String, Thread>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Call {
    id: String,
    model: String,
    tokens: Tokens,
    /// The last line that told of it.
    place: Place,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Open {
    tokens: Tokens,
    /// The last line that added to it, and when that was read.
    place: Place,
    at_ms: Option<i64>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Thread {
    /// Its total, as last reported.
    total: Option<Tokens>,
    model: Option<String>,
    /// The turn it started last.
    turn: Option<String>,
}

/// Whether `line` may be a report of usage, of any agent, that is worth
/// counting right away.
pub(crate) fn may_report(line: &[u8]) -> bool {
    [
        &b"\"total_cost_usd\""[..],
        b"thread/tokenUsage/updated",
        b"\"message_end\"",
        b"\"compaction_end\"",
        b"\"entry_appended\"",
        b"\"stopReason\"",
    ]
    .iter()
    .any(|needle| memmem::find(line, needle).is_some())
}

/// Whether `line` tells something else that counting `harness`'s usage needs.
fn tells_more(harness: Harness, line: &[u8]) -> bool {
    let needles: &[&[u8]] = match harness {
        Harness::Claude => &[
            b"\"type\":\"assistant\"",
            b"\"message_start\"",
            b"\"message_delta\"",
        ],
        Harness::Codex => &[
            b"\"turn/started\"",
            b"\"thread/settings/updated\"",
            b"\"thread\":",
        ],
        Harness::Agy | Harness::OpenCode => &[b"\"turnUsage\""],
        Harness::Pi => &[],
    };
    (needles.iter()).any(|needle| memmem::find(line, needle).is_some())
}

/// The tokens of a `usage` in Claude's messages and results.
fn claude_tokens(usage: &Value) -> Tokens {
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    Tokens {
        input: n("input_tokens"),
        cache_read: n("cache_read_input_tokens"),
        cache_write: n("cache_creation_input_tokens"),
        output: n("output_tokens"),
        cost: None,
    }
}

impl State {
    /// A run starts: nothing of the last one's process goes on.
    fn run_started(&mut self) {
        self.calls.clear();
        self.main = Tokens::default();
        self.prompt = None;
    }

    /// What `line` of the agent's stdout, at `place`, reports, each part
    /// with the place of the line it is from. `continues` if the session's
    /// first run went on from another session's conversation.
    fn line(
        &mut self,
        harness: Harness,
        continues: bool,
        place: Place,
        line: &[u8],
    ) -> Vec<(Place, Used)> {
        if !may_report(line) && !tells_more(harness, line) {
            return Vec::new();
        }
        let Ok(msg) = serde_json::from_slice::<Value>(line) else {
            return Vec::new();
        };
        let mut cut = None;
        let used = match harness {
            Harness::Claude if msg["type"] == "result" => {
                cut = self.cut_off(&msg["usage"]);
                let used = self.claude(&msg, continues);
                self.cover(&used);
                used
            }
            Harness::Claude => {
                self.claude_call(&msg, place);
                Vec::new()
            }
            Harness::Codex => self.codex(&msg),
            Harness::Pi => pi(&msg),
            Harness::Agy | Harness::OpenCode => self.acp(&msg),
        };
        (cut.into_iter().chain([(place, used)]))
            .filter_map(|(place, mut used)| {
                used.retain(|(_, tokens)| !tokens.is_zero());
                (!used.is_empty()).then_some((place, used))
            })
            .collect()
    }

    /// Opens what a message says its model call used. Several lines tell of
    /// one call, each with its tokens so far.
    fn claude_call(&mut self, msg: &Value, place: Place) {
        let event = &msg["event"];
        let (message, usage) = match (msg["type"].as_str(), event["type"].as_str()) {
            (Some("assistant"), _) => (&msg["message"], &msg["message"]["usage"]),
            (Some("stream_event"), Some("message_start")) => {
                (&event["message"], &event["message"]["usage"])
            }
            (Some("stream_event"), Some("message_delta")) => (&Value::Null, &event["usage"]),
            _ => return,
        };
        // Claude's own words, such as an error's, call no model.
        if message["model"] == "<synthetic>" {
            return;
        }
        let of = msg["parent_tool_use_id"].as_str().unwrap_or_default();
        let call = self.calls.entry(of.to_owned()).or_default();
        if let Some(id) = message["id"].as_str().filter(|id| *id != call.id) {
            *call = Call {
                id: id.to_owned(),
                ..Call::default()
            };
        }
        if let Some(model) = message["model"].as_str() {
            model.clone_into(&mut call.model);
        }
        let now = call.tokens.most(claude_tokens(usage));
        let more = now.beyond(call.tokens);
        call.tokens = now;
        call.place = place;
        if more.is_zero() {
            return;
        }
        if of.is_empty() {
            self.main = self.main.plus(more);
        }
        let open = self.open.entry(call.model.clone()).or_default();
        *open = Open {
            tokens: open.tokens.plus(more),
            place,
            at_ms: None,
        };
    }

    /// What the main conversation used beyond the `turn` its result tells
    /// of: the call that an interrupt cut off, which no total will hold.
    fn cut_off(&mut self, turn: &Value) -> Option<(Place, Used)> {
        let main = std::mem::take(&mut self.main);
        let cut = main.beyond(claude_tokens(turn));
        let call = self.calls.get("")?;
        if !turn.is_object() || cut.is_zero() {
            return None;
        }
        if let Some(open) = self.open.get_mut(&call.model) {
            open.tokens = open.tokens.beyond(cut);
        }
        Some((call.place, vec![(call.model.clone(), cut)]))
    }

    /// Takes what a total adds, `used`, off what is open. Each model's covers
    /// its own; what is over covers calls of models the total names otherwise.
    fn cover(&mut self, used: &Used) {
        let mut over = Tokens::default();
        for (model, tokens) in used {
            let open = self.open.get_mut(model);
            let was = open.as_ref().map(|o| o.tokens).unwrap_or_default();
            over = over.plus(tokens.beyond(was));
            if let Some(open) = open {
                open.tokens = was.beyond(*tokens);
            }
        }
        for (model, open) in &mut self.open {
            if !used.iter().any(|(named, _)| named == model) {
                let was = open.tokens;
                open.tokens = was.beyond(over);
                over = over.beyond(was);
            }
        }
        self.open.retain(|_, open| !open.tokens.is_zero());
    }

    /// What a result adds to the last total.
    fn claude(&mut self, msg: &Value, continues: bool) -> Used {
        let n = |of: &Value, key: &str| of[key].as_u64().unwrap_or(0);
        let turn = claude_tokens(&msg["usage"]);
        let Some(models) = msg["modelUsage"].as_object() else {
            return vec![(String::new(), turn)];
        };
        let total: Models = (models.iter())
            .map(|(model, of)| {
                let tokens = Tokens {
                    input: n(of, "inputTokens"),
                    cache_read: n(of, "cacheReadInputTokens"),
                    cache_write: n(of, "cacheCreationInputTokens"),
                    output: n(of, "outputTokens"),
                    cost: of["costUSD"].as_f64(),
                };
                (model.clone(), tokens)
            })
            .collect();
        let before = self.claude.replace(total.clone());
        let sum = |of: &mut dyn Iterator<Item = Tokens>| of.fold(Tokens::default(), Tokens::plus);
        let Some(before) = before else {
            // More than the turn used is its subagents', or was used before
            // the session: only what is certainly its own counts.
            let more = Tokens {
                cost: None,
                ..sum(&mut total.values().copied())
            } != turn;
            if continues && more {
                let mut named = total.iter().filter(|(_, tokens)| !tokens.is_zero());
                let model = match (named.next(), named.next()) {
                    (Some((model, _)), None) => model.clone(),
                    _ => String::new(),
                };
                return vec![(model, turn)];
            }
            return total.into_iter().collect();
        };
        // A total that went on from the last holds it and the turn.
        let since: Option<Used> = (before.keys().all(|m| total.contains_key(m)))
            .then(|| {
                (total.iter())
                    .map(|(model, now)| {
                        let was = before.get(model).copied().unwrap_or_default();
                        Some((model.clone(), now.minus(was)?))
                    })
                    .collect()
            })
            .flatten();
        match since {
            Some(since)
                if sum(&mut since.iter().map(|(_, tokens)| *tokens))
                    .minus(turn)
                    .is_some() =>
            {
                since
            }
            // Far more than the calls used since the last: it went on from
            // an older total, which a process that crashed had saved. Only
            // the turn is certainly new.
            Some(_)
                if sum(&mut total.values().copied()).count()
                    > 2 * sum(&mut self.open.values().map(|o| o.tokens))
                        .most(turn)
                        .count() =>
            {
                vec![(self.main_model(), turn)]
            }
            // It started from nothing.
            _ => total.into_iter().collect(),
        }
    }

    /// The model the main conversation called last, or ''.
    fn main_model(&self) -> String {
        (self.calls.get("")).map_or_else(String::new, |call| call.model.clone())
    }

    fn acp(&mut self, msg: &Value) -> Used {
        let running = &msg["params"]["update"]["_meta"]["antigravity"]["turnUsage"];
        let result = &msg["result"];
        let answered = result["stopReason"].is_string();
        let usage = if answered { &result["usage"] } else { running };
        let before = match answered {
            true => self.prompt.take(),
            false => self.prompt,
        };
        if !usage.is_object() {
            return Vec::new();
        }
        let now = acp_tokens(usage);
        if !answered {
            self.prompt = Some(now);
        }
        let more = now.minus(before.unwrap_or_default()).unwrap_or(now);
        vec![(String::new(), more)]
    }

    fn codex(&mut self, msg: &Value) -> Used {
        let params = &msg["params"];
        let named = |of: &Value| of.as_str().map(str::to_owned);
        let id = |of: &Value| of.as_str().unwrap_or_default().to_owned();
        match msg["method"].as_str() {
            // The answer that opens a thread names its model.
            None => {
                let result = &msg["result"];
                if let (Some(thread), Some(model)) =
                    (named(&result["thread"]["id"]), named(&result["model"]))
                {
                    self.threads.entry(thread).or_default().model = Some(model);
                }
            }
            Some("turn/started") => {
                let thread = self.threads.entry(id(&params["threadId"])).or_default();
                thread.turn = named(&params["turn"]["id"]);
            }
            Some("thread/settings/updated") => {
                if let Some(model) = named(&params["threadSettings"]["model"]) {
                    let thread = self.threads.entry(id(&params["threadId"])).or_default();
                    thread.model = Some(model);
                }
            }
            Some("thread/tokenUsage/updated") => {
                let read = |of: &Value| {
                    let n = |key: &str| of[key].as_u64().unwrap_or(0);
                    let (cache_read, cache_write) =
                        (n("cachedInputTokens"), n("cacheWriteInputTokens"));
                    Tokens {
                        input: n("inputTokens").saturating_sub(cache_read + cache_write),
                        cache_read,
                        cache_write,
                        output: n("outputTokens"),
                        cost: None,
                    }
                };
                let (total, last) = (
                    read(&params["tokenUsage"]["total"]),
                    read(&params["tokenUsage"]["last"]),
                );
                let thread = self.threads.entry(id(&params["threadId"])).or_default();
                let used = match thread.total.replace(total) {
                    // Also what a run that was cut off had no time to report.
                    Some(before) => total.minus(before).unwrap_or(last),
                    // A resumed thread first repeats where it stood.
                    None if thread.turn.is_some() && thread.turn == named(&params["turnId"]) => {
                        last
                    }
                    None => return Vec::new(),
                };
                return vec![(thread.model.clone().unwrap_or_default(), used)];
            }
            _ => {}
        }
        Vec::new()
    }
}

fn pi(msg: &Value) -> Used {
    // What carries the usage, and names the model if anything does.
    let (message, entry) = (&msg["message"], &msg["entry"]);
    let of = match msg["type"].as_str() {
        Some("message_end") if message["role"] == "assistant" => message,
        Some("message_end") if message["role"] == "toolResult" => message,
        Some("compaction_end") => &msg["result"],
        // An extension's compaction comes as an entry alone.
        Some("entry_appended") if entry["type"] == "usage" => entry,
        Some("entry_appended") if entry["type"] == "compaction" => entry,
        _ => return Vec::new(),
    };
    let usage = &of["usage"];
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    let model = match (of["provider"].as_str(), of["model"].as_str()) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        _ => String::new(),
    };
    let tokens = Tokens {
        input: n("input"),
        cache_read: n("cacheRead"),
        cache_write: n("cacheWrite"),
        output: n("output"),
        cost: usage["cost"]["total"].as_f64().filter(|c| *c > 0.),
    };
    vec![(model, tokens)]
}

fn acp_tokens(usage: &Value) -> Tokens {
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    let mut tokens = Tokens {
        input: n("inputTokens"),
        cache_read: n("cachedReadTokens"),
        cache_write: n("cachedWriteTokens"),
        output: n("outputTokens"),
        cost: None,
    };
    // Some agents count thinking in the output, some beside it.
    let thought = n("thoughtTokens");
    if n("totalTokens") == tokens.count() + thought {
        tokens.output += thought;
    }
    tokens
}

/// Where a run's report is, and what it adds.
struct Report {
    place: Place,
    /// The end of the line it came with, which that line's `out.idx` record
    /// names.
    end: u64,
    at_ms: i64,
    used: Used,
}

const STOOD: &str = "SELECT run, out_offset, state FROM chat_usage_read WHERE session_id = ?1";

/// Counts what `session`'s runs reported since it was last counted.
pub(crate) fn count(db: &Connection, source: &RunSource, session: &str) -> Result<(), String> {
    let Some(counted) = read(db, source, session)? else {
        return Ok(());
    };
    let text = |e: rusqlite::Error| e.to_string();
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(text)?;
    keep(&tx, session, &counted)?;
    tx.commit().map_err(text)
}

/// [`count`] in the transaction `tx` that deletes `session` next, so that
/// nothing it used comes between and is lost.
pub(crate) fn count_last(tx: &Connection, source: &RunSource, session: &str) -> Result<(), String> {
    match read(tx, source, session)? {
        Some(counted) => keep(tx, session, &counted),
        None => Ok(()),
    }
}

type Stood = Option<(u32, i64, String)>;

/// What a session's runs reported since it `stood`.
struct Counted {
    stood: Stood,
    run: RunSeq,
    offset: u64,
    state: String,
    open: BTreeMap<String, Open>,
    reports: Vec<Report>,
}

/// Reads what `session`'s runs reported since it was last counted; `None`
/// if nothing did.
fn read(db: &Connection, source: &RunSource, session: &str) -> Result<Option<Counted>, String> {
    let text = |e: rusqlite::Error| e.to_string();
    let harness = crate::harness::session_harness(db, session).map_err(text)?;
    let continues: bool = db
        .query_row(
            "SELECT resume_from IS NOT NULL FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(text)?
        .unwrap_or(false);
    let stood: Stood = db
        .query_row(STOOD, [session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(text)?;
    let (mut run, mut offset, mut state) = match &stood {
        Some((run, offset, state)) => (
            RunSeq(*run),
            *offset as u64,
            serde_json::from_str(state).map_err(|e| e.to_string())?,
        ),
        None => (RunSeq(0), 0, State::default()),
    };
    let mut reports = Vec::new();
    let runs = source.runs(session).map_err(|e| e.to_string())?;
    let stood_in = run;
    for next in runs.into_iter().filter(|r| *r >= stood_in) {
        if next > run {
            (run, offset) = (next, 0);
            state.run_started();
        }
        let from = reports.len();
        let mut lines = LineSplitter::at(offset);
        source
            .read_out(session, run, offset, None, &mut |_, chunk| {
                lines.push(chunk, |at, record| {
                    let end = at + record.len();
                    if let Record::Line(line) = record {
                        let place = Place {
                            run: run.0,
                            offset: at,
                            end,
                        };
                        let used = state.line(harness, continues, place, line);
                        reports.extend(used.into_iter().map(|(place, used)| Report {
                            place,
                            end,
                            at_ms: 0,
                            used,
                        }));
                    }
                    offset = end;
                });
                Ok(())
            })
            .map_err(|e| format!("cannot read run {run}: {e}"))?;
        date(source, session, run, &mut reports[from..])?;
        state.date_open(source, session, run)?;
    }
    let json = serde_json::to_string(&state).expect("the state serializes");
    let (state, open) = (json, state.open);
    if stood == Some((run.0, offset as i64, state.clone())) {
        return Ok(None);
    }
    Ok(Some(Counted {
        stood,
        run,
        offset,
        state,
        open,
        reports,
    }))
}

/// Adds `counted` to what `session` used, in the transaction `tx`, unless
/// another connection counted it since, or counted and deleted it.
fn keep(tx: &Connection, session: &str, counted: &Counted) -> Result<(), String> {
    let text = |e: rusqlite::Error| e.to_string();
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1)",
            [session],
            |r| r.get(0),
        )
        .map_err(text)?;
    if !exists {
        return Ok(());
    }
    // Another connection counting it meanwhile added the same rows, and may
    // have read further.
    let stands: Stood = tx
        .query_row(STOOD, [session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(text)?;
    if stands != counted.stood {
        return Ok(());
    }
    let add = |place: Place, model: &str, open: bool, at_ms: i64, t: Tokens| {
        tx.execute(
            "INSERT OR IGNORE INTO chat_usage (session_id, run, out_offset, model, open, at_ms, \
             input, cache_read, cache_write, output, cost_usd) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                session,
                place.run,
                place.offset as i64,
                model,
                open,
                at_ms,
                t.input as i64,
                t.cache_read as i64,
                t.cache_write as i64,
                t.output as i64,
                t.cost,
            ],
        )
        .map(drop)
        .map_err(text)
    };
    for report in &counted.reports {
        for (model, t) in &report.used {
            add(report.place, model, false, report.at_ms, *t)?;
        }
    }
    tx.execute(
        "DELETE FROM chat_usage WHERE session_id = ?1 AND open",
        [session],
    )
    .map_err(text)?;
    for (model, open) in &counted.open {
        add(
            open.place,
            model,
            true,
            open.at_ms.unwrap_or_default(),
            open.tokens,
        )?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO chat_usage_read (session_id, run, out_offset, state) \
         VALUES (?1, ?2, ?3, ?4)",
        params![session, counted.run.0, counted.offset as i64, counted.state],
    )
    .map(drop)
    .map_err(text)
}

impl State {
    /// Dates what is open by the calls in `run` that added to it last.
    fn date_open(&mut self, source: &RunSource, session: &str, run: RunSeq) -> Result<(), String> {
        let mut undated: Vec<&mut Open> = (self.open.values_mut())
            .filter(|open| open.at_ms.is_none())
            .collect();
        undated.sort_by_key(|open| open.place.offset);
        let mut reports: Vec<Report> = (undated.iter())
            .map(|open| Report {
                place: open.place,
                end: open.place.end,
                at_ms: 0,
                used: Vec::new(),
            })
            .collect();
        date(source, session, run, &mut reports)?;
        for (open, report) in undated.into_iter().zip(reports) {
            open.at_ms = Some(report.at_ms);
        }
        Ok(())
    }
}

/// Gives `reports` of `run`, in order, the times their lines were read at.
/// One with no record yet takes the time of the record before, or now.
fn date(
    source: &RunSource,
    session: &str,
    run: RunSeq,
    reports: &mut [Report],
) -> Result<(), String> {
    if reports.is_empty() {
        return Ok(());
    }
    let (mut next, mut last) = (0, None);
    source
        .visit_idx(
            session,
            run,
            &mut Follower::default(),
            0,
            usize::MAX,
            &mut |record| {
                while reports.get(next).is_some_and(|r| r.end < record.out_offset) {
                    reports[next].at_ms = last.unwrap_or(record.wall_ms as i64);
                    next += 1;
                }
                last = Some(record.wall_ms as i64);
                if let Some(report) = reports.get_mut(next)
                    && report.end == record.out_offset
                {
                    report.at_ms = record.wall_ms as i64;
                    next += 1;
                }
            },
        )
        .map_err(|e: io::Error| format!("cannot read out.idx of run {run}: {e}"))?;
    for report in &mut reports[next..] {
        report.at_ms = last.unwrap_or_else(crate::now_ms);
    }
    Ok(())
}

/// What `session` used, as counted so far; `None` if nothing was reported.
pub(crate) fn total(db: &Connection, session: &str) -> rusqlite::Result<Option<ChatUsage>> {
    let usage = db.query_row(
        "SELECT sum(input + cache_read + cache_write), sum(cache_read), sum(output), \
         sum(cost_usd), count(cost_usd) < count(*) FROM chat_usage WHERE session_id = ?1",
        [session],
        |r| {
            let Some(input) = r.get::<_, Option<i64>>(0)? else {
                return Ok(None);
            };
            let cost_usd: Option<f64> = r.get(3)?;
            Ok(Some(ChatUsage {
                input: input as u64,
                cached: r.get::<_, i64>(1)? as u64,
                output: r.get::<_, i64>(2)? as u64,
                cost_partial: cost_usd.is_some() && r.get(4)?,
                cost_usd,
                continued: false,
            }))
        },
    )?;
    let Some(usage) = usage else {
        return Ok(None);
    };
    // A side chat shows nothing of its parent's conversation.
    let continued = db
        .query_row(
            "SELECT side_chat_of IS NULL AND (resume_from IS NOT NULL \
             OR EXISTS (SELECT 1 FROM session_forks f WHERE f.session_id = s.session_id) \
             OR EXISTS (SELECT 1 FROM session_imports i WHERE i.session_id = s.session_id) \
             OR EXISTS (SELECT 1 FROM session_handovers h WHERE h.session_id = s.session_id)) \
             FROM sessions s WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    Ok(Some(ChatUsage { continued, ..usage }))
}

#[cfg(test)]
mod tests;
