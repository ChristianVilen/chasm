//! Projects as the sidebar's own list: kept while they have no live work,
//! in the user's order, and gone to from their headings.
//!
//! The list is the `projects` of the sidebar's [`Folds`], kept in the
//! profile's `ui_state`. A project joins it, last, when it first has live
//! work, and leaves it only when removed, which a project with live work
//! doesn't offer.

use super::*;
use crate::prefix::Cmd;
use crate::sidebar::folds::{Click, DropAt};

impl Shell {
    /// The IDs of the projects the sidebar lists out of focus mode, in
    /// its order.
    fn listed_projects(&self, cx: &App) -> Vec<ProjectId> {
        let listed = self.all_projects(cx);
        (listed.projects.iter())
            .map(|p| p.group.id.clone())
            .collect()
    }

    /// Whether the sidebar lists `project` with no live work.
    fn project_empty(&self, project: &ProjectId, cx: &App) -> bool {
        (self.all_projects(cx).projects.iter()).any(|p| p.group.id == *project && p.empty)
    }

    /// Keeps every project with live work listed from now on, once the
    /// window knows its profile's projects and tabs.
    pub(super) fn keep_live_projects(&mut self, cx: &mut Context<Self>) {
        if !self.workspace_loaded || !self.loaded || self.switch_pending() {
            return;
        }
        let live: Vec<ProjectId> = (self.all_projects(cx).projects.iter())
            .filter(|p| !p.empty)
            .map(|p| p.group.id.clone())
            .collect();
        if self.folds.keep(live) {
            self.ui_dirty = true;
            self.save_ui_state(cx);
            cx.notify();
        }
    }

    /// A click on `project`'s heading, as the profile's
    /// [`Click`] has it.
    pub(super) fn project_clicked(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let overview = match self.folds.click {
            Click::Resume => false,
            Click::Overview => true,
            Click::Hybrid => self.project_empty(&project, cx),
        };
        if overview {
            return self.open_overview(project, window, cx);
        }
        self.close_history(cx);
        self.switch_project(project, cx);
    }

    /// Moves `project` a place up the sidebar, or down.
    pub(super) fn step_project(&mut self, project: &ProjectId, down: bool, cx: &mut Context<Self>) {
        let listed = self.listed_projects(cx);
        if self.folds.step(&listed, project, down) {
            self.ui_dirty = true;
            self.save_ui_state(cx);
            cx.notify();
        }
    }

    /// A dragged project is over where `at` says it would land.
    pub(super) fn project_dragged(&mut self, at: Option<DropAt>, cx: &mut Context<Self>) {
        if self.project_drop != at {
            self.project_drop = at;
            cx.notify();
        }
    }

    /// `project` was let go: it lands where the drag was last over, else
    /// at `fallback`.
    pub(super) fn project_dropped(
        &mut self,
        project: ProjectId,
        fallback: DropAt,
        cx: &mut Context<Self>,
    ) {
        let at = self.project_drop.take().unwrap_or(fallback);
        let listed = self.listed_projects(cx);
        if self.folds.move_to(&listed, &project, &at) {
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
        cx.notify();
    }

    /// Stops listing `project`, which has no live work, and goes to the
    /// project visited before it if it was the one in view.
    pub(super) fn remove_from_sidebar(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.project_empty(&project, cx) {
            return self.hint("Close the project first: it has agents or shells.", cx);
        }
        let name = (self.model.projects.iter())
            .find(|p| p.id == project)
            .map_or_else(String::new, |p| p.name.clone());
        let next = (self.current_project().as_ref() == Some(&project))
            .then(|| self.last_project(cx))
            .flatten();
        if self.overview.as_ref().is_some_and(|o| o.project == project) {
            self.close_history(cx);
        }
        if self.folds.forget(&project) {
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
        if let Some(next) = next {
            self.switch_project(next, cx);
        }
        self.hint(format!("Removed {name} from the sidebar."), cx);
        cx.notify();
    }

    /// Changes what a click on a project's heading shows, and says what.
    pub(super) fn cycle_project_click(&mut self, cx: &mut Context<Self>) {
        self.folds.click = self.folds.click.next();
        self.ui_dirty = true;
        self.save_ui_state(cx);
        self.hint(
            format!("Project click → {}", self.folds.click.describe()),
            cx,
        );
        cx.notify();
    }

    /// Why a command on the project in view can't run.
    pub(super) fn project_blocked(&self, cmd: Cmd, cx: &App) -> Option<&'static str> {
        let Some(project) = self.current_project() else {
            return Some("No project is in view.");
        };
        if !self.listed_projects(cx).contains(&project) {
            return Some("The sidebar doesn't list the project in view.");
        }
        match cmd {
            Cmd::StepProject { .. } if self.focus_model(cx).focused => {
                Some("Show all projects to reorder them.")
            }
            Cmd::RemoveProject if !self.project_empty(&project, cx) => {
                Some("Close the project first: it has agents or shells.")
            }
            _ => None,
        }
    }
}
