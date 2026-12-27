//! Answers what was used in a range of time.
//!
//! A chasm session's use is its rows of `chat_usage`, those its popover adds
//! up. Every other call of a log is a session's outside chasm. A call that a
//! chasm session's runs made is counted already, so it is left out of every
//! log that has it: a run made it if the log is of an agent session the
//! chasm session ran and the call falls in one of its runs. A call that
//! several logs have otherwise counts once. Antigravity's runs don't report
//! what subagents used, so the calls of those count from their logs, for the
//! chat that started them.
//!
//! A cost is the agent's own where it says one, and otherwise worked out from
//! the list of prices ([`super::prices`]). What a chasm session's runs
//! reported doesn't say how long its cache writes last or whether it was
//! served faster, which prices depend on, so that is taken from its logged
//! calls of the same model.
//!
//! The split of the weekly limit goes over the reports in order: each rise
//! belongs to the calls since the report before, by their cost, which the
//! limit follows best. A call whose price isn't known counts by its new
//! tokens, at what the week's others cost for each. A rise with no call since
//! goes to the next that has some.

use std::collections::{BTreeMap, HashMap, HashSet};

use chasm_model::{Harness, PlanSpan, SessionId, canonical_model_id};
use chasm_protocol::{UsageChat, UsageQuery, UsageRange, UsageReport, UsageUse, UsageWeek};
use rusqlite::{Connection, Result, params};

use super::prices::{self, Prices};

pub(super) struct Dbs<'a> {
    pub usage: &'a Connection,
    pub chasm: &'a Connection,
}

const WEEK_MS: i64 = PlanSpan::SevenDays.duration_ms();
/// A run may start a moment before its process is noted, and what it wrote
/// last may be dated after its end.
const BEFORE_RUN_MS: i64 = 5_000;
const AFTER_RUN_MS: i64 = 60_000;

/// A chasm session.
struct Session {
    harness: Harness,
    profile: String,
    cwd: String,
    created_ms: i64,
    /// The session that started it, as a worker or side chat.
    lead: Option<String>,
    side: bool,
    /// When its runs started and ended, where known.
    runs: Vec<(i64, i64)>,
}

impl Session {
    /// Whether one of its runs made a call at `at_ms`.
    fn ran(&self, at_ms: i64) -> bool {
        match self.runs.is_empty() {
            true => at_ms >= self.created_ms,
            false => (self.runs.iter())
                .any(|(from, to)| (from - BEFORE_RUN_MS..=to + AFTER_RUN_MS).contains(&at_ms)),
        }
    }
}

/// A session some log is of.
struct Logged {
    harness: Harness,
    native_id: String,
    parent: Option<String>,
    cwd: String,
    title: String,
    profile: Option<String>,
}

/// A line of the report's chats.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Who {
    Chasm(String),
    Outside(Harness, String),
}

/// A range of time, with the week's end if it is one of the limit.
struct Range {
    from: i64,
    to: i64,
    resets: Option<i64>,
}

pub(super) fn report(
    dbs: &Dbs,
    query: &UsageQuery,
    now: i64,
    titles: &HashMap<SessionId, String>,
    prices: &Prices,
) -> Result<UsageReport> {
    let weeks = weeks(dbs.usage, query)?;
    let range = range(query, &weeks, now);
    let mut days = vec![range.from];
    days.extend((query.midnights.iter().copied()).filter(|at| *at > range.from && *at < range.to));
    let mut to = Builder {
        titles,
        prices,
        sessions: sessions(dbs)?,
        natives: natives(dbs.chasm)?,
        logged: logged(dbs.usage)?,
        query,
        days,
        models: Vec::new(),
        model_ids: HashMap::new(),
        chats: Vec::new(),
        chat_ids: HashMap::new(),
        uses: BTreeMap::new(),
    };
    let mut calls = to.calls(dbs.usage, &range)?;
    to.reported(dbs.chasm, &range, &mut calls)?;
    let limit = match range.resets {
        Some(resets) => to.split(dbs.usage, resets, calls.events)?,
        None => None,
    };
    to.finish(dbs.usage, dbs.chasm, &range, limit, weeks.len() > 1)
}

/// The ends of the weeks of the limit asked about, latest first.
fn weeks(usage: &Connection, query: &UsageQuery) -> Result<Vec<i64>> {
    let Some(harness) = query.harness else {
        return Ok(Vec::new());
    };
    usage
        .prepare(
            "SELECT DISTINCT resets_ms FROM limits \
             WHERE harness = ?1 AND (?2 IS NULL OR profile_id = ?2) ORDER BY resets_ms DESC",
        )?
        .query_map(params![harness.as_str(), query.profile], |r| r.get(0))?
        .collect()
}

fn range(query: &UsageQuery, weeks: &[i64], now: i64) -> Range {
    let days = |days: u32| {
        let first = query.midnights.len().saturating_sub(days as usize);
        Range {
            from: (query.midnights.get(first).copied())
                .unwrap_or(now - i64::from(days) * 86_400_000),
            to: now + 1,
            resets: None,
        }
    };
    let latest = weeks.first().copied().filter(|r| *r > now - WEEK_MS);
    match (query.range, latest) {
        (UsageRange::Days { days: n }, _) => days(n),
        (UsageRange::LimitWeek {}, Some(resets)) if resets > now => Range {
            from: resets - WEEK_MS,
            to: now + 1,
            resets: Some(resets),
        },
        // It reset, and nothing reported on it since.
        (UsageRange::LimitWeek {}, Some(reset)) => Range {
            from: reset,
            to: now + 1,
            resets: None,
        },
        (UsageRange::LimitWeek {}, None) => days(7),
        (UsageRange::LastLimitWeek {}, latest) => {
            let current = latest.filter(|r| *r > now);
            let last = match current {
                Some(_) => weeks.get(1),
                None => weeks.first(),
            };
            match last {
                Some(resets) => Range {
                    from: resets - WEEK_MS,
                    // One that was reset early ended when the next began.
                    to: current.map_or(*resets, |c| (c - WEEK_MS).min(*resets)),
                    resets: Some(*resets),
                },
                None => days(7),
            }
        }
    }
}

fn sessions(dbs: &Dbs) -> Result<HashMap<String, Session>> {
    let mut out = HashMap::new();
    let mut stmt = dbs.chasm.prepare(
        "SELECT session_id, harness, profile_id, cwd, created_at, \
         coalesce(side_chat_of, parent_session), side_chat_of IS NOT NULL FROM sessions",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let Some(harness) = Harness::parse(&r.get::<_, String>(1)?) else {
            continue;
        };
        out.insert(
            r.get(0)?,
            Session {
                harness,
                profile: r.get(2)?,
                cwd: r.get(3)?,
                created_ms: r.get(4)?,
                lead: r.get(5)?,
                side: r.get(6)?,
                runs: Vec::new(),
            },
        );
    }
    let mut stmt = dbs
        .chasm
        .prepare("SELECT session_id, run_id, ended_at FROM runs")?;
    let ended: HashMap<(String, String), i64> = stmt
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
        .collect::<Result<_>>()?;
    let mut stmt = (dbs.usage)
        .prepare("SELECT session_id, run, started_ms FROM runs ORDER BY session_id, run")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (id, run, started): (String, u32, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
        if let Some(session) = out.get_mut(&id) {
            let end = ended.get(&(id, run.to_string())).copied();
            session
                .runs
                .push((started, end.unwrap_or(i64::MAX - AFTER_RUN_MS)));
        }
    }
    Ok(out)
}

/// The chasm session that ran each agent session.
fn natives(chasm: &Connection) -> Result<HashMap<String, String>> {
    chasm
        .prepare(
            "SELECT provider_session_id, session_id FROM run_jsonl \
             WHERE provider_session_id IS NOT NULL \
             UNION ALL SELECT provider_session_id, session_id FROM provider_sessions",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

fn logged(usage: &Connection) -> Result<HashMap<i64, Logged>> {
    let mut stmt = usage
        .prepare("SELECT id, harness, native_id, parent, cwd, title, profile_id FROM sessions")?;
    let mut rows = stmt.query([])?;
    let mut out = HashMap::new();
    while let Some(r) = rows.next()? {
        if let Some(harness) = Harness::parse(&r.get::<_, String>(1)?) {
            out.insert(
                r.get(0)?,
                Logged {
                    harness,
                    native_id: r.get(2)?,
                    parent: r.get(3)?,
                    cwd: r.get(4)?,
                    title: r.get(5)?,
                    profile: r.get(6)?,
                },
            );
        }
    }
    Ok(out)
}

/// What the logs told: when each chat made calls, for the split, and the
/// models each called.
#[derive(Default)]
struct Calls {
    events: Vec<Event>,
    /// What each chat's calls of each model were like.
    models: HashMap<u32, HashMap<u32, Told>>,
}

#[derive(Default)]
struct Told {
    calls: u64,
    fast: u64,
    /// Not served faster.
    plain: u64,
    tokens: u64,
    cache_write: u64,
    cache_write_1h: u64,
}

struct Event {
    at: i64,
    of: (u32, u32, u32),
    new_tokens: u64,
    cost: Option<f64>,
}

#[derive(Clone, Copy, Default)]
struct Used {
    input: u64,
    cached: u64,
    output: u64,
    cost: Option<f64>,
    unknown_cost: bool,
    listed_cost: bool,
    limit: Option<f64>,
}

struct Builder<'a> {
    titles: &'a HashMap<SessionId, String>,
    prices: &'a Prices,
    sessions: HashMap<String, Session>,
    natives: HashMap<String, String>,
    logged: HashMap<i64, Logged>,
    query: &'a UsageQuery,
    days: Vec<i64>,
    models: Vec<String>,
    model_ids: HashMap<String, u32>,
    chats: Vec<UsageChat>,
    chat_ids: HashMap<Who, u32>,
    /// By chat, model and day.
    uses: BTreeMap<(u32, u32, u32), Used>,
}

/// One log's copy of a call.
struct Copy {
    session: i64,
    /// Whose session the log is of, its subagents' being its own.
    who: Who,
    /// A chasm session's run made it.
    ran: bool,
    /// What the run reported includes it.
    reported: bool,
}

impl Builder<'_> {
    fn day(&self, at: i64) -> u32 {
        (self.days.partition_point(|d| *d <= at).max(1) - 1) as u32
    }

    fn model(&mut self, id: &str) -> u32 {
        let id = canonical_model_id(id);
        let id = id.split('[').next().unwrap_or_default();
        if let Some(at) = self.model_ids.get(id) {
            return *at;
        }
        let at = self.models.len() as u32;
        self.models.push(id.to_owned());
        self.model_ids.insert(id.to_owned(), at);
        at
    }

    /// The session a log of session `id` counts for: the one that started
    /// it, if that is a subagent.
    fn root(
        &self,
        by_native: &HashMap<(Harness, &str), i64>,
        id: i64,
    ) -> Option<(Harness, String)> {
        let mut at = self.logged.get(&id)?;
        let mut seen = 0;
        while let Some(parent) = &at.parent {
            seen += 1;
            match by_native.get(&(at.harness, parent.as_str())) {
                Some(id) if seen < 16 => at = &self.logged[id],
                _ => return Some((at.harness, parent.clone())),
            }
        }
        Some((at.harness, at.native_id.clone()))
    }

    /// Reads the logs' calls in `range`: those made outside chasm's runs are
    /// used, and all are told of in what it returns.
    fn calls(&mut self, usage: &Connection, range: &Range) -> Result<Calls> {
        // Each log's session, once.
        struct Place {
            who: Who,
            outside: Who,
            shown: bool,
            /// A run's reports leave out what it used.
            unreported: bool,
        }
        let places: HashMap<i64, Place> = {
            let by_native: HashMap<(Harness, &str), i64> = (self.logged.iter())
                .map(|(id, l)| ((l.harness, l.native_id.as_str()), *id))
                .collect();
            let profiles: HashMap<(Harness, &str), Option<&str>> = (self.logged.values())
                .map(|l| ((l.harness, l.native_id.as_str()), l.profile.as_deref()))
                .collect();
            let mut out = HashMap::new();
            for (id, log) in &self.logged {
                let Some((harness, native)) = self.root(&by_native, *id) else {
                    continue;
                };
                let owner = (self.natives.get(&native))
                    .filter(|s| self.sessions.get(*s).is_some_and(|s| s.harness == harness));
                let profile = match owner {
                    Some(id) => Some(self.sessions[id].profile.as_str()),
                    None => (profiles.get(&(harness, native.as_str())).copied().flatten())
                        .or(log.profile.as_deref()),
                };
                let shown = self.query.harness.is_none_or(|h| h == harness)
                    && (self.query.profile.is_none() || self.query.profile.as_deref() == profile);
                let outside = Who::Outside(harness, native.clone());
                let who = owner.map_or(outside.clone(), |id| Who::Chasm(id.clone()));
                out.insert(
                    *id,
                    Place {
                        who,
                        outside,
                        shown,
                        unreported: harness == Harness::Agy && log.native_id != native,
                    },
                );
            }
            out
        };
        let mut told = Calls::default();
        let mut stmt = usage.prepare(
            "SELECT key, session, at_ms, model, input, cache_read, cache_write, output, cost_usd, \
             cache_write_1h, fast FROM calls WHERE at_ms >= ?1 AND at_ms < ?2 ORDER BY key, session",
        )?;
        let mut rows = stmt.query([range.from, range.to])?;
        let mut last: Option<(i64, Row, Option<Copy>)> = None;
        loop {
            let row = rows.next()?;
            let key: Option<i64> = row.map(|r| r.get(0)).transpose()?;
            if last.as_ref().is_some_and(|(k, ..)| Some(*k) != key) {
                let (_, call, copy) = last.take().expect("there is one");
                if let Some(copy) = copy
                    && places[&copy.session].shown
                {
                    self.call(&call, copy, &mut told);
                }
            }
            let (Some(row), Some(key)) = (row, key) else {
                break;
            };
            let session: i64 = row.get(1)?;
            let at: i64 = row.get(2)?;
            let copy = places.get(&session).map(|place| {
                let ran = match &place.who {
                    Who::Chasm(id) => self.sessions[id].ran(at),
                    Who::Outside(..) => false,
                };
                Copy {
                    session,
                    who: if ran { &place.who } else { &place.outside }.clone(),
                    ran,
                    reported: ran && !place.unreported,
                }
            });
            match &mut last {
                None => {
                    let call = Row {
                        at,
                        model: row.get(3)?,
                        input: row.get(4)?,
                        cache_read: row.get(5)?,
                        cache_write: row.get(6)?,
                        output: row.get(7)?,
                        cost: row.get(8)?,
                        cache_write_1h: Some(row.get(9)?),
                        fast: row.get(10)?,
                        one_call: true,
                    };
                    last = Some((key, call, copy));
                }
                // A run's own copy says best whose it is, then the log of a
                // session chasm never ran: one it ran copied what was before.
                Some((.., kept)) => {
                    let rank = |c: &Option<Copy>| {
                        c.as_ref()
                            .map_or(0, |c| match (c.ran, &places[&c.session].who) {
                                (true, _) => 3,
                                (false, Who::Outside(..)) => 2,
                                (false, Who::Chasm(_)) => 1,
                            })
                    };
                    if rank(&copy) > rank(kept) {
                        *kept = copy;
                    }
                }
            }
        }
        Ok(told)
    }

    fn call(&mut self, call: &Row, copy: Copy, told: &mut Calls) {
        let chat = self.chat(&copy.who);
        let model = self.model(&call.model);
        let of = (chat, model, self.day(call.at));
        if copy.reported {
            let like = (told.models.entry(chat).or_default().entry(model)).or_default();
            like.calls += 1;
            like.fast += u64::from(call.fast == Some(true));
            like.plain += u64::from(call.fast == Some(false));
            like.tokens += call.new_tokens() + call.cache_read;
            like.cache_write += call.cache_write;
            like.cache_write_1h += call.cache_write_1h.unwrap_or(0);
        }
        let cost = self.cost(chat, &call.model, call);
        told.events.push(Event {
            at: call.at,
            of,
            new_tokens: call.new_tokens(),
            cost,
        });
        if !copy.reported {
            self.used(of, call, cost);
        }
        let last = &mut self.chats[chat as usize].last_ms;
        *last = (*last).max(call.at);
    }

    /// What `row` of `chat` cost, by its agent or else at `model`'s price.
    fn cost(&self, chat: u32, model: &str, row: &Row) -> Option<f64> {
        row.cost.or_else(|| {
            let harness = self.chats[chat as usize].harness;
            let tokens = prices::Tokens {
                input: row.input,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                cache_write_1h: row.cache_write_1h?,
                output: row.output,
                fast: row.fast?,
                one_call: row.one_call,
            };
            self.prices.cost(harness, model, &tokens)
        })
    }

    fn used(&mut self, of: (u32, u32, u32), row: &Row, cost: Option<f64>) {
        let used = self.uses.entry(of).or_default();
        used.input += row.input + row.cache_write;
        used.cached += row.cache_read;
        used.output += row.output;
        match cost {
            Some(cost) => {
                *used.cost.get_or_insert(0.) += cost;
                used.listed_cost |= row.cost.is_none();
            }
            None => used.unknown_cost = true,
        }
    }

    /// Adds what chasm sessions' runs reported in `range`, and when for those
    /// whose calls no log `told` of.
    fn reported(&mut self, chasm: &Connection, range: &Range, told: &mut Calls) -> Result<()> {
        let logged: HashSet<u32> = told.events.iter().map(|e| e.of.0).collect();
        let mut stmt = chasm.prepare(
            "SELECT session_id, model, at_ms, input, cache_read, cache_write, output, cost_usd \
             FROM chat_usage WHERE at_ms >= ?1 AND at_ms < ?2",
        )?;
        let mut rows = stmt.query([range.from, range.to])?;
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            let shown = self.sessions.get(&id).is_some_and(|s| {
                self.query.harness.is_none_or(|h| h == s.harness)
                    && self.query.profile.as_ref().is_none_or(|p| *p == s.profile)
            });
            if !shown {
                continue;
            }
            let mut row = Row {
                at: r.get(2)?,
                model: r.get(1)?,
                input: r.get(3)?,
                cache_read: r.get(4)?,
                cache_write: r.get(5)?,
                output: r.get(6)?,
                cost: r.get(7)?,
                cache_write_1h: None,
                fast: None,
                one_call: false,
            };
            let chat = self.chat(&Who::Chasm(id));
            // One the report doesn't name is the one its log names most.
            let model = match row.model.is_empty() {
                true => (told.models.get(&chat))
                    .and_then(|m| {
                        (m.iter())
                            .filter(|(at, _)| !self.models[**at as usize].is_empty())
                            .max_by_key(|(at, n)| (n.tokens, **at))
                    })
                    .map(|(at, _)| *at),
                false => None,
            };
            let model = model.unwrap_or_else(|| self.model(&row.model));
            let of = (chat, model, self.day(row.at));
            if let Some(like) = told.models.get(&chat).and_then(|m| m.get(&model)) {
                row.like(like);
            }
            let harness = self.chats[chat as usize].harness;
            // Their logs never tell of either.
            if matches!(harness, Harness::Pi | Harness::OpenCode | Harness::Agy) {
                (row.cache_write_1h, row.fast) = (Some(0), Some(false));
            }
            // These report after each call.
            row.one_call = matches!(harness, Harness::Codex | Harness::Agy | Harness::Pi);
            let cost = self.cost(chat, &self.models[model as usize], &row);
            self.used(of, &row, cost);
            if !logged.contains(&chat) {
                told.events.push(Event {
                    at: row.at,
                    of,
                    new_tokens: row.new_tokens(),
                    cost,
                });
            }
            let last = &mut self.chats[chat as usize].last_ms;
            *last = (*last).max(row.at);
        }
        Ok(())
    }

    /// The report's line for `who`, with those for its leads.
    fn chat(&mut self, who: &Who) -> u32 {
        if let Some(at) = self.chat_ids.get(who) {
            return *at;
        }
        let at = self.chats.len() as u32;
        self.chat_ids.insert(who.clone(), at);
        let mut lead = None;
        let chat = match who {
            Who::Chasm(id) => {
                let session = &self.sessions[id];
                lead = (session.lead.clone()).filter(|l| {
                    self.sessions
                        .get(l)
                        .is_some_and(|l| l.profile == session.profile)
                });
                let id: Option<SessionId> = id.parse().ok();
                let title = id.and_then(|id| self.titles.get(&id).cloned());
                UsageChat {
                    harness: session.harness,
                    session: id,
                    native_id: None,
                    title: match session.side {
                        true => title.unwrap_or_else(|| "Side chat".to_owned()),
                        false => title.unwrap_or_default(),
                    },
                    cwd: session.cwd.clone(),
                    lead: None,
                    last_ms: 0,
                    whole: None,
                }
            }
            Who::Outside(harness, native) => {
                let log = (self.logged.values())
                    .find(|l| l.harness == *harness && l.native_id == *native);
                UsageChat {
                    harness: *harness,
                    session: None,
                    native_id: Some(native.clone()),
                    title: log.map(|l| l.title.clone()).unwrap_or_default(),
                    cwd: log.map(|l| l.cwd.clone()).unwrap_or_default(),
                    lead: None,
                    last_ms: 0,
                    whole: None,
                }
            }
        };
        self.chats.push(chat);
        if let Some(lead) = lead {
            let lead = self.chat(&Who::Chasm(lead));
            self.chats[at as usize].lead = Some(lead);
        }
        at
    }

    /// Splits what was reported used of the week ending at `resets` over
    /// `events`.
    fn split(
        &mut self,
        usage: &Connection,
        resets: i64,
        mut events: Vec<Event>,
    ) -> Result<Option<UsageWeek>> {
        let harness = self.query.harness.expect("a week is a harness's");
        let reports: Vec<(i64, u16)> = usage
            .prepare(
                "SELECT at_ms, used_pct FROM limits WHERE harness = ?1 AND resets_ms = ?2 \
                 AND (?3 IS NULL OR profile_id = ?3) ORDER BY at_ms, used_pct",
            )?
            .query_map(params![harness.as_str(), resets, self.query.profile], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_>>()?;
        let Some(used_pct) = reports.iter().map(|(_, pct)| *pct).max() else {
            return Ok(None);
        };
        // Only Claude's follows what its chats use closely enough.
        if harness == Harness::Claude {
            events.sort_by_key(|e| e.at);
            events.retain(|e| e.new_tokens > 0);
            let weights = weights(&events);
            let (mut next, mut top, mut owed) = (0, 0., 0.);
            for (at, pct) in &reports {
                let pct = f64::from(*pct);
                owed += (pct - top).max(0.);
                top = pct.max(top);
                let end = next + events[next..].partition_point(|e| e.at <= *at);
                if end > next && owed > 0. {
                    self.share(&events[next..end], &weights[next..end], owed);
                    owed = 0.;
                    next = end;
                }
            }
            if owed > 0. {
                self.share(&events, &weights, owed);
            }
        }
        Ok(Some(UsageWeek {
            used_pct,
            resets_at_ms: resets,
        }))
    }

    fn share(&mut self, events: &[Event], weights: &[f64], points: f64) {
        let sum: f64 = weights.iter().sum();
        for (event, weight) in events.iter().zip(weights) {
            let used = self.uses.entry(event.of).or_default();
            *used.limit.get_or_insert(0.) += points * weight / sum;
        }
    }

    fn finish(
        mut self,
        usage: &Connection,
        chasm: &Connection,
        range: &Range,
        limit: Option<UsageWeek>,
        last_week: bool,
    ) -> Result<UsageReport> {
        let mut beyond = chasm.prepare(
            "SELECT EXISTS (SELECT 1 FROM chat_usage \
             WHERE session_id = ?1 AND (at_ms < ?2 OR at_ms >= ?3))",
        )?;
        for (who, at) in &self.chat_ids {
            if let Who::Chasm(id) = who
                && beyond.query_row(params![id, range.from, range.to], |r| r.get(0))?
            {
                self.chats[*at as usize].whole = crate::spent::total(chasm, id)?;
            }
        }
        let nothing = self.uses.is_empty()
            && !usage.query_row("SELECT EXISTS (SELECT 1 FROM calls)", [], |r| r.get(0))?
            && !chasm.query_row("SELECT EXISTS (SELECT 1 FROM chat_usage)", [], |r| r.get(0))?;
        let uses: Vec<UsageUse> = (self.uses.iter())
            .map(|((chat, model, day), used)| UsageUse {
                chat: *chat,
                model: *model,
                day: *day,
                input: used.input,
                cached: used.cached,
                output: used.output,
                cost_usd: used.cost,
                cost_listed: used.listed_cost,
                cost_partial: used.cost.is_some() && used.unknown_cost,
                limit: used.limit,
            })
            .collect();
        Ok(UsageReport {
            from_ms: range.from,
            to_ms: range.to,
            days: self.days,
            models: self.models,
            chats: self.chats,
            uses,
            nothing,
            limit,
            last_week,
            reading: None,
        })
    }
}

/// How much of the limit each of `events` is taken to have used, by the
/// others.
fn weights(events: &[Event]) -> Vec<f64> {
    let (cost, tokens) = (events.iter())
        .filter_map(|e| Some((e.cost?, e.new_tokens)))
        .fold((0., 0), |(cost, tokens), (c, t)| (cost + c, tokens + t));
    let each = match cost > 0. {
        true => cost / tokens as f64,
        false => 1.,
    };
    (events.iter())
        .map(|e| {
            e.cost
                .filter(|c| *c > 0.)
                .unwrap_or(e.new_tokens as f64 * each)
        })
        .collect()
}

struct Row {
    at: i64,
    model: String,
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    cost: Option<f64>,
    /// Whether these are known depends on where it is from.
    cache_write_1h: Option<u64>,
    fast: Option<bool>,
    one_call: bool,
}

impl Row {
    fn new_tokens(&self) -> u64 {
        self.input + self.cache_write + self.output
    }

    /// Takes what it doesn't say from the logged calls it is `like`.
    fn like(&mut self, like: &Told) {
        self.fast = match like.calls {
            n if n == like.plain => Some(false),
            n if n == like.fast => Some(true),
            _ => None,
        };
        self.cache_write_1h = match (self.cache_write, like.cache_write) {
            (0, _) => Some(0),
            (_, 0) => None,
            (n, of) => Some((n as f64 * like.cache_write_1h as f64 / of as f64).round() as u64),
        };
    }
}
