//! Worktree operations end to end: a real chasmd creating, removing and
//! restoring worktrees of a disposable repository whose `.workmux.yaml`
//! runs its hooks through a recording `hook_shell`.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::{TopicHandle, View};
use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_daemon::worktree::TIMEOUT_ENV;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, ClientKind, Created, FetchBody, FetchReq, ProjectId, Rejection,
    RemovedBranch, Row, Topic, WorktreeFailure, WorktreeOpKind, WorktreeOpRow, WorktreeOpState,
    WorktreeRef, WorktreeStage,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

/// Logs each call, then runs the command with sh.
const RECORDER: &str = r#"#!/bin/sh
printf '%s|%s|%s|%s|%s\n' "$(printf '%s\n' "$2" | head -n 1)" "$(pwd -P)" "$WM_HANDLE" "$WM_WORKTREE_PATH" "$WM_PROJECT_ROOT" >> "$(dirname "$0")/calls"
exec sh -c "$2"
"#;

/// Hooks by the branch's prefix: `fail-` fails unless `ok` is in the
/// project, `gate-` waits for `release` beside it, `slow-` outlasts any
/// timeout; every branch gets the first hook. Removing a `hold-` one
/// waits for `release` in its second `pre_remove` hook.
const HOOKS: &str = r#"post_create:
  - echo "hello from $WM_HANDLE"
  - |
    case "$WM_HANDLE" in
      fail-*) test -e "$WM_PROJECT_ROOT/ok" || { echo installing; exit 3; } ;;
      gate-*)
        echo $$ > "$WM_PROJECT_ROOT/../hook.pid"
        echo waiting
        while [ ! -e "$WM_PROJECT_ROOT/../release" ]; do sleep 0.05; done ;;
      slow-*) echo started; sleep 60 ;;
    esac
pre_remove:
  - echo "removing $WM_HANDLE"
  - |
    case "$WM_HANDLE" in
      hold-*)
        echo $$ > "$WM_PROJECT_ROOT/../remove.pid"
        while [ ! -e "$WM_PROJECT_ROOT/../release" ]; do sleep 0.05; done ;;
    esac
"#;

struct Fixture {
    live: Live,
    /// Holds the repository, its worktrees and the recorder.
    dir: PathBuf,
    root: PathBuf,
    project: ProjectId,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn new(timeout_ms: u64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let recorder = dir.join("recorder");
        fs::write(&recorder, RECORDER).unwrap();
        fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755)).unwrap();
        let root = dir.join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        fs::write(
            root.join(".workmux.yaml"),
            format!("hook_shell: ['{}', -c]\n{HOOKS}", recorder.display()),
        )
        .unwrap();
        fs::write(root.join("README"), "hello\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "init"]);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let live = Live::with_vars(&[], &[(TIMEOUT_ENV, leak(timeout_ms.to_string()))]);
        let project = match live.ctl(Ctl::ProjectAdd { path: root.clone() }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            live,
            dir,
            root,
            project,
            _tmp: tmp,
        }
    }

    fn create(&self, name: &str, agent: bool) -> Action {
        Action::CreateWorktree {
            project: self.project.clone(),
            name: name.into(),
            base: None,
            prompt: agent.then(|| "go".to_owned()),
            agent,
        }
    }

    fn path(&self, handle: &str) -> PathBuf {
        self.dir.join("repo__worktrees").join(handle)
    }

    fn worktree(&self, handle: &str) -> WorktreeRef {
        WorktreeRef {
            project: self.project.clone(),
            path: self.path(handle).to_string_lossy().into_owned(),
        }
    }

    /// Each hook call: command, cwd, handle, worktree path, project root.
    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.split('|').map(str::to_owned).collect())
            .collect()
    }

    fn sessions(&self) -> i64 {
        self.live
            .env
            .db()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap()
    }
}

impl Drop for Fixture {
    /// A gated hook orphaned by a failed test finishes.
    fn drop(&mut self) {
        let _ = fs::write(self.dir.join("release"), "");
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn failure(result: ActResult) -> WorktreeFailure {
    match result {
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(failure),
        } => failure,
        other => panic!("not a worktree failure: {other:?}"),
    }
}

fn created(result: &ActResult) -> (String, Option<SessionId>) {
    match result {
        ActResult::Done {
            created: Some(Created::Worktree { path, session }),
            ..
        } => (path.clone(), *session),
        other => panic!("not a created worktree: {other:?}"),
    }
}

fn done(result: &ActResult) {
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

/// The index's rows; none before its snapshot.
fn index_rows(app: &App, index: TopicHandle) -> Vec<Row> {
    match app.store.get(index).map(|t| &t.view) {
        Some(View::Index(rows)) => rows.values().cloned().collect(),
        _ => Vec::new(),
    }
}

fn op_row(app: &App, index: TopicHandle, id: ActionId) -> Option<WorktreeOpRow> {
    index_rows(app, index).into_iter().find_map(|r| match r {
        Row::WorktreeOp(o) if o.id == id => Some(*o),
        _ => None,
    })
}

fn indexed(app: &App, index: TopicHandle, path: &str) -> bool {
    index_rows(app, index)
        .iter()
        .any(|r| matches!(r, Row::Worktree(w) if w.path == path))
}

fn inspect(app: &mut App, worktree: WorktreeRef) -> chasm_protocol::WorktreeInspection {
    match app.fetch(FetchReq::InspectWorktree { worktree }) {
        Ok(FetchBody::InspectWorktree { inspection }) => *inspection,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_new_worktree_runs_its_hooks_and_is_indexed_with_its_session() {
    let fx = Fixture::new(30_000);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = chasm_client::new_action_id();
    let result = app.act_as(id, fx.create("feat/One", true));
    let (path, session) = created(&result);
    let wt = fx.path("feat-one");
    assert_eq!(Path::new(&path), wt);
    let session = session.expect("a session was asked for");
    assert!(indexed(&app, index, &path), "the worktree is indexed");
    let summary = app.summary(index, session).expect("the session is indexed");
    assert_eq!(summary.project, Some(fx.project.clone()));
    assert_eq!(op_row(&app, index, id), None, "a finished operation goes");

    let calls = fx.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    let wt_s = wt.to_string_lossy();
    assert_eq!(
        calls[0][1..],
        [
            wt_s.to_string(),
            "feat-one".into(),
            wt_s.to_string(),
            fx.root.to_string_lossy().into()
        ]
    );
    assert_eq!(git(&wt, &["branch", "--show-current"]), "feat/One");

    // The same action again returns the stored result without running
    // anything again.
    assert_eq!(app.act_as(id, fx.create("feat/One", true)), result);
    assert_eq!(fx.calls().len(), 2);
    assert_eq!(fx.sessions(), 1);
}

#[test]
fn a_failing_hook_keeps_the_worktree_for_retry_continue_and_dismiss() {
    let fx = Fixture::new(30_000);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = chasm_client::new_action_id();
    let failed = failure(app.act_as(id, fx.create("fail-a", true)));
    assert_eq!(failed.stage, WorktreeStage::Hook);
    assert_eq!(failed.exit_code, Some(3));
    assert!(failed.output.contains("hello from fail-a"), "{failed:?}");
    assert!(failed.output.contains("installing"), "{failed:?}");
    assert!(
        fx.path("fail-a").join("README").exists(),
        "the worktree stays"
    );
    assert_eq!(fx.sessions(), 0, "the session waits for the worktree");
    let row = op_row(&app, index, id).expect("the failed operation stays");
    assert_eq!(row.kind, WorktreeOpKind::Create);
    assert_eq!(row.step, 2);
    assert_eq!(row.steps.len(), 3, "{:?}", row.steps);
    assert!(
        matches!(row.state, WorktreeOpState::Failed { .. }),
        "{row:?}"
    );

    // Retry runs the failed hook alone; it fails again, then passes.
    let again = failure(app.act(Action::RetryWorktreeOp { op: id }));
    assert_eq!(again.stage, WorktreeStage::Hook);
    fs::write(fx.root.join("ok"), "").unwrap();
    let retried = app.act(Action::RetryWorktreeOp { op: id });
    let (path, session) = created(&retried);
    assert_eq!(Path::new(&path), fx.path("fail-a"));
    assert!(session.is_some(), "the session is started with its prompt");
    assert_eq!(op_row(&app, index, id), None);
    let hellos = fx
        .calls()
        .iter()
        .filter(|c| c[0].starts_with("echo"))
        .count();
    assert_eq!(hellos, 1, "the first hook ran once");
    // The original action's receipt is still its failure.
    assert_eq!(failure(app.act_as(id, fx.create("fail-a", true))), failed);
    fs::remove_file(fx.root.join("ok")).unwrap();

    // Continue skips the failed hook.
    let id = chasm_client::new_action_id();
    failure(app.act_as(id, fx.create("fail-b", false)));
    let continued = app.act(Action::ContinueWorktreeOp { op: id });
    assert_eq!(
        created(&continued),
        (fx.path("fail-b").to_string_lossy().into(), None)
    );

    // Dismiss forgets it and keeps the worktree.
    let id = chasm_client::new_action_id();
    failure(app.act_as(id, fx.create("fail-c", false)));
    done(&app.act(Action::DismissWorktreeOp { op: id }));
    assert_eq!(op_row(&app, index, id), None);
    assert!(fx.path("fail-c").exists());
    assert_eq!(
        app.act(Action::RetryWorktreeOp { op: id }),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
}

#[test]
fn a_hook_is_stopped_at_the_timeout_and_by_stop() {
    let fx = Fixture::new(500);
    let mut app = App::new(&fx.live);
    let started = Instant::now();
    let timed_out = failure(app.act(fx.create("slow-one", false)));
    assert_eq!(timed_out.stage, WorktreeStage::Timeout);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn stop_ends_the_running_hook() {
    let fx = Fixture::new(60_000);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = chasm_client::new_action_id();
    app.client.act_with_id(id, fx.create("slow-two", false));
    // The hook's output arrives while it runs.
    app.wait("the hook's output", |app| {
        op_row(app, index, id).is_some_and(|row| row.log.iter().any(|l| l == "started"))
    });
    let mut ctl = App::with_kind(&fx.live, ClientKind::Ctl);
    done(&ctl.act(Action::StopWorktreeOp { op: id }));
    let stopped = failure(app.ack(id));
    assert_eq!(stopped.stage, WorktreeStage::Stopped);
    assert_eq!(
        ctl.act(Action::StopWorktreeOp { op: id }),
        ActResult::Rejected {
            reason: Rejection::AlreadyResolved {}
        }
    );
}

#[test]
fn a_repeated_action_id_joins_the_running_operation() {
    let fx = Fixture::new(30_000);
    let action = fx.create("gate-a", true);
    let id = chasm_client::new_action_id();
    let mut first = App::new(&fx.live);
    first.client.act_with_id(id, action.clone());
    wait_until("the hook to start", || fx.dir.join("hook.pid").exists());

    // The connection's later actions don't wait for it.
    let ui = first.act(Action::SetUiState {
        ui_state: "{}".into(),
    });
    done(&ui);

    let mut second = App::with_kind(&fx.live, ClientKind::Ctl);
    second.client.act_with_id(id, action.clone());
    let mut third = App::with_kind(&fx.live, ClientKind::Ctl);
    assert_eq!(
        third.act_as(id, fx.create("gate-b", true)),
        ActResult::Rejected {
            reason: Rejection::PayloadMismatch {}
        }
    );
    assert_eq!(
        third.act_as(
            id,
            Action::SetUiState {
                ui_state: "{}".into()
            }
        ),
        ActResult::Rejected {
            reason: Rejection::PayloadMismatch {}
        }
    );
    assert_eq!(
        third.act(Action::RetryWorktreeOp { op: id }),
        ActResult::Rejected {
            reason: Rejection::WorktreeBusy {}
        }
    );

    fs::write(fx.dir.join("release"), "").unwrap();
    let result = first.ack(id);
    assert_eq!(second.ack(id), result);
    assert!(created(&result).1.is_some());
    assert_eq!(third.act_as(id, action), result);
    assert_eq!(fx.calls().len(), 2);
}

/// Whether `pid` names a live process.
fn alive(pid: i32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_restart_mid_hook_stops_the_hook_and_interrupts_the_operation() {
    let mut fx = Fixture::new(30_000);
    let action = fx.create("gate-r", true);
    let id = chasm_client::new_action_id();
    {
        let app = App::new(&fx.live);
        app.client.act_with_id(id, action.clone());
        wait_until("the hook to start", || fx.dir.join("hook.pid").exists());
    }
    let pid: i32 = fs::read_to_string(fx.dir.join("hook.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(pid));
    fx.live.kill9();
    fx.live.start();

    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let interrupted = failure(app.act_as(id, action.clone()));
    assert_eq!(interrupted.stage, WorktreeStage::Interrupted);
    assert!(interrupted.message.contains("step 3"), "{interrupted:?}");
    wait_until("the orphaned hook to stop", || !alive(pid));
    app.wait("the interrupted row", |app| {
        op_row(app, index, id).is_some_and(|r| r.state == WorktreeOpState::Interrupted {})
    });
    assert_eq!(fx.sessions(), 0);

    // Retry runs the interrupted hook again and starts the session.
    fs::write(fx.dir.join("release"), "").unwrap();
    let retried = app.act(Action::RetryWorktreeOp { op: id });
    assert!(created(&retried).1.is_some());
    assert_eq!(fx.sessions(), 1);
    assert_eq!(failure(app.act_as(id, action)), interrupted);
}

#[test]
fn a_restart_mid_removal_forgets_it_so_it_is_inspected_again() {
    let mut fx = Fixture::new(30_000);
    let worktree = fx.worktree("hold-r");
    let id = chasm_client::new_action_id();
    let action = {
        let mut app = App::new(&fx.live);
        created(&app.act(fx.create("hold-r", false)));
        let shown = inspect(&mut app, worktree.clone());
        let action = Action::RemoveWorktree {
            worktree: worktree.clone(),
            token: shown.token,
            delete_branch: false,
        };
        app.client.act_with_id(id, action.clone());
        wait_until("the pre_remove hook to start", || {
            fx.dir.join("remove.pid").exists()
        });
        action
    };
    let pid: i32 = fs::read_to_string(fx.dir.join("remove.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    fx.live.kill9();
    fx.live.start();

    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let wt = fx.path("hold-r");
    app.wait("the worktree indexed", |app| {
        indexed(app, index, &wt.to_string_lossy())
    });
    let interrupted = failure(app.act_as(id, action));
    assert_eq!(interrupted.stage, WorktreeStage::Interrupted);
    wait_until("the orphaned hook to stop", || !alive(pid));
    assert_eq!(op_row(&app, index, id), None, "nothing to retry");
    assert!(wt.exists());

    // Removing it again starts from a new inspection.
    fs::write(fx.dir.join("release"), "").unwrap();
    let shown = inspect(&mut app, worktree.clone());
    let removed = app.act(Action::RemoveWorktree {
        worktree,
        token: shown.token,
        delete_branch: false,
    });
    assert!(
        matches!(
            removed,
            ActResult::Done {
                created: Some(Created::Removed { .. }),
                ..
            }
        ),
        "{removed:?}"
    );
    assert!(!wt.exists());
}

#[test]
fn removal_checks_the_inspection_snapshots_and_restores() {
    let fx = Fixture::new(30_000);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    created(&app.act(fx.create("topic", false)));
    let wt = fx.path("topic");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    fs::write(wt.join("README"), "edited\n").unwrap();
    fs::write(wt.join("notes.md"), "draft\n").unwrap();

    let shown = inspect(&mut app, fx.worktree("topic"));
    assert_eq!(shown.changed, ["README"]);
    assert_eq!(shown.untracked, ["notes.md"]);
    assert_eq!(shown.unpushed_count, 2, "no remote has either commit");
    assert_eq!(shown.branch.as_deref(), Some("topic"));

    // A file written after the inspection stops the removal.
    fs::write(wt.join("late.txt"), "late\n").unwrap();
    let remove = |token: String| Action::RemoveWorktree {
        worktree: fx.worktree("topic"),
        token,
        delete_branch: true,
    };
    match app.act(remove(shown.token.clone())) {
        ActResult::Rejected {
            reason: Rejection::WorktreeChanged { changes, snapshot },
        } => {
            assert_eq!(changes, ["files changed"]);
            assert_eq!(snapshot, None);
        }
        other => panic!("{other:?}"),
    }
    assert!(wt.join("late.txt").exists());

    let shown = inspect(&mut app, fx.worktree("topic"));
    let id = chasm_client::new_action_id();
    let removed = app.act_as(id, remove(shown.token));
    let ActResult::Done {
        created:
            Some(Created::Removed {
                snapshot,
                branch,
                config_error: None,
            }),
        ..
    } = removed
    else {
        panic!("{removed:?}");
    };
    assert!(
        snapshot.starts_with("refs/chasm/removed/topic-"),
        "{snapshot}"
    );
    assert_eq!(
        branch,
        RemovedBranch::Deleted {
            name: "topic".into()
        }
    );
    assert!(!wt.exists());
    assert!(!indexed(&app, index, &wt.to_string_lossy()));
    assert_eq!(op_row(&app, index, id), None);
    assert!(
        fx.calls()
            .iter()
            .any(|c| c[0] == "echo \"removing $WM_HANDLE\""),
        "{:?}",
        fx.calls()
    );

    let listed = match app.fetch(FetchReq::RemovedWorktrees {
        project: fx.project.clone(),
    }) {
        Ok(FetchBody::RemovedWorktrees { snapshots }) => snapshots,
        other => panic!("{other:?}"),
    };
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].snapshot, snapshot);
    assert_eq!(listed[0].branch.as_deref(), Some("topic"));

    let restored = app.act(Action::RestoreWorktree {
        project: fx.project.clone(),
        snapshot: snapshot.trim_start_matches("refs/chasm/removed/").into(),
    });
    let (path, _) = created(&restored);
    let back = Path::new(&path);
    assert_eq!(back, wt, "the branch name was free again");
    assert_eq!(fs::read_to_string(back.join("README")).unwrap(), "edited\n");
    assert_eq!(fs::read_to_string(back.join("late.txt")).unwrap(), "late\n");
    assert_eq!(git(back, &["log", "-1", "--format=%s"]), "unpushed");
}
