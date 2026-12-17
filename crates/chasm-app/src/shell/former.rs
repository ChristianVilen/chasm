//! Recovery for conversations left in a former checkout.

use super::*;
use chasm_protocol::FormerCheckout;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Confirmation {
    Recreate(WorktreeRef, String),
    /// Restores the worktree from its snapshot, by ref.
    Restore(WorktreeRef, String),
    Archive(WorktreeRef, Vec<SessionId>),
}

impl Shell {
    /// A chat subscription may still be catching up when the worktree
    /// reappears. Never take focus back from a more recent selection.
    pub(super) fn resume_checkout(&mut self, cx: &mut Context<Self>) {
        if self.returning.is_none() || !self.hub.read(cx).state().can_act() {
            return;
        }
        if let Some((pick, worktree)) = self.returning.take()
            && self.loose == Some(pick)
            && !self.page_open()
            && self.model.selected_worktree(Some(pick)).as_ref() == Some(&worktree)
        {
            self.show(pick, cx);
        }
    }

    pub(super) fn former_checkout(&self) -> Option<(&ProjectId, &FormerCheckout)> {
        let session = self.loose?.agent()?;
        let w = self.model.origins.get(&session)?;
        let row = self.model.agent(session)?;
        if row.project.as_ref() != Some(&w.project) || row.worktree.is_some() || row.archived() {
            return None;
        }
        let project = self
            .model
            .projects
            .iter()
            .find(|p| Some(&p.id) == row.project.as_ref())?;
        let origin = project.former.iter().find(|f| f.path == w.path)?;
        Some((&project.id, origin))
    }

    fn recovery_options(&self, cx: &App) -> Vec<Confirmation> {
        let Some((project, f)) = self.former_checkout() else {
            return vec![];
        };
        if f.available || !self.hub.read(cx).state().can_act() {
            return vec![];
        }
        let worktree = WorktreeRef {
            project: project.clone(),
            path: f.path.clone(),
        };
        let mut options = vec![];
        if f.can_recreate
            && let Some(branch) = &f.branch
        {
            options.push(Confirmation::Recreate(worktree.clone(), branch.clone()));
        } else if let Some(snapshot) = &f.snapshot {
            options.push(Confirmation::Restore(worktree.clone(), snapshot.clone()));
        }
        let sessions: Vec<_> = f
            .sessions
            .iter()
            .copied()
            .filter(|id| {
                self.model.agent(*id).is_some_and(|a| {
                    let ctx = self.actions_shown.sidebar.menu_ctx(*id, true);
                    !matches!(a.status, chasm_protocol::SessionStatus::New {})
                        && menu::can_archive(a, ctx)
                        && a.project.as_ref() == Some(project)
                        && a.worktree.is_none()
                        && a.disposition.is_none()
                        && a.side_chat_of.is_none()
                })
            })
            .collect();
        if sessions.len() > 1 {
            options.push(Confirmation::Archive(worktree, sessions));
        }
        options
    }

    fn confirm_recovery(&mut self, choice: Confirmation, cx: &mut Context<Self>) {
        if self.recovery.take() != Some(choice.clone())
            || !self.recovery_options(cx).contains(&choice)
        {
            self.toast("Checkout changed. Review the available actions.", None, cx);
            return;
        }
        match choice {
            Confirmation::Archive(_, ids) => {
                let sessions = ids
                    .into_iter()
                    .map(|id| (id, sidebar::model::agent_name(self.model.agent(id))))
                    .collect();
                Actions::global(cx).update(cx, |a, cx| a.archive_group(sessions, cx));
            }
            Confirmation::Recreate(worktree, branch) => {
                self.bring_back(
                    Action::RecreateWorktree { worktree, branch },
                    ("Checkout recreated", "Couldn't recreate checkout"),
                    cx,
                );
            }
            Confirmation::Restore(worktree, snapshot) => {
                let action = Action::RestoreWorktree {
                    project: worktree.project,
                    snapshot,
                };
                self.bring_back(
                    action,
                    ("Worktree restored", "Couldn't restore worktree"),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Brings the selected session's checkout back with `action`, then
    /// sends the prompt waiting first in its queue, which resumes it there.
    fn bring_back(
        &mut self,
        action: Action,
        (done, failed): (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) {
        let session = self.loose.and_then(|s| s.agent());
        let next = self
            .loose_chat
            .as_ref()
            .and_then(|c| c.read(cx).next_queued(cx));
        self.act_then(action, cx, move |this, _, result, cx| {
            match result {
                ActResult::Done { .. } => {
                    this.toast(done, None, cx);
                    if let (Some(session), Some(prompt)) = (session, next) {
                        let send = Action::SendQueuedNow { session, prompt };
                        this.hub.update(cx, |hub, _| hub.act(send));
                    }
                }
                ActResult::Rejected { reason } => {
                    this.notice = Some(Notice::Failed(format!("{failed}: {}", describe(&reason))));
                }
            }
            cx.notify();
        });
    }

    pub(super) fn checkout_notice(&self, cx: &Context<Self>) -> Option<Div> {
        let (_, f) = self.former_checkout()?;
        let path = f.path.clone();
        let display = crate::paths::tilde(&path);
        let options = self.recovery_options(cx);
        let mut actions = div().flex().flex_wrap().gap(style::r(8.));
        let button =
            |id: &'static str, text: String| crate::toast::action(id, None, text.into(), true);
        let text = if let Some(choice) = self
            .recovery
            .as_ref()
            .filter(|c| options.contains(c))
            .cloned()
        {
            let (label, text) = match &choice {
                Confirmation::Recreate(_, branch) => (
                    "Recreate",
                    format!(
                        "Check out {branch} at {display}? Only committed files will be available."
                    ),
                ),
                Confirmation::Restore(..) => (
                    "Restore",
                    format!(
                        "Restore the worktree at {display} as it was when it was removed? \
                         This conversation goes on there."
                    ),
                ),
                Confirmation::Archive(_, ids) => (
                    "Archive",
                    format!(
                        "Archive {} eligible sessions from {display}? You can undo this.",
                        ids.len()
                    ),
                ),
            };
            actions = actions
                .child(
                    button("confirm-checkout", label.into()).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.confirm_recovery(choice.clone(), cx);
                        },
                    )),
                )
                .child(
                    button("cancel-checkout", "Cancel".into()).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.recovery = None;
                            cx.notify();
                        },
                    )),
                );
            text
        } else {
            for option in options {
                let (id, label) = match &option {
                    Confirmation::Recreate(..) => {
                        ("recreate-checkout", "Recreate worktree…".to_owned())
                    }
                    Confirmation::Restore(..) => {
                        ("restore-checkout", "Restore worktree…".to_owned())
                    }
                    Confirmation::Archive(_, ids) if ids.len() == 2 && f.sessions.len() == 2 => {
                        ("archive-checkout", "Archive both…".to_owned())
                    }
                    Confirmation::Archive(_, ids) => (
                        "archive-checkout",
                        format!("Archive {} sessions…", ids.len()),
                    ),
                };
                actions = actions.child(button(id, label).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.recovery = Some(option.clone());
                        cx.notify();
                    },
                )));
            }
            actions = actions.child(button("copy-checkout", "Copy path".into()).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                    this.toast("Path copied", None, cx);
                }),
            ));
            if f.available {
                format!("Folder available · Outside the worktree list · {display}")
            } else {
                let detail = if f.can_recreate {
                    "Recreate the checkout to send a follow-up."
                } else if f.snapshot.is_some() {
                    "Restore the worktree to send a follow-up."
                } else if f.branch.is_none() {
                    "The original branch is unknown."
                } else {
                    "You can still read this conversation."
                };
                format!("Checkout folder unavailable · {display}  {detail}")
            }
        };
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(style::r(4.))
                .px(style::r(16.))
                .py(style::r(8.))
                .border_t_1()
                .border_color(style::alpha(style::muted(), 0.25))
                .ty(style::ty::CAPTION)
                .text_color(if f.available {
                    style::muted()
                } else {
                    style::wait()
                })
                .child(text)
                .child(actions),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::sidebar_view::tests::{index_events, mount, rows};
    use chasm_protocol::SessionStatus;

    #[gpui::test]
    fn a_removed_checkout_with_a_snapshot_offers_its_restore(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut rows = rows(1, 0);
        let mut id = None;
        for row in &mut rows {
            if let Row::Session(s) = row {
                s.cwd = "/gone".into();
                s.project = None;
                s.status = SessionStatus::Idle {};
                id.get_or_insert(s.id);
            }
        }
        let id = id.unwrap();
        let Row::Project(p) = &mut rows[0] else {
            unreachable!()
        };
        let project = p.id.clone();
        p.former.push(FormerCheckout {
            path: "/gone".into(),
            branch: Some("topic".into()),
            available: false,
            removed: true,
            can_recreate: false,
            snapshot: Some("refs/chasm/removed/topic-1".into()),
            sessions: vec![id],
        });
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            shell.show(Selection::Agent(id), cx);
            let worktree = WorktreeRef {
                project,
                path: "/gone".into(),
            };
            assert_eq!(
                shell.recovery_options(cx),
                [Confirmation::Restore(
                    worktree,
                    "refs/chasm/removed/topic-1".into()
                )]
            );
        });
    }

    #[gpui::test]
    fn former_checkout_archives_only_the_eligible_subset(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut rows = rows(2, 0);
        let mut ids = Vec::new();
        for row in &mut rows {
            if let Row::Session(s) = row {
                s.cwd = "/gone".into();
                s.project = None;
                s.status = match ids.len() {
                    0 => SessionStatus::Blocked {},
                    1 => SessionStatus::New {},
                    _ => SessionStatus::Idle {},
                };
                ids.push(s.id);
            }
        }
        let Row::Project(p) = &mut rows[0] else {
            unreachable!()
        };
        p.former.push(FormerCheckout {
            path: "/gone".into(),
            branch: None,
            available: false,
            removed: false,
            can_recreate: false,
            snapshot: None,
            sessions: ids.clone(),
        });
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            shell.show(Selection::Agent(ids[0]), cx);
            let options = shell.recovery_options(cx);
            let [Confirmation::Archive(_, eligible)] = options.as_slice() else {
                panic!("expected only archive")
            };
            assert_eq!(eligible, &ids[2..]);
        });
    }
}
