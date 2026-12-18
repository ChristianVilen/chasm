//! The setup checklist of the new worktree a session was made in
//! (`.wsetup`): each step done, running or waiting, the hook's latest
//! output under the step running it, and, once a step fails, its log with
//! Retry, Open terminal and Continue anyway. The session's prompts wait
//! until setup ends.

use chasm_model::ActionId;
use chasm_protocol::{
    ActResult, Action, Rejection, WorktreeOpRow, WorktreeOpState, WorktreeRef, WorktreeStage,
};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};

use super::ui::{self, Tone};
use super::{ChatView, Mode, OpenCommand};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// Lines of output shown while a step runs, and once it failed.
const RUNNING_LINES: usize = 4;
const FAILED_LINES: usize = 10;

impl ChatView {
    /// The setup of the worktree the session waits on, if it does.
    pub(super) fn setup_row(&self) -> Option<&WorktreeOpRow> {
        self.facts.as_ref()?.setup.as_deref()
    }

    pub(super) fn setup_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let row = self.setup_row()?;
        let can_act = self.mode == Mode::Active && self.hub.read(cx).state().can_act();
        let failure = match &row.state {
            WorktreeOpState::Failed { failure } => Some(failure),
            _ => None,
        };
        let stopped = failure.is_some() || row.state == WorktreeOpState::Interrupted {};
        let total = row.steps.len().max(1);
        let at = (row.step as usize).min(row.steps.len());
        let name = row.branch.clone().unwrap_or_else(|| {
            std::path::Path::new(&row.path)
                .file_name()
                .map_or_else(|| row.path.clone(), |n| n.to_string_lossy().into_owned())
        });
        let (title, title_tone) = match (&row.state, failure) {
            (_, Some(_)) => ("Setup failed in", style::fail()),
            (WorktreeOpState::Interrupted {}, _) => ("Setup interrupted in", style::wait()),
            (WorktreeOpState::Stopping {}, _) => ("Stopping setup of", style::strong()),
            _ => ("Setting up", style::strong()),
        };
        let header = setup_header(title, title_tone, name, at, total);
        let bar = setup_bar(at as f32 / total as f32, failure.is_some());
        let lines = if stopped { FAILED_LINES } else { RUNNING_LINES };
        let skip = row.log.len().saturating_sub(lines);
        let log = &row.log[skip..];
        let mut steps: Vec<AnyElement> = Vec::new();
        for (k, label) in row.steps.iter().enumerate() {
            // Rows keep their height; a long list scrolls instead.
            steps.push(setup_step(
                label,
                k.cmp(&at),
                failure.is_some(),
                stopped,
                cx,
            ));
            if k == at && !log.is_empty() {
                steps.push(log_well(log, row.log_truncated || skip > 0).into_any_element());
            }
        }
        let why = failure.map(|f| {
            div()
                .mt(style::space::S4)
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .child(SharedString::from(f.message.clone()))
        });
        // Why the last Retry, Continue anyway or Stop was refused, while
        // the setup is as it was then.
        let refused = (self.setup_acted.as_ref())
            .filter(|acted| acted.op == row.id && acted.state == row.state)
            .and_then(|acted| acted.why.clone())
            .map(|why| {
                let mut chars = why.chars();
                let why: String = (chars.next().into_iter())
                    .flat_map(char::to_uppercase)
                    .chain(chars)
                    .collect();
                format!("{why}.")
            })
            .map(|why| {
                div()
                    .mt(style::r(9.))
                    .ty(style::ty::LABEL)
                    .text_color(style::fail())
                    .debug_selector(|| "setup-refused".into())
                    .child(SharedString::from(why))
            });
        let hook = failure
            .is_some_and(|f| matches!(f.stage, WorktreeStage::Hook | WorktreeStage::Timeout));
        let buttons = self.setup_buttons(row, stopped, hook, can_act, cx);
        let card = div()
            .w_full()
            .max_w(style::column::MAX_WIDTH)
            .flex()
            .flex_col()
            .gap(style::r(2.))
            .px(style::space::S14)
            .pt(style::space::S12)
            .pb(style::r(13.))
            .border_1()
            .border_color(if failure.is_some() {
                style::alpha(style::fail(), 0.45)
            } else {
                style::border()
            })
            .rounded(style::radius::R10)
            .bg(style::panel())
            .ty(style::ty::LABEL)
            .child(header)
            .child(bar)
            // A long list scrolls; its buttons stay in view.
            .child(chasm_ui::scroll_edges::shaded(
                div()
                    .id("setup-steps")
                    .max_h(style::r(320.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(style::r(2.))
                    .children(steps)
                    .children(why),
            ))
            .child(buttons)
            .children(refused);
        Some(
            div()
                .flex_none()
                .w_full()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                .pb(style::space::S9)
                .child(card)
                .into_any_element(),
        )
    }

    /// The checklist's buttons: Retry and Continue anyway once it stopped,
    /// Open terminal always and Stop while it runs.
    fn setup_buttons(
        &self,
        row: &WorktreeOpRow,
        stopped: bool,
        hook: bool,
        can_act: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (op, attempt) = (row.id, row.attempt);
        let worktree = WorktreeRef {
            project: row.project.clone(),
            path: row.path.clone(),
        };
        // Where the session and its hooks run, in a subproject's directory
        // of a monorepo.
        let cwd = self
            .facts
            .as_ref()
            .map(|f| f.cwd.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| row.path.clone());
        let mut buttons = div().flex().gap(style::space::S8).mt(style::r(9.));
        if stopped {
            buttons = buttons.child(
                ui::button(
                    "setup-retry",
                    if hook { "Retry hook" } else { "Retry" },
                    Tone::Primary,
                    can_act,
                )
                .when(can_act, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.setup_act(Action::RetryWorktreeOp { op, attempt }, cx)
                    }))
                }),
            );
        }
        buttons = buttons.child(
            ui::button("setup-terminal", "", Tone::Secondary, can_act)
                .child(icon(Icon::Terminal, style::icon::I13).text_color(style::muted()))
                .child("Open terminal")
                .when(can_act, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(OpenCommand {
                            cwd: cwd.clone(),
                            worktree: worktree.clone(),
                            command: None,
                        })
                    }))
                }),
        );
        if stopped && row.can_continue {
            buttons = buttons.child(
                ui::button(
                    "setup-continue",
                    "Continue anyway",
                    Tone::Secondary,
                    can_act,
                )
                .when(can_act, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.setup_act(Action::ContinueWorktreeOp { op, attempt }, cx)
                    }))
                }),
            );
        }
        if row.state == (WorktreeOpState::Running {}) {
            buttons = buttons.child(ui::text_button("setup-stop", "Stop", can_act).when(
                can_act,
                |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.setup_act(Action::StopWorktreeOp { op, attempt }, cx)
                    }))
                },
            ));
        }
        buttons
    }

    pub(super) fn setup_act(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(row) = self.setup_row() else {
            return;
        };
        let (op, state) = (row.id, row.state.clone());
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.setup_acted = Some(SetupActed {
            id,
            op,
            state,
            why: None,
        });
        cx.notify();
    }

    /// Notes why chasmd refused the checklist's last action. A failed
    /// step shows its own failure, so a retry failing again adds none.
    pub(super) fn setup_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        let Some(acted) = &mut self.setup_acted else {
            return;
        };
        if acked.id != acted.id {
            return;
        }
        acted.why = match &acked.result {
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
}

/// The setup checklist's last action, and why chasmd refused it.
pub(super) struct SetupActed {
    pub id: ActionId,
    /// The setup it acted on, and its state then.
    op: ActionId,
    state: WorktreeOpState,
    why: Option<String>,
}

/// The latest lines of a step's output in a monospace well, the newest at
/// the bottom, under "…" if there were earlier ones. The well is as tall
/// as the lines it is given.
fn log_well(log: &[String], cut: bool) -> Div {
    div()
        .flex_none()
        .ml(style::r(20.))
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

/// The checklist's title line: what is happening in `name`, and the step
/// number out of `total`.
fn setup_header(title: &str, tone: gpui::Rgba, name: String, at: usize, total: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tone)
        .child(title.to_owned())
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_weight(FontWeight::NORMAL)
                .ty(style::ty::CAPTION.mono())
                .text_color(style::soft())
                .child(SharedString::from(name)),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::NORMAL)
                .ty(style::ty::CAPTION.mono())
                .text_color(style::faint())
                .child(SharedString::from(format!(
                    "{} of {}",
                    (at + 1).min(total),
                    total
                ))),
        )
}

/// The progress bar, `done` of its width filled.
fn setup_bar(done: f32, failed: bool) -> Div {
    div()
        .relative()
        .h(style::r(3.))
        .mt(style::space::S7)
        .mb(style::space::S6)
        .rounded(px(2.))
        .bg(style::border())
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .rounded(px(2.))
                .bg(if failed { style::fail() } else { style::run() })
                .w(relative(done)),
        )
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
    use chasm_protocol::{ProjectId, WorktreeFailure, WorktreeOpKind};
    use gpui::TestAppContext;

    use super::super::facts::Facts;
    use super::super::find::tests::frames;
    use super::super::tests::{live, mount_split, serve_live};
    use super::*;
    use crate::sync::Acked;

    /// A failed setup's Retry that chasmd refuses says why under the
    /// buttons; a retry that ran and failed again doesn't.
    #[gpui::test]
    fn a_refused_setup_action_says_why(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let op = chasm_client::new_action_id();
        chat.update(cx, |chat, _| {
            chat.facts = Some(Facts {
                harness: chasm_model::Harness::Claude,
                approvals: chasm_model::ApprovalMode::default(),
                run_approvals: None,
                model: None,
                mode: None,
                effort: None,
                defaults: Default::default(),
                recall: Vec::new(),
                blank: false,
                side_chat_of: None,
                harnesses: Vec::new(),
                other_account: None,
                last_harness: None,
                project: None,
                project_name: None,
                worktree: None,
                place: None,
                cwd: "/w".into(),
                worktrees: Vec::new(),
                setup: Some(Box::new(WorktreeOpRow {
                    id: op,
                    kind: WorktreeOpKind::Create,
                    project: ProjectId("p".into()),
                    path: "/w".into(),
                    branch: Some("b".into()),
                    steps: vec!["Create worktree".into(), "Run hook".into()],
                    step: 1,
                    attempt: op,
                    state: WorktreeOpState::Failed {
                        failure: WorktreeFailure {
                            stage: WorktreeStage::Hook,
                            message: "the hook failed".into(),
                            exit_code: Some(1),
                            output: String::new(),
                            truncated: false,
                        },
                    },
                    session: None,
                    can_continue: true,
                    log: Vec::new(),
                    log_truncated: false,
                    started_ms: 0,
                })),
            });
        });
        frames(cx);
        let refused = |cx: &mut gpui::VisualTestContext| cx.debug_bounds("setup-refused").is_some();
        assert!(!refused(cx));

        let ack =
            |result: ActResult, chat: &gpui::Entity<ChatView>, cx: &mut gpui::VisualTestContext| {
                chat.update(cx, |chat, cx| {
                    chat.setup_act(Action::RetryWorktreeOp { op, attempt: op }, cx);
                    let id: ActionId = chat.setup_acted.as_ref().unwrap().id;
                    chat.setup_acked(&Acked { id, result }, cx);
                });
                frames(cx);
            };
        ack(
            ActResult::Rejected {
                reason: Rejection::WorktreeBusy {},
            },
            &chat,
            cx,
        );
        assert!(refused(cx));
        // It goes once the setup moves on.
        chat.update(cx, |chat, cx| {
            let setup = chat.facts.as_mut().unwrap().setup.as_mut().unwrap();
            setup.state = WorktreeOpState::Running {};
            cx.notify();
        });
        frames(cx);
        assert!(!refused(cx));
        chat.update(cx, |chat, _| {
            let setup = chat.facts.as_mut().unwrap().setup.as_mut().unwrap();
            setup.state = WorktreeOpState::Failed {
                failure: WorktreeFailure {
                    stage: WorktreeStage::Hook,
                    message: "the hook failed".into(),
                    exit_code: Some(1),
                    output: String::new(),
                    truncated: false,
                },
            };
        });
        ack(
            ActResult::Rejected {
                reason: Rejection::WorktreeBusy {},
            },
            &chat,
            cx,
        );
        assert!(refused(cx));
        // Acting again clears it until chasmd answers; failing again shows
        // in the step.
        ack(
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(WorktreeFailure {
                    stage: WorktreeStage::Hook,
                    message: "again".into(),
                    exit_code: Some(1),
                    output: String::new(),
                    truncated: false,
                }),
            },
            &chat,
            cx,
        );
        assert!(!refused(cx));
    }
}
