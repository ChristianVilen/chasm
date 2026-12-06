//! The sheet that asks for a new worktree's branch, base and first
//! prompt and creates it with an agent. Once its checkout exists the
//! agent's chat opens, where the setup goes on in a checklist and the
//! prompt waits for it; until then the sheet shows the steps and why one
//! failed. An empty branch is named from the prompt.

use chasm_client::View;
use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, Key, ProjectId, Rejection, Row, Topic, WorktreeFailure,
    WorktreeOpRow, WorktreeStage,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Window, actions, div, font, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::style;
use crate::sync::{Acked, Lease, SyncHub};

/// Lines of a running operation's output the sheet shows.
const LOG_LINES: usize = 12;

actions!(new_worktree, [Submit, Dismiss, NextField, PreviousField]);

pub fn init(cx: &mut App) {
    let ctx = Some("Sheet > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("tab", NextField, ctx),
        KeyBinding::new("shift-tab", PreviousField, ctx),
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("escape", Dismiss, Some("Sheet")),
    ]);
}

/// What the sheet asks of the shell.
pub enum SheetEvent {
    Dismissed,
    /// Dismissed while creating: the shell reports how it ends.
    DismissedCreating(ActionId),
    /// The worktree's agent exists; its chat shows the rest of setup.
    Created(SessionId),
}

enum Stage {
    Editing {
        error: Option<String>,
    },
    /// The operation, and the action whose result ends this stage: the
    /// create, or a retry of it.
    Creating {
        op: ActionId,
        ack: ActionId,
    },
    /// The agent's chat took over.
    Opened,
    /// The operation's ID, and how it failed before the agent existed.
    Failed(ActionId, WorktreeFailure),
}

pub struct NewWorktree {
    hub: Entity<SyncHub>,
    /// The index, for the operation's row while it runs.
    index: Lease,
    project: ProjectId,
    project_name: String,
    /// The branch, base and first prompt, in tab order.
    name: Entity<Editor>,
    base: Entity<Editor>,
    prompt: Entity<Editor>,
    stage: Stage,
    focus: FocusHandle,
}

impl EventEmitter<SheetEvent> for NewWorktree {}

impl Focusable for NewWorktree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl NewWorktree {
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
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |this, _, cx| {
            this.index_changed(cx);
            cx.notify()
        })
        .detach();
        let field = |rows: (usize, usize), cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut editor = Editor::new("", cx);
                editor.set_markdown(false, cx);
                editor.set_style(field_style(rows), cx);
                editor
            })
        };
        let name = field((1, 1), cx);
        let base = field((1, 1), cx);
        let prompt = field((3, 10), cx);
        // Each field's placeholder shows while it is empty.
        for editor in [&name, &base, &prompt] {
            cx.observe(editor, |_, _, cx| cx.notify()).detach();
        }
        let handle = name.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        Self {
            hub,
            index,
            project,
            project_name,
            name,
            base,
            prompt,
            stage: Stage::Editing { error: None },
            focus: cx.focus_handle(),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Editing { .. } = self.stage else {
            return;
        };
        let name = self.name.read(cx).text().trim().to_owned();
        let base = self.base.read(cx).text().trim().to_owned();
        let prompt = self.prompt.read(cx).text().trim().to_owned();
        let error = if name.is_empty() && prompt.is_empty() {
            Some("Name the branch, or write a first prompt to name it from.")
        } else if name.chars().any(char::is_whitespace) {
            Some("A branch name has no spaces.")
        } else if base.chars().any(char::is_whitespace) {
            Some("A base branch has no spaces.")
        } else if !self.hub.read(cx).state().can_act() {
            Some("chasmd isn't connected.")
        } else {
            None
        };
        if let Some(error) = error {
            self.stage = Stage::Editing {
                error: Some(error.into()),
            };
            cx.notify();
            return;
        }
        let action = Action::CreateWorktree {
            project: self.project.clone(),
            name,
            base: (!base.is_empty()).then_some(base),
            prompt: (!prompt.is_empty()).then_some(prompt),
            agent: true,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stage = Stage::Creating { op: id, ack: id };
        // The fields go; Escape still dismisses.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Hands over to the agent's chat once the operation made it.
    fn index_changed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Creating { op, .. } = self.stage
            && let Some(session) = self.op_row(op, cx).and_then(|r| r.session)
        {
            self.open(session, cx);
        }
    }

    fn open(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.stage = Stage::Opened;
        cx.emit(SheetEvent::Created(session));
    }

    fn move_focus(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let fields = [&self.name, &self.base, &self.prompt];
        let at = fields
            .iter()
            .position(|f| f.read(cx).focus_handle(cx).is_focused(window))
            .unwrap_or(0);
        let next = (at as isize + by).rem_euclid(fields.len() as isize) as usize;
        let handle = fields[next].read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Stage::Creating { op, ack } = self.stage else {
            return;
        };
        if acked.id != ack {
            return;
        }
        // A failure after the checkout shows in the agent's chat.
        if let Some(session) = self.op_row(op, cx).and_then(|r| r.session) {
            self.open(session, cx);
            return;
        }
        match &acked.result {
            ActResult::Done {
                created:
                    Some(Created::Worktree {
                        session: Some(session),
                        ..
                    }),
                ..
            } => self.open(*session, cx),
            ActResult::Done { .. } => cx.emit(SheetEvent::Dismissed),
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => self.stage = Stage::Failed(op, failure.clone()),
            ActResult::Rejected { reason } => {
                self.stage = Stage::Editing {
                    error: Some(describe(reason)),
                }
            }
        }
        cx.notify();
    }

    /// Forgets a failed operation the sheet showed: nothing offers to
    /// retry it once the sheet goes. The worktree stays as it is.
    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Failed(id, _) = self.stage
            && self.op_row(id, cx).is_some_and(|row| row.session.is_none())
        {
            self.hub
                .update(cx, |hub, _| hub.act(Action::DismissWorktreeOp { op: id }));
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.forget_failed(cx);
        match self.stage {
            // Creating goes on; its agent shows in the sidebar.
            Stage::Creating { ack, .. } => cx.emit(SheetEvent::DismissedCreating(ack)),
            Stage::Opened => {}
            _ => cx.emit(SheetEvent::Dismissed),
        }
    }

    /// The running operation's row, once the index has it.
    fn op_row(&self, id: ActionId, cx: &App) -> Option<WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(Row::WorktreeOp(row)) => Some((**row).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn body(&self, window: &Window, cx: &App) -> gpui::AnyElement {
        match &self.stage {
            Stage::Editing { error } => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(self.field(
                    "Branch",
                    &self.name,
                    "Leave empty to name it from the prompt",
                    window,
                    cx,
                ))
                .child(self.field("Base", &self.base, "The default branch", window, cx))
                .child(self.field(
                    "First prompt",
                    &self.prompt,
                    "What the agent starts on once setup is done",
                    window,
                    cx,
                ))
                .child(
                    div()
                        .text_size(style::size::S11_5)
                        .text_color(if error.is_some() {
                            style::fail()
                        } else {
                            style::faint()
                        })
                        .child(SharedString::from(error.clone().unwrap_or_else(|| {
                            "A worktree on a new branch, with an agent in it. ⇧↵ adds a line."
                                .to_owned()
                        }))),
                )
                .into_any_element(),
            Stage::Creating { op, .. } => {
                let row = self.op_row(*op, cx);
                let step = row.as_ref().map_or_else(
                    || "Creating the worktree…".to_owned(),
                    |row| match row.steps.get(row.step as usize) {
                        Some(label) => {
                            format!("Step {} of {}: {label}", row.step + 1, row.steps.len())
                        }
                        None => "Finishing…".to_owned(),
                    },
                );
                let log = row.map(|row| {
                    let skip = row.log.len().saturating_sub(LOG_LINES);
                    row.log[skip..].to_vec()
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(style::size::S12_5)
                            .text_color(style::muted())
                            .child(SharedString::from(step)),
                    )
                    .when_some(log.filter(|l| !l.is_empty()), |d, log| {
                        d.child(tail_well(log))
                    })
                    .into_any_element()
            }
            Stage::Opened => div().into_any_element(),
            Stage::Failed(_, failure) => {
                let stage = match failure.stage {
                    WorktreeStage::Plan => "The worktree can't be created",
                    WorktreeStage::Create => "Creating the worktree failed",
                    WorktreeStage::Files => "Copying or linking its files failed",
                    WorktreeStage::Hook => "A post-create hook failed",
                    WorktreeStage::Timeout => "A post-create hook timed out",
                    WorktreeStage::Stopped => "Setup was stopped",
                    WorktreeStage::Interrupted => "chasmd stopped during setup",
                    WorktreeStage::Session => "The agent didn't start",
                    WorktreeStage::Check
                    | WorktreeStage::Settle
                    | WorktreeStage::Snapshot
                    | WorktreeStage::Remove => "Creating the worktree failed",
                };
                let exit = failure
                    .exit_code
                    .map(|c| format!(" (exit {c})"))
                    .unwrap_or_default();
                let mut log = failure.output.clone();
                if failure.truncated {
                    // Older lines were dropped.
                    log.insert_str(0, "…\n");
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(style::size::S12_5)
                            .text_color(style::fail())
                            .child(SharedString::from(format!("{stage}{exit}"))),
                    )
                    .child(
                        div()
                            .text_size(style::size::S12)
                            .text_color(style::text2())
                            .child(SharedString::from(failure.message.clone())),
                    )
                    .when(!log.trim().is_empty(), |d| {
                        d.child(log_well("hook-log", log))
                    })
                    .into_any_element()
            }
        }
    }
}

impl NewWorktree {
    /// A labelled field, with `placeholder` while it is empty.
    fn field(
        &self,
        label: &'static str,
        editor: &Entity<Editor>,
        placeholder: &'static str,
        window: &Window,
        cx: &App,
    ) -> gpui::Div {
        let focused = editor.read(cx).focus_handle(cx).is_focused(window);
        let empty = editor.read(cx).text().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .text_size(style::size::S12)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text2())
                    .child(label),
            )
            .child(
                div()
                    .relative()
                    .border_1()
                    .rounded(style::radius::R6)
                    .bg(style::bg())
                    .map(|field| {
                        if focused {
                            field
                                .border_color(style::accent())
                                .shadow(vec![chasm_ui::shadow(
                                    style::alpha(style::accent(), 0.22).into(),
                                    0.,
                                    0.,
                                    3.,
                                )])
                        } else {
                            field
                                .border_color(style::border())
                                .hover(|s| s.border_color(style::edge()))
                        }
                    })
                    .child(editor.clone())
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .left(px(10.))
                                .text_size(style::size::S13)
                                .text_color(style::faint())
                                .child(placeholder),
                        )
                    }),
            )
    }
}

/// The newest lines of running output, the last one at the bottom of a
/// monospace well and older ones cut off above it.
fn tail_well(lines: Vec<String>) -> gpui::Div {
    well(div())
        .flex()
        .flex_col()
        .justify_end()
        .overflow_hidden()
        .children(
            lines
                .into_iter()
                .map(|line| div().flex_none().child(SharedString::from(line))),
        )
}

/// Hook output in a scrolling monospace well.
fn log_well(id: &'static str, log: String) -> gpui::Stateful<gpui::Div> {
    well(div().id(id).overflow_y_scroll()).child(SharedString::from(log))
}

fn well<E: Styled>(el: E) -> E {
    el.h(px(132.))
        .px(px(10.))
        .py(px(8.))
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .font_family(style::mono())
        .text_size(style::size::S11_5)
        .line_height(gpui::relative(1.55))
        .text_color(style::muted())
}

/// The dark ring and long drop shadow under a modal sheet or picker.
pub fn modal_shadow() -> Vec<gpui::BoxShadow> {
    vec![
        chasm_ui::shadow(gpui::black().opacity(0.55), 0., 0., 1.),
        chasm_ui::shadow(gpui::black().opacity(0.6), 28., 70., 0.),
    ]
}

fn field_style(rows: (usize, usize)) -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: font(chasm_editor::platform::ui_font()),
        font_size: style::size::S13,
        line_height: px(18.),
        padding_x: px(9.),
        padding_top: px(5.),
        padding_bottom: px(5.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some(rows),
        ..palette.editor_style()
    }
}

fn sheet_button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    let (bg, fg) = if primary {
        (style::accent(), style::on_accent())
    } else {
        (style::panel2(), style::text())
    };
    div()
        .id(id)
        .h(px(26.))
        .px(px(11.))
        .flex()
        .items_center()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(if primary {
            style::accent()
        } else {
            style::edge()
        })
        .bg(bg)
        .text_color(fg)
        .text_size(style::size::S12_5)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label)
}

impl Render for NewWorktree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = matches!(self.stage, Stage::Editing { .. });
        let can_act = self.hub.read(cx).state().can_act();
        let failed = matches!(self.stage, Stage::Failed(..));
        // A failure that kept its operation can run again from its step.
        let retry = match self.stage {
            Stage::Failed(op, _) if self.op_row(op, cx).is_some() => Some(op),
            _ => None,
        };
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                sheet_button(
                    "sheet-cancel",
                    if editing { "Cancel" } else { "Close" },
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            )
            .when(editing, |d| {
                d.child(
                    sheet_button("sheet-create", "Create", true)
                        .when(!can_act, |b| b.opacity(0.45).cursor_default())
                        .when(can_act, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                        }),
                )
            })
            .when(failed, |d| {
                d.child(
                    sheet_button("sheet-again", "Edit", retry.is_none()).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.forget_failed(cx);
                            this.stage = Stage::Editing { error: None };
                            let handle = this.name.read(cx).focus_handle(cx);
                            window.focus(&handle, cx);
                            cx.notify();
                        },
                    )),
                )
            })
            .when_some(retry.filter(|_| can_act), |d, op| {
                d.child(
                    sheet_button("sheet-retry", "Retry", true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let ack = this
                                .hub
                                .update(cx, |hub, _| hub.act(Action::RetryWorktreeOp { op }));
                            this.stage = Stage::Creating { op, ack };
                            cx.notify();
                        },
                    )),
                )
            });
        // The backdrop takes clicks so the window behind doesn't.
        div()
            .id("sheet-backdrop")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(
                cx.listener(|this, _: &NextField, window, cx| this.move_focus(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousField, window, cx| this.move_focus(-1, window, cx)),
            )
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
                    .w(px(520.))
                    .max_w(window.viewport_size().width - px(48.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(16.))
                    .rounded(style::radius::R12)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::panel())
                    .shadow(modal_shadow())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_baseline()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(style::size::S14)
                                    .text_color(style::strong())
                                    .child("New worktree"),
                            )
                            .child(
                                div()
                                    .text_size(style::size::S12)
                                    .text_color(style::muted())
                                    .child(SharedString::from(format!("in {}", self.project_name))),
                            ),
                    )
                    .child(self.body(window, cx))
                    .child(buttons),
            )
    }
}
