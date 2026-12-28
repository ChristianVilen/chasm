use chasm_model::ActionId;
use chasm_protocol::{ReviewComment, ThreadSeen, ThreadState};
use rusqlite::params;

use super::marks::{self, Verdict};
use super::*;

fn pull() -> PullRef {
    PullRef {
        host: "github.com".into(),
        owner: "acme".into(),
        name: "billing".into(),
        number: 219,
    }
}

fn comment(id: &str, at: i64, mine: bool) -> ReviewComment {
    ReviewComment {
        id: id.into(),
        author: Some("maria-lind".into()),
        bot: false,
        mine,
        created_ms: at,
        url: String::new(),
        body: String::new(),
    }
}

fn seen(thread: &str, comment: &str) -> ThreadSeen {
    ThreadSeen {
        thread: thread.into(),
        comment: comment.into(),
        sent: None,
    }
}

/// A database with one session and its queue, moved as chasmd moves it.
struct Store {
    db: Connection,
    session: SessionId,
    _dir: tempfile::TempDir,
}

impl Store {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            db: crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap(),
            session: SessionId(ulid::Ulid::generate()),
            _dir: dir,
        }
    }

    /// Queues a prompt with `threads`, as `SendReview` does.
    fn send(&self, threads: &[ThreadSeen]) -> ActionId {
        self.send_text("x", threads)
    }

    fn send_text(&self, text: &str, threads: &[ThreadSeen]) -> ActionId {
        let action = ActionId(ulid::Ulid::generate());
        self.queue(action, text);
        let threads = (pull(), threads.to_vec());
        marks::sent(&self.db, &threads, self.session, action, 100).unwrap();
        action
    }

    fn queue(&self, action: ActionId, text: &str) {
        self.db
            .execute(
                "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at) \
                 VALUES (?1, ?2, ?3, 'queue', 'queued', 0)",
                params![action.to_string(), self.session.to_string(), text],
            )
            .unwrap();
    }

    fn dispatch(&self, action: ActionId) -> String {
        let intent = format!("dispatch:{action}");
        self.db
            .execute(
                "INSERT INTO outbox (intent_id, session_id, run_id, req_id, kind, payload, \
                 status, created_at) VALUES (?1, ?2, '1', randomblob(16), 'user', x'00', \
                 'pending', 0)",
                params![intent, self.session.to_string()],
            )
            .unwrap();
        self.db
            .execute(
                "UPDATE prompts SET status = 'dispatched', run = '1', intent_id = ?2 \
                 WHERE action_id = ?1",
                params![action.to_string(), intent],
            )
            .unwrap();
        intent
    }

    fn resolve(&self, intent: &str, status: &str) {
        self.db
            .execute(
                "UPDATE outbox SET status = ?2 WHERE intent_id = ?1",
                [intent, status],
            )
            .unwrap();
    }

    fn judge(&self, thread: &str, comments: &[ReviewComment]) -> Verdict {
        marks::judge(&marks::of(&self.db, &pull()).unwrap(), thread, comments)
    }

    /// What thread `t` shows: what became of it, "+" if it goes with what is
    /// sent next.
    fn shows(&self) -> &'static str {
        let verdict = self.judge("t", &[comment("c", 1, false)]);
        if let ThreadState::Queued { session, .. } | ThreadState::Sent { session, .. } =
            verdict.state
        {
            assert_eq!(session, self.session);
        }
        match (verdict.state, verdict.checked) {
            (ThreadState::Open {}, true) => "open+",
            (ThreadState::Open {}, false) => "left out",
            (ThreadState::Queued { .. }, false) => "queued",
            (ThreadState::Queued { .. }, true) => "queued+",
            (ThreadState::Sent { .. }, false) => "sent",
            (ThreadState::Sent { .. }, true) => "sent+",
            (ThreadState::Drafted { .. }, false) => "drafted",
            (ThreadState::Drafted { .. }, true) => "drafted+",
            (ThreadState::Failed { .. }, false) => "not sent",
            (ThreadState::Failed { .. }, true) => "not sent+",
        }
    }

    fn choose(&self, left_out: bool) {
        marks::leave_out(&self.db, &pull(), &[seen("t", "c")], left_out, 200).unwrap();
    }
}

/// Checking a sent thread and leaving it out again is as if nothing had been
/// done, while what became of it stays told.
#[test]
fn a_sent_thread_says_so_whatever_is_chosen_after() {
    let s = Store::new();
    let first = s.send(&[seen("t", "c")]);
    s.choose(false);
    assert_eq!(s.shows(), "queued+");
    s.choose(true);
    assert_eq!(s.shows(), "queued");
    // Which frees it like one never touched.
    s.db.execute("DELETE FROM prompts", []).unwrap();
    assert_eq!(s.shows(), "open+");
    s.queue(first, "x");
    s.dispatch(first);
    assert_eq!(s.shows(), "sent");
    for _ in 0..2 {
        s.choose(false);
        assert_eq!(s.shows(), "sent+");
        s.choose(true);
        assert_eq!(s.shows(), "sent");
    }
    // Sent again and that taken back, it is as it was before.
    s.choose(false);
    s.send(&[seen("t", "c")]);
    assert_eq!(s.shows(), "queued");
    s.db.execute("DELETE FROM prompts WHERE status = 'queued'", [])
        .unwrap();
    assert_eq!(s.shows(), "sent+");
}

#[test]
fn threads_say_that_their_prompt_failed() {
    for status in ["failed", "unsent"] {
        let s = Store::new();
        let intent = s.dispatch(s.send(&[seen("t", "c"), seen("u", "d")]));
        s.resolve(&intent, status);
        assert_eq!(s.shows(), "not sent+", "{status}");
        for (left_out, shows) in [(true, "not sent"), (false, "not sent+")] {
            s.choose(left_out);
            assert_eq!(s.shows(), shows);
        }
        let again = ActionId(ulid::Ulid::generate());
        s.queue(again, "x");
        let retire = "UPDATE outbox SET retired_by = 'x' WHERE intent_id = ?1";
        s.db.execute(retire, [&intent]).unwrap();
        assert_eq!(s.shows(), "open+", "discarded");
        marks::sent_again(&s.db, &intent, again, 300).unwrap();
        assert_eq!(s.shows(), "queued");
        s.dispatch(again);
        assert_eq!(s.shows(), "sent");
        assert!(!s.judge("u", &[comment("d", 1, false)]).checked);
    }
    // One that may have arrived counts as sent.
    let s = Store::new();
    let intent = s.dispatch(s.send(&[seen("t", "c")]));
    s.resolve(&intent, "uncertain");
    assert_eq!(s.shows(), "sent");
}

#[test]
fn a_deleted_session_keeps_what_it_was_sent() {
    let s = Store::new();
    s.dispatch(s.send(&[seen("t", "c")]));
    s.send(&[seen("q", "c")]);
    s.db.execute_batch("DELETE FROM outbox; DELETE FROM prompts;")
        .unwrap();
    assert_eq!(s.shows(), "sent");
    assert!(s.judge("q", &[comment("c", 1, false)]).checked);
}

#[test]
fn someone_elses_later_comment_checks_a_thread_again() {
    let s = Store::new();
    let sent = s.send(&[seen("t", "c")]);
    let first = comment("c", 1, false);
    let mine = comment("d", 2, true);
    let theirs = comment("e", 3, false);
    // It would go twice, once from the queue.
    let both = [first.clone(), theirs.clone()];
    assert!(!s.judge("t", &both).checked, "queued");
    s.dispatch(sent);
    let judged = |comments: &[ReviewComment]| {
        let v = s.judge("t", comments);
        assert_eq!(v.new, v.since_sent);
        (v.checked, v.new)
    };
    assert_eq!(judged(std::slice::from_ref(&first)), (false, 0));
    // The user's own is new to the agent, but no reason to send it.
    assert_eq!(judged(&[first.clone(), mine.clone()]), (false, 1));
    assert_eq!(judged(&[first.clone(), mine, theirs]), (true, 2));
    // The last one seen was deleted: what came after the send is new.
    let late = comment("f", i64::MAX, false);
    assert_eq!(judged(&[comment("b", 1, false)]), (false, 0));
    assert_eq!(judged(&[comment("b", 1, false), late.clone()]), (true, 1));

    marks::leave_out(&s.db, &pull(), &[seen("t", "c")], true, 300).unwrap();
    assert_eq!(s.shows(), "sent");
    assert_eq!(judged(&[first, late]), (true, 1));
}

/// A reply that waits in a queue or a draft is new to whoever gets it next.
#[test]
fn a_reply_no_agent_was_given_stays_new() {
    let s = Store::new();
    s.dispatch(s.send(&[seen("t", "c")]));
    let all = [comment("c", 1, false), comment("d", 2, false)];
    let since_sent = || s.judge("t", &all).since_sent;
    let waits = s.send(&[seen("t", "d")]);
    assert_eq!(since_sent(), 1, "queued");
    let of = [waits.to_string()];
    (s.db.execute("DELETE FROM prompts WHERE action_id = ?1", of)).unwrap();
    assert_eq!(since_sent(), 1, "taken back");
    s.send(&[seen("t", "d")]);
    s.db.execute_batch(
        "UPDATE prompts SET text = 'mine' WHERE status = 'queued'; \
         DELETE FROM prompts WHERE status = 'queued';",
    )
    .unwrap();
    assert_eq!(since_sent(), 1, "left to the draft");
    let intent = s.dispatch(s.send(&[seen("t", "d")]));
    assert_eq!(since_sent(), 0, "given");
    s.resolve(&intent, "failed");
    assert_eq!(since_sent(), 1, "failed");
    // An older prompt that goes again takes nothing back from who got it.
    let old = s.dispatch(s.send(&[seen("t", "c")]));
    s.resolve(&old, "uncertain");
    s.dispatch(s.send(&[seen("t", "d")]));
    let again = ActionId(ulid::Ulid::generate());
    s.queue(again, "x");
    marks::sent_again(&s.db, &old, again, 300).unwrap();
    s.dispatch(again);
    assert_eq!(since_sent(), 0, "given before an older one");
}

/// A thread or a reply that came after the user looked is new, once.
#[test]
fn what_came_since_the_user_looked_is_new() {
    let s = Store::new();
    let new = |thread: &str, comments: &[ReviewComment]| s.judge(thread, comments).new;
    let look = |upto| marks::look_at(&s.db, &pull(), &[seen("t", upto)], 100).unwrap();
    let (c, d) = (comment("c", 1, false), comment("d", 2, false));
    assert_eq!(new("t", std::slice::from_ref(&c)), 0, "never looked at");
    look("c");
    assert_eq!(new("t", std::slice::from_ref(&c)), 0);
    assert_eq!(new("t", &[c.clone(), d.clone()]), 1);
    assert_eq!(new("u", &[c.clone(), d.clone()]), 2);
    look("d");
    assert_eq!(new("t", &[c.clone(), d.clone()]), 0);
    assert_eq!(s.shows(), "open+", "looking chooses nothing");
    // Left out, it is dealt with, until it is chosen again.
    let e = comment("e", 3, false);
    let all = [c, d, e];
    marks::leave_out(&s.db, &pull(), &[seen("t", "e")], true, 200).unwrap();
    assert_eq!(new("t", &all), 0);
    marks::leave_out(&s.db, &pull(), &[seen("u", "d")], true, 200).unwrap();
    assert_eq!(new("u", &all[..2]), 0);
    marks::leave_out(&s.db, &pull(), &[seen("u", "d")], false, 200).unwrap();
    assert_eq!(new("u", &all[..2]), 2);
    // So is one that is sent, until its prompt is taken back.
    s.send(&[seen("u", "d")]);
    assert_eq!(new("u", &all[..2]), 0);
    s.db.execute("DELETE FROM prompts", []).unwrap();
    assert_eq!(new("u", &all[..2]), 2);
    // The agent hasn't got what the user saw since.
    s.dispatch(s.send(&[seen("t", "c")]));
    look("e");
    let judged = s.judge("t", &all);
    assert_eq!((judged.new, judged.since_sent), (0, 2));
}

/// A prompt that never goes leaves what the user wrote to the draft or the
/// stashed drafts, and its threads to the panel: in both, they would go
/// twice. One that the user changed goes there whole, and the panel says so.
#[test]
fn a_prompt_called_off_leaves_each_comment_in_one_place() {
    let own = "Review comment on your changes:\n\na.rs:7\nKeep this";
    let text = "1 review comment from #7 (https://github.com/o/r/pull/7), and my comment on your \
                changes, which comes first:\n\na.rs:7\nKeep this\n\nThe review comment from #7 \
                follows. Fix what is right.\n\n1. a.rs:4\nmaria:\n> Any news?\n";
    let theirs = &text[text.find("The review").unwrap()..].replace("The review", "Review");
    let theirs = theirs.replace("#7 follows.", "#7 (https://github.com/o/r/pull/7).");
    let changed = "UPDATE prompts SET text = 'mine' WHERE action_id = ?1";
    let unsaved = "INSERT INTO queue_edits (session_id, edit_id, prompt, rev, text, changed, \
                   edited_at) SELECT session_id, 'e', action_id, 1, 'mine', 1, 0 FROM prompts \
                   WHERE action_id = ?1";
    for archived in [true, false] {
        // How often the user's comment, the thread and the change are left.
        for (text, edit, left, shows) in [
            (text, None, [1, 0, 0], "open+"),
            (theirs.as_str(), None, [0, 0, 0], "open+"),
            (text, Some(changed), [0, 0, 1], "drafted"),
            (text, Some(unsaved), [1, 0, 1], "drafted"),
        ] {
            let s = Store::new();
            let session = s.session.to_string();
            s.db.execute("PRAGMA foreign_keys = OFF", []).unwrap();
            let sent = s.send_text(text, &[seen("t", "c")]).to_string();
            if let Some(edit) = edit {
                s.db.execute(edit, [&sent]).unwrap();
            }
            s.queue(ActionId(ulid::Ulid::generate()), "another");
            match archived {
                true => crate::command::stash_queued(&s.db, &session, 5).unwrap(),
                false => crate::command::queued_to_draft(&s.db, &session, 0).unwrap(),
            }
            let texts: String = (s.db)
                .query_row(
                    "SELECT group_concat(text) FROM \
                     (SELECT text FROM drafts UNION ALL SELECT text FROM draft_stash)",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let count = |part: &str| texts.matches(part).count();
            let found = ["Keep this", "Any news?", "mine"].map(count);
            assert_eq!(found, left, "{archived} {edit:?}: {texts}");
            assert_eq!(count("another"), 1);
            assert_eq!(texts.contains(own), left[0] == 1);
            assert_eq!(s.shows(), shows, "{archived} {edit:?}");
        }
    }
}
