//! The window's toasts, at the bottom right of the main area: what a
//! routine action did, which goes by itself. Failures and what needs
//! attention stay banners, until dismissed.

use std::time::Instant;

use super::*;
use crate::toast::{self, Toasts};

/// What a toast's button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ToastAction {
    /// Restores the removed worktree `name` from its snapshot, as its
    /// Restore in Recently removed does.
    Restore {
        project: ProjectId,
        snapshot: String,
        name: String,
    },
    /// Opens the project's Recently removed.
    RecentlyRemoved(ProjectId),
    /// Opens the Remove worktree sheet.
    Remove(WorktreeRef),
}

impl ToastAction {
    fn label(&self) -> &'static str {
        match self {
            ToastAction::Restore { .. } => "Restore",
            ToastAction::RecentlyRemoved(_) => "Restore…",
            ToastAction::Remove(_) => "Remove worktree…",
        }
    }
}

/// The shell's toasts and the wait for their next change.
#[derive(Default)]
pub(super) struct ToastStack {
    pub(super) toasts: Toasts<ToastAction>,
    timer: Option<Task<()>>,
}

impl Shell {
    /// Says `text` in a toast, with a button doing `action`.
    pub(super) fn toast(
        &mut self,
        text: impl Into<SharedString>,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let action = action.map(|a| (SharedString::from(a.label()), a));
        (self.toasts.toasts).push(text, action, Instant::now());
        self.arm_toasts(cx);
        cx.notify();
    }

    /// Waits for the toasts' next change.
    fn arm_toasts(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.toasts.toasts.wake() else {
            self.toasts.timer = None;
            return;
        };
        self.toasts.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toasts.toasts.tick(Instant::now()) {
                    cx.notify();
                }
                this.arm_toasts(cx);
            });
        }));
    }

    fn hold_toasts(&mut self, held: bool, cx: &mut Context<Self>) {
        self.toasts.toasts.hold(held, Instant::now());
        self.arm_toasts(cx);
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.toasts.dismiss(id, Instant::now());
        self.arm_toasts(cx);
        cx.notify();
    }

    fn take_toast_action(&mut self, id: u64, cx: &mut Context<Self>) {
        let action = self.toasts.toasts.act(id, Instant::now());
        self.arm_toasts(cx);
        match action {
            Some(ToastAction::Restore {
                project,
                snapshot,
                name,
            }) => self.restore_removed(project, snapshot, name, cx),
            Some(ToastAction::RecentlyRemoved(project)) => {
                self.pending_sheet = Some(PendingSheet::RecentlyRemoved(project))
            }
            Some(ToastAction::Remove(worktree)) => {
                self.pending_sheet = Some(PendingSheet::Remove {
                    worktree,
                    merge: false,
                })
            }
            None => {}
        }
        cx.notify();
    }

    /// Restores a removed worktree from its snapshot and selects it.
    fn restore_removed(
        &mut self,
        project: ProjectId,
        snapshot: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() {
            self.notice = Some(Notice::Failed(format!(
                "Couldn't restore {name}: chasmd isn't connected."
            )));
            return;
        }
        let action = Action::RestoreWorktree {
            project: project.clone(),
            snapshot,
        };
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this: &mut Self, _, result, cx| {
                match result {
                    ActResult::Done {
                        created: Some(Created::Worktree { path, .. }),
                        ..
                    } => {
                        this.select_worktree(WorktreeRef { project, path }, cx);
                        this.toast(format!("Restored {name}"), None, cx);
                    }
                    ActResult::Done { .. } => {}
                    ActResult::Rejected { reason } => {
                        this.notice = Some(Notice::Failed(format!(
                            "Couldn't restore {name}: {}.",
                            describe(&reason)
                        )));
                    }
                }
                cx.notify();
            })
        });
    }

    /// The toasts, newest at the bottom, over the main area's bottom right.
    pub(super) fn toast_stack(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let mut shown = self.toasts.toasts.iter().peekable();
        shown.peek()?;
        let cards = shown.map(|t| {
            let id = t.id;
            let opacity = match t.leaving {
                Some(at) => 1. - chasm_ui::fade::fade_in(at, window),
                None => chasm_ui::fade::fade_in(t.shown, window),
            };
            let live = t.leaving.is_none();
            let action = (t.action.as_ref()).map(|(label, _)| {
                toast::action(("toast-action", id), None, label.clone(), live).when(live, |b| {
                    b.debug_selector(|| "toast-action".to_owned())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.take_toast_action(id, cx)
                        }))
                })
            });
            toast::card(("toast", id), t.text.clone())
                .debug_selector(|| "toast".to_owned())
                .max_w(style::r(440.))
                .opacity(opacity)
                .children(action)
                .child(toast::close(("toast-close", id)).when(live, |b| {
                    b.on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.dismiss_toast(id, cx)),
                    )
                }))
        });
        Some(
            div()
                .absolute()
                .right(style::r(12.))
                .bottom(style::r(12.))
                .child(
                    div()
                        .id("toasts")
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(style::r(6.))
                        .occlude()
                        .on_hover(
                            cx.listener(|this, hovered: &bool, _, cx| {
                                this.hold_toasts(*hovered, cx)
                            }),
                        )
                        .children(cards),
                ),
        )
    }
}
