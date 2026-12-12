//! Recovery for conversations left in a former checkout.

use super::*;
use chasm_protocol::FormerCheckout;

#[derive(Clone, PartialEq)]
pub(super) enum Confirmation {
    Recreate(WorktreeRef, String),
    Archive(WorktreeRef, Vec<SessionId>),
}

impl Shell {
    pub(super) fn former_checkout(&self) -> Option<(&ProjectId, &FormerCheckout)> {
        let session = self.loose?.agent()?;
        let row = self.model.agent(session)?;
        if row.worktree.is_some() || row.archived() {
            return None;
        }
        let project = self
            .model
            .projects
            .iter()
            .find(|p| Some(&p.id) == row.project.as_ref())?;
        let origin = project
            .former
            .iter()
            .find(|f| f.sessions.contains(&session))?;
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
        }
        let sessions: Vec<_> = f
            .sessions
            .iter()
            .copied()
            .filter(|id| {
                self.model.agent(*id).is_some_and(|a| {
                    a.project.as_ref() == Some(project)
                        && a.worktree.is_none()
                        && a.disposition.is_none()
                        && a.side_chat_of.is_none()
                })
            })
            .collect();
        if sessions.len() > 1
            && sessions.iter().all(|id| {
                let ctx = self.actions_shown.sidebar.menu_ctx(*id, true);
                self.model.agent(*id).is_some_and(|a| {
                    !matches!(a.status, chasm_protocol::SessionStatus::New {})
                        && menu::can_archive(a, ctx)
                })
            })
        {
            options.push(Confirmation::Archive(worktree, sessions));
        }
        options
    }

    fn confirm_recovery(&mut self, choice: Confirmation, cx: &mut Context<Self>) {
        if self.recovery.take() != Some(choice.clone())
            || !self.recovery_options(cx).contains(&choice)
        {
            cx.notify();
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
                self.act_then(
                    Action::RecreateWorktree { worktree, branch },
                    cx,
                    |this, _, result, cx| {
                        match result {
                            ActResult::Done { .. } => this.toast("Checkout recreated", None, cx),
                            ActResult::Rejected { reason } => {
                                this.notice = Some(Notice::Failed(format!(
                                    "Couldn't recreate checkout: {}",
                                    describe(&reason)
                                )));
                            }
                        }
                        cx.notify();
                    },
                );
            }
        }
        cx.notify();
    }

    pub(super) fn checkout_notice(&self, cx: &Context<Self>) -> Option<Div> {
        let (_, f) = self.former_checkout()?;
        let path = f.path.clone();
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
                        "Check out {branch} at {path}? Only committed files will be available."
                    ),
                ),
                Confirmation::Archive(_, ids) => (
                    "Archive",
                    format!(
                        "Archive {} sessions from {path}? You can undo this.",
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
                    Confirmation::Archive(_, ids) if ids.len() == 2 => {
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
            let display = crate::paths::tilde(&path);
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
