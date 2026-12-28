//! What one agent does differently over ACP.

use chasm_model::{
    CanonicalEvent, ItemBody, ItemId, ModelOption, Question, RunTracker, TaskId, TaskState,
    ToolKind,
};
use serde_json::Value;

use crate::wire::RpcError;

/// Where a session notification belongs. Child content never controls the
/// root's turn, context or settings.
pub enum Route {
    Standard,
    Consumed,
    Child(TaskId),
    Finish(Box<TaskState>),
}

/// An agent's quirks, as hooks the [`AcpMapper`](crate::AcpMapper) asks.
/// Every hook has the protocol's plain reading as its default.
pub trait Dialect: Send {
    fn negotiated(&mut self, _client: &Value, _result: &Value) {}

    fn notification(
        &mut self,
        _run: &RunTracker,
        _method: &str,
        _params: &Value,
        _at_ms: i64,
        _out: &mut Vec<CanonicalEvent>,
    ) -> Route {
        Route::Standard
    }

    /// An agent can continue after a prompt response without ever sending
    /// another turn boundary.
    fn unbounded_wakes(&self) -> bool {
        false
    }

    /// An unroutable request is unsupported, never a root approval.
    fn request_scope(&self, _run: &RunTracker, _params: &Value) -> Option<chasm_model::ScopeId> {
        Some(chasm_model::ScopeId::Main {})
    }

    /// Whether this successful tool result acknowledges a background
    /// shell that can wake the agent without a turn boundary.
    fn background_shell(&self, _call: &Value) -> bool {
        false
    }

    /// A failed call whose permission was declined before execution.
    fn permission_denied(&self, _call: &Value) -> bool {
        false
    }

    /// The process exit status, if the tool was an executed command.
    fn exit_code(&self, _call: &Value) -> Option<i32> {
        None
    }

    /// A background launch acknowledgement replaces the tool result.
    fn background_launch(
        &mut self,
        _run: chasm_model::RunSeq,
        _call: &Value,
        _id: &ItemId,
        _parent: Option<&TaskId>,
        _out: &mut Vec<CanonicalEvent>,
    ) -> Option<TaskId> {
        None
    }

    fn prompt_finished(
        &mut self,
        _result: Result<&Value, &RpcError>,
        _at_ms: i64,
        _out: &mut Vec<CanonicalEvent>,
    ) {
    }

    /// Checks the agent's `initialize` result: `Err` says why chasm can't
    /// run this agent, which ends the handshake's turn with that error.
    fn check_initialize(&self, _result: &Value) -> Result<(), String> {
        Ok(())
    }

    /// Whether the agent's `initialize` result says it takes text to add
    /// to its system prompt when a session opens.
    fn appends_system_prompt(&self, _result: &Value) -> bool {
        false
    }

    /// Whether an error reply to chasm's request says the agent's account
    /// is signed out.
    fn signed_out(&self, _error: &RpcError) -> bool {
        false
    }

    /// What an error reply to chasm's `method` request tells the user.
    fn error_message(&self, _method: &str, error: &RpcError) -> String {
        error.message.clone()
    }

    /// The item a tool call is, from its latest full form (`tool_call`
    /// with every later update merged in): a tool call, or a subagent.
    fn tool(&self, call: &Value) -> ItemBody {
        ItemBody::ToolCall {
            tool: call["kind"].as_str().map_or(ToolKind::Other, acp_tool_kind),
            name: call["title"].as_str().unwrap_or("tool").to_owned(),
            input: call.get("rawInput").cloned().unwrap_or(Value::Null),
            result: None,
            ended_ms: None,
            live_tail: None,
            waited_ms: 0,
        }
    }

    /// What the agent warns allowing a permission option always risks.
    fn always_warning(&self, _option: &Value) -> Option<String> {
        None
    }

    /// The questions an `elicitation/create` request asks, or `None` if
    /// it isn't one chasm can show as questions.
    fn questions(&self, _params: &Value) -> Option<Vec<Question>> {
        None
    }

    /// What an accepted elicitation's `content` answers each of the
    /// questions [`Self::questions`] read with, in their order; empty if
    /// it can't say.
    fn answers(&self, _questions: &[Question], _content: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Whether assistant text the turn ends on reports a failure rather
    /// than an answer, and the error to show for it.
    fn turn_failure(&self, _text: &str) -> Option<String> {
        None
    }

    /// Models and variants described by session config options, refreshed
    /// after a model switch.
    fn config_models(&self, _options: &Value) -> Vec<ModelOption> {
        Vec::new()
    }

    fn effort_id(&self) -> &'static str {
        "thought_level"
    }

    fn mode<'a>(&self, mode: &'a str) -> &'a str {
        match mode {
            "accept-edits" => chasm_model::AgentMode::AcceptEdits.as_str(),
            other => other,
        }
    }

    /// The models a session can switch to, from the `models` an opened
    /// session lists: what its `model` config option takes, each with the
    /// `thought_level`s it offers. None if the agent's list can't say
    /// them; chasm then reports the model by its name.
    fn models(&self, _models: &Value) -> Vec<ModelOption> {
        Vec::new()
    }
}

/// ACP as the protocol defines it, with no agent's quirks.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlainAcp;

impl Dialect for PlainAcp {}

/// The tool family of an ACP tool `kind`.
pub fn acp_tool_kind(kind: &str) -> ToolKind {
    match kind {
        "execute" => ToolKind::Bash,
        "read" => ToolKind::Read,
        "edit" | "delete" | "move" => ToolKind::Edit,
        "search" => ToolKind::Grep,
        "fetch" => ToolKind::WebFetch,
        _ => ToolKind::Other,
    }
}

/// The `kind` of permission option `option_id` among `options`.
pub fn permission_kind<'a>(options: &'a Value, option_id: &str) -> Option<&'a str> {
    options
        .as_array()?
        .iter()
        .find(|o| o["optionId"] == option_id)?["kind"]
        .as_str()
}
