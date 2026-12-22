//! The sheet that cleans up worktrees: the candidates chasmd lists, grouped
//! by why they could go, the merged ones selected, each checked in full
//! before it can be removed, and the removals paced one per project and
//! two at a time.
//!
//! Opened for worktrees chosen together in the sidebar, it lists only
//! those, each selected and checked unless something holds it.

use crate::style::Pressable;
use chasm_ui::float::Floats as _;
use std::collections::{HashMap, HashSet};

use chasm_client::View;
use chasm_protocol::{
    ActResult, Action, CleanupCandidate, CleanupReason, Created, FetchBody, FetchId, FetchReq,
    Hold, Key, ProjectId, Rejection, RemovalPolicy, RemovedBranch, Row as IndexRow, Topic,
    WorktreeInspection, WorktreeRef, WorktreeSize,
};
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Window, actions, div, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::fmt::{bytes, plural};
use crate::icons::{Icon, icon};
use crate::paths::basename;
use crate::sheet::{Look, button, checking, fetch_error, kbd};
use crate::sidebar::now_ms;
use crate::style;
use crate::style::Typed as _;
use crate::style::modal_shadow;
use crate::sync::{Acked, Fetched, Lease, SyncHub};

actions!(cleanup, [Dismiss, Confirm]);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some("CleanupSheet")),
        KeyBinding::new("enter", Confirm, Some("CleanupSheet")),
    ]);
}

/// The worktrees the sheet lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every project's candidates.
    All,
    /// One project's candidates.
    Project(ProjectId),
    /// These worktrees, chosen together in the sidebar: each is selected
    /// unless something holds it.
    Picked(Vec<WorktreeRef>),
}

/// Removals running at once, and in one project.
const REMOVING_AT_ONCE: usize = 2;
/// Fetches the sheet keeps in flight on chasmd's shared pool of two.
const FETCHING_AT_ONCE: usize = 2;

/// What the sheet asks of the shell.
pub enum CleanupEvent {
    /// Closed, or hidden while removals go on.
    Dismissed,
    /// Open the single remove sheet for this worktree.
    Review(WorktreeRef),
    /// Open the project's Recently removed.
    Restore(ProjectId),
    /// The removals ended, as this says; `failed` if any didn't.
    Finished { summary: String, failed: bool },
}

enum Load<T> {
    Idle,
    Pending(FetchId),
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) => Some(t),
            _ => None,
        }
    }

    fn is(&self, req: FetchId) -> bool {
        matches!(self, Load::Pending(r) if *r == req)
    }
}

#[derive(Clone)]
enum Status {
    Idle,
    /// Waiting its turn.
    Queued,
    Removing(chasm_model::ActionId),
    /// Removed; with why its branch stayed if asked to go.
    Removed {
        kept: Option<String>,
    },
    /// chasmd found it changed since it was checked, and kept it.
    Changed(Vec<String>),
    /// Why; and the operation and attempt chasmd keeps for it, if it ran.
    Failed(
        String,
        Option<(chasm_model::ActionId, chasm_model::ActionId)>,
    ),
}

struct Row {
    c: CleanupCandidate,
    project: String,
    inspection: Load<Box<WorktreeInspection>>,
    size: Load<WorktreeSize>,
    selected: bool,
    /// The user chose: a later check doesn't change the selection.
    touched: bool,
    delete_branch: bool,
    status: Status,
}

impl Row {
    fn new(c: CleanupCandidate, project: String) -> Self {
        let merged = c.merge.as_ref().is_some_and(|m| m.merged_at_head());
        Row {
            selected: c.preselect(),
            delete_branch: merged,
            touched: false,
            c,
            project,
            inspection: Load::Idle,
            size: Load::Idle,
            status: Status::Idle,
        }
    }

    /// What holds it, by the full check if it had one, else by the light
    /// pass; none for a worktree that wasn't checked.
    fn holds(&self) -> &[Hold] {
        match self.inspection.ready() {
            Some(i) => &i.holds,
            None => self.c.holds.as_deref().unwrap_or_default(),
        }
    }

    fn held(&self) -> bool {
        self.holds().iter().any(Hold::is_hard)
    }

    fn token(&self) -> Option<&str> {
        self.inspection.ready()?.token.as_deref()
    }

    fn group(&self) -> Group {
        match self.c.reasons.first() {
            None => Group::Other,
            Some(_) if self.held() => Group::Held,
            Some(reason) => Group::Reason(*reason),
        }
    }

    /// It can be selected: checked in full, holding nothing.
    fn selectable(&self) -> bool {
        !self.held()
            && matches!(self.status, Status::Idle)
            && match &self.inspection {
                Load::Ready(i) => i.token.is_some(),
                Load::Failed(_) => false,
                Load::Idle | Load::Pending(_) => self.c.holds.is_some(),
            }
    }

    fn running(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Removing(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Reason(CleanupReason),
    Held,
    Other,
}

impl Group {
    const ORDER: [Group; 7] = [
        Group::Reason(CleanupReason::PrMerged),
        Group::Reason(CleanupReason::NothingBeyondBase),
        Group::Reason(CleanupReason::PrClosed),
        Group::Reason(CleanupReason::RemoteGone),
        Group::Reason(CleanupReason::Idle),
        Group::Held,
        Group::Other,
    ];

    fn title(self) -> String {
        match self {
            Group::Reason(CleanupReason::PrMerged) => "PR merged".into(),
            Group::Reason(CleanupReason::NothingBeyondBase) => "Nothing beyond base".into(),
            Group::Reason(CleanupReason::PrClosed) => "PR closed".into(),
            Group::Reason(CleanupReason::RemoteGone) => "Remote branch gone".into(),
            Group::Reason(CleanupReason::Idle) => "Idle".into(),
            Group::Held => "Held".into(),
            Group::Other => "Other worktrees".into(),
        }
    }

    fn folds(self) -> bool {
        matches!(self, Group::Held | Group::Other)
    }
}

/// Where the worktrees of the sheet's scope are.
#[derive(Debug, PartialEq, Eq)]
enum List<'a> {
    Loading,
    Failed(&'a str),
    Shown,
}

/// The removals the user confirmed, from Remove until the last ends.
struct Run {
    ended: bool,
}

pub struct Cleanup {
    hub: Entity<SyncHub>,
    /// The index, for each removal's step while it runs.
    index: Lease,
    /// Project names, by ID.
    names: HashMap<ProjectId, String>,
    scope: Option<ProjectId>,
    /// The worktrees chosen in the sidebar, in their order, when it lists
    /// only those.
    picked: Option<Vec<WorktreeRef>>,
    scope_open: bool,
    /// What was asked of chasmd: a project's worktrees, or with None every
    /// project's. A scope asks for no more than it shows, so another
    /// project that is slow or can't be read doesn't hold it up. Each
    /// answer is the projects it couldn't list, with why.
    lists: HashMap<Option<ProjectId>, Load<Vec<(ProjectId, String)>>>,
    rows: Vec<Row>,
    open: HashSet<Group>,
    run: Option<Run>,
    error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<CleanupEvent> for Cleanup {}

impl Focusable for Cleanup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Cleanup {
    pub fn new(
        scope: Scope,
        names: HashMap<ProjectId, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut sheet = Self {
            hub,
            index,
            names,
            scope: None,
            picked: None,
            scope_open: false,
            lists: HashMap::new(),
            rows: Vec::new(),
            open: HashSet::new(),
            run: None,
            error: None,
            focus,
        };
        sheet.set_scope(scope);
        sheet.ask(cx);
        sheet
    }

    /// Shows the sheet again: for `scope`, unless removals still run.
    pub fn show(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.run.is_none() {
            self.set_scope(scope);
            self.ask(cx);
            self.pump(cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn set_scope(&mut self, scope: Scope) {
        (self.scope, self.picked) = match scope {
            Scope::All => (None, None),
            Scope::Project(p) => (Some(p), None),
            Scope::Picked(worktrees) => (None, Some(worktrees)),
        };
        if self.picked.is_some() {
            for row in &mut self.rows {
                row.selected = false;
            }
            self.pick();
        }
    }

    /// The projects the scope shows worktrees of; None is all of them.
    fn projects(&self) -> Vec<Option<ProjectId>> {
        let Some(picked) = &self.picked else {
            return vec![self.scope.clone()];
        };
        let mut projects = Vec::new();
        for w in picked {
            let project = Some(w.project.clone());
            if !projects.contains(&project) {
                projects.push(project);
            }
        }
        projects
    }

    /// Whether `project`'s worktrees were listed, by themselves or with
    /// every project's. That list leaves out a project whose folder is
    /// missing, so one without a row in it is asked for by itself.
    fn listed(&self, project: &Option<ProjectId>) -> bool {
        let ready = |p| self.lists.get(p).is_some_and(|l| l.ready().is_some());
        ready(project)
            || (ready(&None)
                && self
                    .rows
                    .iter()
                    .any(|r| Some(&r.c.worktree.project) == project.as_ref()))
    }

    /// Asks chasmd for the worktrees of the scope not listed yet.
    fn ask(&mut self, cx: &mut Context<Self>) {
        for project in self.projects() {
            self.ask_for(project, cx);
        }
    }

    fn ask_for(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.listed(&project) || matches!(self.lists.get(&project), Some(Load::Pending(_))) {
            return;
        }
        let me = cx.weak_entity();
        let what = FetchReq::CleanupCandidates {
            project: project.clone(),
        };
        let req = (self.hub).update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched));
        self.lists.insert(project, Load::Pending(req));
    }

    fn list(&self) -> List<'_> {
        let mut list = List::Shown;
        for project in self.projects() {
            if self.listed(&project) {
                continue;
            }
            match self.lists.get(&project) {
                Some(Load::Failed(why)) => return List::Failed(why),
                _ => list = List::Loading,
            }
        }
        list
    }

    /// Takes in the worktrees listed. One listed before keeps its row,
    /// with its checks and selection.
    fn add(&mut self, rows: &[CleanupCandidate]) {
        let known: HashSet<ProjectId> = (self.rows.iter())
            .map(|r| r.c.worktree.project.clone())
            .collect();
        for c in rows.iter().filter(|c| !known.contains(&c.worktree.project)) {
            let mut row = Row::new(c.clone(), self.name(&c.worktree.project));
            if let Some(picked) = &self.picked {
                row.selected = picked.contains(&c.worktree) && !row.held();
            }
            self.rows.push(row);
        }
        self.rows.sort_by(|a, b| {
            let key = |r: &Row| (r.project.to_lowercase(), r.c.worktree.project.0.clone());
            key(a).cmp(&key(b))
        });
    }

    fn name(&self, project: &ProjectId) -> String {
        let name = self.names.get(project).cloned();
        name.unwrap_or_else(|| "Project".into())
    }

    /// What to say of each project of the scope that couldn't be listed;
    /// for worktrees picked, which of them that leaves out.
    fn failures(&self) -> Vec<String> {
        (self.projects().iter())
            .filter_map(|project| self.lists.get(project)?.ready())
            .flatten()
            .map(|(p, why)| {
                let name = self.name(p);
                let Some(picked) = &self.picked else {
                    return format!("{name}: {why}.");
                };
                let worktrees: Vec<&str> = (picked.iter())
                    .filter(|w| w.project == *p)
                    .map(|w| basename(&w.path))
                    .collect();
                format!(
                    "{} in {name} can't be removed: {why}.",
                    worktrees.join(", ")
                )
            })
            .collect()
    }

    /// Selects the worktrees picked that nothing found holds.
    fn pick(&mut self) {
        let Some(picked) = &self.picked else { return };
        for row in &mut self.rows {
            if picked.contains(&row.c.worktree) {
                row.selected = !row.held() && matches!(row.status, Status::Idle);
            }
        }
    }

    /// Whether `group` shows folded until opened: never for worktrees
    /// picked, which all show.
    fn folds(&self, group: Group) -> bool {
        self.picked.is_none() && group.folds()
    }

    /// Removals are queued or running.
    pub fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| !r.ended)
    }

    fn in_scope(&self, row: &Row) -> bool {
        match &self.picked {
            Some(picked) => picked.contains(&row.c.worktree),
            None => (self.scope.as_ref()).is_none_or(|p| *p == row.c.worktree.project),
        }
    }

    fn shown(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.in_scope(r))
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let asked = (self.lists.iter())
            .find(|(_, l)| l.is(fetched.req))
            .map(|(project, _)| project.clone());
        if let Some(project) = asked {
            let load = match &fetched.body {
                Ok(FetchBody::CleanupCandidates { rows, failed }) => {
                    self.add(rows);
                    Load::Ready(failed.clone())
                }
                Ok(_) => Load::Failed("chasmd answered something else.".into()),
                Err(e) => Load::Failed(fetch_error(e)),
            };
            self.lists.insert(project, load);
            self.pump(cx);
            cx.notify();
            return;
        }
        let req = fetched.req;
        let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.inspection.is(req) || r.size.is(req))
        else {
            return;
        };
        match &fetched.body {
            Ok(FetchBody::InspectWorktree { inspection }) if row.inspection.is(req) => {
                let ignored =
                    |holds: &[Hold]| holds.iter().any(|h| matches!(h, Hold::IgnoredFiles { .. }));
                let newly_ignored = ignored(&inspection.holds) && !ignored(row.holds());
                // The removal is by this check: its branch goes only if
                // it shows the branch merged.
                if !(inspection.merge.as_ref()).is_some_and(|m| m.merged_at_head()) {
                    row.delete_branch = false;
                }
                row.inspection = Load::Ready(inspection.clone());
                if !row.selectable() || (newly_ignored && !row.touched) {
                    row.selected = false;
                }
            }
            Ok(FetchBody::WorktreeSize { size }) if row.size.is(req) => {
                row.size = Load::Ready(size.clone())
            }
            Ok(_) => {
                let failed = "chasmd answered something else.".to_string();
                if row.size.is(req) {
                    row.size = Load::Failed(failed);
                } else {
                    row.inspection = Load::Failed(failed);
                    row.selected = false;
                }
            }
            Err(e) if row.size.is(req) => row.size = Load::Failed(fetch_error(e)),
            Err(e) => {
                row.inspection = Load::Failed(fetch_error(e));
                row.selected = false;
            }
        }
        self.pump(cx);
        cx.notify();
    }

    /// Starts the next checks: full inspections of what can be removed,
    /// the selected first, then sizes; no more than chasmd's pool runs.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() || self.list() != List::Shown {
            return;
        }
        let pending = |r: &Row| {
            usize::from(matches!(r.inspection, Load::Pending(_)))
                + usize::from(matches!(r.size, Load::Pending(_)))
        };
        let mut busy: usize = self.rows.iter().map(pending).sum();
        let open = |this: &Self, r: &Row| {
            let g = r.group();
            !this.folds(g) || this.open.contains(&g)
        };
        // Full checks: unheld rows of the open groups, the selected first.
        let mut inspect: Vec<usize> = self
            .shown()
            .filter(|(_, r)| {
                matches!(r.inspection, Load::Idle)
                    && !r.held()
                    && matches!(r.status, Status::Idle)
                    && open(self, r)
            })
            .map(|(i, _)| i)
            .collect();
        inspect.sort_by_key(|i| !self.rows[*i].selected);
        let mut sizes: Vec<usize> = self
            .shown()
            .filter(|(_, r)| {
                matches!(r.size, Load::Idle) && matches!(r.status, Status::Idle) && open(self, r)
            })
            .map(|(i, _)| i)
            .collect();
        sizes.sort_by_key(|i| !self.rows[*i].selected);
        let sizing = |rows: &[Row]| {
            rows.iter()
                .filter(|r| matches!(r.size, Load::Pending(_)))
                .count()
        };
        let checking = |rows: &[Row]| {
            rows.iter()
                .any(|r| matches!(r.inspection, Load::Pending(_)))
        };
        let mut inspect = inspect.into_iter();
        let mut sizes = sizes.into_iter();
        while busy < FETCHING_AT_ONCE {
            // A walk can take seconds: one at a time while rows wait for
            // their check, keeping a slot for it.
            let size_ok = sizing(&self.rows) == 0 || (inspect.len() == 0 && !checking(&self.rows));
            if let Some(i) = inspect.next() {
                let worktree = self.rows[i].c.worktree.clone();
                let me = cx.weak_entity();
                let req = self.hub.update(cx, |hub, _| {
                    hub.fetch_to(FetchReq::InspectWorktree { worktree }, me, Self::fetched)
                });
                self.rows[i].inspection = Load::Pending(req);
            } else if let Some(i) = sizes.next().filter(|_| size_ok) {
                let worktree = self.rows[i].c.worktree.clone();
                let me = cx.weak_entity();
                let req = self.hub.update(cx, |hub, _| {
                    let what = FetchReq::WorktreeSize {
                        worktree,
                        fresh: false,
                    };
                    hub.fetch_to(what, me, Self::fetched)
                });
                self.rows[i].size = Load::Pending(req);
            } else {
                break;
            }
            busy += 1;
        }
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(i) else {
            return;
        };
        if self.run.is_some() || (!row.selected && !row.selectable()) {
            return;
        }
        row.selected = !row.selected;
        row.touched = true;
        self.pump(cx);
        cx.notify();
    }

    fn toggle_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        let rows: Vec<usize> = (self.shown())
            .filter(|(_, r)| r.group() == group)
            .map(|(i, _)| i)
            .collect();
        if self.folds(group) {
            if self.open.remove(&group) {
                // What is selected is always in sight.
                for i in rows {
                    self.rows[i].selected = false;
                }
            } else {
                self.open.insert(group);
            }
            self.pump(cx);
            cx.notify();
            return;
        }
        let all = (rows.iter().map(|i| &self.rows[*i]))
            .filter(|r| r.selectable())
            .all(|r| r.selected);
        for i in rows {
            let row = &mut self.rows[i];
            if row.selectable() {
                row.selected = !all;
                row.touched = true;
            }
        }
        self.pump(cx);
        cx.notify();
    }

    fn selected(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.shown().filter(|(_, r)| r.selected)
    }

    /// Every selected row was checked and can go.
    fn ready(&self) -> bool {
        let mut any = false;
        for (_, r) in self.selected() {
            if r.token().is_none() || r.held() {
                return false;
            }
            any = true;
        }
        any
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() || !self.ready() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            self.error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        self.start(cx);
    }

    /// Queues the selected rows and sends the first removals.
    fn start(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<usize> = self.selected().map(|(i, _)| i).collect();
        for i in chosen {
            self.rows[i].status = Status::Queued;
        }
        self.error = None;
        self.scope_open = false;
        self.run = Some(Run { ended: false });
        self.next_removals(cx);
        cx.notify();
    }

    /// Sends the next removals: one per project, two at a time.
    fn next_removals(&mut self, cx: &mut Context<Self>) {
        loop {
            let removing: Vec<&ProjectId> = self
                .rows
                .iter()
                .filter(|r| matches!(r.status, Status::Removing(_)))
                .map(|r| &r.c.worktree.project)
                .collect();
            if removing.len() >= REMOVING_AT_ONCE {
                break;
            }
            let next = self.rows.iter().position(|r| {
                matches!(r.status, Status::Queued) && !removing.contains(&&r.c.worktree.project)
            });
            let Some(i) = next else { break };
            let row = &mut self.rows[i];
            let Some(token) = row.token().map(str::to_owned) else {
                row.status = Status::Failed("it wasn't checked".into(), None);
                continue;
            };
            let action = Action::RemoveWorktree {
                worktree: row.c.worktree.clone(),
                token,
                delete_branch: row.delete_branch,
                policy: RemovalPolicy::Cleanup {},
            };
            row.status = Status::Removing(self.hub.update(cx, |hub, _| hub.act(action)));
        }
        let Some(run) = &mut self.run else { return };
        if run.ended || self.rows.iter().any(Row::running) {
            return;
        }
        run.ended = true;
        let summary = self.summary();
        let failed = (self.rows.iter()).any(|r| matches!(r.status, Status::Failed(..)));
        self.forget_failed(cx);
        cx.emit(CleanupEvent::Finished { summary, failed });
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| matches!(r.status, Status::Removing(id) if id == acked.id))
        else {
            return;
        };
        row.selected = false;
        row.status = match &acked.result {
            ActResult::Done { created, .. } => Status::Removed {
                kept: match created {
                    Some(Created::Removed {
                        branch: RemovedBranch::NotDeleted { reason, .. },
                        ..
                    }) => Some(reason.clone()),
                    _ => None,
                },
            },
            ActResult::Rejected {
                reason:
                    Rejection::WorktreeChanged {
                        changes,
                        inspection,
                        ..
                    },
            } => {
                row.inspection = match inspection {
                    Some(i) => Load::Ready(i.clone()),
                    None => Load::Idle,
                };
                Status::Changed(changes.clone())
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => Status::Failed(failure.message.clone(), Some((acked.id, acked.id))),
            ActResult::Rejected { reason } => Status::Failed(describe(reason), None),
        };
        self.next_removals(cx);
        cx.notify();
    }

    /// Dismisses the failed removals chasmd still keeps as operations, so
    /// they don't linger once the sheet has told the user. One a retry
    /// from elsewhere replaced is left to that run.
    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        let failed: Vec<_> = (self.rows.iter())
            .filter_map(|r| match r.status {
                Status::Failed(_, Some(ids)) => Some(ids),
                _ => None,
            })
            .collect();
        for (op, attempt) in failed {
            if self.op_attempt(op, cx) == Some(attempt) {
                self.hub.update(cx, |hub, _| {
                    hub.act(Action::DismissWorktreeOp { op, attempt })
                });
            }
        }
    }

    fn op_attempt(&self, op: chasm_model::ActionId, cx: &App) -> Option<chasm_model::ActionId> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id: op }) {
                Some(IndexRow::WorktreeOp(row)) => Some(row.attempt),
                _ => None,
            },
            _ => None,
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.running() {
            self.forget_failed(cx);
        }
        cx.emit(CleanupEvent::Dismissed);
    }

    /// "Removed 7 · freed about 12.3 GB · 1 changed since you looked".
    fn summary(&self) -> String {
        let (mut removed, mut kept, mut changed, mut failed) = (0, 0, 0, 0);
        let (mut freed, mut partial) = (0u64, false);
        for r in &self.rows {
            match &r.status {
                Status::Removed { kept: k } => {
                    removed += 1;
                    kept += usize::from(k.is_some());
                    match r.size.ready() {
                        Some(s) => {
                            freed += s.bytes;
                            partial |= s.partial;
                        }
                        None => partial = true,
                    }
                }
                Status::Changed(_) => changed += 1,
                Status::Failed(..) => failed += 1,
                _ => {}
            }
        }
        let mut parts = vec![format!(
            "Removed {}",
            plural(removed, "worktree", "worktrees")
        )];
        if freed > 0 {
            let more = if partial { "at least" } else { "about" };
            parts.push(format!("freed {more} {}", bytes(freed)));
        }
        if kept > 0 {
            parts.push(format!("{} kept", plural(kept, "branch", "branches")));
        }
        if changed > 0 {
            parts.push(format!("{changed} changed since you looked"));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        parts.join(" · ")
    }

    fn op_step(&self, id: chasm_model::ActionId, cx: &App) -> Option<String> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(IndexRow::WorktreeOp(row)) => row.steps.get(row.step as usize).cloned(),
                _ => None,
            },
            _ => None,
        }
    }

    fn header(&self, cx: &App) -> gpui::AnyElement {
        let line = div()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .ty(style::ty::LABEL)
            .text_color(style::muted());
        if let Some(run) = &self.run {
            if !run.ended {
                let left = self.rows.iter().filter(|r| r.running()).count();
                return line
                    .child(checking(
                        &format!(
                            "Removing {}: {left} to go",
                            plural(
                                self.rows
                                    .iter()
                                    .filter(|r| !matches!(r.status, Status::Idle))
                                    .count(),
                                "worktree",
                                "worktrees"
                            )
                        ),
                        cx,
                    ))
                    .into_any_element();
            }
            return line
                .text_color(style::text())
                .child(SharedString::from(self.summary()))
                .into_any_element();
        }
        let listed = match &self.picked {
            Some(_) => plural(self.shown().count(), "worktree", "worktrees"),
            None => plural(
                (self.shown())
                    .filter(|(_, r)| !r.c.reasons.is_empty())
                    .count(),
                "candidate",
                "candidates",
            ),
        };
        let held = match &self.picked {
            Some(_) => self.shown().filter(|(_, r)| r.held()).count(),
            None => 0,
        };
        let selected: Vec<&Row> = self.selected().map(|(_, r)| r).collect();
        let mut sized = 0u64;
        let mut partial = false;
        let mut linked: HashMap<&str, u64> = HashMap::new();
        for r in &selected {
            match r.size.ready() {
                Some(s) => {
                    sized += s.bytes;
                    partial |= s.partial;
                    for l in &s.linked {
                        linked.insert(&l.target, l.bytes);
                    }
                }
                None => partial = true,
            }
        }
        let linked: u64 = linked.values().sum();
        line.child(SharedString::from(format!(
            "{listed} · {} selected{}",
            selected.len(),
            if selected.is_empty() { "" } else { " ·" }
        )))
        .when(!selected.is_empty(), |d| {
            d.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::text())
                    .child(SharedString::from(format!(
                        "frees {} {}",
                        if partial { "at least" } else { "about" },
                        bytes(sized)
                    ))),
            )
        })
        .when(
            self.shown()
                .any(|(_, r)| (r.holds().iter()).any(|h| matches!(h, Hold::IgnoredFiles { .. }))),
            |d| {
                d.child(
                    div()
                        .text_color(style::faint())
                        .child("Ignored files go with the worktree"),
                )
            },
        )
        .when(held > 0, |d| {
            d.child(
                div()
                    .text_color(style::wait())
                    .child(SharedString::from(format!(
                        "{held} held: review each on its own"
                    ))),
            )
        })
        .when(linked > 0, |d| {
            d.child(
                div()
                    .text_color(style::faint())
                    .child(SharedString::from(format!(
                        "{} more in linked folders isn't counted",
                        bytes(linked)
                    ))),
            )
        })
        .into_any_element()
    }

    fn scope_label(&self) -> String {
        match &self.scope {
            None => "All projects".into(),
            Some(p) => self
                .names
                .get(p)
                .cloned()
                .unwrap_or_else(|| "Project".into()),
        }
    }

    fn scope_menu(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let count = |p: Option<&ProjectId>| {
            self.rows
                .iter()
                .filter(|r| !r.c.reasons.is_empty())
                .filter(|r| p.is_none_or(|p| *p == r.c.worktree.project))
                .count()
        };
        let mut projects: Vec<(&ProjectId, &String)> = self.names.iter().collect();
        projects.sort_by(|a, b| a.1.cmp(b.1));
        // Until every project is listed, how many there are isn't known.
        let all = self.listed(&None).then(|| count(None));
        let mut items = vec![(None, "All projects".to_owned(), all)];
        for (id, name) in projects {
            if self.rows.iter().any(|r| r.c.worktree.project == *id) {
                items.push((Some(id.clone()), name.clone(), Some(count(Some(id)))));
            }
        }
        let listing = matches!(self.lists.get(&None), Some(Load::Pending(_)));
        // Deferred, so it draws over the rows and headings after it, and
        // occluding, so none of them takes its pointer.
        gpui::deferred(
            div()
                .absolute()
                .top(style::r(30.))
                .left_0()
                .min_w(style::r(200.))
                .occlude()
                .py(style::r(4.))
                .rounded(style::radius::R8)
                .floats()
                .border_1()
                .border_color(style::edge())
                .bg(style::panel2())
                .shadow(modal_shadow())
                .children(items.into_iter().enumerate().map(|(n, (id, name, count))| {
                    let chosen = id == self.scope;
                    div()
                        .id(("cleanup-scope", n))
                        .flex()
                        .justify_between()
                        .gap(style::r(16.))
                        .px(style::r(10.))
                        .py(style::r(4.))
                        .ty(style::ty::LABEL)
                        .text_color(if chosen {
                            style::strong()
                        } else {
                            style::text2()
                        })
                        .cursor_pointer()
                        .tinted()
                        .child(SharedString::from(name))
                        .children(count.map(|count| {
                            div()
                                .text_color(style::faint())
                                .child(SharedString::from(count.to_string()))
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.scope = id.clone();
                            this.scope_open = false;
                            this.ask(cx);
                            this.pump(cx);
                            cx.notify();
                        }))
                }))
                .when(listing, |d| {
                    d.child(
                        div()
                            .px(style::r(10.))
                            .child(checking("Listing other projects…", cx)),
                    )
                }),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn group_header(
        &self,
        group: Group,
        rows: &[usize],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selectable: Vec<&Row> = rows
            .iter()
            .map(|i| &self.rows[*i])
            .filter(|r| r.selectable())
            .collect();
        let chosen = selectable.iter().filter(|r| r.selected).count();
        let mark = if self.folds(group) {
            let open = self.open.contains(&group);
            icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                style::icon::I12,
            )
            .text_color(style::muted())
            .into_any_element()
        } else {
            tick(
                if chosen == 0 {
                    Tick::Off
                } else if chosen == selectable.len() {
                    Tick::On
                } else {
                    Tick::Some
                },
                selectable.is_empty() || self.run.is_some(),
            )
        };
        let hint = match group {
            Group::Held => Some("remove these one at a time, after a look"),
            Group::Other if self.picked.is_none() => Some("not checked until you unfold it"),
            _ => None,
        };
        let subtotal: u64 = rows
            .iter()
            .filter_map(|i| self.rows[*i].size.ready())
            .map(|s| s.bytes)
            .sum();
        div()
            .id(("cleanup-group", group_index(group)))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .px(style::r(18.))
            .py(style::r(7.))
            .border_t_1()
            .border_color(style::border())
            .cursor_pointer()
            .child(div().w(style::r(16.)).flex().justify_center().child(mark))
            .child(
                div()
                    .ty(style::ty::LABEL)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::text())
                    .child(SharedString::from(match group {
                        // Chosen by the user, they need no reason.
                        Group::Other if self.picked.is_some() => "Worktrees".into(),
                        group => group.title(),
                    })),
            )
            .when(rows.len() >= 2, |d| {
                d.child(
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(rows.len().to_string())),
                )
            })
            .children(hint.map(|h| {
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(h)
            }))
            .child(div().flex_1())
            .when(rows.len() >= 2 && subtotal > 0, |d| {
                d.child(
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(bytes(subtotal))),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(group, cx)))
            .into_any_element()
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let r = &self.rows[i];
        let held = r.held();
        let running = self.run.is_some();
        let (subline, pr, after) = evidence(r, self.picked.is_some());
        let worktree = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(style::r(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .when(self.scope.is_none() && !r.project.is_empty(), |d| {
                        d.child(
                            div()
                                .ty(style::ty::CAPTION.mono())
                                .text_color(style::faint())
                                .child(SharedString::from(format!("{} ›", r.project))),
                        )
                    })
                    .child(
                        div()
                            .ty(style::ty::LABEL.mono())
                            .text_color(if held {
                                style::muted()
                            } else {
                                style::strong()
                            })
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(SharedString::from(
                                r.c.branch
                                    .clone()
                                    .unwrap_or_else(|| basename(&r.c.worktree.path).to_owned()),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(style::r(4.))
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(SharedString::from(subline))
                    .children(pr.map(|(n, url, color)| {
                        div()
                            .id(("cleanup-pr", i))
                            .text_color(color)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(SharedString::from(format!("#{n}")))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::dev_control::open_url(&url, cx)
                            })
                    }))
                    .when(!after.is_empty(), |d| d.child(SharedString::from(after))),
            );
        let active = div()
            .w(style::r(44.))
            .flex_none()
            .text_right()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(SharedString::from(r.c.last_activity_ms.map_or_else(
                || "—".to_owned(),
                |at| crate::sidebar::ago(at, now_ms()),
            )));
        let review = |label: &'static str| {
            let worktree = r.c.worktree.clone();
            button(("cleanup-review", i), label, Look::Plain)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(CleanupEvent::Review(worktree.clone()))
                }))
                .into_any_element()
        };
        let status: gpui::AnyElement = match &r.status {
            Status::Idle if held || matches!(r.inspection, Load::Failed(_)) => {
                if running {
                    div().into_any_element()
                } else {
                    review("Review…")
                }
            }
            Status::Idle if r.selected && !running => {
                let on = r.delete_branch;
                div()
                    .id(("cleanup-branch", i))
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .cursor_pointer()
                    .child(tick(if on { Tick::On } else { Tick::Off }, false))
                    .child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::text2())
                            .child("Delete branch"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(row) = this.rows.get_mut(i) {
                            row.delete_branch = !row.delete_branch;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Status::Idle => div().into_any_element(),
            Status::Queued => status_text("Waiting its turn", style::faint()),
            Status::Removing(id) => div()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .child(crate::icons::status_icon(
                    Icon::StatusRunning,
                    style::icon::I12,
                    style::run(),
                ))
                .child(status_text(
                    &self.op_step(*id, cx).unwrap_or_else(|| "Removing…".into()),
                    style::text2(),
                ))
                .into_any_element(),
            Status::Removed { kept: None } => status_text("Removed", style::run()),
            Status::Removed { kept: Some(_) } => status_text("Removed, branch kept", style::wait()),
            Status::Changed(_) => div()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .child(status_text("Changed", style::wait()))
                .child(review("Review…"))
                .into_any_element(),
            Status::Failed(..) => div()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .child(status_text("Failed", style::fail()))
                .child(review("Review…"))
                .into_any_element(),
        };
        let size = div()
            .w(style::r(84.))
            .flex_none()
            .flex()
            .justify_end()
            .ty(style::ty::LABEL)
            .text_color(style::text2())
            .child(match &r.size {
                Load::Pending(_) => {
                    crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::faint())
                        .into_any_element()
                }
                Load::Ready(s) => {
                    let tip = size_tip(s);
                    div()
                        .id(("cleanup-size", i))
                        .child(SharedString::from(format!(
                            "{}{}",
                            bytes(s.bytes),
                            if s.partial { "+" } else { "" }
                        )))
                        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                        .into_any_element()
                }
                Load::Idle | Load::Failed(_) => div()
                    .text_color(style::faint())
                    .child("—")
                    .into_any_element(),
            });
        let can_tick = r.selectable() && !running;
        div()
            .id(("cleanup-row", i))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .px(style::r(18.))
            .py(style::r(7.))
            .border_t_1()
            .border_color(style::border())
            .when(r.selected, |d| d.bg(style::sel()))
            .when(can_tick, |d| d.cursor_pointer())
            .child(div().w(style::r(16.)).flex().justify_center().child(
                if held || running || !(r.selectable() || r.selected) {
                    div().into_any_element()
                } else {
                    tick(if r.selected { Tick::On } else { Tick::Off }, false)
                },
            ))
            .child(worktree)
            .child(self.notes(i, r))
            .child(active)
            .child(
                div()
                    .w(style::r(170.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(status),
            )
            .child(size)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx)))
            .into_any_element()
    }

    /// What needs a look: the hard holds, ignored files deleted for good,
    /// the soft holds, what removal stops, and what a run found.
    fn notes(&self, i: usize, r: &Row) -> gpui::Div {
        let mut col = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(style::r(3.))
            .ty(style::ty::CAPTION);
        // One line that ends in an ellipsis rather than reaching into the
        // next column, whole in its tooltip.
        let line = std::cell::Cell::new(0usize);
        let warn = |text: String, color: gpui::Rgba| {
            let n = line.replace(line.get() + 1);
            let tip = text.clone();
            div()
                .id(("cleanup-note", i * 16 + n))
                .flex()
                .items_center()
                .gap(style::r(5.))
                .min_w_0()
                .text_color(color)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(icon(Icon::Warn, style::icon::I11).text_color(color)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(SharedString::from(text)),
                )
                .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        };
        match &r.status {
            Status::Changed(changes) => {
                col = col.child(warn(
                    format!("changed since you looked: {}", changes.join(", ")),
                    style::wait(),
                ));
            }
            Status::Failed(why, _) => col = col.child(warn(why.clone(), style::fail())),
            Status::Removed { kept: Some(why) } => {
                col = col.child(
                    div()
                        .text_color(style::faint())
                        .child(SharedString::from(format!("branch kept: {why}"))),
                )
            }
            _ => {}
        }
        if let Load::Failed(why) = &r.inspection {
            col = col.child(warn(format!("couldn't be checked: {why}"), style::fail()));
        }
        if matches!(r.status, Status::Removed { .. }) {
            return col;
        }
        let mut chips = Vec::new();
        for h in r.holds() {
            match h {
                h if h.is_hard() => col = col.child(warn(h.label(), style::wait())),
                Hold::IgnoredFiles { paths } => {
                    let shown: Vec<&str> = paths.iter().take(2).map(String::as_str).collect();
                    let more = paths.len().saturating_sub(shown.len());
                    let text = if more > 0 {
                        format!("ignored: {} and {more} more", shown.join(", "))
                    } else {
                        format!("ignored: {}", shown.join(", "))
                    };
                    col = col.child(warn(text, style::wait()));
                }
                h => chips.push(h.label()),
            }
        }
        if !chips.is_empty() {
            col = col.child(div().flex().flex_wrap().gap(style::r(4.)).children(
                chips.into_iter().map(|c| {
                    div()
                        .px(style::r(5.))
                        .rounded(style::radius::R4)
                        .border_1()
                        .border_color(style::mix(style::wait(), 0.5, style::panel()))
                        .text_color(style::wait())
                        .child(SharedString::from(c))
                }),
            ));
        }
        let (agents, terminals) = match r.inspection.ready() {
            Some(i) => (i.agents.len(), i.terminals.len()),
            None => (r.c.agents as usize, r.c.terminals as usize),
        };
        let mut stops = Vec::new();
        if agents > 0 {
            stops.push(format!("archives {}", plural(agents, "agent", "agents")));
        }
        if terminals > 0 {
            stops.push(format!(
                "closes {}",
                plural(terminals, "terminal", "terminals")
            ));
        }
        if !stops.is_empty() && matches!(r.status, Status::Idle | Status::Queued) {
            col = col.child(
                div()
                    .text_color(style::muted())
                    .child(SharedString::from(stops.join(", "))),
            );
        }
        col
    }
}

fn group_index(group: Group) -> usize {
    Group::ORDER.iter().position(|g| *g == group).unwrap_or(0)
}

/// Where its commits live: text, the pull request to link by number, URL
/// and colour, and text after it.
/// Worktrees `picked` by the user need no reason: one without says
/// nothing.
fn evidence(r: &Row, picked: bool) -> (String, Option<(u64, String, gpui::Rgba)>, String) {
    let merge = r.c.merge.as_ref();
    let pr = merge.and_then(|m| m.pr.as_ref());
    let link = pr.map(|p| {
        let color = match p.state {
            chasm_protocol::PrState::Merged => style::merged(),
            chasm_protocol::PrState::Closed => style::fail(),
            chasm_protocol::PrState::Open => style::run(),
            chasm_protocol::PrState::Draft => style::draft(),
        };
        (p.number, p.url.clone(), color)
    });
    let base = merge
        .and_then(|m| m.base_ref.clone())
        .unwrap_or_else(|| "base".into());
    let commits = match r.c.unpushed_count {
        0 => String::new(),
        n => format!("{}, ", plural(n as usize, "commit", "commits")),
    };
    let plain = |text: String| (text, None, String::new());
    match r.c.reasons.first() {
        Some(CleanupReason::PrMerged) => (format!("{commits}in merged PR"), link, String::new()),
        Some(CleanupReason::NothingBeyondBase) => plain(format!("nothing beyond {base}")),
        Some(CleanupReason::PrClosed) => ("PR".into(), link, "closed without merging".into()),
        Some(CleanupReason::RemoteGone) => {
            plain(format!("{commits}its remote branch was deleted · no PR"))
        }
        Some(CleanupReason::Idle) => plain(match r.c.last_activity_ms {
            Some(at) => format!("no activity for {}", long_ago(at)),
            None => "idle".to_owned(),
        }),
        None => match pr {
            Some(p) => ("PR".into(), link, pr_state(p.state).into()),
            None if picked => plain(String::new()),
            None => plain("no reason to remove it".into()),
        },
    }
}

fn pr_state(state: chasm_protocol::PrState) -> &'static str {
    match state {
        chasm_protocol::PrState::Open => "open",
        chasm_protocol::PrState::Draft => "draft",
        chasm_protocol::PrState::Merged => "merged",
        chasm_protocol::PrState::Closed => "closed",
    }
}

fn status_text(text: &str, color: gpui::Rgba) -> gpui::AnyElement {
    div()
        .ty(style::ty::LABEL)
        .text_color(color)
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

/// The size's tooltip: what it counts, and what its links point to.
fn size_tip(s: &WorktreeSize) -> String {
    let mut tip = String::from("Checkout disk usage");
    if s.partial {
        tip.push_str(", not all of it counted");
    }
    for l in &s.linked {
        tip.push_str(&format!(
            "\n{} → {}: {}{}, not touched or counted",
            l.links.join(", "),
            l.target,
            bytes(l.bytes),
            if l.partial { "+" } else { "" }
        ));
    }
    tip
}

#[derive(Clone, Copy, PartialEq)]
enum Tick {
    Off,
    Some,
    On,
}

/// A checkbox's box: ticked, dashed for a group partly selected, or empty.
fn tick(state: Tick, disabled: bool) -> gpui::AnyElement {
    div()
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .border_1()
        .when(disabled, |d| d.opacity(0.4))
        .map(|b| match state {
            Tick::On => b
                .border_color(style::accent())
                .bg(style::accent())
                .child(icon(Icon::Check, style::icon::I10).text_color(style::on_accent())),
            Tick::Some => b
                .border_color(style::accent())
                .bg(style::accent())
                .child(div().w(style::r(7.)).h(px(1.5)).bg(style::on_accent())),
            Tick::Off => b.border_color(style::edge()).bg(style::bg()),
        })
        .into_any_element()
}

/// "19 days" since `at_ms`.
fn long_ago(at_ms: i64) -> String {
    let days = ((now_ms() - at_ms) / 86_400_000).max(0) as usize;
    plural(days, "day", "days")
}

impl Cleanup {
    /// The sheet's title and the scope picker beside it.
    fn title_row(&self, cx: &mut Context<Self>) -> Div {
        if self.picked.is_some() {
            return div().flex().items_center().child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .ty(style::ty::BODY)
                    .text_color(style::strong())
                    .child("Remove worktrees"),
            );
        }
        div()
            .relative()
            .flex()
            .items_center()
            .gap(style::r(10.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .ty(style::ty::BODY)
                    .text_color(style::strong())
                    .child("Clean up worktrees"),
            )
            .child(
                div()
                    .id("cleanup-scope")
                    .flex()
                    .items_center()
                    .gap(style::r(5.))
                    .px(style::r(8.))
                    .h(style::r(24.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::edge())
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .when(self.run.is_none(), |d| {
                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            this.scope_open = !this.scope_open;
                            if this.scope_open {
                                // The menu offers every project's.
                                this.ask_for(None, cx);
                            }
                            cx.notify();
                        }))
                    })
                    .child(SharedString::from(self.scope_label()))
                    .child(icon(Icon::ChevronDown, style::icon::I10).text_color(style::faint())),
            )
            .when(self.scope_open, |d| d.child(self.scope_menu(cx)))
    }

    /// The column headings over the rows.
    fn column_heads(&self) -> Div {
        div()
            .flex()
            .items_center()
            .gap(style::r(10.))
            .px(style::r(18.))
            .py(style::r(5.))
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(div().w(style::r(16.)))
            .child(div().flex_1().child("Worktree"))
            .child(div().flex_1().child("Notes"))
            .child(div().w(style::r(44.)).text_right().child("Active"))
            .child(
                div()
                    .w(style::r(170.))
                    .child(if self.run.is_some() { "Status" } else { "" }),
            )
            .child(div().w(style::r(84.)).text_right().child("Size"))
    }

    /// The rows by group, or what stands in for them while the list loads
    /// or when it failed.
    fn list_body(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut body: Vec<gpui::AnyElement> = Vec::new();
        match self.list() {
            List::Loading => body.push(
                div()
                    .px(style::r(18.))
                    .child(checking("Listing worktrees…", cx))
                    .into_any_element(),
            ),
            List::Failed(why) => body.push(
                div()
                    .px(style::r(18.))
                    .py(style::r(10.))
                    .ty(style::ty::LABEL)
                    .text_color(style::fail())
                    .child(SharedString::from(format!(
                        "Worktrees can't be listed: {why}"
                    )))
                    .into_any_element(),
            ),
            List::Shown => {
                let mut groups: HashMap<Group, Vec<usize>> = HashMap::new();
                for (i, r) in self.shown() {
                    groups.entry(r.group()).or_default().push(i);
                }
                let failures = self.failures();
                if groups.is_empty() && failures.is_empty() {
                    body.push(
                        div()
                            .px(style::r(18.))
                            .py(style::r(12.))
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child("No worktrees besides the main ones.")
                            .into_any_element(),
                    );
                }
                for group in Group::ORDER {
                    let Some(rows) = groups.get(&group) else {
                        continue;
                    };
                    // During a run only what it removes shows.
                    let rows: Vec<usize> = rows
                        .iter()
                        .copied()
                        .filter(|i| {
                            self.run.is_none() || !matches!(self.rows[*i].status, Status::Idle)
                        })
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    body.push(self.group_header(group, &rows, cx));
                    if self.folds(group) && !self.open.contains(&group) && self.run.is_none() {
                        continue;
                    }
                    for i in rows {
                        body.push(self.row(i, cx));
                    }
                }
                for failure in failures {
                    body.push(
                        div()
                            .px(style::r(18.))
                            .py(style::r(6.))
                            .ty(style::ty::CAPTION)
                            .text_color(style::fail())
                            .child(SharedString::from(failure))
                            .into_any_element(),
                    );
                }
            }
        }
        body
    }

    /// Cancel or Done, then Remove, or Restore once a run ended.
    fn action_buttons(&self, cx: &mut Context<Self>) -> Div {
        let running = self.running();
        let ended = self.run.as_ref().is_some_and(|r| r.ended);
        let n = self.selected().count();
        let ready = self.ready();
        let checking_selected = self
            .selected()
            .any(|(_, r)| matches!(r.inspection, Load::Idle | Load::Pending(_)));
        let mut buttons = div().flex().items_center().gap(style::r(8.)).child(
            button(
                "cleanup-cancel",
                if running {
                    "Hide"
                } else if ended {
                    "Done"
                } else {
                    "Cancel"
                },
                Look::Quiet,
            )
            .child(kbd("esc", Look::Quiet))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
        );
        if ended {
            let project = self
                .rows
                .iter()
                .find(|r| matches!(r.status, Status::Removed { .. }))
                .map(|r| r.c.worktree.project.clone());
            if let Some(project) = project {
                buttons = buttons.child(
                    button("cleanup-restore", "Restore checkout…", Look::Plain).on_click(
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(CleanupEvent::Restore(project.clone()))
                        }),
                    ),
                );
            }
        } else {
            let label = if running {
                "Removing…".to_owned()
            } else if checking_selected {
                format!("Checking {}…", plural(n, "worktree", "worktrees"))
            } else if n == 0 {
                "Remove".to_owned()
            } else {
                format!("Remove {}", plural(n, "worktree", "worktrees"))
            };
            let blocked = running || !ready;
            buttons = buttons.child(
                button("cleanup-remove", label, Look::Danger)
                    .child(kbd("↵", Look::Danger))
                    .when(blocked, |b| b.opacity(0.45).cursor_default())
                    .when(!blocked, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.remove(cx)))
                    }),
            );
        }
        buttons
    }
}

impl Render for Cleanup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let title = self.title_row(cx);
        let columns = self.column_heads();
        let body = self.list_body(cx);
        let buttons = self.action_buttons(cx);
        let max_h = viewport.height * 0.84;
        let header = self.header(cx);
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "cleanup-backdrop".into(),
                panel_id: "cleanup-panel".into(),
                key_context: "CleanupSheet",
                focus: &self.focus,
                width: style::r(960.),
                align: crate::sheet::ModalAlign::Top(0.1),
                clip: false,
                stop_panel_click: false,
            },
            window,
            |panel| {
                panel
                    .max_h(max_h)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::r(10.))
                            .px(style::r(18.))
                            .pt(style::r(16.))
                            .pb(style::r(10.))
                            .child(title)
                            .child(header),
                    )
                    .child(columns)
                    .child(chasm_ui::scroll_edges::shaded(
                        div()
                            .id("cleanup-rows")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(body),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(style::r(8.))
                            .px(style::r(18.))
                            .py(style::r(12.))
                            .border_t_1()
                            .border_color(style::border())
                            .children(self.error.clone().map(|e| {
                                div()
                                    .flex_1()
                                    .ty(style::ty::LABEL)
                                    .text_color(style::fail())
                                    .child(SharedString::from(e))
                            }))
                            .child(buttons),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.remove(cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use chasm_model::ActionId;
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn worktree(project: &str, path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        }
    }

    /// A selected row of `project` at `path`, checked in full, whose
    /// token is its path.
    fn row(project: &str, path: &str, delete_branch: bool) -> Row {
        let c = serde_json::from_value(serde_json::json!({
            "worktree": worktree(project, path),
        }))
        .unwrap();
        let inspection = serde_json::from_value(serde_json::json!({
            "path": path,
            "unpushed_count": 0,
            "upstream": {"None": {}},
            "token": path,
        }))
        .unwrap();
        Row {
            inspection: Load::Ready(Box::new(inspection)),
            selected: true,
            delete_branch,
            ..Row::new(c, project.into())
        }
    }

    /// The sheet over `rows` for `scope`, and the summaries it finished
    /// with.
    fn mount(
        scope: Scope,
        rows: Vec<Row>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Cleanup>,
        Rc<RefCell<Vec<String>>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        let (sheet, cx) = cx.add_window_view(|window, cx| {
            let mut sheet = Cleanup::new(scope, HashMap::new(), window, cx);
            sheet.lists = HashMap::from([(None, Load::Ready(Vec::new()))]);
            sheet.rows = rows;
            sheet
        });
        let finished = Rc::new(RefCell::new(Vec::new()));
        let seen = finished.clone();
        cx.update(|_, cx| {
            cx.subscribe(&sheet, move |_, event: &CleanupEvent, _| {
                if let CleanupEvent::Finished { summary, .. } = event {
                    seen.borrow_mut().push(summary.clone());
                }
            })
            .detach();
        });
        (sheet, finished, cx)
    }

    /// The removals sent, in order: worktree, token and whether the branch
    /// goes, by action.
    fn sent(cx: &mut VisualTestContext) -> Vec<(ActionId, WorktreeRef, String, bool)> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .map(|(id, action)| match action {
                    Action::RemoveWorktree {
                        worktree,
                        token,
                        delete_branch,
                        policy: RemovalPolicy::Cleanup {},
                    } => (*id, worktree.clone(), token.clone(), *delete_branch),
                    other => panic!("sent {other:?}"),
                })
                .collect()
        })
    }

    fn ack(id: ActionId, result: ActResult, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            SyncHub::global(cx).update(cx, |hub, cx| {
                hub.apply_events(
                    vec![chasm_client::Event::Ack {
                        action_id: id,
                        result,
                    }],
                    cx,
                )
            })
        });
        cx.run_until_parked();
    }

    fn done() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    fn statuses(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| {
            (sheet.rows.iter())
                .map(|r| match &r.status {
                    Status::Idle => "idle".to_owned(),
                    Status::Queued => "queued".to_owned(),
                    Status::Removing(_) => "removing".to_owned(),
                    Status::Removed { .. } => "removed".to_owned(),
                    Status::Changed(_) => "changed".to_owned(),
                    Status::Failed(why, _) => format!("failed: {why}"),
                })
                .collect()
        })
    }

    #[gpui::test]
    fn a_scoped_cleanup_removes_only_its_projects_selection(cx: &mut TestAppContext) {
        let rows = vec![row("b", "/w/b1", false), row("a", "/w/a1", true)];
        let (sheet, _, cx) = mount(Scope::Project(ProjectId("a".into())), rows, cx);
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sent = sent(cx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (&sent[0].1, sent[0].2.as_str(), sent[0].3),
            (&worktree("a", "/w/a1"), "/w/a1", true)
        );
        // The other project's row, out of scope, is left as it was.
        assert_eq!(statuses(&sheet, cx), ["idle", "removing"]);
    }

    #[gpui::test]
    fn worktrees_picked_are_the_only_rows_and_go_unless_held(cx: &mut TestAppContext) {
        let unpicked = row("a", "/w/a1", false);
        let free = Row {
            selected: false,
            ..row("a", "/w/a2", false)
        };
        let mut held = Row {
            selected: false,
            inspection: Load::Idle,
            ..row("b", "/w/b1", false)
        };
        held.c.holds = Some(vec![Hold::Changes {
            changed: 2,
            untracked: 0,
        }]);
        let (sheet, _, cx) = mount(Scope::All, vec![unpicked, free, held], cx);
        let picked = vec![worktree("b", "/w/b1"), worktree("a", "/w/a2")];
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Picked(picked), window, cx)
        });
        let (shown, selected) = sheet.read_with(cx, |sheet, _| {
            let paths = |rows: Vec<(usize, &Row)>| -> Vec<String> {
                rows.iter()
                    .map(|(_, r)| r.c.worktree.path.clone())
                    .collect()
            };
            (
                paths(sheet.shown().collect()),
                paths(sheet.selected().collect()),
            )
        });
        assert_eq!(shown, ["/w/a2", "/w/b1"]);
        // Changes hold the one with them: it is listed, to review alone.
        assert_eq!(selected, ["/w/a2"]);
        assert!(sheet.read_with(cx, |sheet, _| sheet.ready()));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sent = sent(cx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, worktree("a", "/w/a2"));
        assert_eq!(statuses(&sheet, cx), ["idle", "removing", "idle"]);
    }

    #[gpui::test]
    fn removals_go_one_per_project_two_at_a_time(cx: &mut TestAppContext) {
        let rows = vec![
            row("a", "/w/a1", false),
            row("a", "/w/a2", true),
            row("b", "/w/b1", true),
            row("c", "/w/c1", false),
        ];
        let (sheet, finished, cx) = mount(Scope::All, rows, cx);
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sends = |cx: &mut VisualTestContext| {
            (sent(cx).into_iter())
                .map(|(_, w, token, branch)| (w.path, token, branch))
                .collect::<Vec<_>>()
        };
        let send = |path: &str, branch| (path.to_owned(), path.to_owned(), branch);
        let first = sent(cx);
        assert_eq!(
            sends(cx),
            [send("/w/a1", false), send("/w/b1", true)],
            "one per project, two at a time"
        );
        assert_eq!(
            statuses(&sheet, cx),
            ["removing", "queued", "removing", "queued"]
        );

        // Another action's result frees no slot.
        ack("01ARZ3NDEKRSV4RRFFQ69G5FAV".parse().unwrap(), done(), cx);
        assert_eq!(sent(cx).len(), 2);
        assert_eq!(
            statuses(&sheet, cx),
            ["removing", "queued", "removing", "queued"]
        );

        // A worktree found changed is kept, listed, and frees its slot for
        // the next in order: its project's other worktree.
        let changed = ActResult::Rejected {
            reason: Rejection::WorktreeChanged {
                changes: vec!["a new commit".into()],
                inspection: None,
                snapshot: None,
            },
        };
        ack(first[0].0, changed, cx);
        assert_eq!(sends(cx)[2..], [send("/w/a2", true)]);
        assert_eq!(
            statuses(&sheet, cx),
            ["changed", "removing", "removing", "queued"]
        );

        ack(first[1].0, done(), cx);
        assert_eq!(sends(cx)[3..], [send("/w/c1", false)]);
        assert!(finished.borrow().is_empty());
        let all = sent(cx);
        ack(all[2].0, done(), cx);
        assert!(finished.borrow().is_empty());
        ack(all[3].0, done(), cx);
        assert_eq!(
            statuses(&sheet, cx),
            ["changed", "removed", "removed", "removed"]
        );
        assert_eq!(
            *finished.borrow(),
            ["Removed 3 worktrees · 1 changed since you looked"]
        );
        // A late repeat of a result finishes nothing again.
        ack(all[3].0, done(), cx);
        assert_eq!(finished.borrow().len(), 1);
        assert_eq!(sent(cx).len(), 4);
    }

    /// The sheet for `scope`, asking chasmd for its worktrees.
    fn open(scope: Scope, cx: &mut TestAppContext) -> (Entity<Cleanup>, &mut VisualTestContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        cx.add_window_view(|window, cx| {
            let names = [("a", "acme"), ("b", "buoy"), ("gone", "gasm")]
                .map(|(id, name)| (ProjectId(id.into()), name.to_owned()));
            Cleanup::new(scope, names.into(), window, cx)
        })
    }

    /// The projects whose worktrees were asked for, None for all.
    fn asked(cx: &mut VisualTestContext) -> Vec<(FetchId, Option<String>)> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).asked().iter())
                .filter_map(|(id, req)| match req {
                    FetchReq::CleanupCandidates { project } => {
                        Some((*id, project.as_ref().map(|p| p.0.clone())))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// Answers the last list asked for of `project`.
    fn answer(
        sheet: &Entity<Cleanup>,
        project: Option<&str>,
        worktrees: &[(&str, &str)],
        failed: &[(&str, &str)],
        cx: &mut VisualTestContext,
    ) {
        let (req, _) = (asked(cx).into_iter())
            .rfind(|(_, p)| p.as_deref() == project)
            .expect("asked");
        let rows = (worktrees.iter())
            .map(|(project, path)| row(project, path, false).c)
            .collect();
        let failed = (failed.iter())
            .map(|(p, why)| (ProjectId((*p).into()), (*why).to_owned()))
            .collect();
        let body = Ok(FetchBody::CleanupCandidates { rows, failed });
        sheet.update(cx, |sheet, cx| sheet.fetched(&Fetched { req, body }, cx));
    }

    fn paths(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| {
            assert_eq!(sheet.list(), List::Shown);
            (sheet.shown())
                .map(|(_, r)| r.c.worktree.path.clone())
                .collect()
        })
    }

    fn failures(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| sheet.failures())
    }

    #[gpui::test]
    fn all_projects_say_which_couldnt_be_listed(cx: &mut TestAppContext) {
        let (sheet, cx) = open(Scope::All, cx);
        let projects: Vec<_> = asked(cx).into_iter().map(|(_, p)| p).collect();
        assert_eq!(projects, [None]);
        let failed = [("b", "git took too long to read /b")];
        answer(&sheet, None, &[("a", "/w/a1")], &failed, cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert_eq!(
            failures(&sheet, cx),
            ["buoy: git took too long to read /b."]
        );

        // For one project, another's failure isn't said.
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Project(ProjectId("a".into())), window, cx)
        });
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert!(failures(&sheet, cx).is_empty());
        assert_eq!(asked(cx).len(), 1, "listed already");
    }

    #[gpui::test]
    fn a_project_waits_for_no_other_until_the_menu_offers_them(cx: &mut TestAppContext) {
        let a = || Scope::Project(ProjectId("a".into()));
        let (sheet, cx) = open(a(), cx);
        let projects = |cx: &mut VisualTestContext| -> Vec<_> {
            asked(cx).into_iter().map(|(_, p)| p).collect()
        };
        assert_eq!(projects(cx), [Some("a".to_owned())]);
        answer(&sheet, Some("a"), &[("a", "/w/a1")], &[], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        sheet.update(cx, |sheet, _| sheet.rows[0].selected = true);

        sheet.update(cx, |sheet, cx| sheet.ask_for(None, cx));
        assert_eq!(projects(cx)[1..], [None]);
        // Listing the others leaves this one's rows in sight.
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        let all = [("b", "/w/b1"), ("a", "/w/a1")];
        answer(&sheet, None, &all, &[("gone", "why")], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert!(failures(&sheet, cx).is_empty());
        sheet.update_in(cx, |sheet, window, cx| sheet.show(Scope::All, window, cx));
        assert_eq!(paths(&sheet, cx), ["/w/a1", "/w/b1"]);
        assert_eq!(failures(&sheet, cx), ["gasm: why."]);
        // The row listed first was kept, as the user left it.
        assert!(sheet.read_with(cx, |sheet, _| sheet.rows[0].selected));
    }

    #[gpui::test]
    fn a_picked_worktrees_own_project_failing_is_said(cx: &mut TestAppContext) {
        let picked = vec![
            worktree("a", "/w/a1"),
            worktree("gone", "/w/topic"),
            worktree("a", "/w/a2"),
            worktree("gone", "/w/fix"),
        ];
        let (sheet, cx) = open(Scope::Picked(picked), cx);
        let projects: Vec<_> = asked(cx).into_iter().map(|(_, p)| p).collect();
        assert_eq!(projects, [Some("a".to_owned()), Some("gone".to_owned())]);
        let of_a = [("a", "/w/a1"), ("a", "/w/a2"), ("a", "/w/a3")];
        answer(&sheet, Some("a"), &of_a, &[], cx);
        // Removing now would leave out what isn't listed yet.
        sheet.read_with(cx, |sheet, _| assert_eq!(sheet.list(), List::Loading));
        let why = "the project's folder /gasm is missing";
        answer(&sheet, Some("gone"), &[], &[("gone", why)], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1", "/w/a2"]);
        assert_eq!(
            failures(&sheet, cx),
            ["topic, fix in gasm can't be removed: the project's folder /gasm is missing."]
        );
        let selected = sheet.read_with(cx, |sheet, _| sheet.selected().count());
        assert_eq!(selected, 2, "the others still go");
    }

    #[gpui::test]
    fn a_project_the_whole_list_left_out_is_asked_for_itself(cx: &mut TestAppContext) {
        let (sheet, cx) = open(Scope::All, cx);
        answer(&sheet, None, &[("a", "/w/a1")], &[], cx);
        assert!(failures(&sheet, cx).is_empty());
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Picked(vec![worktree("gone", "/w/fix")]), window, cx)
        });
        answer(&sheet, Some("gone"), &[], &[("gone", "why")], cx);
        assert_eq!(failures(&sheet, cx), ["fix in gasm can't be removed: why."]);
        // Every project's list says no more than it did.
        sheet.update_in(cx, |sheet, window, cx| sheet.show(Scope::All, window, cx));
        assert!(failures(&sheet, cx).is_empty());
    }
}
