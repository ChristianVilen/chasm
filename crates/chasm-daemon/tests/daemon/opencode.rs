//! Drive the daemon and shim against a scripted ACP peer. The selected
//! segments are real OpenCode frames, with client IDs rebound by the peer.
use crate::support::{app::App, live::Live, wait_until};
use chasm_model::{Harness, Request, RunSeq, TurnState};
use chasm_protocol::{ActResult, Action, Created, QuestionAnswer, SendMode};

#[test]
fn archive_stop_survives_restore_and_replay_but_a_later_exit_143_is_unexpected() {
    use crate::support::live::link_script;
    use chasm_model::{ItemBody, Notice, RunOutcome};
    use std::fs;

    let turns = include_str!("../../../chasm-opencode/fixtures/turns.jsonl");
    let restart = include_str!("../../../chasm-opencode/fixtures/restart.jsonl");
    let prompt = restart
        .lines()
        .skip(4)
        .take(7)
        .collect::<Vec<_>>()
        .join("\n");
    let initial = turns.lines().take(4).collect::<Vec<_>>().join("\n");
    let resumed = restart.lines().take(4).collect::<Vec<_>>().join("\n");
    let resumed = resumed
        .replace(
            r#""currentValue": "test/second""#,
            r#""currentValue": "test/first""#,
        )
        .replace(r#""currentValue": "high""#, r#""currentValue": "default""#);
    let mut live = Live::opencode(&[
        format!("{initial}\n{prompt}"),
        format!(
            "{resumed}\n{prompt}\n{{\"do\":\"wait\",\"file\":\"exit\"}}\n{{\"do\":\"exit\",\"code\":143}}"
        ),
    ]);
    // A shell wrapper models a process that converts SIGTERM to exit 143.
    let home = live.env.home.path();
    fs::rename(home.join("opencode"), home.join("peer")).unwrap();
    fs::rename(home.join("opencode.dir"), home.join("peer.dir")).unwrap();
    link_script(
        &home.join("opencode"),
        "#!/bin/sh\ntrap 'exit 143' TERM\n\"${0%/*}/peer\" \"$@\"\nexit $?\n",
    );
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    let send = |app: &mut App| {
        assert!(matches!(
            app.act(Action::Send {
                session,
                text: "After resume".into(),
                mode: SendMode::Queue,
                attachments: vec![],
                consumes_draft_rev: None,
                from: None,
                no_report: false,
            }),
            ActResult::Done { .. }
        ));
    };
    let finished = |live: &Live, run| {
        let state = live.live_state(&id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.run == RunSeq(run))
    };
    let ends = |live: &Live| {
        live.timeline(&id)
            .into_iter()
            .filter_map(|(_, item)| match item.body {
                ItemBody::Notice {
                    notice: Notice::RunEnded { outcome },
                } => Some(outcome),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    send(&mut app);
    wait_until("first turn finished", || finished(&live, 1));
    assert!(matches!(
        app.act(Action::Archive {
            session,
            force: false
        }),
        ActResult::Done { .. }
    ));
    wait_until("archive stop completed and restored", || {
        matches!(app.act(Action::Restore { session }), ActResult::Done { .. })
    });
    wait_until("archive exit notice", || !ends(&live).is_empty());
    assert_eq!(ends(&live), [RunOutcome::Stopped {}]);

    send(&mut app);
    wait_until("resumed turn finished", || finished(&live, 2));
    fs::write(live.agy_dir().join("exit"), "").unwrap();
    wait_until("unexpected exit notice", || ends(&live).len() == 2);
    let expected = [
        RunOutcome::Stopped {},
        RunOutcome::Exited {
            status: Some(143),
            signal: None,
        },
    ];
    assert_eq!(ends(&live), expected);

    drop(app);
    live.kill9();
    for suffix in ["", "-shm", "-wal"] {
        let file = live
            .env
            .paths
            .data_dir
            .join(format!("cache.sqlite{suffix}"));
        if file.exists() {
            fs::remove_file(file).unwrap();
        }
    }
    live.start();
    assert_eq!(ends(&live), expected);
}

#[test]
fn retry_refused_model_releases_queued_prompt_once() {
    let turns = include_str!("../../../chasm-opencode/fixtures/turns.jsonl");
    let frame = |n: usize| turns.lines().nth(n - 1).unwrap();
    let refusal = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":5,"error":{"code":-32602,"message":"Model unavailable"}}}"#;
    let script = (1..=5)
        .map(frame)
        .chain([r#"{"do":"wait","file":"refuse"}"#])
        .chain([refusal, frame(5), frame(6), frame(7), frame(65), frame(79)])
        .collect::<Vec<_>>()
        .join("\n");
    let live = Live::opencode(&[script]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    let choose = || Action::SetModel {
        session,
        model: "test/second".into(),
        picked: false,
    };
    assert!(matches!(app.act(choose()), ActResult::Done { .. }));
    let sent = app.act(Action::Send {
        session,
        text: "Probe steer".into(),
        mode: SendMode::Queue,
        attachments: vec![],
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(sent, ActResult::Done { .. }));
    let db = live.env.db();
    let writes = || {
        db.query_row(
            "SELECT count(*) FROM outbox WHERE session_id=?1 AND intent_id LIKE 'model:%'",
            [&id],
            |r| r.get::<_, u32>(0),
        )
        .unwrap()
    };
    wait_until("first model request", || writes() == 1);
    let model_action = || {
        db.query_row(
            "SELECT model_action FROM sessions WHERE session_id=?1",
            [&id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    // Reselecting while the peer is still deciding must not schedule a retry.
    let first = model_action();
    assert!(matches!(app.act(choose()), ActResult::Done { .. }));
    assert_eq!(model_action(), first);
    std::fs::write(live.agy_dir().join("refuse"), "").unwrap();
    wait_until("model refused", || {
        live.live_state(&id).choices_answered == 1
    });
    let state = live.live_state(&id);
    assert_eq!(state.model.as_deref(), Some("test/first"));
    assert!(state.last_turn.is_none());
    assert_eq!(writes(), 1);
    assert!(matches!(app.act(choose()), ActResult::Done { .. }));
    let retry = model_action();
    assert_ne!(retry, first);
    wait_until("queued prompt finished", || {
        let state = live.live_state(&id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n == 1)
    });
    let state = live.live_state(&id);
    assert_eq!(state.model.as_deref(), Some("test/second"));
    assert_eq!(state.choices_answered, 2);
    assert!(matches!(app.act(choose()), ActResult::Done { .. }));
    assert_eq!(model_action(), retry);
    assert_eq!(writes(), 2);
}

#[test]
fn choices_denial_question_and_steering_survive_replay() {
    let turns = include_str!("../../../chasm-opencode/fixtures/turns.jsonl");
    // Open, choose model and effort, deny shell, answer question, steer, cancel.
    let script = turns
        .lines()
        .enumerate()
        .filter(|(i, _)| matches!(i+1,1..=9|33..=52|65|69..=79|84..=88))
        .map(|(_, line)| format!("{line}\n"))
        .collect::<String>();
    // Race a second steer against end_turn. The server requires the
    // missed message as a new prompt before it will answer.
    let frame = |n: usize| turns.lines().nth(n - 1).unwrap();
    let script = format!(
        "{script}{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        frame(10),
        r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":10,"error":{"code":-32602,"message":"Plan unavailable"}}}"#,
        frame(12),
        frame(13),
        frame(65),
        frame(73),
        r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":73,"result":{"outcome":"promptRequired","reason":"noRunningTurn"}}}"#,
        frame(79),
        frame(65),
        frame(79),
    );
    let mut live = Live::opencode(&[script]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    let send = |text: &str, mode| Action::Send {
        session,
        text: text.into(),
        mode,
        attachments: vec![],
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    };
    let act = |app: &mut App, action| {
        let result = app.act(action);
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    };
    act(
        &mut app,
        Action::SetModel {
            session,
            model: "test/second".into(),
            picked: false,
        },
    );
    act(
        &mut app,
        Action::SetEffort {
            session,
            effort: "high".into(),
            picked: false,
        },
    );
    act(&mut app, send("Probe deny", SendMode::Queue));
    wait_until("permission", || {
        !live.live_state(&id).open_requests.is_empty()
    });
    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let state = live.live_state(&id);
    assert_eq!(state.model.as_deref(), Some("test/second"));
    assert_eq!(state.effort.as_deref(), Some("high"));
    let open = &state.open_requests[0];
    assert!(matches!(open.req, Request::Approval { .. }));
    act(
        &mut app,
        Action::Deny {
            session,
            request: open.id.clone(),
            message: None,
            from: None,
            chat: None,
        },
    );
    let wait = |n| {
        wait_until("turn to finish", || {
            let state = live.live_state(&id);
            state.turn == TurnState::Idle {}
                && state
                    .last_turn
                    .is_some_and(|t| t.run == RunSeq(1) && t.n == n)
        })
    };
    wait(1);
    act(&mut app, send("Probe ask", SendMode::Queue));
    wait_until("question", || {
        !live.live_state(&id).open_requests.is_empty()
    });
    let open = live.live_state(&id).open_requests.remove(0);
    act(
        &mut app,
        Action::Answer {
            session,
            request: open.id,
            answers: vec![QuestionAnswer {
                question: "Which color?".into(),
                labels: vec!["Blue".into()],
                text: None,
            }],
            from: None,
        },
    );
    wait(2);
    act(&mut app, send("Probe steer", SendMode::Queue));
    let running = || matches!(live.live_state(&id).turn, TurnState::Running { .. });
    wait_until("steerable turn", running);
    act(&mut app, send("Change to blue", SendMode::Steer));
    wait(3);
    act(&mut app, send("Probe cancel", SendMode::Queue));
    wait_until("cancellable turn", running);
    let TurnState::Running { turn, .. } = live.live_state(&id).turn else {
        unreachable!()
    };
    act(&mut app, Action::Interrupt { session, turn });
    wait(4);
    // A refused Plan selection must hold the prompt in Build. The peer
    // expects a replacement choice before accepting another prompt.
    let set_mode = |mode| Action::SetMode { session, mode };
    act(&mut app, set_mode(chasm_model::AgentMode::Plan));
    act(&mut app, send("Another turn", SendMode::Queue));
    wait_until("Plan refused", || {
        live.live_state(&id).choices_answered == 3
    });
    act(&mut app, set_mode(chasm_model::AgentMode::Default));
    wait_until("another steerable turn", running);
    act(&mut app, send("Late message", SendMode::Steer));
    wait(6);
    assert!(live.live_state(&id).open_requests.is_empty());
}

fn new_session(live: &Live, app: &mut App) -> chasm_model::SessionId {
    create(live, app, None)
}

fn create(live: &Live, app: &mut App, resume: Option<String>) -> chasm_model::SessionId {
    let result = app.act(Action::NewSession {
        parent: None,
        harness: Harness::OpenCode,
        cwd: live.env.home.path().to_str().unwrap().into(),
        resume,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    });
    let ActResult::Done {
        created: Some(Created::Session { session }),
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    session
}

#[test]
fn child_permission_and_report_survive_daemon_restart() {
    // Omit mode requests used to drain stdout by the recorder.
    let script = include_str!("../../../chasm-opencode/fixtures/child.jsonl")
        .lines()
        .enumerate()
        .filter(|(i, _)| matches!(i + 1, 1..=18 | 20..=24 | 27..=33))
        .map(|(i, line)| {
            let mut frame: serde_json::Value = serde_json::from_str(line).unwrap();
            if i == 0 {
                let caps = &frame["msg"]["params"]["clientCapabilities"];
                frame["match"] = serde_json::json!({"params":{"clientCapabilities":caps}});
            }
            format!("{frame}\n")
        })
        .collect::<String>();
    let mut live = Live::opencode(&[script]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    let result = app.act(Action::Send {
        session,
        text: "Probe delegate".into(),
        mode: SendMode::Queue,
        attachments: vec![],
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    wait_until("child approval", || {
        !live.live_state(&id).open_requests.is_empty()
    });
    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let state = live.live_state(&id);
    assert_eq!(state.turn, TurnState::Idle {});
    let open = &state.open_requests[0];
    assert_eq!(open.req.subagent(), Some(&state.tasks[0].id));
    let result = app.act(Action::Approve {
        session,
        request: open.id.clone(),
        mode: None,
        from: None,
        chat: None,
    });
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    wait_until("child report", || {
        live.live_state(&id).tasks[0].status == chasm_model::TaskStatus::Completed
    });
    let state = live.live_state(&id);
    assert_eq!(state.tasks.len(), 1);
    assert_eq!(state.tasks[0].step_count(), Some(1));
    assert_eq!(state.turn, TurnState::Idle {});
    assert!(state.open_requests.is_empty());
    let reports = live.timeline(&id).iter().filter(|(_,item)| {
        matches!(&item.body, chasm_model::ItemBody::SubagentReport { text: Some(text), .. } if text == "Done.")
    }).count();
    assert_eq!(reports, 1);
}

#[test]
fn external_resume_keeps_one_snapshot_across_restart() {
    use chasm_model::{ItemBody, Notice};
    let script = include_str!("../../../chasm-opencode/fixtures/restart.jsonl")
        .lines()
        .take(11)
        .map(|line| format!("{line}\n"))
        .collect::<String>()
        .replace("ses_d70506b0fffevjdb9BuZXC6kq7", "ses_main");
    let mut live = Live::opencode(&[script]);
    let db = rusqlite::Connection::open(live.env.home.path().join("opencode.db")).unwrap();
    db.execute_batch(include_str!("../../../chasm-history/fixtures/opencode.sql"))
        .unwrap();
    let mut app = App::new(&live);
    let session = create(&live, &mut app, Some("ses_main".to_owned()));
    let id = session.to_string();
    let shown = |live: &Live| {
        live.timeline(&id)
            .into_iter()
            .filter_map(|(_, item)| match item.body {
                ItemBody::UserMessage { text, .. } | ItemBody::AssistantText { text, .. } => {
                    Some(text)
                }
                ItemBody::Notice {
                    notice:
                        Notice::Imported {
                            harness: Harness::OpenCode,
                            ..
                        },
                } => Some("imported".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    wait_until("earlier conversation", || shown(&live).len() >= 4);
    assert_eq!(
        shown(&live),
        ["Show colors", "Started.", "Finished.", "imported"]
    );
    assert!(matches!(
        app.act(Action::Send {
            session,
            text: "After resume".into(),
            mode: SendMode::Queue,
            attachments: vec![],
            consumes_draft_rev: None,
            from: None,
            no_report: false
        }),
        ActResult::Done { .. }
    ));
    wait_until("live reply", || {
        shown(&live).iter().any(|text| text == "Done.")
    });
    db.execute_batch(r#"INSERT INTO session_message VALUES ('live','ses_main','user',5,60,'{"text":"After resume"}');
        UPDATE event_sequence SET seq=43;"#).unwrap();
    drop(app);
    live.kill9();
    live.start();
    assert_eq!(
        shown(&live),
        [
            "Show colors",
            "Started.",
            "Finished.",
            "imported",
            "After resume",
            "Done."
        ]
    );
}

#[test]
fn session_fork_copies_the_timeline_and_prompts_the_native_fork() {
    use chasm_model::{ItemBody, Notice};
    use chasm_protocol::Rejection;

    let frames = include_str!("../../../chasm-opencode/fixtures/restart.jsonl")
        .replace("ses_d70506b0fffevjdb9BuZXC6kq7", "ses_main");
    let frame = |n: usize| frames.lines().nth(n - 1).unwrap();
    let source_script = (1..=10)
        .map(frame)
        .chain([r#"{"do":"wait","file":"finish-turn"}"#, frame(11)])
        .collect::<Vec<_>>()
        .join("\n");
    // The peer checks the original session ID for session/fork and the
    // resulting session ID for the first prompt.
    let fork_script = (1..=2)
        .chain(12..=19)
        .map(frame)
        .collect::<Vec<_>>()
        .join("\n");
    let live = Live::opencode(&[source_script, fork_script]);
    let db = rusqlite::Connection::open(live.env.home.path().join("opencode.db")).unwrap();
    db.execute_batch(include_str!("../../../chasm-history/fixtures/opencode.sql"))
        .unwrap();
    let mut app = App::new(&live);
    let source = create(&live, &mut app, Some("ses_main".to_owned()));
    let source_id = source.to_string();
    let send = |session, text: &str| Action::Send {
        session,
        text: text.into(),
        mode: SendMode::Queue,
        attachments: vec![],
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    };
    let fork = |at| Action::ForkSession {
        session: source,
        at,
    };
    assert!(matches!(
        app.act(send(source, "After resume")),
        ActResult::Done { .. }
    ));
    wait_until("source turn running", || {
        let state = live.live_state(&source_id);
        state.provider_session.as_deref() == Some("ses_main")
            && matches!(state.turn, TurnState::Running { .. })
    });
    assert!(matches!(
        app.act(fork(None)),
        ActResult::Rejected {
            reason: Rejection::CannotFork { .. }
        }
    ));
    std::fs::write(live.agy_dir().join("finish-turn"), "").unwrap();
    wait_until("source turn finished", || {
        live.live_state(&source_id).turn == TurnState::Idle {}
    });
    let before = live.timeline(&source_id);
    let reply = before
        .iter()
        .find_map(|(_, item)| match &item.body {
            ItemBody::AssistantText {
                text,
                resume_at: None,
            } if text == "Done." => Some(item.id.clone()),
            _ => None,
        })
        .expect("OpenCode's reply has no fork point");
    assert!(matches!(
        app.act(fork(Some(reply))),
        ActResult::Rejected {
            reason: Rejection::CannotFork { .. }
        }
    ));
    let result = app.act(fork(None));
    let ActResult::Done {
        created: Some(Created::Session { session }),
        ..
    } = result
    else {
        panic!("{result:?}");
    };

    let fork_id = session.to_string();
    let shown = live.timeline(&fork_id);
    let texts = shown
        .iter()
        .filter_map(|(_, item)| match &item.body {
            ItemBody::UserMessage { text, .. } | ItemBody::AssistantText { text, .. } => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Show colors",
            "Started.",
            "Finished.",
            "After resume",
            "Done."
        ]
    );
    assert!(shown.iter().any(|(_, item)| matches!(
        &item.body,
        ItemBody::Notice { notice: Notice::Forked { from, .. } } if *from == source
    )));
    assert!(matches!(
        app.act(send(session, "On fork")),
        ActResult::Done { .. }
    ));
    wait_until("fork finished on its own provider session", || {
        let state = live.live_state(&fork_id);
        state.provider_session.as_deref() == Some("ses_d70506654ffe1mhbnWR5XK4nMN")
            && state.last_turn_end.is_some()
    });
    assert_eq!(live.timeline(&source_id), before);
}

/// OpenCode resumes a session where its store has it, so chasmd moves it
/// there once, before the first run in the new worktree.
#[test]
fn a_moved_session_is_moved_in_opencode_s_store_before_it_runs_again() {
    use crate::support::live::link_script;
    use chasm_client::ctl::{Request as Ctl, Response};
    use chasm_protocol::MoveTarget;
    use std::fs;

    let turns = include_str!("../../../chasm-opencode/fixtures/turns.jsonl");
    let restart = include_str!("../../../chasm-opencode/fixtures/restart.jsonl");
    let lines = |text: &str, skip, take| {
        (text.lines().skip(skip).take(take))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let prompt = lines(restart, 4, 7);
    let resumed = lines(restart, 0, 4)
        .replace(
            r#""currentValue": "test/second""#,
            r#""currentValue": "test/first""#,
        )
        .replace(r#""currentValue": "high""#, r#""currentValue": "default""#);
    let live = Live::opencode(&[
        format!("{}\n{prompt}", lines(turns, 0, 4)),
        format!("{resumed}\n{prompt}"),
        format!("{resumed}\n{prompt}"),
    ]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    fs::rename(home.join("opencode"), home.join("peer")).unwrap();
    fs::rename(home.join("opencode.dir"), home.join("peer.dir")).unwrap();
    // Refuses the first move asked of it.
    link_script(
        &home.join("opencode"),
        "#!/bin/sh\nhome=${0%/*}\nif [ \"$1\" = api ]; then\n\
         printf '%s\\n' \"$*\" >> \"$home/moves\"\n\
         [ -e \"$home/refused\" ] && exit 0\n: > \"$home/refused\"\n\
         echo '{\"message\":\"not now\"}'; exit 1\nfi\n\
         exec \"$home/peer\" \"$@\"\n",
    );
    let root = home.join("repo");
    fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| crate::worktrees::git(&root, args);
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    assert!(matches!(
        live.ctl(Ctl::ProjectAdd {
            path: root.clone(),
            name: None
        }),
        Response::ProjectAdded { .. }
    ));
    let mut app = App::new(&live);
    let ActResult::Done {
        created: Some(Created::Session { session }),
        ..
    } = app.act(Action::NewSession {
        parent: None,
        harness: Harness::OpenCode,
        cwd: root.to_str().unwrap().into(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    })
    else {
        panic!()
    };
    let id = session.to_string();
    let send = |app: &mut App| {
        let sent = app.act(Action::Send {
            session,
            text: "After resume".into(),
            mode: SendMode::Queue,
            attachments: vec![],
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    };
    let finished = |run| {
        let state = live.live_state(&id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.run == RunSeq(run))
    };
    let moves = || {
        fs::read_to_string(home.join("moves"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    send(&mut app);
    wait_until("the turn before the move", || finished(1));
    let moved = app.act(Action::MoveSession {
        session,
        to: MoveTarget::NewBranch {
            name: "new".into(),
            base: None,
        },
        with_changes: false,
        go_on: false,
    });
    assert!(matches!(moved, ActResult::Done { .. }), "{moved:?}");
    assert_eq!(moves(), [""; 0]);

    // A run that can't have its session there doesn't start in the old one.
    send(&mut app);
    wait_until("the failed start", || {
        matches!(
            live.live_state(&id).run,
            chasm_model::RunState::Ended { run: RunSeq(2), .. }
        )
    });
    assert_eq!(moves().len(), 1);
    send(&mut app);
    wait_until("a turn after the move", || finished(3));
    let new = home.join("repo__worktrees/new");
    let asked = moves();
    assert_eq!(asked.len(), 2);
    assert!(
        asked[1].contains(&format!("{:?}", new.to_str().unwrap())),
        "{asked:?}"
    );
}
