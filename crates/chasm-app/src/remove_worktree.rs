//! The sheet that removes a worktree: it shows what exists only there and
//! what runs there, chasmd's inspection, before the user confirms, and the
//! sheet listing a project's removed worktrees to restore one.

use std::collections::HashMap;

use chasm_client::View;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchError, FetchId, FetchReq, Key, ProcessStart,
    ProjectId, Rejection, RemovedBranch, RemovedWorktree, Row, Topic, WorktreeAgentState,
    WorktreeFailure, WorktreeInspection, WorktreeOpRow, WorktreeProcess, WorktreeRef,
    WorktreeStage,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Window, actions, div, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::icons::{Icon, icon};
use crate::new_worktree::modal_shadow;
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, Lease, SyncHub};

/// Paths of each kind the loss list shows before summing up the rest.
const PATHS_SHOWN: usize = 6;

actions!(remove_worktree, [Dismiss]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some("RemoveSheet"))]);
}

/// What a sheet asks of the shell.
pub enum RemoveEvent {
    Dismissed,
    /// The worktree was removed.
    /// `kept` says why what was asked to go along with it stayed.
    Removed {
        name: String,
        kept: Option<String>,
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
    focus: FocusHandle,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.subscribe(&hub, |this: &mut Self, _, fetched: &Fetched, cx| {
            this.fetched(fetched, cx)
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
            delete_branch: false,
            allow_processes: false,
            stopping: Vec::new(),
            stop_errors: Vec::new(),
            unlocking: None,
            unlock_error: None,
            stage: Stage::Unavailable(String::new()),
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
        self.stage = Stage::Checking(self.hub.update(cx, |hub, _| hub.fetch(what)));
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
        cx.notify();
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
        cx.emit(RemoveEvent::Dismissed);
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
    fn running(&self, inspection: &WorktreeInspection) -> Vec<(String, String)> {
        let agent = |id: &SessionId| {
            self.titles
                .get(id)
                .cloned()
                .unwrap_or_else(|| "agent".into())
        };
        let mut rows = Vec::new();
        for a in &inspection.agents {
            let mut what = match a.state {
                WorktreeAgentState::Working {} => vec!["agent, mid-turn".to_owned()],
                WorktreeAgentState::Waiting {} => vec!["agent, waiting for you".to_owned()],
                WorktreeAgentState::Idle {} if a.queued > 0 => vec!["agent".to_owned()],
                WorktreeAgentState::Idle {} => Vec::new(),
            };
            if a.queued > 0 {
                let queued = plural(a.queued as usize, "queued prompt", "queued prompts");
                what.push(format!("{queued} dropped"));
            }
            if !what.is_empty() {
                rows.push((agent(&a.session), what.join(" · ")));
            }
            for task in &a.tasks {
                rows.push((task.clone(), "started by an agent".into()));
            }
        }
        for t in &inspection.terminals {
            if !t.running.is_empty() {
                rows.push((t.running.join(", "), "in a shell".into()));
            }
        }
        rows
    }

    fn body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let col = || div().flex().flex_col().gap(style::r(10.));
        match &self.stage {
            Stage::Checking(_) => checking("Checking for work that exists only here…", cx),
            Stage::Removing(id) => {
                let step = self.op_row(*id, cx).map_or_else(
                    || "Removing…".to_owned(),
                    |row| match row.steps.get(row.step as usize) {
                        Some(label) => {
                            format!("Step {} of {}: {label}", row.step + 1, row.steps.len())
                        }
                        None => "Finishing…".to_owned(),
                    },
                );
                checking(&step, cx)
            }
            Stage::Unavailable(message) => note(message, style::fail()).into_any_element(),
            Stage::Failed(_, failure) => {
                let what = match failure.stage {
                    WorktreeStage::Settle => "Its agents and terminals didn't stop",
                    WorktreeStage::Hook | WorktreeStage::Timeout => "A pre-remove hook failed",
                    WorktreeStage::Stopped => "The removal was stopped",
                    WorktreeStage::Interrupted => "chasmd stopped during the removal",
                    WorktreeStage::Snapshot => "Keeping a snapshot of it failed",
                    _ => "Removing the worktree failed",
                };
                col()
                    .child(note(what, style::fail()))
                    .child(note(&failure.message, style::text2()))
                    .when(!failure.output.trim().is_empty(), |d| {
                        d.child(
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
                    })
                    .into_any_element()
            }
            Stage::Review {
                inspection,
                changed,
                error,
            } => {
                let running = self.running(inspection);
                let mut c = col();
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
                    let changed =
                        match inspection.changed.is_empty() && inspection.untracked.is_empty() {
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
                if let Some(merge) = inspection.merge.as_ref().filter(|m| m.merged_differs())
                    && let Some(pr) = &merge.pr
                {
                    c = c.child(note(
                        &format!("HEAD differs from merged PR #{}.", pr.number),
                        style::wait(),
                    ));
                }
                // "Nothing to lose" isn't said of a checkout with conflicts.
                if inspection.conflicted.is_empty() || risky(inspection, self.delete_branch) {
                    c = c.child(loss(inspection, self.delete_branch));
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
                                let stop = small_action(("remove-stop", ix), "Stop")
                                    .invisible()
                                    .group_hover(group.clone(), |s| s.visible())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.stop(target.clone(), cx)
                                    }));
                                (process_detail(p, rel), Some(stop))
                            };
                            line("▶", style::ask(), p.name.clone(), detail)
                                .group(group)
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
                        (false, _) => {
                            Some(small_action(("remove-stop-all", 0), "Stopping…").cursor_default())
                        }
                        (true, false) => Some(
                            small_action(
                                ("remove-stop-all", 0),
                                if targets.len() == 1 {
                                    "Stop it"
                                } else {
                                    "Stop these"
                                },
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.stop(targets.clone(), cx)),
                            ),
                        ),
                        (true, true) => None,
                    };
                    c = c.child(block_with(
                        Icon::Warn,
                        "Not started by chasm: these keep running".into(),
                        style::ask(),
                        rows,
                        all.map(IntoElement::into_any_element),
                    ));
                    for e in &self.stop_errors {
                        c = c.child(note(e, style::fail()));
                    }
                    c = c.child(
                        checkbox(
                            "remove-allow",
                            "Remove it with these still running",
                            self.allow_processes,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.allow_processes = !this.allow_processes;
                            cx.notify();
                        })),
                    );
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
                            self.delete_branch,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.delete_branch = !this.delete_branch;
                            cx.notify();
                        })),
                    )
                })
                .when_some(error.clone(), |c, e| c.child(note(&e, style::fail())))
                .into_any_element()
            }
        }
    }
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

/// Whether removing it, and with `delete_branch` its branch, loses
/// something only it has.
fn risky(i: &WorktreeInspection, delete_branch: bool) -> bool {
    !i.changed.is_empty()
        || !i.untracked.is_empty()
        || !i.ignored.is_empty()
        || i.commits_lost(delete_branch) > 0
}

/// What exists only in the worktree, or that nothing does.
fn loss(i: &WorktreeInspection, delete_branch: bool) -> gpui::AnyElement {
    let commits = i.commits_lost(delete_branch);
    if !risky(i, delete_branch) {
        return block(
            Icon::Check,
            format!(
                "Nothing to lose: no local changes, and {}.",
                i.commits_kept()
            ),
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
    if !i.ignored.is_empty() {
        parts.push(plural(i.ignored.len(), "ignored file", "ignored files"));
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
        (&i.ignored, "!", style::ask(), "ignored, only here"),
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
    let mut el = block(Icon::Warn, parts.join(" · "), style::wait(), rows);
    if !i.ignored.is_empty() {
        el = div()
            .flex()
            .flex_col()
            .gap(style::r(6.))
            .child(el)
            .child(note(
                "Ignored files aren't kept: restoring it brings back its commits, uncommitted changes and untracked files only.",
                style::faint(),
            ))
            .into_any_element();
    }
    el
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(crate) fn checking(what: &str, cx: &gpui::App) -> gpui::AnyElement {
    div()
        .h(style::r(36.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run()),
            style::ty::LABEL,
            cx,
        ))
        .child(SharedString::from(what.to_owned()))
        .into_any_element()
}

pub(crate) fn note(text: &str, color: gpui::Rgba) -> gpui::Div {
    div()
        .ty(style::ty::LABEL)
        .text_color(color)
        .child(SharedString::from(text.to_owned()))
}

/// A bordered list under a tinted heading.
pub(crate) fn block(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
) -> gpui::AnyElement {
    block_with(glyph, heading, color, rows, None)
}

/// A [`block`] with `action` at the right of its heading.
fn block_with(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
    action: Option<gpui::AnyElement>,
) -> gpui::AnyElement {
    let ok = matches!(glyph, Icon::Check);
    div()
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::border())
        .overflow_hidden()
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .px(style::r(11.))
                .py(style::r(8.))
                .bg(if ok {
                    style::panel2()
                } else {
                    style::mix(color, 0.08, style::panel())
                })
                .text_color(color)
                .child(icon(glyph, style::icon::I13).text_color(if ok {
                    style::run()
                } else {
                    color
                }))
                .child(div().flex_1().child(SharedString::from(heading)))
                .children(action),
        )
        .children(rows)
        .into_any_element()
}

/// A small text button, as a block's heading or row has.
fn small_action(id: (&'static str, usize), label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(style::r(6.))
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::text2())
        .cursor_pointer()
        .hover(|s| s.bg(style::panel2()).text_color(style::text()))
        .child(label)
}

/// A row of a [`block`]: a one-character kind, what, and a note on the
/// right.
pub(crate) fn line(key: &str, color: gpui::Rgba, what: String, detail: String) -> gpui::Div {
    div()
        .h(style::r(27.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .px(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .child(
            div()
                .w(style::r(12.))
                .flex_none()
                .text_center()
                .font_weight(FontWeight::SEMIBOLD)
                .ty(style::ty::CAPTION.mono())
                .text_color(color)
                .child(SharedString::from(key.to_owned())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::text2())
                .child(SharedString::from(what)),
        )
        .child(
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
}

pub(crate) fn checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(style::r(8.))
        .cursor_pointer()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()))
        .child(
            div()
                .size(style::r(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .border_1()
                .map(|b| {
                    if checked {
                        b.border_color(style::accent()).bg(style::accent()).child(
                            icon(Icon::Check, style::icon::I10).text_color(style::on_accent()),
                        )
                    } else {
                        b.border_color(style::edge()).bg(style::bg())
                    }
                }),
        )
        .child(label)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Look {
    Quiet,
    Plain,
    Danger,
}

pub(crate) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    look: Look,
) -> gpui::Stateful<gpui::Div> {
    let (bg, border, fg) = match look {
        Look::Quiet => (style::panel(), style::panel(), style::muted()),
        Look::Plain => (style::panel2(), style::edge(), style::text()),
        Look::Danger => (style::fail(), style::fail(), style::bg()),
    };
    div()
        .id(id)
        .h(style::r(26.))
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .ty(style::ty::LABEL)
        .font_weight(if look == Look::Danger {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .child(label.into())
}

/// The scrim and centered panel of a sheet.
pub(crate) fn sheet(
    key_context: &'static str,
    focus: &FocusHandle,
    window: &Window,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("remove-backdrop")
        .key_context(key_context)
        .track_focus(focus)
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(window.viewport_size().height * 0.13)
        .bg(style::modal_scrim())
        .child(
            div()
                .id("remove-panel")
                .w(style::r(520.))
                .max_w(window.viewport_size().width - px(48.))
                .max_h(window.viewport_size().height * 0.8)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .px(style::r(18.))
                .py(style::r(16.))
                .rounded(style::radius::R12)
                .border_1()
                .border_color(style::edge())
                .bg(style::panel())
                .shadow(modal_shadow())
                .child(content),
        )
}

pub(crate) fn title(prefix: &str, name: &str) -> gpui::Div {
    div()
        .flex()
        .items_baseline()
        .gap(style::r(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .ty(style::ty::BODY)
        .text_color(style::strong())
        .child(SharedString::from(prefix.to_owned()))
        .when(!name.is_empty(), |d| {
            d.child(
                div()
                    .ty(style::ty::UI.mono())
                    .child(SharedString::from(format!("{name}?"))),
            )
        })
}

impl Render for RemoveWorktree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = match &self.stage {
            Stage::Review { inspection, .. } => Some((
                risky(inspection, self.delete_branch),
                self.running(inspection).len(),
                !inspection.processes.is_empty(),
                (inspection.locked.is_some() && !inspection.unlocks())
                    || inspection.token.is_none(),
                inspection.locked.is_some() && !inspection.unlocks(),
            )),
            _ => None,
        };
        let removing = matches!(self.stage, Stage::Removing(_));
        let retry = matches!(self.stage, Stage::Failed(..) | Stage::Unavailable(_));
        let mut buttons = div().flex().gap(style::r(8.)).justify_end().child(
            button(
                "remove-cancel",
                if removing { "Close" } else { "Cancel" },
                Look::Quiet,
            )
            .child(
                div()
                    .ty(style::ty::MICRO)
                    .text_color(style::faint())
                    .child("esc"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
        );
        if let Some((risky, running, outside, unremovable, locked)) = review {
            if risky || outside || unremovable {
                buttons = buttons.child(
                    button("remove-terminal", "", Look::Plain)
                        .child(icon(Icon::Terminal, style::icon::I13).text_color(style::muted()))
                        .child("Open terminal")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.emit(RemoveEvent::OpenTerminal(this.worktree.clone()))
                        })),
                );
            }
            let label = if running > 0 {
                format!("Stop {running} and remove")
            } else if risky {
                "Remove anyway".into()
            } else {
                "Remove".into()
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
        let body = self.body(cx);
        sheet(
            "RemoveSheet",
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(title("Remove worktree", &self.name))
                .child(note(
                    &format!(
                        "The worktree directory is deleted. {branch} Its changes and \
                         commits are kept for 30 days in Recently removed."
                    ),
                    style::muted(),
                ))
                .child(body)
                .child(buttons),
        )
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
    }
}

/// The project's removed worktrees, newest first, each with Restore.
pub struct RecentlyRemoved {
    hub: Entity<SyncHub>,
    project: ProjectId,
    project_name: String,
    list: List,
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
        cx.subscribe(&hub, |this: &mut Self, _, fetched: &Fetched, cx| {
            if let List::Loading(req) = this.list
                && fetched.req == req
            {
                this.list = match &fetched.body {
                    Ok(FetchBody::RemovedWorktrees { snapshots }) => List::Shown(snapshots.clone()),
                    Ok(_) => List::Failed("chasmd answered something else.".into()),
                    Err(e) => List::Failed(fetch_error(e)),
                };
                cx.notify();
            }
        })
        .detach();
        let what = FetchReq::RemovedWorktrees {
            project: project.clone(),
        };
        let req = hub.update(cx, |hub, _| hub.fetch(what));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            hub,
            project,
            project_name,
            list: List::Loading(req),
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
                    let name = s.path.rsplit('/').next().unwrap_or(&s.path).to_owned();
                    let branch = s.branch.clone().unwrap_or_else(|| "detached".into());
                    let busy = self
                        .restoring
                        .as_ref()
                        .is_some_and(|(_, r)| *r == s.snapshot);
                    let snapshot = s.snapshot.clone();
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
                                                ago(now - s.removed_ms)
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
                                .when(self.restoring.is_some(), |b| {
                                    b.opacity(0.6).cursor_default()
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.restore(snapshot.clone(), cx),
                                )),
                            ),
                    );
                }
                rows.into_any_element()
            }
        };
        sheet(
            "RemoveSheet",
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
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(RemoveEvent::Dismissed))),
                    ),
                ),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RemoveEvent::Dismissed)))
    }
}

pub(crate) fn fetch_error(e: &FetchError) -> String {
    match e {
        FetchError::NotFound {} => "it isn't there any more".into(),
        FetchError::Superseded {} => "another request replaced it".into(),
        FetchError::Internal { message } => message.clone(),
    }
}

/// `ms` as a rough age.
fn ago(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inspection(branch: Option<&str>, unpushed_count: u64) -> WorktreeInspection {
        serde_json::from_value(serde_json::json!({
            "path": "/w",
            "branch": branch,
            "unpushed_count": unpushed_count,
            "upstream": {"None": {}},
            "token": "t",
        }))
        .unwrap()
    }

    #[test]
    fn commits_only_its_branch_keeps_are_at_risk_only_when_it_is_deleted() {
        let kept = inspection(Some("polish"), 3);
        assert!(!risky(&kept, false), "the branch keeps them");
        assert!(risky(&kept, true));
        let none = inspection(Some("polish"), 0);
        assert!(!risky(&none, true));
        let detached = inspection(None, 1);
        assert!(risky(&detached, false), "no branch keeps them");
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
