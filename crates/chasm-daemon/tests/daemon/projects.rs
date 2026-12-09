//! Opening projects from the app: the repositories chasmd offers, and
//! registering one with `OpenProject`, a plain folder and Home as folder
//! projects.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Command;

use chasm_client::{TopicHandle, View};
use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchReq, ProjectId, ProjectKind, ProjectRow, Rejection,
    Repo, Row, SessionSummary, Topic, WorktreeRow,
};
use support::app::App;
use support::live::Live;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// The repositories offered, but Home, which always is.
fn repos(app: &mut App) -> Vec<Repo> {
    let mut repos = all_repos(app);
    repos.retain(|r| r.kind != ProjectKind::Home);
    repos
}

fn all_repos(app: &mut App) -> Vec<Repo> {
    match app.fetch(FetchReq::Repos {}) {
        Ok(FetchBody::Repos { repos }) => repos,
        other => panic!("{other:?}"),
    }
}

/// An app subscribed to the index, once it has the daemon's row.
fn app_with_index(live: &Live) -> (App, TopicHandle) {
    let mut app = App::new(live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the daemon's row", |app| {
        app.store.get(index).is_some_and(|t| match &t.view {
            View::Index(rows) => rows.values().any(|r| matches!(r, Row::Daemon(_))),
            _ => false,
        })
    });
    (app, index)
}

fn rows(app: &App, index: TopicHandle) -> Vec<Row> {
    match &app.store.get(index).unwrap().view {
        View::Index(rows) => rows.values().cloned().collect(),
        _ => panic!("not the index"),
    }
}

fn open(app: &mut App, path: &Path) -> ProjectId {
    let result = app.act(Action::OpenProject {
        path: path.to_str().unwrap().into(),
    });
    match result {
        ActResult::Done {
            created: Some(Created::Project { project, .. }),
            ..
        } => project,
        other => panic!("{other:?}"),
    }
}

fn project(app: &App, index: TopicHandle, id: &ProjectId) -> ProjectRow {
    rows(app, index)
        .into_iter()
        .find_map(|r| match r {
            Row::Project(p) if p.id == *id => Some(p),
            _ => None,
        })
        .unwrap()
}

fn worktrees(app: &App, index: TopicHandle, id: &ProjectId) -> Vec<WorktreeRow> {
    rows(app, index)
        .into_iter()
        .filter_map(|r| match r {
            Row::Worktree(w) if w.project == *id => Some(w),
            _ => None,
        })
        .collect()
}

fn session(app: &App, index: TopicHandle, id: &str) -> Option<SessionSummary> {
    rows(app, index).into_iter().find_map(|r| match r {
        Row::Session(s) if s.id.to_string() == id => Some(s),
        _ => None,
    })
}

fn new_session(live: &Live, cwd: &Path) -> String {
    match live.ctl(Ctl::SessionNew {
        cwd: cwd.into(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted { session_id, .. } => session_id,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

#[test]
fn opens_a_repository_found_under_the_project_roots() {
    let live = Live::new(&[]);
    // `~/code` is the default root.
    let code = live.env.home.path().join("code");
    let repo = code.join("checkle");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    // A plain folder isn't offered as a repository.
    fs::create_dir_all(code.join("notes")).unwrap();

    let (mut app, index) = app_with_index(&live);
    let found = repos(&mut app);
    let canonical = fs::canonicalize(&repo).unwrap();
    let path = canonical.to_str().unwrap().to_owned();
    assert_eq!(
        found
            .iter()
            .map(|r| (r.name.as_str(), r.path.as_str(), r.project.is_some()))
            .collect::<Vec<_>>(),
        [("checkle", path.as_str(), false)]
    );

    let result = app.act(Action::OpenProject {
        path: repo.to_str().unwrap().into(),
    });
    let ActResult::Done {
        created: Some(Created::Project { project, root }),
        ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(root, path);
    // Its rows come before the answer.
    let View::Index(rows) = &app.store.get(index).unwrap().view else {
        panic!("not the index");
    };
    assert!(
        rows.values()
            .any(|r| matches!(r, Row::Project(p) if p.id == project))
    );
    assert!(
        rows.values()
            .any(|r| matches!(r, Row::Worktree(w) if w.project == project && w.main))
    );
    // Offered as the project now, once.
    let found = repos(&mut app);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].project.as_ref(), Some(&project));

    // Opening it again finds the same project.
    let again = app.act(Action::OpenProject { path: path.clone() });
    assert!(
        matches!(&again, ActResult::Done { created: Some(Created::Project { project: p, .. }), .. } if *p == project),
        "{again:?}"
    );
}

/// A directory in no repository opens as a folder project, and the home
/// directory as Home, which is offered before it is opened: one worktree,
/// the folder, with no branch and no git dir.
#[test]
fn opens_a_plain_folder_and_home_as_folder_projects() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    let plain = home.join("sketches");
    fs::create_dir_all(&plain).unwrap();
    let (mut app, index) = app_with_index(&live);
    let text = |p: &Path| p.to_str().unwrap().to_owned();

    let offered = all_repos(&mut app);
    let home_repo = offered.iter().find(|r| r.kind == ProjectKind::Home);
    let home_repo = home_repo.unwrap_or_else(|| panic!("no Home in {offered:?}"));
    assert_eq!(
        (
            home_repo.name.as_str(),
            home_repo.path.clone(),
            &home_repo.project
        ),
        ("Home", text(&home), &None)
    );

    let folder = open(&mut app, &plain);
    let row = project(&app, index, &folder);
    assert_eq!(
        (row.kind, row.name.as_str(), row.common_git_dir.as_deref()),
        (ProjectKind::Folder, "sketches", None)
    );
    let listed = worktrees(&app, index, &folder);
    assert_eq!(listed.len(), 1);
    assert!(listed[0].main && listed[0].branch.is_none() && listed[0].path == text(&plain));
    // Opening it again, or a path naming it, finds it.
    assert_eq!(open(&mut app, &home.join("sketches/")), folder);
    let offered = repos(&mut app);
    assert!(
        offered
            .iter()
            .any(|r| r.kind == ProjectKind::Folder && r.project.as_ref() == Some(&folder)),
        "{offered:?}"
    );

    let home_id = open(&mut app, &home);
    assert_eq!(project(&app, index, &home_id).kind, ProjectKind::Home);
    let offered = all_repos(&mut app);
    let homes: Vec<_> = (offered.iter())
        .filter(|r| r.kind == ProjectKind::Home)
        .collect();
    assert_eq!(homes.len(), 1, "{offered:?}");
    assert_eq!(homes[0].project.as_ref(), Some(&home_id));

    let missing = app.act(Action::OpenProject {
        path: text(&home.join("missing")),
    });
    assert!(
        matches!(
            missing,
            ActResult::Rejected {
                reason: Rejection::NotARepository { .. }
            }
        ),
        "{missing:?}"
    );
}

/// Home owns only sessions in `~` itself, and a session in a plain folder
/// never registers it as a project.
#[test]
fn a_folder_project_owns_only_its_folder_and_sessions_never_make_one() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    let downloads = home.join("Downloads");
    let plain = home.join("plain");
    let repo = home.join("code").join("app");
    for dir in [&downloads, &plain, &repo] {
        fs::create_dir_all(dir).unwrap();
    }
    git(&repo, &["init", "-q", "-b", "main"]);
    let (mut app, index) = app_with_index(&live);
    let home_id = open(&mut app, &home);

    let in_home = new_session(&live, &home);
    let in_downloads = new_session(&live, &downloads);
    let in_plain = new_session(&live, &plain);
    app.wait("the session in Home", |app| {
        session(app, index, &in_home).is_some_and(|s| s.project.as_ref() == Some(&home_id))
    });
    // The catalog loads in order: once a later open is done, it has
    // read the sessions' directories.
    let repo_id = open(&mut app, &repo);
    for id in [&in_downloads, &in_plain] {
        let s = session(&app, index, id).unwrap();
        assert_eq!(s.project, None, "{}", s.cwd);
    }
    let projects: Vec<ProjectRow> = (rows(&app, index).into_iter())
        .filter_map(|r| match r {
            Row::Project(p) => Some(p),
            _ => None,
        })
        .collect();
    let mut ids: Vec<_> = projects.iter().map(|p| p.id.clone()).collect();
    ids.sort();
    let mut expected = vec![home_id, repo_id];
    expected.sort();
    assert_eq!(ids, expected, "{projects:?}");
}

#[test]
fn the_config_s_project_roots_replace_the_default() {
    let work = tempfile::tempdir().unwrap();
    let work = fs::canonicalize(work.path()).unwrap();
    let live = Live::with_config(
        &[],
        &[],
        &format!("project_roots: ['{}']\n", work.display()),
    );
    let ignored = live.env.home.path().join("code").join("old");
    fs::create_dir_all(&ignored).unwrap();
    git(&ignored, &["init", "-q", "-b", "main"]);
    let repo = work.join("api");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);

    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the daemon's row", |app| {
        app.store.get(index).is_some_and(|t| match &t.view {
            View::Index(rows) => rows.values().any(|r| matches!(r, Row::Daemon(_))),
            _ => false,
        })
    });
    let found = repos(&mut app);
    assert_eq!(
        found.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["api"]
    );
}

/// A folder project has no worktrees to make: asking says why.
#[test]
fn a_folder_project_refuses_a_new_worktree_saying_why() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    let plain = home.join("sketches");
    fs::create_dir_all(&plain).unwrap();
    let (mut app, _index) = app_with_index(&live);
    let folder = open(&mut app, &plain);
    let result = app.act(Action::CreateWorktree {
        project: folder,
        name: "feature".into(),
        base: None,
        pr: None,
        prompt: None,
        agent: false,
        harness: chasm_model::Harness::Claude,
        from: None,
        model: None,
        effort: None,
    });
    let ActResult::Rejected {
        reason: Rejection::WorktreeFailed(failure),
    } = &result
    else {
        panic!("{result:?}");
    };
    assert_eq!(
        failure.message,
        "sketches is a folder, not a git repository: worktrees need git"
    );
}

/// A repository at `~`, as dotfiles are kept, doesn't make the home
/// directory a git project: a session under it registers nothing, a
/// folder in it opens as a folder project, and `~` as Home.
#[test]
fn a_repository_at_home_never_makes_it_a_git_project() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    git(&home, &["init", "-q", "-b", "main"]);
    let downloads = home.join("Downloads");
    let plain = home.join("sketches");
    for dir in [&downloads, &plain] {
        fs::create_dir_all(dir).unwrap();
    }
    let (mut app, index) = app_with_index(&live);
    let in_downloads = new_session(&live, &downloads);
    let folder = open(&mut app, &plain);
    assert_eq!(project(&app, index, &folder).kind, ProjectKind::Folder);
    let home_id = open(&mut app, &home);
    assert_eq!(project(&app, index, &home_id).kind, ProjectKind::Home);
    // Loads are in order: the session's directory was read by now.
    let s = session(&app, index, &in_downloads).unwrap();
    assert_eq!(s.project, None);
    let kinds: Vec<ProjectKind> = (rows(&app, index).into_iter())
        .filter_map(|r| match r {
            Row::Project(p) => Some(p.kind),
            _ => None,
        })
        .collect();
    assert!(!kinds.contains(&ProjectKind::Git), "{kinds:?}");
}
