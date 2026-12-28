use chasm_client::Event;
use chasm_model::{PermissionRule, Question, RequestId, RunSeq};
use chasm_protocol::{Disposition, EffectiveAttention, Op, ServerMsg, SessionStatus, SubId};
use gpui::{Bounds, Modifiers, MouseButton, TestAppContext, VisualTestContext};

use super::*;
use crate::chat::ChatView;
use crate::chat::approval_keys::{ApprovalReply, ReplyKeys};
use crate::chat::find::tests::frames;
use crate::chat::tests::{approval, asked, facts, live, running_live, session};
use crate::sidebar::model::tests as index;

/// `session(1)`'s chat, active and typed into, and what chasmd would say
/// of its workers.
struct Lead {
    chat: Entity<ChatView>,
    cx: VisualTestContext,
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

fn lead_with(cx: &mut TestAppContext, own: chasm_protocol::LiveSnapshot) -> Lead {
    let (chat, mut window_cx) = asked(cx, own);
    let cx = &mut window_cx;
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(Harness::Claude, String::new()));
        cx.notify();
    });
    let mut lead = Lead {
        chat,
        cx: window_cx,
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

fn lead(cx: &mut TestAppContext) -> Lead {
    lead_with(cx, live(1, ""))
}

impl Lead {
    fn index(&mut self, rows: Vec<Row>) {
        self.seq += 1;
        let seq = self.seq;
        let hub = self.cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(&self.cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let msg = ServerMsg::Delta {
            sub: SubId(99),
            seq,
            ops: rows.into_iter().map(|r| Op::Upsert(Box::new(r))).collect(),
        };
        hub.update(&mut self.cx, |hub, cx| {
            hub.apply_events(vec![Event::Topic { handle, msg }], cx)
        });
        self.reply();
    }

    /// Answers what the strip asked chasmd since.
    fn reply(&mut self) {
        loop {
            self.cx.run_until_parked_with_frame();
            let hub = self.cx.update(|_, cx| SyncHub::global(cx));
            let asked = hub.read_with(&self.cx, |hub, _| hub.asked()[self.fetches..].to_vec());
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
                hub.update(&mut self.cx, |hub, cx| hub.answer(id, body, cx));
            }
        }
        frames(&mut self.cx);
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
        self.cx.advance_clock(time);
        self.reply();
    }

    fn settle(&mut self) {
        self.pass(SETTLE);
    }

    fn at(&mut self, selector: &'static str) -> Option<Bounds<Pixels>> {
        frames(&mut self.cx);
        self.cx.debug_bounds(selector)
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.at(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.reply();
    }

    fn strip<T>(&mut self, read: impl FnOnce(&Workers) -> T) -> T {
        let strip = self
            .chat
            .read_with(&self.cx, |chat, _| chat.workers.clone());
        strip.read_with(&self.cx, |strip, _| read(strip))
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
        let action_id = hub.read_with(&self.cx, |hub, _| hub.acted().last().unwrap().0);
        hub.update(&mut self.cx, |hub, cx| {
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
}

fn approved() -> Resolution {
    Resolution::Approved {
        action: None,
        always: false,
        rules: Vec::<PermissionRule>::new(),
        mode: None,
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

/// Neither the approval keys, Enter nor a draft answers a worker, whatever
/// the lead itself waits for.
#[gpui::test]
fn keys_and_drafts_never_answer_a_worker(cx: &mut TestAppContext) {
    let mut lead = lead_with(cx, running_live());
    let keys = ReplyKeys {
        allow: Some("⌃F Y".into()),
        deny: Some("⌃F U".into()),
    };
    lead.chat.update(&mut lead.cx, |chat, cx| {
        chat.set_reply_keys(true, Some(keys), cx)
    });
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    assert!(lead.at("approve-keys").is_none() && lead.at("deny-keys").is_none());
    for reply in [ApprovalReply::Allow, ApprovalReply::Deny] {
        let replied = lead
            .chat
            .update(&mut lead.cx, |chat, cx| chat.reply(reply, cx));
        assert!(replied.is_err());
    }
    let waits = (lead.chat).read_with(&lead.cx, |chat, cx| chat.approval_waits(cx));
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
    rows[4].role = chasm_protocol::SessionRole::SideChat { of: session(1) };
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

/// chasmd restarts with a request waiting: it stays, its buttons off until
/// chasmd is back, and is still the one that is answered.
#[gpui::test]
fn a_request_outlives_a_restart_of_chasmd(cx: &mut TestAppContext) {
    use chasm_client::ConnState;
    let mut lead = lead(cx);
    lead.waits(11, "a", runs("ls"));
    lead.settle();
    let hub = lead.cx.update(|_, cx| SyncHub::global(cx));
    hub.update(&mut lead.cx, |hub, cx| {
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
            .update(&mut lead.cx, |chat, cx| chat.set_reply_keys(on, None, cx));
        frames(&mut lead.cx);
    }
    lead.click("worker-allow");
    assert_eq!(lead.answers(), []);
    lead.settle();
    lead.click("worker-allow");
    assert_eq!(lead.answers(), [("a".to_owned(), true)]);
}
