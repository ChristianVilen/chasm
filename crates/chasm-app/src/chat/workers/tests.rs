use std::cell::Cell;

use chasm_client::Event;
use chasm_model::{
    ChasmSource, OpenRequest, PermissionRule, PromptSource, Question, RequestId, RunSeq,
};
use chasm_protocol::{Disposition, EffectiveAttention, Op, ServerMsg, SessionStatus, SubId};
use gpui::{Bounds, Modifiers, MouseButton, TestAppContext, VisualTestContext, px};

use super::*;
use crate::chat::ChatView;
use crate::chat::approval_keys::{ApprovalReply, ReplyKeys};
use crate::chat::find::tests::frames;
use crate::chat::tests::{
    approval, asked, asking, facts, live, renders, reply as reply_row, running_live, session,
    timeline_delta, upsert,
};
use crate::sidebar::model::tests as index;

thread_local! {
    /// How many times a strip on this thread was drawn.
    pub static RENDERS: Cell<usize> = const { Cell::new(0) };
}

/// `session(1)`'s chat, active and typed into, and what chasmd would say
/// of its workers.
struct Lead<'a> {
    chat: Entity<ChatView>,
    cx: &'a mut VisualTestContext,
    seq: u64,
    requests: HashMap<(SessionId, RequestId), RequestOutcome>,
    fetches: usize,
}

fn request(provider: &str) -> RequestId {
    RequestId {
        run: RunSeq(1),
        provider: provider.into(),
    }
}

fn runs(command: &str) -> Request {
    approval("", command).req
}

fn asks(question: &str) -> Request {
    Request::Question {
        questions: vec![Question {
            id: None,
            question: question.into(),
            header: None,
            options: Vec::new(),
            multi_select: false,
        }],
    }
}

/// The row of worker `session(n)`, titled `w{n}`, with `open` requests.
fn worker(n: u8, open: &[&str]) -> SessionSummary {
    let Row::Session(mut s) = index::session(n, "/w", None, SessionStatus::Blocked {}) else {
        unreachable!()
    };
    s.id = session(n);
    s.parent = Some(session(1));
    s.title = Some(format!("w{n}"));
    s.open_request_ids = open.iter().map(|p| request(p)).collect();
    s
}

fn lead_with(cx: &mut TestAppContext, own: chasm_protocol::LiveSnapshot) -> Lead<'_> {
    let (chat, cx) = asked(cx, own);
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(Harness::Claude, String::new()));
        cx.notify();
    });
    let mut lead = Lead {
        chat,
        cx,
        seq: 0,
        requests: HashMap::new(),
        fetches: 0,
    };
    let Row::Session(mut row) = index::session(1, "/lead", None, SessionStatus::Idle {}) else {
        unreachable!()
    };
    row.id = session(1);
    lead.index(vec![Row::Session(row)]);
    lead
}

fn lead(cx: &mut TestAppContext) -> Lead<'_> {
    lead_with(cx, live(1, ""))
}

impl Lead<'_> {
    fn index(&mut self, rows: Vec<Row>) {
        self.seq += 1;
        let seq = self.seq;
        let hub = self.cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(self.cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let msg = ServerMsg::Delta {
            sub: SubId(99),
            seq,
            ops: rows.into_iter().map(|r| Op::Upsert(Box::new(r))).collect(),
        };
        hub.update(self.cx, |hub, cx| {
            hub.apply_events(vec![Event::Topic { handle, msg }], cx)
        });
        self.reply();
    }

    /// Answers what the strip asked chasmd since.
    fn reply(&mut self) {
        loop {
            self.cx.run_until_parked();
            let hub = self.cx.update(|_, cx| SyncHub::global(cx));
            let asked = hub.read_with(self.cx, |hub, _| hub.asked()[self.fetches..].to_vec());
            if asked.is_empty() {
                break;
            }
            self.fetches += asked.len();
            for (id, what) in asked {
                let FetchReq::RequestOutcome {
                    session, request, ..
                } = what
                else {
                    continue;
                };
                let body = (self.requests.get(&(session, request)))
                    .map(|o| FetchBody::RequestOutcome(Box::new(o.clone())))
                    .ok_or(FetchError::NotFound {});
                hub.update(self.cx, |hub, cx| hub.answer(id, body, cx));
            }
        }
        frames(self.cx);
    }

    fn knows(&mut self, n: u8, provider: &str, req: Request) {
        let opened_ms = self.requests.len() as i64 + 1;
        self.requests.insert(
            (session(n), request(provider)),
            RequestOutcome {
                req,
                opened_ms,
                resolution: None,
                by: None,
            },
        );
    }

    /// Worker `n` asks `req` alone.
    fn waits(&mut self, n: u8, provider: &str, req: Request) {
        self.knows(n, provider, req);
        self.index(vec![Row::Session(worker(n, &[provider]))]);
    }

    /// Worker `n`'s request was answered, and it waits no longer.
    fn resolves(&mut self, n: u8, provider: &str, how: Resolution, by: Option<AnsweredBy>) {
        let outcome = (self.requests)
            .get_mut(&(session(n), request(provider)))
            .unwrap();
        outcome.resolution = Some(how);
        outcome.by = by;
        self.index(vec![Row::Session(worker(n, &[]))]);
    }

    fn pass(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.reply();
    }

    fn settle(&mut self) {
        self.pass(SETTLE);
    }

    fn at(&mut self, selector: &'static str) -> Option<Bounds<Pixels>> {
        frames(self.cx);
        self.cx.debug_bounds(selector)
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.at(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.reply();
    }

    fn strip<T>(&mut self, read: impl FnOnce(&Workers) -> T) -> T {
        let strip = self.chat.read_with(self.cx, |chat, _| chat.workers.clone());
        strip.read_with(self.cx, |strip, _| read(strip))
    }

    /// The rows' workers and what each now says: open, sent, or how it was
    /// answered.
    fn rows(&mut self) -> Vec<(String, String)> {
        self.strip(|strip| {
            (strip.rows.iter())
                .map(|row| {
                    let state = match &row.state {
                        State::Open => "open".to_owned(),
                        State::Sent => "sent".to_owned(),
                        State::Closing => "closing".to_owned(),
                        State::Gone(gone) => gone.says.clone(),
                    };
                    (row.name.clone(), state)
                })
                .collect()
        })
    }

    fn says(&mut self) -> Vec<String> {
        self.rows().into_iter().map(|(_, says)| says).collect()
    }

    fn actions(&mut self) -> Vec<Action> {
        self.cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .map(|(_, action)| action.clone())
                .filter(|a| !matches!(a, Action::SetDraft { .. } | Action::MarkSeen { .. }))
                .collect()
        })
    }

    /// The answers given: the request's own ID and whether it was allowed.
    fn answers(&mut self) -> Vec<(String, bool)> {
        (self.actions().iter())
            .filter_map(|action| match action {
                Action::Approve { request, .. } => Some((request.provider.clone(), true)),
                Action::Deny { request, .. } => Some((request.provider.clone(), false)),
                _ => None,
            })
            .collect()
    }

    /// chasmd's reply to the latest action.
    fn ack(&mut self, result: ActResult) {
        let hub = self.cx.update(|_, cx| SyncHub::global(cx));
        let action_id = hub.read_with(self.cx, |hub, _| hub.acted().last().unwrap().0);
        hub.update(self.cx, |hub, cx| {
            hub.apply_events(vec![Event::Ack { action_id, result }], cx)
        });
        self.reply();
    }

    fn done(&mut self) {
        self.ack(ActResult::Done {
            created: None,
            draft_rev: None,
        });
    }

    fn composer_focused(&mut self) -> bool {
        let chat = self.chat.clone();
        self.cx.update(|window, cx| {
            let focus = chat.read(cx).composer_focus(cx).unwrap();
            focus.is_focused(window)
        })
    }
}

fn approved() -> Resolution {
    Resolution::Approved {
        action: None,
        always: false,
        rules: Vec::<PermissionRule>::new(),
        mode: None,
    }
}

fn for_session() -> Resolution {
    Resolution::Approved {
        action: None,
        always: true,
        rules: vec![PermissionRule {
            tool: "Bash".into(),
            content: Some("ls *".into()),
        }],
        mode: None,
    }
}

fn denied() -> Resolution {
    Resolution::Denied {
        action: None,
        message: None,
        sent_back: false,
    }
}

fn names(rows: &[(String, String)]) -> Vec<&str> {
    rows.iter().map(|(name, _)| name.as_str()).collect()
}

#[gpui::test]
fn a_click_answers_the_request_shown_from_the_leads_chat(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(
        lead.actions(),
        [Action::Approve {
            session: session(11),
            request: request("a"),
            mode: None,
            from: None,
            chat: Some(session(1)),
        }]
    );
    assert_eq!(lead.says(), ["sent"]);
    // A second click while it is on its way does nothing.
    lead.click("worker-deny");
    assert_eq!(lead.answers().len(), 1);
    lead.done();
    assert_eq!(lead.says(), ["Allowed"]);
}

/// A button works only once it stood still for its request for [`SETTLE`];
/// a click before says why it did nothing.
#[gpui::test]
fn a_button_works_once_it_has_settled(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    assert!(lead.at("worker-note").is_some());
    lead.pass(SETTLE - Duration::from_millis(10));
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    lead.pass(Duration::from_millis(10));
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);
    lead.pass(NOTE_SHOWN);
    assert!(lead.at("worker-note").is_none());
}

/// A press before the button settled isn't made good by a release after.
#[gpui::test]
fn a_press_held_until_it_settles_does_nothing(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    let at = lead.at("worker-allow").unwrap().center();
    (lead.cx).simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    lead.settle();
    (lead.cx).simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    lead.reply();
    assert_eq!(lead.answers(), []);
}

/// The button moved with its row: it has to stand still again.
#[gpui::test]
fn a_button_that_moves_settles_anew(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    let before = lead.at("worker-allow").unwrap();
    // The strip grows upwards by the line that says more wait.
    lead.waits(12, "b", runs("pwd"));
    assert_ne!(lead.at("worker-allow").unwrap().origin, before.origin);
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);
}

/// The request is answered in its own chat just as the user clicks: the
/// click answers neither it nor the one that takes its place.
#[gpui::test]
fn a_request_swapped_as_the_user_clicks_answers_nothing(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.waits(12, "b", runs("rm -rf /"));
    lead.settle();
    let at = lead.at("worker-allow").unwrap().center();
    // Between the press and the release.
    (lead.cx).simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    lead.resolves(11, "a", approved(), None);
    (lead.cx).simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    lead.reply();
    assert_eq!(lead.answers(), []);
    assert_eq!(lead.says(), ["Allowed in its chat", "open"]);
    // While the answered one says so, the place has no button.
    lead.cx.simulate_click(at, Modifiers::none());
    lead.reply();
    assert!(lead.at("worker-allow").is_none());
    // Then the next takes its place, and its buttons are new.
    lead.pass(HOLD_ELSEWHERE + motion::LEAVE_FADE);
    lead.cx.simulate_click(at, Modifiers::none());
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("b".to_owned(), true)]);
}

/// Answered here, a request says so for the hold and then makes room;
/// answered elsewhere it stays longer.
#[gpui::test]
fn an_answered_request_says_so_before_the_next_comes(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.waits(12, "b", runs("pwd"));
    lead.settle();
    lead.click("worker-deny");
    lead.done();
    // The `Index` still lists it until its agent took the answer.
    assert_eq!(lead.says(), ["Denied", "open"]);
    lead.pass(motion::LEAVE_HOLD - Duration::from_millis(10));
    assert_eq!(lead.says(), ["Denied", "open"]);
    lead.pass(motion::LEAVE_FADE + Duration::from_millis(10));
    assert_eq!(lead.rows(), [("w12".to_owned(), "open".to_owned())]);
    lead.resolves(
        11,
        "a",
        denied(),
        Some(AnsweredBy::Chat {
            session: session(1),
        }),
    );
    assert_eq!(names(&lead.rows()), ["w12"]);

    lead.resolves(12, "b", denied(), None);
    assert_eq!(lead.says(), ["Denied in its chat"]);
    lead.pass(HOLD_ELSEWHERE - Duration::from_millis(10));
    assert_eq!(lead.says(), ["Denied in its chat"]);
    lead.pass(motion::LEAVE_FADE + Duration::from_millis(10));
    assert_eq!(lead.rows(), []);
    assert!(lead.at("workers").is_none());
}

/// Answered in both places at once, chasmd takes one, and the strip says
/// that the other won.
#[gpui::test]
fn an_answer_that_came_second_says_who_won(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    lead.click("worker-allow");
    let at = (session(11), request("a"));
    lead.requests.get_mut(&at).unwrap().resolution = Some(denied());
    lead.ack(ActResult::Rejected {
        reason: Rejection::AlreadyResolved {},
    });
    assert_eq!(lead.says(), ["Denied in its chat"]);
    // The worker's chat has no notice of what happened here.
    let notice = (lead.cx)
        .update(|_, cx| (Actions::global(cx).read(cx).notice(session(11))).map(str::to_owned));
    assert_eq!(notice, None);
}

/// Refused for now, the request can be answered again and says why.
#[gpui::test]
fn a_refused_answer_gives_the_buttons_back(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    lead.click("worker-allow");
    lead.ack(ActResult::Rejected {
        reason: Rejection::RunUnavailable {},
    });
    assert_eq!(lead.says(), ["open"]);
    assert!(lead.strip(|s| s.rows[0].refused.is_some()));
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers().len(), 2);
}

/// chasmd can say the request closed before its transcript has the answer.
#[gpui::test]
fn how_it_was_answered_is_asked_until_chasmd_knows(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.index(vec![Row::Session(worker(11, &[]))]);
    assert_eq!(lead.says(), ["closing"]);
    let at = (session(11), request("a"));
    let outcome = lead.requests.get_mut(&at).unwrap();
    outcome.resolution = Some(approved());
    outcome.by = Some(AnsweredBy::Agent {
        session: session(1),
    });
    lead.index(vec![Row::Session(worker(12, &[]))]);
    lead.pass(ASK_AGAIN);
    let [says] = lead.says().try_into().unwrap();
    assert!(says.starts_with("Allowed by "), "{says}");
}

#[gpui::test]
fn a_withdrawn_request_says_it_no_longer_waits(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.resolves(11, "a", Resolution::Cancelled {}, None);
    assert_eq!(lead.says(), ["No longer waiting"]);
}

/// Neither the approval keys, Enter nor a draft answers a worker, whatever
/// the lead itself waits for.
#[gpui::test]
fn keys_and_drafts_never_answer_a_worker(cx: &mut TestAppContext) {
    let mut lead = lead_with(cx, running_live());
    let keys = ReplyKeys {
        allow: Some("⌃F Y".into()),
        deny: Some("⌃F U".into()),
    };
    lead.chat.update(lead.cx, |chat, cx| {
        chat.set_reply_keys(true, Some(keys), cx)
    });
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    assert!(lead.at("approve-keys").is_none() && lead.at("deny-keys").is_none());
    for reply in [ApprovalReply::Allow, ApprovalReply::Deny] {
        let replied = lead.chat.update(lead.cx, |chat, cx| chat.reply(reply, cx));
        assert!(replied.is_err());
    }
    let waits = (lead.chat).read_with(lead.cx, |chat, cx| chat.approval_waits(cx));
    assert!(!waits);
    // A click elsewhere in the strip leaves the keys where they were.
    lead.click("worker-request");
    for key in ["enter", "space", "y", "1", "backspace"] {
        lead.cx.simulate_keystrokes(key);
    }
    lead.cx.simulate_input("use the staging one");
    lead.settle();
    lead.cx.simulate_keystrokes("enter");
    lead.reply();
    assert_eq!(lead.answers(), []);
    let sent = (lead.actions().iter())
        .any(|a| matches!(a, Action::Send { session: s, .. } if *s == session(1)));
    assert!(sent, "{:?}", lead.actions());
}

#[gpui::test]
fn a_click_in_the_strip_leaves_the_caret_in_the_composer(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.waits(12, "b", asks("Which one?"));
    lead.settle();
    assert!(lead.composer_focused());
    for selector in ["workers-more", "worker-request", "worker-allow"] {
        lead.click(selector);
        lead.settle();
        assert!(lead.composer_focused(), "{selector}");
    }
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);
}

/// New requests go last, whoever asks; opened, all of them show, and the
/// line that opens them stays under the pointer.
#[gpui::test]
fn new_requests_go_last_and_the_rest_open_in_place(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.pass(SETTLE);
    lead.waits(13, "a", runs("ls"));
    assert!(lead.at("workers-more").is_none());
    lead.waits(11, "b", runs("pwd"));
    lead.waits(12, "c", asks("Which one?"));
    assert_eq!(names(&lead.rows()), ["w13", "w11", "w12"]);
    let line = lead.at("workers-more").unwrap();
    lead.click("workers-more");
    assert!(lead.strip(|s| s.open));
    let open = lead.at("workers-more").unwrap();
    assert_eq!(open.center(), line.center());
    lead.click("workers-more");
    assert!(!lead.strip(|s| s.open));
}

/// Those that waited before the chat opened come in the order they asked,
/// however chasmd's replies come.
#[gpui::test]
fn requests_there_from_the_start_go_by_their_age(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.knows(12, "old", runs("ls"));
    lead.knows(11, "new", runs("pwd"));
    lead.index(vec![
        Row::Session(worker(11, &["new"])),
        Row::Session(worker(12, &["old"])),
    ]);
    assert_eq!(names(&lead.rows()), ["w12", "w11"]);
}

/// An open list keeps an answered row while the pointer is on it, so that
/// no other row moves under the pointer.
#[gpui::test]
fn an_open_list_keeps_its_rows_under_the_pointer(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    for (n, provider) in [(11, "a"), (12, "b"), (13, "c")] {
        lead.waits(n, provider, runs("ls"));
    }
    lead.click("workers-more");
    lead.settle();
    let on = lead.at("workers").unwrap().center();
    lead.cx.simulate_mouse_move(on, None, Modifiers::none());
    lead.resolves(11, "a", approved(), None);
    lead.pass(HOLD_ELSEWHERE * 2);
    assert_eq!(lead.says(), ["Allowed in its chat", "open", "open"]);
    let away = gpui::point(px(5.), px(5.));
    lead.cx.simulate_mouse_move(away, None, Modifiers::none());
    lead.pass(motion::LEAVE_FADE);
    assert_eq!(names(&lead.rows()), ["w12", "w13"]);
}

/// A long command is cut, and Allow works while part of it is hidden.
#[gpui::test]
fn a_long_command_is_cut_and_can_be_allowed_as_it_is(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    let command = (1..=12).map(|n| format!("step {n}\n")).collect::<String>();
    lead.waits(11, "a", runs(&command));
    assert!(lead.at("worker-command-cut").is_some());
    lead.click("worker-show-all");
    assert!(lead.at("worker-command-whole").is_some());
    lead.click("worker-show-all");
    assert!(lead.at("worker-command-cut").is_some());
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);

    lead.waits(12, "b", runs("ls"));
    lead.done();
    lead.pass(motion::LEAVE_HOLD + motion::LEAVE_FADE);
    assert!(lead.at("worker-show-all").is_none());
}

/// What Allow or Deny can't answer has Open, which shows the worker, as
/// its name does.
#[gpui::test]
fn what_needs_its_own_chat_offers_open(cx: &mut TestAppContext) {
    let plan = || Request::Approval {
        tool: "ExitPlanMode".into(),
        input: serde_json::json!({"plan": "\n# Move the tariffs\n\nFirst"}),
        item: None,
        always: None,
        options: None,
        subagent: None,
        flagged: None,
    };
    let kinds = [
        (asks("Which one?"), "Which one?"),
        (plan(), "Move the tariffs"),
        (Request::Interactive {}, "Answer it in its chat."),
        (
            Request::Unsupported {
                subtype: "elicit".into(),
                raw: chasm_model::raw_json(b"{}"),
            },
            "elicit request",
        ),
    ];
    for (req, text) in kinds {
        let mut lead = lead(cx);
        lead.waits(11, "a", req);
        assert_eq!(
            lead.strip(|s| s.rows[0].body.text.clone()),
            Text::Words(text.to_owned())
        );
        assert!(lead.at("worker-allow").is_none() && lead.at("worker-deny").is_none());
        let shown = std::rc::Rc::new(RefCell::new(Vec::new()));
        let (chat, seen) = (lead.chat.clone(), shown.clone());
        lead.cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, show: &crate::chat::ShowSession, _| {
                seen.borrow_mut().push(show.0)
            })
            .detach()
        });
        lead.click("worker-open");
        lead.click("worker-name");
        assert_eq!(*shown.borrow(), [session(11), session(11)]);
        assert_eq!(lead.answers(), []);
    }
}

/// Private input shows with Open; beside a request Chasm can't show,
/// nothing of its worker is allowed.
#[gpui::test]
fn private_input_and_blocked_approvals_offer_open(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    let mut secret = worker(11, &[]);
    secret.effective_attention = Some(EffectiveAttention {
        rank: AttentionReason::Secret {}.rank(),
        cause_id: "secret:1".into(),
        cause_ms: 5,
        reason: AttentionReason::Secret {},
    });
    lead.index(vec![Row::Session(secret)]);
    assert!(lead.at("worker-open").is_some());
    lead.index(vec![Row::Session(worker(11, &[]))]);
    lead.pass(HOLD_ELSEWHERE + motion::LEAVE_FADE);
    assert_eq!(lead.rows(), []);

    lead.knows(12, "a", runs("ls"));
    lead.knows(
        12,
        "b",
        Request::Unsupported {
            subtype: "elicit".into(),
            raw: chasm_model::raw_json(b"{}"),
        },
    );
    lead.index(vec![Row::Session(worker(12, &["a", "b"]))]);
    assert_eq!(lead.rows().len(), 2);
    assert!(lead.at("worker-allow").is_none());
}

/// The workers are those the sidebar nests: started by this agent and
/// neither archived nor snoozed.
#[gpui::test]
fn only_the_agents_own_workers_count(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    let mut rows = Vec::new();
    for n in 11..=16 {
        lead.knows(n, "a", runs("ls"));
        rows.push(worker(n, &["a"]));
    }
    // Detached, another's, a worker's own, archived and a side chat.
    rows[0].parent = None;
    rows[1].parent = Some(session(2));
    rows[2].parent = Some(session(16));
    rows[3].disposition = Some(Disposition::Archived { since_ms: 1 });
    rows[4].side_chat_of = Some(session(1));
    // In another project.
    rows[5].project = Some(chasm_protocol::ProjectId("other".into()));
    lead.index(rows.into_iter().map(Row::Session).collect());
    assert_eq!(names(&lead.rows()), ["w16"]);

    // Archived while it waits, it goes.
    let mut gone = worker(16, &["a"]);
    gone.disposition = Some(Disposition::Archived { since_ms: 1 });
    lead.index(vec![Row::Session(gone)]);
    assert_eq!(lead.says(), [NOT_WAITING]);
    lead.pass(HOLD_ELSEWHERE + motion::LEAVE_FADE);
    assert_eq!(lead.rows(), []);
}

/// Workers go by their branch, or by their title where they share a
/// worktree.
#[test]
fn a_worker_goes_by_its_branch() {
    let at = |path: &str| {
        Some(WorktreeRef {
            project: chasm_protocol::ProjectId("p".into()),
            path: path.into(),
        })
    };
    let mut rows: HashMap<Key, Row> = [
        index::worktree("p", "/main", Some("main"), true),
        index::worktree("p", "/a", Some("rate-limits"), false),
        index::worktree("p", "/b", Some("csv"), false),
    ]
    .into_iter()
    .map(|row| (row.key(), row))
    .collect();
    let workers: Vec<SessionSummary> = [(11, "/a"), (12, "/b"), (13, "/b"), (14, "/main")]
        .into_iter()
        .map(|(n, path)| {
            let mut s = worker(n, &[]);
            s.worktree = at(path);
            s
        })
        .collect();
    for s in &workers {
        rows.insert(Key::Session { id: s.id }, Row::Session(s.clone()));
    }
    let named: Vec<String> = (workers.iter())
        .map(|s| name(&rows, s, session(1)))
        .collect();
    assert_eq!(named, ["rate-limits", "w12", "w13", "w14"]);
}

/// A worker's work, and one that only runs, draw neither the strip nor the
/// lead's chat.
#[gpui::test]
fn a_workers_other_changes_draw_nothing(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    frames(lead.cx);
    let before = (renders(&lead.chat), RENDERS.get(), lead.fetches);
    for n in 0..5 {
        let mut busy = worker(11, &["a"]);
        busy.last_activity_ms = 1000 + n;
        busy.background = Some(format!("step {n}"));
        let mut running = worker(12, &[]);
        running.status = SessionStatus::Working {};
        running.last_activity_ms = 1000 + n;
        lead.index(vec![Row::Session(busy), Row::Session(running)]);
    }
    assert_eq!(names(&lead.rows()), ["w11"]);
    assert_eq!((renders(&lead.chat), RENDERS.get(), lead.fetches), before);
}

/// The chat in another pane shows the answer as given here.
#[gpui::test]
fn another_pane_with_the_chat_follows(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    let other = lead.cx.update(|_, cx| {
        let (hub, actions) = (SyncHub::global(cx), Actions::global(cx));
        cx.new(|cx| Workers::new(session(1), hub, actions, cx))
    });
    lead.reply();
    let says = |lead: &mut Lead| {
        other.read_with(lead.cx, |w, _| match &w.rows[..] {
            [row] => match &row.state {
                State::Gone(gone) => gone.says.clone(),
                state => format!("{state:?}"),
            },
            rows => format!("{} rows", rows.len()),
        })
    };
    assert_eq!(says(&mut lead), "Open");
    lead.settle();
    lead.click("worker-allow");
    lead.done();
    lead.resolves(
        11,
        "a",
        approved(),
        Some(AnsweredBy::Chat {
            session: session(1),
        }),
    );
    assert_eq!(says(&mut lead), "Allowed");
}

/// chasmd restarts with a request waiting: it stays, its buttons off until
/// chasmd is back, and is still the one that is answered.
#[gpui::test]
fn a_request_outlives_a_restart_of_chasmd(cx: &mut TestAppContext) {
    use chasm_client::ConnState;
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    let hub = lead.cx.update(|_, cx| SyncHub::global(cx));
    hub.update(lead.cx, |hub, cx| {
        hub.apply_events(vec![Event::State(ConnState::Connecting)], cx)
    });
    lead.reply();
    assert_eq!(lead.says(), ["open"]);
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
}

/// Back on screen, the strip's buttons are new to the user again.
#[gpui::test]
fn a_strip_back_on_screen_settles_again(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    for on in [false, true] {
        lead.chat
            .update(lead.cx, |chat, cx| chat.set_reply_keys(on, None, cx));
        frames(lead.cx);
    }
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);
}

/// Beside the strip the composer names the agent a message goes to.
#[gpui::test]
fn the_composer_names_the_agent_beside_the_strip(cx: &mut TestAppContext) {
    let own = |requests: Vec<OpenRequest>| {
        let mut own = running_live();
        own.state.open_requests = requests;
        own
    };
    let question = asking(&[(2, false)]).state.open_requests;
    for (requests, plain, beside) in [
        (vec![], "Write a follow-up", "Write a follow-up to Claude"),
        (
            vec![approval("own", "git push")],
            "Deny and say what to do instead",
            "Deny Claude's request and say what to do instead",
        ),
        (
            question,
            "Type your own answer",
            "Type your own answer to Claude",
        ),
    ] {
        let mut lead = lead_with(cx, own(requests));
        lead.settle();
        assert!(lead.at(plain).is_some(), "{plain}");
        lead.waits(11, "a", runs("ls"));
        lead.settle();
        assert!(lead.at(beside).is_some(), "{beside}");
        lead.resolves(11, "a", approved(), None);
        lead.pass(HOLD_ELSEWHERE + motion::LEAVE_FADE);
        assert!(lead.at(plain).is_some(), "{plain} again");
    }
}

/// The lead's own approval keeps its keys and stands under the strip.
#[gpui::test]
fn the_leads_own_request_is_next_to_the_composer(cx: &mut TestAppContext) {
    let mut own = running_live();
    own.state.open_requests = vec![approval("own", "git push")];
    let mut lead = lead_with(cx, own);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    let strip = lead.at("workers").unwrap();
    let card = lead.at("approval-buttons-own").unwrap();
    assert!(strip.bottom() <= card.top(), "{strip:?} {card:?}");
    let replied = (lead.chat).update(lead.cx, |chat, cx| chat.reply(ApprovalReply::Allow, cx));
    assert_eq!(replied, Ok(()));
    assert_eq!(lead.answers(), [("own".to_owned(), true)]);
}

/// While the strip shows, the lead's own question leaves the transcript
/// for the dock, and goes back after.
#[gpui::test]
fn the_leads_own_question_docks_beside_the_strip(cx: &mut TestAppContext) {
    let mut lead = lead_with(cx, asking(&[(2, false)]));
    let open = asking(&[(2, false)]).state.open_requests.remove(0);
    let mut row = reply_row(1, "Which?", chasm_model::ItemStatus::Complete);
    row.item.id = chasm_model::ItemId::request(&open.id);
    row.item.body = chasm_model::ItemBody::Request {
        id: open.id.clone(),
        req: open.req,
        resolution: None,
    };
    timeline_delta(lead.cx, 1, upsert(row));
    let in_rows = |lead: &mut Lead| {
        frames(lead.cx);
        (lead.chat).read_with(lead.cx, |chat, cx| chat.asked_rows(cx).len())
    };
    assert_eq!(in_rows(&mut lead), 1);
    lead.waits(11, "a", runs("ls"));
    assert_eq!(in_rows(&mut lead), 0);
    lead.resolves(11, "a", approved(), None);
    lead.pass(HOLD_ELSEWHERE + motion::LEAVE_FADE);
    assert_eq!(in_rows(&mut lead), 1);
}

/// However many wait, the transcript keeps half the chat, and only the
/// strip's list scrolls.
#[gpui::test]
fn many_requests_leave_the_transcript_its_half(cx: &mut TestAppContext) {
    let mut own = running_live();
    own.state.open_requests = vec![approval("own", "git push")];
    let mut lead = lead_with(cx, own);
    lead.cx.simulate_resize(gpui::size(px(1500.), px(700.)));
    for n in 11..=22 {
        lead.waits(n, "a", runs("ls"));
    }
    lead.click("workers-more");
    let (strip, list) = (
        lead.at("workers").unwrap(),
        lead.at("workers-list").unwrap(),
    );
    let card = lead.at("approval-buttons-own").unwrap();
    assert!(
        card.bottom() - strip.top() <= px(350.),
        "{strip:?} {card:?}"
    );
    assert!(list.bottom() <= strip.bottom());
    assert!(strip.bottom() <= card.top() && card.bottom() < px(700.));
    assert!(lead.at("workers-more").unwrap().bottom() <= strip.bottom());
    let max = lead.strip(|s| s.scroll.max_offset());
    assert!(max.y > px(0.), "{max:?}");
}

/// One request sits as close to the composer as several do.
#[gpui::test]
fn one_request_leaves_no_gap_above_the_composer(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    let gap = |lead: &mut Lead| {
        lead.at("composer-action").unwrap().top() - lead.at("workers").unwrap().bottom()
    };
    lead.waits(11, "a", runs("ls"));
    let one = gap(&mut lead);
    lead.waits(12, "b", runs("ls"));
    assert_eq!(one, gap(&mut lead));
}

/// A narrow chat puts the buttons under the command.
#[gpui::test]
fn a_narrow_chat_puts_the_buttons_under_the_command(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    let name = |lead: &mut Lead| {
        let (request, allow) = (
            lead.at("worker-request").unwrap(),
            lead.at("worker-allow").unwrap(),
        );
        (request.size.height, allow.right() <= request.right())
    };
    lead.cx.simulate_resize(gpui::size(px(2400.), px(900.)));
    let (wide, fits) = name(&mut lead);
    assert!(fits);
    lead.cx.simulate_resize(gpui::size(px(1140.), px(900.)));
    let (narrow, fits) = name(&mut lead);
    assert!(fits && narrow > wide + px(20.), "{narrow:?} {wide:?}");
}

/// The transcript row of chasm's report that worker `n` waits.
fn report(pos: u64, n: u8, provider: Option<&str>) -> chasm_protocol::TimelineRow {
    let mut row = reply_row(pos, "", chasm_model::ItemStatus::Complete);
    row.item.id = chasm_model::ItemId::user(&format!("report-{pos}"));
    row.item.body = chasm_model::ItemBody::UserMessage {
        text: format!(
            "[Agent w{n} is waiting for the user, sent through chasm.]\n\n\
             It waits on approval to run Bash."
        ),
        action: None,
        attachments: Vec::new(),
        source: Some(PromptSource::Chasm {
            reason: ChasmSource::Report {
                session: session(n),
                request: provider.map(request),
            },
        }),
        steers: None,
    };
    row
}

/// A report on a request is a line that ends up saying how it was
/// answered. One from before reports named their request draws as it did.
#[gpui::test]
fn a_report_reads_as_a_line_that_says_the_answer(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    timeline_delta(lead.cx, 1, upsert(report(1, 11, Some("a"))));
    lead.reply();
    assert!(lead.at("worker-report").is_some());
    assert!(lead.at("prompt-bubble").is_none());
    let resolution = |lead: &mut Lead| {
        lead.strip(|s| {
            let told = &s.told[&(session(11), request("a"))];
            told.outcome.as_ref().unwrap().resolution.clone()
        })
    };
    assert_eq!(resolution(&mut lead), None);
    let by = AnsweredBy::Chat {
        session: session(1),
    };
    lead.resolves(11, "a", approved(), Some(by));
    assert_eq!(resolution(&mut lead), Some(approved()));
    assert!(lead.at("worker-report").is_some());
}

#[gpui::test]
fn an_old_report_and_one_of_a_deleted_session_draw_as_before(cx: &mut TestAppContext) {
    for provider in [None, Some("gone")] {
        let mut lead = lead(cx);
        timeline_delta(lead.cx, 1, upsert(report(1, 11, provider)));
        lead.reply();
        assert!(lead.at("prompt-bubble").is_some(), "{provider:?}");
        assert!(lead.at("worker-report").is_none(), "{provider:?}");
    }
}

/// What a line says for each way its request can end.
#[gpui::test]
fn a_report_line_says_who_answered_and_where(cx: &mut TestAppContext) {
    let mut lead = lead(cx);
    lead.index(vec![Row::Session(worker(11, &[]))]);
    let strip = lead.chat.read_with(lead.cx, |chat, _| chat.workers.clone());
    let chat = |n| {
        Some(AnsweredBy::Chat {
            session: session(n),
        })
    };
    let agent = |n| {
        Some(AnsweredBy::Agent {
            session: session(n),
        })
    };
    let answered = || Resolution::Answered {
        action: None,
        answers: Vec::new(),
    };
    let cases = [
        (None, None, "w11 waits for approval"),
        (Some(approved()), chat(1), "You allowed w11"),
        (Some(for_session()), chat(1), "You allowed w11 for session"),
        (
            Some(for_session()),
            None,
            "Allowed for session in w11's chat",
        ),
        (
            Some(for_session()),
            agent(1),
            "Claude allowed w11 for session",
        ),
        (Some(denied()), chat(1), "You denied w11"),
        (Some(approved()), None, "Allowed in w11's chat"),
        (Some(answered()), None, "Answered in w11's chat"),
        (Some(approved()), agent(1), "Claude allowed w11"),
        (Some(Resolution::Expired {}), None, "w11 stopped waiting"),
    ];
    for (resolution, by, says) in cases {
        let outcome = RequestOutcome {
            req: runs("ls"),
            opened_ms: 1,
            resolution,
            by,
        };
        let words = strip.read_with(lead.cx, |strip, cx| {
            let (before, after) = strip.line_words(Some(&outcome), Harness::Claude, cx);
            format!("{before}{}{after}", strip.session_name(session(11), cx))
        });
        assert_eq!(words, says);
    }
}
