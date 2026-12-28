//! Opening a session a search found, at the message it was found by
//! ([`crate::chat::FoundMessage`]), or at what sent a prompt. The latest result opened is the one
//! that shows, however long an earlier one takes to be restored or
//! started.

use std::rc::Rc;

use chasm_model::SessionMention;
use chasm_protocol::{Action, HistoryHit, SessionId};
use gpui::{Context, Entity};

use super::Shell;
use super::opening::{ChatAhead, Spot};
use crate::actions::focus::FocusOp;
use crate::chat::{ChatView, FoundMessage, Goal, ShowSending};
use crate::search::{self, Continue};
use crate::workspace::{self, AgentIntent, Overlay, Selection};

/// A message to go to once its session's chat is the selected one.
pub(super) struct PendingMessage {
    pub session: SessionId,
    goal: Goal,
    /// The chat wasn't on screen when it was opened.
    fresh: bool,
}

impl Shell {
    /// Shows the Chasm session that runs what `hit` found, restores the
    /// archived one that ran it, or starts one resuming it, which shows
    /// the conversation so far.
    pub(super) fn open_hit(&mut self, hit: &HistoryHit, cx: &mut Context<Self>) {
        let continues = match search::continuation(hit) {
            Err(why) => return self.hint(why, cx),
            Ok(continues) => continues,
        };
        self.leave_found(cx);
        let found = FoundMessage::of(hit);
        match continues {
            Continue::Show(session) => {
                let shown = self.on_screen(Selection::Agent(session));
                self.pending_message = found.map(|found| PendingMessage {
                    session,
                    goal: Goal::Found(found),
                    fresh: !shown,
                });
                self.picked_again(Selection::Agent(session), cx);
                self.show_chat(session, cx);
                cx.notify();
            }
            Continue::Restore(session) => {
                self.pending_message = found.map(|found| PendingMessage {
                    session,
                    goal: Goal::Found(found),
                    fresh: true,
                });
                self.stop_typing_ahead(cx);
                self.focus_act(session, FocusOp::Restore, cx);
            }
            Continue::Session {
                harness,
                native_id,
                cwd,
            } => {
                let intent = AgentIntent::Found(found);
                if let Some((_, action, was)) = &mut self.new_agent {
                    let same = matches!(action, Action::NewSession {
                        harness: h, resume: Some(id), fork: false, ..
                    } if *h == harness && *id == native_id);
                    if same {
                        *was = intent;
                    } else if *was == AgentIntent::Behind {
                        self.next_hit = Some(hit.clone());
                        // It starts once the one before it is there.
                        let chat = ChatAhead::of("Starting a chat…");
                        self.await_chat(None, chat, Spot::Tab, cx);
                    }
                    return;
                }
                let action = Action::NewSession {
                    parent: None,
                    cwd,
                    harness,
                    resume: Some(native_id),
                    fork: false,
                    ask_approvals: false,
                    model: None,
                    effort: None,
                    mode: None,
                    last_picked: false,
                };
                self.notice = None;
                self.start_agent(action, intent, cx);
                cx.notify();
            }
        }
    }

    /// Lets go of the results opened before: none of them shows once it is
    /// ready, or goes on to its message.
    fn leave_found(&mut self, cx: &mut Context<Self>) {
        self.pending_message = None;
        self.next_hit = None;
        self.restoring.clear();
        if let Some((_, _, intent @ AgentIntent::Found(_))) = &mut self.new_agent {
            *intent = AgentIntent::Behind;
        }
        let chats: Vec<Entity<ChatView>> = (self.slots.values())
            .filter_map(|slot| slot.chat.clone())
            .chain(self.loose_chat.clone())
            .collect();
        for chat in chats {
            chat.update(cx, |chat, cx| chat.leave_message(cx));
        }
    }

    /// Shows the session a prompt came from at what sent it, an archived one
    /// to read.
    pub(super) fn show_sending(&mut self, show: &ShowSending, cx: &mut Context<Self>) {
        let session = show.session;
        self.leave_found(cx);
        self.pending_message = Some(PendingMessage {
            session,
            goal: Goal::Sending(show.prompt),
            fresh: !self.on_screen(Selection::Agent(session)),
        });
        let mention = SessionMention {
            session,
            turn: None,
        };
        if let Err(why) = self.show_session_link(mention, cx) {
            self.pending_message = None;
            self.hint(why, cx);
        }
    }

    /// Has `chat`, the archived one of `session` now shown, go to the
    /// message waiting for it.
    pub(super) fn open_archived_message(
        &mut self,
        session: SessionId,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        let waits = |m: &mut PendingMessage| m.session == session;
        if let Some(PendingMessage { goal, fresh, .. }) = self.pending_message.take_if(waits) {
            chat.update(cx, |chat, cx| chat.go_to_message(goal, fresh, cx));
        }
    }

    /// Whether `selection` is drawn, if beneath a chooser.
    fn on_screen(&self, selection: Selection) -> bool {
        !self.panes_covered()
            && workspace::visible_leaves(
                self.tab.as_ref().map(|t| &t.window),
                self.loose.and(self.leaf_in_view()),
                Overlay::None,
                true,
            )
            .contains(&selection)
    }

    /// Shows the session started for a result, at its message.
    pub(super) fn show_found(
        &mut self,
        session: SessionId,
        found: Option<Rc<FoundMessage>>,
        cx: &mut Context<Self>,
    ) {
        self.pending_message = found.map(|found| PendingMessage {
            session,
            goal: Goal::Found(found),
            fresh: true,
        });
        self.show(Selection::Agent(session), cx);
    }

    /// Has the selected chat go to the message waiting for it.
    pub(super) fn open_pending_message(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending_message else {
            return;
        };
        if self.panes_covered() || self.chat_in_view() != Some(pending.session) {
            return;
        }
        let Some(chat) = self.selected_chat().cloned() else {
            return;
        };
        if chat.read(cx).session() != pending.session {
            return;
        }
        if let Some(PendingMessage { goal, fresh, .. }) = self.pending_message.take() {
            chat.update(cx, |chat, cx| chat.go_to_message(goal, fresh, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{
        ActResult, Created, Disposition, FetchReq, Harness, HistorySnippet, Row, SessionStatus,
    };
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::tests::{ack, acted, id, index_delta, serve_chats};
    use super::super::worktree_tests::{Start, agent, shown};
    use super::*;
    use crate::sync::SyncHub;

    fn hit(native_id: &str, session: Option<SessionId>) -> HistoryHit {
        HistoryHit {
            profile: None,
            counts: None,
            harness: Harness::Codex,
            native_id: native_id.into(),
            title: "t".into(),
            title_matches: Vec::new(),
            missing: Vec::new(),
            cwd: Some("/".into()),
            last_ms: 0,
            snippet: Some(HistorySnippet {
                user: true,
                text: "x".into(),
                matches: vec![(0, 1)],
                message: Some(7),
                find: vec!["x".into()],
            }),
            session,
            path: String::new(),
            resume_command: String::new(),
            no_fork: None,
            archived: None,
        }
    }

    fn open(shell: &Entity<Shell>, hit: &HistoryHit, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| shell.open_hit(hit, cx));
        cx.run_until_parked_with_frame();
        serve_chats(cx);
    }

    /// The sessions, and their pasts, whose messages were asked for.
    fn sought(cx: &mut VisualTestContext) -> Vec<(SessionId, String)> {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter_map(|(_, req)| match req {
                    FetchReq::FindMessage {
                        session, native_id, ..
                    } => Some((*session, native_id.clone())),
                    _ => None,
                })
                .collect()
        })
    }

    fn started(cx: &mut VisualTestContext) -> Vec<(chasm_model::ActionId, String)> {
        (acted(cx).into_iter())
            .filter_map(|(id, action)| match action {
                Action::NewSession {
                    resume: Some(native),
                    ..
                } => Some((id, native)),
                _ => None,
            })
            .collect()
    }

    fn selected(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<Selection> {
        shell.read_with(cx, |shell, _| shell.selected())
    }

    fn done(session: u8) -> ActResult {
        ActResult::Done {
            created: Some(Created::Session {
                session: id(session),
            }),
            draft_rev: None,
        }
    }

    #[gpui::test]
    fn an_open_session_goes_to_the_message_and_a_title_only_shows(cx: &mut TestAppContext) {
        let (shell, mut cx) = shown(cx, Start::Placed);
        let cx = &mut cx;
        let titled = HistoryHit {
            snippet: None,
            ..hit("a", Some(id(1)))
        };
        open(&shell, &titled, cx);
        assert_eq!(selected(&shell, cx), Some(Selection::Agent(id(1))));
        assert_eq!(sought(cx), []);
        open(&shell, &hit("a", Some(id(1))), cx);
        assert_eq!(sought(cx), [(id(1), "a".to_owned())]);
        shell.read_with(cx, |shell, cx| {
            assert!(shell.selected_chat().unwrap().read(cx).seeking());
            assert!(shell.pending_message.is_none());
        });
    }

    #[gpui::test]
    fn an_archived_session_goes_to_the_message_once_restored(cx: &mut TestAppContext) {
        let (shell, mut cx) = shown(cx, Start::Placed);
        let cx = &mut cx;
        let archived = |since: Option<i64>| {
            let mut row = agent(1, SessionStatus::Idle {});
            if let Row::Session(s) = &mut row {
                s.disposition = since.map(|since_ms| Disposition::Archived { since_ms });
            }
            chasm_protocol::Op::Upsert(Box::new(row))
        };
        index_delta(cx, 1, vec![archived(Some(1))]);
        let hit = HistoryHit {
            archived: Some(id(1)),
            ..hit("a", None)
        };
        open(&shell, &hit, cx);
        assert_eq!(sought(cx), []);
        index_delta(cx, 2, vec![archived(None)]);
        serve_chats(cx);
        assert_eq!(selected(&shell, cx), Some(Selection::Agent(id(1))));
        assert_eq!(sought(cx), [(id(1), "a".to_owned())]);
    }

    #[gpui::test]
    fn the_latest_result_opened_shows(cx: &mut TestAppContext) {
        let (shell, mut cx) = shown(cx, Start::Placed);
        let cx = &mut cx;
        // One Chasm runs, while another starts: that one stays behind.
        open(&shell, &hit("a", None), cx);
        open(&shell, &hit("b", Some(id(0))), cx);
        let first = started(cx)[0].0;
        ack(cx, first, done(1));
        assert_eq!(selected(&shell, cx), Some(Selection::Agent(id(0))));
        assert_eq!(sought(cx), [(id(0), "b".to_owned())]);
        // One that has to start too waits for the one starting.
        open(&shell, &hit("c", None), cx);
        open(&shell, &hit("d", None), cx);
        open(&shell, &hit("e", None), cx);
        let names = |cx: &mut VisualTestContext| -> Vec<String> {
            started(cx).into_iter().map(|(_, native)| native).collect()
        };
        assert_eq!(names(cx), ["a", "c"]);
        let c = started(cx)[1].0;
        ack(cx, c, done(1));
        assert_eq!(names(cx), ["a", "c", "e"]);
        assert_eq!(selected(&shell, cx), Some(Selection::Agent(id(0))));
        // Opened again while it starts, it shows after all.
        open(&shell, &hit("b", Some(id(0))), cx);
        open(&shell, &hit("e", None), cx);
        assert_eq!(names(cx).len(), 3);
        let e = started(cx)[2].0;
        ack(cx, e, done(1));
        serve_chats(cx);
        assert_eq!(selected(&shell, cx), Some(Selection::Agent(id(1))));
        assert_eq!(sought(cx).last(), Some(&(id(1), "e".to_owned())));
    }
}
