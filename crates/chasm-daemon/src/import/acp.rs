//! Reconstruct ACP frames for a stored conversation.
use super::Wire;
use chasm_model::Harness;
use serde_json::{Value, json};
use std::collections::VecDeque;

/// What a step of the transcript is, as far as it shows.
pub(super) enum Message {
    /// A prompt the user typed.
    Prompt(String),
    /// A model call: its thinking, reply and tool calls, and whether the
    /// user cancelled it.
    Call {
        thinking: Option<String>,
        reply: Option<String>,
        tools: Vec<(String, Value)>,
        cancelled: bool,
    },
    /// What a tool call returned, or the error that it failed with.
    Result {
        output: String,
        failed: bool,
        raw_output: Value,
    },
}

/// The messages as what chasm wrote to the agent and it answered in a run that
/// did them.
pub(super) fn frames(
    harness: Harness,
    messages: Vec<(Message, Option<i64>)>,
) -> Vec<(Wire, Option<i64>)> {
    const SESSION: &str = "S";
    let mut out = Vec::new();
    let update = |update: Value| {
        Wire::Out(json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": SESSION, "update": update}}))
    };
    let chunk = |kind: &str, text: &str, index: usize| {
        let mut u = json!({"sessionUpdate":kind,"content":{"type":"text","text":text}});
        if harness == Harness::OpenCode {
            // Stored blocks are complete, even across a synthetic shell wake.
            u["messageId"] = json!(index.to_string());
        }
        update(u)
    };
    // The prompt open, and whether a step of it was cancelled.
    let mut open: Option<(u64, bool)> = None;
    let mut prompts = 0;
    let mut calls = 0;
    let mut awaiting: VecDeque<String> = VecDeque::new();
    let mut last = None;
    let close = |open: &mut Option<(u64, bool)>, out: &mut Vec<(Wire, Option<i64>)>, at| {
        if let Some((id, cancelled)) = open.take() {
            let stop = if cancelled { "cancelled" } else { "end_turn" };
            out.push((
                Wire::Out(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": stop}})),
                at,
            ));
        }
    };
    for (index, (message, at)) in messages.into_iter().enumerate() {
        let at = at.or(last);
        match message {
            Message::Prompt(text) => {
                close(&mut open, &mut out, last);
                awaiting.clear();
                prompts += 1;
                out.push((
                    Wire::In(
                        json!({"jsonrpc": "2.0", "id": prompts, "method": "session/prompt",
                        "params": {"sessionId": SESSION,
                                   "prompt": [{"type": "text", "text": text}]}}),
                    ),
                    at,
                ));
                open = Some((prompts, false));
            }
            Message::Call {
                thinking,
                reply,
                tools,
                cancelled,
            } => {
                if let Some(thinking) = thinking {
                    out.push((chunk("agent_thought_chunk", &thinking, index), at));
                }
                if let Some(reply) = reply {
                    out.push((chunk("agent_message_chunk", &reply, index), at));
                }
                for (name, args) in tools {
                    calls += 1;
                    let id = format!("call-{calls}");
                    out.push((
                        update(json!({"sessionUpdate": "tool_call", "toolCallId": id,
                            "name": name, "title": name, "rawInput": args})),
                        at,
                    ));
                    awaiting.push_back(id);
                }
                if cancelled && let Some((_, flag)) = &mut open {
                    *flag = true;
                }
            }
            Message::Result {
                output,
                failed,
                raw_output,
            } => {
                if let Some(id) = awaiting.pop_front() {
                    let status = if failed { "failed" } else { "completed" };
                    out.push((
                        update(
                            json!({"sessionUpdate": "tool_call_update", "toolCallId": id,
                            "status": status, "rawOutput": raw_output,
                            "content": [{"type": "content",
                                         "content": {"type": "text", "text": output}}]}),
                        ),
                        at,
                    ));
                }
            }
        }
        last = at;
    }
    close(&mut open, &mut out, last);
    out
}
