//! The sheet that removes a worktree: it shows what exists only there and
//! what runs there, chasmd's inspection, before the user confirms, and the
//! sheet listing a project's removed worktrees to restore one.
//!
//! Opened to merge first, it merges the worktree's branch into its base
//! when confirmed, as `merge-worktree` does, then inspects it again and
//! removes it with that inspection, deleting the branch by default. A
//! merge that fails removes nothing. The removal goes ahead on its own only
//! if nothing is left that only the worktree has and nothing runs there
//! that the user wasn't shown; otherwise the sheet shows what is there now.

use chasm_ui::fade::Hover;
use std::collections::HashMap;

use chasm_client::View;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchId, FetchReq, Key, NotableIgnored, ProcessStart,
    ProjectId, Rejection, RemovedBranch, RemovedWorktree, Row, Topic, WorktreeAgentState,
    WorktreeFailure, WorktreeInspection, WorktreeOpRow, WorktreeProcess, WorktreeRef,
    WorktreeStage,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, SharedString, Window,
    actions, div, prelude::*,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::{Icon, icon};
use crate::paths::basename;
use crate::sheet::{
    Look, block, block_with, button, checkbox, checking, fetch_error, kbd, line, note, sheet,
    small_action, title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, Lease, SyncHub};

/// Paths of each kind the loss list shows before summing up the rest.
const PATHS_SHOWN: usize = 6;

actions!(
    remove_worktree,
    [
        Dismiss,
        Confirm,
        ToggleBranch,
        OpenTerminal,
        SelectPrev,
        SelectNext
    ]
);

const KEY_CONTEXT: &str = "RemoveSheet";
const RESTORE_CONTEXT: &str = "RecentlyRemovedSheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
        KeyBinding::new("b", ToggleBranch, Some(KEY_CONTEXT)),
        KeyBinding::new("t", OpenTerminal, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(RESTORE_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(RESTORE_CONTEXT)),
        KeyBinding::new("up", SelectPrev, Some(RESTORE_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(RESTORE_CONTEXT)),
    ]);
}

/// What a sheet asks of the shell.
pub enum RemoveEvent {
    Dismissed,
    /// The worktree was removed.
    /// `kept` says why what was asked to go along with it stayed, and
    /// `merged` what the merge before it did.
    Removed {
        name: String,
        kept: Option<String>,
        merged: Option<String>,
    },
    /// The sheet closed after its merge, with the worktree still there:
    /// `text` says what the merge did.
    Merged {
        worktree: WorktreeRef,
        text: String,
    },
    /// Open a shell in the worktree, to deal with what is there first.
    OpenTerminal(WorktreeRef),
    /// A removed worktree was restored at this path.
    Restored(WorktreeRef),
}

enum Stage {
    Checking(FetchId),
    /// The inspection, and what changed since the one shown before it.
    Review {
        inspection: Box<WorktreeInspection>,
        changed: Vec<String>,
        error: Option<String>,
    },
    Merging(ActionId),
    Removing(ActionId),
    Failed(ActionId, WorktreeFailure),
    /// It couldn't be inspected.
    Unavailable(String),
}

pub struct RemoveWorktree {
    hub: Entity<SyncHub>,
    /// The index, for the operation's row while it runs.
    index: Lease,
    worktree: WorktreeRef,
    name: String,
    /// The titles of agents, which the inspection lists by ID.
    titles: HashMap<SessionId, String>,
    delete_branch: bool,
    /// Remove it with processes Chasm didn't start still running there.
    allow_processes: bool,
    /// `StopProcesses` actions not yet answered, with the processes each
    /// stops by pid and start time.
    stopping: Vec<(ActionId, Vec<ProcessStart>)>,
    /// Why processes weren't stopped.
    stop_errors: Vec<String>,
    /// The unlock sent, until it is answered.
    unlocking: Option<ActionId>,
    /// Why the last unlock failed.
    unlock_error: Option<String>,
    stage: Stage,
    /// Set when the sheet merges the worktree before removing it.
    merge: Option<MergeFirst>,
    focus: FocusHandle,
}

/// The merge a sheet opened to merge first runs before the removal.
pub struct MergeFirst {
    /// The branch it merges into, as the sidebar names the worktree's
    /// base; `None` if it doesn't know it.
    pub into: Option<String>,
    /// What the merge did, once it has.
    done: Option<String>,
    /// The inspection the user confirmed the merge on, until the one after
    /// the merge decides whether the removal goes ahead without them.
    confirmed: Option<Box<WorktreeInspection>>,
}

impl MergeFirst {
    pub fn into(into: Option<String>) -> Self {
        Self {
            into,
            done: None,
            confirmed: None,
        }
    }

    fn target(&self) -> &str {
        self.into.as_deref().unwrap_or("its base")
    }
}

impl EventEmitter<RemoveEvent> for RemoveWorktree {}

impl Focusable for RemoveWorktree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RemoveWorktree {
    /// The worktree it reviews.
    pub fn worktree(&self) -> &WorktreeRef {
        &self.worktree
    }

    pub fn new(
        worktree: WorktreeRef,
        name: String,
        titles: HashMap<SessionId, String>,
        merge: Option<MergeFirst>,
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
        let mut this = Self {
            hub,
            index,
            worktree,
            name,
            titles,
            // A merged branch has nothing left to keep.
            delete_branch: merge.is_some(),
            allow_processes: false,
            stopping: Vec::new(),
            stop_errors: Vec::new(),
            unlocking: None,
            unlock_error: None,
            stage: Stage::Unavailable(String::new()),
            merge,
            focus,
        };
        this.check(cx);
        this
    }

    /// Inspects the worktree again.
    fn check(&mut self, cx: &mut Context<Self>) {
        let what = FetchReq::InspectWorktree {
            worktree: self.worktree.clone(),
        };
        let me = cx.weak_entity();
        self.stage = Stage::Checking(
            self.hub
                .update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched)),
        );
        cx.notify();
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Stage::Checking(req) = self.stage else {
            return;
        };
        if fetched.req != req {
            return;
        }
        self.stage = match &fetched.body {
            Ok(FetchBody::InspectWorktree { inspection }) => Stage::Review {
                inspection: inspection.clone(),
                changed: Vec::new(),
                error: None,
            },
            Ok(_) => Stage::Unavailable("chasmd answered something else.".into()),
            Err(e) => Stage::Unavailable(format!("It can't be inspected: {}", fetch_error(e))),
        };
        self.after_merge(cx);
        cx.notify();
    }

    /// Once the merge is done and the worktree inspected again, removes it
    /// if that needs no new look from the user; else leaves the sheet
    /// showing what is there now.
    fn after_merge(&mut self, cx: &mut Context<Self>) {
        let Some(confirmed) = self.merge.as_mut().and_then(|m| m.confirmed.take()) else {
            return;
        };
        let Stage::Review { inspection, .. } = &self.stage else {
            return;
        };
        let clear = clear_after_merge(
            &self.running(&confirmed, self.delete_branch),
            &confirmed,
            &self.running(inspection, self.delete_branch),
            inspection,
            self.delete_branch,
            self.allow_processes,
        );
        if clear {
            self.confirm(cx);
        }
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Stage::Review { inspection, .. } = &self.stage else {
            return;
        };
        let Some(token) = inspection.token.clone() else {
            return;
        };
        if (inspection.locked.is_some() && !inspection.unlocks())
            || (!inspection.processes.is_empty() && !self.allow_processes)
            || !self.stopping.is_empty()
        {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            if let Stage::Review { error, .. } = &mut self.stage {
                *error = Some("chasmd isn't connected.".into());
            }
            cx.notify();
            return;
        }
        if let Some(merge) = self.merge.as_mut().filter(|m| m.done.is_none()) {
            merge.confirmed = Some(inspection.clone());
            let action = Action::MergeWorktree {
                worktree: self.worktree.clone(),
                into: None,
                rebase: Some(true),
                no_verify: false,
                from: None,
            };
            self.stage = Stage::Merging(self.hub.update(cx, |hub, _| hub.act(action)));
            cx.notify();
            return;
        }
        let action = Action::RemoveWorktree {
            worktree: self.worktree.clone(),
            token,
            delete_branch: self.delete_branch,
            policy: chasm_protocol::RemovalPolicy::Manual {
                allow_processes: self.allow_processes,
            },
        };
        self.stage = Stage::Removing(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    /// Flips whether the branch goes too, when it has one.
    fn toggle_branch(&mut self, cx: &mut Context<Self>) {
        if let Stage::Review { inspection, .. } = &self.stage
            && inspection.branch.is_some()
        {
            self.delete_branch = !self.delete_branch;
            cx.notify();
        }
    }

    /// The branch the merge still to run puts its commits into.
    fn merging(&self) -> Option<&str> {
        (self.merge.as_ref())
            .filter(|m| m.done.is_none())
            .map(MergeFirst::target)
    }

    /// Whether the removal deletes the branch with commits only it has:
    /// before the merge, they go into the base instead.
    fn loses_branch(&self) -> bool {
        self.delete_branch && self.merging().is_none()
    }

    /// Whether the sheet offers a terminal there: something in it needs
    /// dealing with first, or may be wanted from it.
    fn offers_terminal(&self) -> bool {
        match &self.stage {
            Stage::Review { inspection, .. } => {
                inspection.impact(self.loses_branch()).risky()
                    || !inspection.processes.is_empty()
                    || chasm_protocol::notable_ignored(&inspection.ignored).is_some()
                    || inspection.token.is_none()
                    || (inspection.locked.is_some() && !inspection.unlocks())
            }
            _ => false,
        }
    }

    fn open_terminal(&mut self, cx: &mut Context<Self>) {
        if self.offers_terminal() {
            cx.emit(RemoveEvent::OpenTerminal(self.worktree.clone()));
        }
    }

    /// Stops `processes` with what each started; the worktree is checked
    /// again once every stop is answered.
    fn stop(&mut self, processes: Vec<ProcessStart>, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            self.stop_errors = vec!["chasmd isn't connected.".into()];
            cx.notify();
            return;
        }
        let processes: Vec<ProcessStart> = processes
            .into_iter()
            .filter(|p| !self.is_stopping(p))
            .collect();
        if processes.is_empty() {
            return;
        }
        self.stop_errors.clear();
        let action = Action::StopProcesses {
            worktree: self.worktree.clone(),
            processes: processes.clone(),
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stopping.push((id, processes));
        cx.notify();
    }

    /// Unlocks the worktree, then checks it again.
    fn unlock(&mut self, cx: &mut Context<Self>) {
        if self.unlocking.is_some() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            self.unlock_error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        self.unlock_error = None;
        let action = Action::UnlockWorktree {
            worktree: self.worktree.clone(),
        };
        self.unlocking = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn is_stopping(&self, p: &ProcessStart) -> bool {
        self.stopping.iter().any(|(_, ps)| ps.contains(p))
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.unlocking == Some(acked.id) {
            self.unlocking = None;
            match &acked.result {
                ActResult::Rejected { reason } => {
                    self.unlock_error = Some(format!("Not unlocked: {}", describe(reason)))
                }
                _ if matches!(self.stage, Stage::Review { .. }) => self.check(cx),
                _ => {}
            }
            cx.notify();
            return;
        }
        if let Some(at) = self.stopping.iter().position(|(id, _)| *id == acked.id) {
            self.stopping.remove(at);
            if let ActResult::Rejected { reason } = &acked.result {
                self.stop_errors
                    .push(format!("Not stopped: {}", describe(reason)));
            }
            if self.stopping.is_empty() && matches!(self.stage, Stage::Review { .. }) {
                self.allow_processes = false;
                self.check(cx);
            }
            cx.notify();
            return;
        }
        if let Stage::Merging(id) = self.stage {
            if acked.id == id {
                self.merged(&acked.result, cx);
            }
            return;
        }
        let Stage::Removing(id) = self.stage else {
            return;
        };
        if acked.id != id {
            return;
        }
        match &acked.result {
            ActResult::Done { created, .. } => {
                let kept = match created {
                    Some(Created::Removed {
                        branch: RemovedBranch::NotDeleted { name, reason },
                        ..
                    }) => Some(format!("its branch {name} wasn't deleted: {reason}")),
                    _ => None,
                };
                cx.emit(RemoveEvent::Removed {
                    name: self.name.clone(),
                    kept,
                    merged: self.merge.as_mut().and_then(|m| m.done.take()),
                });
                return;
            }
            // What is there now goes before the user again: nothing was
            // deleted or stopped past what the new inspection shows.
            ActResult::Rejected {
                reason:
                    Rejection::WorktreeChanged {
                        changes,
                        inspection: Some(inspection),
                        ..
                    },
            } => {
                self.allow_processes = false;
                self.stage = Stage::Review {
                    inspection: inspection.clone(),
                    changed: changes.clone(),
                    error: None,
                };
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeChanged { .. },
            } => self.check(cx),
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => self.stage = Stage::Failed(id, failure.clone()),
            ActResult::Rejected { reason } => {
                self.stage = Stage::Unavailable(format!("Not removed: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    /// chasmd answered the merge: done, the worktree is inspected again for
    /// the removal; refused, the sheet says why, and nothing was removed.
    fn merged(&mut self, result: &ActResult, cx: &mut Context<Self>) {
        let Some(merge) = self.merge.as_mut() else {
            return;
        };
        let confirmed = merge.confirmed.clone();
        let refused = match result {
            ActResult::Done { created, .. } => {
                merge.done = Some(match created {
                    Some(Created::Merged {
                        branch,
                        into,
                        moved: false,
                        ..
                    }) => format!("{into} has every commit of {branch} already."),
                    Some(Created::Merged {
                        branch,
                        into,
                        commits,
                        rebased,
                        ..
                    }) => crate::shell::merge::merged(branch, into, *commits, *rebased),
                    _ => "Merged.".to_owned(),
                });
                self.check(cx);
                return;
            }
            ActResult::Rejected {
                reason: Rejection::MergeConflict { into, conflicts },
            } => crate::shell::merge::conflicted(&self.name, into, conflicts),
            ActResult::Rejected { reason } => format!(
                "Couldn't merge {}: {}. Nothing was removed.",
                self.name,
                describe(reason)
            ),
        };
        merge.confirmed = None;
        match confirmed {
            Some(inspection) => {
                self.stage = Stage::Review {
                    inspection,
                    changed: Vec::new(),
                    error: Some(refused),
                }
            }
            None => self.stage = Stage::Unavailable(refused),
        }
        cx.notify();
    }

    /// Forgets a failed removal the sheet showed. What was settled and
    /// closed stays so; the worktree stays as it is.
    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Failed(id, _) = self.stage
            && self.op_row(id, cx).is_some()
        {
            // The removal's own run: a retry from elsewhere replaced it.
            self.hub.update(cx, |hub, _| {
                hub.act(Action::DismissWorktreeOp {
                    op: id,
                    attempt: id,
                })
            });
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.forget_failed(cx);
        match self.merge.as_mut().and_then(|m| m.done.take()) {
            Some(text) => cx.emit(RemoveEvent::Merged {
                worktree: self.worktree.clone(),
                text,
            }),
            None => cx.emit(RemoveEvent::Dismissed),
        }
    }

    fn op_row(&self, id: ActionId, cx: &App) -> Option<WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(Row::WorktreeOp(row)) => Some((**row).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// What the removal stops: agents mid-turn or waiting, what agents
    /// left running, and commands running in its terminals.
    fn running(
        &self,
        inspection: &WorktreeInspection,
        delete_branch: bool,
    ) -> Vec<(String, String)> {
        let impact = inspection.impact(delete_branch);
        let mut rows = Vec::new();
        for a in &impact.agents {
            if a.interrupted() {
                let mut what = match a.state {
                    WorktreeAgentState::Working {} => vec!["agent, mid-turn".to_owned()],
                    WorktreeAgentState::Waiting {} => vec!["agent, waiting for you".to_owned()],
                    WorktreeAgentState::Idle {} => vec!["agent".to_owned()],
                };
                if a.dropped_prompts > 0 {
                    let queued = plural(
                        a.dropped_prompts as usize,
                        "queued prompt",
                        "queued prompts",
                    );
                    what.push(format!("{queued} dropped"));
                }
                let name = (self.titles.get(&a.session).cloned()).unwrap_or_else(|| "agent".into());
                rows.push((name, what.join(" · ")));
            }
            for task in &a.tasks {
                rows.push((task.clone(), "started by an agent".into()));
            }
        }
        for running in &impact.terminals {
            rows.push((running.join(", "), "in a shell".into()));
        }
        rows
    }

    fn body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        match &self.stage {
            Stage::Checking(_) => checking("Checking for work that exists only here…", cx),
            Stage::Merging(_) => {
                let into = self.merge.as_ref().map_or("its base", MergeFirst::target);
                checking(&format!("Merging into {into}…"), cx)
            }
            Stage::Removing(id) => checking(&self.removing_step(*id, cx), cx),
            Stage::Unavailable(message) => note(message, style::fail()).into_any_element(),
            Stage::Failed(_, failure) => failure_view(failure),
            Stage::Review {
                inspection,
                changed,
                error,
            } => self.review(inspection, changed, error.as_ref(), cx),
        }
    }

    /// What the removal under way is doing, as the step it is at.
    fn removing_step(&self, id: ActionId, cx: &mut Context<Self>) -> String {
        self.op_row(id, cx).map_or_else(
            || "Removing…".to_owned(),
            |row| match row.steps.get(row.step as usize) {
                Some(label) => {
                    format!("Step {} of {}: {label}", row.step + 1, row.steps.len())
                }
                None => "Finishing…".to_owned(),
            },
        )
    }

    /// What removing the worktree would lose and stop, with the options
    /// for how to remove it.
    fn review(
        &self,
        inspection: &WorktreeInspection,
        changed: &[String],
        error: Option<&String>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let running = self.running(inspection, self.delete_branch);
        let mut c = column();
        if !changed.is_empty() {
            c = c.child(note(
                &format!(
                    "It changed since you looked ({}). This is what is there now.",
                    changed.join("; ")
                ),
                style::wait(),
            ));
        }
        if inspection.interrupted {
            let lock = match inspection.unlocks() {
                true => " Removing it also takes off the lock git left on it.",
                false => "",
            };
            let changed = match inspection.changed.is_empty() && inspection.untracked.is_empty() {
                true => "nothing in it was changed",
                false => "only what is listed was changed",
            };
            c = c.child(note(
                &format!(
                    "This checkout never finished; {changed}. Files git \
                     didn't write aren't counted as changes.{lock}"
                ),
                style::text2(),
            ));
        }
        if let Some(reason) = inspection.locked.as_ref().filter(|_| !inspection.unlocks()) {
            let why = if reason.is_empty() {
                String::new()
            } else {
                format!(" ({reason})")
            };
            c = c.child(note(
                &format!("It is locked{why}, so it can't be removed until it is unlocked."),
                style::fail(),
            ));
            if let Some(e) = &self.unlock_error {
                c = c.child(note(e, style::fail()));
            }
        }
        if !inspection.conflicted.is_empty() {
            let mut rows: Vec<_> = (inspection.conflicted.iter().take(PATHS_SHOWN))
                .map(|path| line("U", style::fail(), path.clone(), "conflicted".into()))
                .collect();
            let more = inspection.conflicted.len().saturating_sub(PATHS_SHOWN);
            if more > 0 {
                let more = format!("and {more} more");
                rows.push(line("U", style::fail(), more, String::new()));
            }
            c = c.child(block(
                Icon::Warn,
                "Merge conflicts: resolve them first, as a snapshot can't keep them".into(),
                style::fail(),
                rows,
            ));
        }
        if !inspection.submodules.is_empty() {
            c = c.child(note(
                &format!(
                    "Changes in {} can't be kept by a snapshot, so it can't be removed \
                     until they are committed or discarded.",
                    inspection.submodules.join(", ")
                ),
                style::fail(),
            ));
        }
        if let Some(merge) = inspection.merge.as_ref().filter(|m| m.merged_differs())
            && let Some(pr) = &merge.pr
        {
            c = c.child(note(
                &format!("HEAD differs from merged PR #{}.", pr.number),
                style::wait(),
            ));
        }
        // "Nothing to lose" isn't said of a checkout with what a snapshot
        // can't keep.
        let unkept = !inspection.conflicted.is_empty() || !inspection.submodules.is_empty();
        let merging = self.merging();
        let delete_branch = self.loses_branch();
        if !unkept || inspection.impact(delete_branch).risky() {
            c = c.child(loss(inspection, delete_branch, merging));
        }
        // The merge refuses uncommitted changes.
        if merging.is_some() && !inspection.changed.is_empty() {
            c = c.child(note(
                "Merging needs its changes committed: commit or discard them first.",
                style::fail(),
            ));
        }
        if !running.is_empty() {
            c = c.child(block(
                Icon::Warn,
                format!(
                    "Running here: {} will be stopped",
                    plural(running.len(), "process", "processes")
                ),
                style::wait(),
                running
                    .into_iter()
                    .map(|(what, how)| line("▶", style::wait(), what, how))
                    .collect(),
            ));
        }
        if !inspection.processes.is_empty() {
            c = c.children(self.foreign_processes(inspection, cx));
        }
        if inspection.processes_incomplete {
            c = c.child(note(
                "Some processes couldn't be looked at, so others may run here too.",
                style::muted(),
            ));
        }
        let agents = inspection.agents.len();
        if agents > 0 {
            c = c.child(note(
                &format!(
                    "{} in this worktree will be settled. Transcripts stay in History.",
                    plural(agents, "live agent", "live agents")
                ),
                style::muted(),
            ));
        }
        let terminals = inspection.terminals.len();
        if terminals > 0 {
            c = c.child(note(
                &format!(
                    "{} in this worktree will be closed.",
                    plural(terminals, "open terminal", "open terminals")
                ),
                style::muted(),
            ));
        }
        c.when(inspection.branch.is_some(), |c| {
            c.child(
                checkbox(
                    "remove-branch",
                    "Also delete the branch",
                    Some("b"),
                    self.delete_branch,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_branch(cx))),
            )
        })
        .when_some(error, |c, e| c.child(note(e, style::fail())))
        .into_any_element()
    }

    /// The processes Chasm didn't start that keep running there, with the
    /// means to stop them or to remove the worktree regardless.
    fn foreign_processes(
        &self,
        inspection: &WorktreeInspection,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let start = |p: &WorktreeProcess| ProcessStart {
            pid: p.pid,
            start_us: p.start_us,
        };
        let rows = inspection
            .processes
            .iter()
            .enumerate()
            .map(|(ix, p)| {
                let rel = p
                    .cwd
                    .strip_prefix(&inspection.path)
                    .unwrap_or(&p.cwd)
                    .trim_start_matches('/');
                let group = SharedString::from(format!("remove-proc-{ix}"));
                let (detail, stop) = if self.is_stopping(&start(p)) {
                    ("stopping…".to_owned(), None)
                } else if p.kept {
                    (process_detail(p, rel), None)
                } else {
                    let target = vec![start(p)];
                    let stop = Hover::revealed(small_action(("remove-stop", ix), "Stop"), &group)
                        .on_click(cx.listener(move |this, _, _, cx| this.stop(target.clone(), cx)));
                    (process_detail(p, rel), Some(stop))
                };
                line("▶", style::ask(), p.name.clone(), detail)
                    .group(group.clone())
                    .child(Hover::probe(group))
                    .children(stop)
            })
            .collect();
        let targets: Vec<ProcessStart> = inspection
            .processes
            .iter()
            .filter(|p| !p.kept && !self.is_stopping(&start(p)))
            .map(start)
            .collect();
        let all = match (self.stopping.is_empty(), targets.is_empty()) {
            (false, _) => Some(small_action(("remove-stop-all", 0), "Stopping…").cursor_default()),
            (true, false) => Some(
                small_action(
                    ("remove-stop-all", 0),
                    if targets.len() == 1 {
                        "Stop it"
                    } else {
                        "Stop these"
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| this.stop(targets.clone(), cx))),
            ),
            (true, true) => None,
        };
        out.push(
            block_with(
                Icon::Warn,
                "Not started by chasm: these keep running".into(),
                style::ask(),
                rows,
                all.map(IntoElement::into_any_element),
            )
            .into_any_element(),
        );
        for e in &self.stop_errors {
            out.push(note(e, style::fail()).into_any_element());
        }
        out.push(
            checkbox(
                "remove-allow",
                "Remove it with these still running",
                None,
                self.allow_processes,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.allow_processes = !this.allow_processes;
                cx.notify();
            }))
            .into_any_element(),
        );
        out
    }
}

/// Whether the removal after a merge can go ahead without showing the
/// sheet again: the inspection after the merge (`after`, what it stops
/// `running`) finds nothing only the worktree has, nothing that keeps it
/// from going, and nothing running there that the one the user confirmed
/// (`before`, `was_running`) didn't show.
fn clear_after_merge(
    was_running: &[(String, String)],
    before: &WorktreeInspection,
    running: &[(String, String)],
    after: &WorktreeInspection,
    delete_branch: bool,
    allow_processes: bool,
) -> bool {
    let shown = |p: &WorktreeProcess| {
        (before.processes.iter()).any(|b| b.pid == p.pid && b.start_us == p.start_us)
    };
    after.token.is_some()
        && !(after.locked.is_some() && !after.unlocks())
        && !after.impact(delete_branch).risky()
        && (after.processes.is_empty() || allow_processes)
        && after.processes.iter().all(shown)
        && running.iter().all(|r| was_running.contains(r))
}

fn column() -> gpui::Div {
    div().flex().flex_col().gap(style::r(10.))
}

/// Why a removal failed, and the output of the step that did.
fn failure_view(failure: &WorktreeFailure) -> gpui::AnyElement {
    let what = match failure.stage {
        WorktreeStage::Settle => "Its agents and terminals didn't stop",
        WorktreeStage::Hook | WorktreeStage::Timeout => "A pre-remove hook failed",
        WorktreeStage::Stopped => "The removal was stopped",
        WorktreeStage::Interrupted => "chasmd stopped during the removal",
        WorktreeStage::Snapshot => "Keeping a snapshot of it failed",
        _ => "Removing the worktree failed",
    };
    column()
        .child(note(what, style::fail()))
        .child(note(&failure.message, style::text2()))
        .when(!failure.output.trim().is_empty(), |d| {
            d.child(
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("remove-log")
                        .max_h(style::r(132.))
                        .overflow_y_scroll()
                        .px(style::r(10.))
                        .py(style::r(8.))
                        .rounded(style::radius::R6)
                        .bg(style::well())
                        .border_1()
                        .border_color(style::border())
                        .ty(style::ty::CAPTION.mono())
                        .text_color(style::muted())
                        .child(chasm_ui::selectable::SelectableText::new(
                            "remove-log-text",
                            failure.output.clone(),
                        )),
                )
                .rounded(style::radius::R6),
            )
        })
        .into_any_element()
}

/// What a row of a process says after its name: its pid, the rest of its
/// tree, and where below the worktree it works, `rel`, if not at its root.
fn process_detail(p: &WorktreeProcess, rel: &str) -> String {
    let mut detail = format!("pid {}", p.pid);
    if p.children > 0 {
        detail.push_str(&format!(
            " +{}",
            plural(p.children as usize, "child", "children")
        ));
    }
    if !rel.is_empty() {
        detail.push_str(&format!(" · {rel}"));
    }
    detail
}

/// What the sheet says of the ignored files a removal loses, if any are
/// worth a mention.
fn ignored_clause(ignored: &[String]) -> String {
    match chasm_protocol::notable_ignored(ignored) {
        None => String::new(),
        Some(NotableIgnored { example, count: 1 }) => format!("; the ignored {example} isn't"),
        Some(NotableIgnored { example, .. }) => format!("; ignored files like {example} aren't"),
    }
}

/// What exists only in the worktree, or that nothing does; `merging` is
/// the branch a merge first puts its commits into.
fn loss(i: &WorktreeInspection, delete_branch: bool, merging: Option<&str>) -> gpui::AnyElement {
    let commits = i.commits_lost(delete_branch);
    if !i.impact(delete_branch).risky() {
        // The sheet's opening note names the ignored files it would lose.
        let lead = match chasm_protocol::notable_ignored(&i.ignored) {
            Some(_) => "No local changes",
            None => "Nothing to lose: no local changes",
        };
        let kept = match merging {
            Some(into) if i.unpushed_count > 0 => format!("its commits go into {into}"),
            _ => i.commits_kept(),
        };
        return block(
            Icon::Check,
            format!("{lead}, and {kept}."),
            style::text2(),
            Vec::new(),
        );
    }
    let mut parts = Vec::new();
    if !i.changed.is_empty() {
        parts.push(format!("{} uncommitted", i.changed.len()));
    }
    if !i.untracked.is_empty() {
        parts.push(format!("{} untracked", i.untracked.len()));
    }
    if commits > 0 {
        parts.push(plural(
            commits as usize,
            "unpushed commit",
            "unpushed commits",
        ));
    }
    let mut rows = Vec::new();
    for (paths, key, color, what) in [
        (&i.changed, "M", style::wait(), "uncommitted"),
        (&i.untracked, "?", style::run(), "untracked"),
    ] {
        for path in paths.iter().take(PATHS_SHOWN) {
            rows.push(line(key, color, path.clone(), what.into()));
        }
        if paths.len() > PATHS_SHOWN {
            rows.push(line(
                key,
                color,
                format!("and {} more", paths.len() - PATHS_SHOWN),
                String::new(),
            ));
        }
    }
    if commits > 0 {
        let to = match &i.branch {
            Some(branch) => format!("only on {branch}"),
            None => "on no branch".into(),
        };
        let oids = i
            .unpushed
            .iter()
            .map(|c| c.oid.chars().take(7).collect::<String>())
            .collect::<Vec<_>>()
            .join(", ");
        rows.push(line(
            "↑",
            style::muted(),
            format!("{} {to}", plural(commits as usize, "commit", "commits")),
            oids,
        ));
    }
    if let Some(published) = i.commits_published() {
        rows.push(line("↑", style::muted(), published, String::new()));
    }
    block(Icon::Warn, parts.join(" · "), style::wait(), rows)
}

impl Render for RemoveWorktree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = match &self.stage {
            Stage::Review { inspection, .. } => Some((
                inspection.impact(self.delete_branch).stops(),
                !inspection.processes.is_empty(),
                (inspection.locked.is_some() && !inspection.unlocks())
                    || inspection.token.is_none(),
                inspection.locked.is_some() && !inspection.unlocks(),
            )),
            _ => None,
        };
        let removing = matches!(self.stage, Stage::Removing(_) | Stage::Merging(_));
        let merging = self.merging().map(str::to_owned);
        let retry = matches!(self.stage, Stage::Failed(..) | Stage::Unavailable(_));
        let mut buttons = div().flex().gap(style::r(8.)).justify_end().child(
            button(
                "remove-cancel",
                if removing { "Close" } else { "Cancel" },
                Look::Quiet,
            )
            .child(kbd("esc", Look::Quiet))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
        );
        if let Some((running, outside, unremovable, locked)) = review {
            if self.offers_terminal() {
                buttons = buttons.child(
                    button("remove-terminal", "", Look::Plain)
                        .child(icon(Icon::Terminal, style::icon::I13).text_color(style::muted()))
                        .child("Open terminal")
                        .child(kbd("t", Look::Plain))
                        .on_click(cx.listener(|this, _, _, cx| this.open_terminal(cx))),
                );
            }
            let label = match (&merging, running) {
                (Some(_), 0) => "Merge and remove".to_owned(),
                (Some(_), n) => format!("Merge, stop {n} and remove"),
                (None, 0) => "Remove".into(),
                (None, n) => format!("Stop {n} and remove"),
            };
            let blocked =
                unremovable || (outside && !self.allow_processes) || !self.stopping.is_empty();
            if locked {
                let busy = self.unlocking.is_some();
                buttons = buttons.child(
                    button(
                        "remove-unlock",
                        if busy { "Unlocking…" } else { "Unlock" },
                        Look::Plain,
                    )
                    .when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.unlock(cx)))
                    }),
                );
            } else if unremovable {
                buttons = buttons.child(
                    button("remove-again", "Check again", Look::Plain)
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                );
            }
            buttons = buttons.child(
                button("remove-confirm", label, Look::Danger)
                    .child(kbd("↵", Look::Danger))
                    .when(blocked, |b| b.opacity(0.45).cursor_default())
                    .when(!blocked, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.confirm(cx)))
                    }),
            );
        } else if retry {
            buttons = buttons.child(button("remove-again", "Check again", Look::Plain).on_click(
                cx.listener(|this, _, _, cx| {
                    this.forget_failed(cx);
                    this.check(cx);
                }),
            ));
        }
        let branch = if self.delete_branch {
            "The branch is deleted too."
        } else {
            "The branch is kept."
        };
        let ignored = match &self.stage {
            Stage::Review { inspection, .. } => ignored_clause(&inspection.ignored),
            _ => String::new(),
        };
        let body = self.body(cx);
        let (heading, lead) = match merging {
            Some(into) => (
                "Merge and remove worktree",
                format!(
                    "Its branch is merged into {into}, then the worktree directory is deleted."
                ),
            ),
            None => (
                "Remove worktree",
                "The worktree directory is deleted.".to_owned(),
            ),
        };
        let done = self.merge.as_ref().and_then(|m| m.done.clone());
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(title(heading, &self.name))
                .child(note(
                    &format!(
                        "{lead} {branch} Its changes and commits are kept for 30 days in \
                         Recently removed{ignored}."
                    ),
                    style::muted(),
                ))
                .when_some(done, |d, done| d.child(note(&done, style::merged())))
                .child(body)
                .child(buttons),
        )
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
        .on_action(cx.listener(|this, _: &ToggleBranch, _, cx| this.toggle_branch(cx)))
        .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| this.open_terminal(cx)))
    }
}

/// The project's removed worktrees, newest first, each with Restore.
pub struct RecentlyRemoved {
    hub: Entity<SyncHub>,
    project: ProjectId,
    project_name: String,
    list: List,
    /// The row ↵ restores.
    selected: usize,
    /// The restore running, by snapshot.
    restoring: Option<(ActionId, String)>,
    error: Option<String>,
    focus: FocusHandle,
}

enum List {
    Loading(FetchId),
    Shown(Vec<RemovedWorktree>),
    Failed(String),
}

impl EventEmitter<RemoveEvent> for RecentlyRemoved {}

impl Focusable for RecentlyRemoved {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RecentlyRemoved {
    pub fn new(
        project: ProjectId,
        project_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let what = FetchReq::RemovedWorktrees {
            project: project.clone(),
        };
        let me = cx.weak_entity();
        let req = hub.update(cx, |hub, _| {
            hub.fetch_to(what, me, |this: &mut Self, fetched, cx| {
                if let List::Loading(req) = this.list
                    && fetched.req == req
                {
                    this.list = match &fetched.body {
                        Ok(FetchBody::RemovedWorktrees { snapshots }) => {
                            List::Shown(snapshots.clone())
                        }
                        Ok(_) => List::Failed("chasmd answered something else.".into()),
                        Err(e) => List::Failed(fetch_error(e)),
                    };
                    cx.notify();
                }
            })
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            hub,
            project,
            project_name,
            list: List::Loading(req),
            selected: 0,
            restoring: None,
            error: None,
            focus,
        }
    }

    fn restore(&mut self, snapshot: String, cx: &mut Context<Self>) {
        if self.restoring.is_some() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            self.error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        let action = Action::RestoreWorktree {
            project: self.project.clone(),
            snapshot: snapshot.clone(),
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.restoring = Some((id, snapshot));
        self.error = None;
        cx.notify();
    }

    /// Moves the selection by `by` rows, within the list.
    fn select(&mut self, by: isize, cx: &mut Context<Self>) {
        if let List::Shown(list) = &self.list
            && !list.is_empty()
        {
            self.selected = self.selected.saturating_add_signed(by).min(list.len() - 1);
            cx.notify();
        }
    }

    fn restore_selected(&mut self, cx: &mut Context<Self>) {
        if let List::Shown(list) = &self.list
            && let Some(s) = list.get(self.selected)
        {
            self.restore(s.snapshot.clone(), cx);
        }
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some((id, _)) = &self.restoring else {
            return;
        };
        if acked.id != *id {
            return;
        }
        self.restoring = None;
        match &acked.result {
            ActResult::Done {
                created: Some(Created::Worktree { path, .. }),
                ..
            } => cx.emit(RemoveEvent::Restored(WorktreeRef {
                project: self.project.clone(),
                path: path.clone(),
            })),
            ActResult::Done { .. } => cx.emit(RemoveEvent::Dismissed),
            ActResult::Rejected { reason } => {
                self.error = Some(format!("Not restored: {}", describe(reason)));
            }
        }
        cx.notify();
    }
}

impl Render for RecentlyRemoved {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = crate::sidebar::now_ms();
        let body = match &self.list {
            List::Loading(_) => checking("Loading…", cx),
            List::Failed(e) => note(e, style::fail()).into_any_element(),
            List::Shown(list) if list.is_empty() => note(
                "No worktree of this project was removed in the last 30 days.",
                style::muted(),
            )
            .into_any_element(),
            List::Shown(list) => {
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .overflow_hidden();
                for (n, s) in list.iter().enumerate() {
                    let name = basename(&s.path).to_owned();
                    let branch = s.branch.clone().unwrap_or_else(|| "detached".into());
                    let busy = self
                        .restoring
                        .as_ref()
                        .is_some_and(|(_, r)| *r == s.snapshot);
                    let snapshot = s.snapshot.clone();
                    let selected = n == self.selected;
                    // Why it went, when not by the user's own hand.
                    let tag = match s.reason {
                        Some(chasm_protocol::RemovalReason::Merged) => Some("PR merged"),
                        Some(chasm_protocol::RemovalReason::Cleanup) => Some("cleanup"),
                        _ => None,
                    };
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::r(10.))
                            .px(style::r(11.))
                            .py(style::r(7.))
                            .when(n > 0, |d| d.border_t_1().border_color(style::border()))
                            .when(selected, |d| d.bg(style::panel2()))
                            .child(icon(Icon::Branch, style::icon::I13).text_color(style::muted()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(style::r(6.))
                                            .child(
                                                div()
                                                    .ty(style::ty::CODE)
                                                    .text_color(style::text())
                                                    .child(SharedString::from(name)),
                                            )
                                            .children(tag.map(|tag| {
                                                div()
                                                    .px(style::r(5.))
                                                    .rounded(style::radius::R4)
                                                    .border_1()
                                                    .border_color(style::edge())
                                                    .ty(style::ty::MICRO)
                                                    .text_color(style::muted())
                                                    .child(tag)
                                            })),
                                    )
                                    .child(
                                        div()
                                            .ty(style::ty::CAPTION)
                                            .text_color(style::faint())
                                            .child(SharedString::from(format!(
                                                "{branch} · removed {}",
                                                removed_ago(s.removed_ms, now)
                                            ))),
                                    ),
                            )
                            .child(
                                button(
                                    "restore",
                                    if busy { "Restoring…" } else { "Restore" },
                                    Look::Plain,
                                )
                                .id(("restore", n))
                                .when(selected, |b| b.child(kbd("↵", Look::Plain)))
                                .when(self.restoring.is_some(), |b| {
                                    b.opacity(0.6).cursor_default()
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.selected = n;
                                        this.restore(snapshot.clone(), cx)
                                    },
                                )),
                            ),
                    );
                }
                rows.into_any_element()
            }
        };
        sheet(
            RESTORE_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_baseline()
                        .child(title("Recently removed", ""))
                        .child(
                            div()
                                .ty(style::ty::LABEL)
                                .text_color(style::muted())
                                .child(SharedString::from(format!("in {}", self.project_name))),
                        ),
                )
                .child(note(
                    "Restoring brings a worktree back with the changes and commits it had, \
                     as a new worktree.",
                    style::muted(),
                ))
                .child(body)
                .when_some(self.error.clone(), |d, e| d.child(note(&e, style::fail())))
                .child(
                    div().flex().justify_end().child(
                        button("removed-close", "Close", Look::Quiet)
                            .child(kbd("esc", Look::Quiet))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(RemoveEvent::Dismissed))),
                    ),
                ),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RemoveEvent::Dismissed)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.restore_selected(cx)))
        .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.select(-1, cx)))
        .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select(1, cx)))
    }
}

/// "just now" or "5m ago", for something that happened at `ms`.
fn removed_ago(ms: i64, now_ms: i64) -> String {
    match crate::sidebar::ago(ms, now_ms).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ignored_clause_names_one_example() {
        let paths = |ps: &[&str]| ps.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert_eq!(
            ignored_clause(&paths(&["data/", "dist/"])),
            "; the ignored data/ isn't"
        );
        assert_eq!(
            ignored_clause(&paths(&["dev/", "node_modules/", ".env.local"])),
            "; ignored files like .env.local aren't"
        );
        assert_eq!(ignored_clause(&paths(&["target/"])), "");
    }

    fn inspection(extra: serde_json::Value) -> WorktreeInspection {
        let mut v = serde_json::json!({
            "path": "/w",
            "branch": "fix/x",
            "unpushed_count": 0,
            "upstream": {"None": {}},
            "token": "t",
        });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_removal_after_a_merge_goes_ahead_only_with_nothing_new_to_show() {
        let clean = inspection(serde_json::json!({}));
        let row = |what: &str| (what.to_owned(), "in a shell".to_owned());
        fn clear(
            before: &WorktreeInspection,
            after: &WorktreeInspection,
            was: &[(String, String)],
            now: &[(String, String)],
        ) -> bool {
            clear_after_merge(was, before, now, after, true, false)
        }
        assert!(clear(&clean, &clean, &[], &[]));
        // What the user was shown running may still run, not anything new.
        assert!(clear(&clean, &clean, &[row("npm")], &[row("npm")]));
        assert!(!clear(&clean, &clean, &[row("npm")], &[row("cargo")]));
        // Work only here: untracked files, or commits the merge didn't take.
        let untracked = inspection(serde_json::json!({"untracked": ["notes.txt"]}));
        assert!(!clear(&clean, &untracked, &[], &[]));
        let unmerged = inspection(serde_json::json!({"unpushed_count": 2}));
        assert!(!clear(&clean, &unmerged, &[], &[]));
        // Conflicts or dirty submodules: no token to remove it with.
        let untokened = inspection(serde_json::json!({"token": null}));
        assert!(!clear(&clean, &untokened, &[], &[]));
        // Processes Chasm didn't start: only those shown, and only if
        // allowed to keep running.
        let process =
            |pid: u32| serde_json::json!({"pid": pid, "start_us": 1, "name": "vite", "cwd": "/w"});
        let one = inspection(serde_json::json!({"processes": [process(7)]}));
        let other = inspection(serde_json::json!({"processes": [process(8)]}));
        assert!(!clear(&one, &one, &[], &[]));
        assert!(clear_after_merge(&[], &one, &[], &one, true, true));
        assert!(!clear_after_merge(&[], &one, &[], &other, true, true));
    }

    #[test]
    fn a_process_row_says_its_tree_and_where_below_the_root() {
        let p = |children| WorktreeProcess {
            pid: 42,
            start_us: 1,
            kept: false,
            name: "claude".into(),
            cwd: "/w".into(),
            children,
        };
        assert_eq!(process_detail(&p(0), ""), "pid 42");
        assert_eq!(process_detail(&p(2), ""), "pid 42 +2 children");
        assert_eq!(process_detail(&p(1), "web"), "pid 42 +1 child · web");
    }
}
