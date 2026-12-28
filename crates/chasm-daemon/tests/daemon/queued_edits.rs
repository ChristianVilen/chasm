//! Edits of queued prompts end to end: the prompt keeps its place, the
//! queue waits for the edit, and no way out of the queue loses its text.

use crate::support;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use chasm_client::{TopicHandle, new_action_id};
use chasm_model::{ActionId, Attachment, ItemBody, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, DraftRev, LiveSnapshot, QueuePlace, Rejection, SendMode, Topic,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

use crate::commands::{assistant, replay, result, send, system_init, user_line};

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;

/// Long enough for a prompt that shouldn't go to have gone.
const SETTLED: Duration = Duration::from_millis(800);

/// A session in its first turn, which ends once [`Queue::end_turn`] says
/// so, with prompts queued behind it. The agent then takes only the
/// prompts it expects, in their order.
pub(crate) struct Queue {
    pub live: Live,
    pub app: App,
    handle: TopicHandle,
    pub session: SessionId,
    ids: Vec<ActionId>,
    go: PathBuf,
    _dir: tempfile::TempDir,
}

impl Queue {
    pub fn new(queued: &[&str], expected: &[&str], vars: &[(&'static str, &'static str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let go = dir.path().join("go");
        let u = |n: usize| format!("00000000-0000-4000-8000-{n:012}");
        let mut script = vec![
            format!(">>> {INIT}"),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#.into(),
            format!(">>> {}", user_line(&u(1), "first")),
            system_init(),
            replay(&u(1), "first"),
            format!("### await {}", go.display()),
            assistant("msg_1", "done"),
            result(),
        ];
        for (n, text) in expected.iter().enumerate() {
            script.extend([
                format!(">>> {}", user_line(&u(n + 2), text)),
                replay(&u(n + 2), text),
                assistant(&format!("msg_{}", n + 2), "done"),
                result(),
            ]);
        }
        script.push("### eof".into());
        let live = Live::with_vars(&[&script.join("\n")], vars);
        let (session_id, _) = live.new_session();
        let session: SessionId = session_id.parse().unwrap();
        live.sent(&session_id, INIT);
        let mut app = App::new(&live);
        let handle = app.subscribe(Topic::Live { session });
        ok(app.act(send(session, "first", SendMode::Queue)));
        wait_until("the first turn", || {
            matches!(live.live_state(&session_id).turn, TurnState::Running { .. })
        });
        let mut this = Self {
            live,
            app,
            handle,
            session,
            ids: Vec::new(),
            go,
            _dir: dir,
        };
        for text in queued {
            let id = new_action_id();
            ok(this.app.act_as(id, send(session, text, SendMode::Queue)));
            this.ids.push(id);
        }
        this
    }

    fn live(&self) -> LiveSnapshot {
        self.app.live(self.handle).unwrap()
    }

    fn queued(&self) -> Vec<String> {
        self.live().queued.into_iter().map(|q| q.text).collect()
    }

    fn stash(&self) -> Vec<String> {
        self.live().stash.into_iter().map(|s| s.text).collect()
    }

    /// Opens the edit of queued prompt `n`.
    fn edit(&mut self, n: usize) -> ActionId {
        let (session, prompt) = (self.session, self.ids[n]);
        let id = new_action_id();
        ok(self.app.act_as(id, Action::EditQueued { session, prompt }));
        let edit = self.live().edit.unwrap();
        assert_eq!((edit.id, edit.prompt, edit.holds), (id, prompt, true));
        id
    }

    fn set(&mut self, edit: ActionId, text: &str, base: u64) -> ActResult {
        self.app.act(Action::SetQueuedEdit {
            session: self.session,
            edit,
            text: text.into(),
            attachments: Vec::new(),
            base_rev: DraftRev(base),
        })
    }

    fn save(&mut self, edit: ActionId, text: &str, base: u64) -> ActResult {
        self.app.act(Action::SaveQueuedEdit {
            session: self.session,
            edit,
            text: text.into(),
            attachments: Vec::new(),
            base_rev: DraftRev(base),
        })
    }

    pub fn end_turn(&self) {
        fs::write(&self.go, "").unwrap();
    }

    pub fn sent(&self) -> Vec<String> {
        (self.live.timeline(&self.session.to_string()).into_iter())
            .filter_map(|(_, item)| match item.body {
                ItemBody::UserMessage { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    /// Waits until the agent took exactly `sent` and is idle again.
    fn wait_sent(&mut self, sent: &[&str]) {
        let session = self.session.to_string();
        wait_until(&format!("{sent:?} to go"), || {
            let state = self.live.live_state(&session);
            state.turn == TurnState::Idle {}
                && state.last_turn.is_some_and(|t| t.n as usize == sent.len())
        });
        assert_eq!(self.sent(), sent);
        // The client hears of it.
        let handle = self.handle;
        self.app.wait("the queue as chasmd has it", |app| {
            app.live(handle).is_some_and(|l| {
                l.state
                    .last_turn
                    .is_some_and(|t| t.n as usize == sent.len())
                    && l.state.turn == TurnState::Idle {}
                    && l.outbox.is_empty()
            })
        });
    }

    /// The agent was sent `sent` and nothing more follows for a while.
    fn stays_at(&mut self, sent: &[&str]) {
        self.wait_sent(sent);
        self.app.holds_within(SETTLED, |_| false);
        assert_eq!(self.sent(), sent);
    }
}

#[track_caller]
fn ok(result: ActResult) {
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

fn rejected(reason: Rejection) -> ActResult {
    ActResult::Rejected { reason }
}

/// The middle prompt is edited as the turn ends: the one before it goes,
/// it and the one after wait, and it goes in its place once saved. The
/// draft stays as it was throughout.
#[test]
fn an_edited_prompt_keeps_its_place_and_holds_those_behind_it() {
    let mut q = Queue::new(
        &["one", "two", "three"],
        &["one", "two, with tests", "three"],
        &[],
    );
    let session = q.session;
    let paste = chasm_core::attachments::store(&q.live.env.paths, b"pasted").unwrap();
    let pasted = vec![Attachment::Text {
        blob: paste.parse().unwrap(),
        bytes: 6,
        lines: 1,
        terminal: None,
    }];
    ok(q.app.act(Action::SetDraft {
        session,
        text: "my own draft".into(),
        attachments: pasted.clone(),
        base_rev: DraftRev(0),
    }));
    let draft = q.live().draft;

    let edit = q.edit(1);
    assert_eq!(q.live().edit.unwrap().draft.text, "two");
    let first = q.live().edit.unwrap().draft.rev.0;
    ok(q.set(edit, "two, with", first));
    // Kept, but the prompt has its old text until the edit is saved.
    assert_eq!(q.live().edit.unwrap().draft.text, "two, with");
    assert_eq!(q.queued(), ["one", "two", "three"]);

    q.end_turn();
    q.stays_at(&["first", "one"]);
    assert_eq!(q.queued(), ["two", "three"]);

    ok(q.save(edit, "two, with tests", first + 1));
    q.wait_sent(&["first", "one", "two, with tests", "three"]);
    let live = q.live();
    assert_eq!(live.edit, None);
    assert_eq!(live.draft, draft);
    assert!(live.stash.is_empty());
}

/// Cancelled, the prompt goes as it was, and nothing is kept of the edit.
#[test]
fn a_cancelled_edit_leaves_the_prompt_as_it_was() {
    let mut q = Queue::new(&["one", "two"], &["one", "two"], &[]);
    let session = q.session;
    let edit = q.edit(0);
    ok(q.set(edit, "half an ed", 1));
    q.end_turn();
    q.stays_at(&["first"]);
    let cancel = Action::CancelQueuedEdit { session, edit };
    ok(q.app.act(cancel.clone()));
    q.wait_sent(&["first", "one", "two"]);
    assert_eq!(q.live().edit, None);
    assert!(q.stash().is_empty());
    assert_eq!(q.app.act(cancel), rejected(Rejection::NotFound {}));
}

/// An edit left without a change lets the queue go on with the prompt as
/// it was, never half an edit, whose text goes to the stash. What is typed
/// after that goes there too.
#[test]
fn an_abandoned_edit_lets_the_queue_go_on_and_keeps_its_text() {
    let mut q = Queue::new(
        &["one", "two"],
        &["one", "two"],
        &[("CHASM_TEST_EDIT_HOLD_MS", "1500")],
    );
    let edit = q.edit(0);
    ok(q.set(edit, "half an ed", 1));
    q.app.wait("the edit to let go", |app| {
        app.live(q.handle)
            .is_some_and(|l| l.edit.is_some_and(|e| !e.holds))
    });
    // Still open while its prompt is queued; a change holds it again.
    ok(q.set(edit, "half an edit", 2));
    assert!(q.live().edit.unwrap().holds);
    q.end_turn();
    q.wait_sent(&["first", "one", "two"]);
    assert_eq!(q.live().edit, None);
    assert_eq!(q.stash(), ["half an edit"]);
    // Too late to save; the text typed since takes the stashed one's place.
    assert_eq!(
        q.save(edit, "half an edit more", 3),
        rejected(Rejection::NotFound {})
    );
    ok(q.set(edit, "half an edit more", 3));
    assert_eq!(q.stash(), ["half an edit more"]);
}

/// An edit, what it holds and how long it holds its prompt survive
/// chasmd's crash.
#[test]
fn an_edit_survives_a_crash_of_chasmd() {
    let mut q = Queue::new(&["one"], &["one, edited"], &[]);
    let session = q.session;
    ok(q.app.act(Action::SetDraft {
        session,
        text: "my own draft".into(),
        attachments: Vec::new(),
        base_rev: DraftRev(0),
    }));
    let edit = q.edit(0);
    ok(q.set(edit, "one, edit", 1));
    q.live.kill9();
    q.end_turn();
    q.live.start();
    q.stays_at(&["first"]);
    let mut app = App::with_kind(&q.live, chasm_protocol::ClientKind::Ctl);
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the session", |app| app.live(handle).is_some());
    let live = app.live(handle).unwrap();
    let open = live.edit.unwrap();
    assert_eq!((open.id, open.holds), (edit, true));
    assert_eq!(open.draft.text, "one, edit");
    assert_eq!(live.draft.text, "my own draft");
    ok(app.act(Action::SaveQueuedEdit {
        session,
        edit,
        text: "one, edited".into(),
        attachments: Vec::new(),
        base_rev: open.draft.rev,
    }));
    q.wait_sent(&["first", "one, edited"]);
}

/// Moved, the edited prompt holds the queue from its new place. Sent now
/// or removed, it goes as it was, and the edit's text to the stash.
#[test]
fn an_edited_prompt_is_moved_sent_now_and_removed() {
    let mut q = Queue::new(&["one", "two", "three"], &["two", "one", "three"], &[]);
    let session = q.session;
    let (one, two) = (q.ids[0], q.ids[1]);
    let edit = q.edit(0);
    ok(q.set(edit, "one more", 1));
    ok(q.app.act(Action::MoveQueued {
        session,
        prompt: one,
        to: QueuePlace::After(two),
    }));
    assert_eq!(q.queued(), ["two", "one", "three"]);
    q.end_turn();
    q.stays_at(&["first", "two"]);
    ok(q.app.act(Action::SendQueuedNow {
        session,
        prompt: one,
    }));
    q.wait_sent(&["first", "two", "one", "three"]);
    assert_eq!(q.live().edit, None);
    assert_eq!(q.stash(), ["one more"]);

    let mut q = Queue::new(&["one", "two"], &["two"], &[]);
    let edit = q.edit(0);
    ok(q.set(edit, "one more", 1));
    let (session, prompt) = (q.session, q.ids[0]);
    ok(q.app.act(Action::RemoveQueued { session, prompt }));
    assert_eq!(q.live().edit, None);
    assert_eq!(q.stash(), ["one more"]);
    q.end_turn();
    q.wait_sent(&["first", "two"]);
}

/// A removed prompt comes back between those it was between, also once one
/// behind it was sent ahead, and only once.
#[test]
fn a_removed_prompt_is_put_back_in_its_place() {
    let mut q = Queue::new(&["one", "two", "three"], &["one", "two", "three"], &[]);
    let session = q.session;
    for n in [1, 0, 2] {
        let prompt = q.ids[n];
        ok(q.app.act(Action::RemoveQueued { session, prompt }));
        assert_eq!(q.queued().len(), 2);
        ok(q.app.act(Action::RestoreQueued { session, prompt }));
        assert_eq!(q.queued(), ["one", "two", "three"]);
        assert_eq!(
            q.app.act(Action::RestoreQueued { session, prompt }),
            rejected(Rejection::NotFound {})
        );
    }
    q.end_turn();
    q.wait_sent(&["first", "one", "two", "three"]);
}

/// An edit is saved only over the revision the user saw, with something in
/// it. Opening the edit again carries it on; opening another prompt's ends
/// it, keeping its changes.
#[test]
fn an_edit_is_checked_as_it_is_saved() {
    let mut q = Queue::new(&["one", "two"], &["one", "two"], &[]);
    let edit = q.edit(0);
    ok(q.set(edit, "mine", 1));
    let ActResult::Rejected {
        reason: Rejection::DraftConflict { current },
    } = q.save(edit, "theirs", 1)
    else {
        panic!("saved over a change it didn't see");
    };
    assert_eq!((current.text.as_str(), current.rev), ("mine", DraftRev(2)));
    assert!(matches!(
        q.save(edit, " \n", 2),
        ActResult::Rejected {
            reason: Rejection::BadAttachment { .. }
        }
    ));
    let (session, prompt) = (q.session, q.ids[0]);
    ok(q.app.act(Action::EditQueued { session, prompt }));
    let open = q.live().edit.unwrap();
    assert_eq!((open.id, open.draft.text.as_str()), (edit, "mine"));

    q.edit(1);
    assert_eq!(q.stash(), ["mine"]);
    assert_eq!(q.queued(), ["one", "two"]);
}

/// Only the user's own prompts are edited; another agent's says who wrote
/// it.
#[test]
fn another_agent_s_prompt_is_not_edited() {
    let mut q = Queue::new(&["one"], &[], &[]);
    let session = q.session;
    let theirs = new_action_id();
    // The other agent's own script, without which it crashes at its start.
    fs::write(q.live.fake.path().join("script-1"), "### hang").unwrap();
    let (other, _) = q.live.new_session();
    ok(q.app.act_as(
        theirs,
        Action::Send {
            session,
            text: "from the lead".into(),
            attachments: Vec::new(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: Some(other.parse().unwrap()),
            no_report: false,
        },
    ));
    let editable: Vec<bool> = q.live().queued.iter().map(|p| p.editable).collect();
    assert_eq!(editable, [true, false]);
    let edit = Action::EditQueued {
        session,
        prompt: theirs,
    };
    assert_eq!(q.app.act(edit), rejected(Rejection::Unsupported {}));
    assert_eq!(q.live().edit, None);
}
