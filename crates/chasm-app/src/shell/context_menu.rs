//! The context menu a sidebar line or tab opens: its items for a target,
//! the overlay that draws it and the toast that offers to undo an action.

use super::*;
use crate::actions::focus::{Undo, UndoOffer};

impl Shell {
    /// The open menu's items, while its target is there to act on.
    pub(super) fn menu_items(
        &self,
        menu: &OpenMenu,
        cx: &Context<Self>,
    ) -> Option<Vec<chasm_ui::menu::MenuItem<menu::Pick>>> {
        let can_act = self.hub.read(cx).state().can_act();
        let ctx = |id: SessionId| self.actions_shown.sidebar.menu_ctx(id, can_act);
        // Only the lists need the sidebar's lines, which take finding.
        let focus = || self.focus_model(cx);
        match &menu.target {
            MenuTarget::Session(id) => {
                let row = self.model.agent(*id).filter(|r| !r.settled())?;
                let process = self.agent_process(row, cx);
                Some(menu::session_menu(row, ctx(*id), &process, &menu.opened))
            }
            MenuTarget::Process { pid, start_us } => {
                let jobs = crate::resources::Latest::get(cx)?;
                let job = jobs
                    .jobs
                    .iter()
                    .find(|j| j.pid == *pid && j.start_us == *start_us)?;
                let scope = live_scope(&jobs, job.worktree.as_ref());
                Some(menu::process_menu(job, scope, can_act, sidebar::now_ms()))
            }
            MenuTarget::Jobs(keys) => {
                let jobs = crate::resources::Latest::get(cx)?;
                let listed: Vec<&chasm_protocol::Job> = (keys.iter())
                    .filter_map(|&(pid, start_us)| {
                        jobs.jobs
                            .iter()
                            .find(|j| j.pid == pid && j.start_us == start_us)
                    })
                    .collect();
                let first = listed.first()?.worktree.as_ref();
                let same = listed.iter().all(|j| j.worktree.as_ref() == first);
                let scope = live_scope(&jobs, first.filter(|_| same));
                Some(match listed.as_slice() {
                    [one] => menu::process_menu(one, scope, can_act, sidebar::now_ms()),
                    _ => menu::jobs_menu(&listed, scope),
                })
            }
            MenuTarget::NeedsYou(project) => {
                // The list belongs to the folded project's pill, and goes
                // when the pill does.
                let focus = focus();
                let project = focus
                    .projects
                    .iter()
                    .find(|p| p.group.id == *project && p.folded)?;
                let waiting = project.waiting();
                let now = sidebar::now_ms();
                (!waiting.is_empty()).then(|| menu::needs_menu(&project.group.name, &waiting, now))
            }
            MenuTarget::Project(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                let closing = self.closing(id, cx);
                // Its heading shows, so focus on it is in effect.
                let here = self.shown_worktree().is_some_and(|w| w.project == *id);
                let focus = match () {
                    _ if here && self.folds.focused => menu::FocusItem::Unfocus,
                    _ if here || can_act => menu::FocusItem::Focus,
                    _ => menu::FocusItem::Unavailable,
                };
                // Every other profile, with two or more.
                // Home is each profile's own.
                let moves: Vec<_> = (self.all.profiles.iter())
                    .filter(|_| group.kind != ProjectKind::Home)
                    .filter(|p| self.all.multi() && group.profile.as_ref() != Some(&p.id))
                    .map(|p| (p.id.clone(), p.label.clone()))
                    .collect();
                let items = menu::project_menu(
                    menu::MenuProject {
                        id,
                        name: &group.name,
                        kind: group.kind,
                        root: &group.root,
                    },
                    &closing,
                    can_act,
                    focus,
                    &moves,
                );
                let listed = self.all_projects(cx);
                let at = listed.projects.iter().position(|p| p.group.id == *id)?;
                let ends = (at == 0, at + 1 == listed.projects.len());
                let empty = listed.projects[at].empty;
                Some(menu::with_listing(items, id, empty, ends))
            }
            MenuTarget::Elsewhere(project) => {
                // The list belongs to the focused project's pill, and
                // goes when the pill does.
                let focus = focus();
                let shown = focus.projects.first().map(|p| &p.group.id);
                if !focus.focused || shown != Some(project) || focus.waiting_elsewhere.is_empty() {
                    return None;
                }
                let now = sidebar::now_ms();
                Some(menu::elsewhere_menu(&focus.waiting_elsewhere, now))
            }
            MenuTarget::Settled => {
                let focus = focus();
                let now = sidebar::now_ms();
                (!focus.settled.is_empty()).then(|| menu::settled_menu(&focus.settled, ctx, now))
            }
            MenuTarget::SideChats(parent) => {
                let rows = self.closed_side_chats(*parent, cx);
                let now = sidebar::now_ms();
                (!rows.is_empty()).then(|| menu::side_chats_menu(&rows, can_act, now))
            }
            MenuTarget::Harness(id) => {
                let row = self.model.agent(*id).filter(|r| !r.settled())?;
                let mut ctx = ctx(*id);
                ctx.pending |= self.handing_over.is_some();
                Some(menu::handover_menu(row, &self.model.harnesses, ctx))
            }
            MenuTarget::Link(uri) => Some(menu::link_menu(uri)),
            MenuTarget::File(file) => Some(menu::file_menu(file)),
            MenuTarget::Worktree(worktree) => {
                let group = (self.model.projects.iter())
                    .flat_map(|p| &p.worktrees)
                    .find(|w| w.path == worktree.path);
                let kind = match group {
                    Some(w) if w.folder => menu::WorktreeKind::Folder,
                    Some(w) if w.main => menu::WorktreeKind::Main,
                    _ => menu::WorktreeKind::Linked,
                };
                let branch = group.filter(|w| !w.detached).map(|w| w.label.as_str());
                let base = group.and_then(|w| w.base.as_deref());
                Some(menu::worktree_menu(worktree, kind, branch, base))
            }
        }
    }

    /// The open menu, over everything.
    pub(super) fn menu_overlay(
        &self,
        menu: &OpenMenu,
        items: Vec<chasm_ui::menu::MenuItem<menu::Pick>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pick = cx.entity().downgrade();
        let dismiss = pick.clone();
        menu::overlay(
            menu.key,
            &menu.target,
            items,
            menu.at,
            move |pick_, window, cx| {
                let _ = pick.update(cx, |this, cx| {
                    let target = this.menu.take().map(|m| m.target);
                    match pick_ {
                        menu::Pick::Act(session, op) => this.focus_act(session, op, cx),
                        menu::Pick::Show(session) => this.show(Selection::Agent(session), cx),
                        menu::Pick::HandOver(session, to) => this.hand_over(session, to, cx),
                        menu::Pick::Rename(session) => this.start_session_rename(session, cx),
                        menu::Pick::CopyDebugInfo(session) => this.copy_debug_info(session, cx),
                        menu::Pick::ReopenSideChat(session) => this.reopen_side_chat(session, cx),
                        menu::Pick::OpenIn(how) => match target {
                            Some(MenuTarget::Worktree(worktree)) => {
                                this.open_worktree(&worktree.path, how, cx)
                            }
                            Some(MenuTarget::File(file)) => {
                                this.open_changed_file(&file.absolute(), how, cx)
                            }
                            _ => {}
                        },
                        menu::Pick::RemoveWorktree => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.pending_sheet = Some(PendingSheet::Remove {
                                    worktree,
                                    merge: false,
                                });
                            }
                        }
                        menu::Pick::MergeAndRemove => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.pending_sheet = Some(PendingSheet::Remove {
                                    worktree,
                                    merge: true,
                                });
                            }
                        }
                        menu::Pick::RecentlyRemoved(project) => {
                            this.pending_sheet = Some(PendingSheet::RecentlyRemoved(project));
                        }
                        menu::Pick::CleanUp(project) => {
                            this.pending_sheet = Some(PendingSheet::Cleanup(Some(project)));
                        }
                        menu::Pick::SetUpGit(project) => this.set_up_git(&project, cx),
                        menu::Pick::NewAgent(project) => {
                            if let Some(worktree) = this.main_worktree(&project) {
                                this.place_agent(worktree, cx);
                            }
                        }
                        menu::Pick::NewShell(project) => {
                            if let Some(worktree) = this.main_worktree(&project) {
                                this.new_shell(worktree, cx);
                            }
                        }
                        menu::Pick::CloseProject(project) => this.close_project(project, cx),
                        menu::Pick::RemoveFromSidebar(project) => {
                            this.remove_from_sidebar(project, cx)
                        }
                        menu::Pick::StepProject(project, down) => {
                            this.step_project(&project, down, cx)
                        }
                        menu::Pick::MoveProject(project, profile) => {
                            this.move_project(project, profile, cx)
                        }
                        menu::Pick::Focus(Some(project)) => this.focus_on(project, cx),
                        menu::Pick::Focus(None) => this.set_focused(false, cx),
                        menu::Pick::Processes(scope) => this.open_processes(scope, window, cx),
                        menu::Pick::OpenUrl(url) => crate::dev_control::open_url(&url, cx),
                        menu::Pick::Copy(text) => this.copy(text, cx),
                        menu::Pick::CopyDiff(diff) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(diff));
                            this.hint("Copied diff", cx);
                        }
                        menu::Pick::DismissRunaway { pid, start_us } => {
                            this.hub.update(cx, |hub, _| {
                                hub.act(chasm_protocol::Action::DismissRunaway { pid, start_us })
                            });
                        }
                        menu::Pick::StopJob {
                            pid,
                            start_us,
                            command,
                        } => this.stop_job(pid, start_us, command, cx),
                    }
                    cx.notify();
                });
            },
            move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                });
            },
        )
    }

    /// The toast undoing the last snooze or settle, while it can.
    pub(super) fn undo_toast(
        this: &WeakEntity<Self>,
        offer: Option<&UndoOffer>,
        cx: &App,
    ) -> Option<AnyElement> {
        let offer = offer?.clone();
        let actions = Actions::global(cx);
        let (undo, dismiss) = (actions.clone(), actions);
        let (session, offered) = (offer.session, offer.undo);
        let this = this.clone();
        Some(menu::toast(
            &offer,
            move |_, _, cx| {
                if matches!(offered, Undo::Settle(_)) {
                    let _ = this.update(cx, |this, _| this.restoring.insert(session));
                }
                undo.update(cx, |a, cx| a.undo(offered, cx));
            },
            move |_, _, cx| dismiss.update(cx, |a, cx| a.dismiss_undo(offered, cx)),
        ))
    }
}
