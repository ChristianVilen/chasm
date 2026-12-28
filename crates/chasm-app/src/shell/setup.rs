//! The setup of a new worktree, in the headers its tab has anyway: the
//! step running and how far it is, or the one it stopped at, with what to do
//! about it, over a thin line along the header's bottom edge. Nothing is
//! laid out for it alone, so nothing moves when it starts or ends.
//!
//! One header of a tab says it: its session's, else the first. What the user
//! should know of how the worktree was made shows there too, until
//! dismissed. The steps and the running one's output open over the pane.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::Duration;

use chasm_model::{ActionId, SessionId};
use chasm_protocol::layout::Binding;
use chasm_protocol::{
    ActResult, Action, Rejection, SetupStage, WorktreeOpKind, WorktreeOpRow, WorktreeOpState,
    WorktreeRef, WorktreeStage,
};
use gpui::{
    AnyElement, App, Context, Div, Rgba, SharedString, Stateful, Task, div, prelude::*, relative,
};

use super::Shell;
use super::split::At;
use crate::chat::ui::{self, Tone};
use crate::fmt::{capitalised, thousands};
use crate::hosts::HostRegistry;
use crate::icons::{Icon, icon, status_icon};
use crate::sidebar;
use crate::sidebar::model::still_to_move;
use crate::style;
use crate::style::Typed as _;
use crate::workspace::Selection;

/// Lines of output the panel shows.
const LINES: usize = 10;

/// A step that ends within this long shows no numbers.
const BRIEF_MS: i64 = 500;

/// How long a remote may take to answer before that is said.
const SLOW_MS: i64 = 5_000;

/// What the window keeps of setups besides their rows.
#[derive(Default)]
pub(super) struct Setups {
    /// The worktree whose steps, or warning, are open.
    open: Option<WorktreeRef>,
    /// The pointer is on what opens them, whose press toggles them.
    toggle_hovered: bool,
    acted: Option<Acted>,
    /// What the user should know of worktrees, until dismissed.
    warnings: HashMap<WorktreeRef, SharedString>,
    /// Where the user was when they asked for a create, to go back to if
    /// they stop it.
    from: HashMap<ActionId, From>,
    /// Redraws once a running step has taken long enough to say more.
    wake: Option<(i64, Task<()>)>,
}

/// Where a create was asked for.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct From {
    pub worktree: Option<WorktreeRef>,
    pub shows: Option<Selection>,
}

/// The last action on a setup, and why chasmd refused it.
struct Acted {
    id: ActionId,
    /// The setup it acted on, and its state then.
    op: ActionId,
    state: WorktreeOpState,
    why: Option<String>,
}

/// A main area narrower than this has no room for a chat header's own
/// buttons beside those of a setup that stopped.
pub(super) const ROOMY: f32 = 460.;

/// What a header shows of a worktree's setup.
pub(super) struct Head {
    /// The step, with its glyph, which opens the panel.
    pub status: Option<AnyElement>,
    /// How far it is and what to do about it, at the header's end.
    pub end: AnyElement,
    /// Over the header, which is `relative`: the line along its bottom
    /// edge, and the open panel under it.
    pub over: Vec<AnyElement>,
    /// `end` holds the buttons of a setup that waits for the user, which
    /// take the room of those that open more panes.
    pub terse: bool,
}

impl Head {
    /// A bar of its own, over the top of a page without a header.
    pub fn bar(self) -> Div {
        let bar = div()
            .h(style::height::H32)
            .px(style::space::S12)
            .flex()
            .items_center()
            .justify_between()
            .gap(style::space::S10)
            .overflow_hidden()
            .whitespace_nowrap()
            .child(div().min_w_0().children(self.status))
            .child(self.end);
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .child(bar)
            .children(self.over)
    }
}

/// What a move goes to: the branch, or the directory without one.
pub(crate) fn moves_to(row: &WorktreeOpRow) -> String {
    (row.branch.clone()).unwrap_or_else(|| crate::paths::basename(&row.path).to_owned())
}

/// Whether `row` is a move to a worktree that is there which only just
/// began: most end before there is anything to say of them.
fn brief_move(row: &WorktreeOpRow) -> bool {
    still_to_move(row)
        && row.state == WorktreeOpState::Running {}
        && row.stage == Some(SetupStage::Move {})
        && sidebar::now_ms() - row.step_started_ms < BRIEF_MS
}

/// The step `row` is at, or stopped at, in words, with its glyph.
fn status(row: &WorktreeOpRow) -> (Icon, Rgba, String, Rgba) {
    let step = || {
        row.steps
            .get(row.step as usize)
            .cloned()
            .unwrap_or_default()
    };
    match &row.state {
        WorktreeOpState::Running {} => {
            let text = match &row.stage {
                Some(SetupStage::Fetch { remote }) if remote.is_empty() => "Fetching".into(),
                Some(SetupStage::Fetch { remote }) => format!("Fetching from {remote}"),
                Some(SetupStage::Checkout {}) => "Checking out files".into(),
                Some(SetupStage::Hook {}) => format!("Running {}", step()),
                Some(SetupStage::Move {}) => "Moving the session".into(),
                Some(SetupStage::Setup {}) => step(),
                None => "Setting up".into(),
            };
            let (glyph, tone) = (Icon::StatusRunning, style::working());
            (glyph, tone, text, style::working_text())
        }
        WorktreeOpState::Waiting {} => (
            Icon::StatusRunning,
            style::soft(),
            "Moves when this turn ends".into(),
            style::soft(),
        ),
        WorktreeOpState::Stopping {} => (
            Icon::StatusRunning,
            style::soft(),
            "Stopping…".into(),
            style::soft(),
        ),
        WorktreeOpState::Interrupted {} => (
            Icon::StatusStopped,
            style::wait(),
            if still_to_move(row) {
                "Move interrupted".into()
            } else {
                "Setup interrupted".into()
            },
            style::wait(),
        ),
        WorktreeOpState::Failed { failure } if failure.stage == WorktreeStage::Stopped => (
            Icon::StatusStopped,
            style::wait(),
            if still_to_move(row) {
                "Move stopped".into()
            } else {
                "Setup stopped".into()
            },
            style::wait(),
        ),
        WorktreeOpState::Failed { .. } if still_to_move(row) => {
            let verb = match row.kind {
                WorktreeOpKind::Move => "move to",
                _ => "create",
            };
            let text = format!("Couldn't {verb} {}", moves_to(row));
            (Icon::StatusFailed, style::fail(), text, style::fail())
        }
        WorktreeOpState::Failed { .. } => {
            let text = match &row.stage {
                Some(SetupStage::Fetch { remote }) if remote.is_empty() => "Couldn't fetch".into(),
                Some(SetupStage::Fetch { remote }) => format!("Couldn't fetch from {remote}"),
                Some(SetupStage::Checkout {}) => "Couldn't check out the files".into(),
                Some(_) => format!("{} failed", step()),
                None => "Setup failed".into(),
            };
            (Icon::StatusFailed, style::fail(), text, style::fail())
        }
    }
}

/// How far the step `row` is at is, in its own numbers, or why it failed.
fn detail(row: &WorktreeOpRow, now_ms: i64) -> String {
    match &row.state {
        WorktreeOpState::Running {} => {}
        WorktreeOpState::Failed { failure }
            if failure.stage == WorktreeStage::Create || still_to_move(row) =>
        {
            return failure.message.clone();
        }
        _ => return String::new(),
    }
    let took = now_ms - row.step_started_ms;
    if took < BRIEF_MS {
        return String::new();
    }
    match (&row.stage, &row.progress) {
        (Some(SetupStage::Fetch { .. }), Some(p)) => {
            let percent = format!("{}%", p.percent());
            match p.bytes {
                Some(bytes) => format!("{percent} · {}", crate::fmt::bytes(bytes)),
                None => percent,
            }
        }
        (Some(SetupStage::Fetch { remote }), None) if took >= SLOW_MS => {
            let remote = if remote.is_empty() {
                "The remote"
            } else {
                remote
            };
            format!("{remote} is slow to answer")
        }
        (Some(SetupStage::Fetch { .. }), None) => "connecting".into(),
        (Some(SetupStage::Checkout {}), Some(p)) => {
            format!("{} of {}", thousands(p.done), thousands(p.total))
        }
        (Some(SetupStage::Checkout {}), None) => String::new(),
        _ => row.log.last().cloned().unwrap_or_default(),
    }
}

/// A stretch for each step, those done filled, the one running as far as
/// it is, or breathing where nothing counts it. Red once it failed.
fn line(row: &WorktreeOpRow) -> AnyElement {
    let bar = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(style::r(2.))
        .flex()
        .gap(style::r(3.));
    let stopped = match &row.state {
        WorktreeOpState::Failed { failure } if failure.stage != WorktreeStage::Stopped => {
            Some(style::fail())
        }
        WorktreeOpState::Failed { .. } | WorktreeOpState::Interrupted {} => Some(style::wait()),
        WorktreeOpState::Waiting {}
        | WorktreeOpState::Running {}
        | WorktreeOpState::Stopping {} => None,
    };
    if let Some(tone) = stopped {
        return bar
            .debug_selector(|| "setup-line-stopped".into())
            .child(div().flex_1().bg(style::alpha(tone, 0.6)))
            .into_any_element();
    }
    let at = row.step as usize;
    bar.debug_selector(|| "setup-line".into())
        .children((0..row.steps.len().max(1)).map(|k| {
            let part = div().flex_1().bg(style::edge());
            let filled = |w: f32| div().h_full().w(relative(w)).bg(style::run());
            match (k.cmp(&at), &row.progress) {
                (Ordering::Less, _) => part.child(filled(1.)),
                (Ordering::Equal, Some(p)) => {
                    part.child(filled((p.done as f32 / p.total.max(1) as f32).min(1.)))
                }
                (Ordering::Equal, None) => part.child(crate::icons::pulse_fill(
                    style::run().into(),
                    0.25,
                    Duration::from_millis(2200),
                )),
                (Ordering::Greater, _) => part,
            }
        }))
        .into_any_element()
}

impl Shell {
    /// Keeps saying `text` of `worktree` until dismissed, and on which
    /// machine if not this one.
    pub(super) fn warn_of_setup(
        &mut self,
        worktree: WorktreeRef,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let mut text = capitalised(text);
        let host = self.host.id();
        if let Some(hosts) = HostRegistry::try_global(cx).filter(|_| !host.is_local()) {
            let name = hosts.read(cx).host_display_name(host);
            text = format!("{text} (on {name})");
        }
        let text = SharedString::from(text);
        self.setups.warnings.insert(worktree, text);
        cx.notify();
    }

    /// The user asked for the create `id` from where they are.
    pub(super) fn note_create(&mut self, id: ActionId) {
        let from = From {
            worktree: self.worktree.clone(),
            shows: self.selected(),
        };
        self.setups.from.insert(id, from);
    }

    /// Takes in that the setups `before` are now the model's.
    pub(super) fn setups_changed(&mut self, before: &[WorktreeOpRow], cx: &mut Context<Self>) {
        let gone = |op: &ActionId| !self.model.setups.iter().any(|row| row.id == *op);
        let ended = |op: &ActionId| gone(op) && before.iter().any(|row| row.id == *op);
        let ended: Vec<_> = self.setups.from.keys().copied().filter(ended).collect();
        // One being stopped is gone before chasmd says so.
        let stopping = self.setups.acted.as_ref().map(|acted| acted.op);
        for op in ended.into_iter().filter(|op| Some(*op) != stopping) {
            self.setups.from.remove(&op);
        }
        self.wake_for_setups(cx);
    }

    /// Redraws once a running step passes the next length of time that
    /// changes what is said of it.
    fn wake_for_setups(&mut self, cx: &mut Context<Self>) {
        let now = sidebar::now_ms();
        let next = (self.model.setups.iter())
            .filter(|row| row.state == WorktreeOpState::Running {})
            .flat_map(|row| [BRIEF_MS, SLOW_MS].map(|after| row.step_started_ms + after))
            .filter(|at| *at > now)
            .min();
        let Some(at) = next else {
            self.setups.wake = None;
            return;
        };
        if self.setups.wake.as_ref().is_some_and(|(t, _)| *t == at) {
            return;
        }
        let wait = Duration::from_millis((at - now).unsigned_abs());
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.setups.wake = None;
                this.wake_for_setups(cx);
                cx.notify();
            });
        });
        self.setups.wake = Some((at, task));
    }

    fn act_on_setup(
        &mut self,
        row: &WorktreeOpRow,
        action: Action,
        cx: &mut Context<Self>,
        reply: impl FnOnce(&mut Self, &ActResult, &mut Context<Self>) + 'static,
    ) {
        let worktree = row.worktree();
        let id = self.act_then(action, cx, move |this, id, result, cx| {
            this.setup_acked(&worktree, id, &result, cx);
            reply(this, &result, cx);
        });
        self.setups.acted = Some(Acted {
            id,
            op: row.id,
            state: row.state.clone(),
            why: None,
        });
        cx.notify();
    }

    /// Notes why chasmd refused the last action. A failed step shows its
    /// own failure, so a retry failing again adds none.
    fn setup_acked(
        &mut self,
        worktree: &WorktreeRef,
        id: ActionId,
        result: &ActResult,
        cx: &mut Context<Self>,
    ) {
        let Some(acted) = self.setups.acted.as_mut().filter(|acted| acted.id == id) else {
            return;
        };
        acted.why = match result {
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(_),
            }
            | ActResult::Done { .. } => None,
            ActResult::Rejected {
                reason: Rejection::AlreadyResolved {} | Rejection::NotFound {},
            } => Some("setup already ended".into()),
            ActResult::Rejected { reason } => Some(crate::actions::draft::describe(reason)),
        };
        // The panel is what says it.
        let op = acted.op;
        if acted.why.is_some() && self.model.setups.iter().any(|row| row.id == op) {
            self.setups.open = Some(worktree.clone());
        }
        cx.notify();
    }

    /// Why the last action on `row` was refused, while it is as it was
    /// then.
    fn setup_refused(&self, row: &WorktreeOpRow) -> Option<SharedString> {
        let acted = self.setups.acted.as_ref()?;
        let why = (acted.op == row.id && acted.state == row.state)
            .then_some(acted.why.as_ref())
            .flatten()?;
        Some(SharedString::from(crate::sheet::sentence_case(why)))
    }

    /// Stops the create `row` before its worktree has its files, or puts
    /// it away once it stopped short: the worktree goes, and the user goes
    /// back to where they asked for it.
    pub(super) fn undo_create(&mut self, row: &WorktreeOpRow, cx: &mut Context<Self>) {
        let (op, attempt) = (row.id, row.attempt);
        let action = match row.state {
            WorktreeOpState::Waiting {} | WorktreeOpState::Running {} => {
                Action::StopWorktreeOp { op, attempt }
            }
            WorktreeOpState::Stopping {} => return,
            _ => Action::DismissWorktreeOp { op, attempt },
        };
        // A session that hasn't moved is where the user is already.
        if still_to_move(row) {
            return self.act_on_setup(row, action, cx, |_, _, _| {});
        }
        let name = moves_to(row);
        // What was written for its agent stays in the archived session.
        let prompted = row.session.is_some_and(|id| {
            let kept = (self.model.agent(id)).is_some_and(|a| a.queued > 0 || a.draft);
            kept || (self.chat_of(id, cx)).is_some_and(|chat| chat.read(cx).written(cx))
        });
        let worktree = row.worktree();
        // The toast says how it ended; the create's own answer, that git was
        // stopped, isn't news.
        self.branches_opening.remove(&op);
        self.act_on_setup(row, action, cx, move |this, result, cx| {
            if !matches!(result, ActResult::Done { .. }) {
                return;
            }
            let from = this.setups.from.remove(&op);
            if this.worktree.as_ref() == Some(&worktree) {
                this.leave_undone(&worktree, from, cx);
            }
            let kept = if prompted {
                " Your prompt is in Archived."
            } else {
                ""
            };
            this.toast(format!("Stopped opening {name}.{kept}"), None, cx);
        });
    }

    /// Goes back to `from`, or to the project's main worktree, from the
    /// undone `worktree`.
    fn leave_undone(&mut self, worktree: &WorktreeRef, from: Option<From>, cx: &mut Context<Self>) {
        let from = from.unwrap_or(From {
            worktree: None,
            shows: None,
        });
        self.focus_selected = true;
        let there = from.shows.filter(|shows| match shows {
            Selection::Agent(id) => self.model.agent(*id).is_some_and(|a| !a.archived()),
            Selection::Terminal(id) => self.model.shell(*id).is_some(),
            Selection::Automation { id, .. } => self.model.automation(*id).is_some(),
        });
        if let Some(shows) = there {
            return self.show(shows, cx);
        }
        let back = (from.worktree)
            .filter(|w| w != worktree && self.model.worktree(w).is_some())
            .or_else(|| self.main_worktree(&worktree.project));
        if let Some(back) = back {
            self.select_worktree(back, cx);
        }
    }

    /// Whether the header of what `shows`, in the pane `at`, is the one of
    /// its tab that says how the worktree's setup is.
    fn says_setup(&self, shows: Selection, at: Option<&At>) -> Option<WorktreeRef> {
        let Some(at) = at else {
            let row = self.model.setup_of(shows.agent()?)?;
            return Some(row.worktree());
        };
        let worktree = at.tab.worktree.clone();
        let session = self.model.setup_in(&worktree).and_then(|row| row.session);
        let panes = at.tab.visible();
        let owner = panes.iter().find(
            |(_, binding)| matches!(binding, Binding::Agent { session: s } if Some(*s) == session),
        );
        let (pane, _) = owner.or(panes.first())?;
        (*pane == at.pane).then_some(worktree)
    }

    /// What the header of what `shows` says of the worktree's setup.
    pub(super) fn setup_head(
        &self,
        shows: Selection,
        at: Option<&At>,
        cx: &Context<Self>,
    ) -> Option<Head> {
        // A session still to move says so itself, in the worktree it is in.
        if let Some(row) = shows.agent().and_then(|id| self.model.move_of(id)) {
            let head = || self.head_of(&row.worktree(), Some(row), Some(shows), at, cx);
            return (!brief_move(row)).then(head).flatten();
        }
        let worktree = self.says_setup(shows, at)?;
        self.setup_head_of(&worktree, Some(shows), at, cx)
    }

    pub(super) fn setup_head_of(
        &self,
        worktree: &WorktreeRef,
        shows: Option<Selection>,
        at: Option<&At>,
        cx: &Context<Self>,
    ) -> Option<Head> {
        let row = self.model.setup_in(worktree);
        self.head_of(worktree, row, shows, at, cx)
    }

    fn head_of(
        &self,
        worktree: &WorktreeRef,
        row: Option<&WorktreeOpRow>,
        shows: Option<Selection>,
        at: Option<&At>,
        cx: &Context<Self>,
    ) -> Option<Head> {
        let warning = self.setups.warnings.get(worktree);
        if row.is_none() && warning.is_none() {
            return None;
        }
        let terse = (self.main_narrow || at.is_some_and(|at| at.multi))
            && row.is_some_and(|row| row.stopped());
        // Without room for it all, its start is cut: how far it is, then the
        // output's button, which the status is too.
        let end = div()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .justify_end()
            .items_center()
            .gap(style::space::S8)
            .children(warning.map(|text| self.setup_warning(worktree, text, row.is_none(), cx)))
            .children(row.map(|row| self.setup_buttons(row, terse, cx)));
        // Under the step, which a chat's header starts with and others end
        // with.
        let chat = shows.is_some_and(|shows| shows.agent().is_some());
        let panel = (self.setups.open.as_ref() == Some(worktree)).then(|| {
            div()
                .absolute()
                .top(relative(1.))
                .left(style::space::S16)
                .right(if chat {
                    style::space::S16
                } else {
                    style::space::S12
                })
                .pt(style::space::S6)
                .flex()
                .when(!chat, |d| d.justify_end())
                .child(self.setup_panel(worktree, row, warning, cx))
                .into_any_element()
        });
        // While a move waits the agent is at work, which the header goes on
        // to say; where it goes shows beside where it is.
        let row = row.filter(|row| row.state != WorktreeOpState::Waiting {});
        Some(Head {
            status: row.map(|row| self.setup_status(worktree, row, cx)),
            end: end.into_any_element(),
            over: row.map(line).into_iter().chain(panel).collect(),
            terse,
        })
    }

    /// Esc closes the panel of steps before it means anything else, unless
    /// something over the window has the keys.
    pub(super) fn esc_closes_setup(
        &mut self,
        event: &gpui::KeyDownEvent,
        _: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.key != "escape"
            || key.modifiers.modified()
            || !self.setup_open_here()
            || self.holds_focus()
        {
            return;
        }
        self.setups.open = None;
        cx.stop_propagation();
        cx.notify();
    }

    /// Whether the panel of steps is open in the tab in view: its
    /// worktree's, or that of the selected session's move.
    fn setup_open_here(&self) -> bool {
        let Some(open) = &self.setups.open else {
            return false;
        };
        let moving = (self.chat_in_view())
            .and_then(|id| self.model.move_of(id))
            .is_some_and(|row| row.worktree() == *open);
        moving || self.worktree.as_ref() == Some(open)
    }

    /// An element that opens the panel of `worktree`, or closes it.
    fn toggles_setup(
        &self,
        what: Stateful<Div>,
        worktree: &WorktreeRef,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let worktree = worktree.clone();
        what.cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.setups.toggle_hovered = *hovered;
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                let open = this.setups.open.as_ref() == Some(&worktree);
                this.setups.open = (!open).then(|| worktree.clone());
                cx.notify();
            }))
    }

    fn setup_status(
        &self,
        worktree: &WorktreeRef,
        row: &WorktreeOpRow,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (glyph, tone, text, color) = status(row);
        let status = div()
            .id("setup-status")
            .debug_selector(|| "setup-status".into())
            .children(crate::dev_control::maybe_target(|| "setup-status"))
            .min_w_0()
            .max_w_full()
            .flex()
            .items_center()
            .gap(style::space::S7)
            .px(style::space::S4)
            .rounded(style::radius::R4)
            .ty(style::ty::LABEL)
            .text_color(color)
            .hover(|s| s.bg(style::hover()))
            .child(crate::icons::beside_text(
                status_icon(glyph, style::icon::I14, tone),
                style::ty::LABEL,
                cx,
            ))
            .child(div().min_w_0().truncate().child(SharedString::from(text)));
        self.toggles_setup(status, worktree, cx).into_any_element()
    }

    fn setup_warning(
        &self,
        worktree: &WorktreeRef,
        text: &SharedString,
        alone: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tip = text.clone();
        let warning = div()
            .id("setup-warning")
            .debug_selector(|| "setup-warning".into())
            .flex()
            .items_center()
            .gap(style::space::S6)
            .px(style::space::S6)
            .py(style::space::S2)
            .rounded(style::radius::R5)
            .ty(style::ty::CAPTION)
            .text_color(style::wait())
            .hover(|s| s.bg(style::hover()))
            .child(icon(Icon::Warn, style::icon::I13).flex_none())
            // The step running beside it is the news.
            .when(alone, |d| {
                d.child(div().max_w(style::r(260.)).truncate().child(text.clone()))
            })
            .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx));
        self.toggles_setup(warning, worktree, cx)
    }

    /// How far the step is, and what to do: Cancel until the files are
    /// there, Skip after, and once it stopped, the ways to go on. `terse`
    /// leaves how far it is, or why it stopped, to the panel of steps.
    fn setup_buttons(&self, row: &WorktreeOpRow, terse: bool, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let (op, attempt) = (row.id, row.attempt);
        let detail = Some(detail(row, sidebar::now_ms())).filter(|d| !terse && !d.is_empty());
        let detail = detail.map(|text| {
            div()
                .max_w(style::r(240.))
                .truncate()
                .debug_selector(|| "setup-detail".into())
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(text))
        });
        let buttons = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .children(detail);
        let act = |button: Stateful<Div>, id: &'static str, action: Action| {
            let row = row.clone();
            named(button, id).when(can_act, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.act_on_setup(&row, action.clone(), cx, |_, _, _| {})
                }))
            })
        };
        let undo = |id: &'static str, label: String| {
            let row = row.clone();
            named(ui::text_button(id, label, can_act), id).when(can_act, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| this.undo_create(&row, cx)))
            })
        };
        let small = |id: &'static str, label: &'static str, tone| {
            ui::button(id, label, tone, can_act).h(style::r(24.))
        };
        match &row.state {
            WorktreeOpState::Waiting {} => buttons.child(undo("setup-cancel", "Cancel".into())),
            WorktreeOpState::Running {} if row.placed || still_to_move(row) => {
                buttons.child(undo("setup-cancel", "Cancel".into()))
            }
            WorktreeOpState::Running {}
                if matches!(row.stage, Some(SetupStage::Hook {} | SetupStage::Setup {})) =>
            {
                buttons.child(act(
                    ui::text_button("setup-skip", "Skip", can_act),
                    "setup-skip",
                    Action::SkipWorktreeStep { op, attempt },
                ))
            }
            // A snapshot's changes going back into files that are there
            // can be neither undone nor left out.
            WorktreeOpState::Running {} | WorktreeOpState::Stopping {} => buttons,
            _ if row.placed || still_to_move(row) => {
                let undo = match row.moves.as_ref().filter(|m| !m.moved) {
                    Some(moves) => undo("setup-stay", format!("Stay in {}", moves.from)),
                    None => undo("setup-remove", "Remove".into()),
                };
                buttons.child(undo).child(act(
                    small("setup-retry", "Try again", Tone::Primary),
                    "setup-retry",
                    Action::RetryWorktreeOp { op, attempt },
                ))
            }
            _ => {
                let worktree = row.worktree();
                let shown = self.setups.open.as_ref() == Some(&worktree);
                let label = if shown { "Hide output" } else { "Output" };
                let output = self.toggles_setup(
                    named(ui::text_button("setup-output", label, true), "setup-output"),
                    &worktree,
                    cx,
                );
                buttons
                    .child(output)
                    .when(row.can_continue, |d| {
                        d.child(act(
                            small("setup-continue", "Continue anyway", Tone::Secondary),
                            "setup-continue",
                            Action::ContinueWorktreeOp { op, attempt },
                        ))
                    })
                    .when(!row.can_continue && row.session.is_none(), |d| {
                        d.child(act(
                            small("setup-dismiss", "Dismiss", Tone::Secondary),
                            "setup-dismiss",
                            Action::DismissWorktreeOp { op, attempt },
                        ))
                    })
                    .child(act(
                        small("setup-retry", "Retry", Tone::Primary),
                        "setup-retry",
                        Action::RetryWorktreeOp { op, attempt },
                    ))
            }
        }
    }

    /// The steps, with the output of the one running or stopped at, and
    /// what the user should know of the worktree.
    fn setup_panel(
        &self,
        worktree: &WorktreeRef,
        row: Option<&WorktreeOpRow>,
        warning: Option<&SharedString>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(row) = row {
            body.extend(self.setup_steps(row, cx));
        }
        if let Some(text) = warning {
            let worktree = worktree.clone();
            body.push(
                div()
                    .flex_none()
                    .py(style::space::S4)
                    .flex()
                    .items_start()
                    .gap(style::space::S8)
                    .child(crate::icons::beside_text(
                        icon(Icon::Warn, style::icon::I12).text_color(style::wait()),
                        style::ty::LABEL,
                        cx,
                    ))
                    .child(div().flex_1().min_w_0().child(text.clone()))
                    .child(
                        ui::text_button("setup-warning-dismiss", "Dismiss", true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.setups.warnings.remove(&worktree);
                                if this.model.setup_in(&worktree).is_none() {
                                    this.setups.open = None;
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
            );
        }
        let panel = chasm_ui::menu::panel()
            .id("setup-panel")
            .debug_selector(|| "setup-panel".into())
            .w(style::r(400.))
            .max_w_full()
            .whitespace_normal()
            .px(style::space::S12)
            .py(style::space::S6)
            // A press on what opens it toggles it instead.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if !this.setups.toggle_hovered {
                    this.setups.open = None;
                    cx.notify();
                }
            }))
            .child(chasm_ui::scroll_edges::shaded(
                div()
                    .id("setup-steps")
                    .max_h(style::r(320.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(style::r(2.))
                    .ty(style::ty::LABEL)
                    .children(body),
            ));
        gpui::deferred(panel).with_priority(1).into_any_element()
    }

    fn setup_steps(&self, row: &WorktreeOpRow, cx: &Context<Self>) -> Vec<AnyElement> {
        let failure = match &row.state {
            WorktreeOpState::Failed { failure } => Some(failure),
            _ => None,
        };
        let failed = failure.is_some_and(|f| f.stage != WorktreeStage::Stopped);
        let stopped = failure.is_some() || row.state == WorktreeOpState::Interrupted {};
        let at = row.step as usize;
        let skip = row.log.len().saturating_sub(LINES);
        let log = &row.log[skip..];
        let mut out: Vec<AnyElement> = Vec::new();
        for (k, label) in row.steps.iter().enumerate() {
            out.push(setup_step(label, k.cmp(&at), failed, stopped, cx));
            if k != at {
                continue;
            }
            if let Some(failure) = failure.filter(|_| failed) {
                out.push(
                    div()
                        .flex_none()
                        .pl(style::r(20.))
                        .text_color(style::text2())
                        .child(SharedString::from(failure.message.clone()))
                        .into_any_element(),
                );
            }
            if !log.is_empty() {
                let well = log_well(log, row.log_truncated || skip > 0);
                out.push(well.ml(style::r(20.)).into_any_element());
            }
        }
        out.extend(self.setup_refused(row).map(|why| {
            div()
                .flex_none()
                .py(style::space::S4)
                .text_color(style::fail())
                .debug_selector(|| "setup-refused".into())
                .child(why)
                .into_any_element()
        }));
        let can_act = self.hub.read(cx).state().can_act();
        if stopped && !row.placed && !still_to_move(row) {
            let worktree = row.worktree();
            // Where its session and its hooks run.
            let cwd = (row.session)
                .and_then(|id| Some(self.model.agent(id)?.cwd.clone()))
                .filter(|cwd| !cwd.is_empty());
            out.push(
                div()
                    .flex_none()
                    .pt(style::space::S4)
                    .flex()
                    .child(
                        ui::text_button("setup-terminal", "Open shell", can_act).when(
                            can_act,
                            |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.setups.open = None;
                                    this.new_shell_at(worktree.clone(), cwd.clone(), cx)
                                }))
                            },
                        ),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    /// The chat of `session` in the tab on screen, if it is open.
    fn chat_of(&self, session: SessionId, cx: &App) -> Option<gpui::Entity<crate::chat::ChatView>> {
        let mut chats =
            (self.slots.values().filter_map(|slot| slot.chat.as_ref())).chain(&self.loose_chat);
        chats
            .find(|chat| chat.read(cx).session() == session)
            .cloned()
    }
}

/// `button`, for tests and demos to find as `id`.
fn named(button: Stateful<Div>, id: &'static str) -> Stateful<Div> {
    button
        .debug_selector(move || id.into())
        .children(crate::dev_control::maybe_target(|| id))
}

/// The latest lines of a step's output in a monospace well, the newest at
/// the bottom, under "…" if there were earlier ones. The well is as tall
/// as the lines it is given.
fn log_well(log: &[String], cut: bool) -> Div {
    div()
        .flex_none()
        .mt(style::r(2.))
        .mb(style::space::S4)
        .px(style::space::S10)
        .py(style::space::S6)
        .flex()
        .flex_col()
        .justify_end()
        .overflow_hidden()
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .when(cut, |d| d.child("…"))
        .child(div().flex_none().whitespace_nowrap().child(
            chasm_ui::selectable::SelectableText::new("setup-log", log.join("\n")),
        ))
}

/// One step's row, marked by where it stands against the step at `at`:
/// done before it, failed, stopped or running at it, waiting after it.
fn setup_step(
    label: &str,
    against: std::cmp::Ordering,
    failed: bool,
    stopped: bool,
    cx: &gpui::App,
) -> AnyElement {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let (mark, tone): (AnyElement, _) = match against {
        Less => (
            icon(Icon::Check, style::icon::I12)
                .text_color(style::run())
                .into_any_element(),
            style::text2(),
        ),
        Equal if failed => (
            icon(Icon::X, style::icon::I12)
                .text_color(style::fail())
                .into_any_element(),
            style::strong(),
        ),
        Equal if stopped => (
            icon(Icon::Warn, style::icon::I12)
                .text_color(style::wait())
                .into_any_element(),
            style::strong(),
        ),
        Equal => (
            ui::spinner(style::icon::I11, style::working()),
            style::strong(),
        ),
        Greater => (
            icon(Icon::Circle, style::icon::I12)
                .text_color(style::faint())
                .into_any_element(),
            style::faint(),
        ),
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .h(style::r(24.))
        .text_color(tone)
        .child(crate::icons::beside_text(mark, style::ty::LABEL, cx).w(style::r(12.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(SharedString::from(label.to_owned())),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use chasm_protocol::layout::{LayoutRev, WorkspaceSelection};
    use chasm_protocol::{
        Key, Op, ProjectId, Row, ServerMsg, StepProgress, SubId, Topic, TopicSnapshot,
        WorktreeFailure,
    };
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::Shell;
    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, index_delta as deliver, last_acted, workspace_events};
    use super::*;
    use crate::sidebar::model::tests::{project, setup_row, worktree};
    use crate::sync::SyncHub;

    fn op_id() -> ActionId {
        "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap()
    }

    fn setup(state: WorktreeOpState) -> WorktreeOpRow {
        WorktreeOpRow {
            steps: vec!["Create worktree".into(), "npm install".into()],
            step: 1,
            can_continue: true,
            log: vec!["added 3 packages".into()],
            ..setup_row(op_id(), "/new", state)
        }
    }

    fn failed() -> WorktreeOpState {
        WorktreeOpState::Failed {
            failure: WorktreeFailure {
                stage: WorktreeStage::Hook,
                message: "npm install failed".into(),
                exit_code: Some(1),
                output: String::new(),
                truncated: false,
            },
        }
    }

    fn select(cx: &mut VisualTestContext, seq: u64, worktree: WorktreeRef) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Workspace {}).unwrap();
            let row = Row::WorkspaceSelection(WorkspaceSelection {
                rev: LayoutRev(seq + 1),
                worktree: Some(worktree),
            });
            let msg = ServerMsg::Delta {
                sub: SubId(2),
                seq,
                ops: vec![Op::Upsert(Box::new(row))],
            };
            hub.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx);
        });
        cx.run_until_parked();
    }

    fn row(op: WorktreeOpRow) -> Vec<Op> {
        vec![Op::Upsert(Box::new(Row::WorktreeOp(Box::new(op))))]
    }

    /// A window on the worktree `/new`, which has no tab, and on `/repo`
    /// beside it, as `new`'s setup is at `state`.
    fn shown(
        cx: &mut TestAppContext,
        state: WorktreeOpState,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let selected = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(new()),
        });
        let mut workspace = workspace_events(cx, 0, vec![selected]);
        for event in &mut workspace {
            if let chasm_client::Event::Topic {
                msg:
                    ServerMsg::Snapshot {
                        body:
                            TopicSnapshot::Workspace {
                                sidebar_projects, ..
                            },
                        ..
                    },
                ..
            } = event
            {
                sidebar_projects.push(ProjectId("p".into()));
            }
        }
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let rows = vec![
                project("p", "Repo", "/repo"),
                worktree("p", "/repo", Some("main"), true),
                worktree("p", "/new", Some("new"), false),
                Row::WorktreeOp(Box::new(setup(state))),
            ];
            hub.apply_events(index_events(index, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        (shell, cx)
    }

    fn new() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/new".into(),
        }
    }

    fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    }

    /// The setup at step `stage`, running since `ago` ms.
    fn at(stage: SetupStage, step: u32, ago: i64, progress: Option<StepProgress>) -> WorktreeOpRow {
        WorktreeOpRow {
            steps: ["Fetch origin/new", "Check out files", "npm install"]
                .map(str::to_owned)
                .to_vec(),
            step,
            stage: Some(stage),
            progress,
            step_started_ms: sidebar::now_ms() - ago,
            ..setup(WorktreeOpState::Running {})
        }
    }

    fn origin() -> SetupStage {
        SetupStage::Fetch {
            remote: "origin".into(),
        }
    }

    #[test]
    fn a_step_says_what_git_counts_and_nothing_it_does_not() {
        let said = |row: &WorktreeOpRow| (status(row).2, detail(row, sidebar::now_ms()));
        let counts = |done, total, bytes| Some(StepProgress { done, total, bytes });
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let fetching = "Fetching from origin";
        assert_eq!(said(&at(origin(), 0, 100, None)), pair(fetching, ""));
        assert_eq!(
            said(&at(origin(), 0, 900, None)),
            pair(fetching, "connecting")
        );
        assert_eq!(
            said(&at(origin(), 0, 6_000, None)),
            pair(fetching, "origin is slow to answer")
        );
        let half = counts(11_920, 23_840, Some(943_718));
        assert_eq!(
            said(&at(origin(), 0, 6_000, half)),
            pair(fetching, "50% · 922 KB")
        );
        let files = counts(13_336, 28_571, None);
        assert_eq!(
            said(&at(SetupStage::Checkout {}, 1, 900, files)),
            pair("Checking out files", "13,336 of 28,571")
        );
        assert_eq!(
            said(&at(SetupStage::Hook {}, 2, 900, None)),
            pair("Running npm install", "added 3 packages")
        );
        let failed = |stage, step| WorktreeOpRow {
            state: failed(),
            ..at(stage, step, 900, None)
        };
        assert_eq!(status(&failed(origin(), 0)).2, "Couldn't fetch from origin");
        assert_eq!(
            status(&failed(SetupStage::Hook {}, 2)).2,
            "npm install failed"
        );
    }

    #[gpui::test]
    fn a_worktree_without_a_tab_shows_its_setup(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, WorktreeOpState::Running {});
        assert!(drawn(cx, "setup-status"));
        assert!(drawn(cx, "setup-line"));
        let tag = "worktree-op-/new";
        assert!(drawn(cx, tag));
        let state = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, cx| s.worktree_ops(cx).get(&new()).map(|o| o.state))
        };
        use crate::sidebar::WorktreeOpState as Shown;
        use crate::sidebar::model::Setup;
        let running = Shown::Setup(Setup::Running);
        assert_eq!(state(&shell, cx), Some(running));
        let top = cx.debug_bounds("empty-worktree-body").unwrap();
        deliver(cx, 1, row(setup(failed())));
        let failed = Shown::Setup(Setup::Failed);
        assert_eq!(state(&shell, cx), Some(failed));
        assert!(drawn(cx, "setup-line-stopped"));
        // Another worktree's tab doesn't show it.
        let other = WorktreeRef {
            path: "/repo".into(),
            ..new()
        };
        select(cx, 1, other);
        assert!(!drawn(cx, "setup-status"));
        assert!(drawn(cx, tag));
        // One that ends meanwhile leaves the line as any other's.
        let ended = vec![Op::Remove(Key::WorktreeOp { id: op_id() })];
        deliver(cx, 2, ended);
        assert_eq!(state(&shell, cx), None);
        assert!(!drawn(cx, tag));
        select(cx, 2, new());
        assert!(!drawn(cx, "setup-status"));
        // Nothing moved for it.
        assert_eq!(cx.debug_bounds("empty-worktree-body"), Some(top));
    }

    #[gpui::test]
    fn what_can_be_done_goes_with_how_far_it_is(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, WorktreeOpState::Running {});
        let buttons = |cx: &mut VisualTestContext| {
            [
                "setup-cancel",
                "setup-skip",
                "setup-remove",
                "setup-output",
                "setup-continue",
                "setup-retry",
            ]
            .into_iter()
            .filter(|b| cx.debug_bounds(b).is_some())
            .collect::<Vec<_>>()
        };
        assert_eq!(buttons(cx), ["setup-skip"]);
        // Its files are there, and a snapshot's changes go back into them.
        deliver(cx, 1, row(at(SetupStage::Checkout {}, 1, 0, None)));
        assert!(buttons(cx).is_empty());
        let placed = |state| WorktreeOpRow {
            placed: true,
            state,
            can_continue: false,
            ..at(origin(), 0, 0, None)
        };
        deliver(cx, 2, row(placed(WorktreeOpState::Running {})));
        assert_eq!(buttons(cx), ["setup-cancel"]);
        deliver(cx, 3, row(placed(failed())));
        assert_eq!(buttons(cx), ["setup-remove", "setup-retry"]);
        deliver(cx, 4, row(setup(failed())));
        assert_eq!(
            buttons(cx),
            ["setup-output", "setup-continue", "setup-retry"]
        );
        deliver(cx, 5, row(setup(WorktreeOpState::Stopping {})));
        assert!(buttons(cx).is_empty());
    }

    #[gpui::test]
    fn cancelling_goes_back_and_says_so(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, WorktreeOpState::Running {});
        let placed = WorktreeOpRow {
            placed: true,
            ..at(origin(), 0, 0, None)
        };
        deliver(cx, 1, row(placed.clone()));
        click(cx, "setup-cancel");
        let (id, _) = last_acted(cx, |a| matches!(a, Action::StopWorktreeOp { .. })).unwrap();
        ack(
            cx,
            id,
            ActResult::Done {
                created: None,
                draft_rev: None,
            },
        );
        shell.read_with(cx, |s, _| {
            let said: Vec<_> = s.toasts.toasts.iter().map(|t| t.text.clone()).collect();
            assert_eq!(said, ["Stopped opening new."]);
        });
        let went = last_acted(cx, |a| {
            matches!(a, Action::Layout(chasm_protocol::layout::LayoutAction::SelectWorktree { worktree, .. })
                if worktree.path == "/repo")
        });
        let (went, _) = went.expect("went back");
        // chasmd keeps the selection there, for a second try.
        let reason = Rejection::NotFound {};
        ack(cx, went, ActResult::Rejected { reason });
        // Refused, as when the files came first, nothing is said to have
        // stopped.
        click(cx, "setup-cancel");
        let (id, _) = last_acted(cx, |a| matches!(a, Action::StopWorktreeOp { .. })).unwrap();
        let reason = Rejection::AlreadyResolved {};
        ack(cx, id, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| assert_eq!(s.toasts.toasts.iter().count(), 1));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        cx.run_until_parked();
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_warning_outlasts_the_setup_until_dismissed(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, WorktreeOpState::Running {});
        let warned = WorktreeOpRow {
            warning: Some("may be out of date".into()),
            ..setup(WorktreeOpState::Running {})
        };
        deliver(cx, 1, row(warned));
        assert!(drawn(cx, "setup-warning"));
        deliver(cx, 2, vec![Op::Remove(Key::WorktreeOp { id: op_id() })]);
        assert!(!drawn(cx, "setup-status"));
        click(cx, "setup-warning");
        assert!(drawn(cx, "setup-panel"));
        // The same press closes it again.
        click(cx, "setup-warning");
        assert!(!drawn(cx, "setup-panel"));
        shell.update(cx, |s, cx| {
            s.setups.warnings.remove(&new());
            cx.notify();
        });
        assert!(!drawn(cx, "setup-warning"));
    }

    #[gpui::test]
    fn esc_closes_the_panel(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, failed());
        click(cx, "setup-output");
        assert!(drawn(cx, "setup-panel"));
        cx.simulate_keystrokes("escape");
        assert!(!drawn(cx, "setup-panel"));
        // Another worktree's, left open, doesn't take the key.
        shell.update(cx, |s, _| {
            s.setups.open = Some(WorktreeRef {
                path: "/repo".into(),
                ..new()
            })
        });
        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |s, _| assert!(s.setups.open.is_some()));
    }

    /// A failed setup's Retry that chasmd refuses says why; a retry that
    /// ran and failed again doesn't.
    #[gpui::test]
    fn a_refused_setup_action_says_why(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, failed());
        click(cx, "setup-output");
        assert!(drawn(cx, "setup-panel"));
        assert!(!drawn(cx, "setup-refused"));
        let retry = |cx: &mut VisualTestContext, reason: Rejection| {
            click(cx, "setup-retry");
            let (id, _) = last_acted(cx, |a| matches!(a, Action::RetryWorktreeOp { .. })).unwrap();
            ack(cx, id, ActResult::Rejected { reason });
            cx.run_until_parked();
        };
        retry(cx, Rejection::WorktreeBusy {});
        assert!(drawn(cx, "setup-refused"));
        // It goes once the setup moves on.
        deliver(cx, 1, row(setup(WorktreeOpState::Running {})));
        assert!(!drawn(cx, "setup-refused"));
        deliver(cx, 2, row(setup(failed())));
        let WorktreeOpState::Failed { failure } = failed() else {
            unreachable!()
        };
        retry(cx, Rejection::WorktreeFailed(failure));
        assert!(!drawn(cx, "setup-refused"));
    }
}
