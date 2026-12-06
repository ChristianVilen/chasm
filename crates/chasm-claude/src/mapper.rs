//! One run's stream-json stdout as [`CanonicalEvent`]s.

use std::collections::{BTreeMap, HashMap, HashSet};

use chasm_claude_rpc::protocol::{result_aborted, result_error};
use chasm_model::{
    AgentCommand, AlwaysOffer, CanonicalEvent, CommandKind, CommandSource, Delta, Item, ItemBody,
    ItemId, ItemKind, ItemStatus, PermissionRule, PlanSpan, PlanWindow, RateLimitInfo, RawJson,
    Request, RequestId, Resolution, RunEvidence, RunMapper, RunOutcome, RunSeq, ScopeId, SpoolFile,
    SpoolPos, TaskId, TaskKind, TaskState, TaskStatus, ToolOutcome, TurnCause, TurnId, TurnOutcome,
    UsageSnapshot,
};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::tools;

/// The text Claude Code writes as a user message when the user interrupts
/// a turn: `[Request interrupted by user]`, or `... for tool use]` when a
/// tool call was cut off. The turn's result says the same.
const INTERRUPTED: &str = "[Request interrupted by user";

/// The start of the error result Claude Code gives a tool call the user
/// interrupted, for frames without `tool_result_meta`. A tool chasm denied
/// gets chasm's message instead.
const TOOL_INTERRUPTED: &str = "The user doesn't want to proceed with this tool use.";

/// Starts of the user lines Claude Code writes for a slash command's
/// output. The command itself (`<command-name>`) is the prompt.
const COMMAND_OUTPUT: &[&str] = &[
    "<local-command-stdout>",
    "<local-command-stderr>",
    "<local-command-caveat>",
];

/// Decodes one run's stdout, a line at a time, in order. See the crate docs
/// for what each frame becomes.
///
/// The events depend only on the lines and their offsets and times, so
/// decoding a run again from its first line gives the same events and item
/// IDs. State that crosses lines (open turn, block counters, tool calls,
/// tasks, open requests) lives here, so a run is always decoded from its
/// start.
#[derive(Debug)]
pub struct Mapper {
    run: RunSeq,
    started: bool,
    /// The provider session last reported in `RunStarted`.
    session: Option<String>,
    /// The model of the latest init, whose context window `result` usage
    /// reports.
    model: Option<String>,
    /// `total_cost_usd` of the last result: Claude reports the run's total,
    /// usage the turn's share.
    cost: f64,
    turn: Option<TurnId>,
    turns: u32,
    /// A task whose completion was reported while no turn was open: Claude
    /// starts a turn of its own to report it.
    woken_by: Option<TaskId>,
    /// User messages Claude started or echoed: it can echo one twice.
    prompts: HashSet<String>,
    /// User message echoes and final assistant frames seen, by `uuid`.
    finals: HashSet<String>,
    /// Next content block index of each assistant message, counted over its
    /// final frames.
    blocks: HashMap<String, u32>,
    /// The message each scope is streaming, by `parent_tool_use_id`.
    streaming: HashMap<Option<String>, String>,
    /// Items started by stream events, by message ID and block index.
    streamed: HashMap<(String, u64), ItemId>,
    /// Items started and not yet completed, with their first evidence time.
    open: HashMap<ItemId, i64>,
    /// Tool calls by `tool_use_id`, and whether their item takes a result.
    tools: HashMap<String, bool>,
    /// The task each tool call started, by `tool_use_id`.
    tool_tasks: HashMap<String, TaskId>,
    tasks: BTreeMap<TaskId, Task>,
    /// Open blocking requests by provider ID.
    requests: HashMap<String, Asked>,
    /// The efforts chasm's `apply_flag_settings` requests give, by request
    /// ID, until Claude answers them.
    efforts: HashMap<String, Option<String>>,
    /// The permission mode Claude last reported.
    mode: Option<String>,
    /// Main-scope calls of the tools that change the task list, by
    /// `tool_use_id`, until both the call and its result are known: either
    /// can come first.
    todo_calls: HashMap<String, TodoCall>,
    /// The main-scope message whose usage was last reported as the
    /// context's size: Claude repeats it on every block's frame.
    measured: Option<String>,
    /// Each model's context window, as results report them.
    windows: HashMap<String, u64>,
}

#[derive(Debug, Default)]
struct TodoCall {
    /// The tool's name and input.
    call: Option<(String, Value)>,
    /// A successful result's `tool_use_result` and text; `None` inside for
    /// a failed one.
    result: Option<Option<(Value, String)>>,
}

#[derive(Debug)]
struct Task {
    state: TaskState,
    backgrounded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Approval,
    Question,
    Unsupported,
}

/// One line being decoded: where it is and when it was read.
struct At<'a> {
    offset: u64,
    bytes: &'a [u8],
    ms: i64,
}

/// Claude's stdout is nearly all its evidence: chasm's writes come back as
/// echoes on it. Of `In`, only an effort chasm gives is read, as Claude's
/// answer to it doesn't name it.
impl RunMapper for Mapper {
    fn evidence(&mut self, ev: RunEvidence<'_>) -> Vec<CanonicalEvent> {
        match ev {
            RunEvidence::Out {
                offset,
                line,
                at_ms,
            } => self.line(offset, line, at_ms),
            RunEvidence::In { bytes, .. } => {
                self.written(bytes);
                Vec::new()
            }
        }
    }

    fn end(&mut self, outcome: RunOutcome) -> Vec<CanonicalEvent> {
        Mapper::end(self, outcome)
    }
}

impl Mapper {
    /// Notes the effort of an `apply_flag_settings` chasm wrote.
    fn written(&mut self, bytes: &[u8]) {
        for line in bytes.split(|b| *b == b'\n') {
            let Ok(frame) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let request = &frame["request"];
            if frame["type"] == "control_request"
                && request["subtype"] == "apply_flag_settings"
                && let Some(effort) = request["settings"].get("effortLevel")
                && let Some(id) = frame["request_id"].as_str()
            {
                let effort = effort.as_str().map(str::to_owned);
                self.efforts.insert(id.to_owned(), effort);
            }
        }
    }

    /// Reports Claude's permission mode, if it changed.
    fn set_mode(&mut self, mode: &str, out: &mut Vec<CanonicalEvent>) {
        if self.mode.as_deref() != Some(mode) {
            self.mode = Some(mode.to_owned());
            out.push(CanonicalEvent::Mode {
                mode: mode.to_owned(),
            });
        }
    }

    pub fn new(run: RunSeq) -> Self {
        Self {
            run,
            started: false,
            session: None,
            model: None,
            cost: 0.0,
            turn: None,
            turns: 0,
            woken_by: None,
            prompts: HashSet::new(),
            finals: HashSet::new(),
            blocks: HashMap::new(),
            streaming: HashMap::new(),
            streamed: HashMap::new(),
            open: HashMap::new(),
            tools: HashMap::new(),
            tool_tasks: HashMap::new(),
            tasks: BTreeMap::new(),
            requests: HashMap::new(),
            efforts: HashMap::new(),
            mode: None,
            todo_calls: HashMap::new(),
            measured: None,
            windows: HashMap::new(),
        }
    }

    /// Decodes the stdout line at `offset` of `out.bin`, read at `at_ms`
    /// (Unix milliseconds, from `out.idx`). `line` is the whole line as
    /// spooled, with its `\n`, or the unterminated last bytes of a run that
    /// ended mid-write. Blank lines give nothing.
    ///
    /// The first line that isn't blank starts the run, and a frame naming a
    /// new provider session starts it again with that session, which the
    /// reducer takes as an update.
    pub fn line(&mut self, offset: u64, line: &[u8], at_ms: i64) -> Vec<CanonicalEvent> {
        let at = At {
            offset,
            bytes: line,
            ms: at_ms,
        };
        let mut out = Vec::new();
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.iter().all(u8::is_ascii_whitespace) {
            return out;
        }
        match serde_json::from_slice::<Value>(text) {
            Ok(frame) => {
                self.ensure_run(frame["session_id"].as_str(), &mut out);
                if !self.frame(&frame, &at, &mut out) {
                    out.push(CanonicalEvent::Raw {
                        at: self.pos(&at),
                        json: raw_json(text),
                    });
                }
            }
            // A torn last record, or output that isn't stream-json: kept as
            // its text.
            Err(_) => {
                self.ensure_run(None, &mut out);
                let text = String::from_utf8_lossy(text);
                out.push(CanonicalEvent::Raw {
                    at: self.pos(&at),
                    json: RawJson(serde_json::value::to_raw_value(&text).expect("a string")),
                });
            }
        }
        out
    }

    /// The run ended as `outcome`, after its last line. What it left open
    /// (a turn, tool calls without a result, running tasks) is the
    /// reducer's to close.
    pub fn end(&mut self, outcome: RunOutcome) -> Vec<CanonicalEvent> {
        let mut out = Vec::new();
        self.ensure_run(None, &mut out);
        out.push(CanonicalEvent::RunEnded { outcome });
        out
    }

    /// Maps one frame. Returns `false` for a frame it doesn't know, or
    /// knows only in part, which the caller keeps as
    /// [`CanonicalEvent::Raw`].
    fn frame(&mut self, frame: &Value, at: &At, out: &mut Vec<CanonicalEvent>) -> bool {
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        match frame["type"].as_str().unwrap_or_default() {
            "system" => self.system(frame, subtype, out),
            "user" => self.user(frame, at, out),
            "assistant" => self.assistant(frame, at, out),
            "stream_event" => self.stream_event(frame, at, out),
            "result" => {
                self.result(frame, out);
                true
            }
            "control_request" => {
                self.control_request(frame, at, out);
                true
            }
            "control_cancel_request" => {
                let id = frame["request_id"].as_str().unwrap_or_default();
                self.resolve(id, Resolution::Cancelled {}, out);
                true
            }
            "control_response" => {
                self.control_response(&frame["response"], out);
                true
            }
            "rate_limit_event" => {
                let info = &frame["rate_limit_info"];
                let Some(status) = info["status"].as_str() else {
                    return false;
                };
                out.push(CanonicalEvent::RateLimit {
                    limit: RateLimitInfo {
                        status: status.to_owned(),
                        resets_at_ms: info["resetsAt"].as_i64().and_then(|s| s.checked_mul(1000)),
                        windows: plan_windows(info),
                    },
                });
                true
            }
            // Claude took a user message off its queue: the prompt's turn
            // starts here, before the echo, which can come late (`/compact`
            // echoes after compacting).
            "command_lifecycle" => {
                if frame["state"] == "started"
                    && let Some(uuid) = frame["command_uuid"].as_str()
                    && self.turn.is_none()
                    && self.prompts.insert(uuid.to_owned())
                {
                    self.start_prompt_turn(uuid, out);
                }
                true
            }
            // A running tool's heartbeat.
            "tool_progress" | "keep_alive" => true,
            _ => false,
        }
    }

    fn system(&mut self, frame: &Value, subtype: &str, out: &mut Vec<CanonicalEvent>) -> bool {
        match subtype {
            // Sent again at the start of every turn, with the model and
            // permission mode in use.
            "init" => {
                if let Some(model) = frame["model"].as_str() {
                    self.set_model(model, out);
                }
                if let Some(mode) = frame["permissionMode"].as_str() {
                    self.set_mode(mode, out);
                }
            }
            // Sent when the permission mode changes, as approving a plan
            // does.
            "status" => {
                if let Some(mode) = frame["permissionMode"].as_str() {
                    self.set_mode(mode, out);
                }
            }
            "compact_boundary" => {
                let meta = &frame["compact_metadata"];
                out.push(CanonicalEvent::Compacted {
                    pre_tokens: meta["pre_tokens"].as_u64(),
                    post_tokens: meta["post_tokens"].as_u64(),
                });
            }
            "task_started" => self.task_started(frame, out),
            "task_updated" => {
                let patch = &frame["patch"];
                if let Some(task) = frame["task_id"]
                    .as_str()
                    .and_then(|id| self.tasks.get_mut(&TaskId(id.to_owned())))
                    && let Some(backgrounded) = patch["is_backgrounded"].as_bool()
                {
                    task.backgrounded = backgrounded;
                }
                self.task_status(frame, patch["status"].as_str(), out);
            }
            "task_notification" => {
                let status = frame["status"].as_str();
                self.task_status(frame, status, out);
                // Claude reports what finished on its own; a stopped task
                // was stopped by the host, which already knows.
                if self.turn.is_none()
                    && matches!(status, Some("completed" | "failed"))
                    && let Some(id) = frame["task_id"].as_str()
                {
                    self.woken_by = Some(TaskId(id.to_owned()));
                }
            }
            // Progress and the background task list repeat what the task
            // frames say; the rest is transient state.
            "task_progress"
            | "background_tasks_changed"
            | "thinking_tokens"
            | "session_state_changed"
            | "hook_started"
            | "hook_progress"
            | "hook_response" => {}
            _ => return false,
        }
        true
    }

    fn user(&mut self, frame: &Value, at: &At, out: &mut Vec<CanonicalEvent>) -> bool {
        let content = &frame["message"]["content"];
        let results: Vec<&Value> = content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .collect();
        if !results.is_empty() {
            for block in results {
                self.tool_result(frame, block, at, out);
            }
            return true;
        }
        let text = tools::content_text(content);
        if frame["parent_tool_use_id"].is_string() {
            // A subagent's prompt, which its subagent item already holds.
            return true;
        }
        if COMMAND_OUTPUT.iter().any(|start| text.starts_with(start))
            || frame["isSynthetic"] == true
            || frame["isCompactSummary"] == true
            || frame["isMeta"] == true
        {
            return true;
        }
        if frame["isReplay"] == true {
            return self.prompt(frame, &text, at, out);
        }
        // The turn's result reports the interrupt.
        if text.starts_with(INTERRUPTED) {
            return true;
        }
        false
    }

    /// The echo of a user message: the prompt of the running turn or one
    /// sent into it, or a prompt whose start Claude didn't report.
    fn prompt(
        &mut self,
        frame: &Value,
        text: &str,
        at: &At,
        out: &mut Vec<CanonicalEvent>,
    ) -> bool {
        let Some(uuid) = frame["uuid"].as_str() else {
            return false;
        };
        // Echoed again.
        if !self.finals.insert(uuid.to_owned()) {
            return true;
        }
        if self.prompts.insert(uuid.to_owned()) && self.turn.is_none() {
            self.start_prompt_turn(uuid, out);
        }
        let id = ItemId::user(uuid);
        let body = ItemBody::UserMessage {
            attachments: Vec::new(),
            text: command_prompt(text).unwrap_or_else(|| text.to_owned()),
            action: None,
            from: None,
        };
        let item = self.item(id, ScopeId::Main {}, None, body, ItemStatus::Complete, at);
        out.push(CanonicalEvent::ItemCompleted { item });
        true
    }

    fn assistant(&mut self, frame: &Value, at: &At, out: &mut Vec<CanonicalEvent>) -> bool {
        let message = &frame["message"];
        let (Some(blocks), Some(message_id)) =
            (message["content"].as_array(), message["id"].as_str())
        else {
            return false;
        };
        let uuid = frame["uuid"].as_str();
        if let Some(uuid) = uuid
            && !self.finals.insert(uuid.to_owned())
        {
            return true;
        }
        let (scope, parent) = self.scope(frame);
        if parent.is_none() {
            self.ensure_turn(out);
            self.measure(message, message_id, out);
        }
        // An interrupt cut the message short; this is what it got to.
        let status = if frame["aborted"] == true {
            ItemStatus::Interrupted
        } else {
            ItemStatus::Complete
        };
        let mut known = true;
        for block in blocks {
            let next = self.blocks.entry(message_id.to_owned()).or_default();
            let index = *next;
            *next += 1;
            let text = |key| block[key].as_str().unwrap_or_default().to_owned();
            let (id, body) = match block["type"].as_str() {
                Some("text") => (
                    ItemId::message_block(self.run, message_id, index),
                    ItemBody::AssistantText {
                        text: text("text"),
                        // A subagent's text is on a side chain, not the session's.
                        resume_at: uuid.filter(|_| parent.is_none()).map(str::to_owned),
                    },
                ),
                Some("thinking") => (
                    ItemId::message_block(self.run, message_id, index),
                    ItemBody::Reasoning {
                        text: text("thinking"),
                    },
                ),
                Some("redacted_thinking") => (
                    ItemId::message_block(self.run, message_id, index),
                    ItemBody::Reasoning {
                        text: String::new(),
                    },
                ),
                Some("tool_use") if let Some(tool_id) = block["id"].as_str() => {
                    let name = block["name"].as_str().unwrap_or_default();
                    let body = tools::body(name, &block["input"]);
                    self.tools.insert(tool_id.to_owned(), accepts_result(&body));
                    if parent.is_none() && tools::changes_todos(name) {
                        let call = self.todo_calls.entry(tool_id.to_owned()).or_default();
                        call.call = Some((name.to_owned(), block["input"].clone()));
                        self.apply_todo_call(tool_id, out);
                    }
                    (ItemId::tool(self.run, tool_id), body)
                }
                // Kept raw with the whole frame.
                _ => {
                    known = false;
                    continue;
                }
            };
            let item = self.item(id, scope.clone(), parent.clone(), body, status, at);
            out.push(CanonicalEvent::ItemCompleted { item });
        }
        known
    }

    fn stream_event(&mut self, frame: &Value, at: &At, out: &mut Vec<CanonicalEvent>) -> bool {
        let event = &frame["event"];
        let key = frame["parent_tool_use_id"].as_str().map(str::to_owned);
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                let Some(id) = event["message"]["id"].as_str() else {
                    return false;
                };
                // The call's input is known from its start.
                if key.is_none() {
                    self.measure(&event["message"], id, out);
                }
                self.streaming.insert(key, id.to_owned());
                true
            }
            "content_block_start" => {
                let (Some(message), Some(index)) =
                    (self.streaming.get(&key).cloned(), event["index"].as_u64())
                else {
                    return false;
                };
                let block = &event["content_block"];
                let (id, kind) = match block["type"].as_str() {
                    Some("text") => (
                        ItemId::message_block(self.run, &message, index as u32),
                        ItemKind::AssistantText {},
                    ),
                    Some("thinking" | "redacted_thinking") => (
                        ItemId::message_block(self.run, &message, index as u32),
                        ItemKind::Reasoning {},
                    ),
                    Some("tool_use") if let Some(tool_id) = block["id"].as_str() => {
                        let name = block["name"].as_str().unwrap_or_default();
                        if key.is_none() && tools::changes_todos(name) {
                            self.todo_calls.entry(tool_id.to_owned()).or_default();
                        }
                        let kind = tools::kind(name);
                        // Its result can come before its final frame.
                        let takes_result =
                            matches!(kind, ItemKind::ToolCall { .. } | ItemKind::Subagent {});
                        self.tools.insert(tool_id.to_owned(), takes_result);
                        (ItemId::tool(self.run, tool_id), kind)
                    }
                    // Its final frame says what it is.
                    _ => return true,
                };
                let (scope, parent) = self.scope(frame);
                if parent.is_none() {
                    self.ensure_turn(out);
                }
                self.open.entry(id.clone()).or_insert(at.ms);
                self.streamed.insert((message, index), id.clone());
                out.push(CanonicalEvent::ItemStarted {
                    id: id.clone(),
                    kind,
                    scope,
                    parent,
                });
                for key in ["text", "thinking"] {
                    if let Some(text) = block[key].as_str().filter(|t| !t.is_empty()) {
                        out.push(CanonicalEvent::ItemDelta {
                            id: id.clone(),
                            delta: Delta::Text {
                                text: text.to_owned(),
                            },
                        });
                    }
                }
                true
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let delta = match delta["type"].as_str() {
                    Some("text_delta") => delta["text"].as_str().map(|text| Delta::Text {
                        text: text.to_owned(),
                    }),
                    Some("thinking_delta") => delta["thinking"].as_str().map(|text| Delta::Text {
                        text: text.to_owned(),
                    }),
                    Some("input_json_delta") => {
                        delta["partial_json"]
                            .as_str()
                            .map(|partial_json| Delta::ToolInput {
                                partial_json: partial_json.to_owned(),
                            })
                    }
                    // The thinking block's signature, and citations, which
                    // the final frame carries.
                    Some("signature_delta" | "citations_delta") => return true,
                    _ => return false,
                };
                let Some(delta) = delta else {
                    return false;
                };
                let item = self
                    .streaming
                    .get(&key)
                    .zip(event["index"].as_u64())
                    .and_then(|(message, index)| self.streamed.get(&(message.clone(), index)));
                let empty = matches!(&delta,
                    Delta::Text { text } | Delta::ToolInput { partial_json: text } if text.is_empty());
                // A block whose start chasm doesn't stream has no item.
                if let Some(id) = item
                    && !empty
                {
                    out.push(CanonicalEvent::ItemDelta {
                        id: id.clone(),
                        delta,
                    });
                }
                true
            }
            "message_stop" => {
                if let Some(message) = self.streaming.remove(&key) {
                    self.streamed.retain(|(m, _), _| *m != message);
                }
                true
            }
            "content_block_stop" | "message_delta" => true,
            _ => false,
        }
    }

    fn result(&mut self, frame: &Value, out: &mut Vec<CanonicalEvent>) {
        let usage = &frame["usage"];
        let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
        let total_cost = frame["total_cost_usd"].as_f64();
        let cost = total_cost.map(|total| total - self.cost);
        if let Some(total) = total_cost {
            self.cost = total;
        }
        let counts = [
            tokens("input_tokens"),
            tokens("output_tokens"),
            tokens("cache_read_input_tokens"),
            tokens("cache_creation_input_tokens"),
        ];
        if let Some(models) = frame["modelUsage"].as_object() {
            for (model, usage) in models {
                if let Some(window) = usage["contextWindow"].as_u64().filter(|w| *w > 0) {
                    self.windows.insert(model.clone(), window);
                }
            }
        }
        let window = self.model.as_deref().and_then(|m| self.window(m));
        if let Some(window) = window {
            out.push(CanonicalEvent::Context {
                model: None,
                tokens: None,
                window: Some(window),
            });
        }
        // A turn that made no model call, such as `/compact`, reports none:
        // the last turn's usage still describes the context.
        if counts.iter().any(|&n| n > 0) {
            out.push(CanonicalEvent::Usage {
                usage: UsageSnapshot {
                    input_tokens: counts[0],
                    output_tokens: counts[1],
                    cache_read_tokens: counts[2],
                    cache_creation_tokens: counts[3],
                    context_window: window,
                    cost_usd: cost,
                },
            });
        }
        let outcome = if result_aborted(frame) {
            TurnOutcome::Interrupted {}
        } else if let Some(message) = result_error(frame) {
            TurnOutcome::Error { message }
        } else {
            TurnOutcome::Completed {}
        };
        // A run that failed or was interrupted before any output, such as a
        // resume of a missing session, still reports it in a turn.
        if !matches!(outcome, TurnOutcome::Completed {}) {
            self.ensure_turn(out);
        }
        self.woken_by = None;
        if let Some(turn) = self.turn.take() {
            out.push(CanonicalEvent::TurnEnded { turn, outcome });
        }
    }

    fn control_request(&mut self, frame: &Value, at: &At, out: &mut Vec<CanonicalEvent>) {
        let request = &frame["request"];
        let subtype = request["subtype"].as_str().unwrap_or_default();
        let Some(provider) = frame["request_id"].as_str() else {
            out.push(CanonicalEvent::Raw {
                at: self.pos(at),
                json: raw_json(at.bytes),
            });
            return;
        };
        let tool = request["tool_name"].as_str().unwrap_or_default();
        let input = &request["input"];
        let (asked, req) = match subtype {
            "can_use_tool"
                if tool == "AskUserQuestion"
                    && let Some(questions) = tools::questions(input) =>
            {
                (Asked::Question, Request::Question { questions })
            }
            "can_use_tool" if tool != "AskUserQuestion" => (
                Asked::Approval,
                Request::Approval {
                    tool: tool.to_owned(),
                    input: input.clone(),
                    item: request["tool_use_id"]
                        .as_str()
                        .map(|id| ItemId::tool(self.run, id)),
                    always: Some(allow_rules(&request["permission_suggestions"]))
                        .filter(|rules| !rules.is_empty())
                        .map(|rules| AlwaysOffer::Rules { rules }),
                    options: None,
                },
            ),
            _ => (
                Asked::Unsupported,
                Request::Unsupported {
                    subtype: subtype.to_owned(),
                    raw: raw_json(at.bytes),
                },
            ),
        };
        self.requests.insert(provider.to_owned(), asked);
        out.push(CanonicalEvent::RequestOpened {
            id: self.request_id(provider),
            req,
        });
    }

    /// Claude echoes the answer chasm wrote to one of its requests. Other
    /// responses answer chasm's own requests and say nothing new.
    fn control_response(&mut self, response: &Value, out: &mut Vec<CanonicalEvent>) {
        let id = response["request_id"].as_str().unwrap_or_default();
        let Some(&asked) = self.requests.get(id) else {
            // chasm's own requests are named `chasm-…`: a context probe, an
            // `initialize` asking for commands, a `set_model`, answered
            // with the model it resolved to, a `set_permission_mode`,
            // answered with the mode, or an `apply_flag_settings` giving
            // an effort, answered with nothing.
            let effort = self.efforts.remove(id);
            if id.starts_with("chasm-") && response["subtype"] == "success" {
                let answer = &response["response"];
                if let Some(effort) = effort {
                    out.push(CanonicalEvent::Effort { effort });
                } else if let Some(mode) = answer["mode"].as_str() {
                    self.set_mode(mode, out);
                } else if let Some(split) = context_split(answer) {
                    out.push(split);
                } else if let Some(commands) = commands(answer) {
                    out.push(CanonicalEvent::Commands { commands });
                } else if let Some(model) = answer["model"].as_str().filter(|m| !m.is_empty()) {
                    out.push(CanonicalEvent::ModelSwitched {
                        model: model.to_owned(),
                    });
                    self.set_model(model, out);
                }
            }
            return;
        };
        let answer = &response["response"];
        let message = |key: &str, v: &Value| v[key].as_str().map(str::to_owned);
        let how = if response["subtype"] == "error" {
            Resolution::Denied {
                action: None,
                message: message("error", response),
            }
        } else {
            match answer["behavior"].as_str() {
                Some("allow") if asked == Asked::Question => Resolution::Answered { action: None },
                Some("allow") => Resolution::Approved { action: None },
                Some("deny") => Resolution::Denied {
                    action: None,
                    message: message("message", answer),
                },
                _ => return,
            }
        };
        self.resolve(id, how, out);
    }

    fn resolve(&mut self, provider: &str, how: Resolution, out: &mut Vec<CanonicalEvent>) {
        if self.requests.remove(provider).is_some() {
            out.push(CanonicalEvent::RequestResolved {
                id: self.request_id(provider),
                how,
            });
        }
    }

    fn tool_result(
        &mut self,
        frame: &Value,
        block: &Value,
        at: &At,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(tool_id) = block["tool_use_id"].as_str() else {
            return;
        };
        // The frame's `tool_use_result` is its one result's.
        let single = frame["message"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.len() == 1);
        let applied = if single {
            &frame["tool_use_result"]
        } else {
            &Value::Null
        };
        if frame["parent_tool_use_id"].is_null()
            && let Some(call) = self.todo_calls.get_mut(tool_id)
        {
            let (result, _) = tools::result(block);
            call.result = Some(
                (result.outcome == ToolOutcome::Success).then(|| (applied.clone(), result.preview)),
            );
            self.apply_todo_call(tool_id, out);
        }
        // Todo lists and plans have no result to show, and a call from
        // before this run, such as one a crash cut off, has no item here.
        if self.tools.get(tool_id) != Some(&true) {
            return;
        }
        if frame["parent_tool_use_id"].is_null() {
            self.ensure_turn(out);
        }
        let (mut result, cut) = tools::result(block);
        let kind = frame["tool_result_meta"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|meta| meta["id"] == tool_id)
            .and_then(|meta| meta["non_execution_kind"].as_str());
        let interrupted = match kind {
            Some(kind) => kind == "user-rejected",
            None => result.preview.starts_with(TOOL_INTERRUPTED),
        };
        if result.outcome == ToolOutcome::Error && interrupted {
            result.outcome = ToolOutcome::Interrupted;
        }
        if cut {
            result.full = Some(self.pos(at));
        }
        if result.outcome == ToolOutcome::Success {
            result.patch = tools::patch(applied);
        }
        // A foreground task ends with its call.
        if let Some(task) = self
            .tool_tasks
            .get(tool_id)
            .and_then(|id| self.tasks.get_mut(id))
            && !task.backgrounded
            && task.state.status == TaskStatus::Running
        {
            task.state.status = match result.outcome {
                ToolOutcome::Success => TaskStatus::Completed,
                ToolOutcome::Error => TaskStatus::Failed,
                ToolOutcome::Interrupted => TaskStatus::Stopped,
            };
            out.push(CanonicalEvent::TaskUpdated {
                task: task.state.clone(),
            });
        }
        out.push(CanonicalEvent::ItemResult {
            id: ItemId::tool(self.run, tool_id),
            result,
        });
    }

    /// Reports a main-scope message's input as the context's size: what
    /// the model was given, cached or not, which is where the next call
    /// starts.
    fn measure(&mut self, message: &Value, id: &str, out: &mut Vec<CanonicalEvent>) {
        if self.measured.as_deref() == Some(id) {
            return;
        }
        if let Some(model) = message["model"].as_str() {
            self.set_model(model, out);
        }
        let usage = &message["usage"];
        let tokens: u64 = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .filter_map(|key| usage[key].as_u64())
        .sum();
        // A synthetic message, such as the reply to an interrupt, made no
        // call.
        if tokens == 0 {
            return;
        }
        self.measured = Some(id.to_owned());
        out.push(CanonicalEvent::Context {
            model: None,
            tokens: Some(tokens),
            window: None,
        });
    }

    /// Reports a change of the model that makes the main agent's calls,
    /// with its window if a result has reported it. `system/init` names
    /// the configured model; a call can use another, as plan mode does.
    fn set_model(&mut self, model: &str, out: &mut Vec<CanonicalEvent>) {
        if self.model.as_deref() == Some(model) {
            return;
        }
        self.model = Some(model.to_owned());
        out.push(CanonicalEvent::Context {
            model: Some(model.to_owned()),
            tokens: None,
            window: self.window(model),
        });
    }

    /// `model`'s context window, also known by its ID without a window
    /// tag such as `[1m]`.
    fn window(&self, model: &str) -> Option<u64> {
        let base = model.split_once('[').map_or(model, |(base, _)| base);
        self.windows
            .get(model)
            .or_else(|| self.windows.get(base))
            .copied()
    }

    /// Reports what a task list call did once its call and result are both
    /// known.
    fn apply_todo_call(&mut self, tool_id: &str, out: &mut Vec<CanonicalEvent>) {
        let Some(TodoCall {
            call: Some(_),
            result: Some(_),
        }) = self.todo_calls.get(tool_id)
        else {
            return;
        };
        let TodoCall { call, result } = self.todo_calls.remove(tool_id).unwrap();
        let ((name, input), Some((applied, text))) = (call.unwrap(), result.unwrap()) else {
            return;
        };
        if let Some(op) = tools::todo_op(&name, &input, &applied, &text) {
            out.push(CanonicalEvent::Todos { op });
        }
    }

    fn task_started(&mut self, frame: &Value, out: &mut Vec<CanonicalEvent>) {
        let Some(id) = frame["task_id"].as_str().map(|id| TaskId(id.to_owned())) else {
            return;
        };
        let tool_id = frame["tool_use_id"].as_str();
        let state = TaskState {
            id: id.clone(),
            kind: match frame["task_type"].as_str() {
                Some("local_bash") => TaskKind::Bash,
                Some("local_agent" | "remote_agent") => TaskKind::Subagent,
                _ => TaskKind::Other,
            },
            description: frame["description"].as_str().unwrap_or_default().to_owned(),
            status: TaskStatus::Running,
            item: tool_id.map(|id| ItemId::tool(self.run, id)),
        };
        self.tasks.insert(
            id.clone(),
            Task {
                state: state.clone(),
                backgrounded: frame["is_backgrounded"] == true,
            },
        );
        // The reducer links the subagent item to its task.
        out.push(CanonicalEvent::TaskUpdated { task: state });
        if let Some(tool_id) = tool_id {
            self.tool_tasks.insert(tool_id.to_owned(), id);
        }
    }

    fn task_status(&mut self, frame: &Value, status: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        let Some(id) = frame["task_id"].as_str() else {
            return;
        };
        let status = match status {
            Some("running" | "pending") => TaskStatus::Running,
            Some("completed") => TaskStatus::Completed,
            Some("failed") => TaskStatus::Failed,
            Some("killed" | "stopped" | "cancelled") => TaskStatus::Stopped,
            _ => return,
        };
        let Some(task) = self.tasks.get_mut(&TaskId(id.to_owned())) else {
            return;
        };
        if task.state.status != status {
            task.state.status = status;
            out.push(CanonicalEvent::TaskUpdated {
                task: task.state.clone(),
            });
        }
    }

    /// Emits `RunStarted` before the run's first event, and again when a
    /// frame names a provider session the run hasn't reported.
    fn ensure_run(&mut self, session: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        let session = session.filter(|s| !s.is_empty() && self.session.as_deref() != Some(*s));
        if self.started && session.is_none() {
            return;
        }
        self.started = true;
        if let Some(session) = session {
            self.session = Some(session.to_owned());
        }
        out.push(CanonicalEvent::RunStarted {
            run: self.run,
            provider_session: session.map(str::to_owned),
            resumed_from: None,
        });
    }

    /// Starts a turn for main-scope output that arrives with none open:
    /// Claude woke up for a finished background task, or continued after a
    /// resume.
    fn ensure_turn(&mut self, out: &mut Vec<CanonicalEvent>) {
        if self.turn.is_none() {
            let cause = match self.woken_by.take() {
                Some(task) => TurnCause::Task { task },
                None => TurnCause::Resume {},
            };
            self.start_turn(cause, out);
        }
    }

    /// Starts the turn of the user message `uuid`.
    fn start_prompt_turn(&mut self, uuid: &str, out: &mut Vec<CanonicalEvent>) {
        self.woken_by = None;
        let cause = TurnCause::Prompt {
            action: None,
            message: Some(uuid.to_owned()),
        };
        self.start_turn(cause, out);
    }

    fn start_turn(&mut self, cause: TurnCause, out: &mut Vec<CanonicalEvent>) {
        self.turns += 1;
        let turn = TurnId {
            run: self.run,
            n: self.turns,
        };
        self.turn = Some(turn);
        out.push(CanonicalEvent::TurnStarted { turn, cause });
    }

    /// Item `id` in its final form. Its time is that of its first evidence:
    /// its stream start, or this line.
    fn item(
        &mut self,
        id: ItemId,
        scope: ScopeId,
        parent: Option<ItemId>,
        body: ItemBody,
        status: ItemStatus,
        at: &At,
    ) -> Item {
        let at_ms = self.open.remove(&id).unwrap_or(at.ms);
        Item {
            id,
            scope,
            parent,
            turn: self.turn,
            status,
            at_ms,
            body,
        }
    }

    /// The scope and parent of a frame's items: a subagent's own, under its
    /// tool call, when the frame has a `parent_tool_use_id`.
    fn scope(&self, frame: &Value) -> (ScopeId, Option<ItemId>) {
        let Some(parent) = frame["parent_tool_use_id"].as_str() else {
            return (ScopeId::Main {}, None);
        };
        let task = frame["agent_id"]
            .as_str()
            .map(|id| TaskId(id.to_owned()))
            .or_else(|| self.tool_tasks.get(parent).cloned())
            .unwrap_or_else(|| TaskId(parent.to_owned()));
        (
            ScopeId::Agent { task },
            Some(ItemId::tool(self.run, parent)),
        )
    }

    fn request_id(&self, provider: &str) -> RequestId {
        RequestId {
            run: self.run,
            provider: provider.to_owned(),
        }
    }

    fn pos(&self, at: &At) -> SpoolPos {
        SpoolPos {
            run: self.run,
            file: SpoolFile::Out,
            offset: at.offset,
            len: at.bytes.len() as u64,
        }
    }
}

/// Whether an item takes a tool result: todo lists and plans don't.
fn accepts_result(body: &ItemBody) -> bool {
    matches!(body, ItemBody::ToolCall { .. } | ItemBody::Subagent { .. })
}

/// A slash command's prompt as typed, from the `<command-name>` and
/// `<command-args>` tags Claude Code echoes it as.
fn command_prompt(text: &str) -> Option<String> {
    if !text.trim_start().starts_with("<command-name>") {
        return None;
    }
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let start = text.find(&open)? + open.len();
        let end = start + text[start..].find(&format!("</{name}>"))?;
        Some(text[start..end].trim())
    };
    let name = tag("command-name")?;
    Some(match tag("command-args").filter(|args| !args.is_empty()) {
        Some(args) => format!("{name} {args}"),
        None => name.to_owned(),
    })
}

/// The exact text of a JSON line, without its line ending.
fn raw_json(line: &[u8]) -> RawJson {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let text = String::from_utf8(line.to_vec()).expect("serde_json parsed it, so it is UTF-8");
    RawJson(RawValue::from_string(text).expect("serde_json parsed it"))
}

/// The allow rules among a `can_use_tool` request's suggested permission
/// updates. Its other suggestions, such as a mode or a directory, aren't
/// rules for calls like this one. A rule that doesn't read as one voids
/// them all: granting a part, or a tool without its constraint, would
/// allow something other than what was offered.
fn allow_rules(suggestions: &Value) -> Vec<PermissionRule> {
    let Some(suggestions) = suggestions.as_array() else {
        return Vec::new();
    };
    suggestions
        .iter()
        .filter(|s| s["type"] == "addRules" && s["behavior"] == "allow")
        .map(|s| s["rules"].as_array().ok_or(()))
        .flat_map(|rules| match rules {
            Ok(rules) => rules.iter().map(allow_rule).collect::<Vec<_>>(),
            Err(()) => vec![None],
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// One suggested rule: a tool, and the constraint on its calls if it has
/// one.
fn allow_rule(rule: &Value) -> Option<PermissionRule> {
    let tool = rule.get("toolName")?.as_str().filter(|t| !t.is_empty())?;
    let content = match rule.get("ruleContent") {
        None | Some(Value::Null) => None,
        Some(Value::String(content)) if !content.is_empty() => Some(content.clone()),
        Some(_) => return None,
    };
    Some(PermissionRule {
        tool: tool.to_owned(),
        content,
    })
}

/// A `get_context_usage` answer as a [`CanonicalEvent::ContextSplit`]:
/// the conversation is its `messages` category, and everything else in use
/// (system prompt, tools, memory, skills, ...) is the system part. Free
/// space, the compaction reserve and deferred tools take no room yet.
fn context_split(answer: &Value) -> Option<CanonicalEvent> {
    let categories = answer["categories"].as_array()?;
    let tokens = answer["totalTokens"].as_u64()?;
    let mut messages = 0;
    for c in categories {
        let id = c["id"].as_str().unwrap_or_default();
        let name = c["name"].as_str().unwrap_or_default();
        let used = match c["kind"].as_str() {
            Some(kind) => kind == "used",
            None => {
                c["isDeferred"] != true
                    && !matches!(id, "free_space" | "autocompact_buffer")
                    && !matches!(name, "Free space" | "Autocompact buffer")
            }
        };
        if used && (id == "messages" || name == "Messages") {
            messages += c["tokens"].as_u64().unwrap_or(0);
        }
    }
    let compacts_at = (answer["isAutoCompactEnabled"] == true)
        .then(|| answer["autoCompactThreshold"].as_u64())
        .flatten();
    Some(CanonicalEvent::ContextSplit {
        tokens,
        system: tokens.saturating_sub(messages),
        window: answer["maxTokens"].as_u64().filter(|w| *w > 0),
        compacts_at,
    })
}

/// The plan usage windows a `rate_limit_info` reports: each of
/// `unifiedWindows` it names, else the one its `rateLimitType` names, with
/// its top-level `utilization`. A window without a utilization is left
/// out.
fn plan_windows(info: &Value) -> Vec<PlanWindow> {
    let window = |span, w: &Value| {
        let used = w["utilization"]
            .as_f64()
            .filter(|u| u.is_finite() && *u >= 0.)?;
        Some(PlanWindow {
            span,
            used_pct: (used * 100.).round().min(f64::from(u16::MAX)) as u16,
            resets_at_ms: w["resetsAt"].as_i64().and_then(|s| s.checked_mul(1000)),
        })
    };
    let spans = [
        ("five_hour", PlanSpan::FiveHours),
        ("seven_day", PlanSpan::SevenDays),
    ];
    let unified: Vec<_> = (spans.iter())
        .filter_map(|(name, span)| window(*span, &info["unifiedWindows"][name]))
        .collect();
    if !unified.is_empty() {
        return unified;
    }
    (spans.iter())
        .find(|(name, _)| info["rateLimitType"] == *name)
        .and_then(|(_, span)| window(*span, info))
        .into_iter()
        .collect()
}

/// The commands, skills and agents an `initialize` answer lists; `None`
/// for an answer that lists neither.
fn commands(answer: &Value) -> Option<Vec<AgentCommand>> {
    if !answer["commands"].is_array() && !answer["agents"].is_array() {
        return None;
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let list = |key: &str, kind: CommandKind| {
        answer[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(move |c| {
                let name = text(&c["name"])?;
                let (description, source) = match kind {
                    CommandKind::Command => provenance(
                        &name,
                        text(&c["description"]),
                        c["builtin"].as_bool() == Some(true),
                    ),
                    CommandKind::Agent => (text(&c["description"]), None),
                };
                Some(AgentCommand {
                    kind,
                    name,
                    description,
                    argument_hint: text(&c["argumentHint"]),
                    source,
                })
            })
    };
    Some(
        list("commands", CommandKind::Command)
            .chain(list("agents", CommandKind::Agent))
            .collect(),
    )
}

/// Where command `name` is defined, from how Claude marks it, and its
/// description without the mark: built-ins say so, the user's, the
/// project's and those synced from claude.ai end in `(user)`, `(project)`
/// or `(claude.ai sync)`, and a plugin's are named `plugin:name` and start
/// with `(plugin)`.
fn provenance(
    name: &str,
    description: Option<String>,
    builtin: bool,
) -> (Option<String>, Option<CommandSource>) {
    if builtin {
        return (description, Some(CommandSource::BuiltIn));
    }
    let Some(text) = description else {
        return (None, None);
    };
    let tidy = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    for (mark, source) in [
        ("(user)", CommandSource::User),
        ("(project)", CommandSource::Project),
        ("(claude.ai sync)", CommandSource::Synced),
    ] {
        // The mark follows the description, or is all of it.
        if let Some(rest) = text.strip_suffix(mark)
            && (rest.is_empty() || rest.ends_with(' '))
        {
            return (tidy(rest), Some(source));
        }
    }
    if let Some((plugin, _)) = name.split_once(':')
        && let Some(rest) = text.strip_prefix(&format!("({plugin})"))
    {
        let source = CommandSource::Plugin {
            name: plugin.to_owned(),
        };
        return (tidy(rest), Some(source));
    }
    (Some(text), None)
}

#[cfg(test)]
mod tests;
