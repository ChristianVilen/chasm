//! Projects as the sidebar's own list: kept while they have no live work,
//! in the user's order, and gone to from their headings; and the past
//! sessions a worktree without tabs offers to continue.
//!
//! The list is chasmd's (the `Workspace` topic's `sidebar_projects`); the
//! window asks it to keep a project when it first has live work, to move
//! one, and to remove one when it is closed or has no live work and the
//! user removes it.

use chasm_protocol::{FetchBody, FetchReq, HistoryFilter, HistoryHit, HistoryScope};

use super::*;
use crate::prefix::Cmd;
use crate::sidebar::folds::DropAt;
use chasm_protocol::{Action, SidebarPlace};

/// The past sessions a worktree without tabs lists.
const RECENT: u32 = 6;

/// A project's latest past sessions, for its worktrees without tabs.
pub(super) struct Recent {
    project: ProjectId,
    /// Newest first; none until chasmd lists them.
    hits: Vec<HistoryHit>,
}

impl Recent {
    /// What the pane draws of it.
    pub fn stamp(&self) -> (ProjectId, usize) {
        (self.project.clone(), self.hits.len())
    }
}

/// The innermost of `roots` that `cwd` is in.
fn innermost<'a>(roots: impl Iterator<Item = &'a str>, cwd: &str) -> Option<&'a str> {
    roots
        .filter(|root| {
            let root = root.trim_end_matches('/');
            cwd.strip_prefix(root)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .max_by_key(|root| root.len())
}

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

    /// Asks chasmd to keep every project with live work in the sidebar from
    /// now on, those being closed excepted. chasmd lists a new one last, so
    /// what two windows ask for does not undo each other's order.
    pub(super) fn keep_live_projects(&mut self, cx: &mut Context<Self>) {
        if !self.workspace_loaded || !self.loaded || self.switch_pending() {
            return;
        }
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view.sidebar_projects.clone(),
            _ => return,
        };
        if !self.hub.read(cx).state().can_act() {
            self.keeping.clear();
            return;
        }
        let live: Vec<ProjectId> = (self.all_projects(cx).projects.iter())
            .filter(|p| !p.empty)
            .map(|p| p.group.id.clone())
            .collect();
        // A closed project is let go once nothing of it lives: it stays
        // listed until then, so no window lists it again meanwhile.
        let (leaving, gone): (Vec<ProjectId>, Vec<ProjectId>) =
            (self.leaving.drain(..)).partition(|id| live.contains(id));
        self.leaving = leaving;
        for project in gone {
            self.forget_project(project, cx);
        }
        let missing: Vec<ProjectId> = live
            .into_iter()
            .filter(|id| !view.contains(id) && !self.leaving.contains(id))
            .collect();
        if missing.is_empty() {
            self.keeping.clear();
            return;
        }
        // Asked once, until chasmd's list changes.
        if self.keeping == missing {
            return;
        }
        self.keeping = missing.clone();
        self.hub.update(cx, |hub, _| {
            hub.act(Action::KeepSidebarProjects { projects: missing })
        });
    }

    /// A click on `project`'s heading goes back to where the user was in
    /// it, as the project switcher does.
    pub(super) fn project_clicked(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.clicked = Some((project.clone(), std::time::Instant::now()));
        self.close_history(cx);
        self.switch_project(project, cx);
    }

    /// Whether `project`'s heading was clicked just now, the click that
    /// is taking the window there.
    pub(super) fn heading_clicked(&self, project: &ProjectId) -> bool {
        const WHILE_GOING: std::time::Duration = std::time::Duration::from_secs(1);
        self.clicked
            .as_ref()
            .is_some_and(|(id, at)| id == project && at.elapsed() < WHILE_GOING)
    }

    /// A double click on `project`'s heading folds it, or unfolds it, as
    /// it was before the click that went to it.
    pub(super) fn project_flipped(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        // Nothing is under a heading alone to fold.
        if self
            .all_projects(cx)
            .projects
            .iter()
            .any(|p| p.group.id == project && p.bare())
        {
            return;
        }
        self.clicked = None;
        let folded = self.folds.is_folded(&project);
        self.folds.set_folded(&project, !folded);
        self.ui_dirty = true;
        self.save_ui_state(cx);
        cx.notify();
    }

    /// Asks chasmd for the latest past sessions of the project whose
    /// worktree shows without tabs, once each time one does.
    pub(super) fn want_recent(&mut self, cx: &mut Context<Self>) {
        let project = match (&self.worktree, &self.tab, self.loose) {
            (Some(worktree), None, None) if self.history.is_none() => worktree.project.clone(),
            _ => {
                self.recent = None;
                return;
            }
        };
        if self.recent.as_ref().is_some_and(|r| r.project == project) {
            return;
        }
        // Not before chasmd has listed the project, or an empty answer
        // would be kept for it.
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        let group = Some(group);
        // Its worktrees' sessions; a folder project's folder holds only
        // its own.
        let roots: Vec<String> = (group.into_iter())
            .flat_map(|p| p.worktrees.iter().map(|w| w.path.clone()))
            .collect();
        let exact = match group {
            Some(p) if p.kind.is_folder() => roots.clone(),
            _ => Vec::new(),
        };
        let what = FetchReq::BrowseHistory {
            query: String::new(),
            filter: HistoryFilter {
                scope: Some(HistoryScope {
                    include: roots,
                    exact,
                    ..HistoryScope::default()
                }),
                profile: self.profile.clone(),
                ..HistoryFilter::default()
            },
            after: None,
            limit: RECENT,
        };
        let this = cx.weak_entity();
        let asked = project.clone();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this: &mut Self, _, body, cx| {
                if let (Some(recent), Ok(FetchBody::BrowseHistory { hits, .. })) =
                    (&mut this.recent, body)
                    && recent.project == asked
                {
                    recent.hits = hits;
                    cx.notify();
                }
            })
        });
        self.recent = Some(Recent {
            project,
            hits: Vec::new(),
        });
    }

    /// The past sessions a worktree of `project` without tabs offers to
    /// continue, each with the branch it ran in; nothing until chasmd
    /// lists some.
    pub(super) fn recent_sessions(&self, project: &ProjectId, cx: &Context<Self>) -> Option<Div> {
        let recent =
            (self.recent.as_ref()).filter(|r| r.project == *project && !r.hits.is_empty())?;
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        let now = sidebar::now_ms();
        let faint = |text: String| {
            div()
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(text))
        };
        let lines = recent.hits.iter().enumerate().map(|(n, hit)| {
            let title = match hit.title.trim() {
                "" => sidebar::model::UNTITLED.to_owned(),
                t => t.lines().next().unwrap_or_default().to_owned(),
            };
            let branch = (hit.cwd.as_deref())
                .and_then(|cwd| innermost(group.worktrees.iter().map(|w| w.path.as_str()), cwd))
                .and_then(|path| group.worktrees.iter().find(|w| w.path == path))
                .map_or_else(String::new, |w| w.label.clone());
            let hit = hit.clone();
            div()
                .id(SharedString::from(format!("recent-session-{n}")))
                .h(style::r(30.))
                .px(style::r(10.))
                .flex()
                .items_center()
                .gap(style::r(12.))
                .rounded(style::radius::R6)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .ty(style::ty::UI)
                        .text_color(style::text2())
                        .child(SharedString::from(title)),
                )
                .child(
                    faint(branch)
                        .max_w(style::r(160.))
                        .ty(style::ty::CAPTION.mono()),
                )
                .child(faint(crate::search::harness_name(hit.harness).to_owned()).w(style::r(56.)))
                .child(
                    faint(sidebar::ago(hit.last_ms, now))
                        .w(style::r(32.))
                        .flex()
                        .justify_end(),
                )
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.continue_hit(&hit, cx)),
                )
        });
        Some(
            div()
                .w_full()
                .max_w(style::r(620.))
                .px(style::r(24.))
                .pt(style::r(20.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(style::r(10.))
                        .pb(style::r(4.))
                        .ty(style::ty::CAPTION)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(style::faint())
                        .child(SharedString::from(format!(
                            "CONTINUE IN {}",
                            group.name.to_uppercase()
                        ))),
                )
                .children(lines),
        )
    }

    /// Moves `project` a place up the sidebar, or down.
    pub(super) fn step_project(&mut self, project: &ProjectId, down: bool, cx: &mut Context<Self>) {
        let listed = self.listed_projects(cx);
        if let Some(to) = crate::sidebar::folds::step_place(&listed, project, down) {
            self.move_in_sidebar(project.clone(), to, cx);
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
        if project != at.project {
            self.move_in_sidebar(project, at.place(), cx);
        }
        cx.notify();
    }

    /// Asks chasmd to move `project` in the sidebar's list.
    fn move_in_sidebar(&mut self, project: ProjectId, to: SidebarPlace, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; the project can't be moved now.", cx);
        }
        self.hub.update(cx, |hub, _| {
            hub.act(Action::MoveSidebarProject { project, to })
        });
    }

    /// Closes `project`; one with no live work has nothing to stop, so it
    /// is only taken out of the sidebar.
    pub(super) fn close_or_remove(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        match self.project_empty(&project, cx) {
            true => self.remove_from_sidebar(project, cx),
            false => self.close_project(project, cx),
        }
    }

    /// Asks chasmd to stop listing `project` in the sidebar. It isn't
    /// listed again until it has live work once more, and not while it is
    /// being closed.
    pub(super) fn forget_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.hub.update(cx, |hub, _| {
            hub.act(Action::RemoveSidebarProject { project })
        });
    }

    /// Stops listing `project`, which has no live work, and goes to the
    /// project visited before it if it was the one in view.
    pub(super) fn remove_from_sidebar(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint(
                "chasmd isn't connected; the project can't be removed now.",
                cx,
            );
        }
        if !self.project_empty(&project, cx) {
            return self.hint("Close the project first: it has agents or shells.", cx);
        }
        let name = (self.model.projects.iter())
            .find(|p| p.id == project)
            .map_or_else(String::new, |p| p.name.clone());
        let next = (self.current_project().as_ref() == Some(&project))
            .then(|| self.last_project(cx))
            .flatten();
        self.forget_project(project, cx);
        if let Some(next) = next {
            self.switch_project(next, cx);
        }
        self.hint(format!("Removed {name} from the sidebar."), cx);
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
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_past_session_belongs_to_the_innermost_worktree_it_ran_in() {
        let roots = ["/code/acme", "/code/acme/wt/login", "/code/acme-docs"];
        let of = |cwd| innermost(roots.into_iter(), cwd);
        assert_eq!(of("/code/acme"), Some("/code/acme"));
        assert_eq!(of("/code/acme/src"), Some("/code/acme"));
        assert_eq!(of("/code/acme/wt/login/src"), Some("/code/acme/wt/login"));
        // A sibling whose name only starts the same is another worktree.
        assert_eq!(of("/code/acme-docs/guide"), Some("/code/acme-docs"));
        assert_eq!(of("/code/other"), None);
    }
}
