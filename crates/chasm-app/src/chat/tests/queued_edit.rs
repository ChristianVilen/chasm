//! Editing a queued prompt in the composer: what it shows and sends, what
//! is set aside, and that no text is lost however the edit ends.

use chasm_model::{ActionId, Attachment, Harness};
use chasm_protocol::{
    ActResult, Action, Draft, DraftRev, LiveSnapshot, QueuedEdit, QueuedPrompt, Rejection, SendMode,
};

use super::*;

const PROMPTS: [&str; 3] = ["one", "two", "three"];

/// A chat over a chasmd that serves what the test says it holds.
struct Queue<'a> {
    chat: Entity<ChatView>,
    cx: &'a mut VisualTestContext,
    live: LiveSnapshot,
    ids: Vec<ActionId>,
    seq: u64,
}

/// `session(1)`, its turn running with [`PROMPTS`] queued, and `draft`
/// written with the caret after its first letter.
fn queued<'a>(cx: &'a mut TestAppContext, draft: &str) -> Queue<'a> {
    let mut live = running_live();
    let ids: Vec<ActionId> = PROMPTS.map(|_| chasm_client::new_action_id()).to_vec();
    live.queued = (ids.iter().zip(PROMPTS))
        .map(|(id, text)| QueuedPrompt {
            source: None,
            editable: true,
            action: *id,
            text: text.into(),
            attachments: Vec::new(),
            mode: SendMode::Queue,
            queued_ms: 0,
        })
        .collect();
    let (chat, cx) = asked_of(cx, Harness::Claude, live.clone(), draft);
    if !draft.is_empty() {
        chat.update(cx, |chat, cx| {
            chat.editor.update(cx, |e, cx| e.select_range(1..1, cx))
        });
    }
    let mut q = Queue {
        chat,
        cx,
        live,
        ids,
        seq: 0,
    };
    // chasmd has the draft.
    q.flush();
    if !draft.is_empty() {
        q.live.draft = Draft {
            rev: DraftRev(2),
            text: draft.into(),
            attachments: Vec::new(),
        };
        q.done(Some(2));
    }
    q
}

fn body(rev: u64, text: &str) -> Draft {
    Draft {
        rev: DraftRev(rev),
        text: text.into(),
        attachments: Vec::new(),
    }
}

impl Queue<'_> {
    fn serve(&mut self) {
        self.seq += 1;
        serve_live(self.cx, vec![(1, self.live.clone())], self.seq);
        find::tests::frames(self.cx);
    }

    /// Has what is typed saved without the wait.
    fn flush(&mut self) {
        (self.cx).update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.flush(session(1), cx)));
        self.cx.run_until_parked();
    }

    fn last(&mut self) -> (ActionId, Action) {
        self.cx.update(|_, cx| {
            let hub = SyncHub::global(cx);
            hub.read(cx).acted().last().cloned().expect("an action")
        })
    }

    /// chasmd's `result` for the last action.
    fn ack(&mut self, result: ActResult) {
        let (action_id, _) = self.last();
        let hub = self.cx.update(|_, cx| SyncHub::global(cx));
        hub.update(self.cx, |hub, cx| {
            hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
        });
        self.cx.run_until_parked();
        find::tests::frames(self.cx);
    }

    fn done(&mut self, rev: Option<u64>) {
        self.ack(ActResult::Done {
            created: None,
            draft_rev: rev.map(DraftRev),
        });
    }

    fn rejected(&mut self, reason: Rejection) {
        self.ack(ActResult::Rejected { reason });
    }

    /// chasmd opens the edit last asked for, of prompt `n`.
    fn open(&mut self, n: usize) -> ActionId {
        let (id, action) = self.last();
        assert_eq!(
            action,
            Action::EditQueued {
                session: session(1),
                prompt: self.ids[n]
            }
        );
        self.live.edit = Some(QueuedEdit {
            id,
            prompt: self.ids[n],
            draft: body(1, &self.live.queued[n].text.clone()),
            holds: true,
        });
        self.serve();
        self.done(None);
        id
    }

    fn click(&mut self, selector: &'static str) {
        find::tests::frames(self.cx);
        let at = (self.cx.debug_bounds(selector)).unwrap_or_else(|| panic!("no {selector}"));
        self.cx.simulate_click(at.center(), gpui::Modifiers::none());
        self.cx.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        find::tests::frames(self.cx);
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        find::tests::frames(self.cx);
        self.cx.debug_bounds(selector).is_some()
    }

    fn text(&mut self) -> String {
        text(&self.chat, self.cx)
    }

    fn notice(&mut self) -> Option<String> {
        self.cx.update(|_, cx| {
            let actions = Actions::global(cx);
            actions.read(cx).notice(session(1)).map(str::to_owned)
        })
    }

    /// Types `typed` and has chasmd save it as `rev`.
    fn typed_and_saved(&mut self, typed: &str, rev: u64) {
        self.cx.simulate_input(typed);
        self.flush();
        let (_, action) = self.last();
        let Action::SetQueuedEdit { text, .. } = action else {
            panic!("{action:?}");
        };
        self.live.edit.as_mut().unwrap().draft = body(rev, &text);
        self.serve();
        self.done(Some(rev));
    }
}

#[gpui::test]
fn an_edit_takes_the_composer_and_gives_the_draft_back(cx: &mut TestAppContext) {
    for (n, button) in ["qEdit-0", "qEdit-1", "qEdit-2"].into_iter().enumerate() {
        for by in ["enter", "alt-enter", "Save"] {
            let mut q = queued(cx, "my draft");
            q.click(button);
            assert_eq!(q.text(), "my draft", "until chasmd took it");
            let edit = q.open(n);
            assert_eq!(q.text(), PROMPTS[n]);
            assert!(q.shows("edit-band") && q.shows("set-aside-tab") && q.shows("queue-editing"));
            assert!(q.shows("Save") && !q.shows("Steer"));
            // One prompt is edited at a time, and it isn't sent meanwhile.
            assert!(!q.shows(button));

            q.typed_and_saved(" more", 2);
            match by {
                "Save" => q.click("Save"),
                key => q.keys(key),
            }
            let text = format!("{} more", PROMPTS[n]);
            assert_eq!(
                q.last().1,
                Action::SaveQueuedEdit {
                    session: session(1),
                    edit,
                    text: text.clone(),
                    attachments: Vec::new(),
                    base_rev: DraftRev(2),
                }
            );
            // The draft is back at once, its caret where it was.
            assert_eq!(q.text(), "my draft");
            assert_eq!(caret(&q.chat, q.cx), 1);
            q.live.edit = None;
            q.live.queued[n].text = text;
            q.serve();
            q.done(None);
            assert!(!q.shows("edit-band") && !q.shows("set-aside-tab"));
            assert_eq!(q.text(), "my draft");
            assert_eq!(q.notice(), None);
            assert!(sends(q.cx).is_empty());
        }
    }
}

/// The key edits the latest prompt of the user's own; Esc cancels the edit
/// and leaves the turn running.
#[gpui::test]
fn the_key_edits_the_latest_and_esc_cancels(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.live.queued[2].editable = false;
    q.serve();
    assert!(!q.shows("qEdit-2"), "not the user's to edit");
    q.keys("alt-shift-enter");
    let edit = q.open(1);
    q.typed_and_saved("?", 2);
    q.keys("escape");
    assert_eq!(
        q.last().1,
        Action::CancelQueuedEdit {
            session: session(1),
            edit
        }
    );
    assert!(!interrupting(q.cx));
    assert_eq!((q.text().as_str(), q.notice()), ("my draft", None));
    // chasmd's word of the edit still open doesn't bring it back.
    q.serve();
    assert_eq!(q.text(), "my draft");
    q.live.edit = None;
    q.serve();
    q.done(None);
    assert_eq!((q.text().as_str(), q.notice()), ("my draft", None));
    // With the edit gone, Esc is the turn's again.
    q.keys("escape");
    assert!(interrupting(q.cx));
}

/// With nothing of the user's queued the key says so and touches nothing.
#[gpui::test]
fn the_key_says_when_there_is_nothing_to_edit(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.live.queued.clear();
    q.serve();
    let before = acted(q.cx).len();
    q.keys("alt-shift-enter");
    assert_eq!(acted(q.cx).len(), before);
    assert_eq!(q.notice().as_deref(), Some("No prompt of yours is queued."));
    assert_eq!(q.text(), "my draft");
}

/// A request that comes during an edit is neither answered nor denied by
/// saving it, and a form doesn't take the composer.
#[gpui::test]
fn saving_an_edit_answers_no_request(cx: &mut TestAppContext) {
    for form in [false, true] {
        let mut q = queued(cx, "");
        q.click("qEdit-0");
        q.open(0);
        q.cx.simulate_input("!");
        q.live.state.open_requests = match form {
            true => asking(&[(2, false), (2, true)]).state.open_requests,
            false => vec![approval("perm-1", "rm -rf build")],
        };
        q.serve();
        read_request(q.cx);
        assert_eq!(q.text(), "one!");
        assert!(q.shows("Save") && !q.shows("Deny"));
        q.keys("enter");
        assert!(matches!(
            q.last().1,
            Action::SaveQueuedEdit { ref text, .. } if text == "one!"
        ));
        let answered = (acted(q.cx).iter()).any(|a| {
            matches!(
                a,
                Action::Deny { .. } | Action::Answer { .. } | Action::Send { .. }
            )
        });
        assert!(!answered);
    }
}

#[gpui::test]
fn an_empty_edit_is_not_saved(cx: &mut TestAppContext) {
    let mut q = queued(cx, "");
    q.click("qEdit-1");
    q.open(1);
    q.keys("backspace backspace backspace");
    assert_eq!(q.text(), "");
    let saves =
        |q: &mut Queue| (acted(q.cx).iter()).any(|a| matches!(a, Action::SaveQueuedEdit { .. }));
    q.keys("enter");
    assert!(!saves(&mut q) && q.shows("edit-band") && !q.shows("stop-live"));
    q.cx.simulate_input("  ");
    q.keys("enter");
    assert!(!saves(&mut q) && q.shows("edit-band"));
}

/// The prompt went, or was taken off, while its edit was open: what was
/// typed goes to chasmd for the stash, and the user is told.
#[gpui::test]
fn an_edit_whose_prompt_went_is_kept(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.click("qEdit-0");
    let edit = q.open(0);
    q.typed_and_saved(" more", 2);
    // Not saved yet as the prompt goes.
    q.cx.simulate_input(" still");
    q.live.queued.remove(0);
    q.live.edit = None;
    q.serve();
    assert_eq!(
        q.last().1,
        Action::SetQueuedEdit {
            session: session(1),
            edit,
            text: "one more still".into(),
            attachments: Vec::new(),
            base_rev: DraftRev(2),
        }
    );
    assert_eq!(q.text(), "my draft");
    let notice = q.notice().unwrap();
    assert!(notice.contains("no longer queued") && notice.contains("stashed"));
}

/// Nothing was changed, so nothing is said.
#[gpui::test]
fn an_unchanged_edit_ends_quietly(cx: &mut TestAppContext) {
    let mut q = queued(cx, "");
    q.click("qEdit-0");
    q.open(0);
    q.live.queued.remove(0);
    q.live.edit = None;
    q.serve();
    assert!(!q.shows("edit-band"));
    assert_eq!((q.text().as_str(), q.notice()), ("", None));
}

/// The prompt goes between the user's Save and chasmd: the text follows
/// to the stash rather than into the draft.
#[gpui::test]
fn a_save_that_comes_too_late_keeps_the_text(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.click("qEdit-0");
    q.open(0);
    q.cx.simulate_input(" more");
    q.keys("enter");
    q.live.queued.remove(0);
    q.live.edit = None;
    q.serve();
    q.rejected(Rejection::NotFound {});
    assert!(matches!(
        q.last().1,
        Action::SetQueuedEdit { ref text, .. } if text == "one more"
    ));
    assert_eq!(q.text(), "my draft");
    assert!(q.notice().unwrap().contains("stashed"));
}

/// The prompt goes as the user asks to edit it.
#[gpui::test]
fn an_edit_that_comes_too_late_says_so(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.click("qEdit-0");
    q.rejected(Rejection::AlreadyResolved {});
    assert_eq!(
        q.notice().as_deref(),
        Some("The prompt has already gone to the agent.")
    );
    assert_eq!(q.text(), "my draft");
    assert!(!q.shows("edit-band"));
}

/// The edit changed in another window: saving over it asks first.
#[gpui::test]
fn an_edit_changed_elsewhere_is_not_overwritten(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.click("qEdit-0");
    q.open(0);
    q.cx.simulate_input(" mine");
    q.live.edit.as_mut().unwrap().draft = body(2, "one theirs");
    q.serve();
    let before = acted(q.cx).len();
    q.keys("enter");
    assert_eq!(acted(q.cx).len(), before, "nothing saved");
    assert_eq!(q.text(), "one mine");
    let actions = q.cx.update(|_, cx| Actions::global(cx));
    actions.update(q.cx, |a, cx| a.keep_mine(session(1), cx));
    q.cx.run_until_parked();
    assert!(matches!(
        q.last().1,
        Action::SetQueuedEdit { ref text, base_rev: DraftRev(2), .. } if text == "one mine"
    ));
    assert_eq!(follow_up(q.cx), "my draft");
}

/// Attachments go with whichever of the two they were added to, and one
/// still being read as its edit ends goes to the stash.
#[gpui::test]
fn attachments_stay_with_what_they_were_added_to(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    let chat = q.chat.clone();
    let (_home, made) = two_chips(&chat, q.cx);
    assert_eq!(chips(&chat, q.cx), made);
    q.click("qEdit-0");
    let edit = q.open(0);
    assert_eq!(chips(&chat, q.cx), Vec::<Attachment>::new());
    let add = |q: &mut Queue, a: &Attachment, done: bool| {
        let made = match done {
            true => gpui::Task::ready(vec![Ok(a.clone())]),
            false => {
                let a = a.clone();
                let timer = (q.cx.executor()).timer(std::time::Duration::from_secs(5));
                q.cx.executor().spawn(async move {
                    timer.await;
                    vec![Ok(a)]
                })
            }
        };
        let actions = q.cx.update(|_, cx| Actions::global(cx));
        actions.update(q.cx, |a, cx| {
            a.queue_import(session(1), Some(edit), made, cx)
        });
        q.cx.run_until_parked();
    };
    add(&mut q, &made[0], true);
    assert_eq!(chips(&chat, q.cx), made[..1]);
    add(&mut q, &made[1], false);
    q.live.queued.remove(0);
    q.live.edit = None;
    q.serve();
    assert_eq!(chips(&chat, q.cx), made, "the draft's own");
    q.cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    q.cx.run_until_parked();
    assert_eq!(chips(&chat, q.cx), made);
    assert!((acted(q.cx).iter()).any(|a| matches!(
        a,
        Action::StashDraft { attachments, .. } if attachments[..] == made[1..]
    )));
}

/// A terminal's output joins the edit the composer shows, as a dropped
/// file does, and leaves the draft set aside as it was.
#[gpui::test]
fn output_from_a_terminal_joins_the_edit(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    let chat = q.chat.clone();
    let (_home, made) = two_chips(&chat, q.cx);
    q.click("qEdit-0");
    q.open(0);
    let output = attachments::SelectedText {
        text: "error: no".into(),
        from: chasm_model::TerminalSource::new("just dev", "/repo"),
    };
    let taken = chat.update(q.cx, |chat, cx| chat.take_terminal_texts(&[output], cx));
    assert!(matches!(taken, Ok(true)));
    q.cx.run_until_parked();
    let [chip] = &chips(&chat, q.cx)[..] else {
        panic!("one chip")
    };
    assert!(chip.terminal().is_some());
    assert_eq!(q.text(), "one");
    let draft = q.cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        actions.draft(session(1)).unwrap().attachments().to_vec()
    });
    assert_eq!(draft, made);
}

/// An edit shows in a chat opened anew, as after a restart of the app.
#[gpui::test]
fn an_open_edit_shows_in_a_chat_opened_anew(cx: &mut TestAppContext) {
    let mut q = queued(cx, "my draft");
    q.live.edit = Some(QueuedEdit {
        id: chasm_client::new_action_id(),
        prompt: q.ids[1],
        draft: body(4, "two, changed"),
        holds: false,
    });
    q.serve();
    assert_eq!(q.text(), "two, changed");
    assert!(q.shows("edit-band"));
    let session = session(1);
    let again =
        q.cx.update(|window, cx| cx.new(|cx| ChatView::new(session, Mode::Active, window, cx)));
    assert_eq!(text(&again, q.cx), "two, changed");
}

/// Commands Chasm carries out are text in a queued prompt.
#[gpui::test]
fn a_command_in_an_edit_is_saved_as_text(cx: &mut TestAppContext) {
    let mut q = queued(cx, "");
    q.click("qEdit-0");
    q.open(0);
    q.keys("backspace backspace backspace");
    q.cx.simulate_input("/btw why?");
    assert!(q.shows("Save"));
    q.keys("enter");
    assert!(matches!(
        q.last().1,
        Action::SaveQueuedEdit { ref text, .. } if text == "/btw why?"
    ));
}

/// Remove tells its host once chasmd did it, for the Undo.
#[gpui::test]
fn a_removal_is_told_once_done(cx: &mut TestAppContext) {
    for refused in [false, true] {
        let mut q = queued(cx, "");
        let told = Rc::new(Cell::new(None));
        let _told = q.cx.update(|_, cx| {
            let told = told.clone();
            cx.subscribe(&q.chat, move |_, e: &QueuedRemoved, _| told.set(Some(e.0)))
        });
        q.click("qRemove-1");
        assert_eq!(
            q.last().1,
            Action::RemoveQueued {
                session: session(1),
                prompt: q.ids[1]
            }
        );
        assert_eq!(told.get(), None);
        match refused {
            true => q.rejected(Rejection::AlreadyResolved {}),
            false => q.done(None),
        }
        assert_eq!(told.get(), (!refused).then_some(q.ids[1]));
    }
}

/// Under a request and a queue, a long text gives way to them: it scrolls
/// in the composer, with its end and the buttons in view.
#[gpui::test]
fn a_long_text_scrolls_in_a_short_pane(cx: &mut TestAppContext) {
    let long = "a line\n".repeat(30) + "the end";
    let mut q = queued(cx, &long);
    q.live.queued[2].text = long.clone();
    q.live.state.open_requests = vec![approval("long", &"echo\n".repeat(20))];
    q.serve();
    for editing in [false, true] {
        if editing {
            q.chat.update_in(q.cx, |chat, window, cx| {
                chat.edit_latest_queued(window, cx);
            });
            q.open(2);
        }
        for height in [440., 560., 700., 1400.] {
            q.cx.simulate_resize(gpui::size(px(2700.), px(height)));
            q.chat.update(q.cx, |chat, cx| {
                let end = long.len();
                chat.editor.update(cx, |e, cx| e.select_range(end..end, cx));
            });
            find::tests::frames(q.cx);
            let action = q.cx.debug_bounds("composer-action").unwrap();
            let (text, end) = q.chat.read_with(q.cx, |chat, cx| {
                let editor = chat.editor.read(cx);
                assert_eq!(editor.text(), long);
                (editor.bounds().unwrap(), editor.offset_bounds(long.len()))
            });
            let end = end.unwrap();
            let at = format!("{editing} {height}: {text:?} {end:?} {action:?}");
            assert!(text.bottom() <= action.top(), "{at}");
            assert!(action.bottom() < px(height), "{at}");
            assert!(
                end.top() >= text.top() && end.bottom() <= text.bottom(),
                "{at}"
            );
        }
    }
}
