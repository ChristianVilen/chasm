//! A clean worktree and its branch go straight to Recently removed when
//! nothing needs review. Otherwise the sheet shows what exists only there
//! and what runs there before the user confirms.
//!
//! The opening check runs out of sight, as a removal on the worktree's
//! sidebar line, and asks to be shown only once it needs the user, so a
//! clean worktree never puts the sheet on screen however long the check
//! takes, and the keys stay where they were meanwhile.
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
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, ScrollHandle,
    SharedString, Window, actions, div, prelude::*,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::{Icon, icon};
use crate::paths::basename;
use crate::sheet::{
    INSET, Look, block, block_with, button, checkbox, checking, fetch_error, inline_error, kbd,
    line, note, sheet, sheet_around, small_action, title,
};
use crate::sidebar::{WorktreeOp, WorktreeOpState};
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
        StopOutside,
        StopAndRemove,
        Unlock,
        CheckAgain,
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
        KeyBinding::new("s", StopOutside, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-enter", StopAndRemove, Some(KEY_CONTEXT)),
        KeyBinding::new("u", Unlock, Some(KEY_CONTEXT)),
        KeyBinding::new("r", CheckAgain, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(RESTORE_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(RESTORE_CONTEXT)),
        KeyBinding::new("up", SelectPrev, Some(RESTORE_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(RESTORE_CONTEXT)),
    ]);
}

/// What a sheet asks of the shell.
pub enum RemoveEvent {
    Dismissed,
    /// The opening check needs the user: show the sheet.
    Show,
    /// Keep processing replies while the user works elsewhere.
    Background,
    /// The worktree was removed, into `snapshot` when chasmd said it,
    /// which `RestoreWorktree` takes. `kept` says why what was asked to go
    /// along with it stayed, and `merged` what the merge before it did.
    Removed {
        name: String,
        project: ProjectId,
        snapshot: Option<String>,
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
}

pub enum RestoreEvent {
    Dismissed,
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
    removal_op: Option<ActionId>,
    hub: Entity<SyncHub>,
    /// The index, for the operation's row while it runs.
    index: Lease,
    worktree: WorktreeRef,
    name: String,
    /// The titles of agents, which the inspection lists by ID.
    titles: HashMap<SessionId, String>,
    /// Only the opening inspection can skip review or set the branch default.
    first_check: bool,
    delete_branch: bool,
    /// `StopProcesses` actions not yet answered, with the processes each
    /// stops by pid and start time.
    stopping: Vec<(ActionId, Vec<ProcessStart>)>,
    /// Processes stopped since the inspection shown, left off its list.
    stopped: Vec<ProcessStart>,
    /// Remove it once every stop is answered and none failed.
    remove_after_stop: bool,
    /// Why processes weren't stopped.
    stop_errors: Vec<String>,
    /// The unlock sent, until it is answered.
    unlocking: Option<ActionId>,
    /// Why the last unlock failed.
    unlock_error: Option<String>,
    stage: Stage,
    /// Set when the sheet merges the worktree before removing it.
    merge: Option<MergeFirst>,
    /// Out of sight, processing replies; it starts so, for its opening
    /// check.
    background: bool,
    /// Whether the sheet has been on screen.
    seen: bool,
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
    #[cfg(test)]
    pub(crate) fn review_labels(&self) -> (&str, Option<&str>) {
        (&self.name, self.merging())
    }

    /// The worktree it reviews.
    pub fn worktree(&self) -> &WorktreeRef {
        &self.worktree
    }

    /// Starts the opening check out of sight: it emits
    /// [`RemoveEvent::Show`] if it needs the user, else removes the
    /// worktree.
    #[cfg(test)]
    pub fn new(
        worktree: WorktreeRef,
        name: String,
        titles: HashMap<SessionId, String>,
        merge: Option<MergeFirst>,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        Self::new_for_hub(hub, worktree, name, titles, merge, cx)
    }

    pub fn new_for_hub(
        hub: Entity<SyncHub>,
        worktree: WorktreeRef,
        name: String,
        titles: HashMap<SessionId, String>,
        merge: Option<MergeFirst>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        let mut this = Self {
            removal_op: None,
            hub,
            index,
            worktree,
            name,
            titles,
            first_check: true,
            // A merged branch has nothing left to keep.
            delete_branch: merge.is_some(),
            stopping: Vec::new(),
            stopped: Vec::new(),
            remove_after_stop: false,
            stop_errors: Vec::new(),
            unlocking: None,
            unlock_error: None,
            stage: Stage::Unavailable(String::new()),
            merge,
            background: true,
            seen: false,
            focus,
        };
        this.check(cx);
        this
    }

    /// Whether its opening check is still running.
    pub fn opening(&self) -> bool {
        self.first_check && matches!(self.stage, Stage::Checking(_))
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
        self.stopped.clear();
        let first = std::mem::take(&mut self.first_check);
        self.stage = match &fetched.body {
            Ok(FetchBody::InspectWorktree { inspection }) => Stage::Review {
                inspection: inspection.clone(),
                changed: Vec::new(),
                error: None,
            },
            Ok(_) => Stage::Unavailable("chasmd answered something else.".into()),
            Err(e) => Stage::Unavailable(format!("It can't be inspected: {}", fetch_error(e))),
        };
        if self.merge.is_some() {
            self.after_merge(cx);
        } else if first && let Stage::Review { inspection, .. } = &self.stage {
            // Keeping the branch can hide commits that deleting it would lose.
            let impact = inspection.impact(true);
            self.delete_branch = inspection.branch.is_some()
                && removable(inspection)
                && !impact.risky()
                && impact.ignored.is_none();
            if removable(inspection)
                && !inspection.main
                && !inspection.interrupted
                && !impact.needs_confirmation()
                && inspection.processes.is_empty()
                && !inspection.processes_incomplete
                && inspection.holds.iter().all(|h| {
                    // The impact has judged the ignored files. The hold
                    // goes by the setting alone, which may leave out
                    // `target`.
                    matches!(
                        h,
                        chasm_protocol::Hold::RecentActivity { .. }
                            | chasm_protocol::Hold::IgnoredFiles { .. }
                    )
                })
            {
                self.confirm(cx);
            }
        }
        if first && !self.in_progress() {
            cx.emit(RemoveEvent::Show);
        }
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
        if !removable(inspection) || !self.stopping.is_empty() {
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
                wait: false,
                worktree: self.worktree.clone(),
                into: None,
                rebase: None,
                no_verify: false,
                from: None,
                // The removal needs the agents there done.
                remove: true,
                rebase_busy: false,
            };
            self.stage = Stage::Merging(self.hub.update(cx, |hub, _| hub.act(action)));
            self.background(cx);
            return;
        }
        let action = Action::RemoveWorktree {
            worktree: self.worktree.clone(),
            token,
            delete_branch: self.delete_branch,
            // Those listed were shown to keep running; one that starts
            // after is a change chasmd refuses the removal over.
            policy: chasm_protocol::RemovalPolicy::Manual {
                allow_processes: !inspection.processes.is_empty(),
            },
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.removal_op = Some(id);
        self.stage = Stage::Removing(id);
        if !self.background {
            self.background(cx);
        } else {
            cx.notify();
        }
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
                    || is_locked(inspection)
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
        // One action each, so each leaves the list as soon as it is over.
        for p in processes {
            let action = Action::StopProcesses {
                worktree: self.worktree.clone(),
                processes: vec![p],
            };
            let id = self.hub.update(cx, |hub, _| hub.act(action));
            self.stopping.push((id, vec![p]));
        }
        cx.notify();
    }

    /// The listed processes Chasm didn't start that can be stopped from
    /// here and aren't stopping or stopped already.
    fn stoppable(&self) -> Vec<ProcessStart> {
        let Stage::Review { inspection, .. } = &self.stage else {
            return Vec::new();
        };
        inspection
            .processes
            .iter()
            .filter(|p| !p.kept)
            .map(start)
            .filter(|p| !self.is_stopping(p) && !self.stopped.contains(p))
            .collect()
    }

    fn stop_outside(&mut self, cx: &mut Context<Self>) {
        let targets = self.stoppable();
        self.stop(targets, cx);
    }

    /// Stops the processes Chasm didn't start, then removes the worktree as
    /// shown, unless a stop fails.
    fn stop_and_remove(&mut self, cx: &mut Context<Self>) {
        let removable =
            matches!(&self.stage, Stage::Review { inspection, .. } if removable(inspection));
        let targets = self.stoppable();
        if !removable || targets.is_empty() || !self.stopping.is_empty() {
            return;
        }
        self.stop(targets, cx);
        self.remove_after_stop = !self.stopping.is_empty();
    }

    /// Inspects it again where the sheet offers that: after a failure, or
    /// when it can't be removed as it is but isn't locked.
    fn check_again(&mut self, cx: &mut Context<Self>) {
        if self.failed_hook() {
            self.retry_hook(false, cx);
            return;
        }
        match &self.stage {
            Stage::Failed(..) | Stage::Unavailable(_) => self.forget_failed(cx),
            Stage::Review { inspection, .. }
                if !removable(inspection) && !is_locked(inspection) => {}
            _ => return,
        }
        self.check(cx);
    }

    /// Unlocks the worktree, then checks it again.
    fn unlock(&mut self, cx: &mut Context<Self>) {
        if self.unlocking.is_some()
            || !matches!(&self.stage, Stage::Review { inspection, .. } if is_locked(inspection))
        {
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
            let (_, processes) = self.stopping.remove(at);
            match &acked.result {
                ActResult::Rejected { reason } => {
                    self.remove_after_stop = false;
                    self.stop_errors
                        .push(format!("Not stopped: {}", describe(reason)));
                }
                _ => self.stopped.extend(processes),
            }
            if self.stopping.is_empty() && matches!(self.stage, Stage::Review { .. }) {
                if std::mem::take(&mut self.remove_after_stop) {
                    // chasmd still checks the worktree against what was
                    // shown, past the processes just stopped.
                    self.confirm(cx);
                } else {
                    self.check(cx);
                }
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
                let (snapshot, kept) = match created {
                    Some(Created::Removed {
                        snapshot, branch, ..
                    }) => (
                        Some(snapshot.clone()),
                        match branch {
                            RemovedBranch::NotDeleted { name, reason } => {
                                Some(format!("its branch {name} wasn't deleted: {reason}"))
                            }
                            _ => None,
                        },
                    ),
                    _ => (None, None),
                };
                cx.emit(RemoveEvent::Removed {
                    name: self.name.clone(),
                    project: self.worktree.project.clone(),
                    snapshot,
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
                self.stopped.clear();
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

    /// Forgets a failed removal the sheet showed. What was archived and
    /// closed stays so; the worktree stays as it is.
    fn failed_hook(&self) -> bool {
        matches!(&self.stage,Stage::Failed(_,f) if matches!(f.stage,WorktreeStage::Hook|WorktreeStage::Timeout))
    }
    fn retry_hook(&mut self, waive: bool, cx: &mut Context<Self>) {
        let (Some(op), Stage::Failed(attempt, _)) = (self.removal_op, &self.stage) else {
            return;
        };
        let attempt = *attempt;
        let action = if waive {
            Action::RemoveAnyway { op, attempt }
        } else {
            Action::RetryWorktreeOp { op, attempt }
        };
        self.stage = Stage::Removing(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Failed(id, _) = self.stage
            && let Some(op) = self.removal_op
            && self.op_row(op, cx).is_some_and(|row| row.attempt == id)
        {
            // The removal's own run: a retry from elsewhere replaced it.
            self.hub.update(cx, |hub, _| {
                hub.act(Action::DismissWorktreeOp { op, attempt: id })
            });
        }
    }

    fn background(&mut self, cx: &mut Context<Self>) {
        self.background = true;
        cx.emit(RemoveEvent::Background);
        cx.notify();
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.background = false;
        self.seen = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn in_progress(&self) -> bool {
        matches!(self.stage, Stage::Merging(_) | Stage::Removing(_))
            || matches!(self.stage, Stage::Checking(_))
                && self.merge.as_ref().is_some_and(|m| m.done.is_some())
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.in_progress() {
            self.background(cx);
            return;
        }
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
            Stage::Unavailable(message) => inline_error(message).into_any_element(),
            Stage::Failed(_, failure) => failure_view(failure),
            Stage::Review {
                inspection,
                changed,
                error,
            } => self.review(inspection, changed, error.as_ref(), cx),
        }
    }

    /// What the removal under way is doing, as the step it is at.
    fn removing_step(&self, id: ActionId, cx: &App) -> String {
        self.op_row(self.removal_op.unwrap_or(id), cx).map_or_else(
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
            c = c.child(inline_error(&format!(
                "It is locked{why}, so it can't be removed until it is unlocked."
            )));
            if let Some(e) = &self.unlock_error {
                c = c.child(inline_error(e));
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
        if !inspection.nested.is_empty() {
            c = c.child(note(
                &format!(
                    "Git repositories {} aren't tracked, so a snapshot can't keep their files; \
                     move them out or add them as submodules first.",
                    inspection.nested.join(", ")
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
        let merging = self.merging();
        let delete_branch = self.loses_branch();
        // "Nothing to lose" isn't said of a checkout with what a snapshot
        // can't keep.
        if !unkept(inspection) || inspection.impact(delete_branch).risky() {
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
                    "{} in this worktree will be archived. Transcripts stay in History.",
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
        .when_some(error, |c, e| c.child(inline_error(e)))
        .into_any_element()
    }

    /// The processes Chasm didn't start, which a removal leaves running,
    /// with the means to stop them.
    fn foreign_processes(
        &self,
        inspection: &WorktreeInspection,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let rows: Vec<_> = inspection
            .processes
            .iter()
            .enumerate()
            .filter(|(_, p)| !self.stopped.contains(&start(p)))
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
        if !rows.is_empty() {
            let targets = self.stoppable();
            let all = match (self.stopping.is_empty(), targets.len()) {
                (false, _) => Some(
                    small_action(("remove-stop-all", 0), "Stopping…")
                        .cursor_default()
                        .into_any_element(),
                ),
                (true, 0) => None,
                (true, n) => Some(
                    small_action(
                        ("remove-stop-all", 0),
                        if n == 1 { "Stop it" } else { "Stop these" },
                    )
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .child(kbd("s", Look::Plain))
                    .on_click(cx.listener(|this, _, _, cx| this.stop_outside(cx)))
                    .into_any_element(),
                ),
            };
            let heading = match rows.len() {
                1 => "This keeps running in a deleted directory",
                _ => "These keep running in a deleted directory",
            };
            out.push(
                block_with(Icon::Warn, heading.into(), style::ask(), rows, all).into_any_element(),
            );
        }
        for e in &self.stop_errors {
            out.push(inline_error(e).into_any_element());
        }
        out
    }
}

/// Whether the removal after a merge can go ahead without showing the
/// sheet again: the inspection after the merge (`after`, what it stops
/// `running`) finds nothing only the worktree has, nothing that keeps it
/// from going, and nothing running there that the one the user confirmed
/// (`before`, `was_running`) didn't show. Processes Chasm didn't start
/// that it showed may keep running, as they would on a plain removal.
fn clear_after_merge(
    was_running: &[(String, String)],
    before: &WorktreeInspection,
    running: &[(String, String)],
    after: &WorktreeInspection,
    delete_branch: bool,
) -> bool {
    let shown = |p: &WorktreeProcess| {
        (before.processes.iter()).any(|b| b.pid == p.pid && b.start_us == p.start_us)
    };
    removable(after)
        && !after.impact(delete_branch).risky()
        && after.processes.iter().all(shown)
        && running.iter().all(|r| was_running.contains(r))
}

/// A process by what `StopProcesses` stops it by.
fn start(p: &WorktreeProcess) -> ProcessStart {
    ProcessStart {
        pid: p.pid,
        start_us: p.start_us,
    }
}

/// Whether chasmd would remove it as inspected: unlocked, or with a lock
/// the removal takes off, and with nothing a snapshot can't keep.
pub(crate) fn removable(inspection: &WorktreeInspection) -> bool {
    inspection.token.is_some() && !is_locked(inspection)
}

/// Whether a lock keeps it until it is unlocked.
fn is_locked(inspection: &WorktreeInspection) -> bool {
    inspection.locked.is_some() && !inspection.unlocks()
}

fn column() -> gpui::Div {
    div().flex().flex_col().gap(style::r(10.))
}

/// Why a removal failed, and the output of the step that did.
fn failure_view(failure: &WorktreeFailure) -> gpui::AnyElement {
    let what = match failure.stage {
        WorktreeStage::Settle => "Its agents and terminals didn't stop",
        WorktreeStage::Hook | WorktreeStage::Timeout => {
            "A pre-remove hook failed. Removing anyway skips it and may leave external resources behind."
        }
        WorktreeStage::Stopped => "The removal was stopped",
        WorktreeStage::Interrupted => "chasmd stopped during the removal",
        WorktreeStage::Snapshot => "Keeping a snapshot of it failed",
        _ => "Removing the worktree failed",
    };
    column()
        .child(inline_error(what))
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

/// Whether it has what a snapshot can't keep, so it can't be removed yet.
fn unkept(i: &WorktreeInspection) -> bool {
    !i.conflicted.is_empty() || !i.submodules.is_empty() || !i.nested.is_empty()
}

/// The ignored files a removal loses when they are all it loses, as the
/// row of [`loss`] names them; none if it loses other work too, or nothing.
fn only_ignored(i: &WorktreeInspection, delete_branch: bool) -> Option<String> {
    let impact = i.impact(delete_branch);
    if impact.risky() || unkept(i) {
        return None;
    }
    let NotableIgnored { example, count } = impact.ignored?;
    Some(match count {
        1 => example,
        n => format!("{example} and {} more", n - 1),
    })
}

/// What the sheet's opening note says of the ignored files a removal
/// loses, if any are worth a mention.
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
        if let Some(lost) = only_ignored(i, delete_branch) {
            return block(
                Icon::Warn,
                "Only ignored files will be lost".into(),
                style::wait(),
                vec![line("!", style::wait(), lost, "not in the snapshot".into())],
            );
        }
        let kept = match merging {
            Some(into) if i.unpushed_count > 0 => format!("its commits go into {into}"),
            _ => i.commits_kept(),
        };
        return block(
            Icon::Check,
            format!("Nothing to lose: no local changes, and {kept}."),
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
    if !i.set_aside.is_empty() {
        parts.push(format!("{} set aside by a rebase", i.set_aside.len()));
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
        (&i.set_aside, "~", style::wait(), "not in the snapshot"),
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

impl RemoveWorktree {
    /// What the worktree's line in the sidebar shows of it while it runs
    /// in the background.
    pub(crate) fn sidebar_op(&self, cx: &App) -> WorktreeOp {
        let (state, detail) = match &self.stage {
            Stage::Merging(_) => (
                WorktreeOpState::Merging,
                format!("Merging into {}", self.merging().unwrap_or("its base")),
            ),
            Stage::Checking(_) if self.first_check => (
                WorktreeOpState::Removing,
                "Checking for work that exists only here".into(),
            ),
            Stage::Checking(_) => (WorktreeOpState::Removing, "Checking it again".into()),
            Stage::Review { error: None, .. } if !self.seen => (
                WorktreeOpState::Review,
                "Review it before it is removed".into(),
            ),
            Stage::Removing(id) => (WorktreeOpState::Removing, self.removing_step(*id, cx)),
            Stage::Review { error: None, .. } => (
                WorktreeOpState::Review,
                "It changed: review it before it is removed".into(),
            ),
            Stage::Review { .. } if self.merging().is_some() => {
                (WorktreeOpState::MergeFailed, "Couldn't merge it".into())
            }
            _ => (WorktreeOpState::RemoveFailed, "Couldn't remove it".into()),
        };
        WorktreeOp {
            state,
            detail,
            sheet: true,
            merge: None,
        }
    }
}

impl Render for RemoveWorktree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.background {
            return div().into_any_element();
        }
        let review = match &self.stage {
            Stage::Review { inspection, .. } => Some((
                inspection.impact(self.delete_branch).stops(),
                !removable(inspection),
                is_locked(inspection),
            )),
            _ => None,
        };
        let removing = self.in_progress();
        let merging = self.merging().map(str::to_owned);
        let retry = matches!(self.stage, Stage::Failed(..) | Stage::Unavailable(_));
        let mut buttons = div().flex().gap(style::r(8.)).justify_end().child(
            button(
                "remove-cancel",
                if removing { "Hide details" } else { "Cancel" },
                Look::Quiet,
            )
            .child(kbd("esc", Look::Quiet))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
        );
        if let Some((running, unremovable, locked)) = review {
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
            let blocked = unremovable || !self.stopping.is_empty();
            if !blocked && !self.stoppable().is_empty() {
                buttons = buttons.child(
                    button("remove-stop-and-remove", "Stop and remove", Look::Plain)
                        .child(kbd("⇧↵", Look::Plain))
                        .on_click(cx.listener(|this, _, _, cx| this.stop_and_remove(cx))),
                );
            }
            if locked {
                let busy = self.unlocking.is_some();
                buttons = buttons.child(
                    button(
                        "remove-unlock",
                        if busy { "Unlocking…" } else { "Unlock" },
                        Look::Plain,
                    )
                    .when(!busy, |b| {
                        b.child(kbd("u", Look::Plain))
                            .on_click(cx.listener(|this, _, _, cx| this.unlock(cx)))
                    }),
                );
            } else if unremovable {
                buttons = buttons.child(
                    button("remove-again", "Check again", Look::Plain)
                        .child(kbd("r", Look::Plain))
                        .on_click(cx.listener(|this, _, _, cx| this.check_again(cx))),
                );
            }
            buttons = buttons.child(
                button("remove-confirm", label, Look::Danger)
                    .debug_selector(|| "remove-confirm".to_owned())
                    .child(kbd("↵", Look::Danger))
                    .when(blocked, |b| b.opacity(0.45).cursor_default())
                    .when(!blocked, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.confirm(cx)))
                    }),
            );
        } else if retry {
            if self.failed_hook() {
                buttons = buttons.child(
                    button("remove-anyway", "Remove anyway", Look::Plain)
                        .on_click(cx.listener(|this, _, _, cx| this.retry_hook(true, cx))),
                );
            }
            buttons = buttons.child(
                button(
                    "remove-again",
                    if self.failed_hook() {
                        "Retry"
                    } else {
                        "Check again"
                    },
                    Look::Plain,
                )
                .child(kbd("r", Look::Plain))
                .on_click(cx.listener(|this, _, _, cx| this.check_again(cx))),
            );
        }
        let branch = if self.delete_branch {
            "The branch is deleted too."
        } else {
            "The branch is kept."
        };
        let ignored = match &self.stage {
            // The block below the note names them otherwise.
            Stage::Review { inspection, .. }
                if only_ignored(inspection, self.loses_branch()).is_none() =>
            {
                ignored_clause(&inspection.ignored)
            }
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
        let host_suffix = crate::hosts::HostRegistry::try_global(cx)
            .and_then(|r| r.read(cx).host_suffix(self.hub.read(cx).host()));
        let heading_text = match host_suffix {
            Some(suffix) => format!("{heading} {suffix}"),
            None => heading.to_owned(),
        };
        let done = self.merge.as_ref().and_then(|m| m.done.clone());
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            title(&heading_text, &self.name, cx),
            div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(note(
                    &format!(
                        "{lead} {branch} Its changes and commits are kept for 30 days in \
                         Recently removed{ignored}."
                    ),
                    style::muted(),
                ))
                .when_some(done, |d, done| d.child(note(&done, style::merged())))
                .child(body),
            buttons,
        )
        .debug_selector(|| "remove-sheet".to_owned())
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
        .on_action(cx.listener(|this, _: &ToggleBranch, _, cx| this.toggle_branch(cx)))
        .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| this.open_terminal(cx)))
        .on_action(cx.listener(|this, _: &StopOutside, _, cx| this.stop_outside(cx)))
        .on_action(cx.listener(|this, _: &StopAndRemove, _, cx| this.stop_and_remove(cx)))
        .on_action(cx.listener(|this, _: &Unlock, _, cx| this.unlock(cx)))
        .on_action(cx.listener(|this, _: &CheckAgain, _, cx| this.check_again(cx)))
        .into_any_element()
    }
}

struct Recovery {
    cwd: String,
    last_ms: i64,
}

impl Recovery {
    fn matches(&self, snapshot: &RemovedWorktree) -> bool {
        snapshot.path == self.cwd && snapshot.removed_ms >= self.last_ms
    }
}

/// The project's removed worktrees, newest first, each with Restore.
pub struct RecentlyRemoved {
    hub: Entity<SyncHub>,
    project: ProjectId,
    project_name: String,
    list: List,
    recovery: Option<Recovery>,
    /// The row ↵ restores.
    selected: usize,
    /// The restore running, by snapshot.
    restoring: Option<(ActionId, String)>,
    error: Option<String>,
    /// Of the list, whose children are its rows.
    scroll: ScrollHandle,
    focus: FocusHandle,
}

enum List {
    Loading(FetchId),
    Shown(Removed),
    Failed(String),
}

/// Removed worktrees, those that landed on the base branch folded into one
/// line below the others until the user opens it.
struct Removed {
    rows: Vec<RemovedWorktree>,
    folded: Vec<RemovedWorktree>,
    base: Option<String>,
}

impl Removed {
    fn new(found: impl Iterator<Item = RemovedWorktree>, base: Option<String>) -> Self {
        let (folded, rows) = found.partition(|s| s.landed);
        Self { rows, folded, base }
    }

    /// How many lines can be selected: the rows, and the one for the
    /// folded, which is last.
    fn lines(&self) -> usize {
        self.rows.len() + usize::from(!self.folded.is_empty())
    }

    /// What the line for the folded ones says.
    fn folded_line(&self) -> String {
        let count = match (self.rows.is_empty(), self.folded.len()) {
            (true, n) => plural(n, "removed worktree", "removed worktrees"),
            (false, n) => format!("{n} more"),
        };
        let base = self.base.as_deref().unwrap_or("the base branch");
        format!("{count}, already on {base}")
    }
}

impl EventEmitter<RestoreEvent> for RecentlyRemoved {}

impl Focusable for RecentlyRemoved {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RecentlyRemoved {
    pub fn new(
        project: ProjectId,
        project_name: String,
        hit: Option<&chasm_protocol::HistoryHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        // Looking for one directory's snapshot, the landed ones count too.
        let what = FetchReq::RemovedWorktrees {
            project: project.clone(),
            landed: hit.is_none(),
        };
        let me = cx.weak_entity();
        let req = hub.update(cx, |hub, _| {
            hub.fetch_to(what, me, |this: &mut Self, fetched, cx| {
                if let List::Loading(req) = this.list
                    && fetched.req == req
                {
                    this.list = match &fetched.body {
                        Ok(FetchBody::RemovedWorktrees { snapshots, base }) => {
                            let found = (snapshots.iter())
                                .filter(|s| this.recovery.as_ref().is_none_or(|r| r.matches(s)));
                            List::Shown(Removed::new(found.cloned(), base.clone()))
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
            recovery: hit.map(|h| Recovery {
                cwd: h.cwd.clone().unwrap_or_default(),
                last_ms: h.last_ms,
            }),
            selected: 0,
            restoring: None,
            error: None,
            scroll: ScrollHandle::new(),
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
            && list.lines() > 0
        {
            self.selected = (self.selected.saturating_add_signed(by)).min(list.lines() - 1);
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    fn restore_selected(&mut self, cx: &mut Context<Self>) {
        let List::Shown(list) = &self.list else {
            return;
        };
        match list.rows.get(self.selected) {
            Some(s) => self.restore(s.snapshot.clone(), cx),
            None => self.unfold(cx),
        }
    }

    /// Lists the worktrees that landed below the others, the first of them
    /// selected.
    fn unfold(&mut self, cx: &mut Context<Self>) {
        if let List::Shown(list) = &mut self.list
            && !list.folded.is_empty()
        {
            self.selected = list.rows.len();
            list.rows.append(&mut list.folded);
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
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
            } => cx.emit(RestoreEvent::Restored(WorktreeRef {
                project: self.project.clone(),
                path: path.clone(),
            })),
            ActResult::Done { .. } => cx.emit(RestoreEvent::Dismissed),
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
            List::Failed(e) => inline_error(e).into_any_element(),
            List::Shown(list) if list.lines() == 0 => note(
                if self.recovery.is_some() {
                    "No snapshot matches this directory since the session’s last message."
                } else {
                    "No worktree of this project was removed in the last 30 days."
                },
                style::muted(),
            )
            .into_any_element(),
            List::Shown(list) => {
                let mut rows = div()
                    .id("removed-rows")
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll();
                for (n, s) in list.rows.iter().enumerate() {
                    let name = if self.recovery.is_some() {
                        basename(&s.snapshot).to_owned()
                    } else {
                        basename(&s.path).to_owned()
                    };
                    let detail =
                        removed_detail(&name, s.branch.as_deref(), &removed_ago(s.removed_ms, now));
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
                            .debug_selector(|| format!("removed-row-{n}"))
                            .flex_none()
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
                                            .child(SharedString::from(detail)),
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
                if !list.folded.is_empty() {
                    let n = list.rows.len();
                    rows = rows.child(
                        div()
                            .id("removed-more")
                            .debug_selector(|| "removed-more".to_owned())
                            .flex_none()
                            .px(style::r(11.))
                            .py(style::r(7.))
                            .when(n > 0, |d| d.border_t_1().border_color(style::border()))
                            .when(n == self.selected, |d| d.bg(style::panel2()))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|s| s.text_color(style::text2()))
                            .child(SharedString::from(list.folded_line()))
                            .on_click(cx.listener(|this, _, _, cx| this.unfold(cx))),
                    );
                }
                // The border is outside the scroll area, whose range
                // doesn't count one of its own.
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .child(
                        chasm_ui::scroll_edges::shaded(rows)
                            .tracked_by(&self.scroll)
                            .rounded(style::radius::R7),
                    )
                    .into_any_element()
            }
        };
        sheet_around(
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
                        .items_center()
                        .child(title("Recently removed", "", cx))
                        .child(
                            div()
                                .ty_beside(style::ty::LABEL, crate::sheet::TITLE, cx)
                                .text_color(style::muted())
                                .child(SharedString::from(format!("in {}", self.project_name))),
                        ),
                )
                .child(note(
                    "Restoring brings a worktree back with the changes and commits it had, \
                     as a new worktree.",
                    style::muted(),
                )),
            div().min_h_0().flex().flex_col().px(INSET).child(body),
            div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .when_some(self.error.clone(), |d, e| d.child(inline_error(&e)))
                .child(
                    div().flex().justify_end().child(
                        button("removed-close", "Close", Look::Quiet)
                            .debug_selector(|| "removed-close".to_owned())
                            .child(kbd("esc", Look::Quiet))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(RestoreEvent::Dismissed))),
                    ),
                ),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RestoreEvent::Dismissed)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.restore_selected(cx)))
        .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.select(-1, cx)))
        .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select(1, cx)))
    }
}

/// What a removed worktree's row says under `name`: its branch, unless
/// that is the name again, and when it was removed.
fn removed_detail(name: &str, branch: Option<&str>, ago: &str) -> String {
    match branch {
        Some(branch) if branch == name => format!("Removed {ago}"),
        branch => format!("{} · removed {ago}", branch.unwrap_or("detached")),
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
    use chasm_protocol::RemovalPolicy;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn recovery_requires_the_original_path_and_a_snapshot_after_the_session() {
        let recovery = Recovery {
            cwd: "/acme__worktrees/topic".into(),
            last_ms: 10,
        };
        let mut snapshot = RemovedWorktree {
            path: "/other__worktrees/topic".into(),
            snapshot: "refs/gasm/removed/topic-20261213T143939Z".into(),
            removed_ms: 11,
            branch: Some("topic".into()),
            reason: None,
            pr: None,
            landed: false,
        };
        assert!(!recovery.matches(&snapshot));
        snapshot.path.clone_from(&recovery.cwd);
        assert!(recovery.matches(&snapshot));
        snapshot.removed_ms = 9;
        assert!(!recovery.matches(&snapshot));
    }

    /// The sheet reviewing an inspection of a worktree with two processes
    /// Chasm didn't start, and chasmd ready for actions.
    fn mount(cx: &mut TestAppContext) -> (Entity<RemoveWorktree>, &mut VisualTestContext) {
        mount_with(
            cx,
            inspection(serde_json::json!({
                "path": "/w/a",
                "branch": "a",
                "token": "t1",
                "processes": [
                    {"pid": 11, "start_us": 1, "name": "sleep", "cwd": "/w/a"},
                    {"pid": 12, "start_us": 2, "name": "vite", "cwd": "/w/a/web", "children": 3},
                ],
            })),
        )
    }

    fn mount_with(
        cx: &mut TestAppContext,
        inspection: WorktreeInspection,
    ) -> (Entity<RemoveWorktree>, &mut VisualTestContext) {
        let (sheet, cx) = mount_checking(cx);
        answer(inspection, cx);
        (sheet, cx)
    }

    /// The sheet with its opening check asked and not yet answered.
    fn mount_checking(cx: &mut TestAppContext) -> (Entity<RemoveWorktree>, &mut VisualTestContext) {
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, ServerMsg, SubId, TopicSnapshot};
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/a".into(),
        };
        let (sheet, cx) = cx.add_window_view(|_, cx| {
            RemoveWorktree::new(worktree, "a".into(), HashMap::new(), None, cx)
        });
        // As the shell does: shown when it asks to be.
        cx.update(|window, cx| {
            let view = sheet.clone();
            window
                .subscribe(&sheet, cx, move |_, e: &RemoveEvent, window, cx| {
                    if matches!(e, RemoveEvent::Show) {
                        view.update(cx, |v, cx| v.show(window, cx));
                    }
                })
                .detach();
        });
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let sub = SubId(1);
        let events = vec![
            Event::State(ConnState::Connecting),
            Event::State(ConnState::Negotiating),
            Event::Welcome {
                instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                build_id: "b".into(),
                build_seq: 1,
                projection_epoch: 1,
                phase: DaemonPhase::Ready {},
                store_id: String::new(),
            },
            Event::State(ConnState::Synchronizing),
            Event::Resubscribed { handle, sub },
            Event::Topic {
                handle,
                msg: ServerMsg::Snapshot {
                    sub,
                    seq: 0,
                    body: TopicSnapshot::Index { rows: Vec::new() },
                },
            },
            Event::State(ConnState::Ready),
        ];
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        (sheet, cx)
    }

    fn answer(inspection: WorktreeInspection, cx: &mut VisualTestContext) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let req = hub
                .asked()
                .iter()
                .find_map(|(id, req)| {
                    matches!(req, FetchReq::InspectWorktree { .. }).then_some(*id)
                })
                .unwrap();
            hub.answer(
                req,
                Ok(FetchBody::InspectWorktree {
                    inspection: Box::new(inspection),
                }),
                cx,
            );
        });
        cx.run_until_parked();
    }

    /// Whether the sheet is on screen.
    fn shown(cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("remove-sheet").is_some()
    }

    fn acted(cx: &mut VisualTestContext) -> Vec<(ActionId, Action)> {
        cx.update(|_, cx| SyncHub::global(cx).read(cx).acted().to_vec())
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

    /// The pids each `StopProcesses` sent stops.
    fn stops(acted: &[(ActionId, Action)]) -> Vec<(ActionId, Vec<i32>)> {
        acted
            .iter()
            .filter_map(|(id, a)| match a {
                Action::StopProcesses { processes, .. } => {
                    Some((*id, processes.iter().map(|p| p.pid).collect()))
                }
                _ => None,
            })
            .collect()
    }

    fn removal(acted: &[(ActionId, Action)]) -> Option<(String, RemovalPolicy)> {
        acted.iter().find_map(|(_, a)| match a {
            Action::RemoveWorktree { token, policy, .. } => Some((token.clone(), *policy)),
            _ => None,
        })
    }

    #[gpui::test]
    fn enter_removes_with_outside_processes_left_running(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx);
        // The processes ask for a review first.
        assert!(acted(cx).is_empty());
        assert!(sheet.read_with(cx, |s, _| s.delete_branch));
        cx.simulate_keystrokes("enter");
        assert_eq!(
            removal(&acted(cx)),
            Some((
                "t1".into(),
                RemovalPolicy::Manual {
                    allow_processes: true
                }
            ))
        );
    }

    #[gpui::test]
    fn s_stops_each_listed_process_and_drops_it_once_stopped(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx);
        cx.simulate_keystrokes("s");
        let sent = stops(&acted(cx));
        assert_eq!(
            sent.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>(),
            [vec![11], vec![12]]
        );
        // ↵ waits for the stops.
        cx.simulate_keystrokes("enter");
        assert_eq!(removal(&acted(cx)), None);
        ack(sent[0].0, done(), cx);
        let stopped = sheet.read_with(cx, |s, _| {
            s.stopped.iter().map(|p| p.pid).collect::<Vec<_>>()
        });
        assert_eq!(stopped, [11]);
        assert!(sheet.read_with(cx, |s, _| matches!(s.stage, Stage::Review { .. })));
        // The last one over, the worktree is inspected again.
        ack(sent[1].0, done(), cx);
        assert!(sheet.read_with(cx, |s, _| matches!(s.stage, Stage::Checking(_))));
        assert_eq!(removal(&acted(cx)), None);
    }

    #[gpui::test]
    fn shift_enter_stops_then_removes_as_shown(cx: &mut TestAppContext) {
        let (_, cx) = mount(cx);
        cx.simulate_keystrokes("shift-enter");
        let sent = stops(&acted(cx));
        assert_eq!(sent.len(), 2);
        ack(sent[0].0, done(), cx);
        assert_eq!(removal(&acted(cx)), None);
        ack(sent[1].0, done(), cx);
        assert_eq!(
            removal(&acted(cx)).map(|(token, _)| token),
            Some("t1".into())
        );
    }

    #[gpui::test]
    fn only_a_failed_hook_offers_remove_anyway(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx);
        assert!(!sheet.read_with(cx, |s, _| s.failed_hook()));
        cx.simulate_keystrokes("enter");
        let op = acted(cx).last().unwrap().0;
        ack(
            op,
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(WorktreeFailure {
                    stage: WorktreeStage::Hook,
                    message: "stop".into(),
                    output: String::new(),
                    truncated: false,
                    exit_code: Some(1),
                }),
            },
            cx,
        );
        assert!(sheet.read_with(cx, |s, _| s.failed_hook()));
        sheet.update(cx, |s, cx| s.retry_hook(true, cx));
        assert_eq!(
            acted(cx).last().unwrap().1,
            Action::RemoveAnyway { op, attempt: op }
        );
    }

    #[gpui::test]
    fn a_failed_stop_keeps_the_worktree(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx);
        cx.simulate_keystrokes("shift-enter");
        let sent = stops(&acted(cx));
        let refused = ActResult::Rejected {
            reason: Rejection::Unsupported {},
        };
        ack(sent[0].0, refused, cx);
        ack(sent[1].0, done(), cx);
        assert_eq!(removal(&acted(cx)), None);
        assert_eq!(sheet.read_with(cx, |s, _| s.stop_errors.len()), 1);
    }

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

    #[gpui::test]
    fn clean_worktree_with_an_idle_agent_goes_with_its_branch(cx: &mut TestAppContext) {
        let clean = inspection(serde_json::json!({
            "agents": [{"session":"00000000000000000000000001", "state":{"Idle":{}}}],
            "holds": [{"RecentActivity":{"at_ms": 1}}]
        }));
        let (_sheet, cx) = mount_with(cx, clean);
        assert!(matches!(acted(cx).as_slice(), [(_, Action::RemoveWorktree {
            token, delete_branch: true, policy: RemovalPolicy::Manual { allow_processes: false }, ..
        })] if token == "t"));
    }

    #[gpui::test]
    fn a_clean_worktree_is_removed_without_the_sheet_showing(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_checking(cx);
        assert!(!shown(cx));
        answer(inspection(serde_json::json!({})), cx);
        assert!(removal(&acted(cx)).is_some());
        assert!(!shown(cx));
        assert!(sheet.read_with(cx, |s, _| s.background && !s.seen));
    }

    /// The hold goes by the setting alone, so a list without `target`
    /// still holds it; an `.env` file is in the impact too.
    #[gpui::test]
    fn an_ignored_files_hold_alone_shows_no_sheet(cx: &mut TestAppContext) {
        let (_, cx) = mount_checking(cx);
        let build = serde_json::json!({
            "ignored": ["target/"],
            "holds": [{"IgnoredFiles": {"paths": ["target/"]}}],
        });
        answer(inspection(build), cx);
        assert!(removal(&acted(cx)).is_some());
        assert!(!shown(cx));
    }

    #[gpui::test]
    fn an_env_file_shows_the_sheet_and_keeps_the_branch(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_checking(cx);
        let env = serde_json::json!({
            "ignored": [".env"],
            "holds": [{"IgnoredFiles": {"paths": [".env"]}}],
        });
        answer(inspection(env), cx);
        assert!(shown(cx));
        assert!(acted(cx).is_empty());
        assert!(!sheet.read_with(cx, |s, _| s.delete_branch));
    }

    #[test]
    fn ignored_files_are_the_loss_only_when_nothing_else_is() {
        let said = |extra| only_ignored(&inspection(extra), false);
        assert_eq!(
            said(serde_json::json!({"ignored": ["logs/", "target/"]})).as_deref(),
            Some("logs/")
        );
        assert_eq!(
            said(serde_json::json!({"ignored": ["logs/", ".env"]})).as_deref(),
            Some(".env and 1 more")
        );
        assert_eq!(said(serde_json::json!({"ignored": ["target/"]})), None);
        for other in ["untracked", "conflicted"] {
            let i = serde_json::json!({"ignored": ["logs/"], other: ["a"]});
            assert_eq!(said(i), None, "{other}");
        }
    }

    #[gpui::test]
    fn a_worktree_needing_review_shows_the_sheet_at_once(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_checking(cx);
        assert!(!shown(cx));
        answer(inspection(serde_json::json!({"unpushed_count": 1})), cx);
        assert!(shown(cx));
        assert!(acted(cx).is_empty());
        // Its commits are nowhere else.
        assert!(!sheet.read_with(cx, |s, _| s.delete_branch));
    }

    #[gpui::test]
    fn a_slow_check_stays_out_of_sight_and_leaves_the_keys(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_checking(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        assert!(!shown(cx));
        let focused = cx.update(|window, cx| sheet.read(cx).focus.is_focused(window));
        assert!(!focused);
        let op = cx.update(|_, cx| sheet.read(cx).sidebar_op(cx));
        assert_eq!(op.state, WorktreeOpState::Removing);
        assert!(sheet.read_with(cx, |s, _| s.opening()));
    }

    #[gpui::test]
    fn changes_a_rebase_set_aside_require_review(cx: &mut TestAppContext) {
        let aside = inspection(serde_json::json!({"set_aside": ["notes.txt"]}));
        let (_sheet, cx) = mount_with(cx, aside);
        assert!(shown(cx));
        assert!(acted(cx).is_empty());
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
            clear_after_merge(was, before, now, after, true)
        }
        assert!(clear(&clean, &clean, &[], &[]));
        // What the user was shown running may still run, not anything new.
        assert!(clear(&clean, &clean, &[row("npm")], &[row("npm")]));
        assert!(!clear(&clean, &clean, &[row("npm")], &[row("cargo")]));
        // Work only here: untracked files, or commits the merge didn't take.
        let untracked = inspection(serde_json::json!({"untracked": ["notes.txt"]}));
        assert!(!clear(&clean, &untracked, &[], &[]));
        let aside = inspection(serde_json::json!({"set_aside": ["notes.txt"]}));
        assert!(!clear(&clean, &aside, &[], &[]));
        let unmerged = inspection(serde_json::json!({"unpushed_count": 2}));
        assert!(!clear(&clean, &unmerged, &[], &[]));
        // Conflicts or dirty submodules: no token to remove it with.
        let untokened = inspection(serde_json::json!({"token": null}));
        assert!(!clear(&clean, &untokened, &[], &[]));
        // Processes Chasm didn't start: those shown keep running, not any
        // new one.
        let process =
            |pid: u32| serde_json::json!({"pid": pid, "start_us": 1, "name": "vite", "cwd": "/w"});
        let one = inspection(serde_json::json!({"processes": [process(7)]}));
        let other = inspection(serde_json::json!({"processes": [process(8)]}));
        assert!(clear(&one, &one, &[], &[]));
        assert!(!clear(&one, &other, &[], &[]));
        assert!(!clear(&clean, &one, &[], &[]));
    }

    #[test]
    fn a_removed_row_names_its_branch_only_when_it_differs() {
        let detail = |branch| removed_detail("topic", branch, "4h ago");
        assert_eq!(detail(Some("topic")), "Removed 4h ago");
        assert_eq!(detail(Some("fix/topic")), "fix/topic · removed 4h ago");
        assert_eq!(detail(None), "detached · removed 4h ago");
    }

    /// Recently removed listing `n` worktrees and `landed` more that landed
    /// on main, in a window `height` high.
    fn mount_removed(
        n: usize,
        landed: usize,
        height: f32,
        cx: &mut TestAppContext,
    ) -> (Entity<RecentlyRemoved>, &mut VisualTestContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        let (sheet, cx) = cx.add_window_view(|window, cx| {
            RecentlyRemoved::new(ProjectId("p".into()), "acme".into(), None, window, cx)
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(height)));
        sheet.update(cx, |sheet, cx| {
            let found = (0..n + landed).map(|i| RemovedWorktree {
                path: format!("/w/topic-{i}"),
                snapshot: format!("refs/chasm/removed/topic-{i}"),
                removed_ms: 1,
                branch: Some(format!("topic-{i}")),
                reason: None,
                pr: None,
                landed: i < landed,
            });
            sheet.list = List::Shown(Removed::new(found, Some("main".into())));
            cx.notify();
        });
        cx.run_until_parked();
        (sheet, cx)
    }

    fn bounds(id: &'static str, cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds(id).unwrap()
    }

    fn within(inner: gpui::Bounds<gpui::Pixels>, outer: gpui::Bounds<gpui::Pixels>) -> bool {
        inner.top() >= outer.top() && inner.bottom() <= outer.bottom()
    }

    #[gpui::test]
    fn a_long_removed_list_scrolls_between_its_title_and_close(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_removed(40, 0, 440., cx);
        let window = gpui::Bounds {
            origin: gpui::Point::default(),
            size: gpui::size(gpui::px(900.), gpui::px(440.)),
        };
        let list = |cx: &mut VisualTestContext| {
            bounds("sheet-panel", cx);
            sheet.read_with(cx, |sheet, _| sheet.scroll.bounds())
        };
        let panel = bounds("sheet-panel", cx);
        let close = bounds("removed-close", cx);
        assert!(within(panel, window), "{panel:?}");
        assert!(within(close, panel), "{close:?} in {panel:?}");
        assert!(list(cx).bottom() <= close.top());
        assert!(!within(bounds("removed-row-39", cx), list(cx)));

        for _ in 0..39 {
            cx.simulate_keystrokes("down");
        }
        let (row, shown) = (bounds("removed-row-39", cx), list(cx));
        assert!(within(row, shown), "{row:?} in {shown:?}");
        assert_eq!(bounds("removed-close", cx), close);

        // An error takes its room from the list.
        sheet.update(cx, |sheet, cx| {
            sheet.error = Some("Not restored: its branch is checked out elsewhere".into());
            cx.notify();
        });
        assert_eq!(bounds("removed-close", cx), close);
        assert!(list(cx).bottom() < shown.bottom());

        for _ in 0..39 {
            cx.simulate_keystrokes("up");
        }
        let (row, shown) = (bounds("removed-row-0", cx), list(cx));
        assert!(within(row, shown), "{row:?} in {shown:?}");
    }

    #[gpui::test]
    fn a_short_removed_list_is_as_high_as_its_rows(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_removed(2, 0, 900., cx);
        let last = bounds("removed-row-1", cx);
        let list = sheet.read_with(cx, |sheet, _| sheet.scroll.bounds());
        assert!(within(last, list));
        assert!(list.bottom() - last.bottom() <= gpui::px(1.));
        assert!(bounds("sheet-panel", cx).size.height < gpui::px(300.));
    }

    #[gpui::test]
    fn landed_worktrees_are_one_line_until_it_is_chosen(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_removed(2, 3, 900., cx);
        let list = |cx: &mut VisualTestContext| {
            sheet.read_with(cx, |sheet, _| match &sheet.list {
                List::Shown(list) => (list.rows.len(), list.folded.len(), list.folded_line()),
                _ => panic!("not shown"),
            })
        };
        assert_eq!(list(cx), (2, 3, "3 more, already on main".into()));
        assert!(bounds("removed-more", cx).top() >= bounds("removed-row-1", cx).bottom());
        // Past the last row is the line; ↵ there restores nothing.
        cx.simulate_keystrokes("down down down enter");
        assert_eq!(list(cx).0, 5);
        assert_eq!(sheet.read_with(cx, |sheet, _| sheet.selected), 2);
        assert!(acted(cx).is_empty());
        bounds("removed-row-4", cx);
        assert!(cx.debug_bounds("removed-more").is_none());
    }

    #[gpui::test]
    fn unfolding_a_long_list_brings_the_first_landed_row_into_view(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_removed(20, 20, 440., cx);
        for _ in 0..20 {
            cx.simulate_keystrokes("down");
        }
        cx.simulate_keystrokes("enter");
        let row = bounds("removed-row-20", cx);
        let list = sheet.read_with(cx, |sheet, _| sheet.scroll.bounds());
        assert!(within(row, list), "{row:?} in {list:?}");
    }

    #[gpui::test]
    fn with_every_worktree_landed_the_line_is_all_there_is(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_removed(0, 3, 900., cx);
        sheet.read_with(cx, |sheet, _| {
            let List::Shown(list) = &sheet.list else {
                panic!("not shown")
            };
            assert_eq!(list.folded_line(), "3 removed worktrees, already on main");
        });
        let more = bounds("removed-more", cx).center();
        cx.simulate_click(more, gpui::Modifiers::default());
        bounds("removed-row-2", cx);
        assert!(cx.debug_bounds("removed-more").is_none());
    }

    #[gpui::test]
    fn a_long_review_keeps_its_buttons_in_view(cx: &mut TestAppContext) {
        let paths = |kind: &str| (0..9).map(|i| format!("{kind}{i}.rs")).collect::<Vec<_>>();
        let (_, cx) = mount_with(
            cx,
            inspection(serde_json::json!({
                "path": "/w/a",
                "branch": "a",
                "token": "t1",
                "changed": paths("c"),
                "untracked": paths("u"),
                "processes": [
                    {"pid": 11, "start_us": 1, "name": "sleep", "cwd": "/w/a"},
                ],
            })),
        );
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(440.)));
        let panel = bounds("sheet-panel", cx);
        let confirm = bounds("remove-confirm", cx);
        assert!(within(confirm, panel), "{confirm:?} in {panel:?}");
        assert!(panel.bottom() <= gpui::px(440.));
    }
}
