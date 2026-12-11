//! Side chats from the composer: `/side <question>` or `/btw <question>`
//! asks the question in a side chat of this session, a session of its own
//! that chasmd places beside this one.
//!
//! The chat only takes the question out of the draft and asks its host
//! for the side chat ([`SideChatRequested`]): the shell sends the action
//! and shows the side chat chasmd placed. Refused, the question goes back
//! in the draft ([`ChatView::restore_side_chat_draft`]).

use chasm_model::{AgentCommand, CommandKind, Harness};
use gpui::{Context, EventEmitter};

use super::ChatView;
use crate::actions::Busy;

/// The commands that start a side chat, the one the menu names first.
const TOKENS: [&str; 2] = ["/side", "/btw"];

/// The user asked for a side chat of the session, asking `question`; the
/// draft was `draft` before it was cleared for it.
pub struct SideChatRequested {
    pub question: String,
    pub draft: String,
}

impl EventEmitter<SideChatRequested> for ChatView {}

/// The question in `draft`, if it starts a side chat: `/side` or `/btw`,
/// and a word.
pub(super) fn question(draft: &str) -> Option<&str> {
    let draft = draft.trim_start();
    let rest = TOKENS.iter().find_map(|t| draft.strip_prefix(t))?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let question = rest.trim();
    (!question.is_empty()).then_some(question)
}

/// Whether `typed` is a side chat's command, for a chat that can start one.
pub(super) fn is_command(typed: &str, harness: Harness, side_chat: bool) -> bool {
    harness.caps().side_chats && !side_chat && TOKENS.contains(&typed)
}

/// What the Send button says of `draft` if it starts a side chat.
pub(super) fn send_label(draft: &str, harness: Harness, side_chat: bool) -> Option<&'static str> {
    let typed = draft.split_whitespace().next()?;
    (is_command(typed, harness, side_chat) && question(draft).is_some()).then_some("Run")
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
            argument_hint: Some("<question>".into()),
            source: None,
        })
        .collect()
}

impl ChatView {
    /// Whether the session is a side chat of another.
    pub(crate) fn is_side_chat(&self) -> bool {
        self.facts
            .as_ref()
            .is_some_and(|f| f.side_chat_of.is_some())
    }

    /// Asks the draft's question in a side chat if the draft starts one,
    /// clearing the draft. One that can't start keeps the draft and says
    /// why. Whether the draft started one.
    pub(super) fn start_side_chat(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.draft_text(cx);
        let Some(question) = question(&text) else {
            return false;
        };
        let session = self.session;
        let nested =
            (self.is_side_chat()).then(|| "A side chat can't start another side chat".to_owned());
        let unsupported = (!self.harness().caps().side_chats).then(|| {
            format!(
                "{} can't start side chats",
                crate::harness::short_name(self.harness())
            )
        });
        let attached = (!self.draft_attachments(cx).is_empty()
            || self.actions.read(cx).importing(session))
        .then(|| "A side chat can't start with attachments".to_owned());
        let starting = (self.actions.read(cx))
            .is_busy(&Busy::SideChat(session))
            .then(|| "A side chat is already starting".to_owned());
        if let Some(message) = nested.or(unsupported).or(attached).or(starting) {
            self.actions
                .update(cx, |a, cx| a.set_notice(session, message, cx));
            return true;
        }
        let question = question.to_owned();
        // The draft first, or the editor would be set back to it.
        self.actions.update(cx, |a, cx| a.edited(session, "", cx));
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        cx.emit(SideChatRequested {
            question,
            draft: text,
        });
        true
    }

    /// Puts `draft`, a side chat's question chasmd refused, back in the
    /// composer, unless something was typed there since.
    pub(crate) fn restore_side_chat_draft(&mut self, draft: &str, cx: &mut Context<Self>) {
        if !self.draft_text(cx).trim().is_empty() {
            return;
        }
        let session = self.session;
        self.actions
            .update(cx, |a, cx| a.edited(session, draft, cx));
        // An answer showing keeps the editor; the question comes back with
        // the follow-up.
        if self.answering.is_none() {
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

    /// The side chats `chat` asks for, as their questions.
    fn requests(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let sink = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(chat, move |_, req: &SideChatRequested, _| {
                sink.borrow_mut().push(req.question.clone());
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
            facts.side_chat_of = Some(super::super::tests::session(9));
            c.facts = Some(facts);
        });
        let asked = requests(&chat, cx);
        cx.simulate_input("/btw why?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(asked.borrow().is_empty());
        assert_eq!(text(&chat, cx), "/btw why?", "the draft stays");
        assert_eq!(
            notice(&chat, cx).as_deref(),
            Some("A side chat can't start another side chat")
        );
    }

    #[gpui::test]
    fn a_harness_without_side_chats_keeps_the_draft(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |c, _| {
            c.facts = Some(super::super::tests::facts(Harness::Agy, String::new()));
        });
        let asked = requests(&chat, cx);
        cx.simulate_input("/side why?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(asked.borrow().is_empty());
        assert_eq!(text(&chat, cx), "/side why?");
        assert!(notice(&chat, cx).is_some_and(|n| n.contains("can't start side chats")));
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
            facts.side_chat_of = Some(super::super::tests::session(9));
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
    fn a_side_chat_is_side_or_btw_and_a_word() {
        assert_eq!(question("/btw why?"), Some("why?"));
        assert_eq!(question("/side why?"), Some("why?"));
        assert_eq!(question("  /btw   why\nmore  "), Some("why\nmore"));
        assert_eq!(question("/btw"), None);
        assert_eq!(question("/side   "), None);
        assert_eq!(question("/btwx why"), None);
        assert_eq!(question("/sidebar why"), None);
        assert_eq!(question("why /btw x"), None);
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
        assert!(names(Harness::Agy, false, "/b").is_empty());
        assert!(names(Harness::Claude, false, "/btw why").is_empty());
        assert!(names(Harness::Claude, false, "text").is_empty());
    }

    #[test]
    fn send_says_run_for_a_side_question_only() {
        assert_eq!(send_label("/btw why?", Harness::Claude, false), Some("Run"));
        assert_eq!(send_label("/btw", Harness::Claude, false), None);
        assert_eq!(send_label("/btw why?", Harness::Claude, true), None);
        assert_eq!(send_label("/btw why?", Harness::Agy, false), None);
    }
}
