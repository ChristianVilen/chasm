//! One run of `pi --mode rpc` as [`CanonicalEvent`]s.

use chasm_model::{Harness, LiveTail, preview, raw_json, raw_json_or_text};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use chasm_model::{
    AgentCommand, AtKind, CanonicalEvent, CommandKind, CommandSource, Delta, Handshake, Item,
    ItemBody, ItemId, ItemKind, ItemStatus, ModelOption, Notice, Question, QuestionOption, Request,
    RequestId, Resolution, RunEvidence, RunMapper, RunOutcome, RunSeq, RunTracker, ScopeId,
    StdoutLine, ToolOutcome, ToolResult, TurnCause, TurnId, TurnOutcome, UsageSnapshot,
};
use serde_json::Value;

use crate::tools::{normalise_input, tool_kind};
use crate::wire;

/// Decodes one run of Pi: what chasm wrote to it and what it wrote back,
/// in the order the shim observed them.
///
/// The events depend only on that evidence, its offsets and times, so
/// decoding a run again from its start gives the same events and item IDs.
/// A chasm turn is one prompt's agent run, from the prompt's write until
/// Pi settles (`agent_settled`); a prompt written while it runs steers it
/// and continues it as a turn of its own. Item keys:
///
/// - a prompt is `user:<uuid>` of the chasm action it carries;
/// - a tool call is `tool:<toolCallId>`;
/// - Pi's messages carry no ID, so text and thinking are keyed by the
///   position in `out.bin` of the first line holding their text;
/// - an extension's dialog is `req:` its run, method and ID.
pub struct PiMapper {
    run: RunTracker,
    /// The model last reported, `<provider>/<model ID>`.
    model: Option<String>,
    effort: Option<String>,
    /// The models Pi listed last, if it has in this run.
    models: Option<Vec<ModelOption>>,
    /// Context windows by model, from Pi's model descriptions.
    windows: HashMap<String, u64>,
    turns: u32,
    turn: Option<TurnId>,
    /// The turns of the agent run going on, oldest first: the prompt's
    /// and those of the prompts steering it.
    chain: Vec<TurnId>,
    /// Prompts Pi hasn't answered yet, by their turns.
    unanswered: Vec<TurnId>,
    /// Turns of prompts that were to steer a run which settled before Pi
    /// answered them: each still runs as its own turn, ends as Pi
    /// declines it, or steers the next run.
    held: Vec<TurnId>,
    /// Pi is running the agent: between `agent_start` and
    /// `agent_settled`.
    running: bool,
    /// chasm asked Pi to abort the run going on, so a tool failing now
    /// failed for that.
    aborting: bool,
    /// chasm's commands awaiting Pi's response, by ID.
    calls: HashMap<String, Call>,
    /// Usage of the model calls since the chain's first turn started.
    usage: UsageSnapshot,
    /// What the run's latest model call failed with, if it did.
    failure: Option<String>,
    /// The failed attempt, in case Pi ends the retry without a final error.
    retry_failure: Option<String>,
    /// The text and thinking blocks of the assistant message streaming,
    /// in the order they started. Pi may stream several at once.
    texts: Vec<Text>,
    /// The blocks of the assistant message streaming that are done, as
    /// `(reasoning, index)`: what Pi says of one later changes nothing.
    done_blocks: Vec<(bool, Option<u64>)>,
    tools: HashMap<String, Tool>,
    /// Extensions' dialogs awaiting an answer: their ID, the request chasm
    /// opened for each, and when Pi gives up on it, if it does.
    asks: Vec<(String, RequestId, Option<i64>, bool)>,
    /// Slash commands chasm wrote that Pi hasn't answered yet. What Pi
    /// shows while one runs is that command's output.
    commands: Vec<Command>,
}

/// A slash command Pi is running for a prompt.
struct Command {
    turn: TurnId,
    /// The command as typed, `/name`.
    name: String,
    /// Pi showed something while it ran: a notice or a dialog.
    shown: bool,
    /// The dialogs Pi opened while it ran. Pi has closed them by the
    /// time it answers the command.
    asks: Vec<String>,
}

enum Call {
    State,
    Models,
    Commands,
    Prompt { turn: TurnId },
    SetModel { model: String },
    SetThinking { level: String },
    Other,
}

/// Assistant text or thinking being streamed: one content block of a
/// message. Its item opens with its first text.
struct Text {
    id: Option<ItemId>,
    reasoning: bool,
    /// Its block's index in the message.
    index: Option<u64>,
    text: String,
    at_ms: i64,
    turn: Option<TurnId>,
}

struct Tool {
    done: bool,
    /// Fingerprint of the cumulative provider output before truncation.
    output_hash: Option<u64>,
    /// What it has printed so far, while it runs.
    live: LiveTail,
}

impl RunMapper for PiMapper {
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
                    // What chasm wrote is always a command; anything else
                    // never reached Pi as one.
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
        out.push(CanonicalEvent::RunEnded { outcome });
        out
    }
}

impl PiMapper {
    pub fn new(run: RunSeq) -> Self {
        Self {
            run: RunTracker::new(run),
            model: None,
            effort: None,
            models: None,
            windows: HashMap::new(),
            turns: 0,
            turn: None,
            chain: Vec::new(),
            unanswered: Vec::new(),
            held: Vec::new(),
            running: false,
            aborting: false,
            calls: HashMap::new(),
            usage: UsageSnapshot::default(),
            failure: None,
            retry_failure: None,
            texts: Vec::new(),
            done_blocks: Vec::new(),
            tools: HashMap::new(),
            asks: Vec::new(),
            commands: Vec::new(),
        }
    }

    /// A line of Pi's stdout.
    fn out(&mut self, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let text = at.payload();
        if text.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        self.run.ensure(None, out);
        self.expire_asks(at.at_ms(), out);
        let known = match serde_json::from_slice::<Value>(text) {
            Ok(msg) if msg["type"] == "response" => self.response(&msg, out),
            Ok(msg) if msg["type"].is_string() => self.event(&msg, at, out),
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

    /// A command chasm wrote to Pi.
    fn written(&mut self, msg: &Value, at_ms: i64, out: &mut Vec<CanonicalEvent>) {
        let id = msg["id"].as_str().unwrap_or_default().to_owned();
        let call = match msg["type"].as_str().unwrap_or_default() {
            "get_state" => Call::State,
            "get_available_models" => Call::Models,
            "get_commands" => Call::Commands,
            "prompt" => self.prompt(&id, msg, at_ms, out),
            "set_model" => Call::SetModel {
                model: format!(
                    "{}/{}",
                    msg["provider"].as_str().unwrap_or_default(),
                    msg["modelId"].as_str().unwrap_or_default()
                ),
            },
            "set_thinking_level" => Call::SetThinking {
                level: msg["level"].as_str().unwrap_or_default().to_owned(),
            },
            "abort" => {
                self.aborting = self.running || self.turn.is_some();
                Call::Other
            }
            "extension_ui_response" => {
                // chasmd cancels a dialog it refuses and one the user
                // denies alike; only a request chasm can't show is known
                // to have been refused.
                let ask = self.asks.iter().find(|(a, ..)| *a == id);
                let unsupported = ask.is_some_and(|(.., unsupported)| *unsupported);
                // The option picked: a confirmation's by the name chasm
                // offered it under. What the user typed isn't kept.
                let method = ask.and_then(|(_, req, ..)| req.provider.split_once(':'));
                let picked = match method {
                    Some(("confirm", _)) => msg["confirmed"]
                        .as_bool()
                        .map(|yes| if yes { CONFIRM_YES } else { CONFIRM_NO }),
                    Some(("select", _)) => msg["value"].as_str(),
                    _ => None,
                };
                let how = if msg["cancelled"] == true && unsupported {
                    Resolution::Refused {}
                } else if msg["cancelled"] == true {
                    Resolution::Denied {
                        action: None,
                        message: None,
                    }
                } else {
                    Resolution::Answered {
                        action: None,
                        answers: picked.map(str::to_owned).into_iter().collect(),
                    }
                };
                self.resolve(&id, how, out);
                return;
            }
            _ => Call::Other,
        };
        if !id.is_empty() {
            self.calls.insert(id, call);
        }
    }

    /// A prompt chasm wrote: its turn starts, or, with a turn running, it
    /// steers that turn and the turn continues as the prompt's.
    fn prompt(&mut self, id: &str, msg: &Value, at_ms: i64, out: &mut Vec<CanonicalEvent>) -> Call {
        // A steer waits for the model call streaming, which goes on.
        let action = wire::prompt_action(msg);
        let steer = self.turn.is_some();
        let cause = if steer {
            TurnCause::Steer { action }
        } else {
            TurnCause::Prompt {
                action,
                message: Some(id.to_owned()),
            }
        };
        let turn = self.start_turn(cause, out);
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
                    text: msg["message"].as_str().unwrap_or_default().to_owned(),
                    action,
                    source: None,
                },
            },
        });
        self.unanswered.push(turn);
        let text = msg["message"].as_str().unwrap_or_default().trim_start();
        if let Some(name) = text
            .split_whitespace()
            .next()
            .filter(|_| text.starts_with('/'))
        {
            self.commands.push(Command {
                turn,
                name: name.to_owned(),
                shown: false,
                asks: Vec::new(),
            });
        }
        Call::Prompt { turn }
    }

    /// Pi's response to one of chasm's commands. Returns `false` for one
    /// chasm didn't send.
    fn response(&mut self, msg: &Value, out: &mut Vec<CanonicalEvent>) -> bool {
        let Some(call) = msg["id"].as_str().and_then(|id| self.calls.remove(id)) else {
            return false;
        };
        let ok = msg["success"] == true;
        let error = || {
            msg["error"]
                .as_str()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or("Pi refused the command")
                .to_owned()
        };
        let data = &msg["data"];
        if let Call::Prompt { turn } = call {
            self.command_answered(turn, ok && data["disposition"] == "handled", out);
        }
        match call {
            Call::State if ok => self.state(data, out),
            Call::State => self.fail(error(), out),
            Call::Models if ok => self.list_models(&data["models"], out),
            Call::Models => self.notice(format!("Pi can't list its models: {}", error()), out),
            Call::Commands if ok => commands(&data["commands"], out),
            Call::Commands => {
                self.notice(format!("Pi can't list its commands: {}", error()), out);
            }
            Call::Prompt { turn } if self.held.contains(&turn) => {
                self.unanswered.retain(|t| *t != turn);
                self.held.retain(|t| *t != turn);
                match data["disposition"].as_str() {
                    _ if !ok => out.push(CanonicalEvent::TurnEnded {
                        turn,
                        outcome: TurnOutcome::Error { message: error() },
                    }),
                    Some("handled") => {
                        out.push(CanonicalEvent::AnsweredLocally { turn });
                        out.push(CanonicalEvent::TurnEnded {
                            turn,
                            outcome: TurnOutcome::Completed {},
                        });
                    }
                    // Its own run, or the next one it steers.
                    _ if self.turn.is_none() => {
                        self.turn = Some(turn);
                        self.chain = vec![turn];
                        self.usage = UsageSnapshot::default();
                        self.failure = None;
                    }
                    _ => self.chain.push(turn),
                }
            }
            Call::Prompt { turn } if ok => {
                self.unanswered.retain(|t| *t != turn);
                // An extension's command took the prompt: no agent run
                // follows.
                if data["disposition"] == "handled" && !self.running && self.turn == Some(turn) {
                    out.push(CanonicalEvent::AnsweredLocally { turn });
                    self.end_turn(TurnOutcome::Completed {}, out);
                }
            }
            Call::Prompt { turn } => {
                self.unanswered.retain(|t| *t != turn);
                if self.chain.first() != Some(&turn) && self.chain.contains(&turn) {
                    // A steer Pi refused: the run goes on as the turn it
                    // steered.
                    self.chain.retain(|t| *t != turn);
                    self.turn = self.chain.last().copied();
                    out.push(CanonicalEvent::TurnEnded {
                        turn,
                        outcome: TurnOutcome::Error { message: error() },
                    });
                } else if !self.running && self.turn == Some(turn) {
                    self.end_turn(TurnOutcome::Error { message: error() }, out);
                } else {
                    self.notice(error(), out);
                }
            }
            Call::SetModel { .. } if ok => {
                self.report_model(data, true, out);
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            Call::SetModel { model } => {
                let message = format!("Pi can't switch to {model}: {}", error());
                self.notice(message, out);
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            Call::SetThinking { level } => {
                if !ok {
                    let message = format!("Pi can't think at {level}: {}", error());
                    self.notice(message, out);
                }
                out.push(CanonicalEvent::ChoiceAnswered {});
            }
            Call::Other => {}
        }
        true
    }

    /// The session's state, which readies the run.
    fn state(&mut self, data: &Value, out: &mut Vec<CanonicalEvent>) {
        let Some(session) = data["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            return self.fail("Pi opened a session without naming it".to_owned(), out);
        };
        self.run.ensure(Some(session), out);
        out.push(CanonicalEvent::Handshake {
            stage: Handshake::Ready {
                session: session.to_owned(),
            },
        });
        if data["model"].is_object() {
            self.report_model(&data["model"], false, out);
        }
        if let Some(level) = data["thinkingLevel"].as_str() {
            self.set_effort(level, out);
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

    /// One of Pi's events. Returns `false` for one it doesn't know, which
    /// the caller keeps raw.
    fn event(&mut self, msg: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) -> bool {
        match msg["type"].as_str().unwrap_or_default() {
            "agent_start" => {
                self.running = true;
                self.ensure_turn(out);
            }
            "agent_settled" => {
                self.running = false;
                // Pi's word on whether the run was aborted stands: an abort
                // that reached it after the run finished changed nothing.
                let aborted = msg["aborted"] == true;
                self.aborting = false;
                // A steer Pi hasn't answered missed the run: Pi takes it
                // after.
                let first = self.chain.first().copied();
                let missed: Vec<TurnId> = self
                    .chain
                    .iter()
                    .copied()
                    .filter(|t| Some(*t) != first && self.unanswered.contains(t))
                    .collect();
                self.chain.retain(|t| !missed.contains(t));
                self.held.extend(missed);
                if self.turn.is_some() {
                    let outcome = match self.failure.take() {
                        _ if aborted => TurnOutcome::Interrupted {},
                        Some(message) => TurnOutcome::Error { message },
                        None => TurnOutcome::Completed {},
                    };
                    self.end_turn(outcome, out);
                }
            }
            "message_start" if msg["message"]["role"] == "assistant" => {
                self.done_blocks.clear();
            }
            "message_update" => self.update(&msg["assistantMessageEvent"], at, out),
            "message_end" if msg["message"]["role"] == "assistant" => {
                self.assistant_end(&msg["message"], at, out);
            }
            "tool_execution_start" => self.tool_start(msg, at, out),
            "tool_execution_update" => self.tool_update(msg, at, out),
            "tool_execution_end" => self.tool_end(msg, at, out),
            "extension_ui_request" => return self.ui_request(msg, at, out),
            "thinking_level_changed" => {
                if let Some(level) = msg["level"].as_str() {
                    self.set_effort(level, out);
                }
            }
            "auto_retry_start" => {
                self.retry_failure = self.failure.take();
                out.push(CanonicalEvent::ProviderRetry {
                    retry: Some(chasm_model::ProviderRetry::new(
                        msg["attempt"].as_u64(),
                        msg["maxAttempts"].as_u64(),
                        msg["delayMs"].as_f64(),
                        msg["errorMessage"].as_str().map(str::to_owned),
                    )),
                });
            }
            "auto_retry_end" => {
                out.push(CanonicalEvent::ProviderRetry { retry: None });
                // A successful retry can still hit the output limit.
                let previous = self.retry_failure.take();
                if msg["success"] == false {
                    self.failure = msg["finalError"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                        .or(self.failure.take())
                        .or(previous)
                        .or_else(|| Some("the model call failed".into()));
                }
            }
            "compaction_start" => out.push(CanonicalEvent::Compacting {}),
            // An aborted compaction is left to the turn the abort ends,
            // which marks it interrupted.
            "compaction_end" if msg["aborted"] == true => {}
            "compaction_end" => {
                let result = &msg["result"];
                out.push(match result.is_object() {
                    true => CanonicalEvent::Compacted {
                        pre_tokens: result["tokensBefore"].as_u64(),
                        post_tokens: result["estimatedTokensAfter"].as_u64(),
                    },
                    false => CanonicalEvent::CompactFailed {
                        message: msg["errorMessage"]
                            .as_str()
                            .filter(|m| !m.trim().is_empty())
                            .map(str::to_owned),
                    },
                });
            }
            "extension_error" => {
                let extension = msg["extensionPath"].as_str().unwrap_or("an extension");
                let error = msg["error"].as_str().unwrap_or("failed");
                self.notice(format!("Pi extension {extension}: {error}"), out);
            }
            // The agent run's inner turns and its messages' echoes: chasm
            // decodes what they hold from the events above. The session's
            // name is what Pi's session file keeps.
            "turn_start"
            | "turn_end"
            | "message_start"
            | "message_end"
            | "agent_end"
            | "queue_update"
            | "entry_appended"
            | "session_info_changed"
            | "summarization_retry_scheduled"
            | "summarization_retry_attempt_start"
            | "summarization_retry_finished" => {}
            _ => return false,
        }
        true
    }

    /// A streamed part of an assistant message.
    fn update(&mut self, ev: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let kind = ev["type"].as_str().unwrap_or_default();
        let (reasoning, step) = match kind.split_once('_') {
            Some(("text", step)) => (false, step),
            Some(("thinking", step)) => (true, step),
            // Tool calls show once they run.
            _ => return,
        };
        let index = ev["contentIndex"].as_u64();
        if self.done_blocks.contains(&(reasoning, index)) {
            return;
        }
        let ix = match self
            .texts
            .iter()
            .position(|t| t.reasoning == reasoning && t.index == index)
        {
            Some(ix) => ix,
            None => {
                self.ensure_turn(out);
                self.texts.push(Text {
                    id: None,
                    reasoning,
                    index,
                    text: String::new(),
                    at_ms: at.at_ms(),
                    turn: self.turn,
                });
                self.texts.len() - 1
            }
        };
        match step {
            "delta" => {
                let delta = ev["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    return;
                }
                let id = self.open_text(ix, at, out);
                self.texts[ix].text.push_str(delta);
                out.push(CanonicalEvent::ItemDelta {
                    id,
                    delta: Delta::Text {
                        text: delta.to_owned(),
                    },
                });
            }
            "end" => {
                if let Some(content) = ev["content"].as_str().filter(|c| !c.is_empty()) {
                    self.open_text(ix, at, out);
                    self.texts[ix].text = content.to_owned();
                }
                self.done_blocks.push((reasoning, index));
                let text = self.texts.remove(ix);
                complete_text(text, ItemStatus::Complete, out);
            }
            _ => {}
        }
    }

    /// The item of streaming block `ix`, opened at `at` if it has none
    /// yet.
    fn open_text(
        &mut self,
        ix: usize,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> ItemId {
        let pos = at.position(self.run.seq);
        let open = &mut self.texts[ix];
        if let Some(id) = &open.id {
            return id.clone();
        }
        let (kind, at_kind) = if open.reasoning {
            (ItemKind::Reasoning {}, AtKind::Reasoning)
        } else {
            (ItemKind::AssistantText {}, AtKind::Text)
        };
        let id = ItemId::at(at_kind, &pos);
        out.push(CanonicalEvent::ItemStarted {
            id: id.clone(),
            kind,
            scope: ScopeId::Main {},
            parent: None,
        });
        open.id = Some(id.clone());
        open.at_ms = at.at_ms();
        id
    }

    /// Completes the blocks being streamed.
    fn flush_text(&mut self, status: ItemStatus, out: &mut Vec<CanonicalEvent>) {
        for text in std::mem::take(&mut self.texts) {
            self.done_blocks.push((text.reasoning, text.index));
            complete_text(text, status, out);
        }
    }

    /// An assistant message ended: one model call, with its usage, and
    /// how it stopped.
    fn assistant_end(
        &mut self,
        message: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let stop = message["stopReason"].as_str().unwrap_or_default();
        for ix in 0..self.texts.len() {
            let text = &self.texts[ix];
            let Some(index) = text.index else { continue };
            let key = if text.reasoning { "thinking" } else { "text" };
            if let Some(final_text) = message["content"][index as usize][key]
                .as_str()
                .filter(|t| !t.is_empty())
            {
                self.open_text(ix, at, out);
                self.texts[ix].text = final_text.to_owned();
            }
        }
        let status = match stop {
            "aborted" => ItemStatus::Interrupted,
            _ => ItemStatus::Complete,
        };
        self.flush_text(status, out);
        if let (Some(provider), Some(model)) =
            (message["provider"].as_str(), message["model"].as_str())
        {
            let key = format!("{provider}/{model}");
            if self.model.as_deref() != Some(key.as_str()) {
                self.model = Some(key.clone());
                out.push(CanonicalEvent::Context {
                    model: Some(key.clone()),
                    tokens: None,
                    window: self.windows.get(&key).copied(),
                });
            }
        }
        self.add_usage(&message["usage"], out);
        self.failure = match stop {
            "error" => Some(
                message["errorMessage"]
                    .as_str()
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or("the model call failed")
                    .to_owned(),
            ),
            "length" => Some("the model reached its output limit".to_owned()),
            _ => None,
        };
    }

    /// Adds a model call's usage to its turn's, and reports how full the
    /// context is after it.
    fn add_usage(&mut self, usage: &Value, out: &mut Vec<CanonicalEvent>) {
        if !usage.is_object() {
            return;
        }
        let n = |key: &str| usage[key].as_u64().unwrap_or(0);
        let total = n("totalTokens");
        if total == 0 {
            return;
        }
        let window = self
            .model
            .as_ref()
            .and_then(|m| self.windows.get(m))
            .copied();
        let u = &mut self.usage;
        u.input_tokens += n("input");
        u.output_tokens += n("output");
        u.cache_read_tokens += n("cacheRead");
        u.cache_creation_tokens += n("cacheWrite");
        u.context_window = window;
        if let Some(cost) = usage["cost"]["total"].as_f64() {
            u.cost_usd = Some(u.cost_usd.unwrap_or(0.0) + cost);
        }
        out.push(CanonicalEvent::Usage {
            usage: self.usage.clone(),
        });
        out.push(CanonicalEvent::Context {
            model: None,
            tokens: Some(total),
            window,
        });
    }

    /// A tool call starts running.
    fn tool_start(&mut self, msg: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let Some(call_id) = msg["toolCallId"].as_str() else {
            return;
        };
        if self.tools.contains_key(call_id) {
            return;
        }
        self.flush_text(ItemStatus::Complete, out);
        self.ensure_turn(out);
        let name = msg["toolName"].as_str().unwrap_or("tool");
        let body = ItemBody::ToolCall {
            tool: tool_kind(name),
            name: name.to_owned(),
            input: normalise_input(name, &msg["args"]),
            result: None,
            ended_ms: None,
            live_tail: None,
        };
        let id = ItemId::tool(self.run.seq, call_id);
        out.push(CanonicalEvent::ItemStarted {
            id: id.clone(),
            kind: body.kind(),
            scope: ScopeId::Main {},
            parent: None,
        });
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id,
                scope: ScopeId::Main {},
                parent: None,
                turn: self.turn,
                status: ItemStatus::Complete,
                at_ms: at.at_ms(),
                body,
            },
        });
        self.tools.insert(
            call_id.to_owned(),
            Tool {
                done: false,
                output_hash: None,
                live: LiveTail::default(),
            },
        );
    }

    /// A running tool call's output so far.
    fn tool_update(&mut self, msg: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let Some(call_id) = msg["toolCallId"].as_str() else {
            return;
        };
        let Some(tool) = self.tools.get_mut(call_id).filter(|t| !t.done) else {
            return;
        };
        let output = content_text(&msg["partialResult"]["content"]);
        let mut hasher = DefaultHasher::new();
        output.hash(&mut hasher);
        let hash = hasher.finish();
        let previous = tool.output_hash.replace(hash);
        let changed = previous != Some(hash) && (previous.is_some() || !output.is_empty());
        tool.live.set(&output);
        if let Some(tail) = tool.live.report(at.at_ms()) {
            out.push(CanonicalEvent::ToolProgress {
                id: ItemId::tool(self.run.seq, call_id),
                tail,
            });
        } else if changed {
            out.push(CanonicalEvent::WorkObserved {});
        }
    }

    /// A tool call ended, with its result.
    fn tool_end(&mut self, msg: &Value, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let Some(call_id) = msg["toolCallId"].as_str() else {
            return;
        };
        if !self.tools.contains_key(call_id) {
            self.tool_start(msg, at, out);
        }
        let tool = self.tools.get_mut(call_id).expect("started above");
        if tool.done {
            return;
        }
        tool.done = true;
        let outcome = match msg["isError"] == true {
            true if self.aborting => ToolOutcome::Interrupted,
            true => ToolOutcome::Error,
            false => ToolOutcome::Success,
        };
        let output = content_text(&msg["result"]["content"]);
        // A failed command without a structured exit code says it last.
        let exit_code = msg["result"]["structuredContent"]["exit_code"]
            .as_i64()
            .and_then(|c| i32::try_from(c).ok())
            .or_else(|| match outcome {
                ToolOutcome::Error => exit_code(&output),
                _ => None,
            });
        let printed = tool.live.take();
        let (preview, cut) = match outcome {
            // What it printed before it was cut short.
            ToolOutcome::Interrupted if output.is_empty() => (printed.as_str(), false),
            _ => preview(&output),
        };
        out.push(CanonicalEvent::ItemResult {
            id: ItemId::tool(self.run.seq, call_id),
            result: ToolResult {
                outcome,
                preview: preview.to_owned(),
                full: cut.then(|| at.position(self.run.seq)),
                patch: Vec::new(),
                exit_code,
            },
        });
    }

    /// An extension's request of the user. Returns `false` for one chasm
    /// doesn't know.
    fn ui_request(
        &mut self,
        msg: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) -> bool {
        let Some(id) = msg["id"].as_str() else {
            return false;
        };
        let method = msg["method"].as_str().unwrap_or_default();
        let text = |key: &str| msg[key].as_str().unwrap_or_default().to_owned();
        let question = |options: Vec<QuestionOption>, question: String| Request::Question {
            questions: vec![Question {
                id: None,
                question,
                header: None,
                options,
                multi_select: false,
            }],
        };
        let unsupported = !matches!(method, "select" | "confirm" | "input" | "editor");
        let req = match method {
            "select" => {
                let options = msg["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|label| QuestionOption {
                        label: label.to_owned(),
                        description: None,
                    })
                    .collect();
                question(options, text("title"))
            }
            "confirm" => {
                let (title, message) = (text("title"), text("message"));
                let asked = if message.trim().is_empty() {
                    title
                } else {
                    format!("{title}\n\n{message}")
                };
                let option = |label: &str| QuestionOption {
                    label: label.to_owned(),
                    description: None,
                };
                question(vec![option(CONFIRM_YES), option(CONFIRM_NO)], asked)
            }
            "input" | "editor" => question(Vec::new(), text("title")),
            // Outside a command, Pi's info notices are extensions' status
            // chatter. A command's info notices are its output, as `/mcp`
            // reports the MCP servers' state.
            "notify" => {
                let message = text("message");
                match msg["notifyType"].as_str() {
                    _ if message.trim().is_empty() => {}
                    Some("error" | "warning") => self.notice(message, out),
                    _ if !self.commands.is_empty() => self.output(&message, at, out),
                    _ => {}
                }
                return true;
            }
            // What Pi's own terminal UI shows around the editor, which
            // chasm has no place for.
            "setStatus" | "setWidget" | "setTitle" | "set_editor_text" => return true,
            _ => Request::Unsupported {
                subtype: method.to_owned(),
                raw: raw_json(at.bytes()),
            },
        };
        self.flush_text(ItemStatus::Complete, out);
        let req_id = RequestId {
            run: self.run.seq,
            provider: format!("{method}:{id}"),
        };
        out.push(CanonicalEvent::RequestOpened {
            id: req_id.clone(),
            req,
        });
        let deadline = msg["timeout"].as_u64().filter(|t| *t > 0).map(|t| {
            at.at_ms()
                .saturating_add(i64::try_from(t).unwrap_or(i64::MAX))
        });
        self.asks
            .push((id.to_owned(), req_id, deadline, unsupported));
        for command in &mut self.commands {
            command.shown = true;
            command.asks.push(id.to_owned());
        }
        true
    }

    /// Pi answered the prompt of `turn`. A slash command it ran closed its
    /// dialogs, and one it `handled` that showed nothing gets a note saying
    /// so: a command that opens Pi's terminal UI does nothing in RPC mode.
    fn command_answered(&mut self, turn: TurnId, handled: bool, out: &mut Vec<CanonicalEvent>) {
        let Some(ix) = self.commands.iter().position(|c| c.turn == turn) else {
            return;
        };
        let command = self.commands.remove(ix);
        for id in &command.asks {
            self.resolve(id, Resolution::Cancelled {}, out);
        }
        if handled && !command.shown && !self.running {
            let text = format!(
                "{} gave no output. Commands that open Pi's terminal UI don't work in chasm.",
                command.name
            );
            self.note(text, out);
        }
    }

    /// Shows `text`, a command's output, as Pi's reply in the command's
    /// turn.
    fn output(&mut self, text: &str, at: &StdoutLine<'_>, out: &mut Vec<CanonicalEvent>) {
        let turn = self.commands.last().map(|c| c.turn);
        for command in &mut self.commands {
            command.shown = true;
        }
        self.flush_text(ItemStatus::Complete, out);
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: ItemId::at(AtKind::Text, &at.position(self.run.seq)),
                scope: ScopeId::Main {},
                parent: None,
                turn,
                status: ItemStatus::Complete,
                at_ms: at.at_ms(),
                body: ItemBody::AssistantText {
                    text: text.trim_end().to_owned(),
                    resume_at: None,
                },
            },
        });
    }

    /// Shows `text` as a note in the transcript.
    fn note(&mut self, text: String, out: &mut Vec<CanonicalEvent>) {
        for command in &mut self.commands {
            command.shown = true;
        }
        self.flush_text(ItemStatus::Complete, out);
        out.push(CanonicalEvent::Noted {
            notice: Notice::Note {
                text,
                warn: false,
                detail: None,
            },
        });
    }

    fn resolve(&mut self, id: &str, how: Resolution, out: &mut Vec<CanonicalEvent>) {
        if let Some(ix) = self.asks.iter().position(|(a, ..)| a == id) {
            let (_, req_id, ..) = self.asks.remove(ix);
            out.push(CanonicalEvent::RequestResolved { id: req_id, how });
        }
    }

    /// Closes the dialogs Pi gave up on by `now`: it answers them itself,
    /// saying nothing.
    fn expire_asks(&mut self, now: i64, out: &mut Vec<CanonicalEvent>) {
        let mut ix = 0;
        while ix < self.asks.len() {
            if self.asks[ix].2.is_some_and(|d| d <= now) {
                let (_, req_id, ..) = self.asks.remove(ix);
                out.push(CanonicalEvent::RequestResolved {
                    id: req_id,
                    how: Resolution::Cancelled {},
                });
            } else {
                ix += 1;
            }
        }
    }

    /// Remembers the models Pi listed, and reports them.
    fn list_models(&mut self, models: &Value, out: &mut Vec<CanonicalEvent>) {
        for m in models.as_array().into_iter().flatten() {
            if let (Some(provider), Some(id), Some(window)) = (
                m["provider"].as_str(),
                m["id"].as_str(),
                m["contextWindow"].as_u64(),
            ) {
                self.windows.insert(format!("{provider}/{id}"), window);
            }
        }
        let listed = model_list(models);
        if self.models.as_ref() != Some(&listed) {
            self.models = Some(listed.clone());
            out.push(CanonicalEvent::Models { models: listed });
        }
    }

    /// Reports the model Pi described as `model`, as one chasm `switched`
    /// it to or as the one the session has, by its `<provider>/<ID>`:
    /// models of different providers may share a name.
    fn report_model(&mut self, model: &Value, switched: bool, out: &mut Vec<CanonicalEvent>) {
        let (Some(provider), Some(id)) = (model["provider"].as_str(), model["id"].as_str()) else {
            return;
        };
        let key = format!("{provider}/{id}");
        let window = model["contextWindow"].as_u64();
        if let Some(window) = window {
            self.windows.insert(key.clone(), window);
        }
        self.model = Some(key.clone());
        if switched {
            out.push(CanonicalEvent::ModelSwitched { model: key });
            out.push(CanonicalEvent::Context {
                model: None,
                tokens: None,
                window,
            });
        } else {
            out.push(CanonicalEvent::Context {
                model: Some(key),
                tokens: None,
                window,
            });
        }
    }

    fn set_effort(&mut self, level: &str, out: &mut Vec<CanonicalEvent>) {
        if self.effort.as_deref() != Some(level) {
            self.effort = Some(level.to_owned());
            out.push(CanonicalEvent::Effort {
                effort: Some(level.to_owned()),
            });
        }
    }

    /// An error notice of what went wrong, in the running turn if any.
    fn notice(&mut self, message: String, out: &mut Vec<CanonicalEvent>) {
        for command in &mut self.commands {
            command.shown = true;
        }
        self.flush_text(ItemStatus::Complete, out);
        out.push(CanonicalEvent::AgentError { message });
    }

    /// Starts a turn for output that arrives with none running: Pi went on
    /// by itself.
    fn ensure_turn(&mut self, out: &mut Vec<CanonicalEvent>) {
        if self.turn.is_none() {
            self.start_turn(TurnCause::Resume {}, out);
        }
    }

    fn start_turn(&mut self, cause: TurnCause, out: &mut Vec<CanonicalEvent>) -> TurnId {
        if !matches!(cause, TurnCause::Steer { .. }) {
            self.chain.clear();
            self.usage = UsageSnapshot::default();
            self.failure = None;
        }
        self.turns += 1;
        let turn = TurnId {
            run: self.run.seq,
            n: self.turns,
        };
        self.turn = Some(turn);
        self.chain.push(turn);
        out.push(CanonicalEvent::TurnStarted { turn, cause });
        turn
    }

    /// Ends the running turn and the turns it continues, as `outcome`. A
    /// tool still running won't report; an extension's dialog may outlive
    /// the run, which an extension's command doesn't need.
    fn end_turn(&mut self, outcome: TurnOutcome, out: &mut Vec<CanonicalEvent>) {
        let status = match outcome {
            TurnOutcome::Interrupted {} => ItemStatus::Interrupted,
            _ => ItemStatus::Complete,
        };
        self.flush_text(status, out);
        let mut open: Vec<(&String, &mut Tool)> =
            self.tools.iter_mut().filter(|(_, t)| !t.done).collect();
        open.sort_by_key(|(id, _)| id.as_str());
        for (call_id, tool) in open {
            tool.done = true;
            out.push(CanonicalEvent::ItemResult {
                id: ItemId::tool(self.run.seq, call_id),
                result: ToolResult {
                    outcome: ToolOutcome::Interrupted,
                    preview: tool.live.take(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                },
            });
        }
        for turn in std::mem::take(&mut self.chain) {
            out.push(CanonicalEvent::TurnEnded {
                turn,
                outcome: outcome.clone(),
            });
        }
        self.turn = None;
        self.failure = None;
        self.retry_failure = None;
        self.aborting = false;
    }
}

/// Completes a streamed block that has an item.
fn complete_text(text: Text, status: ItemStatus, out: &mut Vec<CanonicalEvent>) {
    let Text {
        id: Some(id),
        reasoning,
        text,
        at_ms,
        turn,
        ..
    } = text
    else {
        return;
    };
    let body = if reasoning {
        ItemBody::Reasoning { text }
    } else {
        ItemBody::AssistantText {
            text,
            resume_at: None,
        }
    };
    out.push(CanonicalEvent::ItemCompleted {
        item: Item {
            id,
            scope: ScopeId::Main {},
            parent: None,
            turn,
            status,
            at_ms,
            body,
        },
    });
}

/// The options a confirmation offers, in order.
pub const CONFIRM_YES: &str = "Yes";
pub const CONFIRM_NO: &str = "No";

/// Whether `level` is one of Pi's thinking levels.
pub fn is_thinking_level(level: &str) -> bool {
    Harness::Pi.efforts().contains(&level)
}

/// The thinking levels a model Pi describes as `model` takes, lowest
/// first; none for a model that doesn't reason. As Pi's own
/// `getSupportedThinkingLevels`: a level its `thinkingLevelMap` maps to
/// `null` is unsupported, and `xhigh` and `max` only where it maps them.
pub fn efforts(model: &Value) -> Vec<String> {
    if model["reasoning"] != true {
        return Vec::new();
    }
    let map = &model["thinkingLevelMap"];
    Harness::Pi
        .efforts()
        .iter()
        .filter(|level| match map.get(**level) {
            Some(Value::Null) => false,
            Some(_) => true,
            None => !matches!(**level, "xhigh" | "max"),
        })
        .map(|l| (*l).to_owned())
        .collect()
}

/// The models in `get_available_models`' list, each by its
/// `<provider>/<ID>`: models of different providers may share a name.
pub fn model_list(models: &Value) -> Vec<ModelOption> {
    models
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let (provider, id) = (m["provider"].as_str()?, m["id"].as_str()?);
            Some(ModelOption {
                name: m["name"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                id: format!("{provider}/{id}"),
                provider: Some(provider.to_owned()),
                efforts: efforts(m),
                default: false,
                default_effort: None,
                speeds: Vec::new(),
            })
        })
        .collect()
}

/// The commands a prompt can name, as `get_commands` lists them.
fn commands(list: &Value, out: &mut Vec<CanonicalEvent>) {
    if let Some(commands) = command_list(list) {
        out.push(CanonicalEvent::Commands { commands });
    }
}

/// Pi's built-in extensions whose commands work only in its terminal UI,
/// by the path `get_commands` gives as their source. In RPC mode they
/// only warn that they need it.
const TUI_ONLY: &[&str] = &["builtin:llama.cpp"];

/// The commands in `get_commands`' list: an extension's command, a prompt
/// template or a skill, each typed as `/name`, without the built-in ones
/// that work only in Pi's terminal UI. `None` for no list.
pub fn command_list(list: &Value) -> Option<Vec<AgentCommand>> {
    let list = list.as_array()?;
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let commands = list
        .iter()
        .filter(|c| (c["sourceInfo"]["path"].as_str()).is_none_or(|path| !TUI_ONLY.contains(&path)))
        .filter_map(|c| {
            Some(AgentCommand {
                kind: match c["source"].as_str() {
                    Some("skill") => CommandKind::Skill,
                    _ => CommandKind::Command,
                },
                name: text(&c["name"])?,
                description: text(&c["description"]),
                argument_hint: None,
                source: match c["sourceInfo"]["scope"].as_str() {
                    Some("project") => Some(CommandSource::Project),
                    Some("user") => Some(CommandSource::User),
                    _ => None,
                },
            })
        })
        .collect();
    Some(commands)
}

/// The text blocks of a tool result's `content`, joined.
/// The exit status at the end of a failed bash command's output.
fn exit_code(output: &str) -> Option<i32> {
    let last = output.lines().rev().find(|l| !l.trim().is_empty())?;
    last.trim()
        .strip_prefix("Command exited with code ")?
        .parse()
        .ok()
}

pub(crate) fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "text")
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Feeds `steps`, each chasm's write (`true`) or Pi's line, and gives
    /// the turns started and ended.
    fn turns(steps: &[(bool, Value)]) -> (Vec<TurnId>, Vec<(TurnId, TurnOutcome)>) {
        let mut mapper = PiMapper::new(RunSeq(1));
        let (mut started, mut ended) = (Vec::new(), Vec::new());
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
            for event in mapper.evidence(ev) {
                match event {
                    CanonicalEvent::TurnStarted { turn, .. } => started.push(turn),
                    CanonicalEvent::TurnEnded { turn, outcome } => ended.push((turn, outcome)),
                    _ => {}
                }
            }
        }
        (started, ended)
    }

    fn prompt(id: &str) -> (bool, Value) {
        (true, json!({"id": id, "type": "prompt", "message": id}))
    }

    fn answer(id: &str, disposition: &str) -> (bool, Value) {
        let data = json!({"disposition": disposition});
        (
            false,
            json!({"id": id, "type": "response", "command": "prompt", "success": true, "data": data}),
        )
    }

    fn pi(kind: &str) -> (bool, Value) {
        (false, json!({"type": kind, "aborted": false}))
    }

    /// Feeds Pi's `lines`, a millisecond apart from `at_ms` each, and gives
    /// every event.
    fn feed(lines: &[(i64, Value)]) -> Vec<CanonicalEvent> {
        let mut mapper = PiMapper::new(RunSeq(1));
        let mut events = Vec::new();
        for (ix, (at_ms, msg)) in lines.iter().enumerate() {
            let line = format!("{msg}\n");
            events.extend(mapper.evidence(RunEvidence::Out {
                offset: ix as u64 * 1000,
                line: line.as_bytes(),
                at_ms: *at_ms,
            }));
        }
        events
    }

    fn bash_line(kind: &str, extra: Value) -> Value {
        let mut msg = json!({"type": kind, "toolCallId": "c1", "toolName": "bash",
            "args": {"command": "cargo test"}});
        for (k, v) in extra.as_object().unwrap() {
            msg[k] = v.clone();
        }
        msg
    }

    fn partial(text: &str) -> Value {
        json!({"partialResult": {"content": [{"type": "text", "text": text}]}})
    }

    #[test]
    fn retry_preserves_output_limit_failure() {
        let events = feed(&[
            (0, pi("agent_start").1),
            (1, pi("auto_retry_start").1),
            (
                2,
                json!({"type":"message_end","message":{"role":"assistant","stopReason":"length"}}),
            ),
            (3, json!({"type":"auto_retry_end","success":true})),
            (4, pi("agent_settled").1),
        ]);
        assert!(
            matches!(
                events.last(),
                Some(CanonicalEvent::TurnEnded {
                    outcome: TurnOutcome::Error { .. },
                    ..
                })
            ),
            "{events:?}"
        );
    }

    #[test]
    fn retry_rounds_jitter_and_omits_blank_reasons_and_zero_counts() {
        let events = feed(&[(
            0,
            json!({"type":"auto_retry_start","attempt":0,"maxAttempts":0,"delayMs":1234.5,"errorMessage":"  "}),
        )]);
        assert!(
            events.contains(&CanonicalEvent::ProviderRetry {
                retry: Some(chasm_model::ProviderRetry {
                    delay_ms: Some(1235),
                    ..Default::default()
                })
            }),
            "{events:?}"
        );
    }

    #[test]
    fn successful_retry_clears_the_failed_message_before_settling() {
        let events = feed(&[
            (0, pi("agent_start").1),
            (
                1,
                json!({"type":"message_end","message":{"role":"assistant","stopReason":"error"}}),
            ),
            (2, pi("auto_retry_start").1),
            (3, json!({"type":"auto_retry_end","success":true})),
            (4, pi("agent_settled").1),
        ]);
        assert!(matches!(
            events.as_slice(),
            [
                ..,
                CanonicalEvent::ProviderRetry { retry: Some(_) },
                CanonicalEvent::ProviderRetry { retry: None },
                CanonicalEvent::TurnEnded {
                    outcome: TurnOutcome::Completed {},
                    ..
                }
            ]
        ));
    }

    #[test]
    fn a_compaction_starts_and_ends_compacted_or_failed() {
        let start = json!({"type": "compaction_start", "reason": "threshold"});
        let compacted = json!({"type": "compaction_end", "reason": "threshold", "aborted": false,
            "willRetry": false, "result": {"tokensBefore": 900, "estimatedTokensAfter": 100}});
        let failed = json!({"type": "compaction_end", "reason": "threshold", "aborted": false,
            "willRetry": false, "errorMessage": "Auto-compaction failed: no"});
        let aborted = json!({"type": "compaction_end", "reason": "manual", "aborted": true,
            "willRetry": false});
        let events = feed(&[
            (0, start.clone()),
            (1, compacted),
            (2, start.clone()),
            (3, failed),
            (4, start),
            (5, aborted),
        ]);
        let compactions: Vec<_> = events
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    CanonicalEvent::Compacting {}
                        | CanonicalEvent::Compacted { .. }
                        | CanonicalEvent::CompactFailed { .. }
                )
            })
            .collect();
        assert_eq!(
            compactions,
            [
                CanonicalEvent::Compacting {},
                CanonicalEvent::Compacted {
                    pre_tokens: Some(900),
                    post_tokens: Some(100)
                },
                CanonicalEvent::Compacting {},
                CanonicalEvent::CompactFailed {
                    message: Some("Auto-compaction failed: no".into())
                },
                CanonicalEvent::Compacting {},
            ]
        );
    }

    #[test]
    fn openai_summary_sections_stay_apart() {
        // Pi passes an OpenAI model's reasoning summary through as
        // thinking, ending each section with a blank line.
        let update = |ev: Value| json!({"type": "message_update", "assistantMessageEvent": ev});
        let delta =
            |d: &str| update(json!({"type": "thinking_delta", "contentIndex": 0, "delta": d}));
        let sections = [
            "**Reviewing alias mapping tests**",
            "\n\n",
            "**Running app",
            " clippy check**",
            "\n\n",
            "**Checking tests**\n\nThe tests cover both cases.",
            "\n\n",
        ];
        let summary = "**Reviewing alias mapping tests**\n\n**Running app clippy check**\n\n\
            **Checking tests**\n\nThe tests cover both cases.";
        let mut lines = vec![
            (0, pi("agent_start").1),
            (
                0,
                update(json!({"type": "thinking_start", "contentIndex": 0})),
            ),
        ];
        lines.extend(sections.iter().map(|d| (1, delta(d))));
        lines.push((
            2,
            update(json!({"type": "thinking_end", "contentIndex": 0, "content": summary})),
        ));
        let events = feed(&lines);
        let streamed: String = (events.iter())
            .filter_map(|e| match e {
                CanonicalEvent::ItemDelta {
                    delta: Delta::Text { text },
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed, format!("{summary}\n\n"));
        let done = events.iter().find_map(|e| match e {
            CanonicalEvent::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::Reasoning { text },
                        ..
                    },
            } => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(done, Some(summary));
    }

    #[test]
    fn a_running_command_reports_its_output_and_exit_code() {
        let ended = json!({"result": {"content": [{"type": "text",
            "text": "a\nb\nc\n\nCommand exited with code 101"}]}, "isError": true});
        let events = feed(&[
            (0, pi("agent_start").1),
            (0, bash_line("tool_execution_start", json!({}))),
            (10, bash_line("tool_execution_update", partial("a\n"))),
            (50, bash_line("tool_execution_update", partial("a\nb\n"))),
            (60, bash_line("tool_execution_update", partial("a\nb\nc"))),
            (61, bash_line("tool_execution_update", partial("a\nb\nc"))),
            (
                200,
                bash_line("tool_execution_update", partial("a\nb\nc\n")),
            ),
            (300, bash_line("tool_execution_end", ended)),
        ]);
        let tails: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::ToolProgress { tail, .. } => Some(tail.as_str()),
                _ => None,
            })
            .collect();
        // A line still being written waits for the interval; ended lines
        // show at once.
        assert_eq!(tails, ["a\n", "a\nb\n", "a\nb\nc\n"]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, CanonicalEvent::WorkObserved {}))
                .count(),
            1
        );
        let result = events.iter().find_map(|e| match e {
            CanonicalEvent::ItemResult { result, .. } => Some(result),
            _ => None,
        });
        let result = result.expect("a result");
        assert_eq!(result.outcome, ToolOutcome::Error);
        assert_eq!(result.exit_code, Some(101));
    }

    #[test]
    fn cumulative_output_can_grow_without_changing_the_tail() {
        let output = "x".repeat(chasm_model::TAIL_MAX);
        let longer = format!("x{output}");
        let events = feed(&[
            (0, pi("agent_start").1),
            (0, bash_line("tool_execution_start", json!({}))),
            (10, bash_line("tool_execution_update", partial(&output))),
            (20, bash_line("tool_execution_update", partial(&longer))),
            (30, bash_line("tool_execution_update", partial(&longer))),
        ]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, CanonicalEvent::WorkObserved {}))
                .count(),
            1
        );
    }

    #[test]
    fn a_command_cut_short_by_the_turn_keeps_what_it_printed() {
        let events = feed(&[
            (0, pi("agent_start").1),
            (0, bash_line("tool_execution_start", json!({}))),
            (10, bash_line("tool_execution_update", partial("a\n"))),
            (20, bash_line("tool_execution_update", partial("a\nb\n"))),
            (30, json!({"type": "agent_settled", "aborted": true})),
        ]);
        let result = events.iter().find_map(|e| match e {
            CanonicalEvent::ItemResult { result, .. } => Some(result),
            _ => None,
        });
        let result = result.expect("a result");
        assert_eq!(result.outcome, ToolOutcome::Interrupted);
        assert_eq!(result.preview, "a\nb\n");
    }

    #[test]
    fn a_steer_that_misses_the_run_is_a_turn_of_its_own() {
        let t = |n| TurnId { run: RunSeq(1), n };
        let done = TurnOutcome::Completed {};
        let (started, ended) = turns(&[
            prompt("a"),
            answer("a", "started"),
            pi("agent_start"),
            prompt("b"),
            pi("agent_settled"),
            answer("b", "started"),
            pi("agent_start"),
            pi("agent_settled"),
        ]);
        assert_eq!(started, [t(1), t(2)]);
        assert_eq!(ended, [(t(1), done.clone()), (t(2), done.clone())]);

        // A steer Pi took into the run ends with it.
        let (started, ended) = turns(&[
            prompt("a"),
            answer("a", "started"),
            pi("agent_start"),
            prompt("b"),
            answer("b", "queued"),
            pi("agent_settled"),
        ]);
        assert_eq!(started, [t(1), t(2)]);
        assert_eq!(ended, [(t(1), done.clone()), (t(2), done.clone())]);

        // One an extension's command took ends then.
        let (_, ended) = turns(&[
            prompt("a"),
            answer("a", "started"),
            pi("agent_start"),
            prompt("b"),
            pi("agent_settled"),
            answer("b", "handled"),
        ]);
        assert_eq!(ended, [(t(1), done.clone()), (t(2), done)]);
    }

    #[test]
    fn a_refused_steer_ends_alone_and_the_run_goes_on() {
        let t = |n| TurnId { run: RunSeq(1), n };
        let refused = (
            false,
            json!({"id": "b", "type": "response", "command": "prompt", "success": false, "error": "no"}),
        );
        let (started, ended) = turns(&[
            prompt("a"),
            answer("a", "started"),
            pi("agent_start"),
            prompt("b"),
            refused,
            pi("agent_settled"),
        ]);
        assert_eq!(started, [t(1), t(2)]);
        assert_eq!(
            ended,
            [
                (
                    t(2),
                    TurnOutcome::Error {
                        message: "no".into()
                    }
                ),
                (t(1), TurnOutcome::Completed {}),
            ]
        );
    }

    #[test]
    fn a_steer_refused_before_the_run_starts_leaves_the_first_prompt() {
        let t = |n| TurnId { run: RunSeq(1), n };
        let refused = (
            false,
            json!({"id": "b", "type": "response", "command": "prompt", "success": false, "error": "no"}),
        );
        let (_, ended) = turns(&[
            prompt("a"),
            prompt("b"),
            refused,
            answer("a", "started"),
            pi("agent_start"),
            pi("agent_settled"),
        ]);
        assert_eq!(
            ended,
            [
                (
                    t(2),
                    TurnOutcome::Error {
                        message: "no".into()
                    }
                ),
                (t(1), TurnOutcome::Completed {}),
            ]
        );
    }

    #[test]
    fn a_dialog_waits_past_the_run_until_answered_or_given_up() {
        let mut mapper = PiMapper::new(RunSeq(1));
        let mut feed = |ms: i64, msg: Value| {
            let line = format!("{msg}\n");
            let ev = RunEvidence::Out {
                offset: ms as u64,
                line: line.as_bytes(),
                at_ms: ms,
            };
            mapper
                .evidence(ev)
                .into_iter()
                .filter_map(|event| match event {
                    CanonicalEvent::RequestResolved { id, how } => Some((id.provider, how)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let ask = |id: &str, timeout: Option<u64>| {
            json!({"type": "extension_ui_request", "id": id, "method": "confirm",
                "title": "Sure?", "timeout": timeout})
        };
        assert!(feed(1, ask("a", None)).is_empty());
        assert!(feed(2, ask("b", Some(100))).is_empty());
        let settled = json!({"type": "agent_settled", "aborted": false});
        assert!(feed(3, settled).is_empty());
        assert!(feed(50, json!({"type": "queue_update"})).is_empty());
        assert_eq!(
            feed(102, json!({"type": "queue_update"})),
            [("confirm:b".to_owned(), Resolution::Cancelled {})]
        );
    }

    #[test]
    fn an_abort_after_the_run_finished_changes_nothing() {
        let (_, ended) = turns(&[
            prompt("a"),
            answer("a", "started"),
            pi("agent_start"),
            (true, json!({"id": "x", "type": "abort"})),
            pi("agent_settled"),
        ]);
        assert_eq!(ended[0].1, TurnOutcome::Completed {});
    }

    /// Feeds `steps` as [`turns`] does, and gives the replies, notes
    /// (`note`-prefixed) and notices (`!`-prefixed) shown, the dialogs
    /// closed, and `answered` where Pi answered a prompt itself.
    fn shown(steps: &[(bool, Value)]) -> Vec<String> {
        let mut mapper = PiMapper::new(RunSeq(1));
        let mut shown = Vec::new();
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
            for event in mapper.evidence(ev) {
                match event {
                    CanonicalEvent::Noted {
                        notice: Notice::Note { text, .. },
                    } => shown.push(format!("note {text}")),
                    CanonicalEvent::ItemCompleted {
                        item:
                            Item {
                                body: ItemBody::AssistantText { text, .. },
                                ..
                            },
                    } => shown.push(text),
                    CanonicalEvent::AgentError { message } => shown.push(format!("!{message}")),
                    CanonicalEvent::AnsweredLocally { .. } => shown.push("answered".to_owned()),
                    CanonicalEvent::RequestResolved { id, how } => {
                        shown.push(format!("closed {} {how:?}", id.provider));
                    }
                    _ => {}
                }
            }
        }
        shown
    }

    fn command(id: &str, message: &str) -> (bool, Value) {
        (
            true,
            json!({"id": id, "type": "prompt", "message": message}),
        )
    }

    fn notify(message: &str, kind: &str) -> (bool, Value) {
        (
            false,
            json!({"type": "extension_ui_request", "id": "n", "method": "notify",
                "message": message, "notifyType": kind}),
        )
    }

    #[test]
    fn a_commands_info_notices_are_its_reply() {
        // As Pi 1.9.0 answers `/mcp` in RPC mode.
        let status = "browsermcp: connected, 1 tools (codemode)\nfastmail: needs sign-in";
        let steps = [
            notify("startup chatter", "info"),
            command("p", "/mcp"),
            notify(&format!("{status}\n"), "info"),
            answer("p", "handled"),
            notify("later chatter", "info"),
        ];
        assert_eq!(shown(&steps), [status, "answered"]);
        let (_, ended) = turns(&steps);
        assert_eq!(ended[0].1, TurnOutcome::Completed {});
    }

    #[test]
    fn a_command_that_shows_nothing_says_so() {
        assert_eq!(
            shown(&[command("p", "/rewind"), answer("p", "handled")]),
            [
                "note /rewind gave no output. Commands that open Pi's terminal UI don't work in chasm.",
                "answered"
            ]
        );
        // Its warning is its output.
        assert_eq!(
            shown(&[
                command("p", "/llama"),
                notify("/llama is available in interactive mode", "warning"),
                answer("p", "handled"),
            ]),
            ["!/llama is available in interactive mode", "answered"]
        );
        // A prompt template starts a run, which shows for itself.
        let started = [command("p", "/review this"), answer("p", "started")];
        assert!(shown(&started).is_empty());
        // A prompt that isn't a command shows nothing of its own.
        assert_eq!(
            shown(&[prompt("hello"), answer("hello", "handled")]),
            ["answered"]
        );
    }

    #[test]
    fn a_commands_dialogs_close_when_pi_answers_it() {
        // `/mcp login`: Pi waits for a pasted redirect, and gives up on it
        // once the browser's sign-in came through.
        let input = json!({"type": "extension_ui_request", "id": "d", "method": "input",
            "title": "Waiting for sign-in to \"docs\""});
        assert_eq!(
            shown(&[
                command("p", "/mcp login docs"),
                notify(
                    "Sign in to MCP server \"docs\" in your browser:\nhttps://x",
                    "info"
                ),
                (false, input),
                notify("Signed in to MCP server \"docs\" (3 tools).", "info"),
                answer("p", "handled"),
            ]),
            [
                "Sign in to MCP server \"docs\" in your browser:\nhttps://x",
                "Signed in to MCP server \"docs\" (3 tools).",
                "closed input:d Cancelled",
                "answered",
            ]
        );
    }

    #[test]
    fn commands_that_need_pis_terminal_ui_are_not_offered() {
        let list = json!([
            {"name": "mcp", "source": "extension",
                "sourceInfo": {"path": "builtin:mcp", "source": "builtin"}},
            {"name": "llama", "source": "extension",
                "sourceInfo": {"path": "builtin:llama.cpp", "source": "builtin"}},
            {"name": "llama", "source": "extension",
                "sourceInfo": {"path": "/ext/llama.ts", "scope": "user"}},
            {"name": "review", "source": "prompt"},
        ]);
        let names: Vec<_> = command_list(&list)
            .unwrap()
            .into_iter()
            .map(|c| (c.name, c.source))
            .collect();
        assert_eq!(
            names,
            [
                ("mcp".to_owned(), None),
                ("llama".to_owned(), Some(CommandSource::User)),
                ("review".to_owned(), None),
            ]
        );
    }

    #[test]
    fn efforts_are_the_levels_pi_takes_for_the_model() {
        assert!(efforts(&json!({"reasoning": false})).is_empty());
        assert_eq!(
            efforts(&json!({"reasoning": true})),
            ["off", "minimal", "low", "medium", "high"]
        );
        // As Pi 1.8.0 describes deepseek-flash.
        let flash = json!({"reasoning": true, "thinkingLevelMap":
            {"minimal": null, "low": "low", "medium": null, "high": "high", "max": "max"}});
        assert_eq!(efforts(&flash), ["off", "low", "high", "max"]);
    }
}
