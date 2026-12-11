//! The commands that act on the shown session, its chat or the selected
//! project as their menus and buttons do: why each can't run now, and
//! running it. A command that opens a menu opens it where the palette
//! was, so the keys go on from there.

use chasm_model::SessionId;
use gpui::{App, Context, Point, Window, px};

use super::{OpenMenu, PendingSheet, Shell};
use crate::actions::focus::FocusOp;
use crate::chat::{ChatView, ComposerMenu};
use crate::prefix::Cmd;
use crate::sidebar::menu::{self, MenuCtx, MenuTarget, OpenIn};
use crate::sidebar::model::AgentRow;
use crate::workspace::Selection;
use chasm_protocol::ProjectKind;

impl Shell {
    /// The shown session's row, or why there is none to act on.
    fn shown_agent(&self) -> Result<&AgentRow, &'static str> {
        match self.selected() {
            Some(Selection::Agent(id)) => self.model.agent(id).ok_or("No session is shown."),
            _ => Err("No session is shown."),
        }
    }

    /// The shown session's row, while it isn't archived.
    fn live_agent(&self) -> Result<&AgentRow, &'static str> {
        self.shown_agent().and_then(|r| {
            (!r.archived())
                .then_some(r)
                .ok_or("The session is archived.")
        })
    }

    fn menu_ctx(&self, session: SessionId, cx: &App) -> MenuCtx {
        let can_act = self.hub.read(cx).state().can_act();
        self.actions_shown.sidebar.menu_ctx(session, can_act)
    }

    /// The shown session's chat, or why there is none.
    fn shown_chat(&self, cx: &App) -> Result<&gpui::Entity<ChatView>, &'static str> {
        let row = self.shown_agent()?;
        (self.selected_chat())
            .filter(|c| c.read(cx).session() == row.id)
            .ok_or("The session's chat isn't shown.")
    }

    /// Why a session or project command can't run now; `None` for the
    /// other commands too.
    pub(super) fn session_blocked(&self, cmd: Cmd, cx: &App) -> Option<String> {
        let why = |r: Result<(), &str>| r.err().map(str::to_owned);
        match cmd {
            Cmd::ArchiveSession => {
                let row = match self.shown_agent() {
                    Ok(row) if row.archived() => {
                        return why(Err("The session is archived already."));
                    }
                    Ok(row) => row,
                    Err(e) => return why(Err(e)),
                };
                let ctx = self.menu_ctx(row.id, cx);
                menu::archive_why(row, ctx).map(|w| format!("The session can't be archived: {w}."))
            }
            Cmd::RestoreSession => (self.focus_model(cx).archived.is_empty())
                .then(|| "No session is archived.".to_owned()),
            Cmd::SnoozeSession => why(self.live_agent().map(drop)),
            Cmd::WakeSession => match self.live_agent() {
                Ok(row) if !row.snoozed() => why(Err("The session isn't snoozed.")),
                Ok(row) => self.unavailable(row, cx),
                Err(e) => why(Err(e)),
            },
            Cmd::ToggleRead => match self.live_agent() {
                Ok(row) if menu::read_op(row).is_none() => {
                    why(Err("The session has no finished turn to mark."))
                }
                Ok(row) => self.unavailable(row, cx),
                Err(e) => why(Err(e)),
            },
            Cmd::StopAgent => match self.live_agent() {
                Ok(row) if !crate::sidebar::has_process(row) => {
                    why(Err("The session's agent isn't running."))
                }
                Ok(row) => {
                    let process = self.agent_process(row, cx);
                    menu::stop_why(row, self.menu_ctx(row.id, cx), &process)
                        .map(|w| format!("The agent can't be stopped now: {w}."))
                }
                Err(e) => why(Err(e)),
            },
            Cmd::HandOver => match self.live_agent() {
                Ok(_) if self.handing_over.is_some() => why(Err("A hand-over is on its way.")),
                Ok(row) => self.unavailable(row, cx),
                Err(e) => why(Err(e)),
            },
            Cmd::StopTurn => match self.shown_chat(cx) {
                Ok(chat) => chat.read(cx).stop_blocked(cx).map(str::to_owned),
                Err(e) => why(Err(e)),
            },
            Cmd::ForkSession => match self.shown_chat(cx) {
                Ok(_) if self.forking.is_some() => why(Err("A fork is on its way.")),
                Ok(chat) => why(chat.read(cx).fork_point(cx).map(drop)),
                Err(e) => why(Err(e)),
            },
            Cmd::EditLastPrompt => match self.shown_chat(cx) {
                Ok(chat) => chat.read(cx).rewind_blocked(cx).map(str::to_owned),
                Err(e) => why(Err(e)),
            },
            Cmd::ChooseModel | Cmd::ChooseMode | Cmd::ChooseEffort | Cmd::ChooseAgent => match self
                .shown_chat(cx)
            {
                Ok(chat) => (chat.read(cx).menu_blocked(composer_menu(cmd), cx)).map(str::to_owned),
                Err(e) => why(Err(e)),
            },
            Cmd::FocusComposer => why(self.shown_chat(cx).map(drop)),
            Cmd::RevealInFinder => (self.selected_worktree().is_none())
                .then(|| "No worktree is selected to reveal.".to_owned()),
            Cmd::RecentlyRemoved => {
                let project = self.selected_project_kind();
                match project {
                    None => why(Err("No project is selected.")),
                    Some(ProjectKind::Git) => None,
                    Some(_) => why(Err("A folder project has no worktrees.")),
                }
            }
            Cmd::CloseProject => match self.selected_worktree() {
                None => why(Err("No project is selected.")),
                Some(_) => None,
            },
            _ => None,
        }
    }

    /// Why nothing can be done to `row` now, as its menu says, in a
    /// sentence.
    fn unavailable(&self, row: &AgentRow, cx: &App) -> Option<String> {
        (self.menu_ctx(row.id, cx).unavailable())
            .map(|w| format!("The session can't change now: {w}."))
    }

    fn selected_project_kind(&self) -> Option<ProjectKind> {
        let worktree = self.selected_worktree()?;
        (self.model.projects.iter())
            .find(|p| p.id == worktree.project)
            .map(|p| p.kind)
    }

    /// Runs a session or project command, once [`Self::blocked`] let it.
    pub(super) fn run_session_cmd(
        &mut self,
        cmd: Cmd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.shown_agent().map(|r| r.id);
        let chat = self.shown_chat(cx).ok().cloned();
        // The palette that ran it is gone: the chat takes input again now
        // rather than at the next frame, so it can act.
        if let Some(chat) = &chat {
            let mode = crate::chat::Mode::of(true, self.overlays_panes());
            chat.update(cx, |chat, cx| chat.set_mode(mode, cx));
        }
        let act = |this: &mut Self, op: FocusOp, cx: &mut Context<Self>| {
            if let Ok(session) = session {
                this.focus_act(session, op, cx);
            }
        };
        match cmd {
            Cmd::ArchiveSession => act(self, FocusOp::Archive, cx),
            Cmd::WakeSession => act(self, FocusOp::Wake, cx),
            Cmd::ToggleRead => {
                if let Some(op) = self.shown_agent().ok().and_then(menu::read_op) {
                    act(self, op, cx);
                }
            }
            Cmd::StopAgent => {
                if let Ok(row) = self.shown_agent() {
                    let run = self.agent_process(row, cx).run;
                    act(self, FocusOp::StopAgent(run), cx);
                }
            }
            Cmd::RestoreSession => self.open_menu_here(MenuTarget::Archived, window, cx),
            Cmd::SnoozeSession => {
                if let Ok(session) = session {
                    self.open_menu_here(MenuTarget::Session(session), window, cx);
                }
            }
            Cmd::HandOver => {
                if let Ok(session) = session {
                    self.open_menu_here(MenuTarget::Harness(session), window, cx);
                }
            }
            Cmd::StopTurn => {
                if let Some(chat) = chat {
                    chat.update(cx, |chat, cx| chat.stop_turn(cx));
                }
            }
            Cmd::ForkSession => {
                let at = chat.as_ref().and_then(|c| c.read(cx).fork_point(cx).ok());
                if let (Ok(session), Some(chat), Some(at)) = (session, chat, at) {
                    self.fork(session, at, &chat, cx);
                }
            }
            Cmd::EditLastPrompt => {
                let prompts = chat
                    .as_ref()
                    .and_then(|c| c.read(cx).rewind_prompts(cx).ok());
                if let (Ok(session), Some(prompts)) = (session, prompts) {
                    self.pending_sheet = Some(PendingSheet::Rewind {
                        session,
                        selected: prompts.len() - 1,
                        prompts,
                    });
                    cx.notify();
                }
            }
            Cmd::ChooseModel | Cmd::ChooseMode | Cmd::ChooseEffort | Cmd::ChooseAgent => {
                if let Some(chat) = chat {
                    chat.update(cx, |chat, cx| {
                        chat.open_menu(composer_menu(cmd), window, cx)
                    });
                }
            }
            Cmd::FocusComposer => {
                if let Some(chat) = chat {
                    chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
                }
            }
            Cmd::ShowHistory => self.open_history(window, cx),
            Cmd::RevealInFinder => {
                if let Some(worktree) = self.selected_worktree() {
                    self.open_worktree(&worktree, OpenIn::Finder, cx);
                }
            }
            Cmd::RecentlyRemoved => {
                if let Some(worktree) = self.selected_worktree() {
                    self.pending_sheet = Some(PendingSheet::RecentlyRemoved(worktree.project));
                    cx.notify();
                }
            }
            Cmd::CloseProject => {
                if let Some(worktree) = self.selected_worktree() {
                    self.close_or_remove(worktree.project, cx);
                }
            }
            _ => {}
        }
    }

    /// Opens the menu of `target` where the palette shows, near the top
    /// of the window's middle, or closes it if it is open.
    fn open_menu_here(&mut self, target: MenuTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.as_ref().is_some_and(|m| m.target == target) {
            self.menu = None;
            cx.notify();
            return;
        }
        let size = window.viewport_size();
        self.menus_opened += 1;
        self.menu = Some(OpenMenu {
            target,
            at: Point::new(size.width / 2. - px(130.), size.height * 0.13),
            opened: crate::sidebar::local_now(),
            key: self.menus_opened,
            picks: None,
        });
        cx.notify();
    }
}

fn composer_menu(cmd: Cmd) -> ComposerMenu {
    match cmd {
        Cmd::ChooseMode => ComposerMenu::Mode,
        Cmd::ChooseEffort => ComposerMenu::Effort,
        Cmd::ChooseAgent => ComposerMenu::Agent,
        _ => ComposerMenu::Model,
    }
}
