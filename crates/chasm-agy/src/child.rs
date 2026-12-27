//! A detached subagent's own transcript as items of its scope.
//!
//! agy's `invoke_subagent` completes at once, and the subagent works in a
//! conversation of its own, which the agent's ACP stream never shows. Its
//! transcript ([`crate::transcript`]) records each step: the messages it
//! was sent, a model call with its thinking, reply and tool calls, and a
//! step for each call's result, in call order. [`Child`] reads those steps
//! as they come into the items its scope shows: thinking as
//! [`ItemBody::Reasoning`], a reply as [`ItemBody::AssistantText`], each
//! tool call as [`Agy`] maps the agent's own (with its result once it
//! comes), and each message after the first, which is its brief, as
//! [`ItemBody::UserMessage`]. It tells where the subagent stands too: at
//! work, settled, failed or cancelled; and each tool call as a step of
//! its [`StepTape`].
//!
//! An item's ID is its step's and its part's in that step
//! ([`ItemId::transcript_step`]), so reading the transcript again gives
//! the same items.

use std::collections::VecDeque;

use chasm_acp::Dialect;
use chasm_model::{
    Item, ItemBody, ItemId, ItemStatus, ScopeId, Step, StepState, StepTape, ToolOutcome, ToolResult,
};
use serde_json::{Value, json};

use crate::Agy;
use crate::transcript::{self, ToolCalls, Transcript};

/// The part of a model call's step its thinking, reply and first tool
/// call are.
const THINKING: u32 = 0;
const REPLY: u32 = 1;
const CALLS: u32 = 2;

/// What the system message carrying a message to the subagent puts before
/// the message's text.
const MESSAGE: &str = "[Message] ";
const CONTENT: &str = " content=";
const MESSAGE_END: &str = "</SYSTEM_MESSAGE>";

/// The lines a tool's result starts with that say when it ran.
const RAN_AT: [&str; 2] = ["Created At:", "Completed At:"];

/// One subagent's transcript, as read so far.
#[derive(Debug)]
pub struct Child {
    conversation: String,
    scope: ScopeId,
    items: Vec<Item>,
    /// The tool calls whose result is still to come, in call order.
    pending: VecDeque<Pending>,
    /// The steps read, which numbers a step with no index of its own.
    read: u64,
    /// The messages it was sent.
    messages: u32,
    /// The time of the latest step that has one.
    last_ms: Option<i64>,
    /// Whether a turn is under way.
    open: bool,
    first_ms: Option<i64>,
    turn_end_ms: Option<i64>,
    model: Option<String>,
    failure: Option<Option<String>>,
    cancelled: bool,
    calls: u32,
    tool: Option<String>,
    tape: StepTape,
}

/// A tool call whose result is still to come.
#[derive(Debug)]
struct Pending {
    /// Its item, as an index into [`Child::items`].
    item: usize,
    /// Which step of all on the tape it is ([`StepTape::push`]).
    nth: u32,
    step: Step,
}

impl Child {
    /// The transcript of conversation `conversation`, its items in `scope`.
    pub fn new(conversation: &str, scope: ScopeId) -> Self {
        Self {
            conversation: conversation.to_owned(),
            scope,
            items: Vec::new(),
            pending: VecDeque::new(),
            read: 0,
            messages: 0,
            last_ms: None,
            open: false,
            first_ms: None,
            turn_end_ms: None,
            model: None,
            failure: None,
            cancelled: false,
            calls: 0,
            tool: None,
            tape: StepTape::default(),
        }
    }

    /// Puts its items in `scope`.
    pub fn set_scope(&mut self, scope: &ScopeId) {
        if self.scope != *scope {
            self.scope = scope.clone();
            for item in &mut self.items {
                item.scope = scope.clone();
            }
        }
    }

    /// Its items, in the order its steps made them.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Whether it has read a step, ended its latest turn and started no
    /// other.
    pub fn settled(&self) -> bool {
        self.read > 0 && !self.open
    }

    /// Its latest turn failed, with the message agy gave, if any.
    pub fn failure(&self) -> Option<Option<&str>> {
        self.failure.as_ref().map(Option::as_deref)
    }

    /// Its latest turn was cancelled.
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    /// The model its latest model call ran on.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// When its first step was written, and when its latest turn ended.
    pub fn first_ms(&self) -> Option<i64> {
        self.first_ms
    }

    pub fn turn_end_ms(&self) -> Option<i64> {
        self.turn_end_ms
    }

    /// The tool calls it has made.
    pub fn calls(&self) -> u32 {
        self.calls
    }

    /// Its tool calls one by one: under way while their result is to
    /// come, then done or failed as it says.
    pub fn tape(&self) -> &StepTape {
        &self.tape
    }

    /// The name its latest tool call shows by.
    pub fn tool(&self) -> Option<&str> {
        self.tool.as_deref()
    }

    /// Reads the next line of its transcript, written as `transcript`. A
    /// line that isn't a step is skipped.
    pub fn line(&mut self, line: &[u8], transcript: Transcript) {
        if let Some(step) = transcript::Step::decode(line) {
            self.step(&step, transcript);
        }
    }

    /// Reads its next step.
    pub fn step(&mut self, step: &transcript::Step<'_>, transcript: Transcript) {
        let index = step.step_index().unwrap_or(self.read);
        self.read += 1;
        let at = step.at_ms();
        self.first_ms = self.first_ms.or(at);
        self.last_ms = at.or(self.last_ms);
        let kind = step.kind.as_deref().unwrap_or_default();
        if step.is_model_call() {
            self.model_call(step, index, at, transcript);
        } else if kind == "ERROR_MESSAGE" {
            self.settle_pending(ToolOutcome::Interrupted, at);
            let message = [&step.error, &step.content]
                .into_iter()
                .flatten()
                .map(|t| t.trim().to_owned())
                .find(|t| !t.is_empty());
            self.end_turn(at);
            self.failure = Some(message);
        } else if kind == "CHECKPOINT" {
        } else if step.source.as_deref() == Some("MODEL") {
            self.result(step, at);
        } else {
            // Input to it: an assignment, a message, a prompt.
            self.open = true;
            self.failure = None;
            self.cancelled = false;
            let text = match step.is_user_input() {
                true => step.user_request().map(str::trim),
                false => step.content.as_deref().and_then(message_text),
            };
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                self.messages += 1;
                // The first is its brief, which its launch shows.
                if self.messages > 1 {
                    self.push(
                        index,
                        0,
                        ItemBody::UserMessage {
                            text: text.to_owned(),
                            action: None,
                            attachments: Vec::new(),
                            source: None,
                            steers: None,
                        },
                    );
                }
            }
        }
    }

    fn model_call(
        &mut self,
        step: &transcript::Step<'_>,
        index: u64,
        at: Option<i64>,
        t: Transcript,
    ) {
        if let Some(model) = step.model.as_deref().filter(|m| !m.trim().is_empty()) {
            self.model = Some(model.to_owned());
        }
        // The model went on, so every call it made before returned.
        self.settle_pending(ToolOutcome::Success, at);
        if step.status.as_deref() == Some("CANCELED") {
            self.cancelled = true;
            self.end_turn(at);
            return;
        }
        let text = |t: &Option<std::borrow::Cow<'_, str>>| {
            (t.as_deref())
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
        };
        if let Some(text) = text(&step.thinking) {
            self.push(index, THINKING, ItemBody::Reasoning { text });
        }
        if let Some(text) = text(&step.content) {
            self.push(
                index,
                REPLY,
                ItemBody::AssistantText {
                    text,
                    resume_at: None,
                },
            );
        }
        let calls: Vec<(String, Value)> = match step.tool_calls(t) {
            Some(ToolCalls::Calls(calls)) => calls
                .into_iter()
                .map(|c| (c.name, Value::Object(c.args)))
                .collect(),
            Some(text @ ToolCalls::Text(_)) => (text.names().into_iter())
                .map(|name| (name, json!({})))
                .collect(),
            None => Vec::new(),
        };
        if calls.is_empty() {
            self.end_turn(at);
            return;
        }
        self.open = true;
        for (n, (name, args)) in (0..).zip(calls) {
            let id = ItemId::transcript_step(&self.conversation, index, CALLS + n);
            let call = json!({"toolCallId": id.as_str(), "name": name, "rawInput": args});
            let body = Agy.tool(&call);
            let step = Step {
                kind: crate::step_kind(&name),
                state: StepState::Running,
            };
            self.tool = Some(match &body {
                ItemBody::ToolCall { name, .. } => name.clone(),
                _ => name,
            });
            self.calls += 1;
            self.push(index, CALLS + n, body);
            self.pending.push_back(Pending {
                item: self.items.len() - 1,
                nth: self.tape.push(step),
                step,
            });
        }
    }

    /// The result of the call made first of those still to return.
    fn result(&mut self, step: &transcript::Step<'_>, at: Option<i64>) {
        let Some(call) = self.pending.pop_front() else {
            return;
        };
        let failed = step.status.as_deref() == Some("ERROR");
        let output = match (&step.error, &step.content) {
            (Some(error), _) if failed && !error.trim().is_empty() => error.as_ref(),
            (_, Some(content)) => content.as_ref(),
            _ => "",
        };
        let (preview, _) = chasm_model::preview(without_times(output));
        let result = ToolResult {
            outcome: match failed {
                true => ToolOutcome::Error,
                false => ToolOutcome::Success,
            },
            preview: preview.to_owned(),
            full: None,
            exit_code: step.exit_code.and_then(|c| i32::try_from(c).ok()),
            patch: Vec::new(),
            images: Vec::new(),
        };
        self.finish(&call, result, at);
    }

    fn end_turn(&mut self, at: Option<i64>) {
        self.open = false;
        self.failure = None;
        self.turn_end_ms = at.or(self.turn_end_ms);
        self.settle_pending(ToolOutcome::Interrupted, at);
    }

    /// Ends each call still to return as `outcome`, with no output.
    fn settle_pending(&mut self, outcome: ToolOutcome, at: Option<i64>) {
        while let Some(call) = self.pending.pop_front() {
            let result = ToolResult {
                outcome,
                preview: String::new(),
                full: None,
                exit_code: None,
                patch: Vec::new(),
                images: Vec::new(),
            };
            self.finish(&call, result, at);
        }
    }

    fn finish(&mut self, call: &Pending, mut outcome: ToolResult, at: Option<i64>) {
        if let Some(ItemBody::ToolCall { tool, input, .. }) =
            self.items.get(call.item).map(|item| &item.body)
        {
            outcome.images = chasm_model::read_image(*tool, input, outcome.outcome);
        }
        let state = match outcome.outcome {
            ToolOutcome::Success => StepState::Done,
            _ => StepState::Failed,
        };
        let step = Step { state, ..call.step };
        self.tape.set(call.nth, step.kind, step);
        let Some(item) = self.items.get_mut(call.item) else {
            return;
        };
        match &mut item.body {
            ItemBody::ToolCall {
                result, ended_ms, ..
            }
            | ItemBody::Subagent {
                result, ended_ms, ..
            } => {
                *result = Some(outcome);
                *ended_ms = at;
            }
            _ => {}
        }
    }

    fn push(&mut self, step: u64, part: u32, body: ItemBody) {
        self.items.push(Item {
            id: ItemId::transcript_step(&self.conversation, step, part),
            scope: self.scope.clone(),
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: self.last_ms.unwrap_or_default(),
            body,
        });
    }
}

/// The text of the message a system message carries to the subagent:
/// `[Message] timestamp=… sender=… priority=… content=<text>`, in a
/// `<SYSTEM_MESSAGE>` envelope. `None` for any other system message.
fn message_text(content: &str) -> Option<&str> {
    let rest = &content[content.find(MESSAGE)?..];
    let text = &rest[rest.find(CONTENT)? + CONTENT.len()..];
    let text = text.rfind(MESSAGE_END).map_or(text, |end| &text[..end]);
    Some(text.trim())
}

/// A tool's result without the lines saying when it ran.
fn without_times(output: &str) -> &str {
    let mut rest = output;
    while RAN_AT.iter().any(|p| rest.starts_with(p)) {
        rest = rest.find('\n').map_or("", |end| &rest[end + 1..]);
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_its_text_out_of_its_envelope() {
        let content = "The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n\
            <SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-14T16:13:28Z sender=p \
            priority=MESSAGE_PRIORITY_HIGH content=Audit it.\n\nReport back.\n</SYSTEM_MESSAGE>";
        assert_eq!(message_text(content), Some("Audit it.\n\nReport back."));
        assert_eq!(message_text("<SYSTEM_MESSAGE>Idle.</SYSTEM_MESSAGE>"), None);
    }

    #[test]
    fn a_result_drops_the_times_it_ran_at() {
        assert_eq!(
            without_times("Created At: a\nCompleted At: b\nCommand exited with code 0."),
            "Command exited with code 0."
        );
        assert_eq!(without_times("Created At: a"), "");
        assert_eq!(without_times("plain"), "plain");
    }
}
