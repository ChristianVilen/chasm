//! What `chasm agent list` and `read` print about an agent: its status, its
//! open requests and its latest turns, as plain text or JSON.

use std::fmt::Write as _;

use chasm_model::{
    AlwaysOffer, ChasmSource, Item, ItemBody, LiveState, OpenRequest, PromptSource, Request,
    RunState, SessionGrant, SubagentOutcome, ToolOutcome, TurnState,
};
use chasm_protocol::{
    AttentionRank, AttentionReason, Disposition, LiveSnapshot, SessionStatus, SessionSummary,
    TimelineRow,
};
use serde_json::{Value, json};

use super::address::{Agent, Agents};
use crate::fold::{self, Beat, Entry};

/// What an agent is doing, as far as a caller cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// Waits on an answer, for the user to act on a failure, or for a usage
    /// limit to reset: it won't go on now, which whoever waits on it hears.
    NeedsYou,
    Idle,
    /// Its run failed or was lost.
    Failed,
    Archived,
}

impl State {
    pub fn of(agent: &Agent) -> Self {
        Self::of_summary(&agent.summary)
    }

    pub fn of_summary(s: &SessionSummary) -> Self {
        if matches!(s.disposition, Some(Disposition::Archived { .. })) {
            return Self::Archived;
        }
        // A cause left from an earlier turn doesn't stop a running one.
        match s.status {
            SessionStatus::Working {} | SessionStatus::Ended { starting: true, .. } => {
                return Self::Working;
            }
            SessionStatus::Blocked {} => return Self::NeedsYou,
            SessionStatus::Failed { .. } => return Self::Failed,
            SessionStatus::New {} | SessionStatus::Idle {} | SessionStatus::Ended { .. } => {}
        }
        match &s.effective_attention {
            Some(cause) if cause.rank == AttentionRank::NeedsYou => match cause.reason {
                AttentionReason::SpawnFailed { .. }
                | AttentionReason::RunLost { .. }
                | AttentionReason::SetupStopped { .. } => Self::Failed,
                _ => Self::NeedsYou,
            },
            _ if s.usage_limit.is_some() => Self::NeedsYou,
            _ => Self::Idle,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::NeedsYou => "needs-you",
            Self::Idle => "idle",
            Self::Failed => "failed",
            Self::Archived => "archived",
        }
    }
}

/// The agent's status as `list` shows it: `working 3m`, `idle`,
/// `needs you: approval`, `failed`. `since_ms` is when its running turn
/// started, if known.
pub fn status(agent: &Agent, now_ms: i64, since_ms: Option<i64>) -> String {
    let s = &agent.summary;
    match State::of(agent) {
        State::Working => match since_ms {
            Some(since) => format!("working {}", age(now_ms - since)),
            None => "working".to_owned(),
        },
        State::NeedsYou => match &s.effective_attention {
            Some(cause) if cause.rank == AttentionRank::NeedsYou => {
                format!("needs you: {}", reason(&cause.reason, now_ms))
            }
            _ => match s.usage_limit {
                Some(limit) => {
                    format!(
                        "needs you: {}",
                        usage_limit(Some(limit.resets_at_ms), now_ms)
                    )
                }
                None => "needs you".to_owned(),
            },
        },
        State::Failed => match (&s.status, &s.effective_attention) {
            (SessionStatus::Failed { message }, _) => format!("failed: {}", one_line(message, 60)),
            (_, Some(cause)) => format!("failed: {}", reason(&cause.reason, now_ms)),
            _ => "failed".to_owned(),
        },
        State::Idle if s.status == (SessionStatus::New {}) => "new".to_owned(),
        State::Idle if s.last_turn_failed => "idle · last turn failed".to_owned(),
        State::Idle => "idle".to_owned(),
        State::Archived => "archived".to_owned(),
    }
}

/// A cause that needs the user, in a few words.
fn reason(reason: &AttentionReason, now_ms: i64) -> String {
    match reason {
        AttentionReason::Approval { tool } => format!("approval ({tool})"),
        AttentionReason::Secret {} => "secret requested".to_owned(),
        AttentionReason::Question {} => "question".to_owned(),
        AttentionReason::UnsupportedRequest { subtype } => format!("request ({subtype})"),
        AttentionReason::RateLimited { resets_at_ms } => usage_limit(*resets_at_ms, now_ms),
        AttentionReason::TurnFailed { message } => {
            format!("turn failed: {}", one_line(message, 60))
        }
        AttentionReason::SignedOut {} => "signed out".to_owned(),
        AttentionReason::SpawnFailed { message } => {
            format!("did not start: {}", one_line(message, 60))
        }
        AttentionReason::RunLost { .. } => "run lost".to_owned(),
        AttentionReason::SetupStopped { message: Some(m) } => {
            format!("worktree setup failed: {}", one_line(m, 60))
        }
        AttentionReason::SetupStopped { message: None } => "worktree setup interrupted".to_owned(),
        AttentionReason::TurnCompleted {} => "done".to_owned(),
    }
}

/// A usage limit, with when it resets if that is known.
pub(super) fn usage_limit(resets_at_ms: Option<i64>, now_ms: i64) -> String {
    match resets_at_ms {
        Some(at) => {
            let verb = if at > now_ms { "resets" } else { "reset" };
            format!(
                "usage limit, {verb} {}",
                super::heartbeat::clock(at, now_ms)
            )
        }
        None => "usage limit".to_owned(),
    }
}

/// A duration in ms as one unit: `12s`, `3m`, `2h`, `4d`.
pub fn age(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// The first line of `text`, cut to `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max || text.trim().lines().count() > 1 {
        out.push('…');
    }
    out
}

/// When the running turn started, if one runs.
pub fn working_since(live: &LiveState) -> Option<i64> {
    match live.turn {
        TurnState::Running { since_ms, .. } => Some(since_ms),
        TurnState::Idle {} => None,
    }
}

/// One turn: the prompt that started it, if the window holds it, and what
/// followed until the next prompt.
pub struct Turn<'a> {
    pub prompt: Option<&'a Item>,
    pub items: Vec<&'a Item>,
}

/// The rows' turns, oldest first. A prompt starts a turn.
pub fn turns(rows: &[TimelineRow]) -> Vec<Turn<'_>> {
    let mut out: Vec<Turn<'_>> = Vec::new();
    for row in rows {
        match &row.item.body {
            ItemBody::UserMessage { .. } => out.push(Turn {
                prompt: Some(&row.item),
                items: Vec::new(),
            }),
            _ => match out.last_mut() {
                Some(turn) => turn.items.push(&row.item),
                None => out.push(Turn {
                    prompt: None,
                    items: vec![&row.item],
                }),
            },
        }
    }
    out
}

/// The heartbeat whose wake started a turn, if a recurring one did.
fn beat(turn: &Turn<'_>) -> Option<Beat> {
    match turn.prompt.map(|p| &p.body) {
        Some(ItemBody::UserMessage {
            source:
                Some(PromptSource::Chasm {
                    reason:
                        ChasmSource::Heartbeat {
                            id,
                            name,
                            once: false,
                            run,
                            ..
                        },
                }),
            ..
        }) => Some(Beat {
            name: name.clone(),
            key: name.clone().unwrap_or_else(|| id.clone()),
            run: *run,
        }),
        _ => None,
    }
}

/// What `read` shows of the turns.
#[derive(Clone, Copy)]
pub struct Shown {
    /// How many of the latest entries: turns, or runs of heartbeat wakes.
    pub turns: usize,
    /// Tool calls, one line each.
    pub tools: bool,
    /// Each heartbeat wake as its own turn, rather than folding a run of
    /// them into one entry.
    pub heartbeats: bool,
}

impl Shown {
    /// The latest turn, without tool calls.
    pub const LATEST: Self = Self {
        turns: 1,
        tools: false,
        heartbeats: false,
    };
}

/// The digest `read` prints: a status line, open requests, then the
/// prompts and replies of the latest turns `shown` says. A run of
/// heartbeat wakes folds into one entry, but the latest turn is shown in
/// full.
pub fn text(
    agents: &Agents,
    agent: &Agent,
    live: Option<&LiveSnapshot>,
    rows: &[TimelineRow],
    shown: Shown,
    now_ms: i64,
) -> String {
    let mut out = String::new();
    let since = live.and_then(|l| working_since(&l.state));
    let _ = write!(out, "{}: {}", agent.address, status(agent, now_ms, since));
    let _ = write!(
        out,
        ", last active {} ago",
        age(now_ms - agent.summary.last_activity_ms)
    );
    if let Some(live) = live
        && !live.queued.is_empty()
    {
        let _ = write!(out, ", {} queued", live.queued.len());
    }
    out.push('\n');
    if let Some(title) = &agent.summary.title {
        let _ = writeln!(out, "title: {title}");
    }
    if let Some(parent) = agent.summary.parent {
        let _ = writeln!(out, "parent: {}", agents.name(parent));
    }
    if let Some(live) = live {
        for (i, request) in live.state.open_requests.iter().enumerate() {
            out.push_str(&request_text(i + 1, request));
        }
    }
    turns_text(&mut out, agents, &turns(rows), shown);
    if let Some(live) = live
        && let RunState::Ended { outcome, .. } = &live.state.run
        && State::of(agent) == State::Failed
    {
        let _ = writeln!(out, "\nrun ended: {outcome:?}");
    }
    out
}

/// The latest of `all` turns `shown` says, as `read` prints them.
fn turns_text(out: &mut String, agents: &Agents, all: &[Turn<'_>], shown: Shown) {
    let mut beats: Vec<Option<Beat>> = all.iter().map(beat).collect();
    if let Some(last) = beats.last_mut() {
        *last = None;
    }
    let entries = fold::entries(&beats, !shown.heartbeats);
    let mut folded = false;
    for entry in &entries[entries.len().saturating_sub(shown.turns.max(1))..] {
        out.push('\n');
        let turn = match entry {
            Entry::Turn(i) => &all[*i],
            Entry::Beats(run) => {
                folded |= run.len() > 1;
                let (first, last) = (&beats[run.start], &beats[run.end - 1]);
                let label = fold::label(
                    first.as_ref().expect("a run of wakes"),
                    last.as_ref().expect("a run of wakes"),
                );
                let reply = (all[run.end - 1].items.iter())
                    .find_map(|i| match &i.body {
                        ItemBody::AssistantText { text, .. } if !text.trim().is_empty() => {
                            Some(one_line(text, 160))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| "(none)".to_owned());
                let _ = writeln!(out, "{label} (from chasm)");
                let _ = writeln!(out, "latest reply: {reply}");
                continue;
            }
        };
        turn_body(out, agents, turn, shown.tools);
    }
    if folded {
        out.push_str("\n(runs of heartbeat wakes are folded: --heartbeats shows each)\n");
    }
}

/// A turn as `read` prints it: its prompt, who sent it, then
/// [`turn_items`].
fn turn_body(out: &mut String, agents: &Agents, turn: &Turn<'_>, tools: bool) {
    match turn.prompt {
        Some(Item {
            body: ItemBody::UserMessage { text, source, .. },
            ..
        }) => {
            match source {
                Some(PromptSource::Agent { session, .. }) => {
                    let from = agents.name(*session);
                    let _ = writeln!(out, "prompt (from agent {from}):");
                }
                Some(PromptSource::Chasm { .. }) => out.push_str("prompt (from chasm):\n"),
                None => out.push_str("prompt:\n"),
            }
            indent(out, text);
        }
        _ => out.push_str("(no prompt)\n"),
    }
    turn_items(out, &turn.items, tools);
}

/// Turn `n` of `total` of `agent`, `rows` its prompt and what followed
/// it, as `read <agent>#<n>` prints it: a line naming it, the session's
/// title, then the turn as `read` prints one.
pub fn turn_text(
    agents: &Agents,
    agent: &Agent,
    (n, total): (u32, usize),
    rows: &[TimelineRow],
    tools: bool,
    now_ms: i64,
) -> String {
    let mut out = String::new();
    let _ = write!(out, "{}: turn {n} of {total}", agent.address);
    if let Some(at) = rows.first().map(|r| r.item.at_ms) {
        let _ = write!(out, ", {} ago", age(now_ms - at));
    }
    out.push('\n');
    if let Some(title) = &agent.summary.title {
        let _ = writeln!(out, "title: {title}");
    }
    out.push('\n');
    match turns(rows).first() {
        Some(turn) => turn_body(&mut out, agents, turn, tools),
        None => out.push_str("(no prompt)\n"),
    }
    out
}

/// Turn `n` of `total` of `agent`, `rows` its prompt and what followed
/// it, as `read <agent>#<n> --json` prints it.
pub fn turn_json(agent: &Agent, (n, total): (u32, usize), rows: &[TimelineRow]) -> Value {
    let all = turns(rows);
    let turn = all.first().map(|turn| {
        let mut value = turn_value(turn);
        value["n"] = n.into();
        value["at_ms"] = turn.prompt.map(|p| p.at_ms).into();
        value
    });
    json!({
        "agent": agent.address,
        "session": agent.id().to_string(),
        "title": agent.summary.title,
        "total_turns": total,
        "turn": turn,
    })
}

/// A turn's items after its prompt: its reply, the reports of subagents
/// that ended in it, its errors, and its tool calls one line each if
/// `tools`.
fn turn_items(out: &mut String, items: &[&Item], tools: bool) {
    let mut replied = false;
    // Whether the latest text printed is under the reply's heading.
    let mut in_reply = false;
    for item in items {
        match &item.body {
            ItemBody::AssistantText { text, .. } if !text.trim().is_empty() => {
                if !in_reply {
                    out.push_str("reply:\n");
                    in_reply = true;
                }
                replied = true;
                indent(out, text);
            }
            ItemBody::SubagentReport {
                title,
                outcome,
                text,
                ..
            } => {
                let title = one_line(title, 100);
                let how = outcome_word(*outcome);
                match title.is_empty() {
                    true => {
                        let _ = writeln!(out, "subagent report ({how}):");
                    }
                    false => {
                        let _ = writeln!(out, "subagent report ({how}): {title}:");
                    }
                }
                if let Some(text) = text {
                    indent(out, text);
                }
                in_reply = false;
            }
            ItemBody::ToolCall { .. } | ItemBody::Subagent { .. } if tools => {
                let _ = writeln!(out, "  · {}", tool_line(item));
            }
            ItemBody::Notice {
                notice: chasm_model::Notice::Error { message },
            } => {
                let _ = writeln!(out, "  ! {}", one_line(message, 200));
            }
            ItemBody::Notice {
                notice:
                    chasm_model::Notice::Moved {
                        from, to, changes, ..
                    },
            } => {
                let _ = writeln!(out, "  · {}", chasm_model::moved_text(from, to, *changes));
                in_reply = false;
            }
            _ => {}
        }
    }
    if !replied {
        out.push_str("(no reply yet)\n");
    }
}

/// How a subagent ended, in a word.
fn outcome_word(outcome: SubagentOutcome) -> &'static str {
    match outcome {
        SubagentOutcome::Finished => "finished",
        SubagentOutcome::Failed => "failed",
        SubagentOutcome::Stopped => "stopped",
    }
}

/// `text` with every line indented two spaces.
fn indent(out: &mut String, text: &str) {
    crate::fmt::indent(out, text);
}

/// An open request, numbered `n` as `approve --request` takes it.
fn request_text(n: usize, request: &OpenRequest) -> String {
    let mut out = String::new();
    match &request.req {
        Request::Approval {
            tool,
            input,
            always,
            ..
        } => {
            let _ = write!(out, "[{n}] approval: {tool} {}", input_summary(input));
            if let Some(grant) = SessionGrant::offered(&request.req) {
                let _ = write!(out, " (approve --always allows {})", grant.clause());
            } else if let Some(AlwaysOffer::Option { label, .. }) = always {
                let _ = write!(
                    out,
                    " (approve --always answers “{}”)",
                    one_line(label, 120)
                );
            }
            out.push('\n');
        }
        Request::Question { questions } => {
            let _ = writeln!(out, "[{n}] question:");
            for (q, question) in questions.iter().enumerate() {
                let multi = match question.multi_select {
                    true => " (several allowed, comma-separated)",
                    false => "",
                };
                let _ = writeln!(out, "  {}. {}{multi}", q + 1, question.question);
                for (o, option) in question.options.iter().enumerate() {
                    let _ = write!(out, "     {}) {}", o + 1, option.label);
                    if let Some(d) = &option.description {
                        let _ = write!(out, " — {}", one_line(d, 120));
                    }
                    out.push('\n');
                }
            }
        }
        Request::Interactive {} => {
            let _ = writeln!(out, "[{n}] private request — answer in chasm");
        }
        Request::Unsupported { subtype, .. } => {
            let _ = writeln!(
                out,
                "[{n}] request chasm can't answer ({subtype}): deny it or interrupt"
            );
        }
    }
    out
}

/// A tool call as one line: its name, what it acts on, and how it ended.
pub fn tool_line(item: &Item) -> String {
    match &item.body {
        ItemBody::ToolCall {
            name,
            input,
            result,
            ..
        } => {
            let outcome = match result.as_ref().map(|r| r.outcome) {
                None => "running",
                Some(ToolOutcome::Success) => "ok",
                Some(ToolOutcome::Error) => "error",
                Some(ToolOutcome::Interrupted) => "interrupted",
            };
            match result.as_ref().and_then(|r| r.exit_code) {
                Some(code) if code != 0 => {
                    format!("{name} {} ({outcome}, exit {code})", input_summary(input))
                }
                _ => format!("{name} {} ({outcome})", input_summary(input)),
            }
        }
        ItemBody::Subagent { description, .. } => {
            format!("subagent: {}", one_line(description, 100))
        }
        _ => String::new(),
    }
}

/// The part of a tool's input that says what it acts on.
fn input_summary(input: &Value) -> String {
    let field = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|k| input.get(k).and_then(Value::as_str));
    match field {
        Some(text) => one_line(text, 120),
        None if input.is_null() || input.as_object().is_some_and(|o| o.is_empty()) => String::new(),
        None => one_line(&input.to_string(), 120),
    }
}

/// The digest as JSON.
pub fn json(
    agent: &Agent,
    live: Option<&LiveSnapshot>,
    rows: &[TimelineRow],
    n: usize,
    now_ms: i64,
) -> Value {
    let all = turns(rows);
    let shown = &all[all.len().saturating_sub(n.max(1))..];
    let turns: Vec<Value> = shown.iter().map(turn_value).collect();
    json!({
        "agent": summary_json(agent, now_ms, live.map(|l| &l.state)),
        "requests": live.map(|l| &l.state.open_requests),
        "queued": live.map_or(0, |l| l.queued.len()),
        "turns": turns,
    })
}

/// A turn as `read --json` prints it.
fn turn_value(turn: &Turn<'_>) -> Value {
    let prompt = turn.prompt.and_then(|p| match &p.body {
        ItemBody::UserMessage { text, source, .. } => Some(json!({
            "text": text,
            "from": source.as_ref().and_then(PromptSource::session),
            "by_chasm": matches!(source, Some(PromptSource::Chasm { .. })),
            "heartbeat": beat(turn).map(|b| json!({
                "name": b.name,
                "key": b.key,
                "run": b.run,
            })),
        })),
        _ => None,
    });
    let reply: Vec<&str> = turn
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantText { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let reports: Vec<Value> = turn
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::SubagentReport {
                title,
                outcome,
                text,
                ..
            } => Some(json!({
                "title": title,
                "outcome": outcome_word(*outcome),
                "text": text,
            })),
            _ => None,
        })
        .collect();
    let tools: Vec<String> = turn
        .items
        .iter()
        .filter(|i| {
            matches!(
                i.body,
                ItemBody::ToolCall { .. } | ItemBody::Subagent { .. }
            )
        })
        .map(|i| tool_line(i))
        .collect();
    json!({
        "prompt": prompt,
        "reply": reply.join("\n\n"),
        "reports": reports,
        "tools": tools,
    })
}

/// An agent as `list --json` prints it; `live` is its live state, where
/// fetched.
pub fn summary_json(agent: &Agent, now_ms: i64, live: Option<&LiveState>) -> Value {
    let s = &agent.summary;
    let since_ms = live.and_then(working_since);
    let defaults = s.defaults.as_ref();
    // What its agent last reported running, else what it starts with.
    let model = (live.and_then(|l| l.model.clone()))
        .or_else(|| chosen(s.model.as_ref(), defaults.and_then(|d| d.model.as_ref())));
    let effort = (live.and_then(|l| l.effort.clone()))
        .or_else(|| chosen(s.effort.as_ref(), defaults.and_then(|d| d.effort.as_ref())));
    json!({
        "address": agent.address,
        "session": s.id,
        "project": agent.project,
        "worktree": s.worktree.as_ref().map(|w| &w.path),
        "harness": s.harness,
        "state": State::of(agent).as_str(),
        "status": status(agent, now_ms, since_ms),
        "title": s.title,
        "parent": s.parent,
        "model": model,
        "effort": effort,
        "queued": s.queued,
        "open_request": s.open_request,
        "last_activity_ms": s.last_activity_ms,
        "created_ms": s.created_ms,
    })
}

/// The model or effort a session's turns take: the one chosen for it, else
/// the one its harness starts with, as chasmd read it before the first run;
/// `None` where neither is known.
fn chosen(chosen: Option<&String>, default: Option<&chasm_protocol::Preset>) -> Option<String> {
    chosen
        .cloned()
        .or_else(|| default.map(|p| p.value().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemId, ItemStatus, ScopeId, TaskId};

    fn item(n: u32, body: ItemBody) -> Item {
        Item {
            id: ItemId::user(&format!("i{n}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body,
        }
    }

    fn reply(n: u32, text: &str) -> Item {
        item(
            n,
            ItemBody::AssistantText {
                text: text.into(),
                resume_at: None,
            },
        )
    }

    fn report(n: u32, outcome: SubagentOutcome, text: Option<&str>) -> Item {
        item(
            n,
            ItemBody::SubagentReport {
                task: TaskId("t".into()),
                launch: None,
                title: "Explore the dock".into(),
                model: None,
                agent_type: None,
                outcome,
                text: text.map(str::to_owned),
                stats: Default::default(),
                output_file: None,
            },
        )
    }

    fn prompt(n: u32, text: &str, source: Option<PromptSource>) -> Item {
        item(
            n,
            ItemBody::UserMessage {
                text: text.into(),
                action: None,
                attachments: Vec::new(),
                source,
                steers: None,
            },
        )
    }

    fn wake(n: u32, run: u32) -> Item {
        let reason = ChasmSource::Heartbeat {
            id: "b1".into(),
            name: Some("ci".into()),
            once: false,
            run,
            reports: Vec::new(),
        };
        prompt(n, "Heartbeat \"ci\"", Some(PromptSource::Chasm { reason }))
    }

    /// Consecutive wakes of a heartbeat read as one entry, which counts as
    /// one of the turns asked for; the latest turn is never folded.
    #[test]
    fn a_run_of_heartbeat_wakes_folds_into_one_entry() {
        let items = [
            prompt(1, "Fix the build", None),
            reply(2, "Fixed."),
            wake(3, 1),
            reply(4, "Still red."),
            wake(5, 2),
            reply(6, "CI is green.\nDetails follow."),
            prompt(7, "Thanks", None),
            reply(8, "Welcome."),
            wake(9, 3),
            reply(10, "Red again: the lint job fails."),
        ];
        let all: Vec<Turn<'_>> = items
            .chunks(2)
            .map(|t| Turn {
                prompt: Some(&t[0]),
                items: vec![&t[1]],
            })
            .collect();
        let agents = Agents::of(&[]);
        let shown = |turns, heartbeats| {
            let mut out = String::new();
            let shown = Shown {
                turns,
                tools: false,
                heartbeats,
            };
            turns_text(&mut out, &agents, &all, shown);
            out
        };
        assert_eq!(
            shown(3, false),
            "\nheartbeat \"ci\" runs 1-2 (from chasm)\n\
             latest reply: CI is green.…\n\
             \nprompt:\n  Thanks\nreply:\n  Welcome.\n\
             \nprompt (from chasm):\n  Heartbeat \"ci\"\nreply:\n  Red again: the lint job fails.\n\
             \n(runs of heartbeat wakes are folded: --heartbeats shows each)\n"
        );
        let each = shown(3, true);
        assert!(
            each.starts_with("\nprompt (from chasm):\n  Heartbeat \"ci\"\nreply:\n  CI is green."),
            "{each}"
        );
        assert!(!each.contains("folded"), "{each}");
        assert_eq!(
            beat(&all[1]).map(|b| (b.key, b.run)),
            Some(("ci".into(), 1))
        );
        assert_eq!(beat(&all[0]), None);
    }

    /// A subagent's report reads as what it said, under who said it; the
    /// lead's reply after it is under its own heading again.
    #[test]
    fn a_turn_shows_its_subagents_reports() {
        let items = [
            reply(1, "Handing it off."),
            report(2, SubagentOutcome::Finished, Some("Found it.\nIn dock.rs.")),
            report(3, SubagentOutcome::Stopped, None),
            reply(4, "It is in dock.rs."),
        ];
        let mut out = String::new();
        turn_items(&mut out, &items.iter().collect::<Vec<_>>(), false);
        assert_eq!(
            out,
            "reply:\n  Handing it off.\n\
             subagent report (finished): Explore the dock:\n  Found it.\n  In dock.rs.\n\
             subagent report (stopped): Explore the dock:\n\
             reply:\n  It is in dock.rs.\n"
        );
        let mut untitled = report(5, SubagentOutcome::Failed, None);
        if let ItemBody::SubagentReport { title, .. } = &mut untitled.body {
            title.clear();
        }
        let mut out = String::new();
        turn_items(&mut out, &[&untitled], false);
        assert_eq!(out, "subagent report (failed):\n(no reply yet)\n");
        let mut alone = String::new();
        turn_items(&mut alone, &[&items[1]], false);
        assert!(alone.ends_with("(no reply yet)\n"), "{alone}");
    }

    #[test]
    fn a_usage_limit_says_when_it_resets() {
        let now = 1_800_000_000_000;
        let at = now + 2 * 86_400_000;
        assert_eq!(
            usage_limit(Some(at), now),
            format!(
                "usage limit, resets {}",
                super::super::heartbeat::clock(at, now)
            )
        );
        assert!(usage_limit(Some(now - 1), now).starts_with("usage limit, reset "));
        assert_eq!(usage_limit(None, now), "usage limit");
    }
}
