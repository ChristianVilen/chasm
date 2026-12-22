//! The setup of the worktree in view, in a strip over its tab: the step
//! running or the one it stopped at, with Retry, Continue anyway and Stop,
//! and what the user should know of how it was made, which stays until
//! dismissed. The steps and the hook's output open under it.
//!
//! It stands for the worktree rather than a tab, so it shows over a shell
//! as over an agent, and whichever of them is closed.

use std::collections::HashMap;

use chasm_client::View;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Key, Rejection, Row, Topic, WorktreeOpKind, WorktreeOpRow, WorktreeOpState,
    WorktreeRef, WorktreeStage,
};
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight, SharedString, Window, div,
    prelude::*, relative,
};

use crate::chat::ui::{self, Tone};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Lease, SyncHub};

/// Lines of output shown once a step failed, and while the details are
/// open.
const LINES: usize = 10;

/// What the strip stands over.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Over {
    Worktree(WorktreeRef),
    /// A session shown by itself: the worktree it was made in.
    Session(SessionId),
}

impl Over {
    fn is(&self, row: &WorktreeOpRow) -> bool {
        match self {
            Over::Worktree(w) => {
                row.kind == WorktreeOpKind::Create && row.project == w.project && row.path == w.path
            }
            Over::Session(session) => row.session == Some(*session),
        }
    }
}

/// The strip asks for a shell in the worktree: in `cwd`, where its session
/// and its hooks run, or at its root.
pub(super) struct OpenShell {
    pub worktree: WorktreeRef,
    pub cwd: Option<String>,
}

pub(super) struct SetupStrip {
    hub: Entity<SyncHub>,
    index: Lease,
    over: Option<Over>,
    row: Option<Box<WorktreeOpRow>>,
    /// The setup whose details the user opened.
    open: Option<ActionId>,
    acted: Option<Acted>,
    /// What the user should know of worktrees, by worktree, until
    /// dismissed.
    warnings: HashMap<WorktreeRef, SharedString>,
}

/// The last action on a setup, and why chasmd refused it.
struct Acted {
    id: ActionId,
    /// The setup it acted on, and its state then.
    op: ActionId,
    state: WorktreeOpState,
    why: Option<String>,
}

impl EventEmitter<OpenShell> for SetupStrip {}

impl SetupStrip {
    pub fn new(hub: Entity<SyncHub>, cx: &mut Context<Self>) -> Self {
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |this, _, cx| this.refresh(cx))
            .detach();
        Self {
            hub,
            index,
            over: None,
            row: None,
            open: None,
            acted: None,
            warnings: HashMap::new(),
        }
    }

    /// Stands over `over` from now on.
    pub fn show(&mut self, over: Option<Over>, cx: &mut Context<Self>) {
        if self.over != over {
            self.over = over;
            self.refresh(cx);
            cx.notify();
        }
    }

    /// Keeps saying `text` of `worktree` until dismissed.
    pub fn warn(&mut self, worktree: WorktreeRef, text: SharedString, cx: &mut Context<Self>) {
        self.warnings.insert(worktree, text);
        cx.notify();
    }

    fn worktree(&self) -> Option<WorktreeRef> {
        match (&self.over, &self.row) {
            (Some(Over::Worktree(w)), _) => Some(w.clone()),
            (_, Some(row)) => Some(WorktreeRef {
                project: row.project.clone(),
                path: row.path.clone(),
            }),
            _ => None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let row = match (self.hub.read(cx).view(&self.index), &self.over) {
            (Some((View::Index(rows), _)), Some(over)) => rows
                .values()
                .filter_map(|row| match row {
                    Row::WorktreeOp(op) if over.is(op) => Some(op),
                    _ => None,
                })
                .max_by_key(|op| op.started_ms)
                .cloned(),
            _ => None,
        };
        if self.row != row {
            self.row = row;
            cx.notify();
        }
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(row) = &self.row else {
            return;
        };
        let (op, state) = (row.id, row.state.clone());
        let me = cx.weak_entity();
        let id = self
            .hub
            .update(cx, |hub, _| hub.act_then(action, me, Self::acked));
        self.acted = Some(Acted {
            id,
            op,
            state,
            why: None,
        });
        cx.notify();
    }

    /// Notes why chasmd refused the last action. A failed step shows its
    /// own failure, so a retry failing again adds none.
    fn acked(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(acted) = self.acted.as_mut().filter(|acted| acted.id == id) else {
            return;
        };
        acted.why = match &result {
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(_),
            }
            | ActResult::Done { .. } => None,
            ActResult::Rejected {
                reason: Rejection::AlreadyResolved {} | Rejection::NotFound {},
            } => Some("setup already ended".into()),
            ActResult::Rejected { reason } => Some(crate::actions::draft::describe(reason)),
        };
        cx.notify();
    }

    /// The directory the setup's session runs in.
    fn cwd(&self, row: &WorktreeOpRow, cx: &App) -> Option<String> {
        let (View::Index(rows), _) = self.hub.read(cx).view(&self.index)? else {
            return None;
        };
        match rows.get(&Key::Session { id: row.session? })? {
            Row::Session(s) => Some(s.cwd.clone()).filter(|c| !c.is_empty()),
            _ => None,
        }
    }

    fn setup(&self, row: &WorktreeOpRow, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let failure = match &row.state {
            WorktreeOpState::Failed { failure } => Some(failure),
            _ => None,
        };
        let halted = failure.is_some_and(|f| f.stage == WorktreeStage::Stopped);
        let stopped = failure.is_some() || row.state == WorktreeOpState::Interrupted {};
        let total = row.steps.len().max(1);
        let at = (row.step as usize).min(row.steps.len());
        let (mark, title, tone) = match &row.state {
            WorktreeOpState::Failed { .. } if halted => (
                icon(Icon::StatusStopped, style::icon::I13)
                    .text_color(style::wait())
                    .into_any_element(),
                "Setup stopped",
                style::wait(),
            ),
            WorktreeOpState::Failed { .. } => (
                icon(Icon::StatusFailed, style::icon::I13)
                    .text_color(style::fail())
                    .into_any_element(),
                "Setup failed",
                style::fail(),
            ),
            WorktreeOpState::Interrupted {} => (
                icon(Icon::StatusStopped, style::icon::I13)
                    .text_color(style::wait())
                    .into_any_element(),
                "Setup interrupted",
                style::wait(),
            ),
            WorktreeOpState::Stopping {} => (
                ui::spinner(style::icon::I13, style::working()),
                "Stopping setup",
                style::strong(),
            ),
            WorktreeOpState::Running {} => (
                ui::spinner(style::icon::I13, style::working()),
                "Setting up",
                style::strong(),
            ),
        };
        let says = match failure {
            Some(f) if !halted => f.message.clone(),
            _ => row.steps.get(at).cloned().unwrap_or_default(),
        };
        // Why the last Retry, Continue anyway or Stop was refused, while
        // the setup is as it was then.
        let refused = (self.acted.as_ref())
            .filter(|acted| acted.op == row.id && acted.state == row.state)
            .and_then(|acted| acted.why.clone())
            .map(|why| {
                div()
                    .px(style::space::S14)
                    .pb(style::space::S8)
                    .ty(style::ty::LABEL)
                    .text_color(style::fail())
                    .debug_selector(|| "setup-refused".into())
                    .child(SharedString::from(format!("{}.", capitalised(&why))))
            });
        let open = self.open == Some(row.id);
        let skip = row.log.len().saturating_sub(LINES);
        let log = &row.log[skip..];
        let well = || (!log.is_empty()).then(|| log_well(log, row.log_truncated || skip > 0));
        let details = if open {
            let mut steps: Vec<AnyElement> = Vec::new();
            for (k, label) in row.steps.iter().enumerate() {
                let failed = failure.is_some();
                steps.push(setup_step(label, k.cmp(&at), failed, stopped, cx));
                if k == at {
                    steps.extend(well().map(|w| w.ml(style::r(20.)).into_any_element()));
                }
            }
            steps
        } else if failure.is_some() && !halted {
            well()
                .map(IntoElement::into_any_element)
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        let id = row.id;
        let line = line()
            .child(div().flex_none().flex().child(mark))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tone)
                    .debug_selector(|| "setup-title".into())
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(style::text2())
                    .child(SharedString::from(says)),
            )
            .when(!stopped, |d| {
                d.child(
                    div()
                        .flex_none()
                        .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                        .text_color(style::faint())
                        .child(SharedString::from(format!(
                            "{} of {total}",
                            (at + 1).min(total)
                        ))),
                )
            })
            .child(
                ui::text_button(
                    "setup-details",
                    if open { "Hide details" } else { "Details" },
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = (this.open != Some(id)).then_some(id);
                    cx.notify();
                })),
            )
            .child(self.buttons(row, stopped, can_act, cx));
        div()
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .bg(style::panel())
            .border_b_1()
            .border_color(match failure.is_some() && !halted {
                true => style::alpha(style::fail(), 0.45),
                false => style::border(),
            })
            .child(line)
            .children(refused)
            .when(!details.is_empty(), |d| {
                d.child(
                    // A long list scrolls; the buttons stay in view.
                    chasm_ui::scroll_edges::shaded(
                        div()
                            .id("setup-steps")
                            .max_h(style::r(280.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(style::r(2.))
                            .px(style::space::S14)
                            .pb(style::space::S10)
                            .ty(style::ty::LABEL)
                            .children(details),
                    ),
                )
            })
            .when(!stopped, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .h(style::r(2.))
                        .bg(style::run())
                        .w(relative(at as f32 / total as f32)),
                )
            })
    }

    /// Retry, Continue anyway and a shell once it stopped, Stop while it
    /// runs. One no session waits on can also be put away as it is.
    fn buttons(
        &self,
        row: &WorktreeOpRow,
        stopped: bool,
        can_act: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (op, attempt) = (row.id, row.attempt);
        let hook = matches!(&row.state, WorktreeOpState::Failed { failure }
            if matches!(failure.stage, WorktreeStage::Hook | WorktreeStage::Timeout));
        let buttons = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S8);
        let act = |button: gpui::Stateful<Div>, action: Action| {
            button.when(can_act, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| this.act(action.clone(), cx)))
            })
        };
        if row.state == (WorktreeOpState::Running {}) {
            return buttons.child(act(
                ui::text_button("setup-stop", "Stop", can_act),
                Action::StopWorktreeOp { op, attempt },
            ));
        }
        if !stopped {
            return buttons;
        }
        let shell = OpenShell {
            worktree: WorktreeRef {
                project: row.project.clone(),
                path: row.path.clone(),
            },
            cwd: self.cwd(row, cx),
        };
        let retry = if hook { "Retry hook" } else { "Retry" };
        buttons
            .child(
                ui::text_button("setup-terminal", "Open shell", can_act).when(can_act, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(OpenShell {
                            worktree: shell.worktree.clone(),
                            cwd: shell.cwd.clone(),
                        })
                    }))
                }),
            )
            .when(row.can_continue, |d| {
                d.child(act(
                    ui::button(
                        "setup-continue",
                        "Continue anyway",
                        Tone::Secondary,
                        can_act,
                    ),
                    Action::ContinueWorktreeOp { op, attempt },
                ))
            })
            .when(!row.can_continue && row.session.is_none(), |d| {
                d.child(act(
                    ui::button("setup-dismiss", "Dismiss", Tone::Secondary, can_act),
                    Action::DismissWorktreeOp { op, attempt },
                ))
            })
            .child(act(
                ui::button("setup-retry", retry, Tone::Primary, can_act),
                Action::RetryWorktreeOp { op, attempt },
            ))
    }

    fn warning(&self, worktree: WorktreeRef, text: SharedString, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .bg(style::mix(style::wait(), 0.09, style::panel()))
            .border_b_1()
            .border_color(style::border())
            .child(
                line()
                    .debug_selector(|| "setup-warning".into())
                    .child(
                        icon(Icon::Warn, style::icon::I13)
                            .flex_none()
                            .text_color(style::wait()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(style::text())
                            .child(text),
                    )
                    .child(
                        ui::text_button("setup-warning-dismiss", "Dismiss", true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.warnings.remove(&worktree);
                                cx.notify();
                            }),
                        ),
                    ),
            )
    }
}

impl Render for SetupStrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let warning = self
            .worktree()
            .and_then(|w| Some((w.clone(), self.warnings.get(&w)?.clone())));
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .children(self.row.as_ref().map(|row| self.setup(row, cx)))
            .children(warning.map(|(w, text)| self.warning(w, text, cx)))
    }
}

/// A line of the strip.
fn line() -> Div {
    div()
        .min_h(style::r(36.))
        .py(style::space::S4)
        .pl(style::space::S14)
        .pr(style::space::S10)
        .flex()
        .items_center()
        .gap(style::space::S8)
        .ty(style::ty::LABEL)
}

pub(super) fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    (chars.next().into_iter())
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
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
    use chasm_protocol::{Op, ProjectId, ServerMsg, SubId, TopicSnapshot, WorktreeFailure};
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::Shell;
    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, last_acted, workspace_events};
    use super::*;
    use crate::sidebar::model::tests::{project, worktree};

    fn op_id() -> ActionId {
        "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap()
    }

    fn setup(state: WorktreeOpState) -> WorktreeOpRow {
        WorktreeOpRow {
            id: op_id(),
            kind: WorktreeOpKind::Create,
            project: ProjectId("p".into()),
            path: "/new".into(),
            branch: Some("new".into()),
            steps: vec!["Create worktree".into(), "npm install".into()],
            step: 1,
            attempt: op_id(),
            state,
            session: None,
            can_continue: true,
            log: vec!["added 3 packages".into()],
            log_truncated: false,
            warning: None,
            started_ms: 0,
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

    fn deliver(cx: &mut VisualTestContext, seq: u64, ops: Vec<Op>) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            let sub = SubId(1);
            let msg = ServerMsg::Delta { sub, seq, ops };
            hub.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx);
        });
        cx.run_until_parked();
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

    #[gpui::test]
    fn a_worktree_without_a_session_shows_its_setup(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, WorktreeOpState::Running {});
        assert!(drawn(cx, "setup-title"));
        let tag = "worktree-op-/new";
        assert!(drawn(cx, tag));
        let state = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, cx| s.worktree_ops(cx).get(&new()).map(|o| o.state))
        };
        use crate::sidebar::WorktreeOpState as Shown;
        assert_eq!(state(&shell, cx), Some(Shown::SettingUp));
        deliver(cx, 1, row(setup(failed())));
        assert_eq!(state(&shell, cx), Some(Shown::SetupFailed));
        assert!(drawn(cx, "setup-title"));
        // Another worktree's tab doesn't show it.
        let other = WorktreeRef {
            path: "/repo".into(),
            ..new()
        };
        select(cx, 1, other);
        assert!(!drawn(cx, "setup-title"));
        select(cx, 2, new());
        assert!(drawn(cx, "setup-title"));
        let ended = vec![Op::Remove(Key::WorktreeOp { id: op_id() })];
        deliver(cx, 2, ended);
        assert!(!drawn(cx, "setup-title"));
        assert_eq!(state(&shell, cx), None);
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
        assert!(!drawn(cx, "setup-title"));
        assert!(drawn(cx, "setup-warning"));
        shell.update(cx, |s, cx| {
            s.setup.update(cx, |setup, cx| {
                setup.warnings.remove(&new());
                cx.notify();
            })
        });
        assert!(!drawn(cx, "setup-warning"));
    }

    /// A failed setup's Retry that chasmd refuses says why; a retry that
    /// ran and failed again doesn't.
    #[gpui::test]
    fn a_refused_setup_action_says_why(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, failed());
        assert!(!drawn(cx, "setup-refused"));
        let retry = |cx: &mut VisualTestContext, reason: Rejection| {
            shell.update(cx, |s, cx| {
                s.setup.update(cx, |setup, cx| {
                    let (op, attempt) = (op_id(), op_id());
                    setup.act(Action::RetryWorktreeOp { op, attempt }, cx);
                })
            });
            let (id, _) = last_acted(cx, |a| matches!(a, Action::RetryWorktreeOp { .. })).unwrap();
            ack(cx, id, ActResult::Rejected { reason });
        };
        retry(cx, Rejection::WorktreeBusy {});
        assert!(drawn(cx, "setup-refused"));
        // It goes once the setup moves on.
        deliver(cx, 1, row(setup(WorktreeOpState::Running {})));
        assert!(!drawn(cx, "setup-refused"));
        deliver(cx, 2, row(setup(failed())));
        retry(cx, Rejection::WorktreeBusy {});
        assert!(drawn(cx, "setup-refused"));
        let WorktreeOpState::Failed { failure } = failed() else {
            unreachable!()
        };
        retry(cx, Rejection::WorktreeFailed(failure));
        assert!(!drawn(cx, "setup-refused"));
    }
}
