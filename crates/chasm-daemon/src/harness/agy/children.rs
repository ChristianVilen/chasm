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
//!   tool to end its turn. Read by [`chasm_agy::child::Child`], they are the
//!   items of the child's own scope, `Agent { task }` with
//!   [`TaskId::detached`] of its call, which chasmd serves beside the
//!   projection ([`Observed`]).
//!
//! A child is matched to the call that started it by that call's ID and
//! `P`'s identity, among the children `P` lists; a call two children claim
//! is left unmatched until one of them no longer does. What a child did
//! is read on from where the last read stopped, and a file that can't be
//! read now leaves what was read of it before.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use chasm_agy::child::Child as Log;
use chasm_history::agy::{self, Message, READ_RECEIPTS, SubagentRecord, Tail, Transcript};
use chasm_model::{
    ChildMessage, ChildStatus, ChildWork, Item, ItemId, LiveState, RunState, ScopeId, TaskId,
    TaskKind, TaskProgress, TaskState,
};

use crate::publish::session::Observed;

/// The children of one parent read at most, and the files of one inbox.
const MAX_CHILDREN: usize = 64;
const MAX_MESSAGES: usize = 512;
/// The largest inbox message or subagent record read.
const MAX_FILE: u64 = 1 << 20;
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
    /// Each matched child, by its task: the conversation it is.
    tasks: BTreeMap<TaskId, String>,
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
        let mut read = false;
        for (id, child) in &mut self.children {
            read |= child.refresh(root, parent, id);
        }
        let tasks: BTreeMap<TaskId, String> = (self.matched().into_iter())
            .map(|(call, id)| (TaskId::detached(call), id.to_owned()))
            .collect();
        for (task, id) in &tasks {
            if let Some(log) = self.children.get_mut(id).and_then(|c| c.log.as_mut()) {
                log.set_scope(&ScopeId::Agent { task: task.clone() });
            }
        }
        let work = self.assemble(&tasks);
        let changed = read || work != self.work || tasks != self.tasks;
        self.work = work;
        self.tasks = tasks;
        changed
    }

    #[cfg(test)]
    pub(super) fn work(&self) -> &[ChildWork] {
        &self.work
    }

    /// Each child matched to the call that started it, by the call's ID:
    /// one a single child claims.
    fn matched(&self) -> Vec<(&str, &str)> {
        let mut claims: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (id, child) in &self.children {
            if let Some(call) = child.launch(&self.parent) {
                claims.entry(call).or_default().push(id);
            }
        }
        (claims.into_iter())
            .filter_map(|(call, ids)| match ids[..] {
                [id] => Some((call, id)),
                _ => None,
            })
            .collect()
    }

    /// The work of each child of `tasks`, in launch order.
    fn assemble(&self, tasks: &BTreeMap<TaskId, String>) -> Vec<ChildWork> {
        let mut work: Vec<ChildWork> = (self.matched().into_iter())
            .filter(|(call, _)| tasks.contains_key(&TaskId::detached(call)))
            .map(|(call, id)| self.work_of(call, id, &self.children[id]))
            .collect();
        work.sort_by(|a, b| (a.started_ms, &a.call).cmp(&(b.started_ms, &b.call)));
        work
    }

    /// The transcript of the child that `task` is.
    fn log(&self, task: &TaskId) -> Option<&Log> {
        self.children.get(self.tasks.get(task)?)?.log.as_ref()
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
        let log = child.log.as_ref();
        let status = if child.record.as_ref().is_some_and(SubagentRecord::killed)
            || log.is_some_and(Log::cancelled)
        {
            ChildStatus::Stopped
        } else if let Some(message) = log.and_then(Log::failure) {
            ChildStatus::Failed {
                message: message.map(str::to_owned),
            }
        } else if log.is_some_and(Log::settled) && reported_since {
            ChildStatus::Idle
        } else {
            ChildStatus::Working
        };
        let ended_ms = match status {
            ChildStatus::Working => None,
            _ => [
                log.and_then(Log::turn_end_ms),
                reported.filter(|r| *r != i64::MAX),
            ]
            .into_iter()
            .flatten()
            .max(),
        };
        ChildWork {
            call: call.to_owned(),
            status,
            started_ms: first_assigned.or(log.and_then(Log::first_ms)),
            ended_ms,
            model: log.and_then(Log::model).map(str::to_owned),
            step_count: log.map_or(0, Log::calls),
            tape: log.map(Log::tape).cloned().unwrap_or_default(),
            messages,
        }
    }
}

impl Children {
    /// Adds the children's work, as of `live`'s run, to `live`: a child at
    /// work while the run that hosts it is gone was stopped with it. One
    /// at work runs as a task of its call's item, which keeps the run from
    /// being stopped for idling: agy's children live only as long as the
    /// run that started them. Its task carries its tape then; one that has
    /// ended carries its own, as the item an ended task reports on does.
    pub(super) fn apply(&self, live: &mut LiveState) {
        let run = match live.run {
            RunState::Running { run } => Some(run),
            _ => None,
        };
        live.children = (self.work.iter())
            .map(|w| {
                let mut w = w.clone();
                if run.is_none() && w.status == ChildStatus::Working {
                    w.status = ChildStatus::Stopped;
                }
                w
            })
            .collect();
        let roles = self.roles();
        for w in &mut live.children {
            let Some(run) = run.filter(|_| w.status == ChildStatus::Working) else {
                continue;
            };
            let tape = std::mem::take(&mut w.tape);
            let task = w.task();
            let log = self.log(&task);
            live.tasks.push(TaskState {
                started_ms: w.started_ms,
                backgrounded: true,
                model: w.model.clone(),
                item: Some(ItemId::tool(run, &w.call)),
                progress: TaskProgress {
                    tool: log.and_then(Log::tool).map(str::to_owned),
                    steps: Some(w.step_count),
                    ..TaskProgress::default()
                },
                tape,
                ..TaskState::started(
                    task,
                    TaskKind::Subagent,
                    roles.get(&w.call).cloned().unwrap_or_default(),
                )
            });
        }
    }

    /// Each matched child's role, by the call that started it.
    fn roles(&self) -> BTreeMap<String, String> {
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

impl Observed for Children {
    fn scope(&self, scope: &ScopeId) -> Option<&[Item]> {
        let ScopeId::Agent { task } = scope else {
            return None;
        };
        Some(self.log(task)?.items())
    }

    fn item(&self, id: &ItemId) -> Option<&Item> {
        (self.tasks.keys())
            .filter_map(|task| self.log(task))
            .find_map(|log| log.items().iter().find(|i| i.id == *id))
    }
}

/// The children of each agy conversation a chasm session has held: the
/// current one's, and those of the conversations it held before, as when
/// a rewind or a failed resume opened a new one. The subagents an earlier
/// conversation launched stay in the timeline, so their work is read
/// too; their run is gone, and they with it.
#[derive(Default)]
pub(super) struct Conversations {
    current: Children,
    /// The earlier conversations read, by parent. Read once: nothing
    /// writes to a conversation whose run is gone.
    earlier: BTreeMap<String, Children>,
    /// The earlier conversations not yet read.
    unread: Vec<String>,
}

impl Conversations {
    /// Reads the children of earlier conversations `earlier` beside the
    /// current one's.
    pub(super) fn new(earlier: Vec<String>) -> Self {
        Self {
            unread: earlier,
            ..Self::default()
        }
    }

    /// Reads what changed of the children of current conversation
    /// `parent`, and of the earlier ones not yet read, in the store at
    /// `root`. A conversation that was current and no longer is keeps what
    /// was read of it. Returns whether the work changed.
    pub(super) fn refresh(&mut self, root: &Path, parent: &str) -> bool {
        let mut changed = false;
        if self.current.parent != parent {
            let was = std::mem::take(&mut self.current);
            if !was.parent.is_empty() {
                changed |= !was.work.is_empty();
                self.earlier.insert(was.parent.clone(), was);
            }
            if let Some(again) = self.earlier.remove(parent) {
                changed |= !again.work.is_empty();
                self.current = again;
            }
        }
        for id in std::mem::take(&mut self.unread) {
            if id == parent || self.earlier.contains_key(&id) {
                continue;
            }
            let mut children = Children::default();
            changed |= children.refresh(root, &id);
            self.earlier.insert(id, children);
        }
        changed | self.current.refresh(root, parent)
    }

    /// Adds the children's work to `live`: the current conversation's as
    /// [`Children::apply`] does, then the earlier ones', ended. A call the
    /// current conversation's children name is its own.
    pub(super) fn apply(&self, live: &mut LiveState) {
        self.current.apply(live);
        for children in self.earlier.values() {
            for w in &children.work {
                if live.children.iter().any(|c| c.call == w.call) {
                    continue;
                }
                let mut w = w.clone();
                if w.status == ChildStatus::Working {
                    w.status = ChildStatus::Stopped;
                }
                live.children.push(w);
            }
        }
    }

    fn all(&self) -> impl Iterator<Item = &Children> {
        std::iter::once(&self.current).chain(self.earlier.values())
    }
}

impl Observed for Conversations {
    fn scope(&self, scope: &ScopeId) -> Option<&[Item]> {
        self.all().find_map(|c| c.scope(scope))
    }

    fn item(&self, id: &ItemId) -> Option<&Item> {
        self.all().find_map(|c| c.item(id))
    }
}

/// What one child's files said when last read.
#[derive(Default)]
struct Child {
    record: Option<SubagentRecord>,
    record_stamp: Stamped,
    inbox: Inbox,
    transcript: Tail,
    /// Its transcript as read, once there is one.
    log: Option<Log>,
}

impl Child {
    /// Reads what changed of child `id`'s files. Returns whether its
    /// transcript gave anything new.
    fn refresh(&mut self, root: &Path, parent: &str, id: &str) -> bool {
        let record = agy::subagents_dir(root, parent).join(format!("{id}.json"));
        if self.record_stamp.changed(&record)
            && let Some(read) = read_small(&record).and_then(|b| SubagentRecord::decode(&b))
            && read.conversation_id.as_deref().is_none_or(|c| c == id)
        {
            self.record = Some(read);
        }
        self.inbox.refresh(&agy::inbox_dir(root, id));
        let Some(path) = agy::transcript_in(&agy::brain(root, id)) else {
            return false;
        };
        let kind = Transcript::of(&path);
        let mut lines = Vec::new();
        match (self.transcript).read(&path, |line| lines.push(line.to_vec())) {
            Ok(fresh) => {
                let log = match &mut self.log {
                    Some(log) if !fresh => log,
                    log => {
                        // Its scope is its task's once it is matched.
                        let unmatched = ScopeId::Agent {
                            task: TaskId(format!("conversation:{id}")),
                        };
                        log.insert(Log::new(id, unmatched))
                    }
                };
                for line in &lines {
                    log.line(line, kind);
                }
                fresh || !lines.is_empty()
            }
            Err(e) => {
                eprintln!("chasmd: cannot read agy subagent {id}'s transcript: {e}");
                false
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
