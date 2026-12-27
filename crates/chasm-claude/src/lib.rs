//! Claude Code's `--output-format stream-json` stdout as chasm-model
//! [`CanonicalEvent`](chasm_model::CanonicalEvent)s.
//!
//! [`Mapper`] decodes one run's stdout a line at a time, keyed by each line's
//! offset in `out.bin`, and is pure: the same lines give the same events and
//! item IDs however the bytes arrived.
//!
//! # Frames
//!
//! - The first line starts the run (`RunStarted`). A frame naming a provider
//!   session the run hasn't reported (`system/init`'s) starts it again with
//!   that session. `system/init` repeats at every turn; a model it names
//!   that the run hasn't reported is `Context` with that model.
//! - `command_lifecycle` `started` starts a prompt's turn, and the prompt's
//!   echo (a user frame with `isReplay`) becomes a `UserMessage` item keyed
//!   by its `uuid`, unless its `origin.kind` marks an internal task
//!   notification. An echo with no lifecycle frame starts the turn itself;
//!   an echo repeated is dropped. Slash command output, synthetic and meta
//!   messages and the interrupt sentinel (`[Request interrupted by user…]`)
//!   give nothing: the turn's result reports the interrupt. The exception
//!   is the synthetic or meta message carrying a skill's instructions,
//!   which follows a main-scope `Skill` call's successful result (or names
//!   the call as `sourceToolUseID`): it is a `SkillInstructions` item
//!   under that call. Nor does the echo of a bare context command (`/compact`,
//!   `/clear`) in a turn that compacted or reset the context: the notice
//!   tells of it.
//! - `stream_event` content blocks start items and stream text, thinking
//!   and tool input deltas. Final `assistant` frames complete them, or
//!   complete items that never streamed with the frame's time. Block
//!   indexes count over all final frames of a message. A final frame
//!   marked `aborted` completes its items interrupted.
//! - `tool_use` blocks become tool calls, except `Agent`/`Task` (subagent),
//!   `TodoWrite` (todo list) and `ExitPlanMode` (plan); `Skill` is a
//!   `ToolKind::Skill` call. Frames with a
//!   `parent_tool_use_id` belong to that subagent's scope and never start a
//!   turn.
//! - `tool_result` blocks become `ItemResult`s, interrupted when
//!   `tool_result_meta` says the user stopped the call.
//! - A main-scope `TodoWrite`, `TaskCreate` or `TaskUpdate` call is also
//!   `Todos` once its result succeeds, whichever of the two comes first:
//!   the list Claude stored (`tool_use_result`), a step under the ID its
//!   result gives, or a change to the step its input names.
//! - The first final frame of each main-scope message is `Context` with its
//!   input tokens, cached or not: how full the context was at that call.
//! - `task_started`, `task_updated` and `task_notification` track
//!   background and subagent tasks. Main output after a task completes,
//!   with no turn open, starts a turn caused by that task; other main
//!   output with no turn open starts a `Resume` turn.
//! - `result` reports the current model's context window as `Context` and
//!   the turn's usage, unless it made no model call, and ends the turn: completed, interrupted (`terminal_reason` `aborted_*`)
//!   or failed.
//! - A `status` frame saying `compacting` is `Compacting`, one with a
//!   failed `compact_result` is `CompactFailed`, and `compact_boundary` is
//!   `Compacted`. `rate_limit_event` is `RateLimit`.
//! - `conversation_reset` (`/clear`, or a plan carried out afresh) is
//!   `ContextReset`. Claude goes on under a new session ID, which the next
//!   frame names and so starts the run again with.
//! - A `status` frame naming a permission mode is `Mode` when it changes.
//!   Responses to chasm's own control requests give the effort, mode,
//!   context split, commands or model they answer with. Other transient
//!   frames (hooks, progress, heartbeats) give nothing.
//! - Any other frame, or one with a content block the mapper doesn't know,
//!   is kept as `Raw`, and so is output that isn't JSON.
//!
//! Notices, request items and the cleanup when a run ends (open tool calls,
//! running tasks, unanswered requests) are the reducer's, from these
//! events.
//!
//! # Control requests
//!
//! Claude Code's `control_request` subtypes handled:
//!
//! - `can_use_tool`: `AskUserQuestion` becomes `Request::Question`, any
//!   other tool `Request::Approval`. The answer chasm writes is echoed on
//!   stdout as a `control_response`, which resolves it as approved,
//!   answered or denied. An approval carries the reason of a safety
//!   check on a shell command as `flagged`, and a denial that says the
//!   host decided it (`decisionClassification`) is one chasm sent back.
//!
//! Every other subtype opens a `Request::Unsupported` carrying the frame,
//! for the session to refuse. `control_cancel_request` resolves an open
//! request as cancelled.

mod commands;
mod mapper;
pub mod protocol;
mod tools;

pub use commands::initialize_commands;
pub use mapper::{DECIDED_BY_HOST, INTERRUPTED, Mapper, command_prompt, plan_windows};
pub use tools::{content_text, tool_kind};

/// The models Claude's `initialize` answer lists, in its order, as its
/// `/model` picker offers them: each by what Claude takes (an alias such as
/// `opus`, or a model ID), named and described as Claude names them, with
/// the model ID it resolves to and the efforts it takes. Its `default`
/// entry isn't one: chasm shows what a session starts on otherwise, and
/// marks the model it resolves to the default instead. Only explicit
/// support enables Fast.
pub fn listed_models(answer: &serde_json::Value) -> Vec<chasm_model::ModelOption> {
    let listed = answer["models"].as_array().map_or(&[][..], Vec::as_slice);
    let default = (listed.iter())
        .find(|m| m["value"] == "default")
        .and_then(|m| m["resolvedModel"].as_str());
    let mut models: Vec<_> = listed
        .iter()
        .filter_map(|m| {
            let id = m["value"]
                .as_str()
                .filter(|id| !id.is_empty() && *id != "default")?;
            let resolved = m["resolvedModel"].as_str().filter(|r| !r.is_empty());
            let name = (m["displayName"].as_str().filter(|n| !n.is_empty())).map_or_else(
                || chasm_model::model_short_name(resolved.unwrap_or(id)),
                str::to_owned,
            );
            let fast = m["supportsFastMode"] == true && m["disabled"] != true;
            let efforts = match m["supportsEffort"] == true {
                true => (m["supportedEffortLevels"].as_array().into_iter().flatten())
                    .filter_map(|e| e.as_str().filter(|e| !e.is_empty()))
                    .map(str::to_owned)
                    .collect(),
                false => Vec::new(),
            };
            Some(chasm_model::ModelOption {
                id: id.into(),
                name,
                provider: None,
                default: false,
                default_effort: None,
                efforts,
                speeds: if fast {
                    vec![chasm_model::SpeedTier {
                        id: "fast".into(),
                        name: "Fast".into(),
                        description: "Costs more per token".into(),
                    }]
                } else {
                    Vec::new()
                },
                description: (m["description"].as_str())
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned),
                resolved: resolved.map(str::to_owned),
            })
        })
        .collect();
    if let Some(default) = default
        && let Some(model) = (models.iter_mut()).find(|m| m.resolved.as_deref() == Some(default))
    {
        model.default = true;
    }
    models
}

/// What a `get_settings` answer says of the effort Claude's next turn
/// takes, after its environment, settings, the organization's limits and
/// the model's own default: `Some(None)` where it sends none, as for a
/// model without efforts or `CLAUDE_CODE_EFFORT_LEVEL=auto`; `None` for
/// another answer.
pub fn applied_effort(answer: &serde_json::Value) -> Option<Option<String>> {
    let effort = answer.get("applied")?.get("effort")?;
    match effort {
        serde_json::Value::Null => Some(None),
        e => Some(Some(e.as_str().filter(|e| !e.is_empty())?.to_owned())),
    }
}

/// The model a `get_settings` answer says the next turn takes.
pub fn applied_model(answer: &serde_json::Value) -> Option<&str> {
    answer["applied"]["model"]
        .as_str()
        .filter(|m| !m.is_empty())
}

/// The output of tool call `tool_use_id`, if `line` is the user message
/// carrying its `tool_result` block. A tool's result item points at that
/// line when its preview is cut short.
pub fn tool_output(line: &[u8], tool_use_id: &str) -> Option<String> {
    result_content(line, tool_use_id).map(|content| content_text(&content))
}

/// Image `index` of those in the output [`tool_output`] reads.
pub fn tool_image(line: &[u8], tool_use_id: &str, index: usize) -> Option<Vec<u8>> {
    chasm_model::encoded_images(&result_content(line, tool_use_id)?)
        .get(index)?
        .bytes()
}

fn result_content(line: &[u8], tool_use_id: &str) -> Option<serde_json::Value> {
    let mut json: serde_json::Value = serde_json::from_slice(line.trim_ascii_end()).ok()?;
    let blocks = json["message"]["content"].as_array_mut()?;
    let block = blocks
        .iter_mut()
        .find(|b| b["type"] == "tool_result" && b["tool_use_id"] == tool_use_id)?;
    Some(block["content"].take())
}

#[cfg(test)]
mod tool_output_tests {
    #[test]
    fn a_tool_s_output_is_read_from_the_message_carrying_its_result() {
        let line = br#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"a\nb"}]}]}}
"#;
        assert_eq!(super::tool_output(line, "t1").as_deref(), Some("a\nb"));
        assert_eq!(super::tool_output(line, "t2"), None);
        assert_eq!(super::tool_output(b"{}", "t1"), None);
    }
}
