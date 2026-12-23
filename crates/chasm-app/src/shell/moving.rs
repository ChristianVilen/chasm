//! Move to worktree…: which sessions can move, the dialog that asks where
//! to ([`crate::branch_picker`]), and the move itself. How far a move is
//! shows in the header of the session's chat; see [`super::setup`].

use chasm_model::SessionId;
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchReq, MoveOptions, MoveTarget, Rejection, WorktreeOpState,
};
use gpui::{AppContext as _, Context, Entity, WeakEntity, Window};

use super::{Notice, Shell, commands};
use crate::actions::draft::describe;
use crate::actions::worktree::operation;
use crate::branch_picker::{BranchPicker, Wanted};
use crate::sidebar::model::{AgentRow, still_to_move};

/// What the window keeps of moves besides their operations' rows.
#[derive(Default)]
pub(super) struct Moves {
    /// What chasmd last said of moving the session whose menu or dialog
    /// opened last.
    options: Option<(SessionId, MoveOptions)>,
    dialog: Option<WeakEntity<BranchPicker>>,
    /// The new worktree of the last move that was refused, for its
    /// session's dialog to offer again.
    refused: Option<(SessionId, Wanted)>,
}

impl Shell {
    /// Whether `session`'s move waits for its turn to end.
    pub(super) fn move_waits(&self, session: SessionId) -> bool {
        (self.model.move_of(session)).is_some_and(|op| op.state == WorktreeOpState::Waiting {})
    }

    /// Why the session `row` can't move to another worktree now, in a few
    /// words. One whose move waits can: the same item calls it off.
    pub(super) fn move_blocked(&self, row: &AgentRow) -> Option<String> {
        if self.move_waits(row.id) {
            return None;
        }
        if let Some(op) = self.model.setup_of(row.id) {
            let why = match (still_to_move(op), op.stopped()) {
                (true, false) => "moving",
                (true, true) => "its last move failed",
                (false, _) => "its worktree is being set up",
            };
            return Some(why.into());
        }
        if !row.harness.caps().moves {
            let name = row.harness.display_name();
            return Some(format!("{name} can't continue in another directory"));
        }
        let Some(worktree) = &row.worktree else {
            return Some("it isn't in a project".into());
        };
        if (self.model.worktree(worktree)).is_some_and(|(_, group)| group.folder) {
            return Some("the project has no git".into());
        }
        let (_, options) = (self.moves.options.as_ref()).filter(|(id, _)| *id == row.id)?;
        options.blocked.clone()
    }

    /// Asks chasmd what moving `session` means, as its menu opens.
    pub(super) fn ask_move_options(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.moves.options = None;
        let can = (self.model.agent(session)).is_some_and(|row| self.move_blocked(row).is_none());
        if !can || self.move_waits(session) {
            return;
        }
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(
                FetchReq::MoveOptions { session },
                me,
                move |this: &mut Self, _, body, cx| {
                    if let Ok(FetchBody::MoveOptions { options }) = body {
                        this.moves.options = Some((session, options));
                        cx.notify();
                    }
                },
            )
        });
    }

    /// Asks where `session` moves to.
    pub(super) fn open_move(
        &mut self,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        if self.modal_open() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            return self.hint(commands::CHASMD_AWAY, cx);
        }
        let Some(from) = (self.model.agent(session)).and_then(|row| row.worktree.clone()) else {
            return;
        };
        let options = (self.moves.options.take())
            .filter(|(id, _)| *id == session)
            .map(|(_, options)| options);
        let again = (self.moves.refused.take())
            .filter(|(id, _)| *id == session)
            .map(|(_, wanted)| wanted);
        let restore = window.focused(cx);
        let (hub, model) = (self.hub.clone(), self.model.clone());
        let view = cx.new(|cx| {
            BranchPicker::to_move(hub, model, (session, from), options, again, window, cx)
        });
        self.moves.dialog = Some(view.downgrade());
        self.host_picker(view, None, restore, window, cx);
    }

    /// Tells the open dialog that the sidebar's model changed.
    pub(super) fn moves_model_changed(&mut self, cx: &mut Context<Self>) {
        let dialog: Option<Entity<_>> = (self.moves.dialog.as_ref()).and_then(WeakEntity::upgrade);
        match dialog {
            Some(dialog) => {
                let model = self.model.clone();
                dialog.update(cx, |dialog, cx| dialog.set_model(model, cx));
            }
            None => self.moves.dialog = None,
        }
    }

    pub(super) fn move_session(
        &mut self,
        session: SessionId,
        to: MoveTarget,
        with_changes: bool,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        let wanted = match &to {
            MoveTarget::NewBranch { name, .. } => Some(Wanted {
                name: name.clone(),
                with_changes,
            }),
            MoveTarget::Worktree { .. } => None,
        };
        let action = Action::MoveSession {
            session,
            to,
            with_changes,
            go_on: false,
        };
        self.act_then(action, cx, move |this, id, result, cx| {
            let ActResult::Rejected { reason } = result else {
                return;
            };
            // The session's header says how one that started went wrong, or
            // it was cancelled.
            let began = operation(this.hub.read(cx), &this.index, id).is_some()
                || matches!(&reason, Rejection::WorktreeFailed(f)
                    if f.stage == chasm_protocol::WorktreeStage::Stopped);
            if !began {
                let why = match &reason {
                    Rejection::WorktreeFailed(failure) => failure.message.clone(),
                    Rejection::WorktreeBusy {} => "another worktree operation is running".into(),
                    reason => describe(reason),
                };
                this.notice = Some(Notice::Failed(format!("Couldn't move the session: {why}")));
                this.moves.refused = wanted.map(|wanted| (session, wanted));
                cx.notify();
            }
        });
    }

    /// Calls off `session`'s move, if it hasn't moved yet.
    pub(super) fn cancel_move(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if let Some(op) = self.model.move_of(session).cloned() {
            self.undo_create(&op, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::ActionId;
    use chasm_protocol::layout::{Binding, LayoutRev, WorktreeLayout};
    use chasm_protocol::{
        CheckoutBranch, FetchId, Key, Op, ProjectId, Row, SessionMove, SessionStatus, SetupStage,
        Topic, WorktreeFailure, WorktreeOpKind, WorktreeOpRow, WorktreeRef, WorktreeStage,
    };
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, id, index_delta, last_acted, serve_chats};
    use super::super::worktree_tests::workspace;
    use super::*;
    use crate::prefix::Cmd;
    use crate::sidebar::menu::{MenuTarget, Pick};
    use crate::sidebar::model::tests::{project, session, setup_row, worktree};
    use crate::sync::SyncHub;
    use crate::workspace::Selection;

    fn agent(cwd: &str, status: SessionStatus) -> Row {
        let mut row = session(1, cwd, Some("p"), status);
        if let Row::Session(s) = &mut row {
            s.title = Some("Fix the login page".into());
            s.profile = "work".into();
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: cwd.into(),
            });
        }
        row
    }

    /// A window on the idle session 1 in the worktree at `cwd`, of a
    /// project with the worktrees main, has and other.
    fn shown<'a>(
        cx: &'a mut TestAppContext,
        cwd: &str,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::chooser::init(cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let rows = vec![
                project("p", "Repo", "/repo"),
                worktree("p", "/repo", Some("main"), true),
                worktree("p", "/has", Some("has"), false),
                worktree("p", "/other", Some("other"), false),
                agent(cwd, SessionStatus::Idle {}),
            ];
            hub.apply_events(index_events(index, true, 0, rows), cx);
        });
        let at = WorktreeRef {
            project: ProjectId("p".into()),
            path: cwd.into(),
        };
        let mut layout = WorktreeLayout::new(at, LayoutRev(2));
        let shows = Binding::Agent { session: id(1) };
        layout
            .open_window(id(10), id(11), shows, None, true)
            .unwrap();
        workspace(cx, layout);
        serve_chats(cx);
        (shell, cx)
    }

    fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<BranchPicker> {
        shell.update_in(cx, |s, window, cx| {
            assert_eq!(s.blocked(Cmd::MoveToWorktree, cx), None);
            s.run(Cmd::MoveToWorktree, window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            s.moves
                .dialog
                .as_ref()
                .unwrap()
                .upgrade()
                .expect("it opens")
        })
    }

    fn asked(cx: &mut VisualTestContext, is: impl Fn(&FetchReq) -> bool) -> FetchId {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter().rev()).find_map(|(id, req)| is(req).then_some(*id))
        })
        .expect("it was asked")
    }

    fn answer(cx: &mut VisualTestContext, req: FetchId, body: FetchBody) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| hub.answer(req, Ok(body), cx));
        cx.run_until_parked();
    }

    fn tell(cx: &mut VisualTestContext, options: MoveOptions) {
        let req = asked(cx, |r| matches!(r, FetchReq::MoveOptions { .. }));
        answer(cx, req, FetchBody::MoveOptions { options });
    }

    fn dirty() -> MoveOptions {
        MoveOptions {
            from: "main".into(),
            from_path: "/repo".into(),
            base: Some("main".into()),
            changed: 3,
            files: vec!["src/a.rs".into(), "b.rs".into(), "c.md".into()],
            tasks: vec!["cargo test".into()],
            ..MoveOptions::default()
        }
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    fn moved(cx: &mut VisualTestContext) -> Option<(MoveTarget, bool)> {
        last_acted(cx, |a| matches!(a, Action::MoveSession { .. })).map(|(_, a)| match a {
            Action::MoveSession {
                to, with_changes, ..
            } => (to, with_changes),
            _ => unreachable!(),
        })
    }

    fn new_branch(name: &str) -> MoveTarget {
        MoveTarget::NewBranch {
            name: name.into(),
            base: None,
        }
    }

    fn drawn(cx: &mut VisualTestContext, what: &'static str) -> bool {
        cx.run_until_parked();
        cx.debug_bounds(what).is_some()
    }

    fn click(cx: &mut VisualTestContext, what: &'static str) {
        cx.run_until_parked();
        let at = cx.debug_bounds(what).expect(what).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn enter_moves_to_a_new_worktree_of_a_free_name(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let view = open(&shell, cx);
        assert_eq!(
            view.read_with(cx, |v, cx| v.typed_text(cx)),
            "fix-the-login-page"
        );
        // The branches there are come after, and one has the name.
        let req = asked(cx, |r| matches!(r, FetchReq::CheckoutBranches { .. }));
        let branches = vec![CheckoutBranch {
            name: "origin/fix-the-login-page".into(),
            remote: Some("origin".into()),
            author: String::new(),
            at_ms: None,
        }];
        let body = FetchBody::CheckoutBranches {
            github: true,
            base: Some("main".into()),
            branches,
            unreachable: Vec::new(),
        };
        answer(cx, req, body);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.typed_text(cx), "fix-the-login-page-2");
            assert_eq!(v.names(), ["fix-the-login-page-2", "has", "other"]);
            assert_eq!(v.highlighted().as_deref(), Some("fix-the-login-page-2"));
        });
        press(cx, "enter");
        let to = new_branch("fix-the-login-page-2");
        assert_eq!(moved(cx), Some((to, false)));
        shell.read_with(cx, |s, _| assert!(s.chooser.is_none()));
    }

    #[gpui::test]
    fn a_name_that_cannot_be_one_lights_nothing(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let view = open(&shell, cx);
        // Typing replaces the name offered.
        press(cx, "h a s .");
        view.read_with(cx, |v, _| {
            assert_eq!(v.refused(), Some("not a valid branch name"));
            assert_eq!(v.highlighted(), None);
        });
        press(cx, "enter");
        assert_eq!(moved(cx), None);
        press(cx, "backspace backspace");
        view.read_with(cx, |v, _| {
            assert_eq!(v.refused(), None);
            assert_eq!(v.names(), ["ha", "has"]);
        });
        press(cx, "backspace backspace m a i n");
        view.read_with(cx, |v, _| {
            assert_eq!(v.refused(), Some("the chat is here"));
            assert_eq!(v.highlighted(), None);
        });
    }

    #[gpui::test]
    fn from_a_worktree_main_comes_first(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/other");
        let view = open(&shell, cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.typed_text(cx), "");
            assert_eq!(v.names(), ["main", "has"]);
        });
        press(cx, "enter");
        let path = "/repo".to_owned();
        assert_eq!(moved(cx), Some((MoveTarget::Worktree { path }, false)));
    }

    /// What `keys` move an agent with uncommitted changes to, and whether
    /// those come along.
    fn moved_by(cx: &mut TestAppContext, keys: &str) -> Option<(MoveTarget, bool)> {
        let (shell, cx) = shown(cx, "/repo");
        open(&shell, cx);
        tell(cx, dirty());
        assert!(drawn(cx, "move-bring") && drawn(cx, "move-stops"));
        press(cx, keys);
        moved(cx)
    }

    #[gpui::test]
    fn changes_stay_unless_asked(cx: &mut TestAppContext) {
        let to = new_branch("fix-the-login-page");
        assert_eq!(moved_by(cx, "enter"), Some((to, false)));
    }

    #[gpui::test]
    fn tab_brings_the_changes(cx: &mut TestAppContext) {
        let to = new_branch("fix-the-login-page");
        assert_eq!(moved_by(cx, "tab enter"), Some((to, true)));
    }

    #[gpui::test]
    fn tab_again_leaves_them(cx: &mut TestAppContext) {
        let to = new_branch("fix-the-login-page");
        assert_eq!(moved_by(cx, "tab tab enter"), Some((to, false)));
    }

    #[gpui::test]
    fn changes_never_come_to_a_worktree_that_is_there(cx: &mut TestAppContext) {
        let to = MoveTarget::Worktree {
            path: "/has".into(),
        };
        assert_eq!(moved_by(cx, "tab down enter"), Some((to, false)));
    }

    #[gpui::test]
    fn the_dialog_keeps_its_size(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        open(&shell, cx);
        let size = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds("move-to-worktree").unwrap().size
        };
        let opened = size(cx);
        for keys in ["z", "z z .", "backspace backspace backspace"] {
            press(cx, keys);
            assert_eq!(size(cx), opened, "{keys}");
        }
        // Lines told of before it shows make it taller once.
        tell(cx, dirty());
        let lines = size(cx);
        click(cx, "move-bring");
        press(cx, "down");
        assert_eq!(size(cx), lines);
    }

    #[gpui::test]
    fn the_menu_says_why_a_session_stays(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let item = |cx: &mut VisualTestContext| {
            shell.update(cx, |s, cx| {
                s.ask_move_options(id(1), cx);
                s.open_menu_at(MenuTarget::Session(id(1)), Default::default(), cx);
            });
            cx.run_until_parked();
        };
        let read = |cx: &mut VisualTestContext| {
            shell.update(cx, |s, cx| {
                let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
                let item = (items.into_iter())
                    .find(|i| {
                        matches!(
                            i.action,
                            Some(Pick::MoveToWorktree(_) | Pick::CancelMove(_))
                        )
                    })
                    .unwrap();
                (item.label.to_string(), item.enabled, item.detail)
            })
        };
        item(cx);
        assert_eq!(read(cx).0, "Move to worktree…");
        assert!(read(cx).1);
        let blocked = Some("something else is changing its worktree".to_owned());
        tell(
            cx,
            MoveOptions {
                blocked: blocked.clone(),
                ..MoveOptions::default()
            },
        );
        let (_, enabled, detail) = read(cx);
        assert!(!enabled);
        assert_eq!(detail.map(|d| d.to_string()), blocked);
        // One that waits is called off from the same place.
        index_delta(cx, 1, op(WorktreeOpState::Waiting {}, false));
        item(cx);
        let (label, enabled, _) = read(cx);
        assert_eq!((label.as_str(), enabled), ("Don't move to worktree", true));
        shell.update_in(cx, |s, window, cx| s.run(Cmd::MoveToWorktree, window, cx));
        assert!(last_acted(cx, |a| matches!(a, Action::StopWorktreeOp { .. })).is_some());
        index_delta(cx, 2, op(WorktreeOpState::Running {}, false));
        item(cx);
        let (label, enabled, detail) = read(cx);
        assert_eq!((label.as_str(), enabled), ("Move to worktree…", false));
        assert_eq!(detail.map(|d| d.to_string()).as_deref(), Some("moving"));
    }

    fn op_id() -> ActionId {
        "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap()
    }

    /// Session 1's move from main to the new worktree `new`.
    fn op(state: WorktreeOpState, moved: bool) -> Vec<Op> {
        let row = WorktreeOpRow {
            session: Some(id(1)),
            steps: vec!["Check out files".into(), "cargo fetch".into()],
            step: u32::from(moved),
            stage: Some(match moved {
                true => SetupStage::Hook {},
                false => SetupStage::Checkout {},
            }),
            can_continue: moved,
            moves: Some(SessionMove {
                from: "main".into(),
                from_path: "/repo".into(),
                moved,
                with_changes: false,
            }),
            ..setup_row(op_id(), "/new", state)
        };
        upsert(row)
    }

    fn upsert(row: WorktreeOpRow) -> Vec<Op> {
        vec![Op::Upsert(Box::new(Row::WorktreeOp(Box::new(row))))]
    }

    fn failed(stage: WorktreeStage) -> WorktreeOpState {
        WorktreeOpState::Failed {
            failure: WorktreeFailure {
                stage,
                message: "No space left on device".into(),
                exit_code: None,
                output: String::new(),
                truncated: false,
            },
        }
    }

    fn buttons(cx: &mut VisualTestContext) -> Vec<&'static str> {
        cx.run_until_parked();
        let all = [
            "setup-cancel",
            "setup-skip",
            "setup-stay",
            "setup-remove",
            "setup-output",
            "setup-continue",
            "setup-retry",
        ];
        (all.into_iter())
            .filter(|b| cx.debug_bounds(b).is_some())
            .collect()
    }

    #[gpui::test]
    fn the_header_follows_a_move(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let edge = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, cx| {
                s.selected_chat().unwrap().read(cx).session();
            });
            cx.debug_bounds("composer-action").map(|b| b.top())
        };
        let composer = edge(cx);
        assert!(buttons(cx).is_empty());
        // The agent is still at work, so its own status stays.
        index_delta(cx, 1, op(WorktreeOpState::Waiting {}, false));
        assert_eq!(buttons(cx), ["setup-cancel"]);
        assert!(!drawn(cx, "setup-status") && !drawn(cx, "setup-line"));
        index_delta(cx, 2, op(WorktreeOpState::Running {}, false));
        assert_eq!(buttons(cx), ["setup-cancel"]);
        assert!(drawn(cx, "setup-status") && drawn(cx, "setup-line"));
        index_delta(cx, 3, op(failed(WorktreeStage::Create), false));
        assert_eq!(buttons(cx), ["setup-stay", "setup-retry"]);
        assert!(drawn(cx, "setup-detail"));
        assert_eq!(edge(cx), composer);
        // Without room for it, why it failed is left to the panel.
        let roomy = cx.update(|window, _| window.viewport_size());
        cx.simulate_resize(gpui::size(gpui::px(620.), roomy.height));
        assert_eq!(buttons(cx), ["setup-stay", "setup-retry"]);
        assert!(!drawn(cx, "setup-detail"));
        cx.simulate_resize(roomy);
        assert!(drawn(cx, "setup-detail"));
        click(cx, "setup-stay");
        assert!(last_acted(cx, |a| matches!(a, Action::DismissWorktreeOp { .. })).is_some());
        // Staying changes nothing of what is in view, and says nothing.
        shell.read_with(cx, |s, _| {
            assert_eq!(s.selected(), Some(Selection::Agent(id(1))));
            assert_eq!(s.toasts.toasts.iter().count(), 0);
        });
        index_delta(cx, 4, vec![Op::Remove(Key::WorktreeOp { id: op_id() })]);
        assert!(buttons(cx).is_empty());
    }

    #[gpui::test]
    fn a_worktree_that_is_there_says_nothing_of_a_session_on_its_way(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let to_has = |ago: i64| WorktreeOpRow {
            session: Some(id(1)),
            kind: WorktreeOpKind::Move,
            stage: Some(SetupStage::Move {}),
            step_started_ms: crate::sidebar::now_ms() - ago,
            moves: Some(SessionMove {
                from: "main".into(),
                from_path: "/repo".into(),
                moved: false,
                with_changes: false,
            }),
            ..setup_row(op_id(), "/has", WorktreeOpState::Running {})
        };
        // Most are over before there is anything to say.
        index_delta(cx, 1, upsert(to_has(0)));
        assert!(buttons(cx).is_empty() && !drawn(cx, "setup-status"));
        index_delta(cx, 2, upsert(to_has(5_000)));
        assert_eq!(buttons(cx), ["setup-cancel"]);
        assert!(!drawn(cx, "worktree-op-/has"));
        shell.read_with(cx, |s, _| {
            let has = WorktreeRef {
                project: ProjectId("p".into()),
                path: "/has".into(),
            };
            assert!(s.model.setup_in(&has).is_none());
            assert!(s.model.move_of(id(1)).is_some());
        });
    }

    #[gpui::test]
    fn a_refused_move_says_why_unless_its_header_does(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let send = |cx: &mut VisualTestContext| {
            shell.update(cx, |s, cx| {
                s.move_session(id(1), new_branch("x"), false, cx)
            });
            let (id, _) = last_acted(cx, |a| matches!(a, Action::MoveSession { .. })).unwrap();
            id
        };
        let action = send(cx);
        let reason = Rejection::CannotMove {
            reason: "there is a branch x already".into(),
        };
        ack(cx, action, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| {
            assert!(matches!(&s.notice, Some(Notice::Failed(why))
                if why == "Couldn't move the session: there is a branch x already"));
        });
        // The dialog offers again what was asked for.
        let action = send(cx);
        let reason = Rejection::WorktreeBusy {};
        ack(cx, action, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| {
            assert!(matches!(&s.notice, Some(Notice::Failed(why))
                if why == "Couldn't move the session: another worktree operation is running"));
        });
        let view = open(&shell, cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.typed_text(cx), "x");
            assert_eq!(v.highlighted().as_deref(), Some("x"));
        });
        press(cx, "escape");
        let action = send(cx);
        let state = failed(WorktreeStage::Create);
        let WorktreeOpState::Failed { failure } = state.clone() else {
            unreachable!()
        };
        let row = WorktreeOpRow {
            session: Some(id(1)),
            ..setup_row(action, "/x", state)
        };
        index_delta(cx, 1, upsert(row));
        let reason = Rejection::WorktreeFailed(failure);
        ack(cx, action, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| assert!(s.notice.is_none()));
    }
}
