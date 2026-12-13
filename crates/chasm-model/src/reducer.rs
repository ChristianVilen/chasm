//! The reducer: folds [`CanonicalEvent`]s into items and a [`LiveState`].
//!
//! Pure: no I/O, no clocks, nothing provider-specific. The caller supplies
//! each event's [`Evidence`], and every output is a function of the events
//! and their evidence alone, so a rebuild yields the same items, ordinals and
//! state.
//!
//! # Memory and checkpoints
//!
//! [`State`] holds only items the reducer can still change: streaming items,
//! tool calls and subagents awaiting their result, and requests awaiting an
//! answer, and interrupted items that can still receive a final payload.
//! Every other item has been handed to the caller as an
//! [`ItemChange::Upsert`] and is never needed again.
//!
//! A point where [`State::at_watermark`] holds has no streaming item, so
//! every item emitted so far is in a committable form. Items that may still
//! change there, such as a tool call awaiting its result, a background
//! subagent or an unanswered request, are complete and held in `State`, so
//! a checkpoint can be taken while a background task runs.
//! The caller may checkpoint there: commit the non-streaming upserts and the
//! serialized `State` together, then later deserialize it and fold the
//! evidence after that point. The result equals folding everything in one go.
//! A checkpoint is keyed by the reducer version, not a wire format.
//!
//! # Item fields the reducer owns
//!
//! An item's `turn` is the turn running when the reducer first saw it,
//! or the explicit turn on a standalone completion. Once
//! an item has started, its scope, start time and attached task and result
//! survive its [`CanonicalEvent::ItemCompleted`], which otherwise replaces
//! it whole; an item completed without a start keeps the completion's
//! `at_ms`. Requests, notices and raw items come only from their own events.
//!
//! A tool call's `ended_ms` is the evidence time of its result, or of the
//! turn or run that ended first, and its `live_tail` is the latest
//! [`CanonicalEvent::ToolProgress`] until its result comes. A call cut
//! short keeps that tail as its result's preview when the result has none.
//!
//! A subagent's `ended_ms` is the evidence time of what finished it: its
//! result, or, for one whose task still runs when its result comes or
//! that runs in the background with no result, the task's end, until
//! which it stays open. A turn or run ending first ends it then;
//! a run closed by a later run's start, with no end of its own recorded,
//! leaves no time. A detached subagent ([`AgentInfo::detached`]) whose
//! launch succeeded closes with its result and no end: what it does next
//! isn't in the evidence.
//!
//! [`AgentInfo::detached`]: crate::AgentInfo::detached
//!
//! # Subagents
//!
//! A subagent is its task: the [`TaskId`] names its
//! [`TaskState`], its launch item's `task`, its scope and its report, and
//! the task's status is its only lifecycle. Its launch item and its
//! report record how that ended, once, when it does.
//!
//! A subagent reports in one of two places. One whose call returns its
//! report has it as its launch item's `result`: a foreground subagent,
//! and any whose harness gives the launch item a result before its task
//! ends. One that runs in the background ([`TaskState::backgrounded`])
//! and has no result when its task ends gets a report item
//! ([`ItemBody::SubagentReport`]) there instead: a new item, last in the
//! timeline as it stands and in no turn, whatever turn runs. Its launch
//! item ends with it, with a result that has no text and tells how the
//! task ended, and names the report ([`AgentInfo::report`]). A subagent
//! gets one report in a run, and with it its task has ended for good: an
//! update of the task after it changes neither the report nor the task's
//! status. A launch item its task names before it comes ends as the
//! report says, whatever result it brings. One that told its end in a
//! result of its own before its reported task named it stays apart from
//! the task and the report, as one that had closed by then does.
//!
//! [`CanonicalEvent::SubagentReported`] fills the report in place, at its
//! position, whether it comes before the task's end or after. A run's end
//! stops its subagents and makes no report: their launch items end
//! interrupted, as every open call does.
//!
//! A task's model and agent type follow its launch item's
//! ([`TaskState::model`]), and [`CanonicalEvent::SubagentInfo`] and a
//! launch item's later completions add to what its [`AgentInfo`] tells
//! without dropping what they leave out. A report follows its launch
//! item the same way, whichever comes first, and is told what is learned
//! of a launch item that has ended.
//!
//! A task's end ends what it left open: the items streaming in its
//! scope, and the requests attributed to it, which expire. One opened
//! for it after that stays open, as any the agent is asked does.
//!
//! A task's steps ([`TaskState::tape`]) are told one by one
//! ([`CanonicalEvent::TaskStep`]), each by its tool call's item. A step
//! an open approval names waits ([`StepState::Waiting`]) until the
//! approval is answered, whichever of the two comes first, and is
//! [`StepState::Denied`] once that is. The steps go with the task's
//! stats to what tells how it ended: its report, or its launch item
//! while that is open, for one that reports in its result or that its
//! run's end stops. Stats told of such a subagent before its launch
//! item is there are held for it. The ended task keeps its latest steps
//! only ([`STEP_TAPE_ENDED_MAX`]).
//!
//! A call awaiting its result in the scope of a subagent that has ended
//! stays open as one of the agent's own does past its turn: its
//! subagent's end, not the call, tells that nothing runs there.
//!
//! [`AgentInfo`]: crate::AgentInfo
//! [`AgentInfo::report`]: crate::AgentInfo::report
//!
//! # Run fencing
//!
//! An event applies only while a run is running, and only if its evidence
//! and any run-scoped ID it carries (a turn, a request) belong to that run.
//! [`CanonicalEvent::RunStarted`] starts a later run instead, and
//! [`CanonicalEvent::Raw`] also applies after the latest run ends. So chasmd
//! folds a run's `RunStarted` before any other evidence of it. A run never runs again once it ends or a later run
//! starts, so replaying a closed run's evidence changes nothing: it can't
//! reopen a request, restart a turn or re-emit an item. Within a run, an item
//! or request that has closed ignores later events that would reopen it.
//!
//! Item IDs are unique within a session: every ID but a user message's names
//! its run (see [`ItemId`]), and the caller drops a later run's replay of a
//! user message. The reducer remembers closed items only until the next run
//! starts, so it relies on that: an ID reused by a later run's evidence would
//! emit a second item with a new [`ItemSeq`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::event::{CanonicalEvent, Delta, Request, Resolution, RunOutcome, TurnOutcome};
use crate::id::TaskId;
use crate::id::{AtKind, ItemId, RunSeq, ScopeId, TurnId};
use crate::item::{
    AgentInfo, Item, ItemBody, ItemKind, ItemStatus, Notice, SubagentOutcome, SubagentStats,
    ToolOutcome, ToolResult,
};
use crate::live::{
    LiveState, OpenRequest, PlanUsage, RateLimitEpisode, RateLimitInfo, RunState,
    STEP_TAPE_ENDED_MAX, STEP_TAPE_MAX, Step, StepKind, StepState, StepTape, TaskKind,
    TaskProgress, TaskState, TaskStatus, TurnEnd, TurnState, WorkClock,
};
use crate::partial_json::partial_object;
use crate::spool::{SpoolFile, SpoolPos};

mod todos;

/// Bound on a raw item's preview, in UTF-8 bytes.
pub const RAW_PREVIEW_BYTES: usize = 2048;

/// Where and when an event's evidence was observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// The evidence the event came from: its run is the run the event
    /// belongs to. Items the reducer creates itself, such as notices, are
    /// keyed by it.
    pub pos: SpoolPos,
    /// Unix milliseconds from `out.idx`, `in.log` or `life.log`.
    pub at_ms: i64,
}

/// An item's ordinal in its session, assigned by the reducer when it first
/// sees the item. Increasing in timeline order across all scopes and never
/// reused, so it can serve as the item's timeline position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemSeq(pub u64);

/// A change to the transcript.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "Item outgrows the lint's limit only where serde_json's preserve_order \
              feature is on, as in the GPUI graph; most changes are upserts anyway"
)]
pub enum ItemChange {
    /// The whole item, new or changed. An item keeps its `seq` for good. One
    /// whose status isn't [`ItemStatus::Streaming`] is in a form that may be
    /// committed; a later upsert of the same ID replaces it.
    Upsert { seq: ItemSeq, item: Item },
    /// Text appended to a streaming assistant text or reasoning item.
    /// `base_len` is the text's length before it, in UTF-8 bytes.
    Append {
        id: ItemId,
        scope: ScopeId,
        base_len: usize,
        text: String,
    },
}

/// The reducer's state for one session. See the module docs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    live: LiveState,
    #[serde(default)]
    next_seq: u64,
    /// Items that may still change, in `seq` order.
    #[serde(default)]
    open: Vec<OpenItem>,
    /// Items of the current run that can no longer change.
    #[serde(default)]
    closed: BTreeSet<ItemId>,
    /// Interrupted items retain their position and preview for a late completion.
    #[serde(default)]
    interrupted: BTreeMap<ItemId, OpenItem>,
    /// Turns a steer superseded that haven't ended, oldest first, with the
    /// provider's name for each. A steer the agent refuses ends its own
    /// turn, and the turn it superseded runs on.
    #[serde(default)]
    replaced: Vec<(TurnState, Option<String>)>,
    /// The current run's subagent reports, by task, each kept with its
    /// position for evidence that fills it later.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reports: BTreeMap<TaskId, OpenItem>,
    /// What subagents of the current run reported before their task's end
    /// made their report item.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reported: BTreeMap<TaskId, Reported>,
    /// The steps of running tasks still under way, by task and by the
    /// step's item.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    steps: BTreeMap<TaskId, BTreeMap<ItemId, UnderWay>>,
}

/// A step under way on its task's tape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct UnderWay {
    /// Which step of all the task took it is ([`StepTape::push`]).
    nth: u32,
    /// The kind it is counted as.
    kind: StepKind,
}

/// Report evidence held for a subagent whose report item isn't made yet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Reported {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "SubagentStats::is_empty")]
    stats: SubagentStats,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct OpenItem {
    seq: ItemSeq,
    item: Item,
    /// A streaming call's input JSON so far.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    partial_input: String,
}

impl OpenItem {
    fn is_streaming(&self) -> bool {
        self.item.status == ItemStatus::Streaming
    }

    fn upsert(&self) -> ItemChange {
        ItemChange::Upsert {
            seq: self.seq,
            item: self.item.clone(),
        }
    }

    fn into_upsert(self) -> ItemChange {
        ItemChange::Upsert {
            seq: self.seq,
            item: self.item,
        }
    }
}

impl State {
    pub fn live(&self) -> &LiveState {
        &self.live
    }

    /// The items that may still change, with their ordinals, in `seq`
    /// order: streaming items, and complete ones awaiting a result or an
    /// answer. A view of the transcript overlays them on what was committed.
    pub fn open_items(&self) -> impl Iterator<Item = (ItemSeq, &Item)> {
        self.open.iter().map(|o| (o.seq, &o.item))
    }

    /// Puts `items` first in the timeline, as they are, before any
    /// evidence. A fork's note titles the session after the one it
    /// forked, `<title> (fork)`, and a handover's after the one handed
    /// over, `<title>`; otherwise the first user message does.
    pub fn seed(&mut self, items: Vec<Item>) -> Vec<ItemChange> {
        assert_eq!(self.next_seq, 0, "seeded after other items");
        let title = items.iter().find_map(|item| match &item.body {
            ItemBody::Notice {
                notice: Notice::Forked { title, .. },
            } => Some(title.as_ref().map(|t| format!("{t} (fork)"))),
            ItemBody::Notice {
                notice: Notice::HandedOver { title, .. },
            } => Some(title.clone()),
            _ => None,
        });
        if let Some(Some(title)) = title {
            self.live.first_prompt = Some(title);
        }
        items
            .into_iter()
            .map(|item| {
                if self.live.first_prompt.is_none()
                    && let ItemBody::UserMessage { text, .. } = &item.body
                {
                    self.live.first_prompt = crate::prompt_title(text);
                }
                let seq = ItemSeq(self.next_seq);
                self.next_seq += 1;
                ItemChange::Upsert { seq, item }
            })
            .collect()
    }

    /// No item is streaming: a safe point to checkpoint.
    pub fn at_watermark(&self) -> bool {
        !self.open.iter().any(OpenItem::is_streaming)
    }

    /// Folds one event and returns the item changes it causes, in order.
    pub fn apply(&mut self, ev: &Evidence, event: CanonicalEvent) -> Vec<ItemChange> {
        let out = self.fold(ev, event);
        if self.live.first_prompt.is_none() {
            self.live.first_prompt = out.iter().find_map(|change| match change {
                ItemChange::Upsert { item, .. }
                    if item.scope == (ScopeId::Main {}) && item.status != ItemStatus::Streaming =>
                {
                    match &item.body {
                        ItemBody::UserMessage {
                            text, attachments, ..
                        } => crate::prompt_title(text)
                            .or_else(|| attachments.first().map(|a| a.label())),
                        _ => None,
                    }
                }
                _ => None,
            });
        }
        let running = matches!(self.live.turn, TurnState::Running { .. });
        todos::clock(&mut self.live.todos, running, ev.at_ms);
        // A turn's clock runs while no request waits on the user in the
        // agent's way.
        let blocked = (self.live.open_requests.iter()).any(|r| self.live.blocks_agent(&r.req));
        if let TurnState::Running { work, .. } = &mut self.live.turn {
            if !blocked {
                work.resume(ev.at_ms);
            } else {
                work.pause(ev.at_ms);
            }
        }
        out
    }

    fn fold(&mut self, ev: &Evidence, event: CanonicalEvent) -> Vec<ItemChange> {
        let mut out = Vec::new();
        if let CanonicalEvent::Raw { at, json } = event {
            if self.latest_run() == Some(ev.pos.run) {
                self.raw(ev, at, json.0.get(), &mut out);
            }
            return out;
        }
        if let CanonicalEvent::RunStarted {
            run,
            provider_session,
        } = event
        {
            if run == ev.pos.run {
                self.run_started(ev, run, provider_session, &mut out);
            }
            return out;
        }
        let Some(run) = self.running_run().filter(|run| *run == ev.pos.run) else {
            return out;
        };
        match event {
            CanonicalEvent::RunStarted { .. } | CanonicalEvent::Raw { .. } => {
                unreachable!("handled above")
            }
            CanonicalEvent::TurnStarted { turn, cause } => {
                if turn.run == run && self.live.last_turn.is_none_or(|last| turn > last) {
                    let replaced = std::mem::replace(&mut self.live.turn, TurnState::Idle {});
                    if matches!(cause, crate::TurnCause::Steer { .. })
                        && matches!(replaced, TurnState::Running { .. })
                    {
                        self.replaced.push((replaced, self.live.native_turn.take()));
                    } else {
                        self.replaced.clear();
                        self.live.pending_steers.clear();
                    }
                    self.live.turn = TurnState::Running {
                        turn,
                        cause,
                        since_ms: ev.at_ms,
                        work: WorkClock::start(ev.at_ms),
                    };
                    self.live.last_turn = Some(turn);
                    self.live.last_worked_ms = None;
                    self.live.last_turn_error = None;
                    self.live.last_turn_end = None;
                    self.live.native_turn = None;
                }
            }
            CanonicalEvent::SteerPending { turn, action } => {
                if self.current_turn() == Some(turn) {
                    self.live.pending_steers.push(crate::PendingSteer {
                        turn,
                        action,
                        since_ms: ev.at_ms,
                    });
                }
            }
            CanonicalEvent::UserMessageRecorded { action } => {
                self.live.pending_steers.retain(|p| p.action != action);
            }
            CanonicalEvent::TurnNamed { turn, native } => {
                if matches!(self.live.turn, TurnState::Running { turn: t, .. } if t == turn) {
                    self.live.native_turn = Some(native);
                }
            }
            CanonicalEvent::TurnEnded { turn, outcome } => {
                self.turn_ended(ev, turn, outcome, &mut out);
            }
            CanonicalEvent::ItemStarted {
                id,
                kind,
                scope,
                parent,
            } => {
                if self.is_known(&id) {
                    return out;
                }
                let Some(body) = empty_body(kind) else {
                    return out;
                };
                let mut item = Item {
                    id,
                    scope,
                    parent,
                    turn: self.current_turn(),
                    status: ItemStatus::Streaming,
                    at_ms: ev.at_ms,
                    body,
                };
                self.link_task(&mut item);
                let id = item.id.clone();
                self.open_item(item, &mut out);
                // A launch item whose task reported before it started ends
                // as the report says, and streams on until its completion.
                self.name_task(&id, &mut out);
                let ix = self.open.len() - 1;
                if self.end_reported(ix) {
                    out.push(self.open[ix].upsert());
                }
            }
            CanonicalEvent::ItemDelta { id, delta } => {
                let Some(open) = self.open.iter_mut().find(|o| o.item.id == id) else {
                    return out;
                };
                if !open.is_streaming() {
                    return out;
                }
                let text = match delta {
                    Delta::Text { text } => text,
                    Delta::ToolInput { partial_json } => {
                        // The call's card fills in as its input streams;
                        // its completion carries the whole input.
                        let ItemBody::ToolCall { input, .. } = &mut open.item.body else {
                            return out;
                        };
                        open.partial_input.push_str(&partial_json);
                        if let Some(partial) = partial_object(&open.partial_input)
                            && partial != *input
                        {
                            *input = partial;
                            out.push(open.upsert());
                        }
                        return out;
                    }
                };
                if let ItemBody::AssistantText { text: buf, .. }
                | ItemBody::Reasoning { text: buf } = &mut open.item.body
                {
                    let base_len = buf.len();
                    buf.push_str(&text);
                    out.push(ItemChange::Append {
                        id,
                        scope: open.item.scope.clone(),
                        base_len,
                        text,
                    });
                } else if let ItemBody::Plan { markdown } = &mut open.item.body {
                    // Timeline appends only target assistant text and reasoning.
                    markdown.push_str(&text);
                    out.push(open.upsert());
                }
            }
            CanonicalEvent::ItemCompleted { item } => self.item_completed(ev, item, &mut out),
            CanonicalEvent::ItemResult { id, result } => {
                let Some(ix) = self.open.iter().position(|o| o.item.id == id) else {
                    return out;
                };
                let open = &mut self.open[ix];
                if !matches!(
                    open.item.body,
                    ItemBody::ToolCall { result: None, .. }
                        | ItemBody::Subagent { result: None, .. }
                ) {
                    return out;
                }
                set_result(&mut open.item, result);
                let background = task_runs(&self.live, &open.item);
                if !background {
                    self.keep_stats(ix);
                    finish(&mut self.open[ix].item, ev.at_ms);
                }
                let open = &self.open[ix];
                if open.is_streaming() || background {
                    // Kept for its completion, which carries it over, or
                    // its task's end.
                    out.push(open.upsert());
                } else {
                    self.close(ix, &mut out);
                }
            }
            CanonicalEvent::WorkObserved {} => {}
            CanonicalEvent::ToolProgress { id, tail } => {
                // A call whose input still streams hasn't started running.
                let Some(open) = self
                    .open
                    .iter_mut()
                    .find(|o| o.item.id == id && !o.is_streaming())
                else {
                    return out;
                };
                if let ItemBody::ToolCall {
                    live_tail,
                    result: None,
                    ..
                } = &mut open.item.body
                    && live_tail.as_ref() != Some(&tail)
                {
                    *live_tail = Some(tail);
                    out.push(open.upsert());
                }
            }
            CanonicalEvent::RequestOpened { id, req } => {
                let item_id = ItemId::request(&id);
                if id.run != run || self.is_known(&item_id) {
                    return out;
                }
                self.live.open_requests.push(OpenRequest {
                    id: id.clone(),
                    req: req.clone(),
                    opened_ms: ev.at_ms,
                });
                self.step_asked(&req, StepState::Running, StepState::Waiting);
                let item = Item {
                    id: item_id,
                    scope: ScopeId::Main {},
                    parent: None,
                    turn: self.current_turn(),
                    status: ItemStatus::Complete,
                    at_ms: ev.at_ms,
                    body: ItemBody::Request {
                        id,
                        req,
                        resolution: None,
                    },
                };
                self.open_item(item, &mut out);
            }
            CanonicalEvent::RequestResolved { id, how } => {
                let item_id = ItemId::request(&id);
                let Some(ix) = self.open.iter().position(|o| o.item.id == item_id) else {
                    return out;
                };
                let mut asked = None;
                if let ItemBody::Request {
                    req, resolution, ..
                } = &mut self.open[ix].item.body
                {
                    let to = match how {
                        Resolution::Denied { .. } => StepState::Denied,
                        _ => StepState::Running,
                    };
                    asked = Some((req.clone(), to));
                    *resolution = Some(how);
                }
                self.live.open_requests.retain(|r| r.id != id);
                if let Some((req, to)) = asked {
                    self.step_asked(&req, StepState::Waiting, to);
                }
                self.close(ix, &mut out);
            }
            CanonicalEvent::TaskUpdated { task } => self.task_updated(ev, task, &mut out),
            CanonicalEvent::TaskProgress { task, progress } => {
                self.task_progress(&task, progress);
            }
            CanonicalEvent::TaskStep {
                task,
                step,
                kind,
                state,
            } => self.task_step(&task, step, kind, state),
            CanonicalEvent::SubagentInfo { id, agent } => {
                self.subagent_info(&id, agent, &mut out);
            }
            CanonicalEvent::SubagentReported { task, text, stats } => {
                self.subagent_reported(&task, Reported { text, stats }, &mut out);
            }
            CanonicalEvent::Usage { usage } => self.live.usage = Some(usage),
            CanonicalEvent::Todos { op } => todos::apply(&mut self.live.todos, op, ev.at_ms),
            CanonicalEvent::Context {
                model,
                tokens,
                window,
            } => self.context(model, tokens, window),
            CanonicalEvent::Commands { commands } => self.live.commands = commands,
            CanonicalEvent::RulesAllowed { rules } => {
                for rule in rules {
                    if !self.live.allow_rules.contains(&rule) {
                        self.live.allow_rules.push(rule);
                    }
                }
            }
            CanonicalEvent::Models { models } => self.live.models = models,
            CanonicalEvent::ChoiceAnswered {} => self.live.choices_answered += 1,
            CanonicalEvent::AgentError { message } => {
                let turn = self.current_turn();
                self.notice(ev, Notice::Error { message }, turn, &mut out);
            }
            CanonicalEvent::Mode { mode } => self.live.mode = Some(mode),
            CanonicalEvent::Effort { effort } => self.live.effort = effort,
            CanonicalEvent::ModelSwitched { model } => {
                // A switch before the session's first turn, or to the
                // model it had, changes nothing it said.
                let changed = self.live.model.as_ref().is_some_and(|was| *was != model);
                if changed && self.live.last_turn.is_some() {
                    // Named as the agent lists it, if it lists its models.
                    let named = self.live.model_option(&model).map(|m| m.name.clone());
                    let notice = Notice::ModelChanged {
                        model: named.unwrap_or_else(|| model.clone()),
                    };
                    self.notice(ev, notice, self.current_turn(), &mut out);
                }
                self.context(Some(model), None, None);
            }
            CanonicalEvent::ContextSplit {
                tokens,
                system,
                window,
                compacts_at,
            } => {
                // It measured the turn before; a turn running since has
                // newer figures of its own.
                if matches!(self.live.turn, TurnState::Running { .. }) {
                    return out;
                }
                let context = self.live.context.get_or_insert_default();
                context.tokens = Some(tokens);
                context.system = Some(system);
                context.compacts_at = compacts_at;
                if window.is_some() {
                    context.window = window;
                }
            }
            CanonicalEvent::RateLimit { limit } => self.rate_limit(ev, run, limit),
            CanonicalEvent::Compacted {
                pre_tokens,
                post_tokens,
            } => {
                // What a compaction left is the context until the next call
                // measures it; without a figure it's unknown. Its split
                // isn't measured until the next turn ends.
                let context = self.live.context.get_or_insert_default();
                context.tokens = post_tokens;
                context.system = None;
                let notice = Notice::Compacted {
                    pre_tokens,
                    post_tokens,
                };
                self.end_compaction(ev, notice, &mut out);
            }
            CanonicalEvent::Compacting {} => {
                let id = ItemId::at(AtKind::Notice, &ev.pos);
                if !self.is_known(&id) && self.compaction().is_none() {
                    let item = Item {
                        id,
                        scope: ScopeId::Main {},
                        parent: None,
                        turn: self.current_turn(),
                        status: ItemStatus::Streaming,
                        at_ms: ev.at_ms,
                        body: ItemBody::Notice {
                            notice: Notice::Compacting {},
                        },
                    };
                    self.open_item(item, &mut out);
                }
            }
            CanonicalEvent::CompactFailed { message } => {
                self.end_compaction(ev, Notice::CompactFailed { message }, &mut out);
            }
            CanonicalEvent::ContextReset { cause } => {
                // The new conversation's size is unknown until it is
                // measured; the window and where it compacts stand.
                if let Some(context) = &mut self.live.context {
                    context.tokens = None;
                    context.system = None;
                }
                let notice = Notice::ContextReset { cause };
                self.notice(ev, notice, self.current_turn(), &mut out);
            }
            CanonicalEvent::Noted { notice } => {
                self.notice(ev, notice, self.current_turn(), &mut out);
            }
            CanonicalEvent::Goal { goal } => {
                // A report of what it already was, such as a resume's, or
                // of its usage alone, marks nothing in the transcript.
                let notice = match (&self.live.goal, &goal) {
                    (Some(was), None) => Some(Notice::Goal {
                        objective: was.objective.clone(),
                        status: None,
                    }),
                    (was, Some(now))
                        if was.as_ref().is_none_or(|was| {
                            was.objective != now.objective || was.status != now.status
                        }) =>
                    {
                        Some(Notice::Goal {
                            objective: now.objective.clone(),
                            status: Some(now.status),
                        })
                    }
                    _ => None,
                };
                self.live.goal = goal;
                if let Some(notice) = notice {
                    self.notice(ev, notice, self.current_turn(), &mut out);
                }
            }
            CanonicalEvent::Handshake { stage } => {
                self.live.handshake = Some(crate::RunHandshake { run, stage });
            }
            CanonicalEvent::RunEnded { outcome } => {
                let cut_turn = self.current_turn();
                let cut_tasks = self
                    .live
                    .tasks
                    .iter()
                    .any(|t| t.status == TaskStatus::Running);
                self.close_run(Some(ev.at_ms), &mut out);
                let notice = match &outcome {
                    // The conversation goes on in the next run as if it
                    // hadn't ended: nothing in it marks the stop.
                    RunOutcome::IdleStopped {} => None,
                    RunOutcome::Rewound {
                        rewind,
                        prompt,
                        files,
                        context,
                    } => Some(Notice::Rewound {
                        rewind: *rewind,
                        prompt: prompt.clone(),
                        files: files.clone(),
                        context: *context,
                    }),
                    _ => Some(Notice::RunEnded {
                        outcome: outcome.clone(),
                    }),
                };
                if let Some(notice) = notice {
                    self.notice(ev, notice, None, &mut out);
                }
                self.live.run = RunState::Ended {
                    run,
                    outcome,
                    at_ms: ev.at_ms,
                    cut_turn,
                    cut_tasks,
                };
            }
        }
        out
    }

    fn running_run(&self) -> Option<RunSeq> {
        match self.live.run {
            RunState::Running { run } => Some(run),
            _ => None,
        }
    }

    fn latest_run(&self) -> Option<RunSeq> {
        match self.live.run {
            RunState::NotStarted {} => None,
            RunState::Running { run } | RunState::Ended { run, .. } => Some(run),
        }
    }

    fn current_turn(&self) -> Option<TurnId> {
        match self.live.turn {
            TurnState::Running { turn, .. } => Some(turn),
            TurnState::Idle {} => None,
        }
    }

    fn is_known(&self, id: &ItemId) -> bool {
        self.closed.contains(id) || self.open.iter().any(|o| &o.item.id == id)
    }

    fn next_seq(&mut self) -> ItemSeq {
        let seq = ItemSeq(self.next_seq);
        self.next_seq += 1;
        seq
    }

    /// Emits a new item that can still change and keeps it.
    fn open_item(&mut self, item: Item, out: &mut Vec<ItemChange>) {
        let open = OpenItem {
            seq: self.next_seq(),
            item,
            partial_input: String::new(),
        };
        out.push(open.upsert());
        self.open.push(open);
    }

    /// Emits a new item that is final.
    fn final_item(&mut self, item: Item, out: &mut Vec<ItemChange>) {
        let seq = self.next_seq();
        self.record_closed(
            OpenItem {
                seq,
                item,
                partial_input: String::new(),
            },
            out,
        );
    }

    /// Emits the open item at `ix` in its final form and drops it.
    fn close(&mut self, ix: usize, out: &mut Vec<ItemChange>) {
        let open = self.open.remove(ix);
        self.record_closed(open, out);
    }

    fn record_closed(&mut self, open: OpenItem, out: &mut Vec<ItemChange>) {
        self.closed.insert(open.item.id.clone());
        if open.item.status == ItemStatus::Interrupted
            || matches!(&open.item.body, ItemBody::ToolCall { result: Some(result), .. }
                if result.outcome == ToolOutcome::Interrupted)
        {
            out.push(open.upsert());
            self.interrupted.insert(open.item.id.clone(), open);
        } else {
            out.push(open.into_upsert());
        }
    }

    fn run_started(
        &mut self,
        ev: &Evidence,
        run: RunSeq,
        provider_session: Option<String>,
        out: &mut Vec<ItemChange>,
    ) {
        // Again after a process that ran, not after one that never started.
        let restarted = matches!(
            &self.live.run,
            RunState::Ended { outcome, .. } if !matches!(outcome, RunOutcome::SpawnFailed { .. })
        );
        match self.live.run {
            // The same run again, such as its init frame after chasmd recorded
            // the spawn: only fills in what it reports.
            RunState::Running { run: current } if current == run => {
                if provider_session.is_some() {
                    self.live.provider_session = provider_session;
                }
                return;
            }
            RunState::Running { run: current } | RunState::Ended { run: current, .. }
                if run <= current =>
            {
                return;
            }
            RunState::Running { .. } => {
                // The previous run's end was never recorded. Close it without
                // inventing an outcome or a time.
                self.close_run(None, out);
            }
            _ => {}
        }
        self.live.run = RunState::Running { run };
        self.live.turn = TurnState::Idle {};
        self.live.native_turn = None;
        self.replaced.clear();
        self.live.pending_steers.clear();
        self.live.tasks.clear();
        // A new process starts in the agent's own mode and effort.
        self.live.mode = None;
        self.live.effort = None;
        self.live.choices_answered = 0;
        self.closed.clear();
        self.interrupted.clear();
        self.reports.clear();
        self.reported.clear();
        self.steps.clear();
        if provider_session.is_some() {
            self.live.provider_session = provider_session;
        }
        // A new process after an ended one: nothing the old one held
        // carries over but the conversation and what chasm gives it again.
        if restarted {
            let rules = self.live.allow_rules.clone();
            self.notice_as(AtKind::Restart, ev, Notice::Restarted { rules }, None, out);
        }
    }

    fn turn_ended(
        &mut self,
        ev: &Evidence,
        turn: TurnId,
        outcome: TurnOutcome,
        out: &mut Vec<ItemChange>,
    ) {
        // Only the running turn, or one a steer superseded, can end.
        let Some(current) = self.current_turn() else {
            return;
        };
        if turn > current || turn.run != current.run {
            return;
        }
        self.live.pending_steers.retain(|p| p.turn != turn);
        // A turn ending while an older one it superseded still runs is a
        // refused steer: the older turn goes on, and what the steer left open
        // belongs to it.
        let running_turn = |t: &TurnState| match t {
            TurnState::Running { turn, .. } => Some(*turn),
            TurnState::Idle {} => None,
        };
        let older = if turn < current {
            self.replaced.retain(|(t, _)| running_turn(t) != Some(turn));
            (self.replaced.iter())
                .filter_map(|(t, _)| running_turn(t))
                .filter(|t| *t < turn)
                .max()
        } else if let Some((resumed, native)) = self.replaced.pop() {
            self.live.turn = resumed;
            self.live.native_turn = native;
            running_turn(&self.live.turn)
        } else {
            None
        };
        let resumed_older = older.is_some();
        if let Some(back) = older {
            for open in &mut self.open {
                if open.item.turn == Some(turn) {
                    open.item.turn = Some(back);
                }
            }
        }
        // Main-scope items of the turn that never completed won't, nor will
        // a subagent of it still waiting for its result with no task
        // running. Subagent items may outlive the turn; their task's end
        // closes them, and one acknowledged as launched into the
        // background works on though its task isn't reported yet.
        let mut ix = 0;
        while !resumed_older && ix < self.open.len() {
            let open = &self.open[ix];
            let unfinished = open.is_streaming()
                || (matches!(open.item.body, ItemBody::Subagent { .. })
                    && awaiting_result(&open.item)
                    && !task_runs(&self.live, &open.item)
                    && !launched_in_background(&open.item));
            if unfinished
                && open.item.scope == (ScopeId::Main {})
                && open.item.turn.is_none_or(|t| t <= turn)
            {
                self.open[ix].item.status = ItemStatus::Interrupted;
                finish(&mut self.open[ix].item, ev.at_ms);
                self.close(ix, out);
            } else {
                ix += 1;
            }
        }
        if turn == current && !resumed_older {
            let since_ms = match self.live.turn {
                TurnState::Running { since_ms, .. } => since_ms,
                TurnState::Idle {} => ev.at_ms,
            };
            self.live.last_worked_ms = self.worked_ms(ev.at_ms);
            self.live.turn = TurnState::Idle {};
            self.live.native_turn = None;
            if let TurnOutcome::Error { message } = &outcome {
                self.live.last_turn_error = Some(message.clone());
            }
            self.live.last_turn_end = Some(TurnEnd {
                turn,
                outcome: outcome.clone(),
                since_ms,
                at_ms: ev.at_ms,
            });
        }
        match outcome {
            TurnOutcome::Completed {} => {}
            TurnOutcome::Interrupted {} => {
                self.notice(ev, Notice::Interrupted {}, Some(turn), out);
            }
            TurnOutcome::Error { message } => {
                self.notice(ev, Notice::Error { message }, Some(turn), out);
            }
            TurnOutcome::SignedOut {} => {
                self.notice(ev, Notice::SignedOut {}, Some(turn), out);
            }
        }
    }

    /// Keeps the provider's latest report, and opens, extends or ends the
    /// run's rejection episode. A rejection once a known reset time has
    /// passed starts another; a status this doesn't know leaves it.
    fn rate_limit(&mut self, ev: &Evidence, run: RunSeq, limit: RateLimitInfo) {
        match limit.status.as_str() {
            "rejected" => match &mut self.live.rate_limit_rejection {
                Some(episode) if episode.active_at(ev.at_ms) => {
                    if limit.resets_at_ms.is_some() {
                        episode.resets_at_ms = limit.resets_at_ms;
                    }
                }
                slot => {
                    *slot = Some(RateLimitEpisode {
                        run,
                        offset: ev.pos.offset,
                        since_ms: ev.at_ms,
                        resets_at_ms: limit.resets_at_ms,
                    });
                }
            },
            "allowed" | "allowed_warning" => self.live.rate_limit_rejection = None,
            _ => {}
        }
        if !limit.windows.is_empty() {
            self.live.plan_usage = Some(PlanUsage {
                at_ms: ev.at_ms,
                windows: limit.windows,
            });
        }
    }

    fn context(&mut self, model: Option<String>, tokens: Option<u64>, window: Option<u64>) {
        if let Some(model) = model
            && self.live.model.as_ref() != Some(&model)
        {
            // Another model's window and breakdown don't apply; the
            // context it holds still does.
            self.live.model = Some(model);
            if let Some(context) = &mut self.live.context {
                context.window = None;
                context.system = None;
                context.compacts_at = None;
            }
        }
        if tokens.is_none() && window.is_none() {
            return;
        }
        let context = self.live.context.get_or_insert_default();
        if tokens.is_some() {
            context.tokens = tokens;
        }
        if window.is_some() {
            context.window = window;
        }
    }

    fn item_completed(&mut self, ev: &Evidence, mut item: Item, out: &mut Vec<ItemChange>) {
        // Requests, notices and raw items come only from their own events.
        let reducer_owned = matches!(
            item.body,
            ItemBody::Request { .. }
                | ItemBody::Notice { .. }
                | ItemBody::Raw { .. }
                | ItemBody::SubagentReport { .. }
        );
        if reducer_owned {
            return;
        }
        if let ItemBody::Subagent { agent, .. } = &mut item.body {
            // The reducer's alone.
            agent.report = None;
        }
        let explicit_turn = item
            .turn
            .filter(|t| t.run == ev.pos.run && self.live.last_turn.is_some_and(|last| *t <= last));
        if self.closed.contains(&item.id) {
            if explicit_turn.is_some() && explicit_turn != self.current_turn() {
                self.complete_interrupted(item, out);
            }
            return;
        }
        if item.status == ItemStatus::Streaming {
            item.status = ItemStatus::Complete;
        }
        self.link_task(&mut item);
        match self.open.iter().position(|o| o.item.id == item.id) {
            Some(ix) => {
                let open = &mut self.open[ix];
                if !open.is_streaming() {
                    // Already complete, awaiting a result or an answer. A
                    // call's provider may still revise what it describes
                    // until the result comes.
                    match (&mut open.item.body, item.body) {
                        (
                            ItemBody::ToolCall {
                                tool,
                                name,
                                input,
                                result: None,
                                ..
                            },
                            ItemBody::ToolCall {
                                tool: new_tool,
                                name: new_name,
                                input: new_input,
                                ..
                            },
                        ) if *tool != new_tool || *name != new_name || *input != new_input => {
                            *tool = new_tool;
                            *name = new_name;
                            *input = new_input;
                        }
                        (
                            ItemBody::Subagent {
                                description,
                                prompt,
                                agent,
                                result: None,
                                ..
                            },
                            ItemBody::Subagent {
                                description: new_description,
                                prompt: new_prompt,
                                agent: new_agent,
                                ..
                            },
                        ) => {
                            // What the completion leaves out of the agent
                            // stays as it was told before.
                            let mut merged = agent.clone();
                            merged.merge(new_agent);
                            if *description == new_description
                                && *prompt == new_prompt
                                && *agent == merged
                            {
                                return;
                            }
                            *description = new_description;
                            *prompt = new_prompt;
                            *agent = merged;
                        }
                        _ => return,
                    }
                    out.push(open.upsert());
                    self.name_task(&item.id, out);
                    return;
                }
                // The completed body replaces the streamed one; where the item
                // sits, when it started and what was already attached stay.
                item.scope = open.item.scope.clone();
                item.parent = item.parent.or_else(|| open.item.parent.clone());
                item.turn = open.item.turn;
                item.at_ms = open.item.at_ms;
                carry_attachments(&open.item.body, &mut item.body);
                open.item = item;
                open.partial_input = String::new();
                self.completed(ix, ev.at_ms, out);
            }
            None => {
                item.turn = explicit_turn.or_else(|| self.current_turn());
                if let ItemBody::ToolCall {
                    live_tail,
                    ended_ms,
                    ..
                } = &mut item.body
                {
                    // The reducer's alone.
                    *live_tail = None;
                    *ended_ms = None;
                }
                // Its place in the timeline first, then what is already
                // known of its end.
                let seq = self.next_seq();
                self.open.push(OpenItem {
                    seq,
                    item,
                    partial_input: String::new(),
                });
                self.completed(self.open.len() - 1, ev.at_ms, out);
            }
        }
    }

    /// Settles open item `ix`, which has just taken its completed form:
    /// what is already known of its end ends it, and it stays open only
    /// for a result or a task still to come.
    fn completed(&mut self, ix: usize, at_ms: i64, out: &mut Vec<ItemChange>) {
        let id = self.open[ix].item.id.clone();
        self.name_task(&id, out);
        if !self.end_reported(ix) {
            // Its task ended before it came, with no report to make.
            let ended = match &self.open[ix].item.body {
                ItemBody::Subagent {
                    task: Some(task),
                    agent,
                    ..
                } => {
                    agent.report.is_none()
                        && (self.live.task(task)).is_some_and(|t| t.status != TaskStatus::Running)
                }
                _ => false,
            };
            if ended {
                self.keep_stats(ix);
            }
        }
        let background = task_runs(&self.live, &self.open[ix].item);
        let open = &mut self.open[ix];
        if !awaiting_result(&open.item) && !background {
            finish(&mut open.item, at_ms);
        }
        if awaiting_result(&open.item) || background {
            out.push(open.upsert());
        } else {
            self.close(ix, out);
        }
    }

    fn complete_interrupted(&mut self, mut item: Item, out: &mut Vec<ItemChange>) {
        let Some(old) = self.interrupted.get(&item.id) else {
            return;
        };
        if old.item.body.kind() != item.body.kind() || item.status != ItemStatus::Complete {
            return;
        }
        if let (
            ItemBody::ToolCall {
                result: before,
                ended_ms: end,
                ..
            },
            ItemBody::ToolCall {
                result: Some(after),
                ended_ms,
                live_tail,
                ..
            },
        ) = (&old.item.body, &mut item.body)
        {
            if after.preview.is_empty()
                && let Some(before) = before
            {
                after.preview.clone_from(&before.preview);
            }
            *ended_ms = *end;
            *live_tail = None;
        } else if matches!(item.body, ItemBody::ToolCall { .. }) {
            return;
        }
        // One its report ended stays ended as the report says.
        if let ItemBody::Subagent { agent, .. } = &old.item.body
            && agent.report.is_some()
        {
            carry_attachments(&old.item.body, &mut item.body);
        }
        item.turn = old.item.turn;
        item.at_ms = old.item.at_ms;
        item.scope = old.item.scope.clone();
        item.parent = old.item.parent.clone();
        let id = item.id.clone();
        out.push(ItemChange::Upsert { seq: old.seq, item });
        self.interrupted.remove(&id);
    }

    fn task_updated(&mut self, ev: &Evidence, task: TaskState, out: &mut Vec<ItemChange>) {
        if let Some(item_id) = &task.item
            && !self.reported_apart(item_id, &task.id)
            && let Some(open) = self.open.iter_mut().find(|o| &o.item.id == item_id)
            && let ItemBody::Subagent {
                task: slot @ None, ..
            } = &mut open.item.body
        {
            *slot = Some(task.id.clone());
            out.push(open.upsert());
        }
        let id = task.id.clone();
        // A report tells how its subagent ended, once: its task stays
        // ended as it says.
        let settled = self.reports.contains_key(&id);
        match self.live.tasks.iter_mut().find(|t| t.id == task.id) {
            Some(slot) => {
                let status = if settled { slot.status } else { task.status };
                let description = if task.description.is_empty() {
                    std::mem::take(&mut slot.description)
                } else {
                    task.description.clone()
                };
                let item = task.item.clone().or_else(|| slot.item.take());
                let started_ms = slot.started_ms.or(task.started_ms);
                let parent = task.parent.clone().or_else(|| slot.parent.take());
                let model = task.model.clone().or_else(|| slot.model.take());
                let agent_type = task.agent_type.clone().or_else(|| slot.agent_type.take());
                let mut progress = std::mem::take(&mut slot.progress);
                // An ended task's progress is its last.
                if slot.status == TaskStatus::Running || status == TaskStatus::Running {
                    progress.merge(task.progress.clone());
                }
                let tape = std::mem::take(&mut slot.tape);
                // What made its report stays what it was.
                let (kind, backgrounded) = match settled {
                    true => (slot.kind, slot.backgrounded),
                    false => (task.kind, task.backgrounded),
                };
                *slot = TaskState {
                    kind,
                    backgrounded,
                    description,
                    status,
                    item,
                    started_ms,
                    parent,
                    model,
                    agent_type,
                    progress,
                    tape,
                    ..task
                };
            }
            None => {
                let mut progress = TaskProgress::default();
                progress.merge(task.progress.clone());
                self.live.tasks.push(TaskState {
                    started_ms: task.started_ms.or(Some(ev.at_ms)),
                    progress,
                    tape: StepTape::default(),
                    ..task
                });
            }
        }
        if let Some(ix) = self.launch_of(&id) {
            let launch = self.open[ix].item.id.clone();
            self.name_task(&launch, out);
            // A launch item its task names only now, its report made.
            if self.end_reported(ix) {
                if self.open[ix].is_streaming() {
                    out.push(self.open[ix].upsert());
                } else {
                    self.close(ix, out);
                }
            }
        }
        let task = self.live.task(&id).expect("just kept").clone();
        if settled || task.status == TaskStatus::Running {
            return;
        }
        self.task_ended(ev, &task, out);
        // What tells how it ended has its tape whole by now.
        if let Some(slot) = self.live.tasks.iter_mut().find(|t| t.id == id) {
            slot.tape.keep_last(STEP_TAPE_ENDED_MAX);
        }
    }

    /// Ends what task `task`, which has ended and has no report item,
    /// leaves open, and tells how it ended where that is told: on its
    /// launch item, or on the report item made here.
    fn task_ended(&mut self, ev: &Evidence, task: &TaskState, out: &mut Vec<ItemChange>) {
        let id = task.id.clone();
        self.steps.remove(&id);
        // A finished subagent streams nothing more, and nothing it asked
        // can be answered.
        let scope = ScopeId::Agent { task: id.clone() };
        self.interrupt_streaming(ev.at_ms, |item| item.scope == scope, out);
        self.expire_requests_of(&id, out);
        let launch = self.launch_of(&id);
        // Whether its launch item has a result, and has ended with it.
        let reported = launch.and_then(|ix| match &self.open[ix].item.body {
            ItemBody::Subagent {
                result: Some(_),
                ended_ms,
                ..
            } => Some(ended_ms.is_some()),
            _ => None,
        });
        if let (Some(ix), Some(ended)) = (launch, reported) {
            if ended {
                self.reported.remove(&id);
                return;
            }
            // Held since its result, it ends with its task, and as its
            // task did: its result only said it started.
            if let ItemBody::Subagent {
                result: Some(result),
                ..
            } = &mut self.open[ix].item.body
            {
                match task.status {
                    TaskStatus::Failed => result.outcome = ToolOutcome::Error,
                    TaskStatus::Stopped => result.outcome = ToolOutcome::Interrupted,
                    TaskStatus::Running | TaskStatus::Completed => {}
                }
            }
            self.keep_stats(ix);
            finish(&mut self.open[ix].item, ev.at_ms);
            // One still streaming closes on its completion.
            if self.open[ix].is_streaming() {
                out.push(self.open[ix].upsert());
            } else {
                self.close(ix, out);
            }
            return;
        }
        if task.kind != TaskKind::Subagent {
            return;
        }
        // In the foreground its result is still to come, and one whose
        // launch item ended by itself has reported there.
        let ended_alone =
            launch.is_none() && (task.item.as_ref()).is_some_and(|item| self.closed.contains(item));
        if !task.backgrounded || ended_alone {
            match launch {
                Some(ix) if self.keep_stats(ix) => out.push(self.open[ix].upsert()),
                Some(_) => {}
                // Held for a launch item still to come.
                None if !ended_alone => {}
                None => {
                    self.reported.remove(&id);
                }
            }
            return;
        }
        let Some(outcome) = SubagentOutcome::of(task.status) else {
            return;
        };
        let report = ItemId::subagent_report(ev.pos.run, &id);
        let mut title = task.description.clone();
        let mut launch_id = task.item.clone();
        let mut output_file = None;
        if let Some(ix) = launch {
            let open = &mut self.open[ix];
            if let ItemBody::Subagent {
                description, agent, ..
            } = &open.item.body
            {
                if title.is_empty() {
                    title.clone_from(description);
                }
                output_file.clone_from(&agent.output_file);
            }
            launch_id = Some(open.item.id.clone());
            end_as(&mut open.item, outcome, &report, ev.at_ms);
            // One still streaming closes on its completion.
            if open.is_streaming() {
                out.push(open.upsert());
            } else {
                self.close(ix, out);
            }
        }
        let mut stats = SubagentStats {
            duration_ms: task.started_ms.map(|start| (ev.at_ms - start).max(0)),
            steps: task.progress.steps,
            tokens: task.progress.tokens,
            tape: task.tape.clone(),
            ..SubagentStats::default()
        };
        let reported = self.reported.remove(&id).unwrap_or_default();
        stats.merge(reported.stats);
        let item = Item {
            id: report.clone(),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: ev.at_ms,
            body: ItemBody::SubagentReport {
                task: id.clone(),
                launch: launch_id,
                title,
                model: task.model.clone(),
                agent_type: task.agent_type.clone(),
                outcome,
                text: reported.text,
                stats,
                output_file,
            },
        };
        let open = OpenItem {
            seq: self.next_seq(),
            item,
            partial_input: String::new(),
        };
        self.closed.insert(report);
        out.push(open.upsert());
        self.reports.insert(id, open);
    }

    /// Where the open launch item of subagent `task` is.
    fn launch_of(&self, task: &TaskId) -> Option<usize> {
        self.open.iter().position(
            |o| matches!(&o.item.body, ItemBody::Subagent { task: Some(t), .. } if t == task),
        )
    }

    /// Gives open launch item `ix` what its subagent's work came to where
    /// no report item will: the stats held for it, under what the item
    /// was told itself, and its task's tape. Whether that changed the
    /// item.
    fn keep_stats(&mut self, ix: usize) -> bool {
        let ItemBody::Subagent {
            task: Some(task),
            agent,
            ..
        } = &mut self.open[ix].item.body
        else {
            return false;
        };
        let mut stats = self.reported.remove(task).unwrap_or_default().stats;
        stats.merge((*agent.stats).clone());
        if let Some(task) = self.live.tasks.iter().find(|t| &t.id == task) {
            stats.merge(SubagentStats {
                tape: task.tape.clone(),
                ..SubagentStats::default()
            });
        }
        let changed = *agent.stats != stats;
        *agent.stats = stats;
        changed
    }

    /// Expires the open requests attributed to subagent `task`.
    fn expire_requests_of(&mut self, task: &TaskId, out: &mut Vec<ItemChange>) {
        let mut ix = 0;
        while ix < self.open.len() {
            match &mut self.open[ix].item.body {
                ItemBody::Request {
                    req, resolution, ..
                } if req.subagent() == Some(task) => {
                    *resolution = Some(Resolution::Expired {});
                    self.close(ix, out);
                }
                _ => ix += 1,
            }
        }
        (self.live.open_requests).retain(|r| r.req.subagent() != Some(task));
    }

    /// Keeps the task and the report of open subagent item `id` telling
    /// what the item does: its model and agent type, its output file,
    /// and its description where they have none.
    fn name_task(&mut self, id: &ItemId, out: &mut Vec<ItemChange>) {
        let Some(open) = self.open.iter().find(|o| &o.item.id == id) else {
            return;
        };
        let ItemBody::Subagent {
            task: Some(task),
            description,
            agent,
            ..
        } = &open.item.body
        else {
            return;
        };
        if let Some(slot) = self.live.tasks.iter_mut().find(|t| &t.id == task) {
            name_model(&mut slot.model, agent);
            if agent.agent_type.is_some() {
                slot.agent_type.clone_from(&agent.agent_type);
            }
            if slot.description.is_empty() {
                slot.description.clone_from(description);
            }
        }
        let Some(report) = self.reports.get_mut(task) else {
            return;
        };
        let ItemBody::SubagentReport {
            launch,
            title,
            model: report_model,
            agent_type,
            output_file,
            ..
        } = &mut report.item.body
        else {
            return;
        };
        let mut changed = false;
        if launch.is_none() {
            *launch = Some(id.clone());
            changed = true;
        }
        if title.is_empty() && !description.is_empty() {
            title.clone_from(description);
            changed = true;
        }
        changed |= name_model(report_model, agent);
        changed |= fill(agent_type, &agent.agent_type);
        changed |= fill(output_file, &agent.output_file);
        if changed {
            out.push(report.upsert());
        }
    }

    /// Ends open subagent item `ix` as its report says and when it
    /// does, if its task has one already: a launch item that comes
    /// after its task's end, whatever result it brings. Whether it did.
    fn end_reported(&mut self, ix: usize) -> bool {
        let item = &mut self.open[ix].item;
        let ItemBody::Subagent {
            task: Some(task),
            agent,
            ..
        } = &item.body
        else {
            return false;
        };
        if agent.report.is_some() {
            return false;
        }
        let Some(report) = self.reports.get(task) else {
            return false;
        };
        let ItemBody::SubagentReport { outcome, .. } = &report.item.body else {
            return false;
        };
        end_as(item, *outcome, &report.item.id, report.item.at_ms);
        true
    }

    fn task_progress(&mut self, task: &TaskId, progress: TaskProgress) {
        let running =
            (self.live.tasks.iter_mut()).find(|t| &t.id == task && t.status == TaskStatus::Running);
        if let Some(slot) = running {
            slot.progress.merge(progress);
        }
    }

    /// Counts a step of running task `task`, or settles one counted
    /// before.
    fn task_step(&mut self, task: &TaskId, step: ItemId, kind: Option<StepKind>, state: StepState) {
        // An approval that names the step holds it.
        let asked = (self.live.open_requests.iter()).any(|r| {
            matches!(&r.req, Request::Approval { item: Some(i), subagent: Some(t), .. }
                if *i == step && t == task)
        });
        let state = match state {
            StepState::Running if asked => StepState::Waiting,
            state => state,
        };
        let running =
            (self.live.tasks.iter_mut()).find(|t| &t.id == task && t.status == TaskStatus::Running);
        let Some(slot) = running else {
            return;
        };
        let under_way = self.steps.entry(task.clone()).or_default();
        match under_way.get_mut(&step) {
            Some(at) => {
                let was = slot.tape.get(at.nth).map(|s| s.state);
                let state = match (was, state) {
                    // Its result tells no more than that it didn't run.
                    (Some(StepState::Denied), StepState::Failed) => StepState::Denied,
                    _ => state,
                };
                let kind = kind.unwrap_or(at.kind);
                slot.tape.set(at.nth, at.kind, Step { kind, state });
                at.kind = kind;
                if !state.is_under_way() {
                    under_way.remove(&step);
                }
            }
            None => {
                let kind = kind.unwrap_or(StepKind::Other);
                let nth = slot.tape.push(Step { kind, state });
                if state.is_under_way() {
                    under_way.insert(step, UnderWay { nth, kind });
                    // Steps never told to end aren't kept for ever: the
                    // tape has long dropped the oldest of so many, and
                    // one of those told to end after all counts anew.
                    if under_way.len() > STEP_TAPE_MAX {
                        let dropped = slot.tape.dropped();
                        under_way.retain(|_, at| at.nth >= dropped);
                    }
                }
            }
        }
        if under_way.is_empty() {
            self.steps.remove(task);
        }
    }

    /// Makes the step under way that approval `req` of a subagent names
    /// `to`, where it is `from`.
    fn step_asked(&mut self, req: &Request, from: StepState, to: StepState) {
        let Request::Approval {
            item: Some(item),
            subagent: Some(task),
            ..
        } = req
        else {
            return;
        };
        let Some(at) = self.steps.get(task).and_then(|steps| steps.get(item)) else {
            return;
        };
        let running =
            (self.live.tasks.iter_mut()).find(|t| &t.id == task && t.status == TaskStatus::Running);
        if let Some(slot) = running
            && slot.tape.get(at.nth).is_some_and(|s| s.state == from)
        {
            let step = Step {
                kind: at.kind,
                state: to,
            };
            slot.tape.set(at.nth, at.kind, step);
        }
    }

    fn subagent_info(&mut self, id: &ItemId, newer: AgentInfo, out: &mut Vec<ItemChange>) {
        if let Some(open) = self.open.iter_mut().find(|o| &o.item.id == id)
            && let ItemBody::Subagent {
                agent,
                ended_ms: None,
                ..
            } = &mut open.item.body
        {
            let mut merged = agent.clone();
            merged.merge(newer);
            if *agent != merged {
                *agent = merged;
                out.push(open.upsert());
                self.name_task(id, out);
            }
            return;
        }
        // Ended, its report tells what is learned of it since.
        let report = self.reports.values_mut().find(
            |r| matches!(&r.item.body, ItemBody::SubagentReport { launch: Some(l), .. } if l == id),
        );
        let Some(report) = report else {
            return;
        };
        let ItemBody::SubagentReport {
            task,
            model,
            agent_type,
            output_file,
            ..
        } = &mut report.item.body
        else {
            return;
        };
        let mut changed = name_model(model, &newer);
        changed |= fill(agent_type, &newer.agent_type);
        changed |= fill(output_file, &newer.output_file);
        if !changed {
            return;
        }
        if let Some(slot) = self.live.tasks.iter_mut().find(|t| &t.id == task) {
            slot.model.clone_from(model);
            slot.agent_type.clone_from(agent_type);
        }
        out.push(report.upsert());
    }

    fn subagent_reported(&mut self, task: &TaskId, new: Reported, out: &mut Vec<ItemChange>) {
        if let Some(report) = self.reports.get_mut(task) {
            let ItemBody::SubagentReport { text, stats, .. } = &mut report.item.body else {
                return;
            };
            let mut changed = fill(text, &new.text);
            let before = stats.clone();
            stats.merge(new.stats);
            changed |= *stats != before;
            if changed {
                out.push(report.upsert());
            }
            return;
        }
        let launch = self.launch_of(task);
        let in_result = launch.is_some_and(|ix| {
            matches!(
                self.open[ix].item.body,
                ItemBody::Subagent {
                    result: Some(_),
                    ..
                }
            )
        });
        // One not yet heard of may still run in the background.
        let apart = !in_result
            && (self.live.task(task))
                .is_none_or(|t| t.backgrounded && t.status == TaskStatus::Running);
        if !apart {
            // It reports in its launch item's result: its stats go there.
            let Some(ix) = launch else {
                // Held for a launch item still to come.
                let gone = (self.live.task(task))
                    .and_then(|t| t.item.as_ref())
                    .is_some_and(|item| self.closed.contains(item));
                if !gone {
                    let held = self.reported.entry(task.clone()).or_default();
                    held.stats.merge(new.stats);
                }
                return;
            };
            if let ItemBody::Subagent {
                agent,
                ended_ms: None,
                ..
            } = &mut self.open[ix].item.body
            {
                let before = agent.stats.clone();
                agent.stats.merge(new.stats);
                if agent.stats != before {
                    out.push(self.open[ix].upsert());
                }
            }
            return;
        }
        let held = self.reported.entry(task.clone()).or_default();
        if new.text.is_some() {
            held.text = new.text;
        }
        held.stats.merge(new.stats);
    }

    /// Fills in a subagent item's task from a task already linked to it,
    /// unless the item stays apart from it.
    fn link_task(&self, item: &mut Item) {
        let ItemBody::Subagent { task: slot, .. } = &mut item.body else {
            return;
        };
        if slot.is_none() {
            *slot = (self.live.tasks.iter())
                .find(|t| t.item.as_ref() == Some(&item.id))
                .map(|t| t.id.clone());
        }
        if slot
            .as_ref()
            .is_some_and(|task| self.reported_apart(&item.id, task))
        {
            *slot = None;
        }
    }

    /// Whether open item `id`, not yet linked to a task, had a result of
    /// its own before task `task`, which has reported, named it. Such an
    /// item has told its own end: it stays apart from the task and its
    /// report, as one that had closed by then does.
    fn reported_apart(&self, id: &ItemId, task: &TaskId) -> bool {
        self.reports.contains_key(task)
            && self.open.iter().any(|o| {
                &o.item.id == id
                    && matches!(
                        &o.item.body,
                        ItemBody::Subagent {
                            task: None,
                            result: Some(_),
                            ..
                        }
                    )
            })
    }

    /// How long the running turn has worked as of `at_ms`, if one runs
    /// and its start is known.
    fn worked_ms(&self, at_ms: i64) -> Option<i64> {
        match &self.live.turn {
            TurnState::Running { since_ms, work, .. } if *since_ms > 0 => {
                Some(work.worked_ms(at_ms))
            }
            _ => None,
        }
    }

    /// Ends the running run's open items: streaming items are interrupted,
    /// results that never came and background subagents still running are
    /// marked interrupted, and open requests expire. Subagents end at
    /// `at_ms`, the run's end, if known.
    fn close_run(&mut self, at_ms: Option<i64>, out: &mut Vec<ItemChange>) {
        for mut open in std::mem::take(&mut self.open) {
            // No report item will tell of its steps.
            if let ItemBody::Subagent {
                task: Some(task),
                agent,
                ..
            } = &mut open.item.body
                && agent.report.is_none()
                && let Some(task) = self.live.tasks.iter().find(|t| &t.id == task)
            {
                agent.stats.merge(SubagentStats {
                    tape: task.tape.clone(),
                    ..SubagentStats::default()
                });
            }
            if open.is_streaming() {
                open.item.status = ItemStatus::Interrupted;
            } else if awaiting_result(&open.item) {
                set_result(
                    &mut open.item,
                    ToolResult {
                        outcome: ToolOutcome::Interrupted,
                        preview: String::new(),
                        full: None,
                        exit_code: None,
                        patch: Vec::new(),
                    },
                );
            } else if let ItemBody::Subagent {
                result: Some(result),
                ended_ms: None,
                ..
            } = &mut open.item.body
            {
                result.outcome = ToolOutcome::Interrupted;
            } else if let ItemBody::Request { resolution, .. } = &mut open.item.body {
                *resolution = Some(Resolution::Expired {});
            }
            if let Some(at_ms) = at_ms {
                finish(&mut open.item, at_ms);
            }
            out.push(open.into_upsert());
        }
        if let Some(at_ms) = at_ms
            && matches!(self.live.turn, TurnState::Running { .. })
        {
            self.live.last_worked_ms = self.worked_ms(at_ms);
        }
        self.live.open_requests.clear();
        self.live.rate_limit_rejection = None;
        // Nothing of a run fills its reports once it has ended.
        self.reports.clear();
        self.reported.clear();
        self.steps.clear();
        for task in &mut self.live.tasks {
            if task.status == TaskStatus::Running {
                task.status = TaskStatus::Stopped;
            }
            task.tape.keep_last(STEP_TAPE_ENDED_MAX);
        }
        self.live.turn = TurnState::Idle {};
        self.live.native_turn = None;
        self.replaced.clear();
        self.live.pending_steers.clear();
    }

    fn interrupt_streaming(
        &mut self,
        at_ms: i64,
        filter: impl Fn(&Item) -> bool,
        out: &mut Vec<ItemChange>,
    ) {
        let mut ix = 0;
        while ix < self.open.len() {
            if self.open[ix].is_streaming() && filter(&self.open[ix].item) {
                self.open[ix].item.status = ItemStatus::Interrupted;
                finish(&mut self.open[ix].item, at_ms);
                self.close(ix, out);
            } else {
                ix += 1;
            }
        }
    }

    fn notice(
        &mut self,
        ev: &Evidence,
        notice: Notice,
        turn: Option<TurnId>,
        out: &mut Vec<ItemChange>,
    ) {
        self.notice_as(AtKind::Notice, ev, notice, turn, out);
    }

    /// Where the compaction under way is in [`Self::open`].
    fn compaction(&self) -> Option<usize> {
        self.open.iter().position(|o| {
            matches!(
                o.item.body,
                ItemBody::Notice {
                    notice: Notice::Compacting {}
                }
            )
        })
    }

    /// Ends the compaction under way as `notice`, in its place; one that
    /// wasn't reported starting is a notice of its own here.
    fn end_compaction(&mut self, ev: &Evidence, notice: Notice, out: &mut Vec<ItemChange>) {
        match self.compaction() {
            Some(ix) => {
                let item = &mut self.open[ix].item;
                item.body = ItemBody::Notice { notice };
                item.status = ItemStatus::Complete;
                self.close(ix, out);
            }
            None => self.notice(ev, notice, self.current_turn(), out),
        }
    }

    fn notice_as(
        &mut self,
        kind: AtKind,
        ev: &Evidence,
        notice: Notice,
        turn: Option<TurnId>,
        out: &mut Vec<ItemChange>,
    ) {
        let id = ItemId::at(kind, &ev.pos);
        if self.is_known(&id) {
            return;
        }
        let item = Item {
            id,
            scope: ScopeId::Main {},
            parent: None,
            turn,
            status: ItemStatus::Complete,
            at_ms: ev.at_ms,
            body: ItemBody::Notice { notice },
        };
        self.final_item(item, out);
    }

    fn raw(&mut self, ev: &Evidence, at: SpoolPos, json: &str, out: &mut Vec<ItemChange>) {
        let id = ItemId::at(AtKind::Raw, &at);
        if self.is_known(&id) {
            return;
        }
        // A subagent transcript's frames belong to that subagent.
        let (scope, parent) = match &at.file {
            SpoolFile::Sidecar { task } => {
                let parent = self.live.tasks.iter().find(|t| &t.id == task);
                let parent = parent.and_then(|t| t.item.clone());
                (ScopeId::Agent { task: task.clone() }, parent)
            }
            _ => (ScopeId::Main {}, None),
        };
        let item = Item {
            id,
            scope,
            parent,
            turn: self.current_turn(),
            status: ItemStatus::Complete,
            at_ms: ev.at_ms,
            body: ItemBody::Raw {
                at,
                preview: truncate(json, RAW_PREVIEW_BYTES).to_owned(),
            },
        };
        self.final_item(item, out);
    }
}

/// The body a streaming item of `kind` starts with, or `None` for kinds the
/// reducer only creates from their own events.
fn empty_body(kind: ItemKind) -> Option<ItemBody> {
    Some(match kind {
        ItemKind::UserMessage {} => ItemBody::UserMessage {
            text: String::new(),
            action: None,
            attachments: Vec::new(),
            source: None,
        },
        ItemKind::AssistantText {} => ItemBody::AssistantText {
            text: String::new(),
            resume_at: None,
        },
        ItemKind::Reasoning {} => ItemBody::Reasoning {
            text: String::new(),
        },
        ItemKind::ToolCall { tool, name } => ItemBody::ToolCall {
            tool,
            name,
            input: serde_json::Value::Null,
            result: None,
            ended_ms: None,
            live_tail: None,
        },
        ItemKind::Subagent {} => ItemBody::Subagent {
            task: None,
            description: String::new(),
            prompt: String::new(),
            result: None,
            ended_ms: None,
            agent: Default::default(),
        },
        ItemKind::TodoList {} => ItemBody::TodoList { todos: Vec::new() },
        ItemKind::Plan {} => ItemBody::Plan {
            markdown: String::new(),
        },
        ItemKind::SkillInstructions {} => ItemBody::SkillInstructions {
            text: String::new(),
        },
        ItemKind::Request {}
        | ItemKind::Notice {}
        | ItemKind::TurnDiff {}
        | ItemKind::Raw {}
        | ItemKind::SubagentReport {} => {
            return None;
        }
    })
}

/// A complete tool call or subagent whose result hasn't arrived.
fn awaiting_result(item: &Item) -> bool {
    item.status == ItemStatus::Complete
        && matches!(
            item.body,
            ItemBody::ToolCall { result: None, .. } | ItemBody::Subagent { result: None, .. }
        )
}

/// Copies what other events attached to a streaming item onto its completed
/// body, where the completion lacks it.
fn carry_attachments(from: &ItemBody, to: &mut ItemBody) {
    match (from, to) {
        (
            ItemBody::ToolCall {
                result: from_result,
                live_tail: from_tail,
                ended_ms: from_ended,
                ..
            },
            ItemBody::ToolCall {
                result,
                live_tail,
                ended_ms,
                ..
            },
        ) => {
            if result.is_none() {
                result.clone_from(from_result);
            }
            // The reducer's alone.
            *live_tail = if result.is_none() {
                from_tail.clone()
            } else {
                None
            };
            *ended_ms = *from_ended;
        }
        (
            ItemBody::Subagent {
                task: from_task,
                result: from_result,
                ended_ms: from_ended,
                agent: from_agent,
                ..
            },
            ItemBody::Subagent {
                task,
                result,
                ended_ms,
                agent,
                ..
            },
        ) => {
            if task.is_none() {
                task.clone_from(from_task);
            }
            // The result its report gave it stays.
            if result.is_none() || from_agent.report.is_some() {
                result.clone_from(from_result);
            }
            let mut merged = from_agent.clone();
            merged.merge(std::mem::take(agent));
            *agent = merged;
            // The reducer's alone.
            *ended_ms = *from_ended;
        }
        _ => {}
    }
}

/// Whether `item` is a subagent whose task still runs, as far as its
/// result, if any, tells.
fn task_runs(live: &LiveState, item: &Item) -> bool {
    let ItemBody::Subagent {
        task: Some(id),
        result,
        ..
    } = &item.body
    else {
        return false;
    };
    // A result that says it failed or was cut short isn't one of a start.
    if result
        .as_ref()
        .is_some_and(|r| r.outcome != ToolOutcome::Success)
    {
        return false;
    }
    live.tasks
        .iter()
        .any(|t| &t.id == id && t.status == TaskStatus::Running)
}

/// Whether `item` is a subagent acknowledged as launched into the
/// background ([`AgentInfo::launch_ack`]).
/// Makes `slot` what `new` tells, if it tells anything else. Whether it
/// did.
/// Names in `slot` the model `agent` tells of: the one it ran, else the
/// one it was asked to run where none is named, which tells less.
/// Whether that changed it.
fn name_model(slot: &mut Option<String>, agent: &AgentInfo) -> bool {
    let named = match (&agent.model, &slot) {
        (Some(model), _) => model,
        (None, None) => match &agent.requested_model {
            Some(model) => model,
            None => return false,
        },
        (None, Some(_)) => return false,
    };
    if slot.as_ref() == Some(named) {
        return false;
    }
    *slot = Some(named.clone());
    true
}

fn fill(slot: &mut Option<String>, new: &Option<String>) -> bool {
    if new.is_none() || slot == new {
        return false;
    }
    slot.clone_from(new);
    true
}

fn launched_in_background(item: &Item) -> bool {
    matches!(
        &item.body,
        ItemBody::Subagent { agent, .. } if agent.background && agent.launch_ack.is_some()
    )
}

/// Ends subagent `item` at `at_ms` and as `outcome` says, in place of any
/// result it brought: with a result that has no text, naming its report.
fn end_as(item: &mut Item, outcome: SubagentOutcome, report: &ItemId, at_ms: i64) {
    if let ItemBody::Subagent {
        result,
        agent,
        ended_ms,
        ..
    } = &mut item.body
    {
        *result = Some(ToolResult {
            outcome: outcome.tool_outcome(),
            preview: String::new(),
            full: None,
            exit_code: None,
            patch: Vec::new(),
        });
        agent.report = Some(report.clone());
        *ended_ms = Some(at_ms);
    }
}

/// Records that tool call or subagent `item` finished at `at_ms`, unless it
/// already had. A detached subagent's acknowledged launch isn't its end.
fn finish(item: &mut Item, at_ms: i64) {
    if item.subagent_launched() {
        return;
    }
    if let ItemBody::ToolCall { ended_ms, .. } | ItemBody::Subagent { ended_ms, .. } =
        &mut item.body
    {
        ended_ms.get_or_insert(at_ms);
    }
}

/// Attaches `new` to `item`. A call cut short with no output of its own
/// keeps what it printed while it ran.
fn set_result(item: &mut Item, mut new: ToolResult) {
    match &mut item.body {
        ItemBody::ToolCall {
            result, live_tail, ..
        } => {
            let printed = live_tail.take();
            if new.outcome == ToolOutcome::Interrupted
                && new.preview.is_empty()
                && let Some(printed) = printed
            {
                new.preview = printed;
            }
            *result = Some(new);
        }
        ItemBody::Subagent { result, .. } => *result = Some(new),
        _ => {}
    }
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests;
