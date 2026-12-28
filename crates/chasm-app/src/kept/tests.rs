use chasm_client::Event;
use chasm_protocol::{ActResult, Draft, DraftRev, Rejection, SendMode};
use gpui::TestAppContext;

use super::*;
use crate::relaunch::controller_tests::connect;

const SESSION: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T0VW";

fn session() -> SessionId {
    SESSION.parse().unwrap()
}

fn draft(rev: u64, text: &str) -> Draft {
    Draft {
        attachments: Vec::new(),
        rev: DraftRev(rev),
        text: text.into(),
    }
}

/// A process started over `dir`.
fn start(dir: &Path, cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        Actions::init(cx);
        init(dir, cx);
    });
}

fn saved(dir: &Path) -> Option<Unsaved> {
    Some(serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).unwrap())
}

fn acted(cx: &mut TestAppContext) -> Vec<(ActionId, Action)> {
    cx.update(|cx| SyncHub::global(cx).read(cx).acted().to_vec())
}

fn ack(id: ActionId, result: ActResult, cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::global(cx).update(cx, |hub, cx| {
            hub.apply_events(
                vec![Event::Ack {
                    action_id: id,
                    result,
                }],
                cx,
            );
        });
    });
    cx.run_until_parked_with_frame();
}

fn done(rev: u64) -> ActResult {
    serde_json::from_value(serde_json::json!({ "Done": { "draft_rev": rev } })).unwrap()
}

fn text(cx: &mut TestAppContext) -> String {
    cx.update(|cx| {
        let actions = Actions::global(cx).read(cx);
        actions.draft(session()).unwrap().text().to_owned()
    })
}

/// Types over chasmd's draft while chasmd is away, and keeps it.
fn type_and_keep(dir: &Path, typed: &str, cx: &mut TestAppContext) {
    start(dir, cx);
    cx.update(|cx| {
        Actions::global(cx).update(cx, |a, cx| {
            a.live_draft(session(), &draft(4, "saved"), cx);
            a.edited(session(), typed, cx);
        });
        save(Unsaved::default(), true, cx).unwrap();
    });
}

#[gpui::test]
fn an_unsaved_draft_is_restored_and_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    type_and_keep(dir.path(), "saved and more", cx);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join(FILE)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    }

    start(dir.path(), cx);
    assert_eq!(text(cx), "saved and more");
    assert!(saved(dir.path()).is_some(), "chasmd doesn't have it yet");
    cx.update(connect);
    cx.run_until_parked_with_frame();
    let sent = acted(cx);
    let [(id, Action::SetDraft { text, base_rev, .. })] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert_eq!((text.as_str(), *base_rev), ("saved and more", DraftRev(4)));
    ack(*id, done(5), cx);
    assert!(saved(dir.path()).is_none(), "the file outlived its draft");
}

#[gpui::test]
fn a_draft_changed_elsewhere_meanwhile_is_not_overwritten(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    type_and_keep(dir.path(), "mine", cx);

    start(dir.path(), cx);
    cx.update(|cx| {
        Actions::global(cx).update(cx, |a, cx| {
            a.live_draft(session(), &draft(7, "theirs"), cx);
        });
        connect(cx);
    });
    cx.run_until_parked_with_frame();
    assert_eq!(acted(cx), [], "nothing is saved over it");
    cx.update(|cx| {
        let actions = Actions::global(cx).read(cx);
        let machine = actions.draft(session()).unwrap();
        assert_eq!(machine.text(), "mine");
        assert_eq!(machine.conflict().map(|d| d.text.as_str()), Some("theirs"));
    });

    // The same where chasmd is the first to say so.
    let dir = tempfile::tempdir().unwrap();
    type_and_keep(dir.path(), "mine", cx);
    start(dir.path(), cx);
    cx.update(connect);
    cx.run_until_parked_with_frame();
    let id = acted(cx)[0].0;
    let current = draft(7, "theirs");
    let reason = Rejection::DraftConflict { current };
    ack(id, ActResult::Rejected { reason }, cx);
    assert_eq!(text(cx), "mine");
    assert!(saved(dir.path()).is_some(), "it still waits for the user");
}

#[gpui::test]
fn a_prompt_on_its_way_goes_again_under_its_id(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    start(dir.path(), cx);
    let before = cx.update(|cx| {
        connect(cx);
        Actions::global(cx).update(cx, |a, cx| {
            a.live_draft(session(), &draft(4, "do it"), cx);
            assert!(a.send(session(), SendMode::Queue, cx));
        });
        save(Unsaved::default(), true, cx).unwrap();
        SyncHub::global(cx).read(cx).pending()
    });
    assert!(matches!(before.as_slice(), [(_, Action::Send { .. })]));

    start(dir.path(), cx);
    assert_eq!(acted(cx), before, "chasmd tells it from a second prompt");
    cx.update(|cx| {
        let actions = Actions::global(cx).read(cx);
        assert_eq!(actions.prompts.all(session()).count(), 1, "it shows");
    });
    assert_eq!(text(cx), "");

    // An action this build can't read puts its text back instead.
    let mut kept = saved(dir.path()).unwrap();
    kept.acts[0].1 = serde_json::json!({ "Unknown": {} });
    std::fs::write(dir.path().join(FILE), serde_json::to_vec(&kept).unwrap()).unwrap();
    start(dir.path(), cx);
    assert_eq!(acted(cx), []);
    assert_eq!(text(cx), "do it");
}

#[gpui::test]
fn a_restart_that_does_not_happen_leaves_no_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    type_and_keep(dir.path(), "mine", cx);
    assert!(saved(dir.path()).is_some());
    cx.update(unsave);
    assert!(saved(dir.path()).is_none());
    assert_eq!(text(cx), "mine");
}

#[gpui::test]
fn an_unreadable_file_is_put_aside(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "{").unwrap();
    start(dir.path(), cx);
    assert!(!dir.path().join(FILE).exists());
    assert!(dir.path().join(UNREADABLE).exists());
}

/// Changes to an automation that this build can't read cost nothing else
/// that was typed.
#[gpui::test]
fn an_unreadable_automation_leaves_the_rest(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    type_and_keep(dir.path(), "mine", cx);
    let file = dir.path().join(FILE);
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    kept["automations"] = serde_json::json!([["local", { "id": "another build's" }]]);
    std::fs::write(&file, serde_json::to_vec(&kept).unwrap()).unwrap();
    start(dir.path(), cx);
    assert_eq!(text(cx), "mine");
}

/// An edit of a queued prompt is kept beside the draft: each comes back as
/// what it was, and is saved under its own revision.
#[gpui::test]
fn an_unsaved_edit_of_a_queued_prompt_is_restored_beside_the_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let edit = chasm_protocol::QueuedEdit {
        id: chasm_client::new_action_id(),
        prompt: chasm_client::new_action_id(),
        draft: draft(1, "queued"),
        holds: true,
    };
    start(dir.path(), cx);
    cx.update(|cx| {
        Actions::global(cx).update(cx, |a, cx| {
            a.live_draft(session(), &draft(4, "saved"), cx);
            a.edited(session(), "saved and more", cx);
            a.live_edit(session(), Some(&edit), &[], cx);
            a.composed(session(), "queued, changed", cx);
        });
        save(Unsaved::default(), true, cx).unwrap();
    });

    start(dir.path(), cx);
    assert_eq!(text(cx), "saved and more");
    cx.update(|cx| {
        let actions = Actions::global(cx).read(cx);
        assert_eq!(actions.edit(session()).unwrap().text(), "queued, changed");
    });
    cx.update(connect);
    cx.run_until_parked_with_frame();
    let sent = acted(cx);
    assert_eq!(sent.len(), 2, "{sent:?}");
    for (id, action) in sent {
        match action {
            Action::SetDraft { text, base_rev, .. } => {
                assert_eq!((text.as_str(), base_rev), ("saved and more", DraftRev(4)));
                ack(id, done(5), cx);
            }
            Action::SetQueuedEdit {
                edit: of,
                text,
                base_rev,
                ..
            } => {
                assert_eq!(
                    (of, text.as_str(), base_rev),
                    (edit.id, "queued, changed", DraftRev(1))
                );
                ack(id, done(2), cx);
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(
        saved(dir.path()).is_none(),
        "the file outlived what it kept"
    );
}

/// The answers a chat leaves are in the file for the next process, until the
/// session's next chat takes them.
#[gpui::test]
fn a_closed_chat_s_answers_wait_in_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    start(dir.path(), cx);
    let store = cx.update(|cx| *cx.global::<crate::chat::AnswerStore>());
    cx.update(|cx| (store.leave)(session(), KeptAnswers::default(), cx));
    assert_eq!(saved(dir.path()).unwrap().answers.len(), 1);
    assert!(cx.update(|cx| (store.take)(session(), cx)).is_some());
    assert!(cx.update(|cx| (store.take)(session(), cx)).is_none());
    assert!(saved(dir.path()).is_none());
}
