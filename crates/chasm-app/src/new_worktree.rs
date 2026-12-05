//! The sheet that asks for a new worktree's name and creates it with an
//! agent, showing the hook log if creating it fails.

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, ProjectId, Rejection, WorktreeFailure, WorktreeStage,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Window, actions, div, font, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::style;
use crate::sync::{Acked, SyncHub};

actions!(new_worktree, [Submit, Dismiss]);

pub fn init(cx: &mut App) {
    let ctx = Some("Sheet > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("escape", Dismiss, Some("Sheet")),
    ]);
}

/// What the sheet asks of the shell.
pub enum SheetEvent {
    Dismissed,
    /// Dismissed while creating: the shell reports how it ends.
    DismissedCreating(ActionId),
    /// The worktree and its agent were created.
    Created(SessionId),
}

enum Stage {
    Editing { error: Option<String> },
    Creating(ActionId),
    Failed(WorktreeFailure),
}

pub struct NewWorktree {
    hub: Entity<SyncHub>,
    project: ProjectId,
    project_name: String,
    name: Entity<Editor>,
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
        let name = cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_markdown(false, cx);
            editor.set_style(name_style(), cx);
            editor
        });
        let handle = name.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        Self {
            hub,
            project,
            project_name,
            name,
            stage: Stage::Editing { error: None },
            focus: cx.focus_handle(),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Editing { .. } = self.stage else {
            return;
        };
        let name = self.name.read(cx).text().trim().to_owned();
        let error = if name.is_empty() {
            Some("Name the worktree.")
        } else if name.chars().any(char::is_whitespace) {
            Some("A worktree name has no spaces.")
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
            base: None,
            prompt: None,
            agent: true,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stage = Stage::Creating(id);
        // The name editor goes; Escape still dismisses.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Stage::Creating(id) = self.stage else {
            return;
        };
        if acked.id != id {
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
            } => cx.emit(SheetEvent::Created(*session)),
            ActResult::Done { .. } => cx.emit(SheetEvent::Dismissed),
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => self.stage = Stage::Failed(failure.clone()),
            ActResult::Rejected { reason } => {
                self.stage = Stage::Editing {
                    error: Some(describe(reason)),
                }
            }
        }
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        match self.stage {
            // Creating goes on; its agent shows in the sidebar.
            Stage::Creating(id) => cx.emit(SheetEvent::DismissedCreating(id)),
            _ => cx.emit(SheetEvent::Dismissed),
        }
    }

    fn body(&self, window: &Window, cx: &App) -> gpui::AnyElement {
        match &self.stage {
            Stage::Editing { error } => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child({
                    let focused = self.name.read(cx).focus_handle(cx).is_focused(window);
                    div()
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
                        .child(self.name.clone())
                })
                .child(
                    div()
                        .text_size(style::size::S11_5)
                        .text_color(if error.is_some() {
                            style::fail()
                        } else {
                            style::faint()
                        })
                        .child(SharedString::from(error.clone().unwrap_or_else(|| {
                            "A branch and worktree of this name, with a new agent in it.".to_owned()
                        }))),
                )
                .into_any_element(),
            Stage::Creating(_) => div()
                .text_size(style::size::S12_5)
                .text_color(style::muted())
                .child("Creating the worktree and running its hooks…")
                .into_any_element(),
            Stage::Failed(failure) => {
                let stage = match failure.stage {
                    WorktreeStage::Spawn => "workmux didn't start",
                    WorktreeStage::Create => "Creating the worktree failed",
                    WorktreeStage::Hook => "A post-create hook failed",
                    WorktreeStage::Timeout => "Creating the worktree timed out",
                    WorktreeStage::Parse => "workmux's output wasn't understood",
                };
                let exit = failure
                    .exit_code
                    .map(|c| format!(" (exit {c})"))
                    .unwrap_or_default();
                let mut log = failure.output.clone();
                if failure.truncated {
                    log.push_str("\n…");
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
                        d.child(
                            div()
                                .id("hook-log")
                                .h(px(132.))
                                .overflow_y_scroll()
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
                                .child(SharedString::from(log)),
                        )
                    })
                    .into_any_element()
            }
        }
    }
}

/// The dark ring and long drop shadow under a modal sheet or picker.
pub fn modal_shadow() -> Vec<gpui::BoxShadow> {
    vec![
        chasm_ui::shadow(gpui::black().opacity(0.55), 0., 0., 1.),
        chasm_ui::shadow(gpui::black().opacity(0.6), 28., 70., 0.),
    ]
}

fn name_style() -> EditorStyle {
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
        grow_rows: Some((1, 1)),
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
        let failed = matches!(self.stage, Stage::Failed(_));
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
                    sheet_button("sheet-again", "Edit name", true).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.stage = Stage::Editing { error: None };
                            let handle = this.name.read(cx).focus_handle(cx);
                            window.focus(&handle, cx);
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
