//! The window's toasts, at the bottom right of the main area: what a
//! routine action did, which goes by itself. Failures and what needs
//! attention stay banners, until dismissed.

use std::time::Instant;

use super::*;
use crate::actions::focus::UNDO_WINDOW;
use crate::toast::{self, Toasts};
use crate::workspace::AutomationKey;

/// What a toast's button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToastAction {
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
    /// Opens What's new, after an update.
    WhatsNew,
    /// Puts back the notes a session's browser last removed.
    RestoreNotes(SessionId),
    /// Opens a chat's markup again with the marks it was cancelled with.
    ReopenMarkup(gpui::WeakEntity<ChatView>),
    /// Puts a prompt taken off a session's queue back in its place.
    RestoreQueued {
        session: SessionId,
        prompt: chasm_protocol::ActionId,
    },
    /// Undoes what the changes panel did to a branch.
    UndoGit(crate::changes::GitUndo),
    /// Opens System Settings at Notifications.
    SystemNotifications,
    /// Brings back the automation `name` on `host`, and its `page` if that
    /// was open.
    UndoDeleteAutomation {
        host: HostId,
        id: AutomationKey,
        name: String,
        page: Option<Selection>,
    },
    /// Shows the unsaved changes to an automation that was deleted.
    ShowAutomationChanges(AutomationKey),
    /// Shuts the worktree's device down.
    CloseDevice(WorktreeRef),
    /// Brings `session`'s chat into view and focuses it.
    OpenChat(SessionId),
}

impl ToastAction {
    fn label(&self) -> &'static str {
        match self {
            ToastAction::Restore { .. } => "Restore",
            ToastAction::RecentlyRemoved(_) => "Restore…",
            ToastAction::Remove(_) => "Remove worktree…",
            ToastAction::WhatsNew => "What's new",
            ToastAction::RestoreNotes(_)
            | ToastAction::ReopenMarkup(_)
            | ToastAction::RestoreQueued { .. }
            | ToastAction::UndoDeleteAutomation { .. }
            | ToastAction::UndoGit(_) => "Undo",
            ToastAction::ShowAutomationChanges(_) => "Show",
            ToastAction::SystemNotifications => "Open System Settings",
            ToastAction::CloseDevice(_) => "Close device",
            ToastAction::OpenChat(_) => "Open chat",
        }
    }

    /// Whether its button undoes what was just done.
    fn undoes(&self) -> bool {
        matches!(
            self,
            ToastAction::RestoreNotes(_)
                | ToastAction::ReopenMarkup(_)
                | ToastAction::RestoreQueued { .. }
                | ToastAction::UndoDeleteAutomation { .. }
                | ToastAction::UndoGit(_)
        )
    }
}

/// Whether `action` can't be done once its toast's time is over, so that the
/// pointer doesn't hold that: the runs of an automation are stopped then.
fn expires(action: &ToastAction) -> bool {
    matches!(action, ToastAction::UndoDeleteAutomation { .. })
}

/// The shell's toasts and the wait for their next change.
#[derive(Default)]
pub(super) struct ToastStack {
    pub(super) toasts: Toasts<ToastAction>,
    timer: Option<Task<()>>,
}

impl Shell {
    #[cfg(test)]
    pub(crate) fn active_toasts(&self) -> Vec<String> {
        self.toasts
            .toasts
            .iter()
            .filter(|t| t.leaving.is_none())
            .map(|t| t.text.to_string())
            .collect()
    }

    /// Says `text` in a toast, with a button doing `action`.
    pub(super) fn toast(
        &mut self,
        text: impl Into<SharedString>,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let ends = action.as_ref().is_some_and(expires);
        let action = action.map(|a| (SharedString::from(a.label()), a));
        let id = (self.toasts.toasts).push(text, action, Instant::now());
        if ends {
            self.toasts.toasts.run_on(id, Instant::now());
        }
        self.arm_toasts(cx);
        cx.notify();
    }

    /// Takes out the offers to undo a deletion, for the machine that comes
    /// into view in the same window.
    pub(super) fn give_undo(&mut self) -> Vec<toast::Toast<ToastAction>> {
        self.toasts.toasts.take(expires)
    }

    /// Shows the offers that [`Self::give_undo`] took.
    pub(super) fn take_undo(
        &mut self,
        offers: Vec<toast::Toast<ToastAction>>,
        cx: &mut Context<Self>,
    ) {
        if offers.is_empty() {
            return;
        }
        for toast in offers {
            self.toasts.toasts.put(toast, Instant::now());
        }
        self.arm_toasts(cx);
        cx.notify();
    }

    /// Says `text` in the toast `id` in place, if it still shows, else
    /// in a new one; returns the toast's id.
    pub(super) fn toast_in_place(
        &mut self,
        id: Option<u64>,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = (self.toasts.toasts).replace(id, text, Instant::now());
        self.arm_toasts(cx);
        cx.notify();
        id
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
        self.toasts.toasts.hold(held, expires, Instant::now());
        self.arm_toasts(cx);
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.toasts.dismiss(id, Instant::now());
        self.arm_toasts(cx);
        cx.notify();
    }

    /// Sends away the toasts that offer to undo what the action `id` did to
    /// a branch.
    pub(super) fn retire_undo(&mut self, id: chasm_protocol::ActionId, cx: &mut Context<Self>) {
        let offers = |a: &ToastAction| matches!(a, ToastAction::UndoGit(undo) if undo.id == id);
        let stale: Vec<u64> = (self.toasts.toasts.iter())
            .filter(|t| t.action.as_ref().is_some_and(|(_, a)| offers(a)))
            .map(|t| t.id)
            .collect();
        for toast in stale {
            self.dismiss_toast(toast, cx);
        }
    }

    /// Takes the newest undo on offer, the sidebar's or a toast's, as its
    /// Undo button does, else what the changes panel with the keys did
    /// last. Returns false when there is nothing. Of a field with the keys,
    /// the key undoes only its text: never what was done to a branch.
    pub(super) fn undo_latest(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let typing =
            (crate::app_window::key_contexts(window, cx).iter()).any(|c| c.contains("Editor"));
        let git = |action: &ToastAction| matches!(action, ToastAction::UndoGit(_));
        let now = Instant::now();
        let toast = (self.toasts.toasts.iter())
            .filter(|t| {
                let undoes = |a: &ToastAction| a.undoes() && !(typing && git(a));
                t.leaving.is_none() && t.action.as_ref().is_some_and(|(_, a)| undoes(a))
            })
            .last()
            .map(|t| (t.id, t.shown));
        let focus = (self.actions.read(cx).focus().undo_offer())
            .filter(|o| o.expires > now)
            .map(|o| (o.session(), o.token(), o.expires - UNDO_WINDOW));
        match (toast, focus) {
            (Some((id, shown)), focus) if focus.is_none_or(|(.., offered)| shown >= offered) => {
                self.take_toast_action(id, cx)
            }
            (_, Some((session, token, _))) => self.undo_focus(session, token, cx),
            (_, None) => {
                let panel = self.shown_changes().filter(|_| !typing).cloned();
                return panel.is_some_and(|p| p.update(cx, |p, cx| p.undo_key(window, cx)));
            }
        }
        true
    }

    pub(super) fn take_toast_action(&mut self, id: u64, cx: &mut Context<Self>) {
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
            Some(ToastAction::UndoGit(undo)) => {
                if let Some(changes) = &self.changes {
                    (changes.view.clone()).update(cx, |view, cx| view.undo(undo, cx));
                }
            }
            Some(ToastAction::RestoreNotes(id)) => self.restore_browser_notes(id, cx),
            Some(ToastAction::ReopenMarkup(chat)) => {
                chat.update(cx, |chat, cx| chat.reopen_markup(cx)).ok();
            }
            Some(ToastAction::RestoreQueued { session, prompt }) => {
                self.actions.update(cx, |a, cx| {
                    let what = crate::actions::Busy::Queued(session, prompt);
                    a.act(what, Action::RestoreQueued { session, prompt }, cx)
                });
            }
            Some(ToastAction::UndoDeleteAutomation {
                host,
                id,
                name,
                page,
            }) => {
                if host == *self.host.id() {
                    self.undo_delete_automation(id, name, page, cx)
                } else if let Some(shell) = self.peers.get(&host) {
                    shell.update(cx, |s, cx| s.undo_delete_automation(id, name, page, cx));
                }
            }
            Some(ToastAction::ShowAutomationChanges(id)) => self.show_changes_left(id, cx),
            Some(ToastAction::WhatsNew) => {
                if let Some(updates) = crate::updates::Updates::try_global(cx) {
                    updates.update(cx, |u, cx| u.whats_new(cx));
                }
            }
            Some(ToastAction::SystemNotifications) => {
                crate::notifications::Notifier::open_system_settings(cx)
            }
            Some(ToastAction::CloseDevice(worktree)) => self.shut_device(&worktree, cx),
            Some(ToastAction::OpenChat(session)) => {
                self.uncover_panes(cx);
                if self.chat_in_view() != Some(session) {
                    self.show(Selection::Agent(session), cx);
                }
                self.focus_selected = true;
            }
            None => {}
        }
        cx.notify();
    }

    /// Restores a removed worktree from its snapshot and selects it, unless
    /// the page of its run is in view.
    pub(super) fn restore_removed(
        &mut self,
        project: ProjectId,
        snapshot: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().connected() {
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
                        let worktree = WorktreeRef { project, path };
                        if !this.tells_of(&worktree) {
                            this.select_worktree(worktree, cx);
                            this.toast(format!("Restored {name}"), None, cx);
                        }
                    }
                    ActResult::Done { .. } => {}
                    ActResult::Rejected { reason } => {
                        // Whether it still can be is asked again.
                        this.automations.removed = None;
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

    /// The toasts, newest at the bottom, over the main area's bottom right,
    /// off the line under the diff, which has buttons there.
    pub(super) fn toast_stack(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let mut shown = self.toasts.toasts.iter().peekable();
        shown.peek()?;
        let tray = (self.shown_changes()).map_or(px(0.), |view| view.read(cx).tray_height());
        let bottom = style::r(12.).to_pixels(window.rem_size()) + tray;
        let cards = shown.map(|t| {
            let id = t.id;
            let opacity = match t.leaving {
                Some(at) => 1. - chasm_ui::fade::fade_in(at, window),
                None => chasm_ui::fade::fade_in(t.shown, window),
            };
            let live = t.leaving.is_none();
            let action = (t.action.as_ref()).map(|(label, _)| {
                toast::action(("toast-action", id), None, label.clone(), live).when(live, |b| {
                    b.relative()
                        .children(crate::dev_control::maybe_target(|| "toast-action"))
                        .debug_selector(|| "toast-action".to_owned())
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
            div().absolute().right(style::r(12.)).bottom(bottom).child(
                div()
                    .id("toasts")
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(style::r(6.))
                    .occlude()
                    .child(chasm_ui::float::mark())
                    .on_hover(
                        cx.listener(|this, hovered: &bool, _, cx| this.hold_toasts(*hovered, cx)),
                    )
                    .children(cards),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::sidebar_view::tests::{index_events, mount};
    use crate::shell::tests::workspace_events;

    #[gpui::test]
    fn same_name_removals_keep_one_restore_per_project_and_snapshot(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = mount(cx);
        let cx = &mut cx;
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, vec![]), cx);
            hub.apply_events(workspace, cx);
        });

        shell.update(cx, |shell, cx| {
            for (project, snapshot) in [("a", "1"), ("b", "1"), ("a", "2"), ("b", "1")] {
                shell.toast(
                    "Removed docs",
                    Some(ToastAction::Restore {
                        project: ProjectId(project.into()),
                        snapshot: snapshot.into(),
                        name: "docs".into(),
                    }),
                    cx,
                );
            }
            let ids: Vec<_> = shell
                .toasts
                .toasts
                .iter()
                .filter(|t| t.leaving.is_none())
                .map(|t| t.id)
                .collect();
            assert_eq!(ids.len(), 3);
            for id in ids {
                shell.take_toast_action(id, cx);
            }
        });
        hub.read_with(cx, |hub, _| {
            let restored: Vec<_> = hub
                .acted()
                .iter()
                .filter_map(|(_, action)| match action {
                    Action::RestoreWorktree { project, snapshot } => {
                        Some((project.0.as_str(), snapshot.as_str()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(restored, [("a", "1"), ("a", "2"), ("b", "1")]);
        });
    }

    #[gpui::test]
    fn the_undo_key_takes_the_newest_undo_toast(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = mount(cx);
        let cx = &mut cx;
        cx.update(|_, cx| crate::shell::bind_static(cx));
        let session: SessionId = format!("{:026}", 1).parse().unwrap();
        shell.update_in(cx, |s, w, cx| {
            s.toast("Note removed", Some(ToastAction::RestoreNotes(session)), cx);
            s.toast(
                "2 notes removed",
                Some(ToastAction::RestoreNotes(session)),
                cx,
            );
            s.toast("Updated", Some(ToastAction::WhatsNew), cx);
            w.focus(&s.focus, cx);
        });
        let live = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |s, _| {
                (s.toasts.toasts.iter())
                    .filter(|t| t.leaving.is_none())
                    .map(|t| t.text.to_string())
                    .collect::<Vec<_>>()
            })
        };
        for left in [&["Note removed", "Updated"][..], &["Updated"], &["Updated"]] {
            cx.simulate_keystrokes(chasm_editor::secondary!("z"));
            assert_eq!(live(cx), left);
        }
    }
}
