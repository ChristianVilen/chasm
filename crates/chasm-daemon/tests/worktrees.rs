//! `CreateWorktree` end to end: a real chasmd running a stub workmux in a
//! disposable git repository.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::View;
use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_daemon::worktree::{WORKMUX_BIN_ENV, WORKMUX_TIMEOUT_ENV};
use chasm_model::SessionId;
use chasm_protocol::{
    ActResult, Action, ClientKind, Created, ProjectId, Rejection, Row, Topic, WorktreeFailure,
    WorktreeStage,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

/// What the stub does depends on the branch's prefix: `fail-` fails a
/// hook, `slow-` outlasts any timeout, `gate-` waits for `release`; any
/// other branch is created as workmux would.
const STUB: &str = r#"#!/bin/sh
for arg; do branch="$arg"; done
echo "$branch" >> "$DIR/calls"
case "$branch" in
  fail-*)
    echo "installing deps" >&2
    echo "Error: Lifecycle hook command failed with exit code 3 using 'sh': npm i" >&2
    exit 1 ;;
  slow-*) exec sleep 60 ;;
  gate-*)
    touch "$DIR/entered"
    while [ ! -e "$DIR/release" ]; do sleep 0.05; done ;;
esac
wt="$DIR/wt-$branch"
git worktree add -q -b "$branch" "$wt" >&2 || exit 1
echo "hook ran in $wt" >&2
printf '{"schema_version":1,"handle":"%s","branch":"%s","worktree_path":"%s","working_directory":"%s","base_branch":null,"post_create_hooks_run":1}\n' \
  "$branch" "$branch" "$wt" "$wt"
"#;

struct Fixture {
    live: Live,
    /// The stub's directory: its call log, gate files and worktrees.
    dir: PathBuf,
    project: ProjectId,
    _repo: tempfile::TempDir,
}

impl Fixture {
    fn new(timeout_ms: u64) -> Self {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(
            &root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let dir = fs::canonicalize(repo.path()).unwrap().join("stub");
        fs::create_dir(&dir).unwrap();
        let stub = dir.join("workmux");
        fs::write(
            &stub,
            STUB.replacen(
                "#!/bin/sh\n",
                &format!("#!/bin/sh\nDIR='{}'\n", dir.display()),
                1,
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let live = Live::with_vars(
            &[],
            &[
                (WORKMUX_BIN_ENV, leak(stub.display().to_string())),
                (WORKMUX_TIMEOUT_ENV, leak(timeout_ms.to_string())),
            ],
        );
        let project = match live.ctl(Ctl::ProjectAdd { path: root }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            live,
            dir,
            project,
            _repo: repo,
        }
    }

    fn action(&self, name: &str, agent: bool) -> Action {
        Action::CreateWorktree {
            project: self.project.clone(),
            name: name.into(),
            base: None,
            prompt: None,
            agent,
        }
    }

    /// How many times workmux ran.
    fn calls(&self) -> usize {
        fs::read_to_string(self.dir.join("calls")).map_or(0, |s| s.lines().count())
    }
}

impl Drop for Fixture {
    /// A gated stub orphaned by a failed test finishes.
    fn drop(&mut self) {
        let _ = fs::write(self.dir.join("release"), "");
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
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

/// Whether the app's index holds a worktree at `path`.
fn indexed(app: &App, index: chasm_client::TopicHandle, path: &str) -> bool {
    let View::Index(rows) = &app.store.get(index).unwrap().view else {
        panic!("not an index");
    };
    rows.values()
        .any(|r| matches!(r, Row::Worktree(w) if w.path == path))
}

#[test]
fn a_new_worktree_and_its_session_are_indexed_before_the_ack() {
    let fx = Fixture::new(30_000);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let id = chasm_client::new_action_id();
    let result = app.act_as(id, fx.action("feat", true));
    let (path, session) = created(&result);
    assert_eq!(Path::new(&path), fx.dir.join("wt-feat"));
    let session = session.expect("a session was asked for");

    assert!(indexed(&app, index, &path), "the worktree is indexed");
    let summary = app.summary(index, session).expect("the session is indexed");
    assert_eq!(summary.project, Some(fx.project.clone()));

    // The same action again returns the stored result without running
    // workmux again.
    assert_eq!(app.act_as(id, fx.action("feat", true)), result);
    assert_eq!(fx.calls(), 1);
    let cwd: String = fx
        .live
        .env
        .db()
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cwd, path);
}

#[test]
fn a_failing_hook_returns_its_log() {
    let fx = Fixture::new(30_000);
    let mut app = App::new(&fx.live);
    let failure = failure(app.act(fx.action("fail-hook", true)));
    assert_eq!(failure.stage, WorktreeStage::Hook);
    assert_eq!(failure.exit_code, Some(1));
    assert!(failure.output.contains("installing deps"), "{failure:?}");
    assert!(failure.output.contains("Lifecycle hook"), "{failure:?}");
    let sessions: i64 = fx
        .live
        .env
        .db()
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sessions, 0, "no session without a worktree");
}

#[test]
fn workmux_is_stopped_at_the_timeout() {
    let fx = Fixture::new(500);
    let mut app = App::new(&fx.live);
    let started = std::time::Instant::now();
    let failure = failure(app.act(fx.action("slow-one", false)));
    assert_eq!(failure.stage, WorktreeStage::Timeout);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn a_repeated_action_id_joins_the_running_operation() {
    let fx = Fixture::new(30_000);
    let action = fx.action("gate-a", true);
    let id = chasm_client::new_action_id();
    let mut first = App::new(&fx.live);
    first.client.act_with_id(id, action.clone());
    wait_until("workmux to start", || fx.dir.join("entered").exists());

    // The connection's later actions don't wait for it.
    let ui = first.act(Action::SetUiState {
        ui_state: "{}".into(),
    });
    assert!(matches!(ui, ActResult::Done { .. }), "{ui:?}");

    let mut second = App::with_kind(&fx.live, ClientKind::Ctl);
    second.client.act_with_id(id, action.clone());
    // Another payload under the ID, or another action, is refused.
    let mut third = App::with_kind(&fx.live, ClientKind::Ctl);
    assert_eq!(
        third.act_as(id, fx.action("gate-b", true)),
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

    fs::write(fx.dir.join("release"), "").unwrap();
    let result = first.ack(id);
    assert_eq!(second.ack(id), result);
    assert!(created(&result).1.is_some());
    assert_eq!(third.act_as(id, action), result);
    assert_eq!(fx.calls(), 1);
}

#[test]
fn a_create_interrupted_by_a_restart_is_concluded_not_rerun() {
    let mut fx = Fixture::new(30_000);
    let action = fx.action("gate-r", true);
    let id = chasm_client::new_action_id();
    {
        let app = App::new(&fx.live);
        app.client.act_with_id(id, action.clone());
        wait_until("workmux to start", || fx.dir.join("entered").exists());
    }
    fx.live.kill9();
    fx.live.start();

    let mut app = App::new(&fx.live);
    let interrupted = failure(app.act_as(id, action.clone()));
    assert_eq!(interrupted.stage, WorktreeStage::Create);
    assert!(
        interrupted.message.contains("chasmd stopped"),
        "{interrupted:?}"
    );
    assert!(
        interrupted.message.contains("no worktree"),
        "{interrupted:?}"
    );
    assert_eq!(fx.calls(), 1);
    // The orphaned stub finishes; a retry still reads the stored result.
    fs::write(fx.dir.join("release"), "").unwrap();
    wait_until("the orphan to create its worktree", || {
        fx.dir.join("wt-gate-r").exists()
    });
    assert_eq!(failure(app.act_as(id, action)), interrupted);
    assert_eq!(fx.calls(), 1);
}
