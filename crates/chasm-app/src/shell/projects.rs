//! Projects as the sidebar's own list: kept while they have no live work,
//! in the user's order, and gone to from their headings; and the overview
//! page a heading can show in the main area.
//!
//! The list is the `projects` of the sidebar's [`Folds`], kept in the
//! profile's `ui_state`. A project joins it, last, when it first has live
//! work, and leaves it only when removed, which a project with live work
//! doesn't offer.

use chasm_protocol::{FetchBody, FetchReq, HistoryFilter, HistoryHit, HistoryScope, PrState};
use gpui::{FontWeight, KeyDownEvent, Stateful};

use super::*;
use crate::prefix::Cmd;
use crate::sidebar::folds::{Click, DropAt};
use crate::sidebar::model::{AgentRow, ProjectGroup, ShellRow, WorktreeGroup};

/// The past sessions an overview lists.
const RECENT: u32 = 6;

/// A project's overview page, while the main area shows it.
pub(super) struct Overview {
    pub project: ProjectId,
    /// The project's latest past sessions, once chasmd lists them.
    recent: Vec<HistoryHit>,
    focus: FocusHandle,
}

impl Overview {
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// What the pane draws of it: its project, its past sessions and the
    /// rows it lists, as of `rev`.
    pub fn stamp(&self, rev: u64) -> (ProjectId, usize, u64) {
        (self.project.clone(), self.recent.len(), rev)
    }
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

    /// Shows `project`'s overview page in the main area.
    pub(super) fn open_overview(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_open() || !self.model.projects.iter().any(|p| p.id == project) {
            return;
        }
        self.traversal = None;
        self.commit_rename(cx);
        self.close_history(cx);
        let group = self.model.projects.iter().find(|p| p.id == project);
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
                if let (Some(open), Ok(FetchBody::BrowseHistory { hits, .. })) =
                    (&mut this.overview, body)
                    && open.project == asked
                {
                    open.recent = hits;
                    cx.notify();
                }
            })
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overview = Some(Overview {
            project,
            recent: Vec::new(),
            focus,
        });
        self.refresh_status(cx);
        cx.notify();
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

    /// The overview page of the project it is open for.
    pub(super) fn overview_page(&self, open: &Overview, cx: &mut Context<Self>) -> Stateful<Div> {
        let cx: &Context<Self> = cx;
        let Some(group) = self.model.projects.iter().find(|p| p.id == open.project) else {
            return div()
                .id("project-overview")
                .flex_1()
                .child(placeholder("That project is gone."));
        };
        let can_act = self.hub.read(cx).state().can_act();
        let id = &group.id;
        let now = sidebar::now_ms();
        let agents: Vec<&AgentRow> = (group.worktrees.iter())
            .flat_map(|w| &w.agents)
            .chain(&group.loose)
            .filter(|a| !a.settled())
            .collect();
        let shells = (group.worktrees.iter().map(|w| w.shells.len())).sum::<usize>()
            + group.loose_shells.len();
        let needs = agents.iter().filter(|a| a.needs_you).count();
        let count = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        let mut facts = vec![crate::paths::tilde(&group.root)];
        match (agents.len(), shells) {
            (0, 0) => facts.push("no sessions".into()),
            (a, s) => {
                facts.extend((a > 0).then(|| count(a, "agent")));
                facts.extend((needs > 0).then(|| crate::sidebar::needs_text(needs)));
                facts.extend((s > 0).then(|| count(s, "shell")));
            }
        }
        facts.push(count(group.worktrees.len(), "worktree"));

        // Where Resume goes, if anywhere but the main worktree's empty
        // state.
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let resume = match visits::resume(id, self.visits.get(id), &self.model, view) {
            Some(Resume::Show(Selection::Agent(a))) => {
                Some(sidebar::model::agent_name(self.model.agent(a)))
            }
            Some(Resume::Show(Selection::Terminal(t))) => {
                Some(self.model.shell(t).map_or("shell", |s| s.name()).to_owned())
            }
            _ => None,
        };
        let act =
            |id: &'static str, label: String| button(id, label).when(!can_act, |b| b.opacity(0.5));
        let (p1, p2, p3, p4, p5) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let root = group.root.clone();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(resume.map(|what| {
                act("overview-resume", format!("Resume: {what} ↵")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.close_history(cx);
                        this.switch_project(p1.clone(), cx);
                    },
                ))
            }))
            .child(
                act("overview-agent", "New agent".into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(worktree) = this.main_worktree(&p2) {
                            this.close_history(cx);
                            this.place_agent(worktree, cx);
                        }
                    },
                )),
            )
            .child(
                act("overview-shell", "New shell".into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(worktree) = this.main_worktree(&p3) {
                            this.close_history(cx);
                            this.new_shell(worktree, cx);
                        }
                    },
                )),
            )
            .children(group.kind.is_git().then(|| {
                act("overview-worktree", "New worktree…".into()).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        let _ = &p4;
                        this.new_worktree(window, cx)
                    },
                ))
            }))
            .child(
                button("overview-editor", "Open in editor").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.open_worktree(&root, crate::sidebar::menu::OpenIn::Editor, cx)
                    },
                )),
            )
            .child(button("overview-history", "History").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    let _ = &p5;
                    this.close_history(cx);
                    this.open_history(window, cx)
                },
            )));

        let head = div()
            .flex()
            .flex_col()
            .gap(style::r(4.))
            .child(
                div()
                    .ty(style::ty::TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(SharedString::from(group.name.clone())),
            )
            .child(
                div()
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(SharedString::from(facts.join("  ·  "))),
            );

        // Worktrees with agents or shells first, as the sidebar has them.
        let (busy, quiet): (Vec<&WorktreeGroup>, Vec<&WorktreeGroup>) = (group.worktrees.iter())
            .partition(|w| w.agents.iter().any(|a| !a.settled()) || !w.shells.is_empty());
        let worktrees = (busy.into_iter().chain(quiet))
            .map(|w| self.overview_worktree(group, w, now, cx).into_any_element());
        let loose = (group.loose.iter().filter(|a| !a.settled()))
            .map(|a| self.overview_agent(a, now, cx).into_any_element())
            .chain(
                (group.loose_shells.iter()).map(|s| self.overview_shell(s, cx).into_any_element()),
            );

        let recent = (!open.recent.is_empty()).then(|| {
            section("Recent sessions").children(open.recent.iter().enumerate().map(|(n, hit)| {
                let title = match hit.title.trim() {
                    "" => sidebar::model::UNTITLED.to_owned(),
                    t => t.lines().next().unwrap_or_default().to_owned(),
                };
                let at = format!(
                    "{} · {}",
                    crate::search::harness_name(hit.harness),
                    sidebar::ago(hit.last_ms, now)
                );
                let hit = hit.clone();
                line(SharedString::from(format!("overview-recent-{n}")), 0.)
                    .child(name(title, style::text2()))
                    .child(note(at))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.close_history(cx);
                        this.continue_hit(&hit, cx)
                    }))
            }))
        });

        let enter = id.clone();
        div()
            .id("project-overview")
            .track_focus(&open.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => this.close_history(cx),
                    "enter" => {
                        this.close_history(cx);
                        this.switch_project(enter.clone(), cx);
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(style::r(760.))
                    .px(style::r(32.))
                    .pt(px(titlebar::ROW_HEIGHT + 8.))
                    .pb(style::r(32.))
                    .flex()
                    .flex_col()
                    .gap(style::r(18.))
                    .child(head)
                    .child(actions)
                    .child(section("Worktrees").children(worktrees).children(loose))
                    .children(recent),
            )
            // With no tab strip, the top row is the title bar.
            .child(
                self.drag
                    .area("overview-title-space")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(titlebar::ROW_HEIGHT)),
            )
    }

    /// A worktree's line in the overview, which selects it, and under it
    /// a line per agent and shell.
    fn overview_worktree(
        &self,
        project: &ProjectGroup,
        w: &WorktreeGroup,
        now: i64,
        cx: &Context<Self>,
    ) -> Div {
        let worktree = WorktreeRef {
            project: project.id.clone(),
            path: w.path.clone(),
        };
        let agents: Vec<&AgentRow> = w.agents.iter().filter(|a| !a.settled()).collect();
        let quiet = agents.is_empty() && w.shells.is_empty();
        let diff = w.diff.filter(|d| d.files > 0).map(|d| {
            div()
                .flex_none()
                .flex()
                .gap(style::r(6.))
                .ty(style::ty::CAPTION.mono())
                .child(
                    div()
                        .text_color(style::run())
                        .child(SharedString::from(format!("+{}", d.added))),
                )
                .child(
                    div()
                        .text_color(style::fail())
                        .child(SharedString::from(format!("−{}", d.deleted))),
                )
        });
        let pr = w.pr.as_ref().map(|pr| {
            let state = match pr.state {
                PrState::Open => "open",
                PrState::Draft => "draft",
                PrState::Merged => "merged",
                PrState::Closed => "closed",
            };
            note(format!("#{} {state}", pr.number))
        });
        let base = (w.base.as_ref()).map(|b| note(format!("onto {b}")));
        let select = worktree.clone();
        let color = if quiet { style::muted() } else { style::text() };
        let header = line(SharedString::from(format!("overview-wt-{}", w.path)), 0.)
            .child(icon(Icon::Branch, style::icon::I12).text_color(style::faint()))
            .child(name(w.label.clone(), color).font_weight(FontWeight::MEDIUM))
            .children(w.main.then(|| note("main worktree".into())))
            .children(base)
            .children(pr)
            .children(diff)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.close_history(cx);
                this.select_worktree(select.clone(), cx)
            }));
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(agents.into_iter().map(|a| self.overview_agent(a, now, cx)))
            .children(w.shells.iter().map(|s| self.overview_shell(s, cx)))
    }

    /// An agent's line in the overview, which shows it.
    fn overview_agent(&self, a: &AgentRow, now: i64, cx: &Context<Self>) -> Stateful<Div> {
        let (state, color) = match () {
            _ if a.snoozed() => ("snoozed", style::faint()),
            _ if a.needs_you => ("needs you", style::wait()),
            _ if a.status == (chasm_protocol::SessionStatus::Working {}) => {
                ("working", style::run())
            }
            _ if a.unseen && a.completed => ("finished", style::text()),
            _ => ("idle", style::faint()),
        };
        let id = a.id;
        let at = sidebar::ago(a.last_activity_ms.max(a.created_ms), now);
        line(SharedString::from(format!("overview-agent-{id}")), 22.)
            .child(
                div()
                    .flex_none()
                    .size(style::r(6.))
                    .rounded_full()
                    .bg(color),
            )
            .child(name(a.title.clone(), style::text2()))
            .children(a.open_request.clone().map(note))
            .child(
                div()
                    .ml_auto()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(color)
                    .child(state),
            )
            .child(note(format!(
                "{} · {at}",
                crate::search::harness_name(a.harness)
            )))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.close_history(cx);
                this.show(Selection::Agent(id), cx)
            }))
    }

    /// A shell's line in the overview, which shows it.
    fn overview_shell(&self, s: &ShellRow, cx: &Context<Self>) -> Stateful<Div> {
        let id = s.id;
        let state = if s.is_live() { "running" } else { "exited" };
        line(SharedString::from(format!("overview-shell-{id}")), 22.)
            .child(icon(Icon::Terminal, style::icon::I12).text_color(style::faint()))
            .child(name(s.name().to_owned(), style::text2()))
            .children(s.cwd.as_deref().map(|c| note(crate::paths::tilde(c))))
            .child(div().ml_auto().child(note(state.into())))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.close_history(cx);
                this.show(Selection::Terminal(id), cx)
            }))
    }
}

/// A titled group of the overview's lines.
fn section(title: &'static str) -> Div {
    div().flex().flex_col().gap(style::r(2.)).child(
        div()
            .pb(style::r(4.))
            .ty(style::ty::CAPTION)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(style::faint())
            .child(title.to_uppercase()),
    )
}

/// One of the overview's lines, indented `indent` px, that takes a click.
fn line(id: SharedString, indent: f32) -> Stateful<Div> {
    div()
        .id(id)
        .h(style::r(28.))
        .pl(style::r(8. + indent))
        .pr(style::r(8.))
        .flex()
        .items_center()
        .gap(style::r(8.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
}

/// A line's name, which gives way to what follows it.
fn name(text: String, color: gpui::Rgba) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::UI)
        .text_color(color)
        .child(SharedString::from(text))
}

/// What a line says faintly beside its name.
fn note(text: String) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.5))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(SharedString::from(text))
}
