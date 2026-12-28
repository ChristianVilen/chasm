//! Archiving a real fake-claude agent that shares its tab with a shell: the
//! refusals while it is busy, its pane removed and the shell's kept, its
//! run and background task stopped across a chasmd restart, and its restore
//! by ID with its draft, in no pane and with nothing started.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::ctl::{Request as Ctl, Response, RunState};
use chasm_client::{TopicHandle, View};
use chasm_fake::claude;
use chasm_model::{ActionId, RequestId, RunSeq, SessionId, TerminalId};
use chasm_protocol::layout::{
    Axis, Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placed, Placement, Side,
    WorktreeLayout,
};
use chasm_protocol::{
    ActResult, Action, BusyReason, ClientKind, Created, Disposition, DraftRev, ProjectId,
    Rejection, SendMode, SessionSummary, Topic, WorktreeRef,
};
use chasm_run::session_dir::{self, CHILD, ChildInfo};
use support::app::App;
use support::live::Live;
use support::{alive, wait_until};

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const INIT_OK: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[]}}}"#;
const SYSTEM: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp/project","session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","tools":["Bash"],"model":"claude-haiku-5-5","permissionMode":"default","uuid":"0e7d9a51-3b6f-4c22-8f14-6a0b9d2c7e31"}"#;
const USER: &str = r#"{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","message":{"role":"user","content":"one"}}"#;
const ECHO: &str = r#"{"type":"user","message":{"role":"user","content":"one"},"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-000000000001","isReplay":true}"#;
const TOOL_USE: &str = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_a1","name":"Bash","input":{"command":"ls"}}]},"parent_tool_use_id":null,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","uuid":"msg_a1-u"}"#;
const REQUEST: &str = r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_a1"}}"#;
const ALLOW: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"perm-1","response":{"behavior":"allow","updatedInput":{"command":"ls"}}}}"#;
const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","terminal_reason":"completed","num_turns":1,"session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"}"#;

/// An approval; once allowed, the turn runs until `go` exists, then
/// completes.
fn script(go: &Path) -> String {
    [
        format!(">>> {INIT}"),
        INIT_OK.to_owned(),
        format!(">>> {USER}"),
        SYSTEM.to_owned(),
        ECHO.to_owned(),
        TOOL_USE.to_owned(),
        REQUEST.to_owned(),
        format!(">>> {ALLOW}"),
        ALLOW.to_owned(),
        format!("### await {}", go.display()),
        SUCCESS.to_owned(),
        "### hang".to_owned(),
    ]
    .join("\n")
        + "\n"
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A chasmd whose shells are `/bin/sh` and whose agents run `trap` and
/// start a background task, which inherits it, writing their pids to
/// `<run token>.pids` in the fake directory.
fn live(go: &Path, trap: &str) -> Live {
    let live = Live::with_config(&[&script(go)], &[], "terminal: { shell: /bin/sh }\n");
    let fake = live.fake.path().display();
    live.replace_claude(&format!(
        "#!/bin/sh\n\
             {trap}\n\
             sleep 600 &\n\
             echo $! >> '{fake}/'\"$CHASM_RUN_ID\".pids\n\
             FAKE_CLAUDE_DIR='{fake}' exec '{}' \"$@\"\n",
        claude::fake_claude().display()
    ));
    live
}

/// The run's agent and its background task, once both have started.
fn processes(live: &Live, session: &str, run: &str) -> Vec<i32> {
    let dir = live.dir(session, run);
    let mut pids = Vec::new();
    wait_until("the agent and its task to start", || {
        let Ok(Some(child)) = session_dir::read_json::<ChildInfo>(&dir, CHILD) else {
            return false;
        };
        let file = live.fake.path().join(format!("{}.pids", child.run_token));
        let tasks: Vec<i32> = fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        pids = [child.pid].into_iter().chain(tasks).collect();
        pids.len() == 2
    });
    pids
}

fn connect(live: &Live) -> (App, TopicHandle, TopicHandle) {
    let mut app = App::with_kind(live, ClientKind::Ctl);
    let index = app.subscribe(Topic::Index {});
    let workspace = app.subscribe(Topic::Workspace {});
    app.wait("the snapshots", |app| {
        [index, workspace].iter().all(|h| {
            app.store
                .get(*h)
                .is_some_and(|t| t.is_current() && !matches!(t.view, View::Empty))
        })
    });
    (app, index, workspace)
}

fn layout(app: &App, handle: TopicHandle, worktree: &WorktreeRef) -> WorktreeLayout {
    match &app.store.get(handle).unwrap().view {
        View::Workspace(w) => w.layouts.get(worktree).cloned().expect("the layout"),
        other => panic!("{other:?}"),
    }
}

fn rejection(result: ActResult) -> Rejection {
    match result {
        ActResult::Rejected { reason } => reason,
        other => panic!("{other:?}"),
    }
}

fn done(result: ActResult) {
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

fn row(app: &mut App, handle: TopicHandle, session: SessionId, what: &str) -> SessionSummary {
    app.summary(handle, session)
        .unwrap_or_else(|| panic!("{what}: no row"))
}

fn draft(live: &Live, session: &str) -> (i64, String) {
    live.env
        .db()
        .query_row(
            "SELECT rev, text FROM drafts WHERE session_id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

fn current_run(live: &Live, session: &str) -> String {
    live.env
        .db()
        .query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .unwrap()
}

fn terminal_attached(live: &Live, terminal: TerminalId) -> Option<i32> {
    let terminal = terminal.to_string();
    live.env
        .status()?
        .runs
        .into_iter()
        .find_map(|r| match r.state {
            RunState::Attached { child_pid } if r.session_id == terminal => Some(child_pid),
            _ => None,
        })
}

#[test]
fn an_archived_agent_leaves_its_split_stops_and_is_restored_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let mut live = live(&go, "trap '' TERM");
    let root = fs::canonicalize(live.env.home.path()).unwrap().join("repo");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
    git(
        &root,
        &[&commit[..], &["--allow-empty", "-m", "init"]].concat(),
    );
    let project = match live.ctl(Ctl::ProjectAdd {
        path: root.clone(),
        name: None,
    }) {
        Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
        other => panic!("{other:?}"),
    };
    let worktree = WorktreeRef {
        project,
        path: root.to_str().unwrap().into(),
    };
    let (session, run) = match live.ctl(Ctl::SessionNew {
        cwd: root.clone(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted {
            session_id, run_id, ..
        } => (session_id, run_id),
        other => panic!("{other:?}\n{}", live.log()),
    };
    let id: SessionId = session.parse().unwrap();
    let pids = processes(&live, &session, &run);
    let (mut app, index, workspace) = connect(&live);

    // The agent's tab gets a shell beside it.
    let agent = Binding::Agent { session: id };
    let l = layout(&app, workspace, &worktree);
    let (window, agent_pane) = l.find(&agent).expect("the agent's tab");
    let Created::Placed {
        pane: shell_pane,
        resource: Placed::Terminal {
            terminal: shell, ..
        },
        ..
    } = (match app.act(Action::Layout(L::Place {
        target: LayoutTarget {
            worktree: worktree.clone(),
            base_rev: Some(l.rev),
        },
        resource: PlaceResource::Shell { cwd: None },
        at: Placement::Split {
            window,
            pane: agent_pane,
            axis: Axis::LeftRight,
            side: Side::After,
        },
    })) {
        ActResult::Done {
            created: Some(created),
            ..
        } => created,
        other => panic!("{other:?}"),
    })
    else {
        panic!()
    };
    let mut shell_pid = None;
    wait_until("the shell to attach", || {
        shell_pid = terminal_attached(&live, shell);
        shell_pid.is_some()
    });
    let shell_pid = shell_pid.unwrap();

    // Not while a request is open, nor while its turn runs.
    let archive = |s| Action::Archive {
        session: s,
        force: false,
    };
    live.sent(&session, INIT);
    live.sent(&session, USER);
    app.wait("the approval", |app| {
        app.summary(index, id)
            .is_some_and(|s| s.open_request.is_some())
    });
    assert_eq!(
        rejection(app.act(archive(id))),
        Rejection::Busy {
            reason: BusyReason::Request {},
            agent: None,
        }
    );
    done(app.act(Action::Approve {
        session: id,
        request: RequestId {
            run: RunSeq(run.parse().unwrap()),
            provider: "perm-1".into(),
        },
        mode: None,
        from: None,
        chat: None,
    }));
    app.wait("the approval answered", |app| {
        app.summary(index, id)
            .is_some_and(|s| s.open_request.is_none())
    });
    assert_eq!(
        rejection(app.act(archive(id))),
        Rejection::Busy {
            reason: BusyReason::Turn {},
            agent: None,
        }
    );
    fs::write(&go, "").unwrap();
    app.wait("the turn to complete", |app| {
        app.summary(index, id)
            .is_some_and(|s| s.status == chasm_protocol::SessionStatus::Idle {})
    });

    // A saved draft doesn't keep it from archiving.
    let set_draft = chasm_client::new_action_id();
    done(app.act_as(
        set_draft,
        Action::SetDraft {
            attachments: Vec::new(),
            session: id,
            text: "keep me".into(),
            base_rev: DraftRev(0),
        },
    ));
    let archive_id = chasm_client::new_action_id();
    let archived = app.act_as(archive_id, archive(id));
    done(archived.clone());
    // Before its Ack: its pane gone, the shell's kept, and its row archived
    // and stopping, with no attention.
    let l = layout(&app, workspace, &worktree);
    assert_eq!(l.find(&agent), None);
    assert_eq!(
        l.find(&Binding::Terminal { terminal: shell }),
        Some((window, shell_pane))
    );
    let shown = row(&mut app, index, id, "archived");
    assert!(
        matches!(shown.disposition, Some(Disposition::Archived { .. })),
        "{shown:?}"
    );
    assert!(shown.stop.is_some(), "{shown:?}");
    assert!(shown.effective_attention.is_none());
    // The same action is the same archive; another is refused, and so are
    // prompts, snoozes, panes and an early restore.
    assert_eq!(app.act_as(archive_id, archive(id)), archived);
    assert_eq!(rejection(app.act(archive(id))), Rejection::Archived {});
    assert_eq!(
        rejection(app.act(Action::Send {
            attachments: Vec::new(),
            session: id,
            text: "more".into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        })),
        Rejection::Archived {}
    );
    assert_eq!(
        rejection(app.act(Action::Layout(L::OpenAgent {
            target: LayoutTarget {
                worktree: worktree.clone(),
                base_rev: Some(l.rev),
            },
            session: id,
        }))),
        Rejection::Archived {}
    );
    let restore_id = chasm_client::new_action_id();
    let restore = Action::Restore { session: id };
    assert_eq!(
        rejection(app.act_as(restore_id, restore.clone())),
        Rejection::StopPending {}
    );
    assert!(matches!(live.send(&session, USER), Response::Error(_)));

    // chasmd dies mid-stop, the agent ignoring SIGTERM; the next one
    // finishes it.
    let completed = |live: &Live| {
        live.env
            .db()
            .query_row(
                "SELECT completed_ms IS NOT NULL FROM stop_intents \
                 WHERE session_id = ?1 AND run_id = ?2",
                [&session, &run],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
    };
    drop(app);
    assert!(!completed(&live), "the stop completed before chasmd died");
    live.kill9();
    live.start();
    wait_until("the stop to complete", || completed(&live));
    for pid in pids {
        assert!(!alive(pid), "{pid} of the archived run is left");
    }
    assert_eq!(terminal_attached(&live, shell), Some(shell_pid));
    assert!(alive(shell_pid));

    let (mut app, index, workspace) = connect(&live);
    app.wait("the stop gone from the row", |app| {
        app.summary(index, id).is_some_and(|s| s.stop.is_none())
    });
    let shown = row(&mut app, index, id, "archived after the restart");
    assert!(matches!(
        shown.disposition,
        Some(Disposition::Archived { .. })
    ));

    // An undo naming another action is stale; the restore retried under
    // its ID now goes through.
    let stale = Action::UndoArchive {
        session: id,
        archive: set_draft,
    };
    assert_eq!(rejection(app.act(stale)), Rejection::AlreadyResolved {});
    let unknown = Action::UndoArchive {
        session: id,
        archive: ActionId(ulid::Ulid::generate()),
    };
    assert_eq!(rejection(app.act(unknown)), Rejection::NotFound {});
    done(app.act_as(restore_id, restore));
    let shown = row(&mut app, index, id, "restored");
    assert_eq!(shown.disposition, None);
    // Detached, its draft as it was, and nothing started.
    assert_eq!(layout(&app, workspace, &worktree).find(&agent), None);
    assert_eq!(draft(&live, &session), (1, "keep me".into()));
    assert_eq!(current_run(&live, &session), run);
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert_eq!(current_run(&live, &session), run);
        std::thread::sleep(Duration::from_millis(50));
    }
    // The archive's own undo is stale now too.
    let undo = Action::UndoArchive {
        session: id,
        archive: archive_id,
    };
    assert_eq!(
        rejection(app.act(undo.clone())),
        Rejection::AlreadyResolved {}
    );

    // Archived again with no run to stop, only the newer archive's undo
    // undoes it.
    let again = ActionId(ulid::Ulid::generate());
    done(app.act_as(
        again,
        Action::Archive {
            session: id,
            force: false,
        },
    ));
    let shown = row(&mut app, index, id, "archived again");
    assert!(matches!(
        shown.disposition,
        Some(Disposition::Archived { .. })
    ));
    assert_eq!(rejection(app.act(undo)), Rejection::AlreadyResolved {});
    done(app.act(Action::UndoArchive {
        session: id,
        archive: again,
    }));
    let shown = row(&mut app, index, id, "undone");
    assert_eq!(shown.disposition, None);
    assert_eq!(draft(&live, &session), (1, "keep me".into()));
    assert_eq!(current_run(&live, &session), run);
}

#[test]
fn a_forced_archive_takes_an_agent_waiting_on_a_request_and_keeps_its_queued_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let live = live(&go, "");
    let root = fs::canonicalize(live.env.home.path()).unwrap().join("repo");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
    git(
        &root,
        &[&commit[..], &["--allow-empty", "-m", "init"]].concat(),
    );
    match live.ctl(Ctl::ProjectAdd {
        path: root.clone(),
        name: None,
    }) {
        Response::ProjectAdded { .. } => {}
        other => panic!("{other:?}"),
    };
    let (session, run) = match live.ctl(Ctl::SessionNew {
        cwd: root.clone(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted {
            session_id, run_id, ..
        } => (session_id, run_id),
        other => panic!("{other:?}\n{}", live.log()),
    };
    let id: SessionId = session.parse().unwrap();
    let pids = processes(&live, &session, &run);
    let (mut app, index, _) = connect(&live);

    live.sent(&session, INIT);
    live.sent(&session, USER);
    app.wait("the approval", |app| {
        app.summary(index, id)
            .is_some_and(|s| s.open_request.is_some())
    });
    done(app.act(Action::Send {
        attachments: Vec::new(),
        session: id,
        text: "and then this".into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    }));
    let queued = |live: &Live| -> i64 {
        live.env
            .db()
            .query_row(
                "SELECT COUNT(*) FROM prompts WHERE session_id = ?1 AND status = 'queued'",
                [&session],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(queued(&live), 1);

    // Refused as it is; taken when forced.
    assert_eq!(
        rejection(app.act(Action::Archive {
            session: id,
            force: false
        })),
        Rejection::Busy {
            reason: BusyReason::Request {},
            agent: None,
        }
    );
    done(app.act(Action::Archive {
        session: id,
        force: true,
    }));
    let shown = row(&mut app, index, id, "archived");
    assert!(
        matches!(shown.disposition, Some(Disposition::Archived { .. })),
        "{shown:?}"
    );
    assert!(shown.stop.is_some(), "{shown:?}");

    // Its run is stopped, and the prompt waits as a stashed draft rather
    // than being sent should it be restored.
    wait_until("the run to stop", || pids.iter().all(|pid| !alive(*pid)));
    assert_eq!(queued(&live), 0);
    let stashed: String = live
        .env
        .db()
        .query_row(
            "SELECT text FROM draft_stash WHERE session_id = ?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stashed, "and then this");
}
