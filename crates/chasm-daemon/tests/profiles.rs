//! Profiles end to end: which profile a real chasmd gives a project and its
//! sessions and shells, and moving a project between profiles.

#![allow(clippy::disallowed_methods)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_daemon::ownership::Placed;
use chasm_protocol::{ActResult, Action, ClientKind, Created, ProjectId, WorktreeRef};
use chasm_run::session_dir::{self, INTENT, Intent};
use support::app::App;
use support::live::Live;

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;

fn script() -> String {
    format!(
        ">>> {INIT}\n{}\n",
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#
    )
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Profiles `work`, its root `base/work`, and `personal`, its root
/// `base/code`, each with its own Claude directory under `base`.
fn config(base: &Path) -> String {
    for id in ["work", "personal"] {
        fs::create_dir_all(base.join(format!(".claude-{id}"))).unwrap();
    }
    format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  \
         work:\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n  \
         personal:\n    default: true\n    roots: ['{b}/code']\n    claude_dir: '{b}/.claude-personal'\n",
        b = base.display()
    )
}

fn session_profile(live: &Live, session: &str) -> String {
    live.env
        .db()
        .query_row(
            "SELECT profile_id FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .unwrap()
}

fn new_session(live: &Live, cwd: PathBuf) -> String {
    match live.ctl(Ctl::SessionNew {
        cwd,
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted { session_id, .. } => session_id,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// A project in `work`'s roots whose linked worktree is in `personal`'s
/// is `work`'s, sessions and shells in either included. It moves to
/// `personal` once its shell is closed; its sessions stay `work`'s, and
/// new ones are `personal`'s.
#[test]
fn a_project_owns_its_worktrees_and_moves_with_its_sessions_left_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let root = base.join("work/app");
    fs::create_dir_all(&root).unwrap();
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
            "x",
        ],
    );
    let worktree = base.join("code/app-wt");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wt",
            worktree.to_str().unwrap(),
        ],
    );
    let live = Live::with_config(&[&script(), &script()], &[], &config(&base));
    let project = match live.ctl(Ctl::ProjectAdd { path: root.clone() }) {
        Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
        other => panic!("{other:?}"),
    };
    let Response::Profiles(report) = live.ctl(Ctl::Profiles) else {
        panic!("no report");
    };
    assert_eq!(
        report.projects,
        [(root.to_string_lossy().into_owned(), Some("work".to_owned()))]
    );

    let before = new_session(&live, worktree.clone());
    assert_eq!(session_profile(&live, &before), "work");
    let mut app = App::with_kind(&live, ClientKind::Ctl);
    let shell = match app.act(Action::CreateShell {
        worktree: WorktreeRef {
            project: project.clone(),
            path: worktree.to_str().unwrap().into(),
        },
    }) {
        ActResult::Done {
            created: Some(Created::Terminal { terminal }),
            ..
        } => terminal,
        other => panic!("{other:?}"),
    };
    let dir = live.dir(&shell.to_string(), "1");
    support::wait_until("the shell's intent", || dir.join(INTENT).exists());
    let intent: Intent = session_dir::read_json(&dir, INTENT).unwrap().unwrap();
    assert_eq!(intent.env["CHASM_PROFILE"], "work");

    let moving = Ctl::ProfileMove {
        path: worktree.clone(),
        profile: "personal".into(),
    };
    match live.ctl(moving.clone()) {
        Response::Error(e) => assert!(e.contains("shell"), "{e}"),
        other => panic!("{other:?}"),
    }
    app.act(Action::CloseTerminal { terminal: shell });
    match live.ctl(moving) {
        Response::ProfileMoved(moved) => {
            assert_eq!(
                (moved.from.as_deref(), moved.to.as_str()),
                (Some("work"), "personal")
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(session_profile(&live, &before), "work");
    let after = new_session(&live, root.clone());
    assert_eq!(session_profile(&live, &after), "personal");
}

/// A place outside every root takes the profile chosen for it; a place a
/// root holds, or a project with a profile, can't be chosen for.
#[test]
fn a_place_outside_the_roots_is_chosen_for() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let scratch = base.join("scratch");
    fs::create_dir_all(scratch.join("deep")).unwrap();
    fs::create_dir_all(base.join("code")).unwrap();
    let live = Live::with_config(&[&script()], &[], &config(&base));
    match live.ctl(Ctl::SessionNew {
        cwd: scratch.join("deep"),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::Error(e) => assert!(e.contains("chasm ctl profile place"), "{e}"),
        other => panic!("{other:?}"),
    }
    let place = |path: PathBuf, profile: &str| {
        live.ctl(Ctl::ProfilePlace {
            path,
            profile: profile.into(),
        })
    };
    assert_eq!(
        place(scratch.clone(), "work"),
        Response::ProfilePlaced(Placed::Place {
            path: scratch.to_string_lossy().into_owned()
        })
    );
    let session = new_session(&live, scratch.join("deep"));
    assert_eq!(session_profile(&live, &session), "work");
    match place(base.join("code"), "work") {
        Response::Error(e) => assert!(e.contains("roots"), "{e}"),
        other => panic!("{other:?}"),
    }
    match place(scratch, "nobody") {
        Response::Error(_) => {}
        other => panic!("{other:?}"),
    }
}

/// One user line of Claude session `sid`.
fn claude_line(sid: &str) -> String {
    format!(
        r#"{{"type":"user","sessionId":"{sid}","cwd":"/w","timestamp":"2026-01-01T00:00:00Z","message":{{"content":"hello"}}}}"#
    ) + "\n"
}

/// History lists each profile's Claude sessions as its own, and none from
/// a configuration directory no profile has.
#[test]
fn history_lists_each_profile_s_sessions_as_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let config = config(&base);
    let live = Live::with_config(&[], &[], &config);
    let write = |dir: PathBuf, sid: &str| {
        let dir = dir.join("projects/-w");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{sid}.jsonl")), claude_line(sid)).unwrap();
    };
    write(base.join(".claude-work"), "w1");
    write(base.join(".claude-personal"), "p1");
    write(live.env.home.path().join(".claude"), "own");
    let index = live.env.paths.data_dir.join("history.sqlite");
    let sessions = || -> Vec<(String, Option<String>)> {
        let Ok(db) = rusqlite::Connection::open_with_flags(
            &index,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            return Vec::new();
        };
        let Ok(mut stmt) =
            db.prepare("SELECT native_id, profile_id FROM sessions ORDER BY native_id")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    support::wait_until("both profiles' sessions indexed", || {
        sessions().iter().filter(|(_, p)| p.is_some()).count() >= 2
    });
    assert_eq!(
        sessions(),
        [
            ("p1".to_owned(), Some("personal".to_owned())),
            ("w1".to_owned(), Some("work".to_owned()))
        ]
    );
}
