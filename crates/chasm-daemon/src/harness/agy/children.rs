//! agy's detached subagents, as its own files record them.
//!
//! agy starts a subagent with `invoke_subagent` and completes the call at
//! once: the subagent works in a conversation of its own and reports back
//! by message. For parent conversation `P`, in agy's store:
//!
//! - `brain/P/.system_generated/subagents/<C>.json` records each child `C`
//!   that `P` started: its role, and whether `P` stopped it.
//! - `brain/C/.system_generated/messages/` is `C`'s inbox. `P`'s messages
//!   in it are `C`'s assignments; the first names the call that started
//!   `C` in its `sourceMetadata`.
//! - `brain/P/.system_generated/messages/` is `P`'s inbox: what `C` sent
//!   `P` (with `C` as its sender), the runtime's notice of a child gone
//!   idle, and the user's and background commands' messages.
//! - `C`'s transcript records its steps: a model call with the tools it
//!   calls, a step for each tool's result, and a model call that calls no
//!   tool to end its turn.
//!
//! A child is matched to the call that started it by that call's ID and
//! `P`'s identity, among the children `P` lists; a call two children claim
//! is left unmatched until one of them no longer does. What a child did
//! is read on from where the last read stopped, and a file that can't be
//! read now leaves what was read of it before.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use chasm_history::agy::{
    self, Message, READ_RECEIPTS, Step, SubagentRecord, Tail, ToolCalls, Transcript,
};
use chasm_model::{
    ChildMessage, ChildStatus, ChildStep, ChildWork, LiveState, RunState, TaskId, TaskKind,
    TaskState, TaskStatus, ToolOutcome,
};
use serde_json::Value;

/// The children of one parent read at most, and the files of one inbox.
const MAX_CHILDREN: usize = 64;
const MAX_MESSAGES: usize = 512;
/// The largest inbox message or subagent record read.
const MAX_FILE: u64 = 1 << 20;
/// Bytes of a step's input string kept, each.
const INPUT_TEXT: usize = 400;
/// The call that starts a subagent.
const LAUNCH: &str = "invoke_subagent";
/// The sender of the runtime's own messages.
const SYSTEM: &str = "system";

/// What one parent's children did, as last read.
#[derive(Default)]
pub(super) struct Children {
    parent: String,
    listing: Stamped,
    children: BTreeMap<String, Child>,
    inbox: Inbox,
    work: Vec<ChildWork>,
}

impl Children {
    /// Reads what changed of parent `parent`'s children in the store at
    /// `root`. Returns whether [`Self::work`] changed.
    pub(super) fn refresh(&mut self, root: &Path, parent: &str) -> bool {
        if self.parent != parent {
            *self = Self {
                parent: parent.to_owned(),
                ..Self::default()
            };
        }
        let dir = agy::subagents_dir(root, parent);
        if self.listing.changed(&dir) {
            for id in listed(&dir) {
                self.children.entry(id).or_default();
            }
        }
        self.inbox.refresh(&agy::inbox_dir(root, parent));
        for (id, child) in &mut self.children {
            child.refresh(root, parent, id);
        }
        let work = self.assemble();
        let changed = work != self.work;
        self.work = work;
        changed
    }

    pub(super) fn work(&self) -> &[ChildWork] {
        &self.work
    }

    /// Each child matched to the call that started it, in launch order.
    fn assemble(&self) -> Vec<ChildWork> {
        let mut claims: BTreeMap<&str, Vec<(&str, &Child)>> = BTreeMap::new();
        for (id, child) in &self.children {
            if let Some(call) = child.launch(&self.parent) {
                claims.entry(call).or_default().push((id, child));
            }
        }
        let mut work: Vec<ChildWork> = claims
            .into_iter()
            .filter_map(|(call, claimants)| match claimants[..] {
                [(id, child)] => Some(self.work_of(call, id, child)),
                _ => None,
            })
            .collect();
        work.sort_by(|a, b| (a.started_ms, &a.call).cmp(&(b.started_ms, &b.call)));
        work
    }

    fn work_of(&self, call: &str, id: &str, child: &Child) -> ChildWork {
        let assigned: Vec<Option<i64>> = (child.inbox.messages.values())
            .filter(|m| m.sender == self.parent)
            .map(Message::at_ms)
            .collect();
        let first_assigned = assigned.iter().flatten().min().copied();
        // An assignment of unknown time counts as the earliest.
        let last_assigned = match assigned.iter().any(Option::is_none) && assigned.len() == 1 {
            true => None,
            false => assigned.iter().flatten().max().copied(),
        };
        let mut messages: Vec<ChildMessage> = (self.inbox.messages.values())
            .filter(|m| m.sender == id)
            .map(|m| ChildMessage {
                id: m.id.clone(),
                at_ms: m.at_ms(),
                text: m.content.clone().unwrap_or_default(),
            })
            .collect();
        messages.sort_by(|a, b| (a.at_ms, &a.id).cmp(&(b.at_ms, &b.id)));
        let idled = (self.inbox.messages.values())
            .filter(|m| {
                m.sender == SYSTEM && m.source_metadata.conversation_id.as_deref() == Some(id)
            })
            .map(Message::at_ms);
        // A message of unknown time counts as the latest.
        let reports: Vec<Option<i64>> = messages.iter().map(|m| m.at_ms).chain(idled).collect();
        let reported = match reports.iter().any(Option::is_none) {
            true => Some(i64::MAX),
            false => reports.iter().flatten().max().copied(),
        };
        let reported_since =
            reported.is_some_and(|r| last_assigned.is_none_or(|assigned| r >= assigned));
        let fold = &child.fold;
        let status = if child.record.as_ref().is_some_and(SubagentRecord::killed) || fold.cancelled
        {
            ChildStatus::Stopped
        } else if let Some(message) = &fold.failure {
            ChildStatus::Failed {
                message: message.clone(),
            }
        } else if fold.settled() && reported_since {
            ChildStatus::Idle
        } else {
            ChildStatus::Working
        };
        let ended_ms = match status {
            ChildStatus::Working => None,
            _ => [fold.turn_end_ms, reported.filter(|r| *r != i64::MAX)]
                .into_iter()
                .flatten()
                .max(),
        };
        ChildWork {
            call: call.to_owned(),
            status,
            started_ms: first_assigned.or(fold.first_ms),
            ended_ms,
            model: fold.model.clone(),
            steps: fold.steps.iter().cloned().collect(),
            step_count: fold.base + fold.steps.len() as u32,
            messages,
        }
    }
}

/// Adds `work`, as of `live`'s run, to `live`: a child at work while the
/// run that hosts it is gone was stopped with it. One at work runs as a
/// task, which keeps the run from being stopped for idling.
pub(super) fn apply(work: &[ChildWork], roles: &BTreeMap<String, String>, live: &mut LiveState) {
    let running = matches!(live.run, RunState::Running { .. });
    live.children = work
        .iter()
        .map(|w| {
            let mut w = w.clone();
            if !running && w.status == ChildStatus::Working {
                w.status = ChildStatus::Stopped;
            }
            w
        })
        .collect();
    for w in &live.children {
        if w.status != ChildStatus::Working {
            continue;
        }
        live.tasks.push(TaskState {
            id: TaskId(format!("agy-child:{}", w.call)),
            kind: TaskKind::Subagent,
            description: roles.get(&w.call).cloned().unwrap_or_default(),
            status: TaskStatus::Running,
            item: None,
            started_ms: w.started_ms,
            backgrounded: true,
            parent: None,
            model: w.model.clone(),
            agent_type: None,
            progress: Default::default(),
            tape: Default::default(),
        });
    }
}

impl Children {
    /// Each matched child's role, by the call that started it.
    pub(super) fn roles(&self) -> BTreeMap<String, String> {
        (self.children.values())
            .filter_map(|c| {
                let call = c.launch(&self.parent)?;
                let role = c
                    .record
                    .as_ref()?
                    .subagent_descriptor
                    .as_ref()?
                    .role
                    .clone()?;
                Some((call.to_owned(), role))
            })
            .collect()
    }
}

/// What one child's files said when last read.
#[derive(Default)]
struct Child {
    record: Option<SubagentRecord>,
    record_stamp: Stamped,
    inbox: Inbox,
    transcript: Tail,
    fold: Fold,
}

impl Child {
    fn refresh(&mut self, root: &Path, parent: &str, id: &str) {
        let record = agy::subagents_dir(root, parent).join(format!("{id}.json"));
        if self.record_stamp.changed(&record)
            && let Some(read) = read_small(&record).and_then(|b| SubagentRecord::decode(&b))
            && read.conversation_id.as_deref().is_none_or(|c| c == id)
        {
            self.record = Some(read);
        }
        self.inbox.refresh(&agy::inbox_dir(root, id));
        if let Some(path) = agy::transcript_in(&agy::brain(root, id)) {
            let kind = Transcript::of(&path);
            let mut steps = Vec::new();
            match self
                .transcript
                .read(&path, |line| steps.push(line.to_vec()))
            {
                Ok(fresh) => {
                    if fresh {
                        self.fold = Fold::default();
                    }
                    for line in steps {
                        self.fold.step(&line, kind);
                    }
                }
                Err(e) => eprintln!("chasmd: cannot read agy subagent {id}'s transcript: {e}"),
            }
        }
    }

    /// The ID of the call `parent` started it with.
    fn launch(&self, parent: &str) -> Option<&str> {
        (self.inbox.messages.values())
            .filter_map(|m| Some((m.at_ms(), m.call_from(parent)?)))
            .filter(|(_, call)| call.name == LAUNCH)
            .min_by_key(|(at, _)| at.unwrap_or(i64::MIN))
            .map(|(_, call)| call.id.as_str())
    }
}

/// What a child's transcript says, step by step.
#[derive(Debug, Default)]
struct Fold {
    /// Its latest steps, the first of them its `base`th.
    steps: VecDeque<ChildStep>,
    base: u32,
    /// Steps whose result is still to come, by number, in call order.
    pending: VecDeque<u32>,
    /// Whether it read any step, and whether a turn is under way.
    seen: bool,
    open: bool,
    first_ms: Option<i64>,
    /// When its latest turn ended.
    turn_end_ms: Option<i64>,
    model: Option<String>,
    /// Its latest turn failed, with the message, if any.
    failure: Option<Option<String>>,
    cancelled: bool,
}

impl Fold {
    /// Whether it ended its latest turn and no other started.
    fn settled(&self) -> bool {
        self.seen && !self.open
    }

    fn step(&mut self, line: &[u8], transcript: Transcript) {
        let Some(step) = Step::decode(line) else {
            return;
        };
        let at_ms = step.at_ms();
        self.seen = true;
        self.first_ms = self.first_ms.or(at_ms);
        let kind = step.kind.as_deref().unwrap_or_default();
        if step.is_model_call() {
            if let Some(model) = step.model.as_deref().filter(|m| !m.trim().is_empty()) {
                self.model = Some(model.to_owned());
            }
            // The model went on, so every call it made before returned.
            self.settle_pending(ToolOutcome::Success);
            if step.status.as_deref() == Some("CANCELED") {
                self.cancelled = true;
                self.end_turn(at_ms);
                return;
            }
            let calls = match step.tool_calls(transcript) {
                Some(ToolCalls::Calls(calls)) => calls,
                _ => Vec::new(),
            };
            if calls.is_empty() {
                self.end_turn(at_ms);
                return;
            }
            self.open = true;
            for call in calls {
                self.push(ChildStep {
                    tool: chasm_agy::tool_kind(&call.name, None),
                    name: chasm_agy::tool_name(&call.name)
                        .unwrap_or(&call.name)
                        .to_owned(),
                    input: bounded(chasm_agy::tool_input(&call.name, &Value::Object(call.args))),
                    at_ms,
                    outcome: None,
                });
            }
        } else if kind == "ERROR_MESSAGE" {
            self.settle_pending(ToolOutcome::Interrupted);
            let message = [&step.error, &step.content]
                .into_iter()
                .flatten()
                .map(|t| t.trim().to_owned())
                .find(|t| !t.is_empty());
            self.end_turn(at_ms);
            self.failure = Some(message);
        } else if kind == "CHECKPOINT" {
        } else if step.source.as_deref() == Some("MODEL") {
            let failed = step.status.as_deref() == Some("ERROR");
            if let Some(n) = self.pending.pop_front() {
                self.set_outcome(
                    n,
                    match failed {
                        true => ToolOutcome::Error,
                        false => ToolOutcome::Success,
                    },
                );
            }
        } else {
            // Input to it: an assignment, a message, a prompt.
            self.open = true;
            self.failure = None;
            self.cancelled = false;
        }
    }

    fn end_turn(&mut self, at_ms: Option<i64>) {
        self.open = false;
        self.failure = None;
        self.turn_end_ms = at_ms.or(self.turn_end_ms);
        self.settle_pending(ToolOutcome::Interrupted);
    }

    fn push(&mut self, step: ChildStep) {
        let n = self.base + self.steps.len() as u32;
        self.steps.push_back(step);
        self.pending.push_back(n);
        while self.steps.len() > ChildWork::MAX_STEPS {
            self.steps.pop_front();
            self.base += 1;
        }
    }

    fn settle_pending(&mut self, outcome: ToolOutcome) {
        while let Some(n) = self.pending.pop_front() {
            self.set_outcome(n, outcome);
        }
    }

    fn set_outcome(&mut self, n: u32, outcome: ToolOutcome) {
        if let Some(step) = n
            .checked_sub(self.base)
            .and_then(|i| self.steps.get_mut(i as usize))
        {
            step.outcome = Some(outcome);
        }
    }
}

/// `input` with each long string cut to [`INPUT_TEXT`] bytes.
fn bounded(input: Value) -> Value {
    match input {
        Value::String(s) if s.len() > INPUT_TEXT => {
            Value::String(format!("{}…", &s[..s.floor_char_boundary(INPUT_TEXT)]))
        }
        Value::Array(items) => Value::Array(items.into_iter().map(bounded).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, bounded(v))).collect())
        }
        other => other,
    }
}

/// The children a `subagents` directory lists, by their conversation IDs.
fn listed(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json")?;
            super::valid_id(id).then(|| id.to_owned())
        })
        .collect();
    ids.sort();
    ids.truncate(MAX_CHILDREN);
    ids
}

/// A path's modification time when last looked at, to tell whether it
/// changed since.
#[derive(Default)]
struct Stamped(Option<SystemTime>);

/// How long after its last change a path is looked at again regardless:
/// a filesystem's clock may be too coarse to tell a change made just
/// after a look from one made just before it.
const RACY: Duration = Duration::from_secs(2);

impl Stamped {
    /// Whether `path` may have changed since the last look. A path that
    /// can't be looked at hasn't: what was read of it stands.
    fn changed(&mut self, path: &Path) -> bool {
        let Ok(modified) = fs::metadata(path).and_then(|m| m.modified()) else {
            return false;
        };
        let recent = SystemTime::now()
            .duration_since(modified)
            .map_or(true, |age| age < RACY);
        let changed = self.0 != Some(modified) || recent;
        self.0 = Some(modified);
        changed
    }
}

/// A conversation's inbox as last read: each message by its file's name.
/// A message is read once; one that doesn't read yet, as while agy writes
/// it, is tried again.
#[derive(Default)]
struct Inbox {
    stamp: Stamped,
    messages: BTreeMap<String, Message>,
    unread: HashSet<String>,
}

impl Inbox {
    fn refresh(&mut self, dir: &Path) {
        if !self.stamp.changed(dir) && self.unread.is_empty() {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut unread = HashSet::new();
        for entry in entries.flatten().take(MAX_MESSAGES) {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.ends_with(".json")
                || name == READ_RECEIPTS
                || self.messages.contains_key(&name)
            {
                continue;
            }
            match read_small(&entry.path()).and_then(|b| Message::decode(&b)) {
                Some(message) => {
                    self.messages.insert(name, message);
                }
                None => {
                    unread.insert(name);
                }
            }
        }
        self.unread = unread;
    }
}

/// A file of at most [`MAX_FILE`] bytes.
fn read_small(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= MAX_FILE)
        .then(|| fs::read(path).ok())
        .flatten()
}

#[cfg(test)]
mod tests;
