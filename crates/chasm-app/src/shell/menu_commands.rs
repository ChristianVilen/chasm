//! What the sidebar's session and worktree menus do beyond the commands
//! that act on what is shown: stopping a session's turn or forking it
//! (showing it first when no pane shows it), opening it in a split,
//! changing a worktree's base from a list of its project's branches, and
//! asking a worktree's agent to open a pull request.

use chasm_protocol::layout::{Axis, Beside, PaneEdit, Ratio, Side};

use super::*;
use crate::prefix::Cmd;

/// How long a menu's command waits for its session's chat to be ready
/// before giving up with the reason it can't run.
pub(super) const PENDING: Duration = Duration::from_secs(5);

/// A command from a session's menu, waiting for its chat to be shown.
pub(super) struct PendingCmd {
    session: SessionId,
    cmd: Cmd,
    /// Tells this command from later ones when its time runs out.
    key: u64,
    /// Why it couldn't run yet, said when it gives up.
    why: &'static str,
}

impl PendingCmd {
    pub(super) fn session(&self) -> SessionId {
        self.session
    }
}

/// Where "Open in split right" puts a session.
enum SplitAt {
    /// A new pane right of `anchor`, as it isn't in one.
    Place { window: WindowId, anchor: PaneId },
    /// Its pane `pane`, moved right of `anchor`.
    Move {
        window: WindowId,
        anchor: PaneId,
        pane: PaneId,
    },
}

/// The branches fetched for a worktree's Change base list.
pub(super) struct BaseBranches {
    worktree: WorktreeRef,
    /// Where the list opens.
    at: Point<Pixels>,
    req: chasm_protocol::FetchId,
    branches: Option<Vec<String>>,
}

impl Shell {
    /// Opens the menu for `target` at `at`, as the menu it replaces was.
    pub(super) fn open_menu_at(
        &mut self,
        target: MenuTarget,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menus_opened += 1;
        self.menu = Some(OpenMenu {
            target,
            at,
            opened: sidebar::local_now(),
            key: self.menus_opened,
            picks: None,
            start: None,
            search: Default::default(),
            time: Default::default(),
        });
        cx.notify();
    }

    /// Runs `cmd`, Stop turn or Fork, on `session`: on its chat if a pane
    /// shows it, else once showing it has brought its chat up.
    pub(super) fn run_on_session(&mut self, session: SessionId, cmd: Cmd, cx: &mut Context<Self>) {
        let shown = (self.slots.values().filter_map(|s| s.chat.as_ref()))
            .chain(self.loose_chat.as_ref())
            .find(|c| c.read(cx).session() == session)
            .cloned();
        if let Some(chat) = shown {
            if let Err(why) = self.run_on_chat(session, cmd, &chat, cx) {
                self.notice = Some(Notice::Failed(why.to_owned()));
            }
            cx.notify();
            return;
        }
        self.show(Selection::Agent(session), cx);
        self.pending_cmds += 1;
        let key = self.pending_cmds;
        self.pending_cmd = Some(PendingCmd {
            session,
            cmd,
            key,
            why: "Its chat didn't open.",
        });
        if cmd == Cmd::ForkSession {
            self.await_chat(None, ChatAhead::of("Forking the chat…"), Spot::Tab, cx);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PENDING).await;
            this.update(cx, |this, cx| {
                if (this.pending_cmd.as_ref()).is_some_and(|p| p.key == key) {
                    this.give_up_pending_cmd(cx);
                }
            })
        })
        .detach();
        cx.notify();
    }

    /// Drops the menu's command waiting for its session, saying why it
    /// couldn't run.
    fn give_up_pending_cmd(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_cmd.take() {
            self.notice = Some(Notice::Failed(pending.why.to_owned()));
            self.never_asked(cx);
            self.say_unsent(cx);
            cx.notify();
        }
    }

    fn run_on_chat(
        &mut self,
        session: SessionId,
        cmd: Cmd,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        match cmd {
            Cmd::StopTurn => {
                if let Some(why) = chat.read(cx).stop_blocked(cx) {
                    return Err(why);
                }
                chat.update(cx, |chat, cx| chat.stop_turn(cx));
            }
            Cmd::ForkSession => {
                if self.forking.is_some() {
                    return Err("A fork is on its way.");
                }
                let at = chat.read(cx).fork_point(cx)?;
                self.fork(session, at, chat, cx);
            }
            _ => {}
        }
        Ok(())
    }

    /// Runs the menu's command waiting for its session once that
    /// session's chat is the selected one and can take it. Stop turn gives
    /// up once the chat shows the turn over, so it never stops a later one.
    pub(super) fn run_pending_cmd(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending_cmd else {
            return;
        };
        let (session, cmd) = (pending.session, pending.cmd);
        if self.panes_covered() || self.selected() != Some(Selection::Agent(session)) {
            return;
        }
        let Some(chat) = self.selected_chat().cloned() else {
            return;
        };
        if chat.read(cx).session() != session {
            return;
        }
        match self.run_on_chat(session, cmd, &chat, cx) {
            Ok(()) => self.pending_cmd = None,
            Err(why) => {
                if let Some(pending) = &mut self.pending_cmd {
                    pending.why = why;
                }
                if cmd == Cmd::StopTurn && chat.read(cx).turn_over(cx) {
                    self.give_up_pending_cmd(cx);
                }
            }
        }
    }

    /// Where `session` opens in a split right of its worktree's selected
    /// pane, or why it can't.
    fn split_at(
        &self,
        session: SessionId,
        cx: &App,
    ) -> Result<(WorktreeRef, SplitAt), &'static str> {
        let row = self.model.agent(session).ok_or("not listed")?;
        let worktree = row.worktree.clone().ok_or("not in a worktree")?;
        let Some((View::Workspace(view), _)) = self.hub.read(cx).view(&self.workspace) else {
            return Err("no layout yet");
        };
        let layout = (self.ops).picked(view.layouts.get(&worktree).ok_or("no tab to split")?);
        let window = (layout.active)
            .and_then(|id| layout.window(id))
            .ok_or("no tab to split")?;
        let anchor = window.selected;
        let at = match layout.find(&Binding::Agent { session }) {
            None => SplitAt::Place {
                window: window.id,
                anchor,
            },
            Some((_, pane)) if pane == anchor => return Err("selected in its tab"),
            Some((_, pane)) => SplitAt::Move {
                window: window.id,
                anchor,
                pane,
            },
        };
        Ok((worktree, at))
    }

    /// Why `session` can't open in a split now, as its menu says.
    pub(super) fn split_blocked(&self, session: SessionId, cx: &App) -> Option<&'static str> {
        self.split_at(session, cx).err()
    }

    /// Shows `session` in a split right of its worktree's selected pane:
    /// a new pane, or its own pane moved there.
    pub(super) fn open_in_split(&mut self, session: SessionId, cx: &mut Context<Self>) {
        let Ok((worktree, at)) = self.split_at(session, cx) else {
            return;
        };
        let target = workspace::target(&worktree);
        let selection = Selection::Agent(session);
        match at {
            SplitAt::Place { window, anchor } => self.layout_showing(
                LayoutAction::Place {
                    target,
                    resource: PlaceResource::Existing {
                        binding: Binding::Agent { session },
                    },
                    at: Placement::Split {
                        window,
                        pane: anchor,
                        axis: Axis::LeftRight,
                        side: Side::After,
                    },
                },
                selection,
                cx,
            ),
            SplitAt::Move {
                window,
                anchor,
                pane,
            } => {
                let beside = Beside {
                    anchor,
                    axis: Axis::LeftRight,
                    side: Side::After,
                    share: Ratio::HALF,
                };
                self.layout(
                    LayoutAction::Pane {
                        target: target.clone(),
                        pane,
                        edit: PaneEdit::Move {
                            beside: Some(beside),
                            focus: None,
                        },
                    },
                    cx,
                );
                self.layout_showing(
                    LayoutAction::SelectPane {
                        target,
                        window,
                        pane,
                    },
                    selection,
                    cx,
                );
            }
        }
        self.select_worktree_showing(worktree, Some(selection), cx);
    }

    /// Asks for the branches of `worktree`'s project, to list them at `at`
    /// as its possible bases once they come.
    pub(super) fn ask_base_branches(
        &mut self,
        worktree: WorktreeRef,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let me = cx.weak_entity();
        let project = worktree.project.clone();
        let req = self.hub.update(cx, |hub, _| {
            hub.fetch_to(
                chasm_protocol::FetchReq::Branches { project },
                me,
                Self::base_branches_fetched,
            )
        });
        self.base_branches = Some(BaseBranches {
            worktree,
            at,
            req,
            branches: None,
        });
    }

    fn base_branches_fetched(&mut self, fetched: &crate::sync::Fetched, cx: &mut Context<Self>) {
        let Some(asked) = self.base_branches.as_mut().filter(|b| b.req == fetched.req) else {
            return;
        };
        match &fetched.body {
            Ok(chasm_protocol::FetchBody::Branches { branches }) => {
                asked.branches = Some(branches.clone());
                let (worktree, at) = (asked.worktree.clone(), asked.at);
                // Another menu opened meanwhile keeps its place.
                if self.menu.is_none() {
                    self.open_menu_at(MenuTarget::Base(worktree), at, cx);
                }
            }
            Ok(_) | Err(_) => {
                self.base_branches = None;
                self.notice = Some(Notice::Failed(
                    "Couldn't list the project's branches.".to_owned(),
                ));
                cx.notify();
            }
        }
    }

    /// The branches listed for `worktree`'s Change base, once fetched.
    pub(super) fn base_branches_of(&self, worktree: &WorktreeRef) -> Option<&[String]> {
        (self.base_branches.as_ref())
            .filter(|b| b.worktree == *worktree)
            .and_then(|b| b.branches.as_deref())
    }

    /// Asks an agent of `worktree` to open a pull request with `/pr`: the
    /// shown agent if it works there, else its most recently active one,
    /// else a new agent started there for it. The agent shows.
    pub(super) fn create_pull_request_in(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        if !self.lists_current(cx) {
            return;
        }
        let Some((_, group)) = self.model.worktree(&worktree) else {
            return;
        };
        let shown = match self.selected() {
            Some(Selection::Agent(session)) => Some(session),
            _ => None,
        };
        let agents = (group.agents.iter()).filter(|a| !a.archived());
        let agent = (agents.clone().find(|a| Some(a.id) == shown))
            .or_else(|| agents.max_by_key(|a| a.last_activity_ms))
            .map(|a| a.id);
        self.notice = None;
        if let Some(session) = agent {
            self.send_pr(session, cx);
            return;
        }
        let action = Action::NewSession {
            cwd: worktree.path.clone(),
            harness: self.new_harness(Some(&worktree.project), cx),
            resume: None,
            fork: false,
            ask_approvals: false,
            parent: None,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        };
        let id = self.act_then(action, cx, |this, id, result, cx| {
            match result {
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    ..
                } => {
                    this.chat_made(id, session);
                    this.send_pr(session, cx)
                }
                ActResult::Done { .. } => this.ask_refused(id, cx),
                ActResult::Rejected { reason } => {
                    this.notice = Some(Notice::Failed(format!(
                        "No agent for the pull request: {}",
                        describe(&reason)
                    )));
                    this.ask_refused(id, cx);
                    this.say_unsent(cx);
                }
            }
            cx.notify();
        });
        self.await_chat(Some(id), ChatAhead::new(&AgentIntent::Chat), Spot::Tab, cx);
    }

    /// Starts an agent in `worktree`, which has none, asks it to commit what
    /// is uncommitted there, and shows it.
    pub(super) fn start_to_commit(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        let harness = self.new_harness(Some(&worktree.project), cx);
        let action = Action::NewSession {
            cwd: worktree.path.clone(),
            harness,
            resume: None,
            fork: false,
            ask_approvals: false,
            parent: None,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        };
        let agent = crate::harness::short_name(harness);
        let started = self.actions.clone().update(cx, |actions, cx| {
            actions.start_to_commit(worktree, agent, action, cx)
        });
        let Some(id) = started else {
            return;
        };
        self.notice = None;
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.on_acked(id, me, |this: &mut Self, _, result, cx| {
                match result {
                    ActResult::Done {
                        created: Some(Created::Session { session }),
                        ..
                    } => this.show(Selection::Agent(session), cx),
                    ActResult::Done { .. } => {}
                    ActResult::Rejected { reason } => {
                        this.notice = Some(Notice::Failed(format!(
                            "No agent to commit: {}",
                            describe(&reason)
                        )));
                    }
                }
                cx.notify();
            })
        });
    }

    /// Sends `/pr` to `session`, after any prompts queued for it, and
    /// shows it.
    fn send_pr(&mut self, session: SessionId, cx: &mut Context<Self>) {
        let action = Action::Send {
            session,
            text: "/pr".to_owned(),
            attachments: Vec::new(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        };
        self.act_then(action, cx, |this, _, result, cx| {
            if let ActResult::Rejected { reason } = result {
                this.notice = Some(Notice::Failed(format!(
                    "Couldn't ask for the pull request: {}",
                    describe(&reason)
                )));
                cx.notify();
            }
        });
        self.show(Selection::Agent(session), cx);
    }

    /// Makes `base` the base of `worktree`'s branch.
    pub(super) fn set_base(&mut self, worktree: WorktreeRef, base: String, cx: &mut Context<Self>) {
        self.base_branches = None;
        self.notice = None;
        let action = Action::SetWorktreeBase {
            worktree,
            base: base.clone(),
        };
        self.act_then(action, cx, move |this, _, result, cx| {
            match result {
                ActResult::Done { .. } => this.hint(format!("The base is now {base}"), cx),
                ActResult::Rejected { reason } => {
                    this.notice = Some(Notice::Failed(format!(
                        "Couldn't change the base: {}",
                        describe(&reason)
                    )));
                }
            }
            cx.notify();
        });
    }
}
