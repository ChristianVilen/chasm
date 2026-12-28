//! Opening and closing what the sidebar lists: a repository or worktree,
//! a project, and a worktree's shell.

use std::collections::BTreeSet;

use super::*;
use crate::actions::draft::Readiness;
use chasm_protocol::ProjectClosePlan;

fn close_drafts(plan: &ProjectClosePlan) -> BTreeSet<SessionId> {
    plan.agents
        .iter()
        .chain(&plan.side_chats)
        .copied()
        .chain(plan.tabs.iter().flat_map(|tab| &tab.panes).filter_map(
            |(_, binding)| match binding {
                Binding::Agent { session } => Some(*session),
                Binding::Terminal { .. } => None,
            },
        ))
        .collect()
}

impl Shell {
    /// Opens a new shell in a new tab of `worktree`, and shows it.
    pub(super) fn new_shell(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.new_shell_at(worktree, None, cx);
    }

    /// Opens a shell in a new tab of `worktree`, in `cwd` or at its root.
    pub(super) fn new_shell_at(
        &mut self,
        worktree: WorktreeRef,
        cwd: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        if !self.lists_current(cx) {
            return;
        }
        self.place_shell(&worktree, cwd, cx);
        self.select_worktree(worktree, cx);
        self.type_in_newest(cx);
    }

    /// Opens a shell in a new tab of `worktree`, which stays out of view
    /// unless it is the selected one.
    pub(super) fn place_shell(
        &mut self,
        worktree: &WorktreeRef,
        cwd: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.layout(
            LayoutAction::Place {
                target: workspace::target(worktree),
                resource: PlaceResource::Shell { cwd },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
            cx,
        );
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
            return self.close(project, closing.plan, cx);
        }
        let name = (self.model.projects.iter())
            .find(|p| p.id == project)
            .map_or_else(|| "the project".to_owned(), |p| p.name.clone());
        self.pending_sheet = Some(PendingSheet::CloseProject {
            project,
            plan: Box::new(closing.plan),
            name,
            ends,
        });
        cx.notify();
    }

    /// How many automations work in `project` and aren't paused.
    pub(super) fn automations_of(&self, project: &ProjectId) -> usize {
        let of = |a: &&chasm_protocol::AutomationRow| a.project == *project && a.paused.is_none();
        self.all.automations.iter().filter(of).count()
    }

    /// Saves the affected drafts before sending the confirmed plan.
    pub(super) fn close(
        &mut self,
        project: ProjectId,
        plan: ProjectClosePlan,
        cx: &mut Context<Self>,
    ) {
        if self.project_close.is_some() {
            return self.hint("A project close is waiting for drafts to save.", cx);
        }
        self.actions.update(cx, |actions, cx| {
            for session in close_drafts(&plan) {
                actions.flush(session, cx);
            }
        });
        self.project_close = Some((project, plan));
        self.send_project_close(cx);
    }

    pub(super) fn send_project_close(&mut self, cx: &mut Context<Self>) {
        let Some((_, plan)) = &self.project_close else {
            return;
        };
        let actions = self.actions.read(cx);
        let mut waiting = false;
        let mut blocked = None;
        for session in close_drafts(plan) {
            match actions.readiness(session) {
                Readiness::Ready => {}
                Readiness::Waiting => waiting = true,
                Readiness::Blocked(reason) => blocked = Some(reason),
            }
        }
        if !self.hub.read(cx).state().can_act() {
            blocked = Some("chasmd isn't connected");
        }
        if let Some(reason) = blocked {
            self.project_close = None;
            self.notice = Some(Notice::Failed(format!(
                "Couldn't close the project: {reason}"
            )));
            cx.notify();
            return;
        }
        if waiting {
            return;
        }
        let Some((project, plan)) = self.project_close.take() else {
            return;
        };
        self.submit_project_close(project, Some(plan), cx);
    }

    pub(super) fn submit_project_close(
        &mut self,
        project: ProjectId,
        plan: Option<ProjectClosePlan>,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .model
            .projects
            .iter()
            .find(|p| p.id == project)
            .map_or_else(|| "the project".to_owned(), |p| p.name.clone());
        let next = (self.current_project().as_ref() == Some(&project))
            .then(|| self.last_project(cx))
            .flatten();
        let removing_empty = plan.is_none();
        let go_on = crate::close_project::automations_go_on(self.automations_of(&project));
        let action = match plan {
            Some(plan) => Action::CloseProject {
                project: project.clone(),
                plan,
            },
            None => Action::RemoveSidebarProject {
                project: project.clone(),
            },
        };
        self.notice = None;
        self.act_then(action, cx, move |this, _, result, cx| {
            match result {
                ActResult::Rejected { reason } => {
                    this.notice = Some(Notice::Failed(format!(
                        "Couldn't close {name}: {}",
                        describe(&reason)
                    )));
                }
                ActResult::Done { .. } => {
                    if this.current_project().as_ref() == Some(&project)
                        && let Some(next) = next
                    {
                        this.switch_project(next, cx);
                    }
                    let did = match removing_empty {
                        true => Some(format!("Removed {name} from the sidebar.")),
                        false => go_on.is_some().then(|| format!("Closed {name}.")),
                    };
                    if let Some(did) = did {
                        let said: Vec<_> = [did].into_iter().chain(go_on).collect();
                        this.hint(said.join(" "), cx);
                    }
                }
            }
            cx.notify();
        });
    }

    /// Run the picker action once chasmd has registered the project at `path`.
    pub(super) fn open_repo(&mut self, path: String, opens: Opens, cx: &mut Context<Self>) {
        if !self.lists_current(cx) {
            return;
        }
        let action = Action::OpenProject { path };
        let id = self.act_then(action, cx, Self::project_opened);
        self.opening = Some((id, opens));
        match opens {
            Opens::Shell => self.await_terminal(id, cx),
            Opens::Agent | Opens::Project => self.await_chat(
                Some(id),
                ChatAhead::of("Opening the project…"),
                Spot::Tab,
                cx,
            ),
        }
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

    /// Open a project, or explicitly request a new shell or agent tab.
    pub(super) fn open_in(&mut self, worktree: WorktreeRef, opens: Opens, cx: &mut Context<Self>) {
        if opens == Opens::Project {
            let view = match self.hub.read(cx).view(&self.workspace) {
                Some((View::Workspace(view), _)) => Some(view),
                _ => None,
            };
            match visits::open(
                &worktree,
                self.visits.get(&worktree.project),
                &self.model,
                view,
            ) {
                Some(Resume::Show(selection)) => {
                    self.goes_to(selection, None);
                    return self.show(selection, cx);
                }
                Some(Resume::Worktree(w)) => {
                    if let Some(active) = self.active_in(&w, cx) {
                        self.goes_to(active, Some(&w));
                    }
                    return self.select_worktree(w, cx);
                }
                None => {}
            }
        }
        match opens {
            Opens::Shell => self.new_shell(worktree, cx),
            Opens::Agent | Opens::Project => {
                self.commit_rename(cx);
                self.place_agent(worktree, cx);
            }
        }
    }

    pub(super) fn close_shell(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        if !self.lists_current(cx) || self.closing.values().any(|t| *t == terminal) {
            return;
        }
        let action = Action::CloseTerminal { terminal };
        let id = self.act_then(action, cx, Self::terminal_closed);
        self.closing.insert(id, terminal);
        cx.notify();
    }
}
