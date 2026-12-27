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
//! - **Codex**: after each model call, the call's tokens (`last`) and the
//!   thread's total, which a fork takes over and a resumed thread repeats.
//!   Subagents are threads of their own. Its input includes what was cached.
//! - **Pi**: each model call's tokens and cost, with its message.
//! - **ACP agents**: each prompt's tokens, with its answer.

use std::collections::BTreeMap;
use std::io;

use chasm_model::{Harness, RunSeq};
use chasm_protocol::ChatUsage;
use chasm_run::lines::{LineSplitter, Record};
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension, params};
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
        self.input + self.cache_read + self.cache_write + self.output == 0
            && self.cost.is_none_or(|c| c <= 0.)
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

/// What reports are told apart from earlier ones by.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct State {
    /// Claude's running total, as last reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude: Option<Models>,
    /// Codex's threads, by ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    threads: BTreeMap<String, Thread>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Thread {
    /// Its total, as last reported.
    total: Option<Tokens>,
    model: Option<String>,
    /// The turn it started last.
    turn: Option<String>,
}

/// Whether `line` may be a report of usage, of any agent.
pub(crate) fn may_report(line: &[u8]) -> bool {
    [
        &b"\"total_cost_usd\""[..],
        b"thread/tokenUsage/updated",
        b"\"message_end\"",
        b"\"stopReason\"",
    ]
    .iter()
    .any(|needle| memmem::find(line, needle).is_some())
}

/// Whether `line` tells something needed to read Codex's reports.
fn tells_of_thread(line: &[u8]) -> bool {
    [
        &b"\"turn/started\""[..],
        b"\"thread/settings/updated\"",
        b"\"thread\":",
    ]
    .iter()
    .any(|needle| memmem::find(line, needle).is_some())
}

impl State {
    /// What `line` of the agent's stdout reports. `continues` if the
    /// session's first run went on from another session's conversation.
    fn line(&mut self, harness: Harness, continues: bool, line: &[u8]) -> Used {
        if !may_report(line) && !(harness == Harness::Codex && tells_of_thread(line)) {
            return Vec::new();
        }
        let Ok(msg) = serde_json::from_slice::<Value>(line) else {
            return Vec::new();
        };
        let mut used = match harness {
            Harness::Claude => self.claude(&msg, continues),
            Harness::Codex => self.codex(&msg),
            Harness::Pi => pi(&msg),
            Harness::Agy | Harness::OpenCode => acp(&msg),
        };
        used.retain(|(_, tokens)| !tokens.is_zero());
        used
    }

    fn claude(&mut self, msg: &Value, continues: bool) -> Used {
        if msg["type"] != "result" {
            return Vec::new();
        }
        let n = |of: &Value, key: &str| of[key].as_u64().unwrap_or(0);
        let usage = &msg["usage"];
        let turn = Tokens {
            input: n(usage, "input_tokens"),
            cache_read: n(usage, "cache_read_input_tokens"),
            cache_write: n(usage, "cache_creation_input_tokens"),
            output: n(usage, "output_tokens"),
            cost: None,
        };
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
        // A total that went on from the last holds it and the turn. Any
        // other started from nothing.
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
        since
            .filter(|since| {
                sum(&mut since.iter().map(|(_, tokens)| *tokens))
                    .minus(turn)
                    .is_some()
            })
            .unwrap_or_else(|| total.into_iter().collect())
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
    let message = &msg["message"];
    if msg["type"] != "message_end" || message["role"] != "assistant" {
        return Vec::new();
    }
    let usage = &message["usage"];
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    let model = match (message["provider"].as_str(), message["model"].as_str()) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        _ => String::new(),
    };
    let tokens = Tokens {
        input: n("input"),
        cache_read: n("cacheRead"),
        cache_write: n("cacheWrite"),
        output: n("output"),
        cost: usage["cost"]["total"].as_f64(),
    };
    vec![(model, tokens)]
}

fn acp(msg: &Value) -> Used {
    let result = &msg["result"];
    if !result["stopReason"].is_string() {
        return Vec::new();
    }
    let n = |key: &str| result["usage"][key].as_u64().unwrap_or(0);
    let mut tokens = Tokens {
        input: n("inputTokens"),
        cache_read: n("cachedReadTokens"),
        cache_write: n("cachedWriteTokens"),
        output: n("outputTokens"),
        cost: None,
    };
    // Some agents count thinking in the output, some beside it.
    let thought = n("thoughtTokens");
    let sum = tokens.input + tokens.cache_read + tokens.cache_write + tokens.output;
    if n("totalTokens") == sum + thought {
        tokens.output += thought;
    }
    vec![(String::new(), tokens)]
}

/// Where a run's report is, and what it adds.
struct Report {
    run: RunSeq,
    offset: u64,
    /// The end of its line, which its `out.idx` record names.
    end: u64,
    at_ms: i64,
    used: Used,
}

/// Counts what `session`'s runs reported since it was last counted.
pub(crate) fn count(db: &Connection, source: &RunSource, session: &str) -> Result<(), String> {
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
    let stood: Option<(u32, i64, String)> = db
        .query_row(
            "SELECT run, out_offset, state FROM chat_usage_read WHERE session_id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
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
        }
        let from = reports.len();
        let mut lines = LineSplitter::at(offset);
        source
            .read_out(session, run, offset, None, &mut |_, chunk| {
                lines.push(chunk, |at, record| {
                    let end = at + record.len();
                    if let Record::Line(line) = record {
                        let used = state.line(harness, continues, line);
                        if !used.is_empty() {
                            reports.push(Report {
                                run,
                                offset: at,
                                end,
                                at_ms: 0,
                                used,
                            });
                        }
                    }
                    offset = end;
                });
                Ok(())
            })
            .map_err(|e| format!("cannot read run {run}: {e}"))?;
        date(source, session, run, &mut reports[from..])?;
    }
    let state = serde_json::to_string(&state).expect("the state serializes");
    if stood == Some((run.0, offset as i64, state.clone())) {
        return Ok(());
    }
    let tx = db.unchecked_transaction().map_err(text)?;
    for report in &reports {
        for (model, t) in &report.used {
            tx.execute(
                "INSERT OR IGNORE INTO chat_usage (session_id, run, out_offset, model, at_ms, \
                 input, cache_read, cache_write, output, cost_usd) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    session,
                    report.run.0,
                    report.offset as i64,
                    model,
                    report.at_ms,
                    t.input as i64,
                    t.cache_read as i64,
                    t.cache_write as i64,
                    t.output as i64,
                    t.cost,
                ],
            )
            .map_err(text)?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO chat_usage_read (session_id, run, out_offset, state) \
         VALUES (?1, ?2, ?3, ?4)",
        params![session, run.0, offset as i64, state],
    )
    .map_err(text)?;
    tx.commit().map_err(text)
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
