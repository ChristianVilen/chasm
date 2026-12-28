//! Side chats from the shell's side: starting one a chat asks for,
//! showing the pane chasmd placed it in, deleting one, and reopening those
//! whose panes were closed, the last closed first (`reopen-side-chat`) or
//! from their parent's header.

use chasm_protocol::layout::{Axis, Placed, Side};

use super::*;
use crate::actions::Busy;

/// The most closed side chats remembered for reopening.
const REMEMBERED: usize = 32;

/// The side chats whose panes the user closed, the last closed last, each
/// with its parent. One reopened, deleted or archived since may still be
/// here: [`Shell::reopenable`] decides.
#[derive(Default)]
pub(super) struct ClosedSideChats(Vec<(SessionId, SessionId)>);

impl ClosedSideChats {
    fn closed(&mut self, session: SessionId, parent: SessionId) {
        self.0.retain(|(s, _)| *s != session);
        self.0.push((session, parent));
        if self.0.len() > REMEMBERED {
            self.0.remove(0);
        }
    }

    fn forget(&mut self, session: SessionId) {
        self.0.retain(|(s, _)| *s != session);
    }

    /// The last closed of those `ok` takes, `parent`'s first.
    fn pick(&self, parent: Option<SessionId>, ok: impl Fn(SessionId) -> bool) -> Option<SessionId> {
        let newest = |of: Option<SessionId>| {
            (self.0.iter().rev())
                .find(|(s, p)| of.is_none_or(|of| of == *p) && ok(*s))
                .map(|(s, _)| *s)
        };
        parent
            .and_then(|p| newest(Some(p)))
            .or_else(|| newest(None))
    }
}

impl Shell {
    /// The row of `session` if it is a side chat, in any profile.
    pub(super) fn side_chat_row(&self, session: SessionId) -> Option<&AgentRow> {
        (self.model.agent(session))
            .or_else(|| self.all.agent(session))
            .filter(|a| a.role.is_side_chat())
    }

    /// Whether `session` is a side chat that can be shown again: kept,
    /// not archived, and in no pane of any worktree.
    fn reopenable(&self, session: SessionId, cx: &App) -> bool {
        let kept = self.side_chat_row(session).is_some_and(|a| !a.archived());
        kept && !self.placed(session, cx)
    }

    /// Whether a pane of any worktree shows `session`.
    pub(super) fn placed(&self, session: SessionId, cx: &App) -> bool {
        match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => {
                workspace::find(view, Selection::Agent(session)).is_some()
            }
            _ => false,
        }
    }

    /// The side chats of `parent` that can be shown again, oldest first.
    pub(super) fn closed_side_chats(&self, parent: SessionId, cx: &App) -> Vec<&AgentRow> {
        let all = (self.all.side_chats_of(parent)).filter(|a| !self.placed(a.id, cx));
        all.collect()
    }

    /// The side chat `reopen-side-chat` would show: the last closed of the
    /// selected agent's parent's, else of any, else the newest of the
    /// parent's kept ones in no pane, as its menu lists them: those a
    /// restore or an undo brought back.
    pub(super) fn side_chat_to_reopen(&self, cx: &App) -> Option<SessionId> {
        let parent = self.chat_in_view().map(|id| {
            (self.side_chat_row(id))
                .and_then(|a| a.role.side_chat_of())
                .unwrap_or(id)
        });
        self.closed_side_chats
            .pick(parent, |s| self.reopenable(s, cx))
            .or_else(|| {
                let kept = self.closed_side_chats(parent?, cx);
                kept.last().map(|a| a.id)
            })
    }

    /// Remembers the side chats among the agents `panes` of the selected
    /// worktree's tab `window` show, which are closing, to reopen.
    pub(super) fn closing_panes(
        &mut self,
        worktree: &WorktreeRef,
        window: WindowId,
        panes: &[PaneId],
        cx: &App,
    ) {
        let sessions: Vec<SessionId> = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => (view.layouts.get(worktree))
                .and_then(|l| l.windows.iter().find(|w| w.id == window))
                .map(|w| {
                    (panes.iter())
                        .filter_map(|p| match w.root.binding(*p) {
                            Some(Binding::Agent { session }) => Some(*session),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        // The selected pane's last, as the one closed last.
        let selected = self.chat_in_view();
        let (mut rest, last): (Vec<_>, Vec<_>) =
            sessions.into_iter().partition(|s| Some(*s) != selected);
        rest.extend(last);
        for session in rest {
            if let Some(parent) = self
                .side_chat_row(session)
                .and_then(|a| a.role.side_chat_of())
            {
                self.closed_side_chats.closed(session, parent);
            }
        }
    }

    /// Asks chasmd for the side chat of `parent` that `asked` wants, and
    /// shows it once placed, with the attachments it takes from `parent`'s
    /// draft. Refused, the command goes back in `chat`'s draft, and the
    /// reason shows as `parent`'s notice.
    pub(super) fn start_side_chat(
        &mut self,
        parent: SessionId,
        asked: &chat::SideChatRequested,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        let action = Action::StartSideChat {
            session: parent,
            question: asked.question.clone(),
        };
        let actions = self.actions.clone();
        let sent = actions.update(cx, |a, cx| a.act(Busy::SideChat(parent), action, cx));
        let (draft, chat) = (asked.draft.clone(), chat.downgrade());
        let attachments = asked.attachments.clone();
        let Some(id) = sent else {
            chat.update(cx, |c, cx| c.restore_side_chat_draft(&draft, cx))
                .ok();
            return;
        };
        let spot = self.side_chat_spot(Some(parent));
        self.await_chat(Some(id), ChatAhead::of("Starting a side chat…"), spot, cx);
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.on_acked(id, this, move |this: &mut Self, id, result, cx| {
                if let ActResult::Done {
                    created:
                        Some(Created::Placed {
                            resource: Placed::Agent { session },
                            ..
                        }),
                    ..
                } = &result
                {
                    this.chat_made(id, *session);
                } else {
                    this.ask_refused(id, cx);
                }
                if let ActResult::Rejected { reason } = &result {
                    // The generic wording says nothing of why.
                    if matches!(reason, chasm_protocol::Rejection::NotPlaceable {}) {
                        actions.update(cx, |a, cx| {
                            a.set_notice(
                                parent,
                                "A side chat needs the session to be in a worktree of a project or Home"
                                    .to_owned(),
                                cx,
                            )
                        });
                    }
                    let restored = chat
                        .update(cx, |c, cx| c.restore_side_chat_draft(&draft, cx))
                        .is_ok();
                    // Its chat is gone: the draft takes it back.
                    if !restored {
                        actions.update(cx, |a, cx| {
                            if a.draft(parent).is_none_or(|d| d.is_blank()) {
                                a.edited(parent, &draft, cx);
                            }
                        });
                    }
                }
                if let Some(side) = this.side_chat_placed(&result, cx) {
                    this.actions.clone().update(cx, |a, cx| {
                        a.move_attachments(parent, side, &attachments, cx)
                    });
                }
            });
        });
    }

    /// Shows the side chat chasmd placed, as `result` says; which it is.
    fn side_chat_placed(
        &mut self,
        result: &ActResult,
        cx: &mut Context<Self>,
    ) -> Option<SessionId> {
        let ActResult::Done {
            created:
                Some(Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                }),
            ..
        } = result
        else {
            return None;
        };
        let session = *session;
        self.closed_side_chats.forget(session);
        let shown = Selection::Agent(session);
        if self.selected() == Some(shown) {
            self.focus_selected = true;
            cx.notify();
        } else if self.placed(session, cx) {
            self.show(shown, cx);
        }
        // Otherwise its pane isn't in the layout yet: chasmd selects it there,
        // and showing it from here would open it in a tab of its own.
        Some(session)
    }

    /// Shows `session`, a side chat whose pane was closed, beside its
    /// parent again.
    pub(super) fn reopen_side_chat(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.lists_current(cx) {
            return;
        }
        self.notice = None;
        // Asked once: refused, the next `reopen-side-chat` takes another.
        self.closed_side_chats.forget(session);
        let parent = self
            .side_chat_row(session)
            .and_then(|a| a.role.side_chat_of());
        let id = self.act_then(
            Action::ReopenSideChat { session },
            cx,
            |this, id, result, cx| {
                if !matches!(
                    &result,
                    ActResult::Done {
                        created: Some(_),
                        ..
                    }
                ) {
                    this.ask_refused(id, cx);
                }
                if let ActResult::Rejected { reason } = &result {
                    this.notice = Some(Notice::Failed(format!(
                        "Couldn't reopen the side chat: {}",
                        describe(reason)
                    )));
                    cx.notify();
                }
                this.side_chat_placed(&result, cx);
            },
        );
        let chat = ChatAhead {
            session: Some(session),
            ..ChatAhead::of("Opening the side chat…")
        };
        let spot = self.side_chat_spot(parent);
        self.await_chat(Some(id), chat, spot, cx);
    }

    /// Where chasmd puts another side chat of `parent`: below the newest
    /// one beside it, else right of it.
    fn side_chat_spot(&self, parent: Option<SessionId>) -> Spot {
        let Some((parent, tab)) = parent.zip(self.tab.as_ref()) else {
            return Spot::Tab;
        };
        let leaves = tab.window.root.leaves();
        let of = |session: SessionId| {
            (leaves.iter())
                .find(|(_, b)| **b == Binding::Agent { session })
                .map(|(pane, _)| *pane)
        };
        let newest = (self.all.side_chats_of(parent))
            .filter_map(|a| of(a.id))
            .last();
        match (newest, of(parent)) {
            (Some(side), Some(_)) => self.beside(side, Axis::TopBottom, Side::After),
            (_, Some(pane)) => self.beside(pane, Axis::LeftRight, Side::After),
            (_, None) => Spot::Tab,
        }
    }

    /// `reopen-side-chat`: shows again the side chat closed last, the
    /// selected agent's first.
    pub(super) fn reopen_last_side_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.side_chat_to_reopen(cx) {
            self.reopen_side_chat(session, cx);
        }
    }

    /// Deletes `session`, a side chat, for good.
    pub(super) fn delete_side_chat(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        self.notice = None;
        self.closed_side_chats.forget(session);
        self.act_then(
            Action::DeleteSideChat { session },
            cx,
            |this, _, result, cx| {
                if let ActResult::Rejected { reason } = &result {
                    this.notice = Some(Notice::Failed(format!(
                        "Couldn't delete the side chat: {}",
                        describe(reason)
                    )));
                    cx.notify();
                }
            },
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use chasm_protocol::layout::{Node, Ratio, WorkspaceSelection, WorktreeLayout};
    use chasm_protocol::{Disposition, Row, SessionStatus};
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount, rows};
    use super::super::tests::{ack, id, last_acted, serve_chats, workspace_events};
    use super::*;

    /// The parent, and its side chats: the one in a pane, and one closed.
    pub(in crate::shell) const PARENT: u8 = 0;
    const OPEN: u8 = 1;
    const CLOSED: u8 = 2;

    fn worktree() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/0".into(),
        }
    }

    /// The Index: agent 0 in `/w/0`, with side chats 1 and 2, `open`'s
    /// status `status`, and `closed` archived if `archived`.
    fn index(status: SessionStatus, archived: bool) -> Vec<Row> {
        let mut listed = rows(1, 0);
        let mut chats = Vec::new();
        for row in &mut listed {
            if let Row::Session(s) = row
                && s.id == id(OPEN)
            {
                s.role = chasm_protocol::SessionRole::SideChat { of: id(PARENT) };
                s.status = status.clone();
                let mut closed = s.clone();
                closed.id = id(CLOSED);
                closed.status = SessionStatus::Idle {};
                closed.created_ms += 1;
                closed.disposition = archived.then_some(Disposition::Archived { since_ms: 0 });
                chats.push(Row::Session(closed));
            }
        }
        listed.extend(chats);
        listed
    }

    /// `/w/0`'s one tab: the parent's pane 1 and, beside it, the open side
    /// chat's pane 2 if `split`; `selected` selected.
    fn layout(rev: u64, split: bool, selected: u8) -> Vec<Row> {
        let leaf = |pane: u8, session: u8| {
            Node::leaf(
                id(pane),
                Binding::Agent {
                    session: id(session),
                },
            )
        };
        let root = match split {
            true => Node::Split {
                divider: id(100),
                axis: chasm_protocol::layout::Axis::LeftRight,
                ratio: Ratio::HALF,
                first: Box::new(leaf(1, PARENT)),
                second: Box::new(leaf(2, OPEN)),
            },
            false => leaf(1, PARENT),
        };
        let mut layout = WorktreeLayout::new(worktree(), LayoutRev(rev));
        layout.windows.push(chasm_protocol::layout::Window {
            id: id(50),
            name: None,
            root,
            selected: id(selected),
            zoomed: false,
        });
        layout.active = Some(id(50));
        vec![
            Row::WorktreeLayout(layout),
            Row::WorkspaceSelection(WorkspaceSelection {
                rev: LayoutRev(rev),
                worktree: Some(worktree()),
            }),
        ]
    }

    /// A shell showing `/w/0`'s tab, `selected` its selected pane, with
    /// the open side chat's pane if `split`.
    pub(in crate::shell) fn shown(
        cx: &mut TestAppContext,
        open: SessionStatus,
        split: bool,
        selected: u8,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        serve(cx, 0, index(open, false), layout(1, split, selected));
        (shell, cx)
    }

    fn serve(cx: &mut VisualTestContext, seq: u64, index_rows: Vec<Row>, layout: Vec<Row>) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = workspace_events(cx, seq, layout);
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, seq == 0, seq, index_rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        serve_chats(cx);
    }

    fn draft(cx: &mut VisualTestContext, session: SessionId) -> String {
        cx.update(|_, cx| {
            (Actions::global(cx).read(cx).draft(session))
                .map(|d| d.text().to_owned())
                .unwrap_or_default()
        })
    }

    /// A debug selector, as gpui takes it.
    fn sel(selector: String) -> &'static str {
        Box::leak(selector.into_boxed_str())
    }

    fn run(shell: &Entity<Shell>, cmd: prefix::Cmd, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| shell.run(cmd, window, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn btw_and_side_start_a_side_chat_and_a_refusal_puts_the_draft_back(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, SessionStatus::Idle {}, true, 1);
        let parent = id(PARENT);
        let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
        cx.update(|window, cx| {
            let focus = chat.read(cx).composer_focus(cx).expect("an active chat");
            window.focus(&focus, cx);
        });
        let ask = |typed: &str, cx: &mut VisualTestContext| {
            cx.simulate_input(typed);
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(draft(cx, parent), "", "the draft clears as it is asked");
            chat.read_with(cx, |chat, cx| {
                assert!(chat.composer_editor().read(cx).text().is_empty())
            });
            let start = |a: &Action| matches!(a, Action::StartSideChat { .. });
            last_acted(cx, start).expect("a side chat asked for")
        };
        let (sent, action) = ask("/side and this?", cx);
        let question = Some("and this?".to_owned());
        assert_eq!(
            action,
            Action::StartSideChat {
                session: parent,
                question
            }
        );
        let created = Some(Created::Placed {
            row: None,
            window: id(50),
            pane: id(3),
            resource: Placed::Agent {
                session: id(CLOSED),
            },
        });
        ack(
            cx,
            sent,
            ActResult::Done {
                created,
                draft_rev: None,
            },
        );
        assert_eq!(draft(cx, parent), "", "taken, it stays out of the draft");

        let (sent, action) = ask("/btw why is it so?", cx);
        let question = Some("why is it so?".to_owned());
        assert_eq!(
            action,
            Action::StartSideChat {
                session: parent,
                question
            }
        );
        let reason = Rejection::Unsupported {};
        ack(cx, sent, ActResult::Rejected { reason });
        assert_eq!(
            draft(cx, parent),
            "/btw why is it so?",
            "refused, it comes back"
        );
    }

    #[gpui::test]
    fn side_alone_moves_the_attachments_to_the_side_chat_once_it_is_placed(
        cx: &mut TestAppContext,
    ) {
        use chasm_model::Attachment;
        let (shell, cx) = shown(cx, SessionStatus::Idle {}, true, 1);
        let (parent, side): (SessionId, SessionId) = (id(PARENT), id(OPEN));
        let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
        cx.update(|window, cx| {
            let focus = chat.read(cx).composer_focus(cx).expect("an active chat");
            window.focus(&focus, cx);
        });
        let image = |n: char| Attachment::Image {
            blob: chasm_model::BlobId::try_from(n.to_string().repeat(64)).unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        let attach = |session, list: Vec<Attachment>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                Actions::global(cx).update(cx, |a, cx| a.set_attachments(session, list, cx))
            });
        };
        let attached = |session, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                (Actions::global(cx).read(cx).draft(session))
                    .map(|d| d.attachments().to_vec())
                    .unwrap_or_default()
            })
        };
        attach(side, vec![image('a')], cx);
        attach(parent, vec![image('b')], cx);
        let start = |a: &Action| matches!(a, Action::StartSideChat { .. });
        let ask = |cx: &mut VisualTestContext| {
            cx.simulate_input("/side");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            last_acted(cx, start).expect("a side chat asked for")
        };
        let (sent, action) = ask(cx);
        assert_eq!(
            action,
            Action::StartSideChat {
                session: parent,
                question: None
            }
        );
        let reason = Rejection::Unsupported {};
        ack(cx, sent, ActResult::Rejected { reason });
        assert_eq!(draft(cx, parent), "/side", "refused, it comes back");
        assert_eq!(attached(parent, cx), [image('b')]);

        chat.update(cx, |chat, cx| {
            chat.composer_editor()
                .clone()
                .update(cx, |e, cx| e.set_text("", cx))
        });
        cx.run_until_parked();
        let (sent, _) = ask(cx);
        let created = Some(Created::Placed {
            row: None,
            window: id(50),
            pane: id(2),
            resource: Placed::Agent { session: side },
        });
        // One attached meanwhile stays.
        attach(parent, vec![image('b'), image('c')], cx);
        ack(
            cx,
            sent,
            ActResult::Done {
                created,
                draft_rev: None,
            },
        );
        assert_eq!(attached(side, cx), [image('a'), image('b')]);
        assert_eq!(attached(parent, cx), [image('c')]);
        let select = |a: &Action| matches!(a, Action::Layout(LayoutAction::SelectPane { pane, .. }) if *pane == id(2));
        assert!(last_acted(cx, select).is_some(), "its pane is shown");
    }

    #[gpui::test]
    fn a_popup_s_mention_is_never_drawn_as_raw_text_before_its_chip(cx: &mut TestAppContext) {
        use super::super::command_popup::Target;
        use chasm_config::Paste;
        let (shell, cx) = shown(cx, SessionStatus::Idle {}, false, 1);
        let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
        let editor = chat.read_with(cx, |chat, _| chat.composer_editor().clone());
        let text = "@/w/0/notes.md ".to_owned();
        // Each frame as drawn, with what its draw left queued still queued.
        let mut inserted = false;
        for frame in 0..12 {
            cx.update(|window, cx| {
                if frame == 0 {
                    shell.update(cx, |shell, cx| {
                        let target = Target::Composer(chat.downgrade());
                        shell.deliver(target, Paste::Paste, text.clone(), cx);
                    });
                }
                window.refresh();
                window.draw(cx).clear(cx);
                let editor = editor.read(cx);
                if editor.text().is_empty() {
                    return;
                }
                inserted = true;
                assert_eq!(editor.text(), text);
                assert_eq!(editor.chips().len(), 1, "drawn as raw text before its chip");
            });
        }
        assert!(inserted, "the result never reached the composer");
    }

    #[gpui::test]
    fn a_side_chat_pane_is_headed_side_chat_with_its_dot_and_deletes(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, SessionStatus::Working {}, true, 2);
        let open: SessionId = id(OPEN);
        let parent: SessionId = id(PARENT);
        assert!(
            cx.debug_bounds(sel(format!("side-chat-header-{open}")))
                .is_some()
        );
        assert!(
            cx.debug_bounds(sel(format!("side-chat-dot-{open}")))
                .is_some(),
            "working, it shows its dot"
        );
        // The parent lists the one closed.
        assert!(
            cx.debug_bounds(sel(format!("side-chats-{parent}")))
                .is_some()
        );
        let delete = cx
            .debug_bounds(sel(format!("delete-side-chat-{open}")))
            .expect("its delete button");
        cx.simulate_click(delete.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let delete = |a: &Action| matches!(a, Action::DeleteSideChat { .. });
        let sent = last_acted(cx, delete).map(|(_, a)| a);
        assert_eq!(sent, Some(Action::DeleteSideChat { session: open }));
    }

    #[gpui::test]
    fn double_clicking_the_parent_title_in_a_split_renames_the_session(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, SessionStatus::Idle {}, true, 1);
        cx.update(|_, cx| crate::tabs::init(cx));
        let parent: SessionId = id(PARENT);
        let selector = sel(format!("session-title-{parent}"));
        let position = cx
            .debug_bounds(selector)
            .expect("the session title")
            .center();
        let renaming = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| shell.renaming.as_ref()?.session())
        };
        let rename = |a: &Action| matches!(a, Action::RenameSession { .. });
        cx.simulate_click(position, gpui::Modifiers::none());
        assert_eq!(renaming(cx), None);

        let double_click = |cx: &mut VisualTestContext| {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 2,
                first_mouse: false,
            });
            cx.run_until_parked();
            assert_eq!(renaming(cx), Some(parent));
            cx.simulate_input("new session title");
        };
        double_click(cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(renaming(cx), None);
        assert!(last_acted(cx, rename).is_none());

        double_click(cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(renaming(cx), None);
        shell.read_with(cx, |shell, _| {
            let agent = shell.model.agent(parent);
            assert_ne!(sidebar::model::agent_name(agent), "new session title");
            assert_eq!(shell.header_title(parent, agent), "new session title");
        });
        assert_eq!(
            last_acted(cx, rename).map(|(_, action)| action),
            Some(Action::RenameSession {
                session: parent,
                title: "new session title".into(),
            })
        );
    }

    #[gpui::test]
    fn reopen_shows_the_side_chat_closed_last_until_it_is_archived(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, SessionStatus::Idle {}, true, 2);
        let open: SessionId = id(OPEN);
        assert!(
            cx.debug_bounds(sel(format!("side-chat-header-{open}")))
                .is_some()
        );
        assert!(
            cx.debug_bounds(sel(format!("side-chat-dot-{open}")))
                .is_none()
        );
        let reopening = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, cx| shell.side_chat_to_reopen(cx))
        };
        let closed: SessionId = id(CLOSED);
        // Shown in a pane, it isn't one to reopen. The one never closed
        // here is, as the parent's menu lists it: a restore or an undo
        // brought it back.
        assert_eq!(reopening(&shell, cx), Some(closed));
        run(&shell, prefix::Cmd::ClosePane, cx);
        let close = |a: &Action| matches!(a, Action::Layout(LayoutAction::ClosePane { .. }));
        assert!(last_acted(cx, close).is_some(), "its pane closes");
        // chasmd closed it.
        serve(
            cx,
            1,
            index(SessionStatus::Idle {}, false),
            layout(2, false, 1),
        );
        assert_eq!(reopening(&shell, cx), Some(open));
        run(&shell, prefix::Cmd::ReopenSideChat, cx);
        let reopen = |a: &Action| matches!(a, Action::ReopenSideChat { .. });
        let sent = last_acted(cx, reopen).map(|(_, a)| a);
        assert_eq!(sent, Some(Action::ReopenSideChat { session: open }));

        // Archived since, it is skipped for the kept one.
        let archive = |ids: &[SessionId]| {
            let mut rows = index(SessionStatus::Idle {}, false);
            for row in &mut rows {
                if let Row::Session(s) = row
                    && ids.contains(&s.id)
                {
                    s.disposition = Some(Disposition::Archived { since_ms: 0 });
                }
            }
            rows
        };
        serve(cx, 2, archive(&[open]), layout(3, false, 1));
        assert_eq!(reopening(&shell, cx), Some(closed));
        serve(cx, 3, archive(&[open, closed]), layout(4, false, 1));
        assert_eq!(reopening(&shell, cx), None);
        let blocked = shell.read_with(cx, |shell, cx| {
            shell.blocked(prefix::Cmd::ReopenSideChat, cx)
        });
        assert!(blocked.is_some());
    }

    #[test]
    fn the_last_closed_is_reopened_first_its_parents_before_others() {
        let s = |n: u8| -> SessionId { id(n + 10) };
        let mut closed = ClosedSideChats::default();
        closed.closed(s(11), s(1));
        closed.closed(s(21), s(2));
        closed.closed(s(12), s(1));
        let any = |_| true;
        assert_eq!(closed.pick(None, any), Some(s(12)));
        assert_eq!(closed.pick(Some(s(2)), any), Some(s(21)));
        // A parent with none closed takes the last of any.
        assert_eq!(closed.pick(Some(s(3)), any), Some(s(12)));
        // One that can't be shown again is skipped.
        assert_eq!(closed.pick(Some(s(1)), |c| c != s(12)), Some(s(11)));
        assert_eq!(closed.pick(Some(s(2)), |c| c != s(21)), Some(s(12)));
        // Closed again, it is the last closed.
        closed.closed(s(11), s(1));
        assert_eq!(closed.pick(None, any), Some(s(11)));
        closed.forget(s(11));
        assert_eq!(closed.pick(None, any), Some(s(12)));
        assert_eq!(closed.pick(None, |_| false), None);
    }
}
