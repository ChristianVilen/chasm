//! The client's copy of its subscribed topics, kept from [`Event`]s.
//!
//! Each topic the consumer subscribed is tracked under its
//! [`TopicHandle`]. Messages apply only to the handle's current
//! subscription; anything for an older one is ignored. A message that can't
//! be applied consistently (a `seq` gap, an append whose `base_len` doesn't
//! match, a page that doesn't continue the shown rows, a row from another
//! projection epoch or scope, a revision that doesn't grow) is a
//! [`Desync`]: the consumer resubscribes the handle with
//! [`Client::resync`](crate::Client::resync). The message is rejected
//! whole, and the view stays as it was until the fresh snapshot replaces
//! it.
//!
//! A view survives disconnects and resets, so the UI keeps showing the last
//! state while a new snapshot is on its way; [`TopicState::is_current`]
//! tells whether it is live. An `Index` keeps what a chasmd that started has
//! yet to read even once its snapshot is here; see [`kept`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use chasm_model::{ItemBody, ItemId, ItemStatus, ScopeId};
use chasm_protocol::layout::{LayoutRev, WorkspaceSelection, WorktreeLayout, validate_workspace};
use chasm_protocol::{
    AppConfig, DevicesSnapshot, ItemRev, JobsSnapshot, Key, LiveSnapshot, Op, PageCursor,
    ProjectId, PullReview, Row, ServerMsg, StatusItemRow, SubId, TimelinePos, TimelineRow, Topic,
    TopicSnapshot, WorktreeRef,
};

use crate::core::{ConnState, Event, TopicHandle};

mod kept;

#[derive(Debug, Default)]
pub struct Store {
    /// The projection epoch of the latest `Welcome`.
    epoch: Option<u64>,
    topics: HashMap<TopicHandle, TopicState>,
}

#[derive(Debug)]
pub struct TopicState {
    pub topic: Topic,
    sub: Option<SubId>,
    next_seq: u64,
    /// The current subscription hasn't delivered a usable snapshot yet.
    awaiting: bool,
    /// The current subscription's last snapshot is `Building`.
    pub building: bool,
    /// The cursor of the outstanding `LoadOlder`, so only one is sent at
    /// a time.
    page_request: Option<PageCursor>,
    /// The highest revision each `Workspace` row key had on the current
    /// subscription, removed rows included, so a removed row can't come
    /// back older.
    layout_revs: HashMap<Key, LayoutRev>,
    pub view: View,
}

/// A topic's state, as of its last applied message. One is held per
/// subscribed topic, so the size of its largest variant costs little.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum View {
    /// No snapshot arrived yet.
    Empty,
    Index(HashMap<Key, Row>),
    /// `None` once removed.
    Live(Option<Box<LiveSnapshot>>),
    Timeline(TimelineView),
    Workspace(WorkspaceView),
    /// Replaced whole by each snapshot.
    Jobs(Box<JobsSnapshot>),
    /// The user's status bar items by file name. The config has the order
    /// they show in.
    StatusBar(BTreeMap<String, StatusItemRow>),
    /// Replaced whole by each snapshot.
    Devices(Box<DevicesSnapshot>),
    PullReview(Box<PullReview>),
}

/// The `Workspace` topic's state. A delta applies whole or not at all, and
/// the layouts it leaves must be valid together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceView {
    /// The stored UI state, if any. Replaced only by snapshots.
    pub ui_state: Option<String>,
    /// The stored display preferences, the same for every profile.
    /// Replaced only by snapshots.
    pub display: Option<String>,
    /// chasmd's config as the app uses it. Replaced only by snapshots.
    pub config: Option<AppConfig>,
    /// The active profile, whose UI state and selection these are.
    /// Replaced only by snapshots.
    pub profile: Option<String>,
    /// The projects the sidebar lists, in order. Replaced only by
    /// snapshots.
    pub sidebar_projects: Vec<ProjectId>,
    pub layouts: HashMap<WorktreeRef, WorktreeLayout>,
    pub selection: Option<WorkspaceSelection>,
}

impl WorkspaceView {
    /// The stored UI state, for readers of the blob alone.
    pub fn as_deref(&self) -> Option<&str> {
        self.ui_state.as_deref()
    }

    /// Applies one op; `revs` holds each key's highest revision so far.
    fn apply(&mut self, op: Op, revs: &mut HashMap<Key, LayoutRev>) -> Result<(), DesyncKind> {
        match op {
            Op::Upsert(row) => {
                let rev = match &*row {
                    Row::WorktreeLayout(layout) => layout.rev,
                    Row::WorkspaceSelection(selection) => selection.rev,
                    _ => return Err(DesyncKind::WrongShape),
                };
                let key = row.key();
                if revs.get(&key).is_some_and(|old| *old >= rev) {
                    return Err(DesyncKind::LayoutStale);
                }
                revs.insert(key, rev);
                match *row {
                    Row::WorktreeLayout(layout) => {
                        self.layouts.insert(layout.worktree.clone(), layout);
                    }
                    Row::WorkspaceSelection(selection) => self.selection = Some(selection),
                    _ => unreachable!("checked above"),
                }
            }
            Op::Remove(Key::WorktreeLayout { worktree }) => {
                self.layouts.remove(&worktree);
            }
            Op::Remove(Key::WorkspaceSelection {}) => self.selection = None,
            _ => return Err(DesyncKind::WrongShape),
        }
        Ok(())
    }

    /// Each row's key and revision.
    fn revs(&self) -> HashMap<Key, LayoutRev> {
        let layouts = self.layouts.values().map(|l| {
            let key = Key::WorktreeLayout {
                worktree: l.worktree.clone(),
            };
            (key, l.rev)
        });
        let selection = self
            .selection
            .as_ref()
            .map(|s| (Key::WorkspaceSelection {}, s.rev));
        layouts.chain(selection).collect()
    }

    fn check(&self) -> Result<(), DesyncKind> {
        validate_workspace(self.layouts.values())
            .map_err(|e| DesyncKind::LayoutInvalid(e.to_string()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimelineView {
    /// The shown rows: everything in the scope from [`Self::low`] on.
    pub rows: BTreeMap<TimelinePos, TimelineRow>,
    by_id: HashMap<ItemId, TimelinePos>,
    /// Items in the scope, shown or not.
    pub len: u64,
    /// Where the next older page ends; `None` once the scope's start is
    /// shown.
    pub older: Option<PageCursor>,
}

impl TimelineView {
    /// The lowest position shown rows may have: rows below it are on older
    /// pages and their changes aren't published to this subscription.
    pub fn low(&self) -> TimelinePos {
        self.older.map_or(TimelinePos(0), |c| c.before)
    }

    pub fn get(&self, id: &ItemId) -> Option<&TimelineRow> {
        self.rows.get(self.by_id.get(id)?)
    }

    /// The scope's start is shown: every item in it is a shown row.
    fn complete(&self) -> bool {
        self.older.is_none()
    }

    fn remove(&mut self, id: &ItemId) -> Option<TimelineRow> {
        let pos = self.by_id.remove(id)?;
        self.rows.remove(&pos)
    }

    /// Shows `row`, returning the item's row it replaces.
    fn insert(&mut self, row: TimelineRow) -> Result<Option<TimelineRow>, DesyncKind> {
        if let Some(&pos) = self.by_id.get(&row.item.id)
            && pos != row.pos
        {
            return Err(DesyncKind::PosMoved(row.item.id.clone()));
        }
        if let Some(other) = self.rows.get(&row.pos)
            && other.item.id != row.item.id
        {
            return Err(DesyncKind::PosTaken(row.pos));
        }
        self.by_id.insert(row.item.id.clone(), row.pos);
        // The row at its position, if any, is the item's: checked above.
        Ok(self.rows.insert(row.pos, row))
    }
}

/// A handle's state no longer follows its subscription `sub`: resubscribe
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desync {
    pub handle: TopicHandle,
    pub sub: SubId,
    pub kind: DesyncKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesyncKind {
    SeqGap {
        expected: u64,
        got: u64,
    },
    /// A `Delta` or `PageAdded` before the subscription's snapshot.
    NoSnapshot,
    /// A snapshot, row or op that doesn't belong to the topic.
    WrongShape,
    /// A row or cursor from another projection epoch.
    Epoch,
    /// Timeline rows out of order, or below the shown range.
    Order,
    /// A change to an item that doesn't raise its revision.
    StaleRev(ItemId),
    /// The scope's rows are all shown, but not `len` of them.
    Len {
        len: u64,
        shown: u64,
    },
    PosMoved(ItemId),
    PosTaken(TimelinePos),
    /// An append to an item that isn't shown or isn't streaming text.
    AppendTarget(ItemId),
    BaseLen {
        id: ItemId,
        expected: u64,
        got: u32,
    },
    /// A page that doesn't continue the shown rows: overlapping them, out
    /// of order, from an old cursor, or after the scope's start.
    StalePage,
    /// A layout or selection row that doesn't raise its revision.
    LayoutStale,
    /// Layouts that break an invariant, alone or together.
    LayoutInvalid(String),
}

impl fmt::Display for Desync {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "topic {:?} desynced: {:?}", self.handle, self.kind)
    }
}

impl std::error::Error for Desync {}

/// What applying an event did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Nothing for the store, or a message for an old subscription.
    Ignored,
    /// The handle's view or status changed.
    Changed(TopicHandle),
    /// A new projection epoch: drop every cache derived from items.
    EpochChanged,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts tracking a topic the consumer subscribed.
    pub fn track(&mut self, handle: TopicHandle, topic: Topic) {
        self.topics.insert(
            handle,
            TopicState {
                topic,
                sub: None,
                next_seq: 0,
                awaiting: true,
                building: false,
                page_request: None,
                layout_revs: HashMap::new(),
                view: View::Empty,
            },
        );
    }

    pub fn untrack(&mut self, handle: TopicHandle) {
        self.topics.remove(&handle);
    }

    pub fn get(&self, handle: TopicHandle) -> Option<&TopicState> {
        self.topics.get(&handle)
    }

    pub fn handles(&self) -> impl Iterator<Item = TopicHandle> + '_ {
        self.topics.keys().copied()
    }

    /// Records the `LoadOlder` the consumer is about to send and returns
    /// what to pass to [`Client::load_older`](crate::Client::load_older);
    /// `None` if the scope's start is shown, the view isn't current, or a
    /// page is already on its way.
    pub fn begin_load_older(&mut self, handle: TopicHandle) -> Option<(SubId, PageCursor)> {
        let state = self.topics.get_mut(&handle)?;
        let View::Timeline(view) = &state.view else {
            return None;
        };
        if state.awaiting || state.page_request.is_some() {
            return None;
        }
        state.page_request = view.older;
        Some((state.sub?, state.page_request?))
    }

    /// Applies one event from the client. On `Err` the handle's view is no
    /// longer current: resubscribe it.
    pub fn apply(&mut self, event: Event) -> Result<Applied, Desync> {
        match event {
            Event::Welcome {
                projection_epoch, ..
            } => {
                let changed = self.epoch.is_some_and(|e| e != projection_epoch);
                self.epoch = Some(projection_epoch);
                Ok(if changed {
                    Applied::EpochChanged
                } else {
                    Applied::Ignored
                })
            }
            Event::State(state) => {
                if !matches!(state, ConnState::Synchronizing | ConnState::Ready) {
                    // The subscriptions ended with the connection.
                    for topic in self.topics.values_mut() {
                        topic.awaiting = true;
                        topic.building = false;
                        topic.page_request = None;
                    }
                }
                Ok(Applied::Ignored)
            }
            Event::Resubscribed { handle, sub } => {
                let Some(state) = self.topics.get_mut(&handle) else {
                    return Ok(Applied::Ignored);
                };
                // Subscription IDs only grow: an older one never takes the
                // handle back.
                if state.sub.is_some_and(|s| s.0 >= sub.0) {
                    return Ok(Applied::Ignored);
                }
                state.sub = Some(sub);
                state.next_seq = 0;
                state.awaiting = true;
                state.building = false;
                state.page_request = None;
                Ok(Applied::Changed(handle))
            }
            Event::Topic { handle, msg } => {
                let epoch = self.epoch;
                let Some(state) = self.topics.get_mut(&handle) else {
                    return Ok(Applied::Ignored);
                };
                match state.apply(msg, epoch) {
                    Ok(true) => Ok(Applied::Changed(handle)),
                    Ok(false) => Ok(Applied::Ignored),
                    Err(kind) => {
                        state.awaiting = true;
                        state.page_request = None;
                        Err(Desync {
                            handle,
                            sub: state.sub.expect("messages apply to a subscription"),
                            kind,
                        })
                    }
                }
            }
            _ => Ok(Applied::Ignored),
        }
    }
}

impl TopicState {
    /// Whether the view follows a live subscription.
    pub fn is_current(&self) -> bool {
        !self.awaiting
    }

    pub fn sub(&self) -> Option<SubId> {
        self.sub
    }

    fn apply(&mut self, msg: ServerMsg, epoch: Option<u64>) -> Result<bool, DesyncKind> {
        let (sub, seq) = match &msg {
            ServerMsg::Snapshot { sub, seq, .. }
            | ServerMsg::Delta { sub, seq, .. }
            | ServerMsg::PageAdded { sub, seq, .. } => (*sub, Some(*seq)),
            ServerMsg::Reset { sub, .. } => (*sub, None),
            _ => return Ok(false),
        };
        if Some(sub) != self.sub {
            return Ok(false);
        }
        if let Some(seq) = seq {
            if seq != self.next_seq {
                return Err(DesyncKind::SeqGap {
                    expected: self.next_seq,
                    got: seq,
                });
            }
            self.next_seq += 1;
        }
        let epoch_ok = |e: u64| epoch.is_none_or(|cur| cur == e);
        match msg {
            ServerMsg::Reset { .. } => {
                self.awaiting = true;
                self.page_request = None;
            }
            ServerMsg::Snapshot { body, .. } => {
                if let TopicSnapshot::Building {} = body {
                    self.building = true;
                    return Ok(true);
                }
                let mut view = snapshot_view(&self.topic, body, &epoch_ok)?;
                if let (View::Index(old), View::Index(new)) = (&self.view, &mut view) {
                    kept::snapshot(old, new);
                }
                self.view = view;
                self.layout_revs = match &self.view {
                    View::Workspace(view) => view.revs(),
                    _ => HashMap::new(),
                };
                self.awaiting = false;
                self.building = false;
                self.page_request = None;
            }
            ServerMsg::Delta { ops, .. } => {
                if self.awaiting {
                    return Err(DesyncKind::NoSnapshot);
                }
                if let View::Workspace(view) = &mut self.view {
                    let mut next = view.clone();
                    let mut revs = self.layout_revs.clone();
                    for op in ops {
                        next.apply(op, &mut revs)?;
                    }
                    next.check()?;
                    *view = next;
                    self.layout_revs = revs;
                    return Ok(true);
                }
                let ops = match &self.view {
                    View::Index(rows) => kept::delta(rows, ops),
                    _ => ops,
                };
                let scope = scope_of(&self.topic);
                // A single op fails before changing anything.
                let mut undo = (ops.len() > 1).then(Vec::new);
                for op in ops {
                    if let Err(e) = apply_op(&mut self.view, scope, op, &epoch_ok, undo.as_mut()) {
                        roll_back(&mut self.view, undo.unwrap_or_default());
                        return Err(e);
                    }
                }
            }
            ServerMsg::PageAdded { rows, older, .. } => {
                if self.awaiting {
                    return Err(DesyncKind::NoSnapshot);
                }
                self.page_request = None;
                let scope = scope_of(&self.topic);
                let View::Timeline(view) = &mut self.view else {
                    return Err(DesyncKind::WrongShape);
                };
                add_page(view, scope, rows, older, &epoch_ok)?;
            }
            _ => unreachable!(),
        }
        Ok(true)
    }
}

fn snapshot_view(
    topic: &Topic,
    body: TopicSnapshot,
    epoch_ok: &impl Fn(u64) -> bool,
) -> Result<View, DesyncKind> {
    match (topic, body) {
        (Topic::Index {}, TopicSnapshot::Index { rows }) => {
            let mut view = HashMap::new();
            for row in rows {
                upsert_index(&mut view, row)?;
            }
            Ok(View::Index(view))
        }
        (Topic::Live { .. }, TopicSnapshot::Live { live }) => {
            chasm_model::learn_model_names(live.models());
            Ok(View::Live(Some(live)))
        }
        (Topic::Jobs {}, TopicSnapshot::Jobs { snapshot }) => Ok(View::Jobs(snapshot)),
        (Topic::PullReview { .. }, TopicSnapshot::PullReview { review }) => {
            Ok(View::PullReview(review))
        }
        (Topic::StatusBar {}, TopicSnapshot::StatusBar { rows }) => {
            let mut items = BTreeMap::new();
            for row in rows {
                let Row::StatusItem(item) = row else {
                    return Err(DesyncKind::WrongShape);
                };
                if items.insert(item.file.clone(), *item).is_some() {
                    return Err(DesyncKind::WrongShape);
                }
            }
            Ok(View::StatusBar(items))
        }
        (Topic::Devices {}, TopicSnapshot::Devices { snapshot }) => Ok(View::Devices(snapshot)),
        (
            Topic::Workspace {},
            TopicSnapshot::Workspace {
                ui_state,
                display,
                config,
                profile,
                sidebar_projects,
                rows,
            },
        ) => {
            let mut view = WorkspaceView {
                ui_state,
                display,
                config: config.map(|c| *c),
                profile,
                sidebar_projects,
                ..WorkspaceView::default()
            };
            let mut revs = HashMap::new();
            for row in rows {
                if revs.contains_key(&row.key()) {
                    return Err(DesyncKind::WrongShape);
                }
                view.apply(Op::Upsert(Box::new(row)), &mut revs)?;
            }
            view.check()?;
            Ok(View::Workspace(view))
        }
        (Topic::Timeline { scope, .. }, TopicSnapshot::Timeline { rows, len, older }) => {
            let mut view = TimelineView {
                len,
                older,
                ..TimelineView::default()
            };
            if older.is_some_and(|c| !epoch_ok(c.epoch)) {
                return Err(DesyncKind::Epoch);
            }
            let mut last = None;
            for row in rows {
                if &row.item.scope != scope {
                    return Err(DesyncKind::WrongShape);
                }
                if !epoch_ok(row.rev.epoch) {
                    return Err(DesyncKind::Epoch);
                }
                if row.pos < view.low() || last.is_some_and(|l| l >= row.pos) {
                    return Err(DesyncKind::Order);
                }
                last = Some(row.pos);
                view.insert(row)?;
            }
            check_len(&view)?;
            Ok(View::Timeline(view))
        }
        _ => Err(DesyncKind::WrongShape),
    }
}

/// Shows an `Index` row, returning the row of its key it replaces.
fn upsert_index(rows: &mut HashMap<Key, Row>, row: Row) -> Result<(Key, Option<Row>), DesyncKind> {
    if !matches!(
        row,
        Row::Session(_)
            | Row::Terminal(_)
            | Row::Project(_)
            | Row::Worktree(_)
            | Row::WorktreeOp(_)
            | Row::WorktreeMerge(_)
            | Row::Automation(_)
            | Row::Daemon(_)
    ) {
        return Err(DesyncKind::WrongShape);
    }
    if let Row::Session(session) = &row
        && let Some(listed) = (session.defaults.as_ref()).and_then(|d| d.listed_model.as_deref())
    {
        chasm_model::learn_model_names(std::slice::from_ref(listed));
    }
    let key = row.key();
    let old = rows.insert(key.clone(), row);
    Ok((key, old))
}

/// The timeline scope a topic shows, if it is a timeline.
fn scope_of(topic: &Topic) -> Option<&ScopeId> {
    match topic {
        Topic::Timeline { scope, .. } => Some(scope),
        _ => None,
    }
}

/// How to take back one change of a `Delta` that failed later on.
enum Undo {
    Index(Key, Option<Box<Row>>),
    Live(Option<Box<LiveSnapshot>>),
    /// The item's row before; `None` if it wasn't shown.
    Item(ItemId, Option<Box<TimelineRow>>),
    Append {
        id: ItemId,
        len: usize,
        rev: ItemRev,
    },
    Len(u64),
    StatusItem(String, Option<Box<StatusItemRow>>),
}

fn roll_back(view: &mut View, undo: Vec<Undo>) {
    for undo in undo.into_iter().rev() {
        match (&mut *view, undo) {
            (View::Index(rows), Undo::Index(key, old)) => {
                match old {
                    Some(row) => rows.insert(key, *row),
                    None => rows.remove(&key),
                };
            }
            (View::Live(live), Undo::Live(old)) => *live = old,
            (View::Timeline(view), Undo::Item(id, old)) => {
                view.remove(&id);
                if let Some(row) = old {
                    view.by_id.insert(row.item.id.clone(), row.pos);
                    view.rows.insert(row.pos, *row);
                }
            }
            (View::Timeline(view), Undo::Append { id, len, rev }) => {
                if let Some(row) = view.by_id.get(&id).and_then(|pos| view.rows.get_mut(pos))
                    && let ItemBody::AssistantText { text, .. } | ItemBody::Reasoning { text } =
                        &mut row.item.body
                {
                    text.truncate(len);
                    row.rev = rev;
                }
            }
            (View::Timeline(view), Undo::Len(len)) => view.len = len,
            (View::StatusBar(items), Undo::StatusItem(file, old)) => {
                match old {
                    Some(item) => items.insert(file, *item),
                    None => items.remove(&file),
                };
            }
            _ => unreachable!("undo records match their view"),
        }
    }
}

fn apply_op(
    view: &mut View,
    scope: Option<&ScopeId>,
    op: Op,
    epoch_ok: &impl Fn(u64) -> bool,
    undo: Option<&mut Vec<Undo>>,
) -> Result<(), DesyncKind> {
    let record = |u| {
        if let Some(undo) = undo {
            undo.push(u);
        }
    };
    match (view, op) {
        (View::Index(rows), Op::Upsert(row)) => {
            let (key, old) = upsert_index(rows, *row)?;
            record(Undo::Index(key, old.map(Box::new)));
        }
        (View::Index(rows), Op::Remove(key)) => {
            if !matches!(
                key,
                Key::Session { .. }
                    | Key::Terminal { .. }
                    | Key::Project { .. }
                    | Key::Worktree { .. }
                    | Key::WorktreeOp { .. }
                    | Key::WorktreeMerge { .. }
                    | Key::Automation { .. }
                    | Key::Daemon {}
            ) {
                return Err(DesyncKind::WrongShape);
            }
            let old = rows.remove(&key);
            record(Undo::Index(key, old.map(Box::new)));
        }
        (View::Live(live), Op::Upsert(row)) => {
            let Row::Live(snapshot) = *row else {
                return Err(DesyncKind::WrongShape);
            };
            chasm_model::learn_model_names(snapshot.models());
            let old = live.replace(snapshot);
            record(Undo::Live(old));
        }
        (View::Live(live), Op::Remove(Key::Live {})) => record(Undo::Live(live.take())),
        (View::StatusBar(items), Op::Upsert(row)) => {
            let Row::StatusItem(item) = *row else {
                return Err(DesyncKind::WrongShape);
            };
            let file = item.file.clone();
            let old = items.insert(file.clone(), *item);
            record(Undo::StatusItem(file, old.map(Box::new)));
        }
        (View::StatusBar(items), Op::Remove(Key::StatusItem { file })) => {
            let old = items.remove(&file);
            record(Undo::StatusItem(file, old.map(Box::new)));
        }
        (View::Timeline(view), Op::Upsert(row)) => {
            let Row::Item(row) = *row else {
                return Err(DesyncKind::WrongShape);
            };
            if Some(&row.item.scope) != scope {
                return Err(DesyncKind::WrongShape);
            }
            if !epoch_ok(row.rev.epoch) {
                return Err(DesyncKind::Epoch);
            }
            let shown = view.get(&row.item.id);
            if shown.is_some_and(|old| old.rev.n >= row.rev.n) {
                return Err(DesyncKind::StaleRev(row.item.id.clone()));
            }
            // Rows on pages not loaded yet arrive with those pages.
            if row.pos >= view.low() || shown.is_some() {
                let id = row.item.id.clone();
                let old = view.insert(row)?;
                record(Undo::Item(id, old.map(Box::new)));
            }
        }
        (View::Timeline(view), Op::Remove(Key::Item { id })) => {
            if let Some(old) = view.remove(&id) {
                record(Undo::Item(id, Some(Box::new(old))));
            }
        }
        (
            View::Timeline(view),
            Op::Append {
                id,
                rev,
                base_len,
                text,
            },
        ) => {
            if !epoch_ok(rev.epoch) {
                return Err(DesyncKind::Epoch);
            }
            let row = view
                .by_id
                .get(&id)
                .and_then(|pos| view.rows.get_mut(pos))
                .ok_or_else(|| DesyncKind::AppendTarget(id.clone()))?;
            if row.item.status != ItemStatus::Streaming {
                return Err(DesyncKind::AppendTarget(id));
            }
            if row.rev.n >= rev.n {
                return Err(DesyncKind::StaleRev(id));
            }
            let old_rev = row.rev;
            let (ItemBody::AssistantText { text: current, .. }
            | ItemBody::Reasoning { text: current }) = &mut row.item.body
            else {
                return Err(DesyncKind::AppendTarget(id));
            };
            if current.len() != base_len as usize {
                return Err(DesyncKind::BaseLen {
                    id,
                    expected: current.len() as u64,
                    got: base_len,
                });
            }
            record(Undo::Append {
                id,
                len: current.len(),
                rev: old_rev,
            });
            current.push_str(&text);
            row.rev = rev;
        }
        (View::Timeline(view), Op::Len { len }) => {
            record(Undo::Len(std::mem::replace(&mut view.len, len)))
        }
        _ => return Err(DesyncKind::WrongShape),
    }
    Ok(())
}

/// Once the scope's start is shown, every item in it is.
fn check_len(view: &TimelineView) -> Result<(), DesyncKind> {
    let shown = view.rows.len() as u64;
    if view.complete() && shown != view.len {
        return Err(DesyncKind::Len {
            len: view.len,
            shown,
        });
    }
    Ok(())
}

/// Installs a page of rows before the shown ones, or rejects it whole.
///
/// chasmd answers a `LoadOlder` only if its cursor is the subscription's
/// current window start, and a subscription's snapshots and pages arrive in
/// the order chasmd queued them, so a page always continues the window it
/// arrives at. That holds even for a page asked for before a reset whose
/// snapshot kept the same window start; a page that doesn't fit is a bug.
fn add_page(
    view: &mut TimelineView,
    scope: Option<&ScopeId>,
    rows: Vec<TimelineRow>,
    older: Option<PageCursor>,
    epoch_ok: &impl Fn(u64) -> bool,
) -> Result<(), DesyncKind> {
    let Some(current) = view.older else {
        // The scope's start is already shown.
        return Err(DesyncKind::StalePage);
    };
    if !epoch_ok(current.epoch) {
        return Err(DesyncKind::StalePage);
    }
    if older.is_some_and(|c| !epoch_ok(c.epoch)) {
        return Err(DesyncKind::Epoch);
    }
    let low = older.map_or(TimelinePos(0), |c| c.before);
    if low > current.before {
        return Err(DesyncKind::StalePage);
    }
    let mut last: Option<TimelinePos> = None;
    let mut ids = HashSet::new();
    for row in &rows {
        if Some(&row.item.scope) != scope {
            return Err(DesyncKind::WrongShape);
        }
        if !epoch_ok(row.rev.epoch) {
            return Err(DesyncKind::Epoch);
        }
        if row.pos < low
            || row.pos >= current.before
            || last.is_some_and(|l| l >= row.pos)
            || view.by_id.contains_key(&row.item.id)
            || !ids.insert(&row.item.id)
        {
            return Err(DesyncKind::StalePage);
        }
        last = Some(row.pos);
    }
    let shown = view.rows.len() + rows.len();
    if older.is_none() && shown as u64 != view.len {
        return Err(DesyncKind::Len {
            len: view.len,
            shown: shown as u64,
        });
    }
    // Distinct new ids at free positions below the shown rows: no insert
    // fails.
    for row in rows {
        view.insert(row)?;
    }
    view.older = older;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_model::{Item, ItemStatus, ScopeId, SessionId};
    use chasm_protocol::layout::{Binding, Node, Window};
    use chasm_protocol::{ItemRev, PaneId, TerminalId, WindowId};

    use super::*;

    const H: TopicHandle = TopicHandle(0);
    const SUB: SubId = SubId(7);

    fn session() -> SessionId {
        "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
    }

    fn row(pos: u64, text: &str) -> TimelineRow {
        TimelineRow {
            pos: TimelinePos(pos),
            rev: ItemRev { epoch: 1, n: 1 },
            item: Item {
                id: ItemId::user(&pos.to_string()),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status: ItemStatus::Streaming,
                at_ms: 0,
                body: ItemBody::AssistantText {
                    text: text.into(),
                    resume_at: None,
                },
            },
            text_total: None,
        }
    }

    fn cursor(before: u64) -> PageCursor {
        PageCursor {
            epoch: 1,
            before: TimelinePos(before),
        }
    }

    fn topic(msg: ServerMsg) -> Event {
        Event::Topic { handle: H, msg }
    }

    /// A store following a timeline of rows 10 and 11, with older rows
    /// before 10.
    fn timeline() -> Store {
        let mut store = Store::new();
        store.track(
            H,
            Topic::Timeline {
                session: session(),
                scope: ScopeId::Main {},
                tail: 2,
            },
        );
        let welcome = Event::Welcome {
            instance: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            build_id: String::new(),
            build_seq: 0,
            projection_epoch: 1,
            phase: chasm_protocol::DaemonPhase::Ready {},
            store_id: String::new(),
        };
        store.apply(welcome).unwrap();
        store
            .apply(Event::Resubscribed {
                handle: H,
                sub: SUB,
            })
            .unwrap();
        store
            .apply(topic(ServerMsg::Snapshot {
                sub: SUB,
                seq: 0,
                body: TopicSnapshot::Timeline {
                    rows: vec![row(10, "a"), row(11, "é")],
                    len: 5,
                    older: Some(cursor(10)),
                },
            }))
            .unwrap();
        store
    }

    fn delta(seq: u64, ops: Vec<Op>) -> Event {
        topic(ServerMsg::Delta { sub: SUB, seq, ops })
    }

    fn append(pos: u64, base_len: u32, text: &str) -> Op {
        append_rev(pos, 2, base_len, text)
    }

    fn append_rev(pos: u64, n: u64, base_len: u32, text: &str) -> Op {
        Op::Append {
            id: ItemId::user(&pos.to_string()),
            rev: ItemRev { epoch: 1, n },
            base_len,
            text: text.into(),
        }
    }

    fn view(store: &Store) -> &TimelineView {
        match &store.get(H).unwrap().view {
            View::Timeline(v) => v,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn appends_check_base_len_in_bytes() {
        let mut store = timeline();
        store.apply(delta(1, vec![append(11, 2, "x")])).unwrap();
        assert_eq!(view(&store).rows[&TimelinePos(11)].rev.n, 2);
        let err = store
            .apply(delta(2, vec![append_rev(11, 3, 2, "y")]))
            .unwrap_err();
        assert_eq!(
            err.kind,
            DesyncKind::BaseLen {
                id: ItemId::user("11"),
                expected: 3,
                got: 2
            }
        );
        assert!(!store.get(H).unwrap().is_current());
    }

    #[test]
    fn seq_gap_is_rejected_and_old_subs_are_ignored() {
        let mut store = timeline();
        let err = store.apply(delta(2, vec![])).unwrap_err();
        assert_eq!(
            err.kind,
            DesyncKind::SeqGap {
                expected: 1,
                got: 2
            }
        );
        store
            .apply(Event::Resubscribed {
                handle: H,
                sub: SubId(8),
            })
            .unwrap();
        // The older subscription can't take the handle back.
        assert_eq!(
            store.apply(Event::Resubscribed {
                handle: H,
                sub: SUB
            }),
            Ok(Applied::Ignored)
        );
        assert_eq!(store.apply(delta(1, vec![])), Ok(Applied::Ignored));
    }

    #[test]
    fn pages_must_continue_the_window() {
        let page = |seq, rows, older| {
            topic(ServerMsg::PageAdded {
                sub: SUB,
                seq,
                rows,
                older,
            })
        };
        // Below the next page's cursor.
        let mut store = timeline();
        let err = store
            .apply(page(1, vec![row(5, "")], Some(cursor(6))))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::StalePage);

        // From a cursor of another epoch.
        let mut store = timeline();
        let mut stale = cursor(8);
        stale.epoch = 0;
        let err = store
            .apply(page(1, vec![row(9, "")], Some(stale)))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::Epoch);

        // Overlapping the shown rows.
        let mut store = timeline();
        assert_eq!(store.begin_load_older(H), Some((SUB, cursor(10))));
        assert_eq!(store.begin_load_older(H), None, "one page at a time");
        let err = store
            .apply(page(1, vec![row(10, "")], Some(cursor(9))))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::StalePage);

        // Between a reset and its snapshot.
        let mut store = timeline();
        store.begin_load_older(H);
        store
            .apply(topic(ServerMsg::Reset {
                sub: SUB,
                reason: chasm_protocol::ResetReason::SlowConsumer {},
            }))
            .unwrap();
        let err = store
            .apply(page(1, vec![row(9, "")], Some(cursor(9))))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::NoSnapshot);

        // After the scope's start is shown.
        let mut store = timeline();
        let start = vec![row(7, ""), row(8, ""), row(9, "")];
        store.apply(page(1, start, None)).unwrap();
        let err = store.apply(page(2, vec![], None)).unwrap_err();
        assert_eq!(err.kind, DesyncKind::StalePage);

        // Claiming the scope's start with items missing.
        let mut store = timeline();
        let err = store.apply(page(1, vec![row(9, "")], None)).unwrap_err();
        assert_eq!(err.kind, DesyncKind::Len { len: 5, shown: 3 });

        // The same item twice.
        let mut store = timeline();
        let mut twin = row(8, "");
        twin.item.id = ItemId::user("9");
        let err = store
            .apply(page(1, vec![twin, row(9, "")], Some(cursor(8))))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::StalePage);
        assert_eq!(view(&store).rows.len(), 2);

        // A good page.
        let mut store = timeline();
        store.begin_load_older(H);
        store
            .apply(page(1, vec![row(8, ""), row(9, "")], Some(cursor(8))))
            .unwrap();
        assert_eq!(view(&store).rows.len(), 4);
        assert_eq!(view(&store).low(), TimelinePos(8));
        // Changes to rows below the window wait for their page.
        store
            .apply(delta(2, vec![Op::Upsert(Box::new(Row::Item(row(3, "z"))))]))
            .unwrap();
        assert_eq!(view(&store).rows.len(), 4);
    }

    #[test]
    fn a_rejected_delta_changes_nothing() {
        let mut store = timeline();
        let before = view(&store).clone();
        let mut newer = row(10, "b");
        newer.rev.n = 3;
        let ops = vec![
            Op::Upsert(Box::new(Row::Item(newer))),
            Op::Remove(Key::Item {
                id: ItemId::user("11"),
            }),
            Op::Upsert(Box::new(Row::Item(row(12, "c")))),
            Op::Len { len: 6 },
            append(12, 1, "x"),
            append_rev(12, 3, 7, "y"),
        ];
        let err = store.apply(delta(1, ops)).unwrap_err();
        assert!(matches!(err.kind, DesyncKind::BaseLen { .. }));
        assert_eq!(err.sub, SUB);
        assert_eq!(view(&store), &before);
    }

    #[test]
    fn rows_must_fit_the_scope_and_advance() {
        let upsert = |row: TimelineRow| delta(1, vec![Op::Upsert(Box::new(Row::Item(row)))]);
        let mut store = timeline();
        let mut agent = row(12, "");
        agent.item.scope = ScopeId::Agent {
            task: chasm_model::TaskId("t1".into()),
        };
        let err = store.apply(upsert(agent)).unwrap_err();
        assert_eq!(err.kind, DesyncKind::WrongShape);

        let mut store = timeline();
        let err = store.apply(upsert(row(11, "old"))).unwrap_err();
        assert_eq!(err.kind, DesyncKind::StaleRev(ItemId::user("11")));

        let mut store = timeline();
        let mut done = row(11, "é");
        done.rev.n = 2;
        done.item.status = ItemStatus::Complete;
        store.apply(upsert(done)).unwrap();
        let err = store
            .apply(delta(2, vec![append_rev(11, 3, 2, "x")]))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::AppendTarget(ItemId::user("11")));

        // A shown row reported below the window has moved.
        let mut store = timeline();
        let mut moved = row(3, "");
        moved.item.id = ItemId::user("10");
        moved.rev.n = 2;
        let err = store.apply(upsert(moved)).unwrap_err();
        assert_eq!(err.kind, DesyncKind::PosMoved(ItemId::user("10")));
    }

    #[test]
    fn views_stop_being_current_with_the_connection() {
        let mut store = timeline();
        assert!(store.get(H).unwrap().is_current());
        store.apply(Event::State(ConnState::Disconnected)).unwrap();
        assert!(!store.get(H).unwrap().is_current());
        assert_eq!(store.begin_load_older(H), None);
        assert_eq!(view(&store).rows.len(), 2, "the last state stays shown");
    }

    #[test]
    fn rows_from_another_epoch_are_rejected() {
        let mut store = timeline();
        let mut stale = row(12, "");
        stale.rev.epoch = 0;
        let err = store
            .apply(delta(1, vec![Op::Upsert(Box::new(Row::Item(stale)))]))
            .unwrap_err();
        assert_eq!(err.kind, DesyncKind::Epoch);
    }

    fn selection(rev: u64) -> Row {
        Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(rev),
            worktree: None,
        })
    }

    fn workspace(rows: Vec<Row>) -> (Store, Result<Applied, Desync>) {
        let mut store = Store::new();
        store.track(H, Topic::Workspace {});
        store
            .apply(Event::Resubscribed {
                handle: H,
                sub: SUB,
            })
            .unwrap();
        let applied = store.apply(topic(ServerMsg::Snapshot {
            sub: SUB,
            seq: 0,
            body: TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                ui_state: None,
                display: None,
                config: None,
                profile: None,
                rows,
            },
        }));
        (store, applied)
    }

    fn workspace_delta(store: &mut Store, seq: u64, ops: Vec<Op>) -> Result<Applied, DesyncKind> {
        store
            .apply(topic(ServerMsg::Delta { sub: SUB, seq, ops }))
            .map_err(|d| d.kind)
    }

    /// A worktree's layout with a terminal in each of `terminals` windows.
    fn layout(path: &str, rev: u64, terminals: &[u128]) -> Row {
        let windows: Vec<Window> = terminals
            .iter()
            .map(|&n| Window {
                id: WindowId(ulid::Ulid(100 + n)),
                name: None,
                root: Node::leaf(
                    PaneId(ulid::Ulid(200 + n)),
                    Binding::Terminal {
                        terminal: TerminalId(ulid::Ulid(n)),
                    },
                ),
                selected: PaneId(ulid::Ulid(200 + n)),
                zoomed: false,
            })
            .collect();
        Row::WorktreeLayout(WorktreeLayout {
            worktree: worktree(path),
            rev: LayoutRev(rev),
            active: windows.first().map(|w| w.id),
            windows,
            previous: None,
        })
    }

    fn worktree(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    #[test]
    fn a_terminal_moves_between_worktrees_in_one_delta_and_is_never_in_two() {
        let (mut store, applied) = workspace(vec![layout("/a", 1, &[1]), layout("/b", 1, &[2])]);
        applied.unwrap();
        let upsert = |row| Op::Upsert(Box::new(row));
        // Terminal 2 is in both until the second op.
        let moved = vec![
            upsert(layout("/a", 2, &[1, 2])),
            Op::Remove(Key::WorktreeLayout {
                worktree: worktree("/b"),
            }),
        ];
        workspace_delta(&mut store, 1, moved).unwrap();
        let before = store.get(H).unwrap().view.clone();
        let twice = vec![upsert(selection(1)), upsert(layout("/b", 2, &[2]))];
        assert!(matches!(
            workspace_delta(&mut store, 2, twice),
            Err(DesyncKind::LayoutInvalid(_))
        ));
        assert_eq!(store.get(H).unwrap().view, before);
    }

    #[test]
    fn a_workspace_snapshot_repeats_no_key() {
        for rows in [
            vec![selection(1), selection(2)],
            vec![selection(2), selection(1)],
        ] {
            let (_, applied) = workspace(rows);
            assert_eq!(applied.unwrap_err().kind, DesyncKind::WrongShape);
        }
    }

    #[test]
    fn a_removed_workspace_row_cant_come_back_older() {
        let (mut store, applied) = workspace(vec![selection(8)]);
        applied.unwrap();
        let remove = || Op::Remove(Key::WorkspaceSelection {});
        let upsert = |rev| Op::Upsert(Box::new(selection(rev)));
        assert_eq!(
            workspace_delta(&mut store, 1, vec![remove(), upsert(7)]),
            Err(DesyncKind::LayoutStale)
        );
        // Nothing of the rejected delta stayed.
        let View::Workspace(view) = &store.get(H).unwrap().view else {
            panic!()
        };
        assert_eq!(
            view.selection,
            Some(WorkspaceSelection {
                rev: LayoutRev(8),
                worktree: None
            })
        );

        let (mut store, _) = workspace(vec![selection(8)]);
        workspace_delta(&mut store, 1, vec![remove()]).unwrap();
        assert_eq!(
            workspace_delta(&mut store, 2, vec![upsert(8)]),
            Err(DesyncKind::LayoutStale)
        );
        let (mut store, _) = workspace(vec![selection(8)]);
        workspace_delta(&mut store, 1, vec![remove()]).unwrap();
        workspace_delta(&mut store, 2, vec![upsert(9)]).unwrap();
    }
}
