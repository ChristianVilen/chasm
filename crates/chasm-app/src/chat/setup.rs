//! The setup checklist of the new worktree a session was made in
//! (`.wsetup`): each step done, running or waiting, the hook's latest
//! output under the step running it, and, once a step fails, its log with
//! Retry, Open terminal and Continue anyway. The session's prompts wait
//! until setup ends.

use chasm_protocol::{Action, WorktreeOpRow, WorktreeOpState, WorktreeRef, WorktreeStage};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};

use super::ui::{self, Tone};
use super::{ChatView, Mode, OpenCommand};
use crate::icons::{Icon, icon};
use crate::style;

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
        let header = div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(title_tone)
            .child(title)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(style::mono())
                    .font_weight(FontWeight::NORMAL)
                    .text_size(style::size::S11_5)
                    .text_color(style::soft())
                    .child(SharedString::from(name)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .font_family(style::mono())
                    .font_weight(FontWeight::NORMAL)
                    .text_size(style::size::S11)
                    .text_color(style::faint())
                    .child(SharedString::from(format!(
                        "{} of {}",
                        (at + 1).min(total),
                        total
                    ))),
            );
        let bar = div()
            .relative()
            .h(px(3.))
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
                    .bg(if failure.is_some() {
                        style::fail()
                    } else {
                        style::run()
                    })
                    .w(relative(at as f32 / total as f32)),
            );
        let lines = if stopped { FAILED_LINES } else { RUNNING_LINES };
        let skip = row.log.len().saturating_sub(lines);
        let log = &row.log[skip..];
        let mut steps: Vec<AnyElement> = Vec::new();
        for (k, label) in row.steps.iter().enumerate() {
            let (mark, tone): (AnyElement, _) = if k < at {
                (
                    icon(Icon::Check, style::icon::I12)
                        .text_color(style::run())
                        .into_any_element(),
                    style::text2(),
                )
            } else if k == at && failure.is_some() {
                (
                    icon(Icon::X, style::icon::I12)
                        .text_color(style::fail())
                        .into_any_element(),
                    style::strong(),
                )
            } else if k == at && stopped {
                (
                    icon(Icon::Warn, style::icon::I12)
                        .text_color(style::wait())
                        .into_any_element(),
                    style::strong(),
                )
            } else if k == at {
                (ui::spinner(11., style::run()), style::strong())
            } else {
                (
                    icon(Icon::Circle, style::icon::I12)
                        .text_color(style::faint())
                        .into_any_element(),
                    style::faint(),
                )
            };
            steps.push(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .h(px(24.))
                    .text_color(tone)
                    .child(div().flex_none().w(px(12.)).child(mark))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(SharedString::from(label.clone())),
                    )
                    .into_any_element(),
            );
            if k == at && !log.is_empty() {
                steps.push(log_well(log, lines, row.log_truncated && skip == 0).into_any_element());
            }
        }
        let why = failure.map(|f| {
            div()
                .mt(style::space::S4)
                .text_size(style::size::S12)
                .text_color(style::text2())
                .child(SharedString::from(f.message.clone()))
        });
        let hook = failure
            .is_some_and(|f| matches!(f.stage, WorktreeStage::Hook | WorktreeStage::Timeout));
        let op = row.id;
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
        let mut buttons = div().flex().gap(style::space::S8).mt(px(9.));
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
                        this.setup_act(Action::RetryWorktreeOp { op }, cx)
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
                        this.setup_act(Action::ContinueWorktreeOp { op }, cx)
                    }))
                }),
            );
        }
        if row.state == (WorktreeOpState::Running {}) {
            buttons = buttons.child(ui::text_button("setup-stop", "Stop", can_act).when(
                can_act,
                |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.setup_act(Action::StopWorktreeOp { op }, cx)
                    }))
                },
            ));
        }
        let card = div()
            .w_full()
            .max_w(style::column::MAX_WIDTH)
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(style::space::S14)
            .pt(style::space::S12)
            .pb(px(13.))
            .border_1()
            .border_color(if failure.is_some() {
                style::alpha(style::fail(), 0.45)
            } else {
                style::border()
            })
            .rounded(style::radius::R10)
            .bg(style::panel())
            .text_size(style::size::S12_5)
            .child(header)
            .child(bar)
            // A long list scrolls; its buttons stay in view.
            .child(
                div()
                    .id("setup-steps")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(steps)
                    .children(why),
            )
            .child(buttons);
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

    fn setup_act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.hub.update(cx, |hub, _| hub.act(action));
    }
}

/// The latest `lines` of a step's output in a monospace well, the newest
/// at the bottom.
fn log_well(log: &[String], lines: usize, cut: bool) -> Div {
    div()
        .ml(px(20.))
        .mt(px(2.))
        .mb(style::space::S4)
        .px(style::space::S10)
        .py(style::space::S6)
        .max_h(px(lines as f32 * 11.5 * 1.55 + 14.))
        .flex()
        .flex_col()
        .justify_end()
        .overflow_hidden()
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .font_family(style::mono())
        .text_size(style::size::S11_5)
        .line_height(relative(1.55))
        .text_color(style::muted())
        .when(cut, |d| d.child("…"))
        .children(log.iter().map(|line| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(SharedString::from(line.clone()))
        }))
}
