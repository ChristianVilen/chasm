//! Sessions moved between the worktrees of a disposable repository
//! (`Action::MoveSession`), by a real chasmd running fake agents.

use std::fs;
use std::path::Path;

use chasm_client::{TopicHandle, View};
use chasm_model::{ActionId, Harness, Item, ItemBody, Notice, SessionId, TurnState};
use chasm_protocol::layout::{
    Axis, Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placed, Placement, Side,
    WorktreeLayout,
};
use chasm_protocol::{
    ActResult, Action, Created, DraftRev, FetchBody, FetchReq, MoveOptions, MoveTarget, Rejection,
    SendMode, SetupStage, Topic, WorktreeOpKind, WorktreeOpState, WorktreeRef, WorktreeStage,
};

use crate::support::app::App;
use crate::support::wait_until;
use crate::worktrees::{Fixture, alive, created, done, failure, git, op_row, told, wait_for_pid};

const RESPOND: &str = "### respond";

/// A session in the main checkout.
fn session(fx: &Fixture, app: &mut App) -> SessionId {
    match app.act(Action::NewSession {
        parent: None,
        harness: Harness::Claude,
        cwd: fx.root.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}"),
    }
}

fn send(app: &mut App, session: SessionId, text: &str) {
    let sent = app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: text.into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    done(&sent);
}

/// Has the agent note the directory it is in, and waits for the turn's end.
fn note_dir(fx: &Fixture, app: &mut App, session: SessionId) -> String {
    let before = dirs(fx).len();
    send(
        app,
        session,
        &format!("run pwd -P >> {}/dirs", fx.dir.display()),
    );
    wait_until("the agent to note its directory", || {
        dirs(fx).len() > before
    });
    idle(fx, session);
    dirs(fx).pop().unwrap()
}

/// The directories agents noted, in order.
fn dirs(fx: &Fixture) -> Vec<String> {
    (fs::read_to_string(fx.dir.join("dirs"))
        .unwrap_or_default()
        .lines())
    .map(str::to_owned)
    .collect()
}

fn idle(fx: &Fixture, session: SessionId) {
    let id = session.to_string();
    wait_until("the turn to end", || {
        let state = fx.live.live_state(&id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some()
    });
}

fn to_new(session: SessionId, name: &str) -> Action {
    Action::MoveSession {
        session,
        to: MoveTarget::NewBranch {
            name: name.into(),
            base: None,
        },
        with_changes: false,
        go_on: false,
    }
}

fn to_path(session: SessionId, path: &Path) -> Action {
    Action::MoveSession {
        session,
        to: MoveTarget::Worktree {
            path: path.to_str().unwrap().into(),
        },
        with_changes: false,
        go_on: false,
    }
}

fn options(app: &mut App, session: SessionId) -> MoveOptions {
    match app.fetch(FetchReq::MoveOptions { session }) {
        Ok(FetchBody::MoveOptions { options }) => options,
        other => panic!("{other:?}"),
    }
}

fn refused(result: ActResult) -> String {
    match result {
        ActResult::Rejected {
            reason: Rejection::CannotMove { reason },
        } => reason,
        other => panic!("not refused: {other:?}"),
    }
}

fn cwd(fx: &Fixture, session: SessionId) -> String {
    (fx.live.env.db())
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

/// What the timeline shows of its prompts and moves.
fn story(fx: &Fixture, session: SessionId) -> Vec<String> {
    let said = |item: Item| match item.body {
        ItemBody::UserMessage { text, .. } => Some(text),
        ItemBody::Notice {
            notice: Notice::Moved {
                from, to, changes, ..
            },
        } => Some(format!("{from} -> {to} ({changes})")),
        _ => None,
    };
    (fx.live.timeline(&session.to_string()).into_iter())
        .filter_map(|(_, item)| said(item))
        .collect()
}

fn main_of(fx: &Fixture) -> WorktreeRef {
    WorktreeRef {
        project: fx.project.clone(),
        path: fx.root.to_str().unwrap().into(),
    }
}

fn layout(app: &App, workspace: TopicHandle, worktree: &WorktreeRef) -> Option<WorktreeLayout> {
    match &app.store.get(workspace)?.view {
        View::Workspace(w) => w.layouts.get(worktree).cloned(),
        _ => None,
    }
}

fn selected(app: &App, workspace: TopicHandle) -> Option<WorktreeRef> {
    match &app.store.get(workspace)?.view {
        View::Workspace(w) => w.selection.as_ref()?.worktree.clone(),
        _ => None,
    }
}

/// The session of the pane selected in the layout's active tab.
fn in_view(layout: &WorktreeLayout) -> Option<SessionId> {
    let window = (layout.windows.iter()).find(|w| Some(w.id) == layout.active)?;
    let leaves = window.root.leaves();
    let (_, binding) = leaves.iter().find(|(pane, _)| *pane == window.selected)?;
    match binding {
        Binding::Agent { session } => Some(*session),
        _ => None,
    }
}

fn set_draft(app: &mut App, session: SessionId, text: &str) {
    let set = app.act(Action::SetDraft {
        attachments: Vec::new(),
        session,
        text: text.into(),
        base_rev: DraftRev(0),
    });
    done(&set);
}

fn draft(app: &mut App, live: TopicHandle) -> String {
    app.live(live).map(|l| l.draft.text).unwrap_or_default()
}

#[test]
fn an_idle_session_moves_to_a_new_branch_with_what_is_its_own() {
    let mut fx = Fixture::with_scripts(30_000, &[RESPOND; 2]);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = session(&fx, &mut app);
    let live = app.subscribe(Topic::Live { session: id });
    let root = fx.root.to_str().unwrap().to_owned();
    assert_eq!(note_dir(&fx, &mut app, id), root);
    let pid = fx.dir.join("task.pid");
    let task = format!("background echo $$ > {}; exec sleep 300", pid.display());
    send(&mut app, id, &task);
    let sleeper = wait_for_pid("the background task", &pid);
    idle(&fx, id);
    done(&app.act(Action::RenameSession {
        session: id,
        title: "Mobile".into(),
    }));
    set_draft(&mut app, id, "half a thought");
    fs::write(fx.root.join("notes"), "stay here\n").unwrap();

    let shown = options(&mut app, id);
    assert_eq!(shown.blocked, None);
    assert_eq!(
        (shown.from.as_str(), shown.from_path),
        ("main", root.clone())
    );
    assert_eq!((shown.changed, shown.files), (1, vec!["notes".to_owned()]));
    assert_eq!(shown.tasks.len(), 1);
    assert!(!shown.waits);

    let op = chasm_client::new_action_id();
    app.client.act_with_id(op, to_new(id, "gate-mobile"));
    wait_for_pid("the hook to start", &fx.dir.join("hook.pid"));
    app.wait("the hook in the index", |app| {
        op_row(app, index, op).is_some_and(|r| r.stage == Some(SetupStage::Hook {}))
    });
    // The session is there before the setup ends.
    let row = op_row(&app, index, op).unwrap();
    assert_eq!((row.kind, row.session), (WorktreeOpKind::Create, Some(id)));
    assert!(row.moves.is_some_and(|m| m.moved && m.from == "main"));
    assert!(!row.placed);
    let path = fx.path("gate-mobile").to_str().unwrap().to_owned();
    assert_eq!(cwd(&fx, id), path);
    app.wait("the row to show it there", |app| {
        app.summary(index, id).is_some_and(|s| s.cwd == path)
    });
    wait_until("the background task to stop", || !alive(sleeper));
    assert_eq!(
        refused(app.act(to_path(id, &fx.root))),
        "its worktree is still being set up"
    );

    send(
        &mut app,
        id,
        &format!("run pwd -P >> {}/dirs", fx.dir.display()),
    );
    assert_eq!(fx.queued(id).len(), 1, "it waits for the setup");
    fx.touch("release");
    assert_eq!(created(&app.ack(op)), (path.clone(), Some(id)));
    wait_until("the prompt to run there", || {
        dirs(&fx) == [root.as_str(), path.as_str()]
    });
    idle(&fx, id);

    // Its agent was told once, and the chat doesn't show that.
    note_dir(&fx, &mut app, id);
    let received: String = (0..2)
        .filter_map(|n| fs::read_to_string(fx.live.fake.path().join(format!("received-{n}"))).ok())
        .collect();
    let note = format!("Your working directory is now {path}.");
    assert_eq!(received.matches(&note).count(), 1);
    let prompt = format!("run pwd -P >> {}/dirs", fx.dir.display());
    let story_now = story(&fx, id);
    assert_eq!(
        story_now,
        [
            prompt.as_str(),
            task.as_str(),
            "main -> gate-mobile (0)",
            prompt.as_str(),
            prompt.as_str()
        ]
    );
    assert_eq!(draft(&mut app, live), "half a thought");
    let title = app.summary(index, id).unwrap().title;
    assert_eq!(title.as_deref(), Some("Mobile"));
    // Uncommitted changes stay.
    assert!(fx.root.join("notes").exists());
    assert_eq!(git(&fx.path("gate-mobile"), &["status", "--porcelain"]), "");

    drop(app);
    fx.live.kill9();
    fx.live.start();
    assert_eq!(story(&fx, id), story_now);
}

#[test]
fn a_move_to_an_existing_worktree_takes_only_its_own_pane() {
    let fx = Fixture::with_scripts(30_000, &[RESPOND; 4]);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let workspace = app.subscribe(Topic::Workspace {});
    created(&app.act(fx.create("other", false)));
    let (main, other) = (main_of(&fx), fx.worktree("other"));
    let a = session(&fx, &mut app);
    note_dir(&fx, &mut app, a);
    app.wait("its pane", |app| {
        layout(app, workspace, &main)
            .is_some_and(|l| l.find(&Binding::Agent { session: a }).is_some())
    });
    let l = layout(&app, workspace, &main).unwrap();
    let (window, pane) = l.find(&Binding::Agent { session: a }).unwrap();
    let b = match app.act(Action::Layout(L::Place {
        target: LayoutTarget {
            worktree: main.clone(),
            base_rev: Some(l.rev),
        },
        resource: PlaceResource::Agent {
            cwd: None,
            harness: Harness::Claude,
            ask_approvals: false,
        },
        at: Placement::Split {
            window,
            pane,
            axis: Axis::LeftRight,
            side: Side::After,
        },
    })) {
        ActResult::Done {
            created:
                Some(Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                }),
            ..
        } => session,
        other => panic!("{other:?}"),
    };
    let rev = match &app.store.get(workspace).unwrap().view {
        View::Workspace(w) => w.selection.as_ref().map(|s| s.rev),
        _ => None,
    };
    done(&app.act(Action::Layout(L::SelectWorktree {
        worktree: main.clone(),
        base_rev: rev,
    })));

    // `b` is in view, so moving `a` changes nothing of what is selected.
    let moved = app.act(to_path(a, &fx.path("other")));
    let ActResult::Done {
        created: Some(Created::Worktree { existing, .. }),
        ..
    } = moved
    else {
        panic!("{moved:?}");
    };
    assert!(existing);
    app.wait("the tab of its own", |app| {
        layout(app, workspace, &other).is_some_and(|l| {
            l.find(&Binding::Agent { session: a })
                .is_some_and(|(w, _)| {
                    (l.windows.iter()).any(|x| x.id == w && x.root.leaves().len() == 1)
                })
        })
    });
    assert_eq!(selected(&app, workspace), Some(main.clone()));
    let left = layout(&app, workspace, &main).unwrap();
    assert_eq!(in_view(&left), Some(b));
    assert!(left.find(&Binding::Agent { session: a }).is_none());
    let path = fx.path("other").to_str().unwrap().to_owned();
    assert_eq!(note_dir(&fx, &mut app, a), path);

    // Never sent anything, `b` has no run to stop, and is selected there.
    created(&app.act(to_path(b, &fx.path("other"))));
    app.wait("the selection to follow it", |app| {
        selected(app, workspace) == Some(other.clone())
            && layout(app, workspace, &other).is_some_and(|l| in_view(&l) == Some(b))
    });
    assert_eq!(cwd(&fx, b), path);

    // Back to the main checkout.
    created(&app.act(to_path(a, &fx.root)));
    assert_eq!(note_dir(&fx, &mut app, a), fx.root.to_str().unwrap());
    let moves: Vec<String> = (story(&fx, a).into_iter())
        .filter(|s| s.contains("->"))
        .collect();
    assert_eq!(moves, ["main -> other (0)", "other -> main (0)"]);
    assert_eq!(selected(&app, workspace), Some(other));
    app.wait("no operation", |app| {
        !(crate::worktrees::index_rows(app, index).iter())
            .any(|r| matches!(r, chasm_protocol::Row::WorktreeOp(_)))
    });
}

#[test]
fn a_create_that_fails_moves_nothing_and_is_tried_again_or_given_up() {
    let fx = Fixture::with_origin("", "topic");
    fs::write(fx.live.fake.path().join("script-0"), RESPOND).unwrap();
    fs::write(fx.live.fake.path().join("script-1"), RESPOND).unwrap();
    fx.touch("answer");
    fx.touch("refuse");
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = session(&fx, &mut app);
    let live = app.subscribe(Topic::Live { session: id });
    let root = note_dir(&fx, &mut app, id);
    set_draft(&mut app, id, "a draft");
    let fail = |app: &mut App| -> (ActionId, ActionId) {
        let op = chasm_client::new_action_id();
        failure(app.act_as(op, to_new(id, "origin/topic")));
        let row = op_row(app, index, op).expect("it waits for the user");
        assert!(matches!(row.state, WorktreeOpState::Failed { .. }));
        assert!(!row.moves.unwrap().moved);
        (op, row.attempt)
    };
    let (op, attempt) = fail(&mut app);
    assert_eq!(cwd(&fx, id), root);
    send(&mut app, id, "for the worktree");
    assert_eq!(fx.queued(id), ["for the worktree"]);
    done(&app.act(Action::DismissWorktreeOp { op, attempt }));
    app.wait("the operation to go", |app| {
        op_row(app, index, op).is_none()
    });
    app.wait("the prompt back in the message box", |app| {
        app.live(live)
            .is_some_and(|l| l.draft.text == "for the worktree\n\na draft")
    });
    assert_eq!(fx.queued(id), [] as [&str; 0]);
    assert!(!fx.path("topic").exists());
    // It goes on where it was, told nothing.
    assert_eq!(note_dir(&fx, &mut app, id), root);
    assert_eq!(told(&fx, id), [] as [&str; 0]);

    let (op, attempt) = fail(&mut app);
    fs::remove_file(fx.dir.join("refuse")).unwrap();
    let retried = app.act(Action::RetryWorktreeOp { op, attempt });
    let path = fx.path("topic").to_str().unwrap().to_owned();
    assert_eq!(created(&retried), (path.clone(), Some(id)));
    assert_eq!(note_dir(&fx, &mut app, id), path);
}

#[test]
fn cancelling_the_create_leaves_the_session_and_its_prompts_with_the_user() {
    let fx = Fixture::with_origin("", "topic");
    fs::write(fx.live.fake.path().join("script-0"), RESPOND).unwrap();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = session(&fx, &mut app);
    let live = app.subscribe(Topic::Live { session: id });
    let root = note_dir(&fx, &mut app, id);
    let op = chasm_client::new_action_id();
    app.client.act_with_id(op, to_new(id, "origin/topic"));
    app.wait("the fetch", |app| {
        op_row(app, index, op).is_some_and(|r| r.placed)
    });
    assert_eq!(cwd(&fx, id), root, "it stays until the files are there");
    assert_eq!(refused(app.act(to_new(id, "more"))), "it is moving already");
    send(&mut app, id, "later");
    let run = fx.run_of(id);
    done(&app.act(Action::StopWorktreeOp { op, attempt: op }));
    app.wait("the operation to go", |app| {
        op_row(app, index, op).is_none()
    });
    app.wait("the prompt back in the message box", |app| {
        app.live(live).is_some_and(|l| l.draft.text == "later")
    });
    assert_eq!(fx.run_of(id), run, "its agent wasn't stopped");
    assert_eq!(cwd(&fx, id), root);
    assert!(!fx.path("topic").exists());
    assert_eq!(git(&fx.root, &["branch", "--list", "topic"]), "");
    assert_eq!(note_dir(&fx, &mut app, id), root);
}

#[test]
fn a_failed_hook_holds_the_moved_session_until_continued() {
    let fx = Fixture::with_scripts(30_000, &[RESPOND; 2]);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = session(&fx, &mut app);
    note_dir(&fx, &mut app, id);
    let op = chasm_client::new_action_id();
    let failed = failure(app.act_as(op, to_new(id, "fail-hook")));
    assert_eq!(failed.stage, WorktreeStage::Hook);
    let path = fx.path("fail-hook").to_str().unwrap().to_owned();
    assert_eq!(cwd(&fx, id), path);
    let row = op_row(&app, index, op).unwrap();
    assert!(row.moves.is_some_and(|m| m.moved) && row.can_continue && !row.placed);
    let attempt = row.attempt;
    send(
        &mut app,
        id,
        &format!("run pwd -P >> {}/dirs", fx.dir.display()),
    );
    assert_eq!(fx.queued(id).len(), 1);
    // It has moved, so there is nothing to go back to.
    assert!(matches!(
        app.act(Action::DismissWorktreeOp { op, attempt }),
        ActResult::Rejected { .. }
    ));
    created(&app.act(Action::ContinueWorktreeOp { op, attempt }));
    wait_until("the prompt to run there", || {
        dirs(&fx).last() == Some(&path)
    });
}

#[test]
fn what_cannot_move_is_refused_with_its_reason() {
    let fx = Fixture::with_scripts(30_000, &[RESPOND; 2]);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = session(&fx, &mut app);
    note_dir(&fx, &mut app, id);
    git(&fx.root, &["branch", "taken"]);
    assert_eq!(
        refused(app.act(to_new(id, "taken"))),
        "there is a branch taken already"
    );
    assert_eq!(
        refused(app.act(to_path(id, &fx.root))),
        "it is in that worktree already"
    );
    assert!(refused(app.act(to_path(id, &fx.dir))).starts_with("the project has no worktree at"));
    let with = |with_changes, go_on| Action::MoveSession {
        session: id,
        to: MoveTarget::NewBranch {
            name: "new".into(),
            base: None,
        },
        with_changes,
        go_on,
    };
    assert_eq!(
        refused(app.act(with(true, false))),
        "uncommitted changes can't come along yet"
    );
    assert_eq!(
        refused(app.act(with(false, true))),
        "it has no running turn to go on from"
    );
    send(&mut app, id, "work");
    app.wait_turn(&fx.live, index, id);
    assert_eq!(
        refused(app.act(to_new(id, "new"))),
        "a turn is running; move it once that ends"
    );
    assert!(options(&mut app, id).waits);
    (fx.live.env.db())
        .execute(
            "UPDATE sessions SET harness = 'pi' WHERE session_id = ?1",
            [id.to_string()],
        )
        .unwrap();
    let pi = "Pi can't continue in another directory";
    assert_eq!(options(&mut app, id).blocked.as_deref(), Some(pi));
    assert_eq!(refused(app.act(to_new(id, "new"))), pi);
    assert!(!fx.path("new").exists());
    assert_eq!(git(&fx.root, &["branch", "--list", "new"]), "");
}

#[test]
fn a_restart_before_the_move_leaves_the_session_and_after_it_the_setup() {
    let mut fx = Fixture::with_origin("", "topic");
    for n in 0..3 {
        fs::write(fx.live.fake.path().join(format!("script-{n}")), RESPOND).unwrap();
    }
    let (id, op, root) = {
        let mut app = App::new(&fx.live);
        let index = app.subscribe(Topic::Index {});
        let id = session(&fx, &mut app);
        let root = note_dir(&fx, &mut app, id);
        let op = chasm_client::new_action_id();
        app.client.act_with_id(op, to_new(id, "origin/topic"));
        app.wait("the fetch", |app| {
            op_row(app, index, op).is_some_and(|r| r.placed)
        });
        send(
            &mut app,
            id,
            &format!("run pwd -P >> {}/dirs", fx.dir.display()),
        );
        (id, op, root)
    };
    fx.live.kill9();
    // Once more right after the session has moved.
    fx.live.vars.push(("CHASM_TEST_KILL_AT", "session-moved"));
    fx.live.start();
    fx.touch("answer");
    let interrupted = |app: &mut App, index: TopicHandle| {
        app.wait("the interrupted row", |app| {
            op_row(app, index, op).is_some_and(|r| r.state == WorktreeOpState::Interrupted {})
        });
        op_row(app, index, op).unwrap()
    };
    {
        let mut app = App::new(&fx.live);
        let index = app.subscribe(Topic::Index {});
        let row = interrupted(&mut app, index);
        assert!(!row.moves.unwrap().moved);
        assert_eq!(cwd(&fx, id), root);
        assert_eq!(fx.queued(id).len(), 1);
        app.client.act(Action::RetryWorktreeOp {
            op,
            attempt: row.attempt,
        });
        fx.live.wait_exit();
    }
    fx.live.vars.retain(|(k, _)| *k != "CHASM_TEST_KILL_AT");
    fx.live.start();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let row = interrupted(&mut app, index);
    assert!(row.moves.unwrap().moved && !row.placed);
    let path = fx.path("topic").to_str().unwrap().to_owned();
    assert_eq!(cwd(&fx, id), path);
    assert_eq!(fx.queued(id).len(), 1);
    created(&app.act(Action::RetryWorktreeOp {
        op,
        attempt: row.attempt,
    }));
    wait_until("the prompt to run there", || {
        dirs(&fx).last() == Some(&path)
    });
    idle(&fx, id);
    let prompt = format!("run pwd -P >> {}/dirs", fx.dir.display());
    assert_eq!(
        story(&fx, id),
        [prompt.as_str(), "main -> topic (0)", prompt.as_str()]
    );
}

#[test]
fn a_side_chat_follows_its_chat() {
    let fx = Fixture::with_scripts(30_000, &[RESPOND; 5]);
    let mut app = App::new(&fx.live);
    let workspace = app.subscribe(Topic::Workspace {});
    created(&app.act(fx.create("other", false)));
    let id = session(&fx, &mut app);
    note_dir(&fx, &mut app, id);
    let side = match app.act(Action::StartSideChat {
        session: id,
        question: "done".into(),
    }) {
        ActResult::Done {
            created:
                Some(Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                }),
            ..
        } => session,
        other => panic!("{other:?}"),
    };
    idle(&fx, side);
    assert_eq!(
        refused(app.act(to_path(side, &fx.path("other")))),
        "a side chat moves with its chat"
    );
    created(&app.act(to_path(id, &fx.path("other"))));
    let path = fx.path("other").to_str().unwrap().to_owned();
    assert_eq!((cwd(&fx, id), cwd(&fx, side)), (path.clone(), path.clone()));
    app.wait("both in one tab", |app| {
        layout(app, workspace, &fx.worktree("other")).is_some_and(|l| {
            let at = |session| l.find(&Binding::Agent { session }).map(|(w, _)| w);
            at(id).is_some() && at(id) == at(side)
        })
    });
    assert_eq!(note_dir(&fx, &mut app, side), path);
}

#[test]
fn the_history_shows_a_move_where_it_happened() {
    let fx = Fixture::with_scripts(30_000, &[RESPOND; 2]);
    let mut app = App::new(&fx.live);
    created(&app.act(fx.create("other", false)));
    let id = session(&fx, &mut app);
    send(&mut app, id, "done before");
    idle(&fx, id);
    created(&app.act(to_path(id, &fx.path("other"))));
    send(&mut app, id, "done after");
    let native = fx
        .live
        .live_state(&id.to_string())
        .provider_session
        .unwrap();
    let page = |app: &mut App, before, limit| match app.fetch(FetchReq::HistoryMessages {
        harness: Harness::Claude,
        native_id: native.clone(),
        before,
        limit,
    }) {
        Ok(FetchBody::HistoryMessages { messages, .. }) => messages,
        _ => Vec::new(),
    };
    let said = |m: &chasm_protocol::HistoryMessage| match &m.notice {
        Some(Notice::Moved { from, to, .. }) => format!("{from} -> {to}"),
        _ if m.user => m.text.lines().last().unwrap_or_default().to_owned(),
        _ => "reply".to_owned(),
    };
    let mut all = Vec::new();
    wait_until("both turns in the history", || {
        all = page(&mut app, None, 100);
        all.iter().filter(|m| m.user).count() == 2
    });
    let shown: Vec<String> = all.iter().map(said).collect();
    let at = |what: &str| shown.iter().position(|s| s.contains(what));
    assert!(
        at("done before") < at("main -> other") && at("main -> other") < at("done after"),
        "{shown:?}"
    );
    // Pages of one message each show it once.
    let mut paged = Vec::new();
    let mut before = None;
    loop {
        let messages = page(&mut app, before, 1);
        let Some(first) = messages.first() else { break };
        before = Some(first.id);
        paged.splice(0..0, messages.iter().map(said));
    }
    assert_eq!(paged, shown);
}
