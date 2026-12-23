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
use crate::chat::launch::Prefill;
use crate::prefix::Cmd;
use crate::sidebar::folds::{DropAt, TabDropAt, WorktreeDropAt};
use crate::sidebar::model::ProjectGroup;
use chasm_protocol::{Action, ProjectIcon, ProjectKind, SidebarPlace};

/// The past sessions a worktree without tabs lists.
const RECENT: u32 = 6;

/// The latest past sessions a worktree without tabs offers to continue:
/// a linked worktree's own, or for the main one, the whole project's.
pub(super) struct Recent {
    project: ProjectId,
    /// The linked worktree whose sessions these are; none for the
    /// project's.
    only: Option<String>,
    /// Newest first; none until chasmd lists them.
    hits: Vec<HistoryHit>,
}

impl Recent {
    /// What the pane draws of it.
    pub fn stamp(&self) -> (ProjectId, Option<String>, usize) {
        (self.project.clone(), self.only.clone(), self.hits.len())
    }

    fn of(&self, project: &ProjectId, only: Option<&str>) -> bool {
        self.project == *project && self.only.as_deref() == only
    }
}

/// The linked worktree whose own sessions `worktree`'s view lists: none
/// for the main worktree or a folder, which list the project's.
fn own_sessions(group: &ProjectGroup, worktree: &WorktreeRef) -> Option<String> {
    let w = group.worktrees.iter().find(|w| w.path == worktree.path)?;
    (!w.main && !w.folder && !group.kind.is_folder()).then(|| w.path.clone())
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

/// What a chat opened to give a project of `kind` an icon is filled in
/// with. Home's files are all of the user's, so no image is looked for
/// among them.
fn icon_prompt(kind: ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Git => {
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the repository, or make one."
        }
        ProjectKind::Folder => {
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the folder, or make one."
        }
        ProjectKind::Home => "Make an icon for Home in Chasm's sidebar.",
    }
}

impl Shell {
    /// Gives `project` `icon`, or without one lets it follow its
    /// repository's images.
    pub(super) fn set_project_icon(
        &mut self,
        project: ProjectId,
        icon: Option<ProjectIcon>,
        cx: &mut Context<Self>,
    ) {
        if self.hub.read(cx).state().can_act() {
            self.hub.update(cx, |hub, _| {
                hub.act(Action::SetProjectIcon { project, icon })
            });
        }
    }

    /// Opens a chat in `project`'s main checkout whose prompt, left for
    /// the user to send, asks for an icon.
    pub(super) fn ask_for_icon(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; no agent can start now.", cx);
        }
        let Some(main) = self.main_worktree(&project) else {
            return self.hint("The project has no main checkout to start an agent in.", cx);
        };
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        let prefill = Prefill {
            harness: None,
            model: None,
            effort: None,
            prompt: icon_prompt(group.kind).into(),
            worktree: false,
            issue: None,
            pull: None,
            send: false,
        };
        self.place_agent_with_intent(main, AgentIntent::Prefill(Rc::new(prefill)), cx);
    }

    /// Asks for an image file to be `project`'s icon.
    pub(super) fn choose_project_icon(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(chosen) = crate::folder_dialog::choose_file("Choose", cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(()) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(Notice::Failed("The file chooser didn't open.".into()));
                        cx.notify();
                    });
                    return;
                }
            };
            let Ok(read) = this.update(cx, |_, cx| {
                crate::sidebar::project_icon::readable(path.clone(), cx)
            }) else {
                return;
            };
            let readable = read.await;
            let _ = this.update(cx, |this, cx| {
                let path = path.to_string_lossy().into_owned();
                if readable {
                    this.set_project_icon(project, Some(ProjectIcon::Image { path }), cx);
                } else {
                    let path = crate::paths::tilde(&path);
                    let why = format!("Chasm can't show {path} as an icon. Choose an SVG, PNG, JPEG, WebP or ICO image under 4 MB.");
                    this.notice = Some(Notice::Failed(why));
                    cx.notify();
                }
            });
        })
        .detach();
    }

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
            && self.closing(project, cx).summary().is_none()
    }

    /// Asks chasmd to keep every project with live work in the sidebar from
    /// now on. chasmd lists a new one last, so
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
        let missing: Vec<ProjectId> = live.into_iter().filter(|id| !view.contains(id)).collect();
        if missing.is_empty() {
            self.keeping.clear();
            return;
        }
        // Asked once for the current view of the project's work.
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
        self.close_page(cx);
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

    /// Asks chasmd for the latest past sessions a worktree shown without
    /// tabs lists, once each time one does.
    pub(super) fn want_recent(&mut self, cx: &mut Context<Self>) {
        let worktree = match (&self.worktree, &self.tab, self.loose) {
            (Some(worktree), None, None) if !self.page_open() => worktree.clone(),
            _ => {
                self.recent = None;
                return;
            }
        };
        let project = worktree.project.clone();
        // Not before chasmd has listed the project, or an empty answer
        // would be kept for it.
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        let only = own_sessions(group, &worktree);
        if self
            .recent
            .as_ref()
            .is_some_and(|r| r.of(&project, only.as_deref()))
        {
            return;
        }
        // A linked worktree's sessions, else every worktree's; a folder
        // project's folder holds only its own.
        let roots: Vec<String> = match &only {
            Some(path) => vec![path.clone()],
            None => group.worktrees.iter().map(|w| w.path.clone()).collect(),
        };
        let exact = match group.kind.is_folder() {
            true => roots.clone(),
            false => Vec::new(),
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
        let (asked, asked_only) = (project.clone(), only.clone());
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this: &mut Self, _, body, cx| {
                if let (Some(recent), Ok(FetchBody::BrowseHistory { hits, .. })) =
                    (&mut this.recent, body)
                    && recent.of(&asked, asked_only.as_deref())
                {
                    recent.hits = hits;
                    cx.notify();
                }
            })
        });
        self.recent = Some(Recent {
            project,
            only,
            hits: Vec::new(),
        });
    }

    /// The past sessions `worktree`, shown without tabs, offers to
    /// continue: a linked worktree's own, or the project's, each with the
    /// branch it ran in. Nothing until chasmd lists some.
    pub(super) fn recent_sessions(
        &self,
        worktree: &WorktreeRef,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let project = &worktree.project;
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        let only = own_sessions(group, worktree);
        let recent = (self.recent.as_ref())
            .filter(|r| r.of(project, only.as_deref()) && !r.hits.is_empty())?;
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
                .when(only.is_none(), |row| {
                    row.child(
                        faint(branch)
                            .max_w(style::r(160.))
                            .ty(style::ty::CAPTION.mono()),
                    )
                })
                .child(faint(crate::harness::short_name(hit.harness).to_owned()).w(style::r(56.)))
                .child(
                    faint(sidebar::ago(hit.last_ms, now))
                        .w(style::r(32.))
                        .flex()
                        .justify_end(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.continue_hit(&hit, None, window, cx)
                }))
        });
        let heading = match &only {
            Some(_) => "CONTINUE HERE".to_owned(),
            None => format!("CONTINUE IN {}", group.name.to_uppercase()),
        };
        Some(
            super::worktree_log::section(heading)
                .child(super::worktree_log::card().children(lines)),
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
        if self.project_drop.as_ref() != Some(&at) {
            self.project_drop = Some(at);
            cx.notify();
        }
    }

    /// `project` was let go: it lands where the drag was last over, else
    /// at `fallback`, if anywhere.
    pub(super) fn project_dropped(
        &mut self,
        project: ProjectId,
        fallback: Option<DropAt>,
        cx: &mut Context<Self>,
    ) {
        let at = self.project_drop.take().unwrap_or(fallback);
        if let Some(at) = at.filter(|at| project != at.project) {
            self.move_in_sidebar(project, at.place(), cx);
        }
        cx.notify();
    }

    /// `worktree`'s card was let go among its project's: it lands where
    /// the drag was last over, else at `fallback`, and its project keeps
    /// that order.
    pub(super) fn worktree_dropped(
        &mut self,
        worktree: WorktreeRef,
        fallback: Option<WorktreeDropAt>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) = (self.worktree_drop.take().unwrap_or(fallback))
            .filter(|at| at.worktree.project == worktree.project)
        else {
            return;
        };
        let Some(group) = self
            .model
            .projects
            .iter()
            .find(|g| g.id == worktree.project)
        else {
            return;
        };
        let mut paths: Vec<(String, bool)> = (group.worktrees.iter())
            .map(|w| (w.path.clone(), w.main))
            .collect();
        let order = self
            .folds
            .worktrees
            .get(&worktree.project)
            .map(Vec::as_slice);
        crate::sidebar::folds::arrange(&mut paths, |(p, main)| (p, *main), order);
        if let Some(order) =
            crate::sidebar::folds::moved(&paths, &worktree.path, &at.worktree.path, at.after)
        {
            self.folds.worktrees.insert(worktree.project, order);
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
    }

    /// The line of `worktree`'s tab `window` was let go on its card, or
    /// its tab on the strip: the tab moves where the drag was last over,
    /// else to `fallback`.
    pub(super) fn tab_dropped(
        &mut self,
        worktree: WorktreeRef,
        window: WindowId,
        fallback: Option<TabDropAt>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) =
            (self.tab_drop.take().unwrap_or(fallback)).filter(|at| at.worktree == worktree)
        else {
            return;
        };
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; the tab can't be moved now.", cx);
        }
        let windows: Vec<WindowId> = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => (view.layouts.get(&worktree))
                .map(|l| l.windows.iter().map(|w| w.id).collect())
                .unwrap_or_default(),
            _ => return,
        };
        if let Some(before) = at.before(&windows, window) {
            let target = workspace::target(&worktree);
            self.layout(
                LayoutAction::MoveTab {
                    target,
                    window,
                    before,
                },
                cx,
            );
        }
    }

    /// Asks chasmd to move `project` in the sidebar's list.
    fn move_in_sidebar(&mut self, project: ProjectId, to: SidebarPlace, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint(
                "chasmd isn't connected; the project can't be moved now.",
                cx,
            );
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
        self.submit_project_close(project, None, cx);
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
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::tests::{acted, id, last_acted};
    use super::super::worktree_tests::{Start, check_form, created, facts, sent, shown};
    use super::*;
    use crate::sidebar::model::tests::{project, worktree};

    /// The draft of the chat that asking for an icon of a project of
    /// `kind` opens.
    fn asked_for_icon(cx: &mut TestAppContext, kind: ProjectKind) -> String {
        let (shell, cx) = shown(cx, Start::Placed);
        let mut row = project("p", "Repo", "/repo");
        if let Row::Project(p) = &mut row {
            p.kind = kind;
        }
        let rows = [row, worktree("p", "/repo", Some("main"), true)];
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build(&rows));
            shell.ask_for_icon(ProjectId("p".into()), cx);
        });
        cx.run_until_parked();
        let launch = sent(cx, Start::Placed);
        let (_, place) = last_acted(cx, |a| matches!(a, Action::Layout(_))).unwrap();
        assert!(
            matches!(&place, Action::Layout(LayoutAction::Place { target, .. })
                if target.worktree.path == "/repo"),
            "{place:?}"
        );
        created(cx, Start::Placed, launch);
        facts(cx);
        check_form(&shell, cx, 2, false);
        assert!(!starts(cx));
        shell.read_with(cx, |shell, _| assert!(shell.pending_prefills.is_empty()));
        cx.update(|_, cx| {
            let actions = crate::actions::Actions::global(cx);
            (actions.read(cx).draft(id(2))).map_or(String::new(), |d| d.text().to_owned())
        })
    }

    /// Whether a prompt was sent or a worktree made.
    fn starts(cx: &mut VisualTestContext) -> bool {
        (acted(cx).iter())
            .any(|(_, a)| matches!(a, Action::Send { .. } | Action::CreateWorktree { .. }))
    }

    #[gpui::test]
    fn asking_for_an_icon_fills_in_a_chat_in_the_main_checkout(cx: &mut TestAppContext) {
        assert_eq!(
            asked_for_icon(cx, ProjectKind::Git),
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the repository, or make one."
        );
    }

    #[gpui::test]
    fn asking_for_homes_icon_looks_for_no_image(cx: &mut TestAppContext) {
        assert_eq!(
            asked_for_icon(cx, ProjectKind::Home),
            "Make an icon for Home in Chasm's sidebar."
        );
    }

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
