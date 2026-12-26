//! Profiles end to end: which profile a real chasmd gives a project and its
//! sessions and shells, and moving a project between profiles.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{TopicHandle, View};
use chasm_daemon::ownership::Placed;
use chasm_protocol::{
    ActResult, Action, ClientKind, Created, ProjectId, Rejection, Row, Topic, WorktreeRef,
};
use chasm_run::session_dir::{self, INTENT, Intent};
use support::app::App;
use support::live::{HISTORY_TICK, Live};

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
    let project = match live.ctl(Ctl::ProjectAdd {
        path: root.clone(),
        name: None,
    }) {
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
    let mut app = App::new(&live);
    let deep = scratch.join("deep").to_string_lossy().into_owned();
    assert_eq!(
        app.act(Action::NewSession {
            parent: None,
            cwd: deep.clone(),
            harness: chasm_model::Harness::Claude,
            resume: None,
            fork: false,
            ask_approvals: false,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        }),
        ActResult::Rejected {
            reason: Rejection::ProfileRequired { path: deep }
        }
    );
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
        r#"{{"type":"user","uuid":"e1","parentUuid":null,"sessionId":"{sid}","cwd":"/w","timestamp":"2026-01-01T00:00:00Z","message":{{"content":"hello"}}}}"#
    ) + "\n"
}

/// History lists each profile's Claude sessions as its own, and none from
/// a configuration directory no profile has.
#[test]
fn history_lists_each_profile_s_sessions_as_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let config = config(&base);
    let live = Live::with_config(&[], &[HISTORY_TICK], &config);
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

/// Each profile keeps its own UI state, the active profile's published.
#[test]
fn each_profile_keeps_its_own_ui_state() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let live = Live::with_config(&[], &[], &config(&base));
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    let set = |ui_state: &str, profile: Option<&str>| Action::SetUiState {
        ui_state: ui_state.into(),
        profile: profile.map(Into::into),
    };
    assert!(matches!(
        app.act(set("w", Some("work"))),
        ActResult::Done { .. }
    ));
    assert!(matches!(app.act(set("p", None)), ActResult::Done { .. }));
    let shown = |app: &App| match app.store.get(workspace).map(|t| &t.view) {
        Some(View::Workspace(view)) => (view.profile.clone(), view.ui_state.clone()),
        _ => (None, None),
    };
    app.wait("personal's UI state", |app| {
        shown(app) == (Some("personal".into()), Some("p".into()))
    });

    let activate = |profile: &str| Action::SetActiveProfile {
        profile: profile.into(),
    };
    assert!(matches!(app.act(activate("work")), ActResult::Done { .. }));
    app.wait("work's UI state", |app| {
        shown(app) == (Some("work".into()), Some("w".into()))
    });
    assert_eq!(
        app.act(activate("nobody")),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
    assert!(matches!(
        app.act(set("x", Some("nobody"))),
        ActResult::Rejected { .. }
    ));
}

/// The display preferences are one for every profile: switching profile
/// publishes the same ones.
#[test]
fn the_display_state_is_shared_by_every_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let live = Live::with_config(&[], &[], &config(&base));
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    let display = |blob: &str| Action::SetDisplayState {
        display: blob.into(),
    };
    assert!(matches!(
        app.act(display(r#"{"text_size_offset":2}"#)),
        ActResult::Done { .. }
    ));
    let shown = |app: &App| match app.store.get(workspace).map(|t| &t.view) {
        Some(View::Workspace(view)) => (view.profile.clone(), view.display.clone()),
        _ => (None, None),
    };
    let blob = Some(r#"{"text_size_offset":2}"#.to_owned());
    app.wait("personal's display state", |app| {
        shown(app) == (Some("personal".into()), blob.clone())
    });
    assert!(matches!(
        app.act(Action::SetActiveProfile {
            profile: "work".into()
        }),
        ActResult::Done { .. }
    ));
    app.wait("work's display state", |app| {
        shown(app) == (Some("work".into()), blob.clone())
    });
    let big = "x".repeat(chasm_protocol::DISPLAY_STATE_LIMIT + 1);
    assert_eq!(
        app.act(display(&big)),
        ActResult::Rejected {
            reason: Rejection::LayoutLimit {}
        }
    );
}

/// The profiles of the index's projects, its sessions' projects and
/// profiles, and the profiles it publishes.
type Indexed = (Vec<String>, Vec<(Option<String>, String)>, Vec<String>);

fn indexed(app: &App, index: TopicHandle) -> Indexed {
    let mut profiles = Vec::new();
    let mut projects = Vec::new();
    let mut sessions = Vec::new();
    if let Some(View::Index(rows)) = app.store.get(index).map(|t| &t.view) {
        for row in rows.values() {
            match row {
                Row::Daemon(d) => profiles = d.profiles.iter().map(|p| p.id.clone()).collect(),
                Row::Project(p) => projects.push(p.profile.clone().unwrap_or_default()),
                Row::Session(s) => {
                    sessions.push((s.project.as_ref().map(|p| p.0.clone()), s.profile.clone()))
                }
                _ => {}
            }
        }
    }
    (projects, sessions, profiles)
}

/// The rows of a profile config.yaml no longer sets are hidden until it
/// sets it again; a project moved to another profile is published so.
#[test]
fn rows_of_an_unset_profile_are_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let root = base.join("work/app");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(base.join("code")).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let config = config(&base);
    let live = Live::with_config(&[&script()], &[], &config);
    let project = match live.ctl(Ctl::ProjectAdd {
        path: root.clone(),
        name: None,
    }) {
        Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
        other => panic!("{other:?}"),
    };
    new_session(&live, root.clone());
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let work = || {
        (
            vec!["work".to_owned()],
            vec![(Some(project.0.clone()), "work".to_owned())],
            vec!["work".to_owned(), "personal".to_owned()],
        )
    };
    app.wait("work's rows", |app| indexed(app, index) == work());

    live.env
        .write_config(&config.replace("  work:\n", "  gone:\n"));
    app.wait("work's rows hidden", |app| {
        indexed(app, index)
            == (
                vec![],
                vec![],
                vec!["gone".to_owned(), "personal".to_owned()],
            )
    });
    live.env.write_config(&config);
    app.wait("work's rows back", |app| indexed(app, index) == work());

    let moved = app.act(Action::MoveProjectProfile {
        project: project.clone(),
        profile: "personal".into(),
    });
    assert!(matches!(moved, ActResult::Done { .. }), "{moved:?}");
    app.wait("the project moved", |app| {
        indexed(app, index).0 == ["personal"]
    });
    let unknown = app.act(Action::MoveProjectProfile {
        project,
        profile: "nobody".into(),
    });
    assert_eq!(
        unknown,
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
}

/// A Claude session chasm never ran goes on in the profile whose files
/// hold it, not in the profile of the directory it resumes in.
#[test]
fn a_resumed_session_keeps_the_profile_holding_it() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let cwd = base.join("code/app");
    fs::create_dir_all(&cwd).unwrap();
    let live = Live::with_config(&[&script()], &[HISTORY_TICK], &config(&base));
    let sid = "0a6f3c1e-7b2d-4c58-9e41-2f8d6b1a9c30";
    let dir = base.join(".claude-work/projects/-w");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{sid}.jsonl")), claude_line(sid)).unwrap();
    let index = live.env.paths.data_dir.join("history.sqlite");
    support::wait_until("the session indexed as work's", || {
        rusqlite::Connection::open_with_flags(&index, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|db| {
                db.query_row(
                    "SELECT profile_id FROM sessions WHERE native_id = ?1",
                    [sid],
                    |r| r.get::<_, Option<String>>(0),
                )
            })
            .is_ok_and(|p| p.as_deref() == Some("work"))
    });
    let mut app = App::with_kind(&live, ClientKind::Ctl);
    let session = match app.act(Action::NewSession {
        parent: None,
        cwd: cwd.to_str().unwrap().into(),
        harness: chasm_model::Harness::Claude,
        resume: Some(sid.into()),
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    };
    assert_eq!(session_profile(&live, &session.to_string()), "work");
    // The conversation is read from that profile's own files.
    let earlier: Vec<_> = live
        .timeline(&session.to_string())
        .into_iter()
        .map(|(_, item)| item.body)
        .collect();
    assert!(
        matches!(
            earlier.as_slice(),
            [
                chasm_model::ItemBody::UserMessage { text, .. },
                chasm_model::ItemBody::Notice {
                    notice: chasm_model::Notice::Imported { .. }
                }
            ] if text == "hello"
        ),
        "{earlier:?}"
    );
}

/// Each profile has its own Home, opened in the profile shown: a session
/// or shell started in `~` runs in it, without asking for a profile, and
/// Home never moves to another profile.
#[test]
fn each_profile_has_its_own_home() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let live = Live::with_config(&[&script(), &script()], &[], &config(&base));
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let open = |app: &mut App| match app.act(Action::OpenProject {
        path: home.to_str().unwrap().into(),
    }) {
        ActResult::Done {
            created: Some(Created::Project { project, .. }),
            ..
        } => project,
        other => panic!("{other:?}"),
    };
    let profile_of = |app: &App, id: &ProjectId| {
        let Some(View::Index(rows)) = app.store.get(index).map(|t| &t.view) else {
            return None;
        };
        rows.values().find_map(|r| match r {
            Row::Project(p) if p.id == *id => p.profile.clone(),
            _ => None,
        })
    };

    let personal = open(&mut app);
    assert_eq!(profile_of(&app, &personal).as_deref(), Some("personal"));
    let session = new_session(&live, home.clone());
    assert_eq!(session_profile(&live, &session), "personal");

    let activate = Action::SetActiveProfile {
        profile: "work".into(),
    };
    assert!(matches!(app.act(activate), ActResult::Done { .. }));
    let work = open(&mut app);
    assert_ne!(work, personal);
    assert_eq!(profile_of(&app, &work).as_deref(), Some("work"));
    let session = new_session(&live, home.clone());
    assert_eq!(session_profile(&live, &session), "work");
    let shell = app.act(Action::CreateShell {
        worktree: WorktreeRef {
            project: work.clone(),
            path: home.to_str().unwrap().into(),
        },
    });
    assert!(
        matches!(
            shell,
            ActResult::Done {
                created: Some(Created::Terminal { .. }),
                ..
            }
        ),
        "{shell:?}"
    );

    let moved = app.act(Action::MoveProjectProfile {
        project: personal,
        profile: "work".into(),
    });
    assert_eq!(
        moved,
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
}
