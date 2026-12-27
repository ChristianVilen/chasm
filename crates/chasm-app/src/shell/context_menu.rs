//! The context menu a sidebar line or tab opens: its items for a target,
//! the overlay that draws it and the toast that offers to undo an action.

use super::*;
use crate::actions::focus::{Undo, UndoOffer};
use crate::history::HistoryAct;
use crate::history::filter::Place;
use crate::prefix::Cmd;

fn session_command(pick: &menu::Pick) -> Option<Cmd> {
    use menu::Pick;
    Some(match pick {
        Pick::Rename(_) => Cmd::RenameSession,
        Pick::CopySessionLink(_) => Cmd::CopySessionLink,
        Pick::CopyDebugInfo(_) => Cmd::CopyDebugInfo,
        Pick::Fork(_) => Cmd::ForkSession,
        Pick::HandOverMenu(_) => Cmd::HandOver,
        Pick::MoveToWorktree(_) | Pick::CancelMove(_) => Cmd::MoveToWorktree,
        Pick::StopTurn(_) => Cmd::StopTurn,
        Pick::Act(_, FocusOp::Archive) => Cmd::ArchiveSession,
        Pick::Act(_, FocusOp::Wake) => Cmd::WakeSession,
        Pick::Act(_, FocusOp::MarkRead | FocusOp::MarkUnread) => Cmd::ToggleRead,
        Pick::Act(_, FocusOp::StopAgent(_)) => Cmd::StopAgent,
        Pick::RemoveWorktree => Cmd::RemoveWorktree,
        _ => return None,
    })
}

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
            MenuTarget::NewTab(worktree) => (self.lists_current(cx)
                && self.staged_worktree().or(self.shown_worktree()) == Some(worktree))
            .then(|| {
                menu::new_tab_menu(
                    worktree,
                    self.keymap.shortcut(Cmd::NewAgentTab),
                    self.keymap.shortcut(Cmd::NewShellTab),
                )
            }),
            MenuTarget::Session(id) => {
                let row = self.model.agent(*id).filter(|r| !r.archived())?;
                let process = self.agent_process(row, cx);
                let place = menu::SessionPlace {
                    split_blocked: self.split_blocked(*id, cx),
                    forking: self.forking.is_some(),
                    move_waits: self.move_waits(*id),
                    move_blocked: self.move_blocked(row),
                    worker: focus().workers().any(|w| w == *id),
                };
                let mut items = menu::session_menu(row, ctx(*id), &process, &place, &menu.opened);
                // Opening a row's menu doesn't select it. Session commands
                // still act on the agent selected behind the menu.
                if self.selected() == Some(Selection::Agent(*id)) && !self.overlays_panes() {
                    for item in items.iter_mut().filter(|item| item.enabled) {
                        if let Some(cmd) = item.action.as_ref().and_then(session_command)
                            && let Some(key) = self.keymap.shortcut(cmd)
                            && self.blocked(cmd, cx).is_none()
                            && self.command_acts_on(cmd, row, cx)
                        {
                            item.detail = Some(match &item.detail {
                                Some(detail) => format!("{detail} · {key}").into(),
                                None => key.into(),
                            });
                        }
                    }
                }
                if self.compact_worktrees {
                    let focus = focus();
                    let card = (focus.projects.iter())
                        .flat_map(|p| &p.cards)
                        .find(|c| c.sole_agent().is_some_and(|a| a.id == *id));
                    if let Some(card) = card {
                        items.extend(menu::beside_session(
                            &card.worktree,
                            &card.group.label,
                            self.lists_current(cx),
                        ));
                    }
                }
                Some(items)
            }
            MenuTarget::Sessions(ids) => {
                let rows = self.live_agents(ids);
                let focus = focus();
                let nested: Vec<SessionId> = focus.workers().collect();
                let among = rows.iter().filter(|r| nested.contains(&r.id)).count();
                let workers = menu::ChosenWorkers {
                    all: among == rows.len(),
                    removal: (among > 0).then(|| self.removal_of_sessions(&rows)),
                };
                (!rows.is_empty()).then(|| menu::chosen_menu(&rows, workers, ctx, &menu.opened))
            }
            MenuTarget::SnoozeTime(from) => self.snooze_time_menu(from, &menu.time, ctx),
            MenuTarget::Process { pid, start_us } => {
                let jobs = crate::resources::Latest::get_for(self.host.id(), cx)?;
                let job = jobs
                    .jobs
                    .iter()
                    .find(|j| j.pid == *pid && j.start_us == *start_us)?;
                let scope = live_scope(&jobs, job.worktree.as_ref());
                Some(menu::process_menu(
                    &jobs.jobs,
                    job,
                    scope,
                    self.server_ports(cx).as_ref(),
                    can_act,
                    sidebar::now_ms(),
                ))
            }
            MenuTarget::Jobs(keys) => {
                let jobs = crate::resources::Latest::get_for(self.host.id(), cx)?;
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
                let server = self.server_ports(cx);
                let server = server.as_ref();
                let now = sidebar::now_ms();
                Some(match listed.as_slice() {
                    [one] => menu::process_menu(&jobs.jobs, one, scope, server, can_act, now),
                    _ => menu::jobs_menu(&jobs.jobs, &listed, scope, server),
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
                        muted: group.muted,
                        icons: self.project_icons.on(),
                        can_start: self.lists_current(cx),
                    },
                    &closing,
                    can_act,
                    focus,
                    &moves,
                );
                let listed = self.all_projects(cx);
                let at = listed.projects.iter().position(|p| p.group.id == *id)?;
                let ends = (at == 0, at + 1 == listed.projects.len());
                let empty = listed.projects[at].empty && closing.summary().is_none();
                let finished = (self.model.agents())
                    .filter(|r| r.project.as_ref() == Some(id) && menu::finished(r, ctx(r.id)))
                    .map(|r| r.id)
                    .collect();
                let items = menu::with_github(items, id, group.github.as_ref(), can_act);
                let items = menu::with_listing(items, id, empty, ends);
                Some(menu::with_finished(items, finished, can_act))
            }
            // Icons turned off take the menus that choose one with them.
            MenuTarget::Emoji(_) | MenuTarget::Icon(_) if !self.project_icons.on() => None,
            MenuTarget::Emoji(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                Some(menu::emoji_menu(group, can_act))
            }
            MenuTarget::Icon(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                let automatic = self.project_icons.automatic(group);
                Some(menu::icon_menu(group, can_act, automatic, |image| {
                    self.project_icons.picture(image)
                }))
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
            MenuTarget::GithubLevel(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                Some(menu::github_levels(id, group.github.as_ref()?, can_act))
            }
            MenuTarget::ProjectGithubLevel(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                let github = group.github.as_ref()?;
                Some(menu::project_github_levels(id, github, can_act))
            }
            MenuTarget::GithubItem(project, number) => self.github_item_menu(project, *number, cx),
            MenuTarget::Archived => {
                let others = self.archives_elsewhere(cx);
                // Every profile's projects: a session can have run in
                // another's.
                let registry = HostRegistry::try_global(cx).map(|r| r.read(cx));
                let own = sidebar::archived::Archive {
                    elsewhere: None,
                    machine: (registry.filter(|r| r.is_multi_host()))
                        .map(|r| r.host_display_name(self.host.id())),
                    rows: &self.model.archived,
                    names: sidebar::archived::Names::of(&self.all.projects),
                };
                let archives: Vec<_> = (std::iter::once(own))
                    .chain(others.iter().map(|m| sidebar::archived::Archive {
                        elsewhere: Some(&m.host),
                        machine: Some(m.name.as_ref()),
                        rows: &m.archived,
                        names: sidebar::archived::Names::of(&m.index.projects),
                    }))
                    .collect();
                if archives.iter().all(|a| a.rows.is_empty()) {
                    return None;
                }
                let rows = menu.search.rows(&archives);
                let filtered = !menu.search.query().trim().is_empty();
                let now = sidebar::now_ms();
                let ctx = |of: Option<&HostId>, id| match of.and_then(|h| self.peers.get(h)) {
                    Some(shell) => shell.read(cx).menu_ctx(id, cx),
                    None => ctx(id),
                };
                Some(sidebar::archived::menu(&rows, filtered, ctx, now))
            }
            MenuTarget::SideChats(parent) => {
                let rows = self.closed_side_chats(*parent, cx);
                let now = sidebar::now_ms();
                (!rows.is_empty())
                    .then(|| menu::side_chats_menu(&rows, self.lists_current(cx), now))
            }
            MenuTarget::Harness(id) => {
                let row = self.model.agent(*id).filter(|r| !r.archived())?;
                let mut ctx = ctx(*id);
                ctx.pending |= self.handing_over.is_some();
                let order = self.app_config(cx).and_then(|c| c.agent_order);
                Some(menu::handover_menu(
                    row,
                    &self.model.harnesses,
                    order.as_deref(),
                    ctx,
                ))
            }
            MenuTarget::StatusBar(entry) => {
                let bar = self.status_bar.read(cx);
                if let Some(file) = entry.program() {
                    bar.row(file)?;
                }
                let connected = self.local_hub.read(cx).state().connected();
                Some(menu::status_bar_menu(entry.program().is_some(), connected))
            }
            MenuTarget::Sort => Some(menu::sort_menu(self.sidebar_order().sort)),
            MenuTarget::Terminal {
                id,
                link,
                selection,
            } => {
                self.terminals.get(id)?;
                let in_pane = self.terminal_pane_on_screen(*id).is_some();
                let addable = can_act && selection.as_ref().is_some_and(|to| self.takes_text(to));
                Some(menu::terminal_menu(
                    link.as_deref(),
                    selection.as_ref(),
                    addable,
                    in_pane,
                    !self.host.id().is_local(),
                ))
            }
            MenuTarget::WebLink { url, browser } => Some(menu::web_link_menu(url, *browser)),
            MenuTarget::File(file) => Some(menu::file_menu(file, self.editor_blocked(false, cx))),
            MenuTarget::Commit(of) => {
                let project = of.commit.as_ref().map(|c| &c.worktree.project);
                let github = (self.model.projects.iter())
                    .find(|p| Some(&p.id) == project)
                    .and_then(|p| Some(p.github.as_ref()?.url.as_str()));
                Some(menu::commit_menu(of, github))
            }
            MenuTarget::Image { image, file } => {
                let blocked = self.editor_blocked(false, cx);
                Some(menu::image_menu(image, file.as_ref(), blocked))
            }
            MenuTarget::Worktrees(worktrees) => {
                let rows = self.with_kinds(worktrees);
                (!rows.is_empty()).then(|| menu::worktrees_menu(&rows, can_act))
            }
            MenuTarget::Worktree(worktree) => {
                let group = self.model.worktree(worktree).map(|(_, group)| group);
                let kind = match group {
                    Some(w) if w.folder => menu::WorktreeKind::Folder,
                    Some(w) if w.main => menu::WorktreeKind::Main,
                    _ => menu::WorktreeKind::Linked,
                };
                let branch = group.filter(|w| !w.detached).map(|w| w.label.as_str());
                let base = group.and_then(|w| w.base.as_deref());
                let removing = (self.background_removals.get(worktree))
                    .is_some_and(|(view, _)| view.read(cx).in_progress());
                let (busy, merge_busy) = if !can_act {
                    (Some("chasmd isn't available"), true)
                } else if removing {
                    (Some("removing"), true)
                } else {
                    let busy = self.branch_busy(worktree);
                    (
                        busy.map(|b| b.short()),
                        busy.is_some_and(|b| b.stops_merge()),
                    )
                };
                let editor_blocked = self.editor_blocked(true, cx);
                Some(menu::worktree_menu(
                    worktree,
                    menu::WorktreeMenu {
                        kind,
                        branch,
                        base,
                        can_start: self.lists_current(cx) && group.is_some(),
                        busy,
                        merge_busy: busy.filter(|_| merge_busy),
                        upstream: group.and_then(|w| w.upstream.as_ref()),
                        pr: group.and_then(|w| w.pr.as_ref()).map(|pr| pr.url.as_str()),
                        remote: !self.host.id().is_local(),
                        editor_blocked: editor_blocked.as_deref(),
                    },
                ))
            }
            MenuTarget::Base(worktree) => {
                let branches = self.base_branches_of(worktree)?;
                let (_, group) = self.model.worktree(worktree)?;
                let branch = (!group.detached).then_some(group.label.as_str())?;
                Some(menu::base_menu(branches, branch, group.base.as_deref()))
            }
            MenuTarget::RemoteHost(server_id) => {
                let reg = crate::hosts::HostRegistry::try_global(cx)?;
                let reg = reg.read(cx);
                let entry = reg.entry(&crate::hosts::HostId::Remote(server_id.clone()))?;
                let name = entry.display_name().to_owned();
                let destination = entry
                    .record()
                    .map(|r| r.destination.clone())
                    .unwrap_or_default();
                let status = entry.status(cx);
                let can_act = entry.hub().read(cx).state().can_act();
                Some(menu::remote_host_menu(
                    server_id,
                    &name,
                    &destination,
                    &status,
                    &entry.forwards().map(|f| f.list()).unwrap_or_default(),
                    can_act,
                ))
            }
        }
    }

    /// Whether `cmd`, run now, does to the shown session `row` what its
    /// menu's item does: with rows chosen, those with a version for several
    /// act on them instead.
    fn command_acts_on(&self, cmd: Cmd, row: &sidebar::model::AgentRow, cx: &App) -> bool {
        match cmd {
            Cmd::ArchiveSession | Cmd::ToggleRead => match self.acts_on(cx) {
                chosen::ActsOn::InView => true,
                rows => rows == chosen::ActsOn::Sessions(vec![row.id]),
            },
            Cmd::RemoveWorktree => {
                self.acts_on(cx) == chosen::ActsOn::InView
                    && self.selected_worktree() == row.worktree
            }
            _ => true,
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
        let search = pick.clone();
        menu::overlay(
            (menu.key, menu.start.as_ref()),
            &menu.target,
            items,
            menu.at,
            (menu.typed(), move |query, cx| {
                let _ = search.update(cx, |this, cx| {
                    if let Some(open) = &mut this.menu {
                        match open.target {
                            MenuTarget::SnoozeTime(_) => open.time.typed(query, cx),
                            _ => open.search.ask(query),
                        }
                        // Its rows change with what is typed.
                        open.picks = None;
                        cx.notify();
                    }
                });
            }),
            move |pick_, window, cx| {
                let _ = pick.update(cx, |this, cx| {
                    if this.snooze_time_passed(&pick_, cx) {
                        return;
                    }
                    let (target, at) = this.menu.take().map(|m| (m.target, m.at)).unzip();
                    this.refocus_github();
                    match pick_ {
                        menu::Pick::Act(session, op) => this.focus_act(session, op, cx),
                        menu::Pick::ActAll(sessions, op) => this.focus_act_all(sessions, op, cx),
                        menu::Pick::RestoreOn(session) => {
                            let act = session.map(HistoryAct::Restore);
                            this.act_on_past(act, window, cx)
                        }
                        menu::Pick::AnotherTime => {
                            if let (Some(from), Some(at)) = (target, at) {
                                let field = MenuTarget::SnoozeTime(Box::new(from));
                                this.open_menu_at(field, at, cx);
                            }
                        }
                        menu::Pick::BackToSnoozes => {
                            if let (Some(MenuTarget::SnoozeTime(from)), Some(at)) = (target, at) {
                                this.open_menu_at(*from, at, cx);
                                if let Some(menu) = &mut this.menu {
                                    menu.start = Some(menu::Pick::AnotherTime);
                                }
                            }
                        }
                        menu::Pick::BrowseArchived => this.open_archived_history(window, cx),
                        menu::Pick::PastSessions(worktree) => {
                            let worktree = Hosted::new(this.host.id().clone(), worktree);
                            this.open_history_of(Place::Worktree(worktree), window, cx)
                        }
                        menu::Pick::Show(session) => this.show(Selection::Agent(session), cx),
                        menu::Pick::Sort(sort) => this.set_sidebar_sort(sort, cx),
                        menu::Pick::HandOver(session, to) => this.hand_over(session, to, cx),
                        menu::Pick::Rename(session) => this.start_session_rename(session, cx),
                        menu::Pick::CopySessionLink(session) => this.copy_session_link(session, cx),
                        menu::Pick::RenameProject(project) => {
                            this.start_project_rename(project, window, cx)
                        }
                        menu::Pick::MuteProject(project, muted) => {
                            this.mute_project(project, muted, cx)
                        }
                        menu::Pick::ChangeIcon(project) => {
                            if let Some(at) = at {
                                this.project_icons.choose(project.clone());
                                this.open_menu_at(MenuTarget::Icon(project), at, cx);
                            }
                        }
                        menu::Pick::ChooseEmoji(project) => {
                            if let Some(at) = at {
                                this.open_menu_at(MenuTarget::Emoji(project), at, cx);
                            }
                        }
                        menu::Pick::SetIcon(project, icon) => {
                            this.set_project_icon(project, icon, cx)
                        }
                        menu::Pick::SetUpWorktrees(project) => this.set_up_worktrees(project, cx),
                        menu::Pick::ChooseIcon(project) => this.choose_project_icon(project, cx),
                        menu::Pick::AskForIcon(project) => this.ask_for_icon(project, cx),
                        menu::Pick::CopyDebugInfo(session) => this.copy_debug_info(session, cx),
                        menu::Pick::ReopenSideChat(session) => this.reopen_side_chat(session, cx),
                        menu::Pick::OpenIn(how) => match target {
                            Some(MenuTarget::Worktree(worktree)) => {
                                this.open_worktree(&worktree, how, cx)
                            }
                            Some(
                                MenuTarget::File(file)
                                | MenuTarget::Image {
                                    file: Some(file), ..
                                },
                            ) => this.open_changed_file(&file.absolute(), file.line, how, cx),
                            _ => {}
                        },
                        menu::Pick::StatusBar(pick) => {
                            if let Some(MenuTarget::StatusBar(entry)) = target {
                                this.status_bar_picked(entry, pick, window, cx);
                            }
                        }
                        menu::Pick::RemoveWorktree => {
                            let worktree = match target {
                                Some(MenuTarget::Worktree(worktree)) => Some(worktree),
                                Some(MenuTarget::Session(id)) => {
                                    (this.model.agent(id)).and_then(|row| row.worktree.clone())
                                }
                                _ => None,
                            };
                            this.ask_to_remove(worktree.into_iter().collect(), cx);
                        }
                        menu::Pick::RemoveWorktrees(worktrees) => {
                            this.unchoose(cx);
                            this.pending_sheet = Some(PendingSheet::Cleanup(
                                crate::cleanup::Scope::Picked(worktrees),
                            ));
                        }
                        menu::Pick::MergeAndRemove => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.pending_sheet = Some(PendingSheet::Remove {
                                    worktree,
                                    merge: true,
                                });
                            }
                        }
                        menu::Pick::RebaseWorktree => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.rebase_worktree_in(worktree, cx);
                            }
                        }
                        menu::Pick::MergeWorktree => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.merge_worktree_in(worktree, cx);
                            }
                        }
                        menu::Pick::UpdateMain => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.update_main_in(worktree, false, cx);
                            }
                        }
                        menu::Pick::ChangeBase => {
                            if let (Some(MenuTarget::Worktree(worktree)), Some(at)) = (target, at) {
                                this.ask_base_branches(worktree, at, cx);
                            }
                        }
                        menu::Pick::CreatePullRequest => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.create_pull_request_in(worktree, cx);
                            }
                        }
                        menu::Pick::BringChangesBack => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.pending_sheet = Some(PendingSheet::BringBack { worktree });
                                cx.notify();
                            }
                        }
                        menu::Pick::SetBase(base) => {
                            if let Some(MenuTarget::Base(worktree)) = target {
                                this.set_base(worktree, base, cx);
                            }
                        }
                        menu::Pick::NewShellIn(worktree) => this.new_shell(worktree, cx),
                        menu::Pick::WorktreeMenu(worktree) => {
                            if let Some(at) = at {
                                this.open_menu_at(MenuTarget::Worktree(worktree), at, cx);
                            }
                        }
                        menu::Pick::Fork(session) => {
                            this.run_on_session(session, prefix::Cmd::ForkSession, cx)
                        }
                        menu::Pick::StopTurn(session) => {
                            this.run_on_session(session, prefix::Cmd::StopTurn, cx)
                        }
                        menu::Pick::HandOverMenu(session) => {
                            if let Some(at) = at {
                                this.open_menu_at(MenuTarget::Harness(session), at, cx);
                            }
                        }
                        menu::Pick::MoveToWorktree(session) => this.open_move(session, window, cx),
                        menu::Pick::CancelMove(session) => this.cancel_move(session, cx),
                        menu::Pick::OpenInSplit(session) => this.open_in_split(session, cx),
                        menu::Pick::RecentlyRemoved(project) => {
                            this.pending_sheet = Some(PendingSheet::RecentlyRemoved(project));
                        }
                        menu::Pick::CleanUp(project) => {
                            this.pending_sheet = Some(PendingSheet::Cleanup(
                                crate::cleanup::Scope::Project(project),
                            ));
                        }
                        menu::Pick::OpenBranch(project) => {
                            this.open_branches(Some(project), window, cx)
                        }
                        menu::Pick::GithubLevel(project, level) => {
                            this.hub.update(cx, |hub, _| {
                                hub.act(Action::SetGithubLevel { project, level })
                            });
                        }
                        menu::Pick::GithubLevels(project) => {
                            if let Some(at) = at {
                                this.open_menu_at(MenuTarget::ProjectGithubLevel(project), at, cx);
                            }
                        }
                        menu::Pick::BackToProject(project, from) => {
                            if let Some(at) = at {
                                this.open_menu_at(MenuTarget::Project(project), at, cx);
                                if let Some(menu) = &mut this.menu {
                                    menu.start = Some(*from);
                                }
                            }
                        }
                        menu::Pick::OpenGithubItem(number) => this.open_github_item(number, cx),
                        menu::Pick::StartOnGithubItem(number, action) => {
                            this.start_on_github_item(number, &action, cx)
                        }
                        menu::Pick::SeeGithubItem(number) => this.see_github(number, cx),
                        menu::Pick::GoToWorktree(worktree) => {
                            this.leave_github(cx);
                            this.select_worktree(worktree, cx);
                        }
                        menu::Pick::SetUpGit(project) => this.set_up_git(&project, cx),
                        menu::Pick::NewAgent(project) => {
                            if let Some(worktree) = this.main_worktree(&project) {
                                this.place_agent(worktree, cx);
                            }
                        }
                        menu::Pick::NewAgentIn(worktree) => {
                            this.sidebar_event(SidebarEvent::NewAgentIn(worktree), cx);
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
                        menu::Pick::OpenBeside(session, url) => {
                            this.open_beside_chat(session, url, window, cx)
                        }
                        menu::Pick::OpenUrl(url) => {
                            if !this.open_own_url(&url, cx) {
                                crate::dev_control::open_url(&url, cx)
                            }
                        }
                        menu::Pick::ServerPort(port, pick) => {
                            // A server's heading has a menu while another
                            // machine shows.
                            let of = match &target {
                                Some(MenuTarget::RemoteHost(id)) => id.clone(),
                                _ => match this.host.id().remote_id() {
                                    Some(id) => id.clone(),
                                    None => return,
                                },
                            };
                            this.port_picked(&of, port, pick, cx)
                        }
                        menu::Pick::Copy(text) => this.copy(text, cx),
                        menu::Pick::CopyMessage(text) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            this.hint("Copied the message", cx);
                        }
                        menu::Pick::Refer(reference) => window.dispatch_action(
                            Box::new(crate::chat::ReferInChat(vec![reference])),
                            cx,
                        ),
                        menu::Pick::Discard(worktree, path) => {
                            if let Some(view) = this.shown_changes().cloned() {
                                view.update(cx, |view, cx| match path {
                                    Some(path) => view.discard_file(&worktree, &path, cx),
                                    None => view.discard_all(&worktree, cx),
                                });
                            }
                        }
                        menu::Pick::OpenWhole => {
                            if let Some(MenuTarget::File(file)) = &target
                                && let Some(view) = this.shown_changes().cloned()
                            {
                                view.update(cx, |view, cx| {
                                    view.open_target_whole(file, window, cx)
                                });
                            }
                        }
                        menu::Pick::OpenDiff => {
                            if let Some(MenuTarget::File(file)) = target
                                && let Some((session, prompt)) = file.turn
                                && let Some(worktree) = this.link_worktree(session, &file)
                            {
                                let scope = chasm_protocol::ChangeScope::Turn { session, prompt };
                                this.open_changes_at(worktree, scope, window, cx);
                                if let Some(view) = this.shown_changes().cloned() {
                                    view.update(cx, |view, cx| view.show_turn_file(file.path, cx));
                                }
                            }
                        }
                        menu::Pick::CopyDiff(diff) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(diff));
                            this.hint("Copied diff", cx);
                        }
                        menu::Pick::CopyImage(path) => this.copy_image(path, cx),
                        menu::Pick::Terminal(pick) => {
                            if let Some(MenuTarget::Terminal { id, selection, .. }) = target {
                                match (pick, selection) {
                                    (menu::TerminalPick::AddToChat, Some(to)) => {
                                        this.add_selection(id, to, cx)
                                    }
                                    _ => this.terminal_pick(id, pick, window, cx),
                                }
                            }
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
                        menu::Pick::OpenRemoteProject(server_id) => {
                            cx.emit(super::WindowEvent::OpenRemoteProject(server_id));
                        }
                        menu::Pick::CopyFromLocal(server_id) => {
                            cx.emit(super::WindowEvent::CopyFromLocal(server_id));
                        }
                        menu::Pick::DisconnectServer(server_id) => {
                            cx.emit(super::WindowEvent::DisconnectServer(server_id));
                        }
                        menu::Pick::ReconnectServer(server_id) => {
                            cx.emit(super::WindowEvent::ReconnectServer(server_id));
                        }
                        menu::Pick::ServerSettings(server_id) => {
                            cx.emit(super::WindowEvent::OpenSettings(
                                super::SettingsRequest::Server(server_id),
                            ));
                        }
                    }
                    cx.notify();
                });
            },
            move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| {
                    this.menu = None;
                    this.refocus_github();
                    cx.notify();
                });
            },
        )
    }

    /// The pane of the tab on screen that shows terminal `id`.
    pub(super) fn terminal_pane_on_screen(&self, id: TerminalId) -> Option<PaneId> {
        if self.loose.is_some() {
            return None;
        }
        let tab = self.tab.as_ref()?;
        (tab.window.root.leaves().into_iter())
            .find(|(_, b)| matches!(b, Binding::Terminal { terminal } if *terminal == id))
            .map(|(pane, _)| pane)
    }

    /// Does what terminal `id`'s menu picked, giving the terminal the keys.
    fn terminal_pick(
        &mut self,
        id: TerminalId,
        pick: menu::TerminalPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use menu::TerminalPick;
        let Some(mounted) = self.terminals.get(&id) else {
            return;
        };
        let pane = mounted.pane.clone();
        window.focus(&gpui::Focusable::focus_handle(pane.read(cx), cx), cx);
        let cmd = match pick {
            TerminalPick::Copy => return pane.update(cx, |p, cx| p.copy(cx)),
            // The menu says which chat, so it is added from there.
            TerminalPick::AddToChat => return,
            TerminalPick::CopyRecentContext => {
                return self.copy_terminal_context(id, mounted.run, cx);
            }
            TerminalPick::Paste => return pane.update(cx, |p, cx| p.paste_clipboard(cx)),
            TerminalPick::SelectAll => return pane.update(cx, |p, cx| p.select_all(cx)),
            TerminalPick::Clear => return pane.update(cx, |p, cx| p.clear(cx)),
            TerminalPick::Find => return pane.update(cx, |p, cx| p.find(window, cx)),
            TerminalPick::Split(axis) => Cmd::Split { agent: false, axis },
            TerminalPick::Close => Cmd::ClosePane,
        };
        // In a pane, on that pane, which needn't be the selected one.
        match self.terminal_pane_on_screen(id) {
            Some(at) => match self.blocked(cmd, cx) {
                Some(why) => self.hint(why, cx),
                None => self.run_in_pane(cmd, Some(at), window, cx),
            },
            None => self.run(cmd, window, cx),
        }
    }

    fn copy_terminal_context(&self, id: TerminalId, run: RunSeq, cx: &mut Context<Self>) {
        const SCROLLBACK_ROWS: u64 = 800;
        let paths = self.paths.clone();
        let text = cx.background_spawn(async move {
            chasm_client::terminal::read(paths, id, run, SCROLLBACK_ROWS)
                .map(|snapshot| snapshot.plain_text())
        });
        cx.spawn(async move |this, cx| {
            let result = text.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(text) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    this.hint("Copied recent terminal context", cx);
                }
                Err(error) => this.hint(format!("Could not copy terminal context: {error}"), cx),
            });
        })
        .detach();
    }

    /// The toast undoing the last snooze or archive, while it can.
    pub(super) fn undo_toast(
        this: &WeakEntity<Self>,
        offer: Option<&UndoOffer>,
        cx: &App,
    ) -> Option<AnyElement> {
        let offer = offer?.clone();
        let dismiss = this
            .upgrade()
            .map(|s| s.read(cx).actions.clone())
            .unwrap_or_else(|| Actions::global(cx));
        let (session, offered) = (offer.session(), offer.token());
        let this = this.clone();
        Some(menu::toast(
            &offer,
            move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.undo_focus(session, offered, cx));
            },
            move |_, _, cx| dismiss.update(cx, |a, cx| a.dismiss_undo(offered, cx)),
        ))
    }

    /// Undoes the snooze or archive the sidebar's toast offers.
    pub(super) fn undo_focus(&mut self, session: SessionId, offered: Undo, cx: &mut Context<Self>) {
        if matches!(offered, Undo::Archive(_)) {
            self.restoring.insert(session);
        }
        self.actions.update(cx, |a, cx| a.undo(offered, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::sidebar_view::tests::mount;
    use crate::sidebar::model::tests::{project, worktree};
    use chasm_protocol::layout::WorkspaceSelection;
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn session_shortcuts_follow_the_selected_agent_and_active_keys(cx: &mut TestAppContext) {
        use crate::shell::tests::id;

        let (shell, cx) = crate::shell::subagent_tests::shown(cx);
        shell.update(cx, |shell, cx| {
            // macOS warns about a ctrl key without cmd, which a terminal keeps.
            let rename = chasm_editor::by_platform!("alt-cmd-y", "ctrl-shift-y");
            let parsed = chasm_config::parse(
                &format!("keys:\n  direct:\n    ctrl-cmd-r: none\n    {rename}: rename-session\n"),
                "",
                std::path::Path::new("/"),
            );
            assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
            shell.keymap = Keymap::new(&chasm_protocol::Interaction {
                keys: parsed.config.unwrap().keys,
                ..Default::default()
            });
            let detail = |shell: &Shell, target, label: &str| {
                let menu = OpenMenu {
                    target,
                    at: Point::default(),
                    opened: sidebar::local_now(),
                    key: 0,
                    picks: None,
                    start: None,
                    search: Default::default(),
                    time: Default::default(),
                };
                shell
                    .menu_items(&menu, cx)
                    .unwrap()
                    .into_iter()
                    .find(|i| i.label == label)
                    .unwrap()
                    .detail
            };
            let here = MenuTarget::Session(id(0));
            let other = MenuTarget::Session(id(1));
            assert_eq!(
                detail(shell, here.clone(), "Rename").as_deref(),
                Some(crate::keymap::display_key(rename).as_str())
            );
            assert_eq!(detail(shell, other.clone(), "Rename"), None);
            assert_eq!(detail(shell, here.clone(), "Copy session link"), None);
            let warning = detail(shell, other, "Archive").unwrap();
            let key = shell.keymap.shortcut(Cmd::ArchiveSession).unwrap();
            assert_eq!(
                detail(shell, here.clone(), "Archive").unwrap().as_ref(),
                format!("{warning} · {key}")
            );
            assert_eq!(
                detail(
                    shell,
                    MenuTarget::Sessions(vec![id(0), id(1)]),
                    "Archive 2 sessions"
                ),
                None
            );
            let mut row = shell.model.agent(id(0)).unwrap().clone();
            row.queued = 2;
            shell.model = Rc::new(SidebarModel {
                other: vec![row],
                ..Default::default()
            });
            assert_eq!(
                detail(shell, here.clone(), "Archive").unwrap().as_ref(),
                format!("stashes its 2 queued prompts · {key}")
            );
            Rc::make_mut(&mut shell.model).other[0].status =
                chasm_protocol::SessionStatus::Working {};
            assert_eq!(
                detail(shell, here, "Archive").as_deref(),
                Some("turn running")
            );
        });
    }

    /// The menu opened as the palette and its key open it, over 40
    /// archived sessions, "task 1" archived last.
    fn archived_menu(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        use crate::shell::sidebar_view::tests::index_events;
        use crate::sidebar::model::tests::session;
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut rows = vec![project("p", "acme", "/p")];
        rows.extend((1..=40).map(|n| {
            let mut row = session(n, "/p", Some("p"), chasm_protocol::SessionStatus::Idle {});
            if let Row::Session(s) = &mut row {
                s.title = Some(format!("task {n}"));
                s.disposition = Some(chasm_protocol::Disposition::Archived {
                    since_ms: 1000 - i64::from(n),
                });
            }
            row
        }));
        cx.update(|_, cx| chasm_ui::menu::init(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, Vec::new());
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&chasm_protocol::Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update_in(cx, |shell, window, cx| {
            shell.run(Cmd::RestoreSession, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_some());
        (shell, cx)
    }

    #[gpui::test]
    fn typing_restores_an_archived_session_the_menu_did_not_show(cx: &mut TestAppContext) {
        let (shell, cx) = archived_menu(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let id = shell.read_with(cx, |s, _| {
            let archived = &s.model.archived;
            archived.iter().find(|a| a.title == "task 37").unwrap().id
        });
        cx.simulate_keystrokes("3 7 enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none());
        hub.read_with(cx, |hub, _| {
            let restored =
                |a: &Action| matches!(a, Action::Restore { session, .. } if *session == id);
            assert!(
                hub.acted().iter().any(|(_, a)| restored(a)),
                "{:?}",
                hub.acted()
            );
        });
    }

    #[gpui::test]
    fn the_archived_menu_s_last_row_opens_history_on_the_archived(cx: &mut TestAppContext) {
        let (shell, cx) = archived_menu(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        // Nothing matches: Enter alone does nothing.
        cx.simulate_keystrokes("z z z enter");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.menu.is_some() && s.history.is_none()));
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.menu.is_none() && s.history.is_some()));
        hub.read_with(cx, |hub, _| {
            let last = (hub.asked().iter().rev()).find_map(|(_, r)| match r {
                chasm_protocol::FetchReq::BrowseHistory { query, filter, .. } => {
                    Some((query.clone(), filter.archived))
                }
                _ => None,
            });
            assert_eq!(last, Some((String::new(), true)));
        });
    }

    #[gpui::test]
    fn quiet_worktree_clicks_only_select_until_new_agent(cx: &mut TestAppContext) {
        open_from_empty(cx, "empty-new-agent", Opens::Agent);
    }

    #[gpui::test]
    fn quiet_worktree_clicks_only_select_until_new_shell(cx: &mut TestAppContext) {
        open_from_empty(cx, "empty-new-shell", Opens::Shell);
    }

    fn open_from_empty(cx: &mut TestAppContext, button: &'static str, expected: Opens) {
        let (shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let topic = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/topic".into(),
        };
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(2),
            worktree: Some(topic.clone()),
        });
        // Only the first click changes the daemon's selection.
        let selected = crate::shell::tests::workspace_events(cx, 1, vec![selection]);
        for mut events in [selected, vec![]] {
            let before = hub.read_with(cx, |hub, _| hub.acted().len());
            let at = cx.debug_bounds("worktree-/topic").unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            let action_id = hub.read_with(cx, |hub, _| {
                let edits: Vec<_> = hub.acted()[before..]
                    .iter()
                    .filter(|(_, a)| {
                        !matches!(
                            a,
                            Action::SetUiState { .. } | Action::KeepSidebarProjects { .. }
                        )
                    })
                    .collect();
                let [(id, Action::Layout(LayoutAction::SelectWorktree { worktree, .. }))] =
                    edits.as_slice()
                else {
                    panic!("expected only a selection, got {edits:?}")
                };
                assert_eq!(worktree, &topic);
                *id
            });
            events.push(chasm_client::Event::Ack {
                action_id,
                result: ActResult::Done {
                    created: None,
                    draft_rev: None,
                },
            });
            hub.update(cx, |hub, cx| hub.apply_events(events, cx));
            cx.run_until_parked();
            shell.read_with(cx, |shell, _| {
                assert_eq!(shell.shown_worktree(), Some(&topic));
                assert!(shell.tab.is_none());
            });
        }

        let before = hub.read_with(cx, |hub, _| hub.acted().len());
        let at = cx.debug_bounds(button).unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        hub.read_with(cx, |hub, _| {
            assert_launch(&hub.acted()[before..], expected, true)
        });
    }

    /// The quiet worktree shown without tabs.
    fn show_quiet(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Shell>,
        Entity<SyncHub>,
        WorktreeRef,
        &mut VisualTestContext,
    ) {
        let (shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let topic = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/topic".into(),
        };
        let at = cx.debug_bounds("worktree-/topic").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        let action_id = hub.read_with(cx, |hub, _| {
            (hub.acted().iter().rev())
                .find(|(_, a)| matches!(a, Action::Layout(LayoutAction::SelectWorktree { .. })))
                .map(|(id, _)| *id)
                .unwrap()
        });
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(2),
            worktree: Some(topic.clone()),
        });
        let mut events = crate::shell::tests::workspace_events(cx, 1, vec![selection]);
        events.push(chasm_client::Event::Ack {
            action_id,
            result: ActResult::Done {
                created: None,
                draft_rev: None,
            },
        });
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
        (shell, hub, topic, cx)
    }

    /// The latest request chasmd was sent that `is` one of a kind.
    fn asked_for(
        hub: &Entity<SyncHub>,
        cx: &VisualTestContext,
        is: impl Fn(&chasm_protocol::FetchReq) -> bool,
    ) -> (chasm_protocol::FetchId, chasm_protocol::FetchReq) {
        hub.read_with(cx, |hub, _| {
            let asked = hub.asked().iter().rev().find(|(_, what)| is(what));
            asked.cloned().expect("it is asked for")
        })
    }

    fn is_log(what: &chasm_protocol::FetchReq) -> bool {
        matches!(what, chasm_protocol::FetchReq::WorktreeLog { .. })
    }

    fn is_browse(what: &chasm_protocol::FetchReq) -> bool {
        matches!(what, chasm_protocol::FetchReq::BrowseHistory { .. })
    }

    /// Answers the log of the worktree shown: one commit, 3 behind.
    fn answer_log(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) {
        answer_log_of(hub, &["abcdef0123"], cx);
    }

    /// Answers the log of the worktree shown with commits `own`, or with
    /// none of its own, on the commit "base".
    fn answer_log_of(hub: &Entity<SyncHub>, own: &[&str], cx: &mut VisualTestContext) {
        let commit = |oid: &str| chasm_protocol::LogCommit {
            oid: oid.into(),
            subject: "one".into(),
            committed_ms: 0,
        };
        let commits: Vec<_> = own.iter().map(|oid| commit(oid)).collect();
        let log = chasm_protocol::WorktreeLog {
            base: Some("main".into()),
            ahead: Some(own.len() as u64),
            behind: Some(3),
            moved: true,
            changed: Some(0),
            untracked: Some(0),
            head: Some(commits.first().cloned().unwrap_or_else(|| commit("base"))),
            commits,
        };
        let (asked, _) = asked_for(hub, cx, is_log);
        hub.update(cx, |hub, cx| {
            hub.answer(
                asked,
                Ok(chasm_protocol::FetchBody::WorktreeLog { log }),
                cx,
            )
        });
        cx.run_until_parked();
    }

    /// Answers what past sessions there are with `n`, run in `cwd`.
    fn answer_sessions(hub: &Entity<SyncHub>, n: i64, cwd: &str, cx: &mut VisualTestContext) {
        let hit = |n: i64| chasm_protocol::HistoryHit {
            profile: None,
            counts: None,
            harness: Harness::Claude,
            native_id: format!("s{n}"),
            title: format!("session {n}"),
            title_matches: Vec::new(),
            missing: Vec::new(),
            cwd: Some(cwd.to_owned()),
            last_ms: 1_000 - n,
            snippet: None,
            session: None,
            path: String::new(),
            resume_command: String::new(),
            no_fork: None,
            archived: None,
        };
        let body = chasm_protocol::FetchBody::BrowseHistory {
            hits: (0..n).map(hit).collect(),
            next: None,
            indexing: false,
        };
        let (asked, _) = asked_for(hub, cx, is_browse);
        hub.update(cx, |hub, cx| hub.answer(asked, Ok(body), cx));
        cx.run_until_parked();
    }

    /// The directories and the path mentioned that the latest list of past
    /// sessions asks for.
    fn browsed(hub: &Entity<SyncHub>, cx: &VisualTestContext) -> (Vec<String>, Option<String>) {
        match asked_for(hub, cx, is_browse).1 {
            chasm_protocol::FetchReq::BrowseHistory { query, filter, .. } => {
                assert_eq!(query, "");
                (filter.scope.unwrap().include, filter.mentions)
            }
            other => panic!("{other:?}"),
        }
    }

    /// A worktree without tabs lists its latest past sessions over its
    /// commits, which wait for them, and leads to the rest in History.
    #[gpui::test]
    fn quiet_worktree_lists_its_past_sessions_over_its_commits(cx: &mut TestAppContext) {
        let (shell, hub, topic, cx) = show_quiet(cx);
        let own = (vec![topic.path.clone()], Some(topic.path.clone()));
        assert_eq!(browsed(&hub, cx), own);
        answer_log(&hub, cx);
        assert!(cx.debug_bounds("worktree-status").is_some());
        assert!(cx.debug_bounds("worktree-log").is_none(), "they would move");
        answer_sessions(&hub, 6, "/topic", cx);
        let sessions = cx.debug_bounds("recent-sessions").unwrap();
        let log = cx.debug_bounds("worktree-log").unwrap();
        assert!(sessions.bottom() <= log.top());
        assert!(cx.debug_bounds("recent-session-4").is_some());
        assert!(cx.debug_bounds("recent-session-5").is_none());
        let all = cx.debug_bounds("recent-sessions-all").unwrap().center();
        cx.simulate_click(all, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.history.is_some()));
        assert_eq!(browsed(&hub, cx), own);
    }

    #[gpui::test]
    fn quiet_worktree_without_past_sessions_says_nothing_of_them(cx: &mut TestAppContext) {
        let (_shell, hub, _, cx) = show_quiet(cx);
        answer_sessions(&hub, 0, "/topic", cx);
        answer_log(&hub, cx);
        assert!(cx.debug_bounds("recent-sessions").is_none());
        assert!(cx.debug_bounds("worktree-log").is_some());
        // As many as fit leave nothing to show in History.
        let (shell, hub, _, cx) = show_quiet(cx);
        answer_sessions(&hub, 5, "/topic", cx);
        assert!(cx.debug_bounds("recent-session-4").is_some());
        assert!(cx.debug_bounds("recent-sessions-all").is_none());
        drop(shell);
    }

    /// Answers what the changes panel asks of a branch with commits `own`
    /// over the commit "base".
    fn answer_history(hub: &Entity<SyncHub>, own: &[&str], cx: &mut VisualTestContext) {
        use chasm_protocol::{FetchBody, FetchReq, HistoryBase, HistoryCommit, WorktreeHistory};
        let commit = |oid: &str| HistoryCommit {
            oid: oid.into(),
            parents: Vec::new(),
            subject: oid.into(),
            body: String::new(),
            body_cut: false,
            author: "A".into(),
            authored_ms: 0,
            committed_ms: 0,
            turn: None,
            pushed: false,
            cut_off: false,
        };
        let history = WorktreeHistory {
            head: Some(own.first().copied().unwrap_or("base").into()),
            branch: Some("topic".into()),
            base: Some(HistoryBase {
                name: "main".into(),
                tip: Some("base".into()),
                fork: Some("base".into()),
                new: Vec::new(),
                new_total: 0,
                conflicts: None,
                conflicts_total: 0,
            }),
            commits: own.iter().map(|oid| commit(oid)).collect(),
            total: own.len() as u32,
            earlier: vec![commit("base")],
            ..WorktreeHistory::default()
        };
        // An answer may have the panel ask again.
        loop {
            let state = asked_for(hub, cx, |w| matches!(w, FetchReq::GitState { .. })).0;
            let body = FetchBody::GitState {
                state: Default::default(),
                moved: None,
            };
            hub.update(cx, |hub, cx| hub.answer(state, Ok(body), cx));
            cx.run_until_parked();
            if asked_for(hub, cx, |w| matches!(w, FetchReq::GitState { .. })).0 == state {
                break;
            }
        }
        let asked = asked_for(hub, cx, |w| matches!(w, FetchReq::WorktreeHistory { .. })).0;
        let history = Box::new(history);
        hub.update(cx, |hub, cx| {
            hub.answer(asked, Ok(FetchBody::WorktreeHistory { history }), cx)
        });
        cx.run_until_parked();
    }

    fn click_on(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// The worktree and the scope the changes panel shows, if it is open.
    fn in_changes(
        shell: &Entity<Shell>,
        cx: &VisualTestContext,
    ) -> Option<(WorktreeRef, chasm_protocol::ChangeScope)> {
        shell.read_with(cx, |shell, cx| {
            let (worktree, scope) = shell.shown_changes()?.read(cx).showing();
            Some((worktree?.clone(), scope.clone()))
        })
    }

    fn commit_scope(oid: &str) -> chasm_protocol::ChangeScope {
        chasm_protocol::ChangeScope::Commits {
            first: oid.into(),
            last: oid.into(),
        }
    }

    /// A commit of a worktree without tabs opens the changes panel on it,
    /// and moves the panel there when it is open on something else.
    #[gpui::test]
    fn a_quiet_worktree_s_commit_opens_in_the_changes_panel(cx: &mut TestAppContext) {
        cx.update(crate::changes::init);
        let (shell, hub, topic, cx) = show_quiet(cx);
        answer_sessions(&hub, 0, "/topic", cx);
        answer_log_of(&hub, &["two", "one"], cx);
        assert_eq!(in_changes(&shell, cx), None);
        click_on("worktree-commit-1", cx);
        answer_history(&hub, &["two", "one"], cx);
        let at = |oid| Some((topic.clone(), commit_scope(oid)));
        assert_eq!(in_changes(&shell, cx), at("one"));

        click_on("worktree-commit-0", cx);
        assert_eq!(in_changes(&shell, cx), at("two"));
        // The panel has the keys.
        cx.simulate_keystrokes("[");
        cx.run_until_parked();
        assert_eq!(in_changes(&shell, cx), at("one"));
        cx.simulate_keystrokes("]");
        cx.run_until_parked();
        assert_eq!(in_changes(&shell, cx), at("two"));

        shell.update(cx, |shell, cx| shell.close_changes(cx));
        cx.run_until_parked();
        assert_eq!(in_changes(&shell, cx), None);
        assert!(cx.debug_bounds("worktree-commit-0").is_some());
    }

    #[gpui::test]
    fn the_commit_a_quiet_worktree_sits_on_opens_too(cx: &mut TestAppContext) {
        let (shell, hub, topic, cx) = show_quiet(cx);
        answer_sessions(&hub, 0, "/topic", cx);
        answer_log_of(&hub, &[], cx);
        click_on("worktree-commit-0", cx);
        answer_history(&hub, &[], cx);
        assert_eq!(in_changes(&shell, cx), Some((topic, commit_scope("base"))));
    }

    /// A commit rewritten since the list was read leaves the panel on what
    /// it shows, and its hash is copied.
    #[gpui::test]
    fn a_quiet_worktree_s_commit_that_is_gone_is_copied(cx: &mut TestAppContext) {
        let (shell, hub, topic, cx) = show_quiet(cx);
        answer_sessions(&hub, 0, "/topic", cx);
        answer_log_of(&hub, &["old", "one"], cx);
        let copied = |cx: &mut VisualTestContext| {
            let item = cx.read_from_clipboard();
            item.and_then(|item| item.text())
        };
        // With the panel closed, it opens on the whole branch.
        click_on("worktree-commit-0", cx);
        answer_history(&hub, &["new", "one"], cx);
        let whole = chasm_protocol::ChangeScope::Branch {};
        assert_eq!(in_changes(&shell, cx), Some((topic.clone(), whole)));
        assert_eq!(copied(cx).as_deref(), Some("old"));

        // Open on another commit, it stays there.
        click_on("worktree-commit-1", cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        click_on("worktree-commit-0", cx);
        assert_eq!(in_changes(&shell, cx), Some((topic, commit_scope("one"))));
        assert_eq!(copied(cx).as_deref(), Some("old"));
    }

    /// Past sessions that take long go under the commits shown meanwhile.
    #[gpui::test]
    fn late_past_sessions_leave_the_commits_in_place(cx: &mut TestAppContext) {
        let (_shell, hub, _, cx) = show_quiet(cx);
        answer_log(&hub, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        let before = cx
            .debug_bounds("worktree-log")
            .expect("they wait no longer");
        answer_sessions(&hub, 2, "/w/0", cx);
        assert_eq!(cx.debug_bounds("worktree-log"), Some(before));
        let sessions = cx.debug_bounds("recent-sessions").unwrap();
        assert!(sessions.top() >= before.bottom());
    }

    #[gpui::test]
    fn past_sessions_in_a_worktree_s_menu_open_history_on_them(cx: &mut TestAppContext) {
        let (shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let at = cx.debug_bounds("worktree-/topic").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, gpui::Modifiers::none());
        cx.run_until_parked();
        let above = shell.update(cx, |s, cx| {
            let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
            (items.iter().filter(|i| i.enabled && i.action.is_some()))
                .position(|i| i.label.as_ref() == "Past sessions")
                .expect("a linked worktree's menu has it")
        });
        for _ in 0..=above {
            cx.simulate_keystrokes("down");
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.menu.is_none() && s.history.is_some()));
        let topic = "/topic".to_owned();
        assert_eq!(browsed(&hub, cx), (vec![topic.clone()], Some(topic)));
    }

    /// The view of a worktree without tabs reads its log, and its Remove
    /// button opens the removal sheet, which inspects the worktree first;
    /// a merged branch with nothing uncommitted makes it the main action.
    #[gpui::test]
    fn quiet_worktree_shows_its_log_and_offers_removal(cx: &mut TestAppContext) {
        use chasm_protocol::{FetchBody, FetchReq};
        let (shell, hub, topic, cx) = show_quiet(cx);
        answer_sessions(&hub, 0, "/topic", cx);
        let (asked, _) = asked_for(&hub, cx, is_log);
        assert!(
            cx.debug_bounds("empty-new-shell").is_some(),
            "the view shows"
        );
        assert!(
            cx.debug_bounds("worktree-status").is_some(),
            "a placeholder shows"
        );
        assert!(cx.debug_bounds("empty-remove-worktree").is_some());
        shell.read_with(cx, |shell, _| assert!(!shell.worktree_done(&topic)));

        let head = chasm_protocol::LogCommit {
            oid: "abcdef0123".into(),
            subject: "landed".into(),
            committed_ms: 0,
        };
        let log = chasm_protocol::WorktreeLog {
            base: Some("main".into()),
            ahead: Some(0),
            behind: Some(3),
            moved: true,
            changed: Some(0),
            untracked: Some(0),
            commits: Vec::new(),
            head: Some(head),
        };
        hub.update(cx, |hub, cx| {
            hub.answer(asked, Ok(FetchBody::WorktreeLog { log }), cx)
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| assert!(shell.worktree_done(&topic)));
        assert!(cx.debug_bounds("worktree-log").is_some());

        let at = cx.debug_bounds("empty-remove-worktree").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        hub.read_with(cx, |hub, _| {
            assert!(
                (hub.asked().iter()).any(|(_, what)| matches!(
                    what,
                    FetchReq::InspectWorktree { worktree } if *worktree == topic
                )),
                "the removal sheet inspects the worktree"
            )
        });
    }

    #[gpui::test]
    fn worktree_plus_starts_an_agent_in_the_quiet_worktree(cx: &mut TestAppContext) {
        launch_from_row(cx, Some("new-agent-/topic"), Opens::Agent);
    }

    #[gpui::test]
    fn worktree_menu_starts_an_agent_in_the_quiet_worktree(cx: &mut TestAppContext) {
        launch_from_row(cx, None, Opens::Agent);
    }

    #[gpui::test]
    fn worktree_terminal_starts_a_shell_in_the_quiet_worktree(cx: &mut TestAppContext) {
        launch_from_row(cx, Some("new-shell-/topic"), Opens::Shell);
    }

    fn mount_quiet(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        use crate::shell::sidebar_view::tests::{index_events, rows};

        let (shell, cx) = mount(cx);
        cx.update(|_, cx| chasm_ui::menu::init(cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut listed = rows(1, 0);
        listed.extend([
            worktree("p", "/topic", Some("topic"), false),
            project("other", "Other", "/other"),
            worktree("other", "/other", Some("main"), true),
        ]);
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(WorktreeRef {
                project: ProjectId("other".into()),
                path: "/other".into(),
            }),
        });
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![selection]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, listed), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        // It shows once the line over the quiet worktrees is clicked.
        assert!(cx.debug_bounds("worktree-/topic").is_none());
        let at = cx.debug_bounds("quiet-p").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        (shell, cx)
    }

    /// The worktree in view, chosen with another, is filled as that one is,
    /// without its card's outline, and neither row moves.
    #[gpui::test]
    fn a_chosen_branch_row_looks_the_same_in_view(cx: &mut TestAppContext) {
        let (_shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(2),
            worktree: Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: "/topic".into(),
            }),
        });
        let events = crate::shell::tests::workspace_events(cx, 1, vec![selection]);
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
        let alt = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        let rows = ["worktree-/topic", "worktree-/w/0"];
        let bounds = |cx: &mut VisualTestContext| rows.map(|r| cx.debug_bounds(r).expect(r));
        // The quads painted with a fill or an outline over a row's middle,
        // no taller than a card without lines.
        let highlights = |cx: &mut VisualTestContext| {
            bounds(cx).map(|row| {
                cx.update(|window, _| {
                    let scale = window.scale_factor();
                    let row = row.scale(scale);
                    (window.painted_quads().into_iter())
                        .filter(|q| {
                            q.bounds.contains(&row.center())
                                && q.bounds.size.width >= row.size.width
                                && q.bounds.size.height < row.size.height * 2.
                        })
                        .filter(|q| {
                            let filled = q.background.as_solid().is_some_and(|c| c.a > 0.);
                            filled
                                || (q.border_color.a > 0.
                                    && q.border_widths.top != Default::default())
                        })
                        .map(|q| (q.bounds.size, q.background.as_solid(), q.border_color.a))
                        .collect::<Vec<_>>()
                })
            })
        };
        let before = bounds(cx);
        let [in_view, other] = highlights(cx);
        assert!(!in_view.is_empty(), "the worktree in view is outlined");
        assert!(other.is_empty(), "{other:?}");
        for row in before {
            cx.simulate_click(row.center(), alt);
            cx.run_until_parked();
        }
        cx.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(bounds(cx), before);
        let [in_view, other] = highlights(cx);
        assert_eq!(in_view.len(), 1, "{in_view:?}");
        assert_eq!(in_view[0].1, Some(crate::style::sel().into()));
        assert_eq!(in_view, other);
    }

    #[gpui::test]
    fn branch_rows_chosen_together_open_one_removal_of_them_all(cx: &mut TestAppContext) {
        let (shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        cx.update(|_, cx| crate::cleanup::init(cx));
        let w = |project: &str, path: &str| WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        };
        let (main, topic) = (w("p", "/w/0"), w("p", "/topic"));
        use crate::shell::tests::last_acted;
        use crate::sidebar::ChooseBy;
        let chosen = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, _| s.chosen_worktrees.ids().to_vec())
        };
        let click = |row: &'static str, keys: gpui::Modifiers, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(row).expect(row).center();
            cx.simulate_click(at, keys);
            cx.run_until_parked();
        };
        let alt = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        let shift = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };

        // ⌥ adds a row alone, then drops it.
        click("worktree-/topic", alt, cx);
        assert_eq!(chosen(cx), std::slice::from_ref(&topic));
        click("worktree-/topic", alt, cx);
        assert!(chosen(cx).is_empty());

        // ⇧ chooses the rows listed from the last one toggled to the one
        // clicked, in the sidebar's order.
        let listed = shell.read_with(cx, |s, cx| s.listed_worktrees(cx));
        assert_eq!(listed, [main.clone(), topic.clone()]);
        click("worktree-/w/0", shift, cx);
        assert_eq!(chosen(cx), [main.clone(), topic.clone()]);
        // No click selected a worktree.
        assert!(
            last_acted(cx, |a| matches!(
                a,
                Action::Layout(LayoutAction::SelectWorktree { .. })
            ))
            .is_none()
        );

        // A session chosen lets go of the worktrees, and a worktree of the
        // sessions.
        let session = shell.read_with(cx, |s, _| s.model.agents().next().unwrap().id);
        shell.update(cx, |s, cx| {
            s.sidebar_event(SidebarEvent::Choose(session, ChooseBy::Toggle), cx)
        });
        assert!(chosen(cx).is_empty());
        shell.read_with(cx, |s, _| assert!(!s.chosen.ids().is_empty()));
        click("worktree-/topic", alt, cx);
        shell.read_with(cx, |s, _| assert!(s.chosen.ids().is_empty()));
        click("worktree-/w/0", alt, cx);

        // A right click on one opens the menu of them all, in the
        // sidebar's order; its removal skips the main checkout.
        let at = cx.debug_bounds("worktree-/topic").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, gpui::Modifiers::none());
        cx.run_until_parked();
        let target = shell.read_with(cx, |s, _| s.menu.as_ref().map(|m| m.target.clone()));
        assert_eq!(
            target,
            Some(MenuTarget::Worktrees(vec![main.clone(), topic.clone()]))
        );
        let remove = shell.update(cx, |s, cx| {
            let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
            items.last().unwrap().clone()
        });
        assert_eq!(remove.label.as_ref(), "Remove 1 of 2 worktrees…");
        assert_eq!(remove.detail.as_deref(), Some("skips 1 main checkout"));
        assert_eq!(
            remove.action,
            Some(menu::Pick::RemoveWorktrees(vec![topic.clone()]))
        );

        // Picking it lets go of the rows and asks chasmd for the
        // worktrees, to check each before it goes.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert!(chosen(cx).is_empty());
        assert!(shell.read_with(cx, |s, _| s.cleanup.is_some()));
        assert!(hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .any(|(_, r)| matches!(r, chasm_protocol::FetchReq::CleanupCandidates { .. }))
        }));
    }

    fn launch_from_row(cx: &mut TestAppContext, button: Option<&'static str>, expected: Opens) {
        let (_shell, cx) = mount_quiet(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let at = cx
            .debug_bounds("worktree-/topic")
            .expect("quiet row")
            .center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.run_until_parked();
        if let Some(button) = button {
            let at = cx.debug_bounds(button).expect("worktree button").center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.simulate_click(at, gpui::Modifiers::none());
        } else {
            cx.simulate_mouse_down(at, MouseButton::Right, gpui::Modifiers::none());
            cx.run_until_parked();
            cx.simulate_keystrokes("down enter");
        }
        cx.run_until_parked();
        hub.read_with(cx, |hub, _| assert_launch(hub.acted(), expected, false));
    }

    fn assert_launch(actions: &[(ActionId, Action)], expected: Opens, already_selected: bool) {
        let edits: Vec<_> = actions
            .iter()
            .filter_map(|(_, action)| match action {
                Action::Layout(edit) => Some(edit),
                _ => None,
            })
            .collect();
        let [
            LayoutAction::Place {
                target,
                resource,
                at: Placement::NewTab { activate: true, .. },
            },
            rest @ ..,
        ] = edits.as_slice()
        else {
            panic!("expected a new tab, got {edits:?}")
        };
        assert_eq!(target.worktree.project.0, "p");
        assert_eq!(target.worktree.path, "/topic");
        match rest {
            [LayoutAction::SelectWorktree { worktree, .. }] => {
                assert_eq!(worktree, &target.worktree)
            }
            [] if already_selected => {}
            _ => panic!("unexpected edits after opening the tab: {rest:?}"),
        }
        match expected {
            Opens::Shell => assert!(matches!(resource, PlaceResource::Shell { cwd: None })),
            Opens::Agent | Opens::Project => {
                assert!(matches!(resource, PlaceResource::Agent { cwd: None, .. }))
            }
        }
    }

    #[gpui::test]
    fn project_menu_closes_the_terminal_beside_a_snoozed_agent(cx: &mut TestAppContext) {
        use crate::shell::sidebar_view::tests::index_events;
        use crate::sidebar::model::tests::{session, terminal};
        use chasm_client::Event;
        use chasm_protocol::layout::{Axis, LayoutRev, Side, WorktreeLayout};
        use chasm_protocol::{Disposition, SessionStatus, SnoozeUntil, TerminalKind};

        let (shell, cx) = mount(cx);
        cx.update(|_, cx| {
            chasm_ui::menu::init(cx);
            crate::close_project::init(cx);
        });
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let id = ProjectId("repo".into());
        let target = WorktreeRef {
            project: id.clone(),
            path: "/repo".into(),
        };
        let mut agent = session(1, "/repo", Some("repo"), SessionStatus::Idle {});
        let Row::Session(row) = &mut agent else {
            unreachable!()
        };
        row.disposition = Some(Disposition::Snoozed {
            until: SnoozeUntil::UntilNeeded {},
            since_ms: 1,
        });
        let session = row.id;
        let mut shell_row = terminal(1, "repo", "/repo", TerminalKind::Shell);
        let Row::Terminal(row) = &mut shell_row else {
            unreachable!()
        };
        row.foreground = Some("sleep".into());
        let terminal = row.id;
        let run = row.run;
        let key = "00000000000000000000000001";
        let window = key.parse().unwrap();
        let pane = key.parse().unwrap();
        let mut layout = WorktreeLayout::new(target, LayoutRev(1));
        layout
            .open_window(window, pane, Binding::Agent { session }, None, true)
            .unwrap();
        layout
            .split(
                window,
                pane,
                "00000000000000000000000002".parse().unwrap(),
                key.parse().unwrap(),
                Binding::Terminal { terminal },
                Axis::LeftRight,
                Side::After,
            )
            .unwrap();
        let mut workspace =
            crate::shell::tests::workspace_events(cx, 0, vec![Row::WorktreeLayout(layout)]);
        for event in &mut workspace {
            if let Event::Topic {
                msg:
                    chasm_protocol::ServerMsg::Snapshot {
                        body:
                            chasm_protocol::TopicSnapshot::Workspace {
                                sidebar_projects, ..
                            },
                        ..
                    },
                ..
            } = event
            {
                sidebar_projects.push(id.clone());
                sidebar_projects.push(ProjectId("empty".into()));
            }
        }
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(
                index_events(
                    handle,
                    true,
                    0,
                    vec![
                        project("repo", "Repo", "/repo"),
                        worktree("repo", "/repo", Some("main"), true),
                        project("empty", "Empty", "/empty"),
                        worktree("empty", "/empty", Some("main"), true),
                        agent,
                        shell_row,
                    ],
                ),
                cx,
            );
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();

        for (project, key) in [(id.clone(), 1), (ProjectId("empty".into()), 2)] {
            shell.update(cx, |shell, cx| {
                shell.menu = Some(OpenMenu {
                    target: MenuTarget::Project(project),
                    at: Point::default(),
                    opened: sidebar::local_now(),
                    key,
                    picks: None,
                    start: None,
                    search: Default::default(),
                    time: Default::default(),
                });
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("up enter");
            cx.run_until_parked();
            if key == 1 {
                shell.read_with(cx, |shell, _| assert!(shell.sheet.is_some()));
                cx.simulate_keystrokes("enter");
                cx.run_until_parked();
                hub.read_with(cx, |hub, _| {
                    assert!(hub.acted().iter().any(|(_, action)| matches!(
                        action, Action::CloseProject { project, plan } if *project == id
                        && plan.agents.is_empty() && plan.tab_terminals == [(terminal, run)]
                    )))
                });
            } else {
                hub.read_with(cx, |hub, _| {
                    assert!(hub.acted().iter().any(|(_, action)| matches!(
                        action, Action::RemoveSidebarProject { project } if project.0 == "empty"
                    )))
                });
            }
        }
    }

    #[gpui::test]
    fn a_project_s_menu_leads_to_its_github_levels_and_back(cx: &mut TestAppContext) {
        use crate::shell::sidebar_view::tests::{index_events, rows};
        use chasm_model::config::GithubLevel;
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| chasm_ui::menu::init(cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let id = ProjectId("p".into());
        let mut listed = rows(1, 0);
        for row in &mut listed {
            let Row::Project(p) = row else { continue };
            p.github = Some(chasm_protocol::ProjectGithub {
                url: "https://github.com/acme/acme".into(),
                choice: None,
                level: Some(GithubLevel::Everything),
                new_issues: 0,
                new_prs: 0,
                open_issues: 0,
                open_prs: 0,
            });
        }
        let workspace = crate::shell::tests::workspace_events(cx, 0, Vec::new());
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, listed), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        // Low in the window, where the menus have to move up to fit.
        let size = cx.update(|window, _| window.viewport_size());
        let at = gpui::point(gpui::px(20.), size.height - gpui::px(10.));
        shell.update(cx, |shell, cx| {
            shell.open_menu_at(MenuTarget::Project(id.clone()), at, cx)
        });
        cx.run_until_parked();
        let open = |cx: &mut VisualTestContext| {
            let panel = cx.debug_bounds("menu-panel");
            assert!(panel.is_none_or(|p| p.bottom() <= size.height));
            shell.read_with(cx, |s, _| s.menu.as_ref().map(|m| m.target.clone()))
        };
        let row = shell.update(cx, |s, cx| {
            let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
            (items.iter())
                .position(|i| i.action == Some(menu::Pick::GithubLevels(id.clone())))
                .unwrap()
        });
        let selector: &'static str = format!("menu-item-{row}").leak();
        let click = |cx: &mut VisualTestContext, selector| {
            let at = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let main = Some(MenuTarget::Project(id.clone()));
        let levels = Some(MenuTarget::ProjectGithubLevel(id.clone()));
        // In and back with the mouse, then with the keys from the row the
        // way back selects.
        click(cx, selector);
        assert_eq!(open(cx), levels);
        click(cx, "menu-item-0");
        assert_eq!(open(cx), main);
        for (keys, shown) in [
            ("right", &levels),
            ("left", &main),
            ("enter", &levels),
            ("escape", &main),
            ("escape", &None),
        ] {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert_eq!(&open(cx), shown, "{keys}");
        }
        // It opens on the choice in force, and picking one sets it.
        shell.update(cx, |shell, cx| {
            shell.open_menu_at(MenuTarget::ProjectGithubLevel(id.clone()), at, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(open(cx), None);
        hub.read_with(cx, |hub, _| {
            assert!(hub.acted().iter().any(|(_, a)| matches!(
                a,
                Action::SetGithubLevel { project, level: Some(GithubLevel::ForMe) }
                    if *project == id
            )))
        });
    }

    #[gpui::test]
    fn worktree_menu_uses_the_target_project_at_a_shared_path(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let path = "/shared";
        let mut folder = project("folder", "A folder", path);
        let Row::Project(folder_row) = &mut folder else {
            unreachable!();
        };
        folder_row.kind = chasm_protocol::ProjectKind::Folder;
        let mut linked = worktree("git", path, Some("topic"), false);
        let Row::Worktree(linked_row) = &mut linked else {
            unreachable!();
        };
        linked_row.base = Some("develop".into());
        let rows = [
            folder,
            worktree("folder", path, None, true),
            project("git", "B repository", "/repo"),
            linked,
            project("missing", "C repository", "/other"),
        ];
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build(&rows));
            let worktree = |project: &str| WorktreeRef {
                project: ProjectId(project.into()),
                path: path.into(),
            };
            let menu = |project: &str| OpenMenu {
                target: MenuTarget::Worktree(worktree(project)),
                at: Point::default(),
                opened: sidebar::local_now(),
                key: 0,
                picks: None,
                start: None,
                search: Default::default(),
                time: Default::default(),
            };

            let folder = shell.menu_items(&menu("folder"), cx).unwrap();
            assert!(!folder.iter().any(|item| item.label == "Copy branch name"));

            let linked = shell.menu_items(&menu("git"), cx).unwrap();
            assert!(linked.iter().any(|item| {
                !item.enabled && item.action == Some(menu::Pick::NewAgentIn(worktree("git")))
            }));
            assert!(linked.iter().any(|item| {
                item.enabled && item.action == Some(menu::Pick::Copy("topic".into()))
            }));
            assert!(
                linked.iter().any(|item| {
                    item.enabled && item.label == "Merge into develop and remove…"
                })
            );

            let missing = shell.menu_items(&menu("missing"), cx).unwrap();
            assert!(missing.iter().any(|item| {
                !item.enabled && item.label == "Merge into its base and remove…"
            }));

            for (project, editor, rebase) in [
                ("folder", "Open folder in editor", "Rebase onto its base"),
                ("git", "Open worktree in editor", "Rebase onto develop"),
                ("missing", "Open worktree in editor", "Rebase onto its base"),
            ] {
                shell.worktree = Some(worktree(project));
                let items = shell.palette_items(&shell.palette_origin(false, cx), cx);
                assert!(items.iter().any(|item| item.title == editor));
                assert!(items.iter().any(|item| item.title == rebase));
            }
            assert_eq!(
                shell.selected_branch(),
                Err("The selected worktree is no longer listed.")
            );
        });
    }
}
