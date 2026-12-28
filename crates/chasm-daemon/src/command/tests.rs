use super::*;

/// A draft saved with a browser note's layout in its text, as a rewind
/// of an old note drafted it, reaches the composer as the comment with
/// the layout on its crop, alone or in bulk; undoing the rewind still
/// finds the note as it drafted it, and takes it out.
#[test]
fn an_old_notes_draft_shows_as_its_comment_and_its_rewind_still_undoes() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let id = SessionId(ulid::Ulid::generate());
    insert_session(&db, id, "default", "/", Harness::Claude, false, 0).unwrap();
    let session = id.to_string();
    let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
    let crop = |layout: Option<&str>| Attachment::Image {
        blob: "a".repeat(64).parse().unwrap(),
        media_type: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 1,
        name: Some("browser-note.png".into()),
        layout: layout.map(str::to_owned),
        callouts: None,
    };
    let old = chasm_model::browser_note::wire("tighten card", &[crop(Some(layout))]);
    composer::set_draft(&db, &session, DraftRev(1), &old, &[crop(None)]).unwrap();
    let shown = control(&db, &session).unwrap().draft();
    assert_eq!(
        (shown.text.as_str(), shown.attachments),
        ("tighten card", vec![crop(Some(layout))])
    );
    let all = index_controls(&db).unwrap();
    assert_eq!(all[&session].draft().text, "tighten card");
    // Stored as it was.
    assert_eq!(draft(&db, &session).unwrap().unwrap().text, old);
    assert!(draft_unprepend(&db, &session, &old, &[crop(None)]).unwrap());
    let left = draft(&db, &session).unwrap().unwrap();
    assert_eq!((left.text.as_str(), left.attachments), ("", vec![]));
    assert!(!draft_unprepend(&db, &session, &old, &[crop(None)]).unwrap());
}

/// Read in bulk, each session's control is what reading it alone gives.
#[test]
fn every_sessions_control_read_at_once_is_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let ids: Vec<String> = (0..5)
        .map(|at| {
            let id = SessionId(ulid::Ulid::generate());
            insert_session(&db, id, "default", "/", Harness::Claude, false, at).unwrap();
            id.to_string()
        })
        .collect();
    let sql = [
        "UPDATE sessions SET renamed = 'named', title_claimed = 1 WHERE session_id = ?1",
        "INSERT INTO seen_marks (session_id, run, turn) VALUES (?1, 1, 2)",
        "INSERT INTO drafts (session_id, rev, text) VALUES (?1, 3, 'half')",
        "INSERT INTO stop_intents (session_id, run_id, requested_ms) VALUES (?1, '1', 0)",
    ];
    for (sql, id) in sql.iter().zip(&ids) {
        db.execute(sql, [id]).unwrap();
    }
    // A crashed run's cleanup isn't a user's stop.
    db.execute(
        "INSERT INTO stop_intents (session_id, run_id, requested_ms, cleanup) \
         VALUES (?1, '1', 0, 1)",
        [&ids[0]],
    )
    .unwrap();
    // One with rows in every table.
    db.execute(sql[1], [&ids[2]]).unwrap();
    let busy = &ids[4];
    db.execute(sql[2], [busy]).unwrap();
    db.execute(sql[3], [busy]).unwrap();
    db.execute(
        "UPDATE sessions SET current_run = '1' WHERE session_id = ?1",
        [busy],
    )
    .unwrap();
    for (n, from) in [(1, None), (2, Some("1")), (3, Some("1"))] {
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at, \
             resume_from) VALUES (?1, ?2, 'p', 'queue', 'queued', ?3, ?4)",
            params![ActionId(ulid::Ulid::generate()).to_string(), busy, n, from],
        )
        .unwrap();
    }
    for (new_run, detail) in [(Some("2"), "started"), (None, "blocked")] {
        db.execute(
            "INSERT INTO resume_attempts (session_id, from_run, new_run, check_result, \
             detail, created_at) VALUES (?1, '1', ?2, 'match', ?3, 0)",
            params![busy, new_run, detail],
        )
        .unwrap();
    }
    // Prompts in the outbox, one of them written; the latest sent while no
    // turn ran is on its way.
    for (n, status, wait) in [
        (1, "written", Some("1.1")),
        (2, "pending", Some("1.2")),
        (3, "uncertain", None),
    ] {
        let action = ActionId(ulid::Ulid::generate()).to_string();
        let intent = format!("dispatch:{busy}:1:{action}");
        crate::outbox::enqueue(&db, &intent, busy, "1", "user", b"x", 0).unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at, \
             run, intent_id, wait_turn) VALUES (?1, ?2, ?3, 'queue', 'dispatched', ?5, '1', ?4, ?6)",
            params![action, busy, format!("sent {n}"), intent, 10 * n, wait],
        )
        .unwrap();
        db.execute(
            "UPDATE outbox SET status = ?1 WHERE intent_id = ?2",
            params![status, intent],
        )
        .unwrap();
    }
    let controls = index_controls(&db).unwrap();
    assert_eq!(controls.len(), ids.len());
    for id in &ids {
        let alone = Control {
            edit: None,
            stash: Vec::new(),
            heartbeats: Vec::new(),
            ci_notices: Vec::new(),
            ..control(&db, id).unwrap()
        };
        assert_eq!(controls[id], alone, "session {id}");
    }
    assert_eq!(controls[&ids[0]].titles.renamed.as_deref(), Some("named"));
    assert!(controls[&ids[0]].stopped.is_empty());
    assert_eq!(controls[&ids[3]].stopped, [chasm_model::RunSeq(1)]);
    assert!(controls[&ids[1]].seen.is_some());
    assert!(controls[&ids[2]].draft.is_some() && controls[&ids[2]].seen.is_some());
    let busy = &controls[busy];
    assert_eq!(busy.queued.len(), 3);
    assert_eq!(busy.unwritten, ["sent 2", "sent 3"]);
    assert_eq!(
        busy.sent,
        Some(Sent {
            run: chasm_model::RunSeq(1),
            wait_turn: "1.2".into(),
            queued_ms: 20,
            title: Some("sent 2".into()),
        })
    );
    assert_eq!(busy.resuming, [chasm_model::RunSeq(1)]);
    assert_eq!(busy.resume_blocked.as_deref(), Some("blocked"));
}

/// A session is unprompted until it holds a prompt or a run, or when it
/// continues another conversation, whatever name or draft it has; read
/// alone or in bulk.
#[test]
fn a_session_is_unprompted_until_it_has_a_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let cases = [
        (
            "UPDATE sessions SET renamed = NULL WHERE session_id = ?1",
            true,
        ),
        (
            "UPDATE sessions SET renamed = 'named' WHERE session_id = ?1",
            true,
        ),
        (
            "INSERT INTO drafts (session_id, rev, text) VALUES (?1, 1, 'half')",
            true,
        ),
        (
            "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at) \
             VALUES ('a', ?1, 'p', 'queue', 'queued', 1)",
            false,
        ),
        // Its launched run may show nothing yet, or have been pruned.
        (
            "UPDATE sessions SET current_run = '1' WHERE session_id = ?1",
            false,
        ),
        (
            "UPDATE sessions SET resume_from = 'native' WHERE session_id = ?1",
            false,
        ),
        (
            "INSERT INTO session_forks (session_id, source_session, resume_at, items) \
             VALUES (?1, 's', 'at', '[]')",
            false,
        ),
        (
            "INSERT INTO session_handovers (session_id, action_id, source_session, \
             source_harness, items) VALUES (?1, 'a', 's', 'pi', '[]')",
            false,
        ),
    ];
    for (sql, unprompted) in cases {
        let id = SessionId(ulid::Ulid::generate());
        insert_session(&db, id, "default", "/", Harness::Claude, false, 1).unwrap();
        let id = id.to_string();
        db.execute(sql, [&id]).unwrap();
        assert_eq!(control(&db, &id).unwrap().unprompted, unprompted, "{sql}");
        assert_eq!(
            index_controls(&db).unwrap()[&id].unprompted,
            unprompted,
            "{sql}"
        );
    }
}

/// A side chat is called "Side chat", not "Untitled" or what it was
/// first asked.
#[test]
fn a_side_chat_shows_its_own_title() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let id = SessionId(ulid::Ulid::generate());
    insert_session(&db, id, "default", "/", Harness::Claude, false, 1).unwrap();
    let session = id.to_string();
    let live = LiveState::default();
    assert_eq!(shown_title(&db, &session, &live), None);
    db.execute(
        "UPDATE sessions SET side_chat_of = ?2, generated_title = 'why?' \
         WHERE session_id = ?1",
        [&session, &SessionId(ulid::Ulid::generate()).to_string()],
    )
    .unwrap();
    assert_eq!(
        shown_title(&db, &session, &live).as_deref(),
        Some("Side chat")
    );
}

/// A fork takes the choices of whichever session of its harness last
/// ran the session it forks, archived or not.
#[test]
fn a_forks_owner_is_its_harnesss_latest_session_even_archived() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let session = |harness, at| {
        let id = SessionId(ulid::Ulid::generate());
        insert_session(&db, id, "default", "/", harness, false, at).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO provider_sessions (provider_session_id, session_id) \
             VALUES ('n', ?1)",
            [id.to_string()],
        )
        .unwrap();
        id
    };
    let pi = session(Harness::Pi, 1);
    db.execute(
        "INSERT INTO dispositions \
           (session_id, generation, kind, since_ms, until_ms, baseline, action_id) \
         VALUES (?1, 1, 'archived', 0, NULL, NULL, 'a')",
        [pi.to_string()],
    )
    .unwrap();
    assert_eq!(
        owner_of_provider_session(&db, Harness::Pi, "n").unwrap(),
        None
    );
    assert_eq!(fork_owner(&db, Harness::Pi, "n").unwrap(), Some(pi));
    assert_eq!(fork_owner(&db, Harness::Agy, "n").unwrap(), None);
}

/// The conversation a rewind went back from isn't the session's any
/// more, while the rewind stands; the one it goes on in is.
#[test]
fn a_conversation_rewound_from_has_no_owner_until_undone() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let session = SessionId(ulid::Ulid::generate());
    insert_session(&db, session, "default", "/", Harness::Claude, false, 0).unwrap();
    for native in ["before", "after"] {
        db.execute(
            "INSERT INTO provider_sessions (provider_session_id, session_id) \
             VALUES (?1, ?2)",
            params![native, session.to_string()],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
         cut_run, cut_seq, after_run, provider, files, created_at) \
         VALUES ('r', ?1, 'p', 'text', '1', 0, '1', 'before', '{\"Kept\":{}}', 0)",
        [session.to_string()],
    )
    .unwrap();
    let owner = |native| owner_of_provider_session(&db, Harness::Claude, native).unwrap();
    assert_eq!(owner("before"), None);
    assert_eq!(owner("after"), Some(session));
    db.execute("DELETE FROM session_rewinds", []).unwrap();
    assert_eq!(owner("before"), Some(session));
}

#[test]
fn a_resent_prompt_keeps_the_agent_that_sent_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let (session, sender) = (
        SessionId(ulid::Ulid::generate()),
        SessionId(ulid::Ulid::generate()),
    );
    db.execute(
        "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
         VALUES (?1, 'p', '/', '1', 0)",
        [session.to_string()],
    )
    .unwrap();
    let first = ActionId(ulid::Ulid::generate());
    queue(
        &db,
        0,
        Prompt {
            action_id: first,
            session: &session.to_string(),
            text: "hi",
            attachments: &[],
            mode: SendMode::Queue,
            from: Some(PromptSource::Agent {
                session: sender,
                no_report: false,
            }),
        },
    )
    .unwrap();
    let intent = format!("dispatch:{session}:1:{first}");
    crate::outbox::enqueue(&db, &intent, &session.to_string(), "1", "user", b"x", 0).unwrap();
    db.execute_batch(&format!(
        "UPDATE outbox SET status = 'uncertain'; \
         UPDATE prompts SET status = 'dispatched', run = '1', intent_id = '{intent}';"
    ))
    .unwrap();
    let resend = ActionId(ulid::Ulid::generate());
    let result = decide(
        &db,
        Ctx {
            st: &State::default(),
            worktree_ops: &crate::worktree::Running::default(),
            steps: &crate::rewind::Steps::default(),
            close_evidence: None,
        },
        resend,
        &Action::Resend {
            session,
            intent_id: intent,
        },
        None,
        Prepared::default(),
        &mut Effects::default(),
    )
    .unwrap();
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    let from: Option<String> = db
        .query_row(
            "SELECT source FROM prompts WHERE action_id = ?1",
            [resend.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        from.as_deref().and_then(crate::prompts::source),
        Some(PromptSource::Agent {
            session: sender,
            no_report: false
        })
    );
    let remembered: i64 = db
        .query_row("SELECT count(*) FROM prompt_history", [], |r| r.get(0))
        .unwrap();
    assert_eq!(remembered, 0, "not the user's own prompt");
}

/// Review threads whose prompt failed, or may have, go once, whether the chat's Resend or
/// the panel's Send comes first, also if that is to another chat: the other
/// is refused. What the user wrote with them stays where they can send it.
#[test]
fn threads_that_failed_go_once_by_resend_or_by_send() {
    use chasm_protocol::{PullRef, ThreadSeen};
    let own = "Review comment on your changes:\n\na.rs:7\nKeep this";
    let text = format!("{own}\n\nThe review comment from #7 follows. Fix it.\n\n1. b.rs:4\n");
    for case in 0..8 {
        let [resend_first, elsewhere, maybe] = [1, 2, 4].map(|bit| case & bit != 0);
        let status = if maybe { "uncertain" } else { "failed" };
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let session = SessionId(ulid::Ulid::generate());
        let other = SessionId(ulid::Ulid::generate());
        let config = std::sync::Arc::new(crate::test_daemon::config_with_claude(dir.path()));
        for session in [session, other] {
            insert_session(&db, session, "default", "/", Harness::Claude, false, 0).unwrap();
        }
        let act = |action: &Action| {
            let id = ActionId(ulid::Ulid::generate());
            let ctx = Ctx {
                st: &State::default(),
                worktree_ops: &crate::worktree::Running::default(),
                steps: &crate::rewind::Steps::default(),
                close_evidence: None,
            };
            let prepared = Prepared {
                kind: match action {
                    Action::SendReview { .. } => Prep::Send(Ok(Vec::new())),
                    _ => Default::default(),
                },
                config: config.clone(),
                ..Prepared::default()
            };
            let fx = &mut Effects::default();
            (
                id,
                decide(&db, ctx, id, action, None, prepared, fx).unwrap(),
            )
        };
        let pull = PullRef {
            host: "github.com".into(),
            owner: "acme".into(),
            name: "billing".into(),
            number: 7,
        };
        let send = |session, text: &str, sent| Action::SendReview {
            session,
            text: text.into(),
            mode: SendMode::Queue,
            threads: (
                pull.clone(),
                vec![ThreadSeen {
                    thread: "t".into(),
                    comment: "c".into(),
                    sent,
                }],
            ),
        };
        let twice = ActResult::Rejected {
            reason: Rejection::AlreadyResolved {},
        };
        let (first, sent) = act(&send(session, &text, None));
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
        assert_eq!(act(&send(other, "again", None)).1, twice, "not seen queued");
        let intent = format!("dispatch:{session}:1:{first}");
        let of = session.to_string();
        crate::outbox::enqueue(&db, &intent, &of, "1", "user", b"x", 0).unwrap();
        db.execute_batch(&format!(
            "UPDATE prompts SET status = 'dispatched', run = '1', intent_id = '{intent}'; \
             UPDATE outbox SET status = '{status}';"
        ))
        .unwrap();

        let resend = Action::Resend {
            session,
            intent_id: intent,
        };
        let to = if elsewhere { other } else { session };
        let anew = send(to, "again", Some(first));
        let (one, late) = match resend_first {
            true => (&resend, &anew),
            false => (&anew, &resend),
        };
        let (_, taken) = act(one);
        assert!(matches!(taken, ActResult::Done { .. }), "{taken:?}");
        assert_eq!(act(late).1, twice, "{resend_first} {elsewhere}");
        let queued: Vec<String> = (db.prepare("SELECT text FROM prompts WHERE status = 'queued'"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let draft = draft(&db, &of).unwrap().map(|draft| draft.text);
        let (goes, keeps) = match resend_first {
            true => (text.as_str(), None),
            false => ("again", Some(own)),
        };
        assert_eq!(queued, [goes]);
        assert_eq!(draft.as_deref().filter(|d| !d.is_empty()), keeps);
    }
}

#[test]
fn a_fork_prepared_before_its_directory_was_removed_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let source = SessionId(ulid::Ulid::generate());
    // A removal that finished after the fork was prepared took its
    // directory, and its row: no fence is up.
    let gone = dir.path().join("worktree").to_string_lossy().into_owned();
    let allocated = || {
        (
            SessionId(ulid::Ulid::generate()),
            gone.clone(),
            "default".to_owned(),
        )
    };
    let chat = (
        Action::ForkSession {
            session: source,
            at: Some(chasm_model::ItemId::message_block(
                chasm_model::RunSeq(1),
                "m",
                0,
            )),
        },
        Prep::ForkSession(Ok((
            allocated(),
            crate::fork::Fork {
                cwd: gone.clone(),
                profile: Profile::implicit(),
                harness: Harness::Claude,
                ask_approvals: false,
                provider: "p".into(),
                resume_at: "m".into(),
                items: Vec::new(),
            },
        ))),
    );
    // History's Fork.
    let history = (
        Action::NewSession {
            parent: None,
            harness: Harness::Claude,
            cwd: gone.clone(),
            resume: Some("p".into()),
            fork: true,
            ask_approvals: false,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        },
        Prep::NewSession(Ok((
            allocated(),
            (
                Some(crate::fork::Past {
                    resume_at: "m".into(),
                    model: None,
                    mode: None,
                }),
                None,
            ),
        ))),
    );
    for (action, kind) in [chat, history] {
        let prepared = Prepared {
            kind,
            ..Prepared::default()
        };
        let result = decide(
            &db,
            Ctx {
                st: &State::default(),
                worktree_ops: &crate::worktree::Running::default(),
                steps: &crate::rewind::Steps::default(),
                close_evidence: None,
            },
            ActionId(ulid::Ulid::generate()),
            &action,
            None,
            prepared,
            &mut Effects::default(),
        )
        .unwrap();
        assert_eq!(
            result,
            rejected(Rejection::CannotFork {
                reason: format!("{gone} is gone")
            }),
            "{action:?}"
        );
    }
    let sessions: i64 = db
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sessions, 0);
}

/// A fresh session starts in its harness's configured mode: for a
/// harness launched to ask or not, bypassing permissions is not asking
/// and any other mode asks, but asking, asked for, overrides a default
/// that bypasses them. Without a default it is as asked.
#[test]
fn a_fresh_session_starts_in_its_harness_s_default_mode() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let start = |harness, ask, default| {
        let id = SessionId(ulid::Ulid::generate());
        insert_session(&db, id, "default", "/", harness, ask, 0).unwrap();
        start_mode(&db, id, harness, ask, default).unwrap();
        let (mode, asks): (Option<String>, bool) = db
            .query_row(
                "SELECT mode, ask_approvals FROM sessions WHERE session_id = ?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(asks, starts_asking(harness, ask, default));
        (mode, asks)
    };
    let s = |m: &str| Some(m.to_owned());
    use AgentMode::{Bypass, Default, Plan};
    assert_eq!(start(Harness::Claude, false, None), (None, false));
    assert_eq!(
        start(Harness::Claude, false, Some(AgentMode::Auto)),
        (s("auto"), false)
    );
    assert_eq!(
        start(Harness::Claude, true, Some(AgentMode::Auto)),
        (None, true)
    );
    assert_eq!(
        start(Harness::Claude, false, Some(Bypass)),
        (s("bypassPermissions"), false)
    );
    assert_eq!(start(Harness::Codex, false, None), (None, false));
    assert_eq!(
        start(Harness::Codex, false, Some(Default)),
        (s("default"), true)
    );
    assert_eq!(
        start(Harness::Codex, false, Some(AgentMode::AcceptEdits)),
        (s("acceptEdits"), true)
    );
    assert_eq!(start(Harness::Codex, true, Some(Bypass)), (None, true));
    assert_eq!(start(Harness::Agy, false, Some(Plan)), (s("plan"), true));
    assert_eq!(
        start(Harness::Agy, false, Some(Bypass)),
        (s("bypassPermissions"), false)
    );
    assert_eq!(start(Harness::Agy, true, None), (None, true));
}
