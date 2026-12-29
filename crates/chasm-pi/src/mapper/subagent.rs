//! Chasm's Pi subagent extension events as native subagent items, live
//! task progress/steps, and child-scope transcript items.

use std::collections::HashMap;

use chasm_model::{
    AgentInfo, AtKind, CanonicalEvent, FileStat, Item, ItemBody, ItemId, ItemKind, ItemStatus,
    LiveTail, ScopeId, StdoutLine, StepState, SubagentStats, TaskId, TaskKind, TaskProgress,
    TaskState, TaskStatus, ToolOutcome, ToolResult, TurnId, preview,
};
use serde_json::Value;

use super::{PiMapper, content_text, exit_code};
use crate::tools::{activity, edit_stat, normalise_input, step_kind, tool_kind};

/// Marker version emitted by chasm's Pi subagent extension in tool `details`.
const MARKER_VERSION: u64 = 1;

/// A `subagent` tool call held until its first update or end reveals
/// whether it came from chasm's extension or a user's own `subagent` tool.
pub(super) struct PendingSubagent {
    pub(super) args: Value,
    pub(super) at_ms: i64,
    pub(super) turn: Option<TurnId>,
}

/// One running or completed chasm subagent call.
pub(super) struct Subagent {
    card_id: ItemId,
    task: TaskId,
    description: String,
    turn: Option<TurnId>,
    started_ms: i64,
    model: Option<String>,
    effort: Option<String>,
    steps: u32,
    tokens: u64,
    files: Vec<FileStat>,
    tools: HashMap<String, ChildTool>,
    pub(super) done: bool,
}

struct ChildTool {
    compound_id: String,
    done: bool,
    live: LiveTail,
    edit: Option<FileStat>,
}

/// Whether `details` carries the marker of chasm's Pi subagent extension.
pub(super) fn is_chasm_subagent(details: &Value) -> bool {
    details["chasmSubagent"].as_u64() == Some(MARKER_VERSION)
}

fn non_empty(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl PiMapper {
    /// Flushes a deferred `subagent` call as an ordinary tool call (for a
    /// user's own `subagent` extension).
    pub(super) fn flush_pending_subagent(&mut self, call_id: &str, out: &mut Vec<CanonicalEvent>) {
        let Some(pending) = self.pending_subagents.remove(call_id) else {
            return;
        };
        self.emit_plain_tool_start(
            call_id,
            "subagent",
            &pending.args,
            pending.at_ms,
            pending.turn,
            out,
        );
    }

    /// Ensures `call_id` has an open native subagent card and running task.
    fn ensure_subagent(
        &mut self,
        call_id: &str,
        details: &Value,
        at_ms: i64,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if self.subagents.contains_key(call_id) {
            return;
        }
        let pending = self.pending_subagents.remove(call_id);
        let (args, started_ms, turn) = match pending {
            Some(p) => (p.args, p.at_ms, p.turn),
            None => {
                self.flush_text(ItemStatus::Complete, out);
                self.ensure_turn(out);
                (Value::Null, at_ms, self.turn)
            }
        };
        let description = non_empty(&details["description"])
            .or_else(|| non_empty(&args["description"]))
            .unwrap_or_else(|| "Subagent".to_owned());
        let prompt = details["prompt"]
            .as_str()
            .or_else(|| args["prompt"].as_str())
            .unwrap_or_default()
            .to_owned();
        let requested_model = non_empty(&details["model"]).or_else(|| non_empty(&args["model"]));
        let effort = non_empty(&details["effort"]).or_else(|| non_empty(&args["thinking"]));

        let card_id = ItemId::tool(self.run.seq, call_id);
        let task = TaskId(call_id.to_owned());

        out.push(CanonicalEvent::ItemStarted {
            id: card_id.clone(),
            kind: ItemKind::Subagent {},
            scope: ScopeId::Main {},
            parent: None,
        });
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: card_id.clone(),
                scope: ScopeId::Main {},
                parent: None,
                turn,
                status: ItemStatus::Complete,
                at_ms: started_ms,
                body: ItemBody::Subagent {
                    task: Some(task.clone()),
                    description: description.clone(),
                    prompt,
                    result: None,
                    ended_ms: None,
                    agent: AgentInfo {
                        requested_model: requested_model.clone(),
                        effort: effort.clone(),
                        ..Default::default()
                    },
                },
            },
        });
        out.push(CanonicalEvent::TaskUpdated {
            task: TaskState {
                id: task.clone(),
                kind: TaskKind::Subagent,
                description: description.clone(),
                status: TaskStatus::Running,
                item: Some(card_id.clone()),
                started_ms: Some(started_ms),
                backgrounded: false,
                parent: None,
                model: requested_model.clone(),
                agent_type: None,
                progress: TaskProgress::default(),
                tape: Default::default(),
            },
        });

        self.subagents.insert(
            call_id.to_owned(),
            Subagent {
                card_id,
                task,
                description,
                turn,
                started_ms,
                model: requested_model,
                effort,
                steps: 0,
                tokens: 0,
                files: Vec::new(),
                tools: HashMap::new(),
                done: false,
            },
        );
    }

    /// Handles a `tool_execution_update` carrying chasm subagent `details`.
    pub(super) fn subagent_update(
        &mut self,
        call_id: &str,
        details: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        self.ensure_subagent(call_id, details, at.at_ms(), out);
        if self.subagents.get(call_id).is_none_or(|s| s.done) {
            return;
        }
        match details["kind"].as_str().unwrap_or_default() {
            "start" => {}
            "tool_start" => self.subagent_tool_start(call_id, details, at, out),
            "tool_update" => self.subagent_tool_update(call_id, details, at, out),
            "tool_end" => self.subagent_tool_end(call_id, details, at, out),
            "assistant_end" => self.subagent_assistant_end(call_id, details, at, out),
            _ => {}
        }
    }

    fn subagent_tool_start(
        &mut self,
        call_id: &str,
        details: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(child_id) = details["toolCallId"].as_str() else {
            return;
        };
        let Some(sub) = self.subagents.get_mut(call_id) else {
            return;
        };
        if sub.tools.contains_key(child_id) {
            return;
        }
        let name = details["toolName"].as_str().unwrap_or("tool");
        let input = normalise_input(name, &details["args"]);
        let compound_id = format!("{call_id}:{child_id}");
        let item_id = ItemId::tool(self.run.seq, &compound_id);
        let scope = ScopeId::Agent {
            task: sub.task.clone(),
        };
        let body = ItemBody::ToolCall {
            tool: tool_kind(name),
            name: name.to_owned(),
            input: input.clone(),
            result: None,
            ended_ms: None,
            live_tail: None,
        };
        out.push(CanonicalEvent::ItemStarted {
            id: item_id.clone(),
            kind: body.kind(),
            scope: scope.clone(),
            parent: Some(sub.card_id.clone()),
        });
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: item_id.clone(),
                scope,
                parent: Some(sub.card_id.clone()),
                turn: sub.turn,
                status: ItemStatus::Complete,
                at_ms: at.at_ms(),
                body,
            },
        });
        out.push(CanonicalEvent::TaskStep {
            task: sub.task.clone(),
            step: item_id,
            kind: Some(step_kind(name)),
            state: StepState::Running,
        });
        sub.steps = sub.steps.saturating_add(1);
        out.push(CanonicalEvent::TaskProgress {
            task: sub.task.clone(),
            progress: TaskProgress {
                activity: activity(name, &input),
                tool: Some(name.to_owned()),
                steps: Some(sub.steps),
                tokens: (sub.tokens > 0).then_some(sub.tokens),
            },
        });
        sub.tools.insert(
            child_id.to_owned(),
            ChildTool {
                compound_id,
                done: false,
                live: LiveTail::default(),
                edit: edit_stat(name, &input),
            },
        );
    }

    fn subagent_tool_update(
        &mut self,
        call_id: &str,
        details: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(child_id) = details["toolCallId"].as_str() else {
            return;
        };
        let Some(text) = details["text"].as_str() else {
            return;
        };
        let Some(tool) = self
            .subagents
            .get_mut(call_id)
            .and_then(|s| s.tools.get_mut(child_id))
            .filter(|t| !t.done)
        else {
            return;
        };
        tool.live.set(text);
        if let Some(tail) = tool.live.report(at.at_ms()) {
            out.push(CanonicalEvent::ToolProgress {
                id: ItemId::tool(self.run.seq, &tool.compound_id),
                tail,
            });
        } else if !text.is_empty() {
            out.push(CanonicalEvent::WorkObserved {});
        }
    }

    fn subagent_tool_end(
        &mut self,
        call_id: &str,
        details: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(child_id) = details["toolCallId"].as_str() else {
            return;
        };
        if self
            .subagents
            .get(call_id)
            .is_some_and(|s| !s.tools.contains_key(child_id))
        {
            self.subagent_tool_start(call_id, details, at, out);
        }
        let Some(sub) = self.subagents.get_mut(call_id) else {
            return;
        };
        let Some(tool) = sub.tools.get_mut(child_id) else {
            return;
        };
        if tool.done {
            return;
        }
        tool.done = true;
        let is_error = details["isError"] == true;
        let outcome = if is_error {
            ToolOutcome::Error
        } else {
            ToolOutcome::Success
        };
        let output = details["text"].as_str().unwrap_or_default();
        let exit = match outcome {
            ToolOutcome::Error => exit_code(output),
            _ => None,
        };
        let _ = tool.live.take();
        let (preview_text, cut) = preview(output);
        let item_id = ItemId::tool(self.run.seq, &tool.compound_id);
        let edit = tool.edit.take();
        out.push(CanonicalEvent::ItemResult {
            id: item_id.clone(),
            result: ToolResult {
                outcome,
                preview: preview_text.to_owned(),
                full: cut.then(|| at.position(self.run.seq)),
                patch: Vec::new(),
                exit_code: exit,
                images: Vec::new(),
            },
        });
        out.push(CanonicalEvent::TaskStep {
            task: sub.task.clone(),
            step: item_id,
            kind: None,
            state: if is_error {
                StepState::Failed
            } else {
                StepState::Done
            },
        });
        if outcome == ToolOutcome::Success
            && let Some(edit) = edit
        {
            match sub.files.iter_mut().find(|f| f.path == edit.path) {
                Some(file) => {
                    file.added = file.added.saturating_add(edit.added);
                    file.removed = file.removed.saturating_add(edit.removed);
                }
                None => sub.files.push(edit),
            }
        }
    }

    fn subagent_assistant_end(
        &mut self,
        call_id: &str,
        details: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(sub) = self.subagents.get_mut(call_id) else {
            return;
        };
        if let Some(model) = non_empty(&details["model"])
            && sub.model.as_deref() != Some(model.as_str())
        {
            sub.model = Some(model.clone());
            out.push(CanonicalEvent::SubagentInfo {
                id: sub.card_id.clone(),
                agent: AgentInfo {
                    model: Some(model),
                    ..Default::default()
                },
            });
        }
        let tokens = details["usage"]["totalTokens"].as_u64().unwrap_or(0);
        if tokens > 0 {
            sub.tokens = sub.tokens.saturating_add(tokens);
            out.push(CanonicalEvent::TaskProgress {
                task: sub.task.clone(),
                progress: TaskProgress {
                    tokens: Some(sub.tokens),
                    ..Default::default()
                },
            });
        }
        let pos = at.position(self.run.seq);
        let scope = ScopeId::Agent {
            task: sub.task.clone(),
        };
        if let Some(thinking) = details["thinking"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            out.push(CanonicalEvent::ItemCompleted {
                item: Item {
                    id: ItemId::at(AtKind::Reasoning, &pos),
                    scope: scope.clone(),
                    parent: Some(sub.card_id.clone()),
                    turn: sub.turn,
                    status: ItemStatus::Complete,
                    at_ms: at.at_ms(),
                    body: ItemBody::Reasoning {
                        text: thinking.to_owned(),
                    },
                },
            });
        }
        if let Some(text) = details["text"].as_str().filter(|s| !s.trim().is_empty()) {
            out.push(CanonicalEvent::ItemCompleted {
                item: Item {
                    id: ItemId::at(AtKind::Text, &pos),
                    scope,
                    parent: Some(sub.card_id.clone()),
                    turn: sub.turn,
                    status: ItemStatus::Complete,
                    at_ms: at.at_ms(),
                    body: ItemBody::AssistantText {
                        text: text.to_owned(),
                        resume_at: None,
                    },
                },
            });
        }
    }

    /// Handles `tool_execution_end` for a chasm subagent call.
    pub(super) fn subagent_end(
        &mut self,
        call_id: &str,
        msg: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let details = &msg["result"]["details"];
        self.ensure_subagent(call_id, details, at.at_ms(), out);
        let Some(sub) = self.subagents.get_mut(call_id) else {
            return;
        };
        if sub.done {
            return;
        }
        sub.done = true;
        interrupt_child_tools(self.run.seq, sub, out);

        let is_error = msg["isError"] == true;
        let (task_status, tool_outcome) = match details["status"].as_str() {
            Some("aborted") => (TaskStatus::Stopped, ToolOutcome::Interrupted),
            Some("failed") => (TaskStatus::Failed, ToolOutcome::Error),
            _ if is_error && self.aborting => (TaskStatus::Stopped, ToolOutcome::Interrupted),
            _ if is_error => (TaskStatus::Failed, ToolOutcome::Error),
            _ => (TaskStatus::Completed, ToolOutcome::Success),
        };

        let resolved_model = non_empty(&details["model"]);
        let resolved_effort = non_empty(&details["effort"]);
        if resolved_model.is_some() || resolved_effort.is_some() {
            if let Some(m) = &resolved_model {
                sub.model = Some(m.clone());
            }
            if let Some(e) = &resolved_effort {
                sub.effort = Some(e.clone());
            }
            out.push(CanonicalEvent::SubagentInfo {
                id: sub.card_id.clone(),
                agent: AgentInfo {
                    model: resolved_model,
                    effort: resolved_effort,
                    ..Default::default()
                },
            });
        }

        let duration_ms = details["durationMs"]
            .as_i64()
            .or_else(|| Some((at.at_ms() - sub.started_ms).max(0)));
        let steps = details["toolCalls"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .or((sub.steps > 0).then_some(sub.steps));
        let tokens = details["tokens"]
            .as_u64()
            .filter(|n| *n > 0)
            .or((sub.tokens > 0).then_some(sub.tokens));
        let stats = SubagentStats {
            duration_ms,
            steps,
            tokens,
            files: sub.files.clone(),
            ..Default::default()
        };
        if !stats.is_empty() {
            out.push(CanonicalEvent::SubagentReported {
                task: sub.task.clone(),
                text: None,
                stats,
            });
        }

        out.push(CanonicalEvent::TaskUpdated {
            task: TaskState {
                id: sub.task.clone(),
                kind: TaskKind::Subagent,
                description: sub.description.clone(),
                status: task_status,
                item: Some(sub.card_id.clone()),
                started_ms: Some(sub.started_ms),
                backgrounded: false,
                parent: None,
                model: sub.model.clone(),
                agent_type: None,
                progress: TaskProgress::default(),
                tape: Default::default(),
            },
        });

        let output = content_text(&msg["result"]["content"]);
        let (preview_text, cut) = preview(&output);
        out.push(CanonicalEvent::ItemResult {
            id: sub.card_id.clone(),
            result: ToolResult {
                outcome: tool_outcome,
                preview: preview_text.to_owned(),
                full: cut.then(|| at.position(self.run.seq)),
                patch: Vec::new(),
                exit_code: None,
                images: Vec::new(),
            },
        });
    }

    /// Closes any deferred or running subagent calls when the turn ends.
    pub(super) fn end_open_subagents(&mut self, out: &mut Vec<CanonicalEvent>) {
        let mut pending_ids: Vec<String> = self.pending_subagents.keys().cloned().collect();
        pending_ids.sort();
        for call_id in pending_ids {
            self.flush_pending_subagent(&call_id, out);
        }

        let mut open_ids: Vec<String> = self
            .subagents
            .iter()
            .filter(|(_, s)| !s.done)
            .map(|(id, _)| id.clone())
            .collect();
        open_ids.sort();
        for call_id in open_ids {
            let Some(sub) = self.subagents.get_mut(&call_id) else {
                continue;
            };
            sub.done = true;
            interrupt_child_tools(self.run.seq, sub, out);
            out.push(CanonicalEvent::TaskUpdated {
                task: TaskState {
                    id: sub.task.clone(),
                    kind: TaskKind::Subagent,
                    description: sub.description.clone(),
                    status: TaskStatus::Stopped,
                    item: Some(sub.card_id.clone()),
                    started_ms: Some(sub.started_ms),
                    backgrounded: false,
                    parent: None,
                    model: sub.model.clone(),
                    agent_type: None,
                    progress: TaskProgress::default(),
                    tape: Default::default(),
                },
            });
            out.push(CanonicalEvent::ItemResult {
                id: sub.card_id.clone(),
                result: ToolResult {
                    outcome: ToolOutcome::Interrupted,
                    preview: String::new(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                    images: Vec::new(),
                },
            });
        }
    }
}

fn interrupt_child_tools(
    run: chasm_model::RunSeq,
    sub: &mut Subagent,
    out: &mut Vec<CanonicalEvent>,
) {
    let mut open: Vec<(&String, &mut ChildTool)> =
        sub.tools.iter_mut().filter(|(_, t)| !t.done).collect();
    open.sort_by_key(|(id, _)| id.as_str());
    for (_, tool) in open {
        tool.done = true;
        let item_id = ItemId::tool(run, &tool.compound_id);
        out.push(CanonicalEvent::ItemResult {
            id: item_id.clone(),
            result: ToolResult {
                outcome: ToolOutcome::Interrupted,
                preview: tool.live.take(),
                full: None,
                patch: Vec::new(),
                exit_code: None,
                images: Vec::new(),
            },
        });
        out.push(CanonicalEvent::TaskStep {
            task: sub.task.clone(),
            step: item_id,
            kind: None,
            state: StepState::Failed,
        });
    }
}
