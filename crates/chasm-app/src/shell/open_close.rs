//! Opening and closing what the sidebar lists: a repository or worktree,
//! a project, and a worktree's shell.

use super::*;

impl Shell {
    /// Opens a new shell in a new tab of `worktree`, and shows it.
    pub(super) fn new_shell(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        self.layout(
            LayoutAction::Place {
                target: workspace::target(&worktree),
                resource: PlaceResource::Shell { cwd: None },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
            cx,
        );
        self.select_worktree(worktree, cx);
    }

    /// The main worktree of `project`, where its menu starts things.
    pub(super) fn main_worktree(&self, project: &ProjectId) -> Option<WorktreeRef> {
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        let main = group.worktrees.iter().find(|w| w.main)?;
        Some(WorktreeRef {
            project: project.clone(),
            path: main.path.clone(),
        })
    }

    /// What closing `project` would do now.
    pub(super) fn closing(&self, project: &ProjectId, cx: &App) -> Closing {
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let focus = self.all_projects(cx);
        let agents = (focus.projects.iter())
            .find(|p| p.group.id == *project)
            .map_or_else(Vec::new, |p| p.agents());
        Closing::plan(&self.model, view, project, &agents)
    }

    /// Closes `project`, asking first when it ends an agent at work or
    /// waiting on the user, or a shell running a command.
    pub(super) fn close_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint(
                "chasmd isn't connected; the project can't be closed now.",
                cx,
            );
        }
        let closing = self.closing(&project, cx);
        if closing.summary().is_none() {
            return self.hint("The project has nothing to close.", cx);
        }
        let ends: Vec<String> = [
            closing.interrupts().map(|what| format!("{what}.")),
            match closing.running.as_slice() {
                [] => None,
                [one] => Some(format!("{one} is still running.")),
                many => Some(format!("{} are still running.", many.join(", "))),
            },
        ]
        .into_iter()
        .flatten()
        .collect();
        if ends.is_empty() {
            return self.close(&project, cx);
        }
        let name = (self.model.projects.iter())
            .find(|p| p.id == project)
            .map_or_else(|| "the project".to_owned(), |p| p.name.clone());
        self.pending_sheet = Some(PendingSheet::CloseProject {
            project,
            name,
            ends,
        });
        cx.notify();
    }

    /// Settles the agents of `project` whatever they are doing, and
    /// closes its tabs and shells. The sidebar stops listing it once that
    /// leaves it no live work.
    pub(super) fn close(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        // As it is now: something may have started while it asked. Its
        // tabs close before the settles, which take their agents' panes
        // out of the tabs, and a close of a changed tab is refused.
        let closing = self.closing(project, cx);
        for (worktree, window, panes) in &closing.tabs {
            self.ops
                .push_close(workspace::target(worktree), *window, panes.clone());
        }
        self.send_layout(cx);
        for terminal in &closing.shells {
            self.close_shell(*terminal, cx);
        }
        for session in &closing.settle {
            self.focus_act(*session, FocusOp::Close, cx);
        }
        if !self.leaving.contains(project) {
            self.leaving.push(project.clone());
        }
        // Away from a project that is closing, as removing one does.
        if self.current_project().as_ref() == Some(project)
            && let Some(next) = self.last_project(cx)
        {
            self.switch_project(next, cx);
        }
        cx.notify();
    }

    /// Opens a shell in the main worktree of the repository holding
    /// `path`, once chasmd has it as a project.
    pub(super) fn open_repo(&mut self, path: String, opens: Opens, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        let action = Action::OpenProject { path };
        self.opening = Some((self.act_then(action, cx, Self::project_opened), opens));
    }

    /// Sets git up in folder project `project`'s folder, which then is a
    /// git project; a toast or the banner says how it went.
    pub(super) fn set_up_git(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        let Some(group) = (self.model.projects.iter())
            .find(|p| p.id == *project && p.kind == ProjectKind::Folder)
        else {
            return;
        };
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; git can't be set up now.", cx);
        }
        if self.setting_up.is_some() {
            return;
        }
        self.setting_up = Some(project.clone());
        let name = group.name.clone();
        let action = Action::CreateProject {
            path: group.root.clone(),
            init: true,
        };
        self.hint(format!("Setting up git in {name}…"), cx);
        self.act_then(action, cx, move |this, _, result, cx| {
            this.setting_up = None;
            this.hint = None;
            match result {
                ActResult::Rejected { reason } => {
                    this.notice = Some(Notice::Failed(format!(
                        "Couldn't set up git in {name}: {}",
                        describe(&reason)
                    )))
                }
                ActResult::Done { .. } => this.toast(
                    format!("Set up git in {name}: git init and an empty first commit"),
                    None,
                    cx,
                ),
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Opens a shell, or an agent as ⌃T does, in a new tab of `worktree`,
    /// and shows it.
    pub(super) fn open_in(&mut self, worktree: WorktreeRef, opens: Opens, cx: &mut Context<Self>) {
        match opens {
            Opens::Shell => self.new_shell(worktree, cx),
            Opens::Agent => {
                self.commit_rename(cx);
                self.place_agent(worktree.clone(), cx);
                // Shown even when already selected: History may cover it.
                self.select_worktree(worktree, cx);
            }
        }
    }

    pub(super) fn close_shell(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.closing.values().any(|t| *t == terminal) {
            return;
        }
        let action = Action::CloseTerminal { terminal };
        let id = self.act_then(action, cx, Self::terminal_closed);
        self.closing.insert(id, terminal);
        cx.notify();
    }
}
