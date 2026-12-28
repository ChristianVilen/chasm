//! Side chats from the composer: `/side <question>` or `/btw <question>`
//! asks the question in a side chat of this session, a session of its own
//! that chasmd places beside this one. The command alone opens one that
//! waits for its first prompt, typed in its own composer, and takes the
//! draft's attachments there.
//!
//! The chat only takes the command out of the draft and asks its host
//! for the side chat ([`SideChatRequested`]): the shell sends the action,
//! shows the side chat chasmd placed and moves the attachments. Refused,
//! the command goes back in the draft
//! ([`ChatView::restore_side_chat_draft`]).

use chasm_model::{AgentCommand, Attachment, CommandKind, Harness};
use gpui::{Context, EventEmitter};

use super::ChatView;
use crate::actions::Busy;

/// The commands that start a side chat, the one the menu names first.
const TOKENS: [&str; 2] = ["/side", "/btw"];

/// The user asked for a side chat of the session, asking `question` or
/// waiting for its first prompt; the draft was `draft` before it was
/// cleared for it. `attachments`, still in the draft, go to the side chat
/// once it is there.
pub struct SideChatRequested {
    pub question: Option<String>,
    pub draft: String,
    pub attachments: Vec<Attachment>,
}

impl EventEmitter<SideChatRequested> for ChatView {}

/// What `draft` asks a side chat, if it starts one with `/side` or
/// `/btw`: `Some(None)` for the command alone.
pub(super) fn requested(draft: &str) -> Option<Option<&str>> {
    let draft = draft.trim_start();
    let rest = TOKENS.iter().find_map(|t| draft.strip_prefix(t))?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let question = rest.trim();
    Some((!question.is_empty()).then_some(question))
}

/// Whether `typed` is a side chat's command, for a chat that can start one.
pub(super) fn is_command(typed: &str, harness: Harness, side_chat: bool) -> bool {
    harness.caps().side_chats && !side_chat && TOKENS.contains(&typed)
}

/// What the Send button says of `draft` if it starts a side chat.
pub(super) fn send_label(draft: &str, harness: Harness, side_chat: bool) -> Option<&'static str> {
    let typed = draft.split_whitespace().next()?;
    is_command(typed, harness, side_chat).then_some("Run")
}

/// The commands the completion menu lists besides the agent's, while
/// `draft` is a lone `/word`: none in a side chat, which can't start
/// another, nor for a harness without side chats.
pub(super) fn commands(harness: Harness, side_chat: bool, draft: &str) -> Vec<AgentCommand> {
    let lone = draft.starts_with('/') && !draft.contains(char::is_whitespace);
    if !lone || side_chat || !harness.caps().side_chats {
        return Vec::new();
    }
    (TOKENS.iter())
        .map(|token| AgentCommand {
            kind: CommandKind::Command,
            name: token.trim_start_matches('/').to_owned(),
            description: Some(
                "Side chat: ask a side question while this chat keeps working".into(),
            ),
            argument_hint: Some("[question]".into()),
            source: None,
        })
        .collect()
}

impl ChatView {
    /// Whether the session is a side chat of another.
    pub(crate) fn is_side_chat(&self) -> bool {
        self.facts.as_ref().is_some_and(|f| f.role.is_side_chat())
    }

    /// Why no side chat can start from this chat, if none can.
    pub(super) fn no_side_chat_here(&self) -> Option<String> {
        if self.is_side_chat() {
            return Some("A side chat can't start another side chat".to_owned());
        }
        (!self.harness().caps().side_chats).then(|| {
            format!(
                "{} can't start side chats",
                crate::harness::short_name(self.harness())
            )
        })
    }

    /// Starts the side chat the draft asks for, if it does, clearing the
    /// draft's text. One that can't start keeps the draft and says why.
    /// Whether the draft asked for one.
    pub(super) fn start_side_chat(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.draft_text(cx);
        let Some(question) = requested(&text) else {
            return false;
        };
        let session = self.session;
        let attachments = self.draft_attachments(cx);
        let attached = (question.is_some() && !attachments.is_empty()).then(|| {
            "Send /side on its own to open a side chat with the attachments, then ask there"
                .to_owned()
        });
        let starting = (self.actions.read(cx))
            .is_busy(&Busy::SideChat(session))
            .then(|| "A side chat is already starting".to_owned());
        if let Some(message) = self.no_side_chat_here().or(attached).or(starting) {
            // The menu would cover the notice.
            self.close_menu(cx);
            self.actions
                .update(cx, |a, cx| a.set_notice(session, message, cx));
            return true;
        }
        let question = question.map(str::to_owned);
        // The draft first, or the editor would be set back to it.
        self.actions.update(cx, |a, cx| a.edited(session, "", cx));
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        cx.emit(SideChatRequested {
            question,
            draft: text,
            attachments,
        });
        true
    }

    /// Puts `draft`, a side chat's command chasmd refused, back in the
    /// composer, unless something was typed there since.
    pub(crate) fn restore_side_chat_draft(&mut self, draft: &str, cx: &mut Context<Self>) {
        let session = self.session;
        let text = self.actions.read(cx).draft(session).map(|d| d.text());
        if text.is_some_and(|t| !t.trim().is_empty()) {
            return;
        }
        self.actions
            .update(cx, |a, cx| a.edited(session, draft, cx));
        // An answer or an edit showing keeps the editor; the question comes
        // back with the follow-up.
        if self.answering.is_none() && self.editing.is_none() {
            self.editor.update(cx, |e, cx| {
                e.set_text(draft, cx);
                e.select_range(draft.len()..draft.len(), cx);
            });
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::tests::{asked, live, text};
    use super::*;

    /// The side chats `chat` asks for, as their questions, empty without.
    fn requests(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let sink = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(chat, move |_, req: &SideChatRequested, _| {
                sink.borrow_mut()
                    .push(req.question.clone().unwrap_or_default());
            })
            .detach();
        });
        asked
    }

    fn notice(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| {
            let session = chat.read(cx).session;
            crate::actions::Actions::global(cx)
                .read(cx)
                .notice(session)
                .map(str::to_owned)
        })
    }

    #[gpui::test]
    fn send_keys_wait_before_interpreting_a_side_question(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let asked = requests(&chat, cx);
        chat.update(cx, |chat, cx| {
            chat.actions.update(cx, |a, _| a.hold_import(chat.session));
        });
        cx.simulate_input("/btw why?");
        cx.simulate_keystrokes("enter alt-enter");
        assert!(asked.borrow().is_empty());
        assert_eq!(notice(&chat, cx), None);
        assert_eq!(text(&chat, cx), "/btw why?");
        assert_eq!(chat.read_with(cx, |c, cx| c.draft_text(cx)), "/btw why?");
    }

    #[gpui::test]
    fn a_refused_side_chat_puts_its_question_back(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        cx.simulate_input("/btw why?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "");
        chat.update(cx, |c, cx| c.restore_side_chat_draft("/btw why?", cx));
        assert_eq!(text(&chat, cx), "/btw why?");
        assert_eq!(chat.read_with(cx, |c, cx| c.draft_text(cx)), "/btw why?");
        // Not over what was typed since.
        cx.simulate_keystrokes("enter");
        cx.simulate_input("something else");
        chat.update(cx, |c, cx| c.restore_side_chat_draft("/btw why?", cx));
        assert_eq!(text(&chat, cx), "something else");
    }

    #[gpui::test]
    fn a_side_chat_starts_no_side_chat(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |c, _| {
            let mut facts = super::super::tests::facts(Harness::Claude, String::new());
            facts.role = chasm_protocol::SessionRole::SideChat {
                of: super::super::tests::session(9),
            };
            c.facts = Some(facts);
        });
        let asked = requests(&chat, cx);
        for typed in ["/btw why?", "/side"] {
            cx.simulate_input(typed);
            cx.run_until_parked();
            // The menu says so before the command is sent.
            let refused = cx.debug_bounds("side-chat-refused").is_some();
            assert_eq!(refused, typed == "/side");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert!(cx.debug_bounds("side-chat-refused").is_none());
            assert!(asked.borrow().is_empty());
            assert_eq!(text(&chat, cx), typed, "the draft stays");
            assert_eq!(
                notice(&chat, cx).as_deref(),
                Some("A side chat can't start another side chat")
            );
            assert_eq!(sends(cx), 0);
            chat.update(cx, |chat, cx| {
                let session = chat.session;
                chat.actions.update(cx, |a, cx| {
                    a.edited(session, "", cx);
                    a.dismiss_notice(session, cx);
                });
                chat.editor.update(cx, |e, cx| e.set_text("", cx));
            });
        }
    }

    /// The prompts the chats sent chasmd.
    fn sends(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| {
            (crate::sync::SyncHub::global(cx).read(cx).acted().iter())
                .filter(|(_, a)| matches!(a, chasm_protocol::Action::Send { .. }))
                .count()
        })
    }

    #[gpui::test]
    fn the_command_alone_asks_for_a_side_chat_and_sends_the_agent_nothing(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let asked = requests(&chat, cx);
        for typed in ["/side", "/btw "] {
            cx.simulate_input(typed);
            // Enter takes the menu's choice while the word isn't whole.
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(text(&chat, cx), "", "{typed:?} clears as it runs");
        }
        assert_eq!(*asked.borrow(), ["", ""]);
        assert_eq!(notice(&chat, cx), None);
        assert_eq!(sends(cx), 0);
    }

    #[gpui::test]
    fn picking_the_command_in_the_menu_and_enter_asks_for_a_side_chat(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let asked = requests(&chat, cx);
        cx.simulate_input("/si");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "/side ");
        assert!(asked.borrow().is_empty());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), [""]);
        assert_eq!(sends(cx), 0);
    }

    #[gpui::test]
    fn attachments_go_with_the_command_alone_only(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let taken = Rc::new(RefCell::new(Vec::new()));
        let sink = taken.clone();
        cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, req: &SideChatRequested, _| {
                sink.borrow_mut().push(req.attachments.clone());
            })
            .detach();
        });
        let image = Attachment::Image {
            blob: chasm_model::BlobId::try_from("a".repeat(64)).unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            chat.actions.update(cx, |a, cx| {
                a.set_attachments(session, vec![image.clone()], cx)
            });
        });
        cx.simulate_input("/side why?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(taken.borrow().is_empty());
        assert_eq!(text(&chat, cx), "/side why?", "the draft stays");
        assert!(notice(&chat, cx).unwrap().contains("Send /side on its own"));
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            chat.actions.update(cx, |a, cx| a.edited(session, "", cx));
            chat.editor.update(cx, |e, cx| e.set_text("", cx));
        });
        cx.simulate_input("/side");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*taken.borrow(), [vec![image]]);
        assert_eq!(sends(cx), 0);
    }

    /// What the chats sent chasmd to stop a turn.
    fn interrupts(cx: &mut VisualTestContext) -> Vec<chasm_protocol::Action> {
        cx.update(|_, cx| {
            (crate::sync::SyncHub::global(cx).read(cx).acted().iter())
                .filter(|(_, a)| matches!(a, chasm_protocol::Action::Interrupt { .. }))
                .map(|(_, a)| a.clone())
                .collect()
        })
    }

    #[gpui::test]
    fn esc_in_a_side_chat_stops_its_turn_and_keeps_its_draft(cx: &mut TestAppContext) {
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let mut running = live(1, "");
        running.state.turn = chasm_model::TurnState::Running {
            turn,
            cause: chasm_model::TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 0,
            work: chasm_model::WorkClock::start(0),
        };
        let (chat, cx) = asked(cx, running);
        chat.update(cx, |c, _| {
            let mut facts = super::super::tests::facts(Harness::Claude, String::new());
            facts.role = chasm_protocol::SessionRole::SideChat {
                of: super::super::tests::session(9),
            };
            c.facts = Some(facts);
        });
        cx.simulate_input("a follow-up");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let session = super::super::tests::session(1);
        assert_eq!(
            interrupts(cx),
            [chasm_protocol::Action::Interrupt { session, turn }],
            "the side chat's own turn stops"
        );
        assert_eq!(text(&chat, cx), "a follow-up", "its draft stays");
        assert_eq!(chat.read_with(cx, |c, cx| c.draft_text(cx)), "a follow-up");
    }

    #[test]
    fn a_side_chat_is_side_or_btw_with_or_without_a_question() {
        assert_eq!(requested("/btw why?"), Some(Some("why?")));
        assert_eq!(requested("/side why?"), Some(Some("why?")));
        assert_eq!(requested("  /btw   why\nmore  "), Some(Some("why\nmore")));
        assert_eq!(requested("/btw"), Some(None));
        assert_eq!(requested(" /side  \n "), Some(None));
        assert_eq!(requested("/btwx why"), None);
        assert_eq!(requested("/sidebar"), None);
        assert_eq!(requested("why /btw x"), None);
    }

    #[test]
    fn the_commands_are_offered_only_outside_side_chats_that_can_start_one() {
        let names = |harness, side_chat, draft| -> Vec<String> {
            (commands(harness, side_chat, draft).into_iter())
                .map(|c| c.name)
                .collect()
        };
        assert_eq!(names(Harness::Claude, false, "/b"), ["side", "btw"]);
        assert_eq!(names(Harness::Codex, false, "/"), ["side", "btw"]);
        assert!(names(Harness::Claude, true, "/b").is_empty());
        assert_eq!(names(Harness::Agy, false, "/b"), ["side", "btw"]);
        assert!(names(Harness::Claude, false, "/btw why").is_empty());
        assert!(names(Harness::Claude, false, "text").is_empty());
    }

    #[test]
    fn send_says_run_where_a_side_chat_can_start() {
        assert_eq!(send_label("/btw why?", Harness::Claude, false), Some("Run"));
        assert_eq!(send_label("/btw", Harness::Claude, false), Some("Run"));
        assert_eq!(send_label("/side ", Harness::Codex, false), Some("Run"));
        assert_eq!(send_label("/sidebar", Harness::Claude, false), None);
        assert_eq!(send_label("/side", Harness::Claude, true), None);
        assert_eq!(send_label("/btw why?", Harness::Claude, true), None);
        assert_eq!(send_label("/btw why?", Harness::Agy, false), Some("Run"));
    }
}
