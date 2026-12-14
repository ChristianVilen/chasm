//! One run of `codex app-server` as [`CanonicalEvent`]s.

use chasm_model::{LiveTail, PREVIEW_MAX, preview, raw_json, raw_json_or_text};
use std::collections::{HashMap, HashSet};

use chasm_model::{
    AgentInfo, AgentMode, AlwaysOffer, CanonicalEvent, Delta, Goal, GoalStatus, Handshake, Item,
    ItemBody, ItemId, ItemKind, ItemStatus, ModelOption, PlanSpan, PlanWindow, Question,
    QuestionOption, RateLimitInfo, Request, RequestId, ResetCause, Resolution, RunEvidence,
    RunMapper, RunOutcome, RunSeq, RunTracker, ScopeId, StdoutLine, TaskId, TaskKind, TaskState,
    TaskStatus, Todo, TodoOp, TodoStatus, ToolKind, ToolOutcome, ToolResult, TurnCause, TurnId,
    TurnOutcome, UsageSnapshot,
};
use serde_json::Value;

use crate::tools::{self, Call as ToolCall};
use crate::wire;

mod terminals;
use terminals::Command;

/// The decision that approves every call like the one asked about for
/// the rest of the thread, and how chasm offers it.
pub const ACCEPT_FOR_SESSION: &str = "acceptForSession";
const ACCEPT_FOR_SESSION_LABEL: &str = "Allow for this session";

/// Decodes one run of Codex's app server: what chasm wrote to it and what
/// it wrote back, in the order the shim observed them.
///
/// The events depend only on that evidence, its offsets and times, so
/// decoding a run again from its start gives the same events and item IDs.
/// A chasm turn starts with a prompt or manual compaction and lasts until
/// Codex completes the turn. Item keys:
///
/// - a prompt is `user:<uuid>` of the chasm action it carries;
/// - a tool call is `tool:` Codex's item ID;
/// - assistant text, reasoning and plans are block 0 of Codex's item ID;
/// - Codex's request of chasm is `req:` its run and JSON-RPC ID.
///
/// A turn's last reply can be forked from: its `resume_at` is Codex's ID
/// of the turn, which a fork keeps through. Codex says only once the turn
/// completes that nothing followed a reply, so the latest reply completes
/// once something else starts, or the turn ends.
pub struct CodexMapper {
    run: RunTracker,
    model: Option<String>,
    effort: Option<String>,
    models: Option<Vec<ModelOption>>,
    turns: u32,
    turn: Option<TurnId>,
    /// The turns Codex's running turn is to chasm: its prompt's, then one
    /// per prompt steering it.
    chain: Vec<TurnId>,
    /// Codex's ID of the turn running, once it names it.
    native_turn: Option<String>,
    /// The directory Codex uses for relative paths in a turn diff.
    cwd: String,
    /// Successful main-thread file changes and the latest cumulative
    /// diff received since the last of them.
    changed: Vec<String>,
    turn_diff: Option<(String, i64)>,
    /// Ended turns can still receive item completions.
    ended_turns: HashMap<String, TurnId>,
    /// chasm's requests awaiting Codex's response, by their JSON IDs.
    calls: HashMap<String, Call>,
    /// The thread's token totals Codex last reported, and what they were
    /// when the running turn started.
    totals: Totals,
    turn_base: Totals,
    window: Option<u64>,
    /// What the running turn failed with, if Codex said so before it
    /// completed.
    failure: Option<String>,
    /// Codex announced a retry during this native turn.
    saw_retry: bool,
    /// A manual request or automatic compaction item awaits completion.
    compacting: bool,
    /// Assistant messages, reasoning and plans being streamed, in the order
    /// they started.
    texts: Vec<Text>,
    /// Codex's IDs of the texts it completed: what it streams of one
    /// later changes nothing.
    done_texts: HashSet<String>,
    /// The latest reply Codex completed, while nothing came after it.
    last_reply: Option<Text>,
    /// The plan's usage windows Codex reported, each as last reported:
    /// a report holds only those that changed.
    plan: Vec<PlanWindow>,
    /// Tool calls by Codex's item ID.
    tools: HashMap<String, Tool>,
    /// Command exits that raced a Stop response, awaiting its verdict.
    stopping: std::collections::BTreeMap<String, ToolResult>,
    /// Codex's requests of chasm awaiting an answer.
    asks: Vec<RequestId>,
    /// The subagents of the run's thread, and theirs, by thread ID.
    agents: HashMap<String, Agent>,
    /// The nicknames Codex gave threads as they started.
    nicknames: HashMap<String, String>,
}

/// A subagent: a thread Codex started for an agent of the run, shown as
/// one card, its subagent item, with the thread's own items under it.
struct Agent {
    card: Item,
    /// The card's name is a placeholder, until Codex names the thread.
    unnamed: bool,
    /// Its latest reply, which is its report once its turn ends.
    report: Option<String>,
    /// What its turn failed with, if Codex said so first.
    error: Option<String>,
    ended: bool,
    /// When each of its items Codex started was seen, by Codex's ID.
    started: HashMap<String, i64>,
}

/// Where a thread's items show: the run's own in the main transcript, a
/// subagent's under its card.
#[derive(Clone)]
struct Origin {
    scope: ScopeId,
    parent: Option<ItemId>,
    ended_turn: Option<TurnId>,
}

impl Origin {
    const MAIN: Origin = Origin {
        scope: ScopeId::Main {},
        parent: None,
        ended_turn: None,
    };

    fn is_main(&self) -> bool {
        self.scope == ScopeId::Main {}
    }
}

enum Call {
    Initialize,
    Skills,
    Models,
    Config,
    Open,
    /// A new thread in place of the run's ([`wire::clear`]).
    Clear {
        turn: TurnId,
    },
    Compact {
        turn: TurnId,
    },
    Turn {
        turn: TurnId,
        mode: Option<AgentMode>,
    },
    Steer {
        turn: TurnId,
    },
    SetModel {
        model: String,
    },
    SetEffort {
        effort: String,
    },
    SetSpeed {
        tier: String,
    },
    Goal,
    Terminals(Vec<String>),
    CheckTerminal {
        key: String,
        native: String,
    },
    Terminate {
        key: String,
        native: String,
    },
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Reply,
    Reasoning,
    Plan,
}

impl TextKind {
    fn of(item: &Value) -> Option<Self> {
        match item["type"].as_str()? {
            "agentMessage" => Some(Self::Reply),
            "reasoning" => Some(Self::Reasoning),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }
}

/// One Codex item being streamed. Its chasm item opens with its first text.
struct Text {
    native: String,
    open: bool,
    kind: TextKind,
    /// Reasoning that has a summary: its raw content then isn't shown.
    summarized: bool,
    text: String,
    at_ms: i64,
    turn: Option<TurnId>,
}

struct Tool {
    call: ToolCall,
    done: bool,
    command: Option<Command>,
    /// Output Codex streamed, up to a little past what a preview holds.
    streamed: String,
    /// The end of a command's streamed output, while it runs.
    live: LiveTail,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
}

impl RunMapper for CodexMapper {
    fn pending_control(&self) -> Option<(String, Vec<u8>)> {
        if let Some(stop) = self.terminal_control() {
            return Some(stop);
        }
        let turn = self
            .tools
            .values()
            .filter_map(|tool| match tool.command {
                Some(Command::Pending { turn, .. }) => Some(turn),
                _ => None,
            })
            .max()?;
        let key = format!("terminals-{turn}");
        let msg = wire::list_terminals(&key, self.run.session()?);
        Some((key, wire::line(&msg)))
    }

    fn evidence(&mut self, ev: RunEvidence<'_>) -> Vec<CanonicalEvent> {
        let mut out = Vec::new();
        match ev {
            RunEvidence::Out {
                offset,
                line,
                at_ms,
            } => {
                let at = StdoutLine::new(offset, line, at_ms);
                self.out(&at, &mut out);
            }
            RunEvidence::In { bytes, at_ms, .. } => {
                for line in bytes.split(|&b| b == b'\n') {
                    if let Ok(msg) = serde_json::from_slice::<Value>(line)
                        && msg.is_object()
                    {
                        self.run.ensure(None, &mut out);
                        self.written(&msg, at_ms, &mut out);
                    }
                }
            }
        }
        out
    }

    fn end(&mut self, outcome: RunOutcome) -> Vec<CanonicalEvent> {
        let mut out = Vec::new();
        self.run.ensure(None, &mut out);
        self.settle_reply(None, &mut out);
        for (native, result) in std::mem::take(&mut self.stopping) {
            self.finish_terminal(&native, result, &mut out);
        }
        out.push(CanonicalEvent::RunEnded { outcome });
        out
    }
}

// The legacy speed "fast" and service tier "priority" name the same option.
fn tier_id(id: &str) -> &str {
    match id.trim() {
        "" | "standard" => chasm_model::STANDARD,
        "fast" => "priority",
        other => other,
    }
}

fn service_tiers(model: &Value) -> Vec<chasm_model::SpeedTier> {
    let mut tiers = Vec::<chasm_model::SpeedTier>::new();
    for row in ["serviceTiers", "additionalSpeedTiers"]
        .into_iter()
        .flat_map(|key| model[key].as_array().into_iter().flatten())
    {
        let Some(id) = row["id"].as_str().or_else(|| row.as_str()).map(tier_id) else {
            continue;
        };
        if id == chasm_model::STANDARD || tiers.iter().any(|t| t.id == id) {
            continue;
        }
        let name = row["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(match id {
                "priority" => "Fast",
                "ultrafast" => "Ultrafast",
                "flex" => "Flex",
                _ => id,
            });
        tiers.push(chasm_model::SpeedTier {
            id: id.into(),
            name: name.into(),
            description: row["description"].as_str().unwrap_or_default().into(),
        });
    }
    tiers
}

fn speed(tier: String) -> CanonicalEvent {
    CanonicalEvent::Speed {
        report: chasm_model::SpeedReport {
            tier,
            ..Default::default()
        },
    }
}

/// The mode `settings`, a turn's parameters or an opened thread's, run
/// in. A thread opens in read-only `sandbox` for every mode that asks.
fn approval_mode(settings: &Value) -> Option<AgentMode> {
    crate::launch::turn_mode(settings)
}

fn report_approvals(mode: Option<AgentMode>, out: &mut Vec<CanonicalEvent>) {
    if let Some(mode) = mode {
        out.push(CanonicalEvent::Mode {
            mode: mode.as_str().to_owned(),
        });
    }
}

fn report_speed(settings: &Value, out: &mut Vec<CanonicalEvent>) {
    if let Some(value) = settings.get("serviceTier") {
        out.push(speed(
            tier_id(value.as_str().unwrap_or(chasm_model::STANDARD)).into(),
        ));
    }
}

/// The models in `model/list`'s `data`, without the hidden ones.
pub fn model_list(data: &Value) -> Vec<ModelOption> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let id = m["model"].as_str().or(m["id"].as_str())?;
            Some(ModelOption {
                id: id.to_owned(),
                name: m["displayName"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                provider: None,
                efforts: m["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str())
                    .map(str::to_owned)
                    .collect(),
                speeds: service_tiers(m),
                default: m["isDefault"] == true,
                default_effort: m["defaultReasoningEffort"]
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect()
}

impl CodexMapper {
    pub fn new(run: RunSeq) -> Self {
        Self {
            run: RunTracker::new(run),
            model: None,
            effort: None,
            models: None,
            turns: 0,
            turn: None,
            chain: Vec::new(),
            native_turn: None,
            cwd: String::new(),
            changed: Vec::new(),
            turn_diff: None,
            ended_turns: HashMap::new(),
            calls: HashMap::new(),
            totals: Totals::default(),
            turn_base: Totals::default(),
            window: None,
            failure: None,
            saw_retry: false,
            compacting: false,
            texts: Vec::new(),
            done_texts: HashSet::new(),
            last_reply: None,
            plan: Vec::new(),
            tools: HashMap::new(),
            stopping: Default::default(),
            asks: Vec::new(),
            agents: HashMap::new(),
            nicknames: HashMap::new(),
        }
    }

    /// A line of Codex's stdout.
    fn out(&mut self, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let text = at.payload();
        if text.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        self.run.ensure(None, out);
        let known = match serde_json::from_slice::<Value>(text) {
            Ok(msg) if let Some(ev) = CanonicalEvent::interaction(self.run.seq, &msg) => {
                out.push(ev);
                true
            }
            Ok(msg) if msg["method"].is_string() && msg.get("id").is_some() => {
                self.request(&msg, at, out)
            }
            Ok(msg) if msg["method"].is_string() => self.notification(&msg, at, out),
            Ok(msg) if msg.get("id").is_some() => self.response(&msg, out),
            _ => false,
        };
        if !known {
            let json = raw_json_or_text(text);
            out.push(CanonicalEvent::Raw {
                at: at.position(self.run.seq),
                json,
            });
        }
    }

    /// A message chasm wrote to Codex: a request, or its answer to one of
    /// Codex's.
    fn written(&mut self, msg: &Value, at_ms: i64, out: &mut Vec<CanonicalEvent>) {
        let Some(id) = msg.get("id").map(wire::provider_id) else {
            return;
        };
        let Some(method) = msg["method"].as_str() else {
            return self.answered(&id, msg, out);
        };
        let call = match method {
            "initialize" => Call::Initialize,
            "skills/extraRoots/set" => Call::Skills,
            "model/list" => Call::Models,
            "config/read" => Call::Config,
            "thread/start" if self.run.session().is_some() => self.clear(msg, out),
            "thread/start" | "thread/resume" | "thread/fork" => {
                if let Some(cwd) = msg["params"]["cwd"].as_str() {
                    self.cwd = cwd.to_owned();
                }
                Call::Open
            }
            "turn/start" => self.prompt(msg, false, at_ms, out),
            "thread/compact/start" => {
                let turn = self.start_turn(TurnCause::Compact {}, out);
                self.compacting = true;
                out.push(CanonicalEvent::Compacting {});
                Call::Compact { turn }
            }
            "turn/steer" => self.prompt(msg, true, at_ms, out),
            "thread/settings/update" => {
                let params = &msg["params"];
                match (params["model"].as_str(), params["effort"].as_str()) {
                    (Some(model), _) => Call::SetModel {
                        model: model.to_owned(),
                    },
                    (None, Some(effort)) => Call::SetEffort {
                        effort: effort.to_owned(),
                    },
                    _ if params.get("serviceTier").is_some() => Call::SetSpeed {
                        tier: tier_id(
                            params["serviceTier"]
                                .as_str()
                                .unwrap_or(chasm_model::STANDARD),
                        )
                        .into(),
                    },
                    _ => Call::Other,
                }
            }
            "thread/goal/set" | "thread/goal/clear" => Call::Goal,
            "thread/backgroundTerminals/list" => self.listing_terminals(&msg["id"]),
            "thread/backgroundTerminals/terminate" => self.stopping_terminal(msg),
            _ => Call::Other,
        };
        self.calls.insert(id, call);
    }

    /// A new thread chasm started in place of the run's: the turn of the
    /// prompt that asked for it, which shows as the notice it gives
    /// rather than as a message.
    fn clear(&mut self, msg: &Value, out: &mut Vec<CanonicalEvent>) -> Call {
        self.settle_reply(None, out);
        let cause = TurnCause::Prompt {
            action: wire::clear_action(msg),
            message: None,
        };
        Call::Clear {
            turn: self.start_turn(cause, out),
        }
    }

    /// A turn chasm started: the prompt's turn. Or a prompt joining the
    /// running turn (`steer`), which continues as the prompt's.
    fn prompt(
        &mut self,
        msg: &Value,
        steer: bool,
        at_ms: i64,
        out: &mut Vec<CanonicalEvent>,
    ) -> Call {
        self.settle_reply(None, out);
        let action = wire::turn_action(msg);
        let id = msg["id"].as_str().unwrap_or_default();
        let steer = steer && self.turn.is_some();
        let cause = match steer {
            true => TurnCause::Steer { action },
            false => TurnCause::Prompt {
                action,
                message: Some(id.to_owned()),
            },
        };
        let turn = self.start_turn(cause, out);
        if steer && let Some(action) = action {
            out.push(CanonicalEvent::SteerPending { turn, action });
        }
        let text = msg["params"]["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["type"] == "text")
            .filter_map(|i| i["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let item_id = match action {
            Some(action) => ItemId::for_action(action),
            None => ItemId::user(&format!("{}-{id}", self.run.seq)),
        };
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: item_id,
                scope: ScopeId::Main {},
                parent: None,
                turn: Some(turn),
                status: ItemStatus::Complete,
                at_ms,
                body: ItemBody::UserMessage {
                    attachments: Vec::new(),
                    text,
                    action,
                    source: None,
                },
            },
        });
        match steer {
            true => Call::Steer { turn },
            false => Call::Turn {
                turn,
                mode: approval_mode(&msg["params"]),
            },
        }
    }

    /// chasm's answer to Codex's request `id`. An approval's `cancel` and
    /// a question answered with no answers at all are chasm declining it,
    /// for the user or for an interrupt.
    fn answered(&mut self, id: &str, msg: &Value, out: &mut Vec<CanonicalEvent>) {
        let declined = msg["result"]["answers"]
            .as_object()
            .is_some_and(|a| a.is_empty());
        let how = match msg["result"]["decision"].as_str() {
            _ if msg.get("error").is_some() => Resolution::Refused {},
            None if declined => Resolution::Denied {
                action: None,
                message: None,
            },
            Some(decision @ ("accept" | ACCEPT_FOR_SESSION)) => Resolution::Approved {
                action: None,
                always: decision == ACCEPT_FOR_SESSION,
                rules: Vec::new(),
                mode: None,
            },
            Some(_) => Resolution::Denied {
                action: None,
                message: None,
            },
            None => Resolution::Answered {
                action: None,
                answers: Vec::new(),
            },
        };
        self.resolve(id, how, out);
    }

    /// Codex's response to one of chasm's requests. Returns `false` for one
    /// chasm didn't send.
    fn response(&mut self, msg: &Value, out: &mut Vec<CanonicalEvent>) -> bool {
        let Some(call) = self.calls.remove(&wire::provider_id(&msg["id"])) else {
            return false;
        };
        let error = msg.get("error").map(|e| {
            e["message"]
                .as_str()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or("Codex refused the request")
                .to_owned()
        });
        let result = &msg["result"];
        match (call, error) {
            (Call::Terminals(items), error) => self.terminals(items, result, error, out),
            (Call::CheckTerminal { key, native }, error) => {
                self.checked_terminal(key, native, result, error, out)
            }
            (Call::Terminate { key, native }, error) => {
                self.terminated(key, native, result, error, out)
            }
            (Call::Initialize, None) => out.push(CanonicalEvent::Handshake {
                stage: Handshake::Initialized {},
            }),
            (Call::Initialize | Call::Open, Some(e)) => self.fail(e, out),
            // Without the user's instructions the thread opens with chasm's
            // alone: a configuration Codex can't read is no reason to fail.
            (Call::Config, error) => out.push(CanonicalEvent::Handshake {
                stage: Handshake::Configured {
                    developer_instructions: result["config"]["developer_instructions"]
                        .as_str()
                        .filter(|_| error.is_none())
                        .map(str::to_owned),
                    unread: error.is_some() || !result["config"].is_object(),
                },
            }),
            (Call::Skills, Some(e)) => {
                self.notice(format!("Codex can't load chasm's skill: {e}"), out);
            }
            (Call::Models, None) => self.list_models(&result["data"], out),
            (Call::Models, Some(e)) => {
                self.notice(format!("Codex can't list its models: {e}"), out);
            }
            (Call::Open, None) => self.thread(result, out),
            (Call::Clear { turn }, error) => self.cleared(turn, result, error, out),
            (Call::Turn { turn, mode }, None) => {
                report_approvals(mode, out);
                if self.turn == Some(turn) {
                    self.name_turn(result["turn"]["id"].as_str(), out);
                }
            }
            // Acceptance says nothing about the compaction's outcome.
            (Call::Compact { .. } | Call::Steer { .. }, None) => {}
            (Call::Compact { turn }, Some(message)) => {
                if self.turn == Some(turn) {
                    out.push(CanonicalEvent::CompactFailed {
                        message: Some(message.clone()),
                    });
                    self.end_turn(TurnOutcome::Error { message }, out);
                }
            }
            (Call::Steer { turn }, Some(e)) => {
                // The steered turn is Codex's and goes on: the prompt it
                // didn't take ends as the steer's own turn.
                let message = format!("Codex didn't take the prompt: {e}");
                if self.chain.first() != Some(&turn) && self.chain.contains(&turn) {
                    self.chain.retain(|t| *t != turn);
                    self.turn = self.chain.last().copied();
                    out.push(CanonicalEvent::TurnEnded {
                        turn,
                        outcome: TurnOutcome::Error { message },
                    });
                } else {
                    self.notice(message, out);
                }
            }
            (Call::Turn { turn, .. }, Some(e)) => {
                if self.turn == Some(turn) {
                    self.end_turn(TurnOutcome::Error { message: e }, out);
                } else {
                    self.notice(e, out);
                }
            }
            (Call::SetModel { model }, None) => {
                self.model = Some(model.clone());
                out.push(CanonicalEvent::ModelSwitched { model });
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            (Call::SetModel { model }, Some(e)) => {
                self.notice(format!("Codex can't switch to {model}: {e}"), out);
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            (Call::SetSpeed { tier }, error) => {
                if let Some(e) = error {
                    self.notice(format!("Codex can't change service tier: {e}"), out);
                } else {
                    out.push(speed(tier));
                }
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            (Call::SetEffort { effort }, None) => {
                self.set_effort(Some(&effort), out);
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            (Call::SetEffort { effort }, Some(e)) => {
                self.notice(format!("Codex can't reason at {effort}: {e}"), out);
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            // Its notification tells what the goal now is.
            (Call::Goal, None) => {}
            (Call::Goal, Some(e)) => {
                self.notice(format!("Codex didn't change the goal: {e}"), out);
            }
            (Call::Skills, None) | (Call::Other, _) => {}
        }
        true
    }

    /// The thread the run opened, which readies it.
    fn thread(&mut self, result: &Value, out: &mut Vec<CanonicalEvent>) {
        let Some(thread) = result["thread"]["id"].as_str().filter(|s| !s.is_empty()) else {
            return self.fail("Codex opened a thread without naming it".to_owned(), out);
        };
        self.run.ensure(Some(thread), out);
        if let Some(cwd) = result["cwd"].as_str() {
            self.cwd = cwd.to_owned();
        }
        out.push(CanonicalEvent::Handshake {
            stage: Handshake::Ready {
                session: thread.to_owned(),
            },
        });
        if let Some(model) = result["model"].as_str() {
            self.report_model(model, out);
        }
        report_approvals(approval_mode(result), out);
        report_speed(result, out);
        if let Some(effort) = result["reasoningEffort"].as_str() {
            self.set_effort(Some(effort), out);
        }
    }

    /// Codex's answer to a [`Call::Clear`]: the run goes on in the new
    /// thread, with none of the old one's turns, totals or goal.
    fn cleared(
        &mut self,
        turn: TurnId,
        result: &Value,
        error: Option<String>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let thread = result["thread"]["id"].as_str().filter(|s| !s.is_empty());
        let outcome = match (error, thread) {
            (Some(e), _) => TurnOutcome::Error {
                message: format!("Codex can't start a new thread: {e}"),
            },
            (None, None) => TurnOutcome::Error {
                message: "Codex started a thread without naming it".to_owned(),
            },
            (None, Some(_)) => {
                out.push(CanonicalEvent::ContextReset {
                    cause: ResetCause::Clear,
                });
                out.push(CanonicalEvent::Goal { goal: None });
                self.ended_turns.clear();
                self.totals = Totals::default();
                self.turn_base = Totals::default();
                self.thread(result, out);
                TurnOutcome::Completed {}
            }
        };
        if self.turn == Some(turn) {
            self.end_turn(outcome, out);
        } else if let TurnOutcome::Error { message } = outcome {
            self.notice(message, out);
        }
    }

    /// The run can't take prompts: `message` ends a turn of its own, so it
    /// shows and stays with the live state.
    fn fail(&mut self, message: String, out: &mut Vec<CanonicalEvent>) {
        out.push(CanonicalEvent::Handshake {
            stage: Handshake::Failed {},
        });
        self.ensure_turn(out);
        self.end_turn(TurnOutcome::Error { message }, out);
    }

    /// One of Codex's notifications. Returns `false` for one chasm doesn't
    /// know, which the caller keeps raw.
    fn notification(
        &mut self,
        msg: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> bool {
        let params = &msg["params"];
        // Codex tells every client of the threads it starts besides the
        // run's own, such as the agents a turn spawns: theirs aren't the
        // run's.
        if let (Some(ours), Some(theirs)) = (self.run.session(), params["threadId"].as_str())
            && ours != theirs
        {
            // A subagent's own work shows under its card.
            if self.agents.contains_key(theirs) {
                let theirs = theirs.to_owned();
                self.agent_notification(&theirs, msg, at, out);
            }
            return true;
        }
        let method = msg["method"].as_str().unwrap_or_default();
        let native = match method {
            "turn/started" | "turn/completed" => params["turn"]["id"].as_str(),
            _ => params["turnId"].as_str(),
        };
        if let Some(turn) = native.and_then(|id| self.ended_turns.get(id)).copied() {
            if method == "item/commandExecution/outputDelta" {
                return self.tool_progress(method, params, true, at, out);
            }
            if method == "item/completed" {
                let origin = Origin {
                    ended_turn: Some(turn),
                    ..Origin::MAIN
                };
                self.item_completed(&params["item"], &origin, at, out);
                return true;
            }
            if method == "turn/diff/updated"
                || method.starts_with("item/")
                || matches!(
                    method,
                    "turn/started" | "turn/completed" | "turn/plan/updated" | "error"
                )
            {
                return true;
            }
        }
        if self.tool_progress(method, params, true, at, out) {
            return true;
        }
        match method {
            "turn/started" => {
                if let (Some(active), Some(started)) = (self.native_turn.as_deref(), native)
                    && active != started
                {
                    self.start_turn(TurnCause::Resume {}, out);
                }
                self.ensure_turn(out);
                self.name_turn(native, out);
            }
            "turn/completed" => self.turn_completed(&params["turn"], out),
            "turn/diff/updated" => {
                // A native turn spanning several prompts has no separate
                // cumulative diff for each prompt.
                if self.chain.len() == 1
                    && self.changed.len() > 1
                    && self
                        .native_turn
                        .as_deref()
                        .is_none_or(|id| Some(id) == native)
                    && let Some(diff) = params["diff"].as_str()
                {
                    self.turn_diff = Some((diff.to_owned(), at.at_ms()));
                }
            }
            "turn/plan/updated" => {
                if let Some(steps) = params["plan"].as_array() {
                    let todos = steps.iter().filter_map(plan_step).collect();
                    out.push(CanonicalEvent::Todos {
                        op: TodoOp::Replace { todos },
                    });
                }
            }
            // The steer RPC only acknowledges receipt. Codex echoes
            // clientUserMessageId as clientId when it takes the input.
            "item/started" | "item/completed" if params["item"]["type"] == "userMessage" => {
                if native.is_some()
                    && native == self.native_turn.as_deref()
                    && let Some(action) = params["item"]["clientId"]
                        .as_str()
                        .and_then(|id| id.parse().ok())
                {
                    out.push(CanonicalEvent::UserMessageRecorded { action });
                }
            }
            "item/started" => self.item_started(&params["item"], at, out),
            "item/completed" => self.item_completed(&params["item"], &Origin::MAIN, at, out),
            "item/agentMessage/delta" => self.delta(params, TextKind::Reply, at, out),
            "item/plan/delta" => self.delta(params, TextKind::Plan, at, out),
            "item/reasoning/summaryTextDelta" => {
                self.delta(params, TextKind::Reasoning, at, out);
                let native = params["itemId"].as_str().unwrap_or_default();
                if let Some(ix) = self.text_ix(native) {
                    self.texts[ix].summarized = true;
                }
            }
            // A model that reasons in the open, with no summary, streams
            // its reasoning here. It reads as the summary does, and where
            // there is a summary it is the one shown.
            "item/reasoning/textDelta" => {
                let native = params["itemId"].as_str().unwrap_or_default();
                if !self
                    .text_ix(native)
                    .is_some_and(|ix| self.texts[ix].summarized)
                {
                    self.delta(params, TextKind::Reasoning, at, out);
                }
            }
            "item/reasoning/summaryPartAdded" => {
                // A new paragraph of the summary.
                let native = params["itemId"].as_str().unwrap_or_default();
                if let Some(ix) = self.text_ix(native)
                    && !self.texts[ix].text.is_empty()
                {
                    self.push_text(ix, "\n\n", at, out);
                }
            }
            "thread/goal/updated" => {
                if let Some(goal) = goal(&params["goal"]) {
                    out.push(CanonicalEvent::Goal { goal: Some(goal) });
                }
            }
            "thread/goal/cleared" => out.push(CanonicalEvent::Goal { goal: None }),
            "thread/started" => {
                let thread = &params["thread"];
                if let (Some(id), Some(nickname)) =
                    (thread["id"].as_str(), thread["agentNickname"].as_str())
                {
                    self.named(id, nickname, out);
                }
            }
            "account/rateLimits/updated" => {
                if let Some(limit) = rate_limit(&params["rateLimits"], &mut self.plan) {
                    out.push(CanonicalEvent::RateLimit { limit });
                }
            }
            "thread/tokenUsage/updated" => {
                self.usage(&params["tokenUsage"], params["turnId"].as_str(), out);
            }
            "thread/settings/updated" => {
                let settings = &params["threadSettings"];
                report_speed(settings, out);
                if let Some(model) = settings["model"].as_str()
                    && self.model.as_deref() != Some(model)
                {
                    self.report_model(model, out);
                }
                // A null effort is the model's default.
                if settings.get("effort").is_some() {
                    self.set_effort(settings["effort"].as_str(), out);
                }
            }
            "model/rerouted" => {
                if let Some(model) = params["toModel"].as_str() {
                    self.report_model(model, out);
                }
            }
            "error" => {
                // Codex retries some failures itself; the turn's end says
                // how one it gave up on ended it.
                if params["willRetry"] == true {
                    self.saw_retry = true;
                    out.push(CanonicalEvent::ProviderRetry {
                        retry: Some(provider_retry(&params["error"])),
                    });
                } else {
                    if std::mem::take(&mut self.saw_retry) {
                        out.push(CanonicalEvent::ProviderRetry { retry: None });
                    }
                    self.failure = params["error"]["message"].as_str().map(str::to_owned);
                }
            }
            "warning" | "guardianWarning" => {
                if let Some(message) = params["message"].as_str().filter(|m| !m.trim().is_empty()) {
                    self.notice(message.to_owned(), out);
                }
            }
            "configWarning" => {
                let summary = params["summary"]
                    .as_str()
                    .unwrap_or("Codex's config has a problem");
                self.notice(summary.to_owned(), out);
            }
            "serverRequest/resolved" => {
                // Codex settled it without chasm's answer: the turn it was
                // for ended.
                let id = wire::provider_id(&params["requestId"]);
                self.resolve(&id, Resolution::Cancelled {}, out);
            }
            // What Codex reports that chasm reads elsewhere or has no
            // place for: the user's own message echoed, the thread's
            // status and name (its index file holds the name), Codex's
            // hooks and MCP servers starting, and accounts.
            "thread/status/changed"
            | "thread/readState/changed"
            | "thread/name/updated"
            | "thread/compacted"
            | "thread/closed"
            | "thread/archived"
            | "thread/unarchived"
            | "thread/environment/connected"
            | "thread/environment/disconnected"
            | "turn/moderationMetadata"
            | "item/commandExecution/terminalInteraction"
            | "item/autoApprovalReview/started"
            | "item/autoApprovalReview/completed"
            | "hook/started"
            | "hook/completed"
            | "skills/changed"
            | "mcpServer/startupStatus/updated"
            | "account/updated"
            | "remoteControl/status/changed"
            | "deprecationNotice"
            | "fs/changed"
            | "app/list/updated" => {}
            _ => return false,
        }
        true
    }

    /// Codex ended a turn.
    fn turn_completed(&mut self, turn: &Value, out: &mut Vec<CanonicalEvent>) {
        if self.turn.is_none()
            || matches!((self.native_turn.as_deref(), turn["id"].as_str()),
                (Some(active), Some(ended)) if active != ended)
        {
            return;
        }
        let error = turn["error"]["message"]
            .as_str()
            .filter(|m| !m.trim().is_empty())
            .map(str::to_owned);
        let ours = turn["id"]
            .as_str()
            .is_some_and(|id| self.native_turn.as_deref() == Some(id));
        let fork_at = match turn["status"].as_str() {
            Some("completed") if ours && self.failure.is_none() => self.native_turn.clone(),
            _ => None,
        };
        self.settle_reply(fork_at, out);
        let outcome = match turn["status"].as_str() {
            Some("interrupted") => TurnOutcome::Interrupted {},
            Some("failed") => TurnOutcome::Error {
                message: error
                    .or_else(|| self.failure.take())
                    .unwrap_or_else(|| "the turn failed".to_owned()),
            },
            _ => match self.failure.take() {
                Some(message) => TurnOutcome::Error { message },
                None => TurnOutcome::Completed {},
            },
        };
        // A compaction that fails never completes: it failed with the
        // turn's error, or, after the turn's answer, without failing the
        // turn. One the turn's interrupt cut short ends with it.
        if self.compacting {
            match &outcome {
                TurnOutcome::Interrupted {} => {}
                TurnOutcome::Error { message } => out.push(CanonicalEvent::CompactFailed {
                    message: Some(message.clone()),
                }),
                _ => out.push(CanonicalEvent::CompactFailed { message: None }),
            }
        }
        self.end_turn(outcome, out);
    }

    fn tool_progress(
        &mut self,
        method: &str,
        params: &Value,
        keep_output: bool,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> bool {
        let output = matches!(
            method,
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta"
        );
        if !output
            && !matches!(
                method,
                "item/fileChange/patchUpdated" | "item/mcpToolCall/progress"
            )
        {
            return false;
        }
        let Some(native) = params["itemId"].as_str() else {
            return true;
        };
        let Some(tool) = self.tools.get_mut(native).filter(|tool| !tool.done) else {
            return true;
        };
        if output {
            let Some(delta) = params["delta"].as_str().filter(|delta| !delta.is_empty()) else {
                return true;
            };
            if keep_output {
                if tool.streamed.len() <= PREVIEW_MAX {
                    tool.streamed.push_str(delta);
                }
                if method == "item/commandExecution/outputDelta" {
                    tool.live.push(delta);
                    if let Some(tail) = tool.live.report(at.at_ms()) {
                        out.push(CanonicalEvent::ToolProgress {
                            id: ItemId::tool(self.run.seq, native),
                            tail,
                        });
                        return true;
                    }
                }
            }
        }
        out.push(CanonicalEvent::WorkObserved {});
        true
    }

    fn item_started(&mut self, item: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let Some(native) = item["id"].as_str() else {
            return;
        };
        if let Some(kind) = TextKind::of(item) {
            if self.done_texts.contains(native) || self.text_ix(native).is_some() {
                return;
            }
            let ix = self.text(native, kind, at, out);
            if let Some(text) = item["text"].as_str().filter(|t| !t.is_empty()) {
                self.push_text(ix, text, at, out);
            }
            return;
        }
        match item["type"].as_str().unwrap_or_default() {
            "subAgentActivity" | "collabAgentToolCall" => {
                self.agent_item(item, false, &Origin::MAIN, at, out);
            }
            "contextCompaction" => {
                if !self.compacting {
                    self.settle_reply(None, out);
                    self.compacting = true;
                    out.push(CanonicalEvent::Compacting {});
                }
            }
            _ => {
                if let Some(call) = tools::call(item) {
                    self.tool_start(native, call, &Origin::MAIN, at, out);
                }
            }
        }
    }

    fn item_completed(
        &mut self,
        item: &Value,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(native) = item["id"].as_str() else {
            return;
        };
        if let Some(kind) = TextKind::of(item) {
            // A question is actionable as soon as its item completes,
            // even if nothing else streams before the turn ends.
            if kind == TextKind::Reply
                && let Some(body) = crate::async_questions::message(native, item)
            {
                if !self.done_texts.insert(native.to_owned()) {
                    return;
                }
                if origin.ended_turn.is_none() {
                    self.ensure_turn(out);
                    self.settle_reply(None, out);
                }
                let at_ms = self
                    .text_ix(native)
                    .map_or_else(|| at.at_ms(), |ix| self.texts.remove(ix).at_ms);
                out.push(CanonicalEvent::ItemCompleted {
                    item: Item {
                        id: ItemId::message_block(self.run.seq, native, 0),
                        scope: ScopeId::Main {},
                        parent: None,
                        turn: origin.ended_turn.or(self.turn),
                        status: ItemStatus::Complete,
                        at_ms,
                        body,
                    },
                });
                return;
            }
            let text = if kind == TextKind::Reasoning {
                reasoning_text(item)
            } else {
                item["text"].as_str().unwrap_or_default().to_owned()
            };
            if let Some(turn) = origin.ended_turn {
                if !text.is_empty() && self.done_texts.insert(native.to_owned()) {
                    complete_text(
                        self.run.seq,
                        Text {
                            native: native.to_owned(),
                            open: true,
                            kind,
                            summarized: false,
                            text,
                            at_ms: at.at_ms(),
                            turn: Some(turn),
                        },
                        ItemStatus::Complete,
                        None,
                        out,
                    );
                }
            } else {
                self.complete_text(native, kind, &text, at, out);
            }
            return;
        }
        match item["type"].as_str().unwrap_or_default() {
            "subAgentActivity" | "collabAgentToolCall" => {
                self.agent_item(item, true, origin, at, out);
            }
            "contextCompaction" => {
                if origin.ended_turn.is_some() {
                    return;
                }
                self.compacting = false;
                self.settle_reply(None, out);
                out.push(CanonicalEvent::Compacted {
                    pre_tokens: None,
                    post_tokens: None,
                });
            }
            _ => {
                if let Some(call) = tools::call(item) {
                    self.tool_end(native, call, item, origin, at, out);
                }
            }
        }
    }

    /// The index of the text Codex streams as item `native`, started at
    /// `at` if it isn't yet.
    fn text(
        &mut self,
        native: &str,
        kind: TextKind,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> usize {
        if let Some(ix) = self.text_ix(native) {
            return ix;
        }
        self.ensure_turn(out);
        self.texts.push(Text {
            native: native.to_owned(),
            open: false,
            kind,
            summarized: false,
            text: String::new(),
            at_ms: at.at_ms(),
            turn: self.turn,
        });
        self.texts.len() - 1
    }

    fn text_ix(&self, native: &str) -> Option<usize> {
        self.texts.iter().position(|t| t.native == native)
    }

    /// A streamed part of an item's text.
    fn delta(
        &mut self,
        params: &Value,
        kind: TextKind,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let (Some(native), Some(delta)) = (params["itemId"].as_str(), params["delta"].as_str())
        else {
            return;
        };
        if delta.is_empty() || self.done_texts.contains(native) {
            return;
        }
        let ix = self.text(native, kind, at, out);
        self.push_text(ix, delta, at, out);
    }

    /// Appends `delta` to text `ix`, opening its item first if it has
    /// none.
    fn push_text(
        &mut self,
        ix: usize,
        delta: &str,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let id = self.open_text(ix, at, out);
        self.texts[ix].text.push_str(delta);
        out.push(CanonicalEvent::ItemDelta {
            id,
            delta: Delta::Text {
                text: delta.to_owned(),
            },
        });
    }

    fn open_text(
        &mut self,
        ix: usize,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> ItemId {
        if !self.texts[ix].open {
            self.settle_reply(None, out);
        }
        let run = self.run.seq;
        let text = &mut self.texts[ix];
        let id = ItemId::message_block(run, &text.native, 0);
        if !text.open {
            text.open = true;
            text.at_ms = at.at_ms();
            out.push(CanonicalEvent::ItemStarted {
                id: id.clone(),
                kind: match text.kind {
                    TextKind::Reply => ItemKind::AssistantText {},
                    TextKind::Reasoning => ItemKind::Reasoning {},
                    TextKind::Plan => ItemKind::Plan {},
                },
                scope: ScopeId::Main {},
                parent: None,
            });
        }
        id
    }

    /// Codex's final text of item `native`, which settles it.
    fn complete_text(
        &mut self,
        native: &str,
        kind: TextKind,
        text: &str,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if !self.done_texts.insert(native.to_owned()) {
            return;
        }
        let ix = self.text(native, kind, at, out);
        // Codex's text is final, so what wasn't streamed shows now.
        match text.strip_prefix(self.texts[ix].text.as_str()) {
            Some(rest) if !rest.is_empty() => self.push_text(ix, rest, at, out),
            Some(_) => {}
            None if kind == TextKind::Plan && text.is_empty() => {}
            None => {
                self.open_text(ix, at, out);
                self.texts[ix].text = text.to_owned();
            }
        }
        let text = self.texts.remove(ix);
        match text.kind {
            TextKind::Reply => self.last_reply = Some(text),
            TextKind::Reasoning | TextKind::Plan => {
                complete_text(self.run.seq, text, ItemStatus::Complete, None, out)
            }
        }
    }

    /// Completes the reply held as the turn's last, which can be forked
    /// from through Codex's turn `fork_at` if given.
    fn settle_reply(&mut self, fork_at: Option<String>, out: &mut Vec<CanonicalEvent>) {
        if let Some(text) = self.last_reply.take() {
            complete_text(self.run.seq, text, ItemStatus::Complete, fork_at, out);
        }
    }

    /// Completes the texts being streamed.
    fn flush_text(&mut self, status: ItemStatus, out: &mut Vec<CanonicalEvent>) {
        self.settle_reply(None, out);
        for text in std::mem::take(&mut self.texts) {
            complete_text(self.run.seq, text, status, None, out);
        }
    }

    /// A tool call starts.
    fn tool_start(
        &mut self,
        native: &str,
        call: ToolCall,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if self.tools.contains_key(native) {
            return;
        }
        if origin.is_main() && origin.ended_turn.is_none() {
            self.settle_reply(None, out);
            self.ensure_turn(out);
        }
        let id = ItemId::tool(self.run.seq, native);
        let body = ItemBody::ToolCall {
            tool: call.kind,
            name: call.name.clone(),
            input: call.input.clone(),
            result: None,
            ended_ms: None,
            live_tail: None,
        };
        out.push(CanonicalEvent::ItemStarted {
            id: id.clone(),
            kind: body.kind(),
            scope: origin.scope.clone(),
            parent: origin.parent.clone(),
        });
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id,
                scope: origin.scope.clone(),
                parent: origin.parent.clone(),
                turn: self.turn,
                status: ItemStatus::Complete,
                at_ms: at.at_ms(),
                body,
            },
        });
        self.tools.insert(
            native.to_owned(),
            Tool {
                command: (origin.is_main() && call.kind == ToolKind::Bash)
                    .then_some(Command::Started(at.at_ms())),
                call,
                done: false,
                streamed: String::new(),
                live: LiveTail::default(),
            },
        );
    }

    /// A tool call ended: its input as Codex last described it, and its
    /// result.
    fn tool_end(
        &mut self,
        native: &str,
        call: ToolCall,
        item: &Value,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if self.tools.get(native).is_some_and(|t| t.done) {
            return;
        }
        let changes = item["changes"]
            .as_array()
            .filter(|_| item["type"] == "fileChange");
        let Some(changes) = changes.filter(|changes| changes.len() > 1) else {
            let call = self.record_edit(call, item, origin);
            return self.finish_tool(native, call, item, origin, at, out);
        };
        // Keep the native ID for the call its approval refers to.
        // Additional files only become calls once the set is final.
        for (index, change) in changes.iter().enumerate() {
            let single = serde_json::json!({"type": "fileChange", "changes": [change],
                "status": item["status"], "startedAtMs": item["startedAtMs"]});
            let call =
                self.record_edit(tools::call(&single).expect("file change"), &single, origin);
            if index == 0 {
                self.finish_tool(native, call, &single, origin, at, out);
            } else {
                let id = ItemId::patch_file(self.run.seq, native, index);
                out.push(self.completed_tool(id, call, &single, origin, at));
            }
        }
    }

    /// Give relative and absolute names of the same file one identity in
    /// the work summary, the turn diff and the files card.
    fn record_edit(&mut self, mut call: ToolCall, item: &Value, origin: &Origin) -> ToolCall {
        if item["type"] == "fileChange"
            && let Some(path) = call.input["file_path"].as_str().filter(|p| !p.is_empty())
        {
            let path = tools::edit_path(&self.cwd, path);
            if origin.is_main() && origin.ended_turn.is_none() && item["status"] == "completed" {
                self.changed.push(path.clone());
                self.turn_diff = None;
            }
            call.input["file_path"] = path.into();
        }
        call
    }

    fn completed_tool(
        &self,
        id: ItemId,
        call: ToolCall,
        item: &Value,
        origin: &Origin,
        at: &StdoutLine<'_>,
    ) -> CanonicalEvent {
        let streamed = item["id"]
            .as_str()
            .and_then(|id| self.tools.get(id))
            .map_or("", |t| t.streamed.as_str());
        CanonicalEvent::ItemCompleted {
            item: Item {
                id,
                scope: origin.scope.clone(),
                parent: origin.parent.clone(),
                turn: origin.ended_turn.or(self.turn),
                status: ItemStatus::Complete,
                at_ms: item["startedAtMs"].as_i64().unwrap_or(at.at_ms()),
                body: ItemBody::ToolCall {
                    tool: call.kind,
                    name: call.name,
                    input: call.input,
                    result: Some(self.tool_result(item, streamed, at)),
                    ended_ms: None,
                    live_tail: None,
                },
            },
        }
    }

    fn finish_tool(
        &mut self,
        native: &str,
        call: ToolCall,
        item: &Value,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let command = self.tools.get(native).and_then(|t| t.command.as_ref());
        let terminal = origin.is_main()
            && matches!(
                command,
                Some(Command::Pending { .. } | Command::Running { .. })
            );
        if (origin.ended_turn.is_some() && !terminal) || matches!(command, Some(Command::Unlisted))
        {
            out.push(self.completed_tool(
                ItemId::tool(self.run.seq, native),
                call,
                item,
                origin,
                at,
            ));
            return;
        }
        if !self.tools.contains_key(native) {
            self.tool_start(native, call.clone(), origin, at, out);
        }
        let tool = self.tools.get_mut(native).expect("started above");
        tool.done = true;
        let turn = origin.ended_turn.or(self.turn);
        if tool.call != call {
            tool.call = call.clone();
            out.push(CanonicalEvent::ItemCompleted {
                item: Item {
                    id: ItemId::tool(self.run.seq, native),
                    scope: origin.scope.clone(),
                    parent: origin.parent.clone(),
                    turn,
                    status: ItemStatus::Complete,
                    at_ms: at.at_ms(),
                    body: ItemBody::ToolCall {
                        tool: call.kind,
                        name: call.name,
                        input: call.input,
                        result: None,
                        ended_ms: None,
                        live_tail: None,
                    },
                },
            });
        }
        let streamed = std::mem::take(&mut tool.streamed);
        tool.live.take();
        let result = self.tool_result(item, &streamed, at);
        if terminal {
            return self.complete_terminal(native, result, out);
        }
        out.push(CanonicalEvent::ItemResult {
            id: ItemId::tool(self.run.seq, native),
            result,
        });
    }

    fn tool_result(&self, item: &Value, streamed: &str, at: &StdoutLine<'_>) -> ToolResult {
        let ended = tools::outcome(item, streamed);
        let (preview, cut) = preview(&ended.output);
        let whole = tools::whole(item);
        ToolResult {
            outcome: ended.outcome,
            preview: preview.to_owned(),
            full: (cut && whole).then(|| at.position(self.run.seq)),
            patch: ended.patch,
            exit_code: ended.exit_code,
        }
    }

    /// One of Codex's requests of chasm. Returns `false` for one without
    /// an ID chasm can answer.
    fn request(&mut self, msg: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) -> bool {
        let id = &msg["id"];
        if !(id.is_string() || id.is_number()) {
            return false;
        }
        let params = &msg["params"];
        let method = msg["method"].as_str().unwrap_or_default();
        let item = params["itemId"].as_str();
        let always = || AlwaysOffer::Option {
            option_id: ACCEPT_FOR_SESSION.to_owned(),
            label: ACCEPT_FOR_SESSION_LABEL.to_owned(),
            warning: None,
        };
        let req = match method {
            "item/commandExecution/requestApproval" => {
                let offered = match params["availableDecisions"].as_array() {
                    Some(decisions) => decisions.iter().any(|d| d == ACCEPT_FOR_SESSION),
                    None => true,
                };
                // Network access and wider permissions show whole, as
                // what the card asks besides a command.
                let (tool, mut input) = if let Some(network) = params
                    .get("networkApprovalContext")
                    .filter(|n| n.is_object())
                {
                    ("Network".to_owned(), network.clone())
                } else {
                    let mut input = serde_json::json!({
                        "command": tools::script(params["command"].as_str().unwrap_or_default()),
                        "cwd": params["cwd"],
                    });
                    match params.get("additionalPermissions").filter(|p| !p.is_null()) {
                        Some(more) => {
                            input["additionalPermissions"] = more.clone();
                            ("Shell".to_owned(), input)
                        }
                        None => ("Bash".to_owned(), input),
                    }
                };
                if let Some(reason) = params["reason"].as_str() {
                    input["reason"] = reason.into();
                }
                Request::Approval {
                    tool,
                    input,
                    item: item.map(|i| ItemId::tool(self.run.seq, i)),
                    always: offered.then(always),
                    options: None,
                    subagent: None,
                }
            }
            "item/fileChange/requestApproval" => {
                let call = item.and_then(|i| self.tools.get(i)).map(|t| t.call.clone());
                let (tool, mut input) = match call {
                    Some(call) => (call.name, call.input),
                    None => ("Edit".to_owned(), serde_json::json!({})),
                };
                if let Some(reason) = params["reason"].as_str() {
                    input["reason"] = reason.into();
                }
                Request::Approval {
                    tool,
                    input,
                    item: item.map(|i| ItemId::tool(self.run.seq, i)),
                    always: Some(always()),
                    options: None,
                    subagent: None,
                }
            }
            "item/tool/requestUserInput" => match questions(&params["questions"]) {
                Some(questions) => Request::Question { questions },
                None => Request::Unsupported {
                    subtype: method.to_owned(),
                    raw: raw_json(at.bytes()),
                },
            },
            _ => Request::Unsupported {
                subtype: method.to_owned(),
                raw: raw_json(at.bytes()),
            },
        };
        let req_id = RequestId {
            run: self.run.seq,
            provider: wire::provider_id(id),
        };
        out.push(CanonicalEvent::RequestOpened {
            id: req_id.clone(),
            req,
        });
        self.asks.push(req_id);
        true
    }

    fn resolve(&mut self, provider: &str, how: Resolution, out: &mut Vec<CanonicalEvent>) {
        if let Some(ix) = self.asks.iter().position(|r| r.provider == provider) {
            let id = self.asks.remove(ix);
            out.push(CanonicalEvent::RequestResolved { id, how });
        }
    }

    /// Remembers the models Codex listed, and reports them.
    fn list_models(&mut self, data: &Value, out: &mut Vec<CanonicalEvent>) {
        let listed = model_list(data);
        if self.models.as_ref() != Some(&listed) {
            self.models = Some(listed.clone());
            out.push(CanonicalEvent::Models { models: listed });
        }
    }

    /// Reports the model the thread runs on.
    fn report_model(&mut self, model: &str, out: &mut Vec<CanonicalEvent>) {
        self.model = Some(model.to_owned());
        out.push(CanonicalEvent::Context {
            model: Some(model.to_owned()),
            tokens: None,
            window: None,
        });
    }

    fn set_effort(&mut self, effort: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        if self.effort.as_deref() != effort {
            self.effort = effort.map(str::to_owned);
            out.push(CanonicalEvent::Effort {
                effort: self.effort.clone(),
            });
        }
    }

    /// The thread's token use: the turn's share of its totals, and how
    /// full the context is after its last model call.
    /// Totals for another turn than the running one, such as those a
    /// resumed thread reports of its last, count before the running one.
    fn usage(&mut self, usage: &Value, for_turn: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        let n = |part: &str, key: &str| usage[part][key].as_u64().unwrap_or(0);
        self.totals = Totals {
            input: n("total", "inputTokens"),
            cached: n("total", "cachedInputTokens"),
            cache_write: n("total", "cacheWriteInputTokens"),
            output: n("total", "outputTokens"),
        };
        if let Some(window) = usage["modelContextWindow"].as_u64() {
            self.window = Some(window);
        }
        let ours = match (for_turn, self.native_turn.as_deref()) {
            (Some(theirs), ours) => ours == Some(theirs),
            (None, _) => true,
        };
        if self.turn.is_some() && !ours {
            self.turn_base = self.totals;
        } else if self.turn.is_some() {
            let (now, base) = (self.totals, self.turn_base);
            let input = now.input.saturating_sub(base.input);
            let cached = now.cached.saturating_sub(base.cached);
            out.push(CanonicalEvent::Usage {
                usage: UsageSnapshot {
                    // Codex counts cached input in its input.
                    input_tokens: input.saturating_sub(cached),
                    output_tokens: now.output.saturating_sub(base.output),
                    cache_read_tokens: cached,
                    cache_creation_tokens: now.cache_write.saturating_sub(base.cache_write),
                    context_window: self.window,
                    cost_usd: None,
                },
            });
        }
        let last = n("last", "totalTokens");
        if last > 0 {
            out.push(CanonicalEvent::Context {
                model: None,
                tokens: Some(last),
                window: self.window,
            });
        }
    }

    /// An error notice of what went wrong, in the running turn if any.
    fn notice(&mut self, message: String, out: &mut Vec<CanonicalEvent>) {
        out.push(CanonicalEvent::AgentError { message });
    }

    /// Starts a turn for output that arrives with none running: Codex went
    /// on by itself.
    fn ensure_turn(&mut self, out: &mut Vec<CanonicalEvent>) {
        if self.turn.is_none() {
            self.start_turn(TurnCause::Resume {}, out);
        }
    }

    fn start_turn(&mut self, cause: TurnCause, out: &mut Vec<CanonicalEvent>) -> TurnId {
        let steer = matches!(cause, TurnCause::Steer { .. });
        if self.turn.is_some() && !steer {
            // Codex queues a turn started while one runs; the one running
            // gives way to it in chasm's view.
            self.end_turn(TurnOutcome::Completed {}, out);
        }
        self.turns += 1;
        let turn = TurnId {
            run: self.run.seq,
            n: self.turns,
        };
        self.turn = Some(turn);
        self.chain.push(turn);
        out.push(CanonicalEvent::TurnStarted { turn, cause });
        if steer {
            // Codex's turn goes on as this one.
            if let Some(native) = self.native_turn.clone() {
                out.push(CanonicalEvent::TurnNamed { turn, native });
            }
        } else {
            self.native_turn = None;
            self.turn_base = self.totals;
            self.failure = None;
            self.saw_retry = false;
        }
        turn
    }

    /// Codex named its running turn `native`.
    fn name_turn(&mut self, native: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        let (Some(turn), Some(native)) = (self.turn, native.filter(|n| !n.is_empty())) else {
            return;
        };
        if self.native_turn.is_none() {
            self.native_turn = Some(native.to_owned());
            out.push(CanonicalEvent::TurnNamed {
                turn,
                native: native.to_owned(),
            });
        }
    }

    /// Ends the running turn as `outcome`. A tool still running won't
    /// report.
    fn end_turn(&mut self, outcome: TurnOutcome, out: &mut Vec<CanonicalEvent>) {
        let status = match outcome {
            TurnOutcome::Interrupted {} => ItemStatus::Interrupted,
            _ => ItemStatus::Complete,
        };
        self.flush_text(status, out);
        self.end_tools(out);
        if let (Some(turn), Some((diff, at_ms))) = (self.turn, self.turn_diff.take())
            && self.chain.len() == 1
        {
            let files = tools::turn_files(&diff, &self.changed, &self.cwd);
            if !files.is_empty() {
                out.push(CanonicalEvent::ItemCompleted {
                    item: Item {
                        id: ItemId::turn_diff(turn),
                        scope: ScopeId::Main {},
                        parent: None,
                        turn: Some(turn),
                        status: ItemStatus::Complete,
                        at_ms,
                        body: ItemBody::TurnDiff { files },
                    },
                });
            }
        }
        self.changed.clear();
        if let (Some(native), Some(turn)) = (self.native_turn.take(), self.turn) {
            self.ended_turns.insert(native, turn);
        }
        self.turn = None;
        for turn in std::mem::take(&mut self.chain) {
            out.push(CanonicalEvent::TurnEnded {
                turn,
                outcome: outcome.clone(),
            });
        }
        self.failure = None;
        self.compacting = false;
    }
}

/// Subagents: the threads Codex starts for the run's agent, each one card
/// with the thread's own items under it.
impl CodexMapper {
    /// Notification `msg` of subagent thread `thread`.
    fn agent_notification(
        &mut self,
        thread: &str,
        msg: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let params = &msg["params"];
        let method = msg["method"].as_str().unwrap_or_default();
        if self.agents.get(thread).is_some_and(|agent| !agent.ended)
            && self.tool_progress(method, params, false, at, out)
        {
            return;
        }
        match method {
            "item/started" => self.agent_thread_item(thread, &params["item"], false, at, out),
            "item/completed" => self.agent_thread_item(thread, &params["item"], true, at, out),
            "error" if params["willRetry"] != true => {
                if let (Some(agent), Some(message)) = (
                    self.agents.get_mut(thread),
                    params["error"]["message"].as_str(),
                ) {
                    agent.error = Some(message.to_owned());
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let Some(agent) = self.agents.get_mut(thread) else {
                    return;
                };
                if let Some(message) = turn["error"]["message"].as_str() {
                    agent.error = Some(message.to_owned());
                }
                let status = match turn["status"].as_str() {
                    Some("failed") => TaskStatus::Failed,
                    Some("interrupted") => TaskStatus::Stopped,
                    _ if agent.error.is_some() => TaskStatus::Failed,
                    _ => TaskStatus::Completed,
                };
                self.finish(thread, status, out);
            }
            _ => {}
        }
    }

    /// An item of subagent thread `thread`, under its card. Its messages
    /// show once complete; the last answer is its report.
    fn agent_thread_item(
        &mut self,
        thread: &str,
        item: &Value,
        completed: bool,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let (Some(native), Some(agent)) = (item["id"].as_str(), self.agents.get_mut(thread)) else {
            return;
        };
        let started = *agent.started.entry(native.to_owned()).or_insert(at.at_ms());
        let origin = Origin {
            scope: ScopeId::Agent {
                task: TaskId(thread.to_owned()),
            },
            parent: Some(agent.card.id.clone()),
            ended_turn: None,
        };
        let kind = item["type"].as_str().unwrap_or_default();
        let body = match kind {
            "subAgentActivity" | "collabAgentToolCall" => {
                return self.agent_item(item, completed, &origin, at, out);
            }
            _ if !completed => {
                if let Some(call) = tools::call(item) {
                    self.tool_start(native, call, &origin, at, out);
                }
                return;
            }
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default().to_owned();
                if matches!(item["phase"].as_str(), None | Some("final_answer")) {
                    agent.report = Some(text.clone());
                }
                ItemBody::AssistantText {
                    text,
                    resume_at: None,
                }
            }
            "reasoning" => ItemBody::Reasoning {
                text: reasoning_text(item),
            },
            "plan" => ItemBody::Plan {
                markdown: item["text"].as_str().unwrap_or_default().to_owned(),
            },
            "userMessage" => ItemBody::UserMessage {
                text: (item["content"].as_array().into_iter().flatten())
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                action: None,
                attachments: Vec::new(),
                source: None,
            },
            _ => {
                if let Some(call) = tools::call(item) {
                    self.tool_end(native, call, item, &origin, at, out);
                }
                return;
            }
        };
        let blank = match &body {
            ItemBody::AssistantText { text, .. }
            | ItemBody::Reasoning { text }
            | ItemBody::Plan { markdown: text }
            | ItemBody::UserMessage { text, .. } => text.trim().is_empty(),
            _ => false,
        };
        if blank {
            return;
        }
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: ItemId::message_block(self.run.seq, native, 0),
                scope: origin.scope,
                parent: origin.parent,
                turn: self.turn,
                status: ItemStatus::Complete,
                at_ms: started,
                body,
            },
        });
    }

    /// A `subAgentActivity` or `collabAgentToolCall` item of the thread
    /// whose items show at `origin`.
    fn agent_item(
        &mut self,
        item: &Value,
        completed: bool,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if item["type"] == "collabAgentToolCall" {
            return self.collab(item, completed, origin, at, out);
        }
        let Some(thread) = item["agentThreadId"].as_str() else {
            return;
        };
        match item["kind"].as_str() {
            Some("started") => {
                let name = item["agentPath"]
                    .as_str()
                    .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
                    .map(str::to_owned);
                self.spawn(
                    thread,
                    name,
                    None,
                    agent_info(item),
                    origin,
                    at.at_ms(),
                    out,
                );
            }
            Some("completed") if completed => self.finish(thread, TaskStatus::Completed, out),
            Some("interrupted") if completed => self.finish(thread, TaskStatus::Stopped, out),
            _ => {}
        }
    }

    /// A call of Codex's collaboration tools. A spawn makes its agent's
    /// card; a wait, send or close is a call naming the agents it is for,
    /// and what it learned of them goes to their cards.
    fn collab(
        &mut self,
        item: &Value,
        completed: bool,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(native) = item["id"].as_str() else {
            return;
        };
        let receivers: Vec<String> = (item["receiverThreadIds"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let action = match item["tool"].as_str().unwrap_or_default() {
            "spawnAgent" => {
                let prompt = item["prompt"].as_str();
                for thread in &receivers {
                    self.spawn(
                        thread,
                        None,
                        prompt,
                        agent_info(item),
                        origin,
                        at.at_ms(),
                        out,
                    );
                }
                if completed && receivers.is_empty() {
                    // Codex couldn't start it: its card says so.
                    self.spawn(
                        native,
                        None,
                        prompt,
                        agent_info(item),
                        origin,
                        at.at_ms(),
                        out,
                    );
                    if let Some(agent) = self.agents.get_mut(native) {
                        agent.error = Some("Codex couldn't start the agent".to_owned());
                    }
                    self.finish(native, TaskStatus::Failed, out);
                }
                return;
            }
            "listAgents" => return,
            "wait" => "wait",
            "sendInput" | "sendMessage" | "followupTask" => "send",
            "closeAgent" => "close",
            "resumeAgent" => "resume",
            "interruptAgent" => "interrupt",
            other => other,
        };
        // The agents it is for, as named when it started: a wait for any
        // agent is for those running then.
        let agents: Vec<String> = match self.tools.get(native) {
            Some(tool) => (tool.call.input["agents"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            None if receivers.is_empty() && action == "wait" => {
                let mut running: Vec<&Agent> = (self.agents.values())
                    .filter(|a| !a.ended && a.card.scope == origin.scope)
                    .collect();
                running.sort_by(|a, b| (a.card.at_ms, &a.card.id).cmp(&(b.card.at_ms, &b.card.id)));
                running.iter().map(|a| thread_of(&a.card)).collect()
            }
            None => receivers.clone(),
        };
        let names: Vec<String> = agents
            .iter()
            .map(|id| match self.agents.get(id) {
                Some(agent) => agent_name(&agent.card).to_owned(),
                None => id.clone(),
            })
            .collect();
        let mut input = item.clone();
        if let Some(obj) = input.as_object_mut() {
            for key in ["id", "type", "status", "startedAtMs", "completedAtMs"] {
                obj.remove(key);
            }
            obj.insert("action".to_owned(), action.into());
            obj.insert("agents".to_owned(), agents.into());
            obj.insert("names".to_owned(), names.into());
        }
        let call = ToolCall {
            kind: ToolKind::Agents,
            name: action.to_owned(),
            input,
        };
        if !completed {
            return self.tool_start(native, call, origin, at, out);
        }
        for (thread, state) in item["agentsStates"].as_object().into_iter().flatten() {
            let message = state["message"].as_str().map(str::to_owned);
            let Some(agent) = self.agents.get_mut(thread) else {
                continue;
            };
            let status = match state["status"].as_str() {
                Some("completed") => {
                    agent.report = agent.report.take().or(message);
                    TaskStatus::Completed
                }
                Some("errored" | "notFound") => {
                    agent.error = message.or(agent.error.take());
                    TaskStatus::Failed
                }
                Some("shutdown") => {
                    self.close(thread, out);
                    TaskStatus::Stopped
                }
                Some("interrupted") => TaskStatus::Stopped,
                _ => continue,
            };
            self.finish(thread, status, out);
        }
        if action == "close" && item["status"] == "completed" {
            for thread in &receivers {
                self.close(thread, out);
                self.finish(thread, TaskStatus::Stopped, out);
            }
        }
        self.tool_end(native, call, item, origin, at, out);
    }

    /// The card of subagent thread `thread`, made if it has none, else
    /// filled in with what it lacked.
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        &mut self,
        thread: &str,
        name: Option<String>,
        prompt: Option<&str>,
        info: AgentInfo,
        origin: &Origin,
        at_ms: i64,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if let Some(agent) = self.agents.get_mut(thread) {
            let mut card = agent.card.clone();
            let ItemBody::Subagent {
                description,
                prompt: had,
                agent: known,
                ..
            } = &mut card.body
            else {
                return;
            };
            if agent.unnamed
                && let Some(name) = name
            {
                *description = name;
                agent.unnamed = false;
            }
            if had.is_empty()
                && let Some(prompt) = prompt
            {
                *had = prompt.to_owned();
            }
            known.model = known.model.take().or(info.model);
            known.effort = known.effort.take().or(info.effort);
            if card != agent.card && !agent.ended {
                agent.card = card.clone();
                out.push(CanonicalEvent::ItemCompleted { item: card });
            }
            return;
        }
        if origin.is_main() && origin.ended_turn.is_none() {
            self.settle_reply(None, out);
            self.ensure_turn(out);
        }
        let name = name.or_else(|| self.nicknames.get(thread).cloned());
        let unnamed = name.is_none();
        let id = ItemId::tool(self.run.seq, thread);
        let card = Item {
            id: id.clone(),
            scope: origin.scope.clone(),
            parent: origin.parent.clone(),
            turn: origin.ended_turn.or(self.turn),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::Subagent {
                task: Some(TaskId(thread.to_owned())),
                description: name.unwrap_or_else(|| "subagent".to_owned()),
                prompt: prompt.unwrap_or_default().to_owned(),
                result: None,
                ended_ms: None,
                agent: info,
            },
        };
        if origin.ended_turn.is_none() {
            out.push(CanonicalEvent::ItemStarted {
                id,
                kind: ItemKind::Subagent {},
                scope: card.scope.clone(),
                parent: card.parent.clone(),
            });
        }
        out.push(CanonicalEvent::ItemCompleted { item: card.clone() });
        out.push(CanonicalEvent::TaskUpdated {
            task: task_state(&card, TaskStatus::Running),
        });
        self.agents.insert(
            thread.to_owned(),
            Agent {
                card,
                unnamed,
                report: None,
                error: None,
                ended: false,
                started: HashMap::new(),
            },
        );
    }

    /// Codex named thread `thread` as it started it.
    fn named(&mut self, thread: &str, nickname: &str, out: &mut Vec<CanonicalEvent>) {
        self.nicknames
            .insert(thread.to_owned(), nickname.to_owned());
        if let Some(agent) = self.agents.get(thread) {
            let origin = Origin {
                scope: agent.card.scope.clone(),
                parent: agent.card.parent.clone(),
                ended_turn: None,
            };
            let at_ms = agent.card.at_ms;
            let name = Some(nickname.to_owned());
            self.spawn(
                thread,
                name,
                None,
                AgentInfo::default(),
                &origin,
                at_ms,
                out,
            );
        }
    }

    /// Marks running subagent `thread` closed by its agent.
    fn close(&mut self, thread: &str, out: &mut Vec<CanonicalEvent>) {
        let Some(agent) = self.agents.get_mut(thread).filter(|a| !a.ended) else {
            return;
        };
        if let ItemBody::Subagent { agent: info, .. } = &mut agent.card.body
            && !info.closed
        {
            info.closed = true;
            out.push(CanonicalEvent::ItemCompleted {
                item: agent.card.clone(),
            });
        }
    }

    /// Subagent `thread` ended as `status`: its card takes its report, or
    /// what it failed with.
    fn finish(&mut self, thread: &str, status: TaskStatus, out: &mut Vec<CanonicalEvent>) {
        let Some(agent) = self.agents.get_mut(thread).filter(|a| !a.ended) else {
            return;
        };
        agent.ended = true;
        let report = agent.report.clone().unwrap_or_default();
        let (outcome, text) = match status {
            TaskStatus::Running | TaskStatus::Completed => (ToolOutcome::Success, report),
            TaskStatus::Failed => (ToolOutcome::Error, agent.error.clone().unwrap_or(report)),
            TaskStatus::Stopped => (ToolOutcome::Interrupted, report),
        };
        out.push(CanonicalEvent::ItemResult {
            id: agent.card.id.clone(),
            result: ToolResult {
                outcome,
                preview: preview(&text).0.to_owned(),
                full: None,
                exit_code: None,
                patch: Vec::new(),
            },
        });
        out.push(CanonicalEvent::TaskUpdated {
            task: task_state(&agent.card, status),
        });
    }
}

/// Codex includes progress in messages such as "Reconnecting... 2/5".
/// When waiting for the network it can omit the count altogether.
fn provider_retry(error: &Value) -> chasm_model::ProviderRetry {
    let message = error["message"].as_str().unwrap_or_default().trim();
    let progress = message.match_indices('/').find_map(|(slash, _)| {
        let digits = |c: char| !c.is_ascii_digit();
        let left = message[..slash].trim_end();
        let right = message[slash + 1..].trim_start();
        let a = left.rsplit(digits).next()?;
        let b = right.split(digits).next()?;
        let prefix = left.strip_suffix(a)?.trim_end();
        let suffix = right.strip_prefix(b)?;
        if suffix.starts_with(|c: char| c == '/' || c.is_alphanumeric()) {
            return None;
        }
        let suffix = suffix.trim_start();
        let (a, b) = (a.parse::<u64>().ok()?, b.parse::<u64>().ok()?);
        // A date, quota or fraction in a diagnostic isn't a retry count.
        let wrapped = prefix.ends_with('(') && suffix.starts_with(')');
        let prefix = prefix.trim_end_matches([' ', '(', '.', '…', ':']);
        let (before, word) = prefix.rsplit_once(' ').unwrap_or(("", prefix));
        let reason = match word.to_ascii_lowercase().as_str() {
            "reconnecting" | "retrying" | "attempt" | "" => before.trim_end_matches(':'),
            _ if wrapped => prefix,
            _ => return None,
        };
        let suffix = suffix.trim_start_matches([' ', ')', ':', '-']);
        let reason = match (reason, suffix) {
            ("", s) | (s, "") => s.to_owned(),
            _ => format!("{reason}: {suffix}"),
        };
        (a > 0 && b >= a).then_some((a, b, reason))
    });
    let (attempt, max, fallback) = match progress {
        Some((a, b, reason)) => (Some(a), Some(b), reason),
        None => (None, None, message.to_owned()),
    };
    let reason = error["additionalDetails"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(fallback);
    chasm_model::ProviderRetry::new(attempt, max, None, Some(reason))
}

/// The model and effort a Codex item gives a subagent.
fn agent_info(item: &Value) -> AgentInfo {
    let text = |key: &str| item[key].as_str().map(str::to_owned);
    AgentInfo {
        model: text("model"),
        effort: text("reasoningEffort"),
        ..AgentInfo::default()
    }
}

/// The thread a subagent card is of.
fn thread_of(card: &Item) -> String {
    match &card.body {
        ItemBody::Subagent { task: Some(t), .. } => t.0.clone(),
        _ => String::new(),
    }
}

fn agent_name(card: &Item) -> &str {
    match &card.body {
        ItemBody::Subagent { description, .. } => description,
        _ => "",
    }
}

/// The task a subagent card runs as.
fn task_state(card: &Item, status: TaskStatus) -> TaskState {
    TaskState {
        id: TaskId(thread_of(card)),
        kind: TaskKind::Subagent,
        description: agent_name(card).to_owned(),
        status,
        item: Some(card.id.clone()),
        started_ms: None,
        backgrounded: true,
        parent: None,
        model: None,
        agent_type: None,
        progress: Default::default(),
        tape: Default::default(),
    }
}

fn plan_step(step: &Value) -> Option<Todo> {
    Some(Todo {
        content: step["step"].as_str()?.to_owned(),
        status: match step["status"].as_str() {
            Some("completed") => TodoStatus::Completed,
            Some("inProgress") => TodoStatus::InProgress,
            _ => TodoStatus::Pending,
        },
        active_form: None,
    })
}

/// A reasoning item's text: its summary, or its content without one.
fn reasoning_text(item: &Value) -> String {
    let joined = |key: &str| {
        item[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let summary = joined("summary");
    if summary.is_empty() {
        joined("content")
    } else {
        summary
    }
}

/// Completes a streamed text that has an item.
fn complete_text(
    run: RunSeq,
    text: Text,
    status: ItemStatus,
    resume_at: Option<String>,
    out: &mut Vec<CanonicalEvent>,
) {
    if !text.open {
        return;
    }
    let body = match text.kind {
        TextKind::Reasoning => ItemBody::Reasoning { text: text.text },
        TextKind::Plan => ItemBody::Plan {
            markdown: text.text,
        },
        TextKind::Reply => ItemBody::AssistantText {
            text: text.text,
            resume_at,
        },
    };
    out.push(CanonicalEvent::ItemCompleted {
        item: Item {
            id: ItemId::message_block(run, &text.native, 0),
            scope: ScopeId::Main {},
            parent: None,
            turn: text.turn,
            status,
            at_ms: text.at_ms,
            body,
        },
    });
}

/// Codex's report of the account's usage limits as chasm's, if it is of
/// the plan's own limit (`codex`, which a report without an ID is), not
/// one of a model's own. Each window Codex reports goes by how long it
/// lasts, whichever of its two slots holds it, and replaces that one in
/// `plan`; one of a length chasm has no meter for is left out. Requests
/// are rejected once Codex says a limit is reached or a window is used
/// up: a report that says nothing of it may leave out what still holds.
fn rate_limit(report: &Value, plan: &mut Vec<PlanWindow>) -> Option<RateLimitInfo> {
    let id = report["limitId"].as_str().unwrap_or("codex");
    if !id.eq_ignore_ascii_case("codex") {
        return None;
    }
    for slot in ["primary", "secondary"] {
        let w = &report[slot];
        let span = match w["windowDurationMins"].as_i64() {
            Some(300) => PlanSpan::FiveHours,
            Some(10_080) => PlanSpan::SevenDays,
            _ => continue,
        };
        let Some(used) = w["usedPercent"].as_f64().filter(|p| *p >= 0.0) else {
            continue;
        };
        let window = PlanWindow {
            span,
            used_pct: used.round().min(f64::from(u16::MAX)) as u16,
            resets_at_ms: w["resetsAt"].as_i64().and_then(|s| s.checked_mul(1000)),
            group: None,
        };
        plan.retain(|w| w.span != span);
        plan.push(window);
    }
    plan.sort_by_key(|w| w.span);
    let full = || plan.iter().filter(|w| w.used_pct >= 100);
    let rejected = !report["rateLimitReachedType"].is_null()
        || report["spendControlReached"].as_bool() == Some(true)
        || full().next().is_some();
    Some(RateLimitInfo {
        status: if rejected { "rejected" } else { "allowed" }.to_owned(),
        resets_at_ms: full().filter_map(|w| w.resets_at_ms).max(),
        windows: plan.clone(),
    })
}

/// Codex's questions for the user as chasm's, each with Codex's ID, its
/// options picked one at a time. `None` for a secret one, whose answer
/// would stay in the transcript, or one without an ID.
/// Codex's `ThreadGoal`, unless it lacks an objective or a status chasm
/// knows.
fn goal(goal: &Value) -> Option<Goal> {
    let status = match goal["status"].as_str()? {
        "active" => GoalStatus::Active,
        "paused" => GoalStatus::Paused,
        "blocked" => GoalStatus::Blocked,
        "usageLimited" => GoalStatus::UsageLimited,
        "budgetLimited" => GoalStatus::BudgetLimited,
        "complete" => GoalStatus::Complete,
        _ => return None,
    };
    let count = |key: &str| goal[key].as_u64();
    Some(Goal {
        objective: goal["objective"].as_str()?.to_owned(),
        status,
        tokens_used: count("tokensUsed").unwrap_or(0),
        token_budget: count("tokenBudget"),
        time_used_secs: count("timeUsedSeconds").unwrap_or(0),
    })
}

fn questions(asked: &Value) -> Option<Vec<Question>> {
    let asked = asked.as_array().filter(|a| !a.is_empty())?;
    asked
        .iter()
        .map(|q| {
            if q["isSecret"] == true {
                return None;
            }
            let options = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o["label"].as_str()?.to_owned(),
                        description: o["description"]
                            .as_str()
                            .filter(|d| !d.is_empty())
                            .map(str::to_owned),
                    })
                })
                .collect();
            Some(Question {
                id: Some(q["id"].as_str().filter(|id| !id.is_empty())?.to_owned()),
                question: q["question"].as_str()?.to_owned(),
                header: q["header"]
                    .as_str()
                    .filter(|h| !h.is_empty())
                    .map(str::to_owned),
                options,
                multi_select: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn standard_speed_reports_are_not_paid_tiers() {
        for tier in [json!(""), json!("standard"), json!(null)] {
            let mut out = vec![];
            report_speed(&json!({"serviceTier":tier}), &mut out);
            assert_eq!(out, [speed(chasm_model::STANDARD.into())]);
        }
    }

    #[test]
    fn speed_catalog_unifies_legacy_and_named_tiers_without_selecting_one() {
        let models = model_list(&json!([{"model":"m","defaultServiceTier":"priority",
            "serviceTiers":[{"id":"priority","name":"Fast","description":"2x usage"},{"id":"default"}],
            "additionalSpeedTiers":["fast","ultrafast","", "ultrafast"]},
            {"model":"legacy","additionalSpeedTiers":["fast"]}, {"model":"plain"}]));
        assert_eq!(models[0].speeds.len(), 2);
        assert_eq!(models[0].speeds[0].description, "2x usage");
        assert_eq!(models[0].speeds[1].id, "ultrafast");
        assert_eq!(models[1].speeds[0].id, "priority");
        assert!(models[2].speeds.is_empty());
    }

    #[test]
    fn a_tier_is_explicitly_cleared_and_a_refusal_is_answered() {
        let [open, mut opened] = opened();
        opened.1["result"]["serviceTier"] = json!("fast");
        let standard = wire::set_speed("s", "T", chasm_model::STANDARD);
        assert_eq!(standard["params"].get("serviceTier"), Some(&Value::Null));
        assert!(
            wire::set_effort("e", "T", "low")["params"]
                .get("serviceTier")
                .is_none()
        );
        let events = feed(&[
            open,
            opened,
            (true, standard),
            (false, json!({"id":"s","result":{}})),
            (true, wire::set_speed("t", "T", "priority")),
            (false, json!({"id":"t","error":{"message":"denied"}})),
        ]);
        let tiers: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::Speed { report } => Some(report.tier.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(tiers, ["priority", "default"]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, CanonicalEvent::ChoiceAnswered {}))
                .count(),
            2
        );
    }

    #[test]
    fn a_listed_model_keeps_its_default_effort() {
        let listed = model_list(&json!([
            {"model": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol", "isDefault": true,
             "defaultReasoningEffort": "medium",
             "supportedReasoningEfforts": [{"reasoningEffort": "low"},
                                           {"reasoningEffort": "medium"}]},
            {"model": "gpt-6-astra", "displayName": "GPT-6-Astra"},
        ]));
        assert_eq!(listed[0].default_effort.as_deref(), Some("medium"));
        assert!(listed[0].default);
        assert_eq!(listed[1].default_effort, None);
    }

    /// Feeds `steps`, each chasm's write (`true`) or Codex's line, and
    /// gives every event.
    fn feed(steps: &[(bool, Value)]) -> Vec<CanonicalEvent> {
        let mut mapper = CodexMapper::new(RunSeq(1));
        let mut events = Vec::new();
        for (ix, (written, msg)) in steps.iter().enumerate() {
            let line = format!("{msg}\n");
            let ev = if *written {
                RunEvidence::In {
                    req_id: ix as u128,
                    bytes: line.as_bytes(),
                    at_ms: ix as i64,
                }
            } else {
                RunEvidence::Out {
                    offset: ix as u64 * 1000,
                    line: line.as_bytes(),
                    at_ms: ix as i64,
                }
            };
            events.extend(mapper.evidence(ev));
        }
        events
    }

    /// A clear starts the turn of the prompt that asked for it, and Codex's
    /// new thread becomes the run's: what came of the old one is no longer
    /// its.
    #[test]
    fn a_clear_moves_the_run_to_a_new_thread() {
        let [open, opened] = opened();
        let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let clear = wire::clear(action, &open.1).unwrap();
        let id = clear["id"].clone();
        let events = feed(&[
            open,
            opened,
            (true, clear),
            // The new thread's news before Codex answers isn't the run's.
            (
                false,
                json!({"method": "thread/goal/cleared", "params": {"threadId": "U"}}),
            ),
            (
                false,
                json!({"id": id, "result": {"thread": {"id": "U"}, "model": "m"}}),
            ),
            (
                true,
                json!({"id": "p", "method": "turn/start", "params": {"threadId": "U", "input": []}}),
            ),
            (
                false,
                json!({"method": "turn/started", "params": {"threadId": "U", "turn": {"id": "t2"}}}),
            ),
        ]);
        let cleared: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::TurnStarted { cause, .. } => Some(format!("{cause:?}")),
                CanonicalEvent::ContextReset { cause } => Some(format!("{cause:?}")),
                CanonicalEvent::Goal { goal: None } => Some("no goal".into()),
                CanonicalEvent::RunStarted {
                    provider_session, ..
                } => provider_session.clone(),
                CanonicalEvent::Handshake {
                    stage: Handshake::Ready { session },
                } => Some(format!("ready {session}")),
                CanonicalEvent::TurnEnded { outcome, .. } => Some(format!("{outcome:?}")),
                CanonicalEvent::TurnNamed { native, .. } => Some(native.clone()),
                CanonicalEvent::ItemCompleted { item } => Some(format!("{:?}", item.body.kind())),
                _ => None,
            })
            .collect();
        assert_eq!(
            cleared,
            [
                "T".to_owned(),
                "ready T".into(),
                format!("Prompt {{ action: Some({action:?}), message: None }}"),
                "Clear".into(),
                "no goal".into(),
                "U".into(),
                "ready U".into(),
                "Completed".into(),
                "Prompt { action: None, message: Some(\"p\") }".into(),
                "UserMessage".into(),
                "t2".into(),
            ]
        );
    }

    #[test]
    fn a_clear_codex_refused_ends_its_turn_with_the_error() {
        let [open, opened] = opened();
        let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let clear = wire::clear(action, &open.1).unwrap();
        let id = clear["id"].clone();
        let events = feed(&[
            open,
            opened,
            (true, clear),
            (false, json!({"id": id, "error": {"message": "nope"}})),
        ]);
        assert_eq!(
            ends(&events),
            [TurnOutcome::Error {
                message: "Codex can't start a new thread: nope".into()
            }]
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::ContextReset { .. }))
        );
    }

    #[test]
    fn the_thread_s_goal_is_reported_and_a_change_codex_refused_noted() {
        let [open, opened] = opened();
        let updated = |status: &str| {
            json!({"method": "thread/goal/updated", "params": {"threadId": "T", "turnId": null,
                "goal": {"threadId": "T", "objective": "ship it", "status": status,
                         "tokenBudget": 50000, "tokensUsed": 1200, "timeUsedSeconds": 75,
                         "createdAt": 1, "updatedAt": 2}}})
        };
        let events = feed(&[
            open,
            opened,
            (false, updated("budgetLimited")),
            // Another thread's goal isn't the run's.
            (
                false,
                json!({"method": "thread/goal/cleared", "params": {"threadId": "U"}}),
            ),
            (
                false,
                json!({"method": "thread/goal/cleared", "params": {"threadId": "T"}}),
            ),
            (
                true,
                json!({"id": "g", "method": "thread/goal/set", "params": {"threadId": "T", "status": "paused"}}),
            ),
            (
                false,
                json!({"id": "g", "error": {"code": -32600, "message": "no goal exists"}}),
            ),
        ]);
        let goals: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::Goal { goal } => Some(goal.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            goals,
            [
                Some(Goal {
                    objective: "ship it".into(),
                    status: GoalStatus::BudgetLimited,
                    tokens_used: 1200,
                    token_budget: Some(50_000),
                    time_used_secs: 75,
                }),
                None,
            ]
        );
        assert!(events.iter().any(|e| matches!(e,
            CanonicalEvent::AgentError { message } if message.contains("no goal exists"))));
    }

    fn turn_start(id: &str) -> (bool, Value) {
        (
            true,
            json!({"id": id, "method": "turn/start", "params": {"threadId": "T", "input": [{"type": "text", "text": "hi"}]}}),
        )
    }

    fn ends(events: &[CanonicalEvent]) -> Vec<TurnOutcome> {
        events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::TurnEnded { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
            .collect()
    }

    /// chasm opening thread `T`, and Codex's answer.
    fn opened() -> [(bool, Value); 2] {
        [
            (
                true,
                json!({"id": "o", "method": "thread/start", "params": {"cwd": "/w"}}),
            ),
            (
                false,
                json!({"id": "o", "result": {"thread": {"id": "T"}, "model": "m", "reasoningEffort": "high"}}),
            ),
        ]
    }

    fn command(status: &str, rest: Value) -> Value {
        let mut item = json!({"type": "commandExecution", "id": "c1",
            "command": "/bin/zsh -lc 'cargo test'", "cwd": "/w", "status": status,
            "aggregatedOutput": null, "exitCode": null});
        for (k, v) in rest.as_object().unwrap() {
            item[k] = v.clone();
        }
        item
    }

    /// A command that prints `a` and `b`, then what `end` sends.
    fn printing(end: impl IntoIterator<Item = (bool, Value)>) -> Vec<CanonicalEvent> {
        let mut steps = opened().to_vec();
        steps.extend([
            turn_start("s"),
            (
                false,
                json!({"method":"turn/started","params":{"turn":{"id":"t"}}}),
            ),
            (
                false,
                json!({"method": "item/started", "params": {"threadId": "T", "turnId": "t",
                    "item": command("inProgress", json!({}))}}),
            ),
        ]);
        for delta in ["a\n", "b\n"] {
            steps.push((
                false,
                json!({"method": "item/commandExecution/outputDelta",
                    "params": {"threadId": "T", "turnId": "t", "itemId": "c1", "delta": delta}}),
            ));
        }
        steps.extend(end);
        feed(&steps)
    }

    fn results(events: &[CanonicalEvent]) -> Vec<&ToolResult> {
        events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::ItemResult { result, .. } => Some(result),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn output_deltas_count_even_without_a_tail_update() {
        let mut steps = opened().to_vec();
        steps.push(turn_start("s"));
        for item in [
            command("inProgress", json!({})),
            json!({"id": "edit", "type": "fileChange", "status": "inProgress", "changes": []}),
            json!({"id": "mcp", "type": "mcpToolCall", "status": "inProgress", "server": "s", "tool": "read"}),
        ] {
            steps.push((
                false,
                json!({"method": "item/started", "params": {"threadId": "T", "turnId": "t",
                "item": item}}),
            ));
        }
        for (method, item, delta) in [
            ("item/commandExecution/outputDelta", "c1", "a"),
            ("item/commandExecution/outputDelta", "c1", "b"),
            ("item/fileChange/outputDelta", "edit", "c"),
            ("item/fileChange/patchUpdated", "edit", ""),
            ("item/mcpToolCall/progress", "mcp", ""),
            ("item/commandExecution/outputDelta", "c1", ""),
            ("item/commandExecution/outputDelta", "unknown", "d"),
        ] {
            steps.push((
                false,
                json!({"method": method,
                "params": {"threadId": "T", "turnId": "t", "itemId": item, "delta": delta}}),
            ));
        }
        let events = feed(&steps);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, CanonicalEvent::ToolProgress { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, CanonicalEvent::WorkObserved {}))
                .count(),
            4
        );
    }

    #[test]
    fn a_subagents_tool_reports_progress() {
        let mut steps = opened().to_vec();
        steps.extend([
            turn_start("s"),
            (false, json!({"method": "item/completed", "params": {"threadId": "T", "turnId": "t",
                "item": {"id": "spawn", "type": "collabAgentToolCall", "tool": "spawnAgent",
                    "status": "completed", "receiverThreadIds": ["child"]}}})),
            (false, json!({"method": "item/started", "params": {"threadId": "child", "turnId": "c",
                "item": {"id": "mcp", "type": "mcpToolCall", "status": "inProgress", "server": "s", "tool": "read"}}})),
            (false, json!({"method": "item/mcpToolCall/progress",
                "params": {"threadId": "child", "turnId": "c", "itemId": "mcp", "message": "Reading"}})),
        ]);
        assert!(
            feed(&steps)
                .iter()
                .any(|e| matches!(e, CanonicalEvent::WorkObserved {}))
        );
    }

    #[test]
    fn a_running_command_reports_its_output_and_exit_code() {
        let events = printing([(
            false,
            json!({"method": "item/completed", "params": {"threadId": "T", "turnId": "t",
                "item": command("failed", json!({"aggregatedOutput": "a\nb\n", "exitCode": 101}))}}),
        )]);
        let tails: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::ToolProgress { tail, .. } => Some(tail.as_str()),
                _ => None,
            })
            .collect();
        // Each line it ends shows at once.
        assert_eq!(tails, ["a\n", "a\nb\n"]);
        let [result] = results(&events)[..] else {
            panic!("{events:?}");
        };
        assert_eq!(result.outcome, ToolOutcome::Error);
        assert_eq!(result.exit_code, Some(101));
    }

    #[test]
    fn an_interrupted_command_keeps_what_it_printed() {
        let events = printing([
            (
                false,
                json!({"method": "turn/completed", "params": {"threadId": "T",
                "turn": {"id": "t", "status": "interrupted"}}}),
            ),
            (true, wire::list_terminals("list", "T")),
            (
                false,
                json!({"id":"list","result":{"data":[],"nextCursor":null}}),
            ),
        ]);
        let [result] = results(&events)[..] else {
            panic!("{events:?}");
        };
        assert_eq!(result.outcome, ToolOutcome::Interrupted);
        assert_eq!(result.preview, "a\nb\n");
    }

    #[test]
    fn a_terminal_finishing_before_the_list_reply_is_not_resurrected() {
        let events = printing([
            (
                false,
                json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}),
            ),
            (true, wire::list_terminals("list", "T")),
            (
                false,
                json!({"method":"item/completed","params":{"turnId":"t","item":command("completed",json!({"exitCode":0}))}}),
            ),
            (
                false,
                json!({"id":"list","result":{"data":[{"itemId":"c1","processId":"12"}]}}),
            ),
        ]);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::TaskUpdated { .. }))
        );
        let [result] = results(&events)[..] else {
            panic!("{events:?}")
        };
        assert_eq!(result.preview, "a\nb\n");
        assert_eq!(result.exit_code, Some(0));
    }

    #[test]
    fn a_failed_inventory_interrupts_but_preserves_draining_output() {
        let events = printing([
            (
                false,
                json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}),
            ),
            (true, wire::list_terminals("list", "T")),
            (
                false,
                json!({"id":"list","error":{"message":"unsupported"}}),
            ),
            (
                false,
                json!({"method":"item/commandExecution/outputDelta","params":{"turnId":"t","itemId":"c1","delta":"last\n"}}),
            ),
            (
                false,
                json!({"method":"item/completed","params":{"turnId":"t","item":command("completed",json!({"exitCode":0}))}}),
            ),
        ]);
        assert_eq!(results(&events)[0].outcome, ToolOutcome::Interrupted);
        assert!(events.iter().any(
            |e| matches!(e,CanonicalEvent::AgentError{message} if message.contains("unsupported"))
        ));
        assert!(events.iter().any(|e|matches!(e,CanonicalEvent::ItemCompleted{item:Item{body:ItemBody::ToolCall{result:Some(r),..},..}} if r.preview=="a\nb\nlast\n")));
    }

    #[test]
    fn stop_rechecks_the_process_owner() {
        let mut mapper = CodexMapper::new(RunSeq(1));
        let [open, ready] = opened();
        let task = wire::terminal_task("T", "12", "c1");
        let check = wire::check_terminal("action", &task).unwrap();
        for (written, msg) in [
            open,
            ready,
            turn_start("s"),
            (
                false,
                json!({"method":"item/started","params":{"item":command("inProgress",json!({}))}}),
            ),
            (
                false,
                json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}),
            ),
            (true, wire::list_terminals("list", "T")),
            (
                false,
                json!({"id":"list","result":{"data":[{"itemId":"c1","processId":"12"}]}}),
            ),
            (true, check.clone()),
            (
                false,
                json!({"id":check["id"],"result":{"data":[{"itemId":"other","processId":"12"}]}}),
            ),
        ] {
            if written {
                mapper.written(&msg, 0, &mut Vec::new())
            } else {
                mapper.out(&StdoutLine::new(0, &wire::line(&msg), 0), &mut Vec::new())
            }
        }
        assert!(mapper.pending_control().is_none());
    }

    #[test]
    fn terminal_exit_can_precede_the_stop_response() {
        let task = wire::terminal_task("T", "12", "c1");
        for (stopped, code, outcome, status) in [
            (true, -1, ToolOutcome::Interrupted, TaskStatus::Stopped),
            (false, -1, ToolOutcome::Error, TaskStatus::Failed),
            (true, 0, ToolOutcome::Success, TaskStatus::Completed),
        ] {
            let events = printing([
                (
                    false,
                    json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}),
                ),
                (true, wire::list_terminals("list", "T")),
                (
                    false,
                    json!({"id":"list","result":{"data":[{"itemId":"c1","processId":"12"}]}}),
                ),
                (true, wire::terminate_terminal("stop", &task).unwrap()),
                (true, wire::terminate_terminal("second", &task).unwrap()),
                (
                    false,
                    json!({"method":"item/completed","params":{"turnId":"t","item":command("completed",json!({"exitCode":code}))}}),
                ),
                (
                    false,
                    json!({"id":"second:c1","result":{"terminated":false}}),
                ),
                (
                    false,
                    json!({"id":"stop:c1","result":{"terminated":stopped}}),
                ),
            ]);
            let [result] = results(&events)[..] else {
                panic!("{events:?}")
            };
            assert_eq!(result.outcome, outcome);
            assert!(events.iter().any(
                |e| matches!(e, CanonicalEvent::TaskUpdated { task } if task.status == status)
            ));
        }
    }

    #[test]
    fn another_thread_s_turn_leaves_the_run_s_running() {
        let mut steps = opened().to_vec();
        steps.extend([
            turn_start("a"),
            (
                false,
                json!({"method": "turn/completed", "params": {"threadId": "child", "turn": {"id": "c", "status": "completed"}}}),
            ),
        ]);
        assert!(ends(&feed(&steps)).is_empty());
        steps.push((
            false,
            json!({"method": "turn/completed", "params": {"threadId": "T", "turn": {"id": "t", "status": "completed"}}}),
        ));
        assert_eq!(ends(&feed(&steps)), [TurnOutcome::Completed {}]);
    }

    #[test]
    fn steer_pickup_is_the_matching_user_item_not_the_rpc_response() {
        let [open, opened] = opened();
        let action = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let echo = |thread: &str, turn: &str| {
            (
                false,
                json!({
                    "method": "item/started", "params": {"threadId": thread, "turnId": turn,
                        "item": {"id": "u", "type": "userMessage", "clientId": action}}
                }),
            )
        };
        let mut steps = vec![
            open,
            opened,
            turn_start("a"),
            (false, json!({"id":"a","result":{"turn":{"id":"t"}}})),
            (
                true,
                wire::steer(
                    "s",
                    "T",
                    "t",
                    action,
                    vec![json!({"type":"text","text":"more"})],
                ),
            ),
            (false, json!({"id":"s","result":{"turnId":"t"}})),
            echo("child", "t"),
            echo("T", "other"),
        ];
        let before = feed(&steps);
        assert!(
            before.iter().any(
                |e| matches!(e, CanonicalEvent::SteerPending { action: a, .. } if *a == action)
            )
        );
        assert!(
            before
                .iter()
                .any(|e| matches!(e, CanonicalEvent::ItemCompleted { item }
            if item.id == ItemId::for_action(action) && item.status == ItemStatus::Complete))
        );
        assert!(
            !before
                .iter()
                .any(|e| matches!(e, CanonicalEvent::UserMessageRecorded { .. }))
        );
        steps.push(echo("T", "t"));
        assert_eq!(
            &feed(&steps)[before.len()..],
            &[CanonicalEvent::UserMessageRecorded { action }]
        );
    }

    #[test]
    fn a_refused_steer_is_a_notice_and_leaves_the_turn_running() {
        let mut steps = opened().to_vec();
        steps.extend([
            turn_start("a"),
            (
                true,
                json!({"id": "s", "method": "turn/steer", "params": {"threadId": "T", "expectedTurnId": "t", "input": [{"type": "text", "text": "more"}]}}),
            ),
            (
                false,
                json!({"id": "s", "error": {"code": -1, "message": "no active turn"}}),
            ),
        ]);
        let events = feed(&steps);
        // Only the steer's turn ends, as an error; the running one goes on.
        assert!(matches!(
            ends(&events).as_slice(),
            [TurnOutcome::Error { .. }]
        ));
        let steer = events.iter().find_map(|e| match e {
            CanonicalEvent::TurnStarted {
                turn,
                cause: TurnCause::Steer { .. },
            } => Some(*turn),
            _ => None,
        });
        assert!(
            events.iter().any(
                |e| matches!(e, CanonicalEvent::TurnEnded { turn, .. } if Some(*turn) == steer)
            )
        );
    }

    #[test]
    fn a_null_effort_is_the_default() {
        let mut steps = opened().to_vec();
        steps.push((
            false,
            json!({"method": "thread/settings/updated", "params": {"threadId": "T", "threadSettings": {"model": "m", "effort": null}}}),
        ));
        let efforts: Vec<_> = feed(&steps)
            .into_iter()
            .filter_map(|e| match e {
                CanonicalEvent::Effort { effort } => Some(effort),
                _ => None,
            })
            .collect();
        assert_eq!(efforts, [Some("high".to_owned()), None]);
    }

    #[test]
    fn a_network_approval_shows_where_it_goes() {
        let events = feed(&[
            turn_start("a"),
            (
                false,
                json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": {
                    "threadId": "T", "turnId": "t", "itemId": "i",
                    "networkApprovalContext": {"host": "example.com", "protocol": "https"},
                    "availableDecisions": ["accept", "acceptForSession", "cancel"]}}),
            ),
        ]);
        let req = events.iter().find_map(|e| match e {
            CanonicalEvent::RequestOpened { req, .. } => Some(req.clone()),
            _ => None,
        });
        let Some(Request::Approval {
            tool,
            input,
            always,
            ..
        }) = req
        else {
            panic!("an approval");
        };
        assert_eq!(tool, "Network");
        assert_eq!(input["host"], "example.com");
        assert!(always.is_some());
    }

    #[test]
    fn a_refused_turn_does_not_change_the_threads_approvals() {
        let [open, mut opened] = opened();
        opened.1["result"]["approvalPolicy"] = json!("never");
        let mut start = turn_start("a");
        start.1["params"]["approvalPolicy"] = json!("on-request");
        let events = feed(&[
            open,
            opened,
            start,
            (
                false,
                json!({"id":"a","error":{"message":"invalid thread settings override"}}),
            ),
        ]);
        let modes: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::Mode { mode } => Some(mode.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(modes, ["bypassPermissions"]);
    }

    #[test]
    fn a_refused_turn_ends_with_codex_s_error() {
        let events = feed(&[
            turn_start("a"),
            (
                false,
                json!({"id": "a", "error": {"code": -32600, "message": "thread not found"}}),
            ),
        ]);
        assert_eq!(
            ends(&events),
            [TurnOutcome::Error {
                message: "thread not found".into()
            }]
        );
    }

    #[test]
    fn retry_progress_is_distinct_from_ratios_in_diagnostics() {
        let cases = [
            "Rate limit 10/100 requests on 2026/12/05",
            "01/05/2026 connection reset",
            "timeout 1/2s",
            "HTTP/2 stream error (2/5)",
            "POST https://api.openai.com/v1/responses failed: Reconnecting... 2/5",
            "Attempt 2/5: overloaded",
            "Connection dropped (2/5): EOF",
            "reconnecting... 2/5",
        ];
        let got = cases.map(|message| {
            let r = provider_retry(&json!({"message":message}));
            (r.attempt, r.max_attempts, r.reason)
        });
        assert_eq!(
            got,
            [
                (None, None, Some(cases[0].into())),
                (None, None, Some(cases[1].into())),
                (None, None, Some(cases[2].into())),
                (Some(2), Some(5), Some("HTTP/2 stream error".into())),
                (
                    Some(2),
                    Some(5),
                    Some("POST https://api.openai.com/v1/responses failed".into())
                ),
                (Some(2), Some(5), Some("overloaded".into())),
                (Some(2), Some(5), Some("Connection dropped: EOF".into())),
                (Some(2), Some(5), None)
            ]
        );
    }

    #[test]
    fn non_retry_error_is_not_a_retry() {
        let events = feed(&[
            turn_start("a"),
            (
                false,
                json!({"method":"error","params":{"willRetry":false,"error":{"message":"failed"}}}),
            ),
        ]);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::ProviderRetry { .. }))
        );
    }

    #[test]
    fn retries_use_the_progress_in_codex_messages_and_the_detail_when_available() {
        let events = feed(&[
            turn_start("a"),
            (
                false,
                json!({"method":"error", "params":{"willRetry":true, "error":{
                "message":"Reconnecting... 2/5", "additionalDetails":"Disconnected"}}}),
            ),
            (
                false,
                json!({"method":"error", "params":{"willRetry":true, "error":{
                "message":"waiting for network"}}}),
            ),
        ]);
        let retries: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CanonicalEvent::ProviderRetry { retry: Some(r) } => {
                    Some((r.attempt, r.max_attempts, r.delay_ms, r.reason.as_deref()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            retries,
            [
                (Some(2), Some(5), None, Some("Disconnected")),
                (None, None, None, Some("waiting for network")),
            ]
        );
    }

    #[test]
    fn a_failed_turn_carries_the_error_codex_gave_up_on() {
        let events = feed(&[
            turn_start("a"),
            (
                false,
                json!({"method": "error", "params": {"error": {"message": "retrying"}, "willRetry": true}}),
            ),
            (
                false,
                json!({"method": "error", "params": {"error": {"message": "429 too many"}, "willRetry": false}}),
            ),
            (
                false,
                json!({"method": "turn/completed", "params": {"turn": {"id": "t", "status": "failed", "error": null}}}),
            ),
        ]);
        assert_eq!(
            ends(&events),
            [TurnOutcome::Error {
                message: "429 too many".into()
            }]
        );
    }

    /// Accepting for the session allows calls like it from then on;
    /// accepting once doesn't.
    #[test]
    fn an_approval_accepted_for_the_session_is_always() {
        let ask = |id: i64| {
            (
                false,
                json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"itemId": "x", "command": "ls", "cwd": "/w"}}),
            )
        };
        let events = feed(&[
            turn_start("a"),
            ask(0),
            (true, json!({"id": 0, "result": {"decision": "accept"}})),
            ask(1),
            (
                true,
                json!({"id": 1, "result": {"decision": ACCEPT_FOR_SESSION}}),
            ),
        ]);
        let always: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestResolved {
                    how: Resolution::Approved { always, .. },
                    ..
                } => Some(*always),
                _ => None,
            })
            .collect();
        assert_eq!(always, [false, true]);
    }

    #[test]
    fn manual_compaction_can_fail_before_its_item_starts() {
        let start = (true, wire::compact("c", "T"));
        let accepted = (false, json!({"id":"c", "result":{}}));
        let events = feed(&[start.clone(), accepted.clone()]);
        assert!(matches!(events.last(), Some(CanonicalEvent::Compacting {})));
        assert!(ends(&events).is_empty());
        let events = feed(&[
            start,
            accepted,
            (
                false,
                json!({"method":"turn/started","params":{"turn":{"id":"t"}}}),
            ),
            (
                false,
                json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"failed","error":{"message":"too big"}}}}),
            ),
        ]);
        assert!(events.contains(&CanonicalEvent::CompactFailed {
            message: Some("too big".into())
        }));
        assert_eq!(
            ends(&events),
            [TurnOutcome::Error {
                message: "too big".into()
            }]
        );
    }

    /// A compaction starts with its item and ends as it completes, or
    /// as the turn it failed fails.
    #[test]
    fn a_compaction_starts_and_completes_or_fails() {
        let compaction = |method: &str| {
            (
                false,
                json!({"method": method, "params": {"threadId": "T", "turnId": "t",
                    "item": {"type": "contextCompaction", "id": "k"}}}),
            )
        };
        let ended = |status: &str| {
            (
                false,
                json!({"method": "turn/completed", "params": {"threadId": "T", "turn": {"id": "t",
                    "status": status, "error": {"message": "too big"}}}}),
            )
        };
        let failed = ended("failed");
        let compactions = |events: Vec<CanonicalEvent>| -> Vec<CanonicalEvent> {
            events
                .into_iter()
                .filter(|e| {
                    matches!(
                        e,
                        CanonicalEvent::Compacting {}
                            | CanonicalEvent::Compacted { .. }
                            | CanonicalEvent::CompactFailed { .. }
                    )
                })
                .collect()
        };
        assert_eq!(
            compactions(feed(&[
                turn_start("a"),
                compaction("item/started"),
                compaction("item/completed"),
                failed.clone(),
            ])),
            [
                CanonicalEvent::Compacting {},
                CanonicalEvent::Compacted {
                    pre_tokens: None,
                    post_tokens: None
                },
            ]
        );
        assert_eq!(
            compactions(feed(&[turn_start("a"), compaction("item/started"), failed])),
            [
                CanonicalEvent::Compacting {},
                CanonicalEvent::CompactFailed {
                    message: Some("too big".into())
                },
            ]
        );
        // One after the turn's answer fails without failing the turn; an
        // interrupt stops one.
        let events = feed(&[
            turn_start("a"),
            compaction("item/started"),
            ended("completed"),
        ]);
        assert_eq!(ends(&events), [TurnOutcome::Completed {}]);
        assert_eq!(
            compactions(events),
            [
                CanonicalEvent::Compacting {},
                CanonicalEvent::CompactFailed { message: None },
            ]
        );
        assert_eq!(
            compactions(feed(&[
                turn_start("a"),
                compaction("item/started"),
                ended("interrupted"),
            ])),
            [CanonicalEvent::Compacting {}]
        );
    }

    #[test]
    fn a_question_answered_with_nothing_is_denied() {
        let ask = |id: i64| {
            (
                false,
                json!({"id": id, "method": "item/tool/requestUserInput", "params": {"itemId": "x",
                    "questions": [{"id": "q", "header": "Q", "question": "Which?", "options": null}]}}),
            )
        };
        let events = feed(&[
            turn_start("a"),
            ask(0),
            (true, json!({"id": 0, "result": {"answers": {}}})),
            ask(1),
            (
                true,
                json!({"id": 1, "result": {"answers": {"q": {"answers": ["teal"]}}}}),
            ),
        ]);
        let how: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestResolved { how, .. } => Some(how.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            how,
            [
                Resolution::Denied {
                    action: None,
                    message: None
                },
                Resolution::Answered {
                    action: None,
                    answers: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn a_request_codex_withdrew_is_cancelled_and_an_answered_one_resolved() {
        let ask = |id: i64| {
            (
                false,
                json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"itemId": "x", "command": "ls", "cwd": "/w"}}),
            )
        };
        let events = feed(&[
            turn_start("a"),
            ask(0),
            (true, json!({"id": 0, "result": {"decision": "decline"}})),
            ask(1),
            (
                false,
                json!({"method": "serverRequest/resolved", "params": {"requestId": 1}}),
            ),
        ]);
        let how: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestResolved { id, how } => {
                    Some((id.provider.clone(), how.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            how,
            [
                (
                    "0".to_owned(),
                    Resolution::Denied {
                        action: None,
                        message: None
                    }
                ),
                ("1".to_owned(), Resolution::Cancelled {}),
            ]
        );
    }

    #[test]
    fn usage_is_the_turn_s_share_of_the_thread_s() {
        let usage = |input: u64, cached: u64, output: u64| {
            (
                false,
                json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {
                    "total": {"inputTokens": input, "cachedInputTokens": cached, "cacheWriteInputTokens": 0, "outputTokens": output, "totalTokens": input + output},
                    "last": {"totalTokens": 50},
                    "modelContextWindow": 1000}}}),
            )
        };
        let events = feed(&[usage(100, 40, 10), turn_start("a"), usage(160, 70, 15)]);
        let last = events
            .iter()
            .rev()
            .find_map(|e| match e {
                CanonicalEvent::Usage { usage } => Some(usage.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (
                last.input_tokens,
                last.cache_read_tokens,
                last.output_tokens
            ),
            (30, 30, 5)
        );
        assert_eq!(last.context_window, Some(1000));
    }

    #[test]
    fn another_turn_s_usage_counts_before_the_running_one() {
        let usage = |turn: &str, input: u64| {
            (
                false,
                json!({"method": "thread/tokenUsage/updated", "params": {"turnId": turn, "tokenUsage": {
                    "total": {"inputTokens": input, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 0, "totalTokens": input},
                    "last": {"totalTokens": input}}}}),
            )
        };
        let events = feed(&[
            turn_start("a"),
            usage("old", 900),
            (
                false,
                json!({"method": "turn/started", "params": {"turn": {"id": "new"}}}),
            ),
            usage("new", 950),
        ]);
        let inputs: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::Usage { usage } => Some(usage.input_tokens),
                _ => None,
            })
            .collect();
        assert_eq!(inputs, [50]);
    }

    #[test]
    fn async_questions_complete_once_and_plain_async_messages_stay_text() {
        let mut steps = opened().to_vec();
        steps.push(turn_start("a"));
        let question = json!({"id":"call_1", "type":"agentMessage", "delivery":"async",
            "text":"Context\n\nColour?\n- Blue\n- Teal\n\nNotes?",
            "questions":[{"title":"Colour?", "options":["Blue","Teal"]},{"title":"Notes?"}]});
        for method in [
            "item/started",
            "item/completed",
            "item/started",
            "item/completed",
        ] {
            steps.push((false, json!({"method":method, "params":{"item":question}})));
        }
        let events = feed(&steps);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::ItemCompleted {
            item: Item { body: ItemBody::AsyncQuestions { context, questions }, .. }
        } if context == "Context" && questions.len() == 2 && questions[1].options.is_empty()
            && questions[1].id == r#"["request_user_input_async","call_1",1]"#))
        );
        steps.push((
            false,
            json!({"method":"item/completed", "params":{"item":{
            "id":"other","type":"agentMessage","delivery":"async","text":"Just a note."}}}),
        ));
        steps.push((
            false,
            json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}}),
        ));
        let bodies = feed(&steps)
            .into_iter()
            .filter_map(|e| match e {
                CanonicalEvent::ItemCompleted { item } => Some(item.body),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(matches!(bodies.as_slice(), [ItemBody::UserMessage { .. },
            ItemBody::AsyncQuestions { .. }, ItemBody::AssistantText { text, .. }] if text == "Just a note."));
    }

    #[test]
    fn a_reply_codex_sends_whole_shows_at_once_and_ends_its_turn() {
        let mut steps = opened().to_vec();
        let item = |method: &str, item: Value| {
            (
                false,
                json!({"method": method, "params": {"threadId": "T", "turnId": "U", "item": item}}),
            )
        };
        steps.extend([
            turn_start("a"),
            (false, json!({"id": "a", "result": {"turn": {"id": "U"}}})),
            item(
                "item/completed",
                json!({"id": "m", "type": "agentMessage", "text": "Hi."}),
            ),
        ]);
        let shown = feed(&steps);
        assert!(
            shown.iter().any(|e| matches!(e,
                CanonicalEvent::ItemDelta { delta: Delta::Text { text }, .. } if text == "Hi.")),
            "{shown:?}"
        );
        // An item chasm shows nothing of leaves the reply the turn's last.
        steps.extend([
            item("item/started", json!({"id": "p", "type": "plan", "text": ""})),
            item("item/completed", json!({"id": "p", "type": "plan", "text": ""})),
            (
                false,
                json!({"method": "turn/completed", "params": {"threadId": "T", "turn": {"id": "U", "status": "completed"}}}),
            ),
        ]);
        let replies: Vec<_> = feed(&steps)
            .into_iter()
            .filter_map(|e| match e {
                CanonicalEvent::ItemCompleted {
                    item:
                        Item {
                            body: ItemBody::AssistantText { text, resume_at },
                            ..
                        },
                } => Some((text, resume_at)),
                _ => None,
            })
            .collect();
        assert_eq!(replies, [("Hi.".to_owned(), Some("U".to_owned()))]);
    }

    #[test]
    fn turn_plan_updates_replace_the_checklist_even_when_empty() {
        let update = |plan: Value| {
            (
                false,
                json!({"method": "turn/plan/updated", "params": {
                    "threadId": "T", "turnId": "U", "plan": plan
                }}),
            )
        };
        let events = feed(&[
            turn_start("a"),
            (false, json!({"id": "a", "result": {"turn": {"id": "U"}}})),
            update(json!([
                {"step": "Read", "status": "completed"},
                {"step": "Edit", "status": "inProgress"},
                {"step": "Test", "status": "pending"}
            ])),
            update(json!([{"step": "Test", "status": "completed"}])),
            update(json!([])),
            (
                false,
                json!({"method": "turn/completed", "params": {
                    "threadId": "T", "turn": {"id": "U", "status": "completed"}
                }}),
            ),
            turn_start("b"),
            update(json!([{"step": "Stale", "status": "pending"}])),
        ]);
        let snapshots: Vec<_> = events
            .into_iter()
            .filter_map(|event| match event {
                CanonicalEvent::Todos { op } => Some(op),
                _ => None,
            })
            .collect();
        let step = |content: &str, status| Todo {
            content: content.into(),
            status,
            active_form: None,
        };
        assert_eq!(
            snapshots,
            [
                TodoOp::Replace {
                    todos: vec![
                        step("Read", TodoStatus::Completed),
                        step("Edit", TodoStatus::InProgress),
                        step("Test", TodoStatus::Pending),
                    ]
                },
                TodoOp::Replace {
                    todos: vec![step("Test", TodoStatus::Completed)]
                },
                TodoOp::Replace { todos: vec![] },
            ]
        );
    }

    fn plan_item(method: &str, text: &str) -> (bool, Value) {
        (
            false,
            json!({"method": method, "params": {"threadId": "T", "turnId": "U",
            "item": {"id": "p", "type": "plan", "text": text}}}),
        )
    }

    fn plan_delta(delta: &str) -> (bool, Value) {
        (
            false,
            json!({"method": "item/plan/delta", "params": {
                "threadId": "T", "turnId": "U", "itemId": "p", "delta": delta
            }}),
        )
    }

    #[test]
    fn a_plan_streams_once_and_completes_with_the_revised_markdown() {
        let events = feed(&[
            plan_item("item/started", "# "),
            plan_item("item/started", "# "),
            plan_delta("Draft"),
            plan_item("item/completed", "# Revised"),
            plan_item("item/completed", "# Revised"),
            plan_delta(" late"),
            plan_item("item/started", "# Duplicate"),
        ]);
        let [
            CanonicalEvent::RunStarted { .. },
            CanonicalEvent::TurnStarted { .. },
            CanonicalEvent::ItemStarted {
                id,
                kind: ItemKind::Plan {},
                ..
            },
            CanonicalEvent::ItemDelta {
                id: first,
                delta: Delta::Text { text: a },
            },
            CanonicalEvent::ItemDelta {
                id: second,
                delta: Delta::Text { text: b },
            },
            CanonicalEvent::ItemCompleted { item },
        ] = events.as_slice()
        else {
            panic!("expected a single streamed plan, got {events:?}");
        };
        assert_eq!(id, &ItemId::message_block(RunSeq(1), "p", 0));
        assert_eq!([first, second, &item.id], [id; 3]);
        assert_eq!([a, b], ["# ", "Draft"]);
        assert_eq!(item.status, ItemStatus::Complete);
        assert_eq!(
            item.body,
            ItemBody::Plan {
                markdown: "# Revised".into()
            }
        );
    }

    #[test]
    fn a_plan_can_arrive_whole_or_in_deltas_without_a_start() {
        for (mut steps, final_text) in [
            (vec![], "One step"),
            (vec![plan_delta("One ")], "One step"),
            (vec![plan_delta("One step")], "One step"),
            (vec![plan_delta("One step")], ""),
        ] {
            steps.push(plan_item("item/completed", final_text));
            let events = feed(&steps);
            let streamed: String = events
                .iter()
                .filter_map(|event| match event {
                    CanonicalEvent::ItemDelta {
                        delta: Delta::Text { text },
                        ..
                    } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(streamed, "One step");
            assert!(matches!(events.last(), Some(CanonicalEvent::ItemCompleted {
                item: Item { body: ItemBody::Plan { markdown }, .. }
            }) if markdown == "One step"));
        }
    }

    #[test]
    fn open_reasoning_streams_unless_it_has_a_summary() {
        let delta = |method: &str, id: &str, text: &str| {
            (
                false,
                json!({"method": method, "params": {"threadId": "T", "turnId": "U",
                    "itemId": id, "delta": text}}),
            )
        };
        let mut steps = opened().to_vec();
        steps.extend([
            turn_start("a"),
            (false, json!({"id": "a", "result": {"turn": {"id": "U"}}})),
            delta("item/reasoning/textDelta", "open", "weighing "),
            delta("item/reasoning/textDelta", "open", "options"),
            delta("item/reasoning/summaryTextDelta", "both", "**Title**"),
            delta("item/reasoning/textDelta", "both", "raw words"),
        ]);
        let text: Vec<_> = feed(&steps)
            .into_iter()
            .filter_map(|e| match e {
                CanonicalEvent::ItemDelta {
                    id,
                    delta: Delta::Text { text },
                } => Some((id, text)),
                _ => None,
            })
            .map(|(_, text)| text)
            .collect();
        assert_eq!(text, ["weighing ", "options", "**Title**"]);
    }

    #[test]
    fn a_rate_limit_report_keeps_the_windows_it_leaves_out() {
        let report = |rate_limits: Value| {
            (
                false,
                json!({"method": "account/rateLimits/updated", "params": {"rateLimits": rate_limits}}),
            )
        };
        let limits: Vec<_> = feed(&[
            report(json!({"limitId": "codex",
                "primary": {"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 10},
                "secondary": {"usedPercent": 60, "windowDurationMins": 10080, "resetsAt": 20},
                "rateLimitReachedType": null})),
            report(json!({"limitId": "codex",
                "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": 11},
                "secondary": null, "rateLimitReachedType": null})),
        ])
        .into_iter()
        .filter_map(|e| match e {
            CanonicalEvent::RateLimit { limit } => Some(limit),
            _ => None,
        })
        .collect();
        let window = |span, used_pct, resets_at_ms| PlanWindow {
            span,
            used_pct,
            resets_at_ms: Some(resets_at_ms),
            group: None,
        };
        assert_eq!(limits[0].status, "allowed");
        assert_eq!(
            limits[1],
            RateLimitInfo {
                status: "rejected".to_owned(),
                resets_at_ms: Some(11_000),
                windows: vec![
                    window(PlanSpan::FiveHours, 100, 11_000),
                    window(PlanSpan::SevenDays, 60, 20_000),
                ],
            }
        );
    }
}
