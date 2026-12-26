//! Opening projects from the app: the repositories chasmd offers, and
//! registering one with `OpenProject`, a plain folder and Home as folder
//! projects.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{TopicHandle, View};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchReq, ProjectIcon, ProjectId, ProjectKind,
    ProjectRow, Rejection, Repo, RootPreview, RootStatus, Row, SessionSummary, Topic, WorktreeRow,
};
use support::app::App;
use support::live::Live;

/// A config with `~/code` as the project root.
const ROOTS: &str = "project_roots: [~/code]\n";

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
        Ok(FetchBody::Repos { repos, .. }) => repos,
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
    let live = Live::with_config(&[], &[], ROOTS);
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
        assert_eq!(s.worktree, None, "{}", s.cwd);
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

fn create(app: &mut App, path: &Path, init: bool) -> ActResult {
    app.act(Action::CreateProject {
        path: path.to_str().unwrap().into(),
        init,
    })
}

fn created(result: ActResult) -> ProjectId {
    match result {
        ActResult::Done {
            created: Some(Created::Project { project, .. }),
            ..
        } => project,
        other => panic!("{other:?}"),
    }
}

fn refused(result: ActResult) -> String {
    match result {
        ActResult::Rejected {
            reason: Rejection::CreateProjectFailed { message, .. },
        } => message,
        other => panic!("{other:?}"),
    }
}

/// The commits on `dir`'s HEAD, newest first.
fn log(dir: &Path) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["log", "--format=%s", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// A new project is a new directory with git set up and an empty first
/// commit; a folder project's folder gets git where it is, and becomes
/// a git project with its id; the roots it may be made in are offered.
#[test]
fn creates_a_project_or_sets_git_up_in_a_folder() {
    let live = Live::with_config(&[], &[], ROOTS);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = t\n\temail = t@t\n",
    )
    .unwrap();
    let code = home.join("code");
    let sketches = code.join("sketches");
    fs::create_dir_all(&sketches).unwrap();
    fs::write(sketches.join("notes.md"), "").unwrap();
    let (mut app, index) = app_with_index(&live);
    match app.fetch(FetchReq::Repos {}) {
        Ok(FetchBody::Repos { roots, .. }) => {
            assert_eq!(roots.len(), 1, "{roots:?}");
            assert_eq!(fs::canonicalize(&roots[0].path).unwrap(), code);
        }
        other => panic!("{other:?}"),
    }

    let fresh = code.join("fresh");
    let id = created(create(&mut app, &fresh, false));
    assert_eq!(project(&app, index, &id).kind, ProjectKind::Git);
    assert_eq!(log(&fresh), "initial commit\n");
    let main = worktrees(&app, index, &id);
    assert_eq!(main[0].branch.as_deref(), Some("main"));

    // The first branch is the one git is configured to start on, as read
    // in the new repository.
    let trunk = code.join("trunk");
    fs::write(home.join("trunk.inc"), "[init]\n\tdefaultBranch = trunk\n").unwrap();
    let config = format!(
        "[user]\n\tname = t\n\temail = t@t\n[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
        trunk.display(),
        home.join("trunk.inc").display()
    );
    fs::write(home.join(".gitconfig"), config).unwrap();
    let id = created(create(&mut app, &trunk, false));
    assert_eq!(
        worktrees(&app, index, &id)[0].branch.as_deref(),
        Some("trunk")
    );

    let folder = open(&mut app, &sketches);
    assert_eq!(project(&app, index, &folder).kind, ProjectKind::Folder);
    assert_eq!(created(create(&mut app, &sketches, true)), folder);
    app.wait("sketches as a git project", |app| {
        project(app, index, &folder).kind == ProjectKind::Git
    });
    assert_eq!(log(&sketches), "initial commit\n");
    // Its files stay untracked.
    let status = Command::new("git")
        .current_dir(&sketches)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(status.stdout).unwrap(), "?? notes.md\n");

    // Nothing is made where it can't be.
    for (path, init, why) in [
        (fresh.clone(), false, "it's a git repository already"),
        (
            code.join("fresh/inner"),
            false,
            "inside the repository ~/code/fresh",
        ),
        (code.join("bad name"), false, "a space isn't allowed"),
        (code.join("gone/x"), false, "~/code/gone doesn't exist"),
        (code.join("nothing"), true, "nothing is there"),
        (home.clone(), true, "chasm never sets up git in Home"),
    ] {
        let message = refused(create(&mut app, &path, init));
        assert!(message.contains(why), "{path:?}: {message}");
    }
    assert!(!code.join("bad name").exists());
}

/// Without a git identity nothing is made, and the error says what to
/// set.
#[test]
fn creating_without_a_git_identity_makes_nothing() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    fs::write(home.join(".gitconfig"), "[user]\n\tuseConfigOnly = true\n").unwrap();
    let code = home.join("code");
    let folder = code.join("folder");
    fs::create_dir_all(&folder).unwrap();
    let mut app = App::new(&live);
    let message = refused(create(&mut app, &code.join("fresh"), false));
    assert!(
        message.contains("git config --global user.name"),
        "{message}"
    );
    assert!(message.ends_with("Nothing was created."), "{message}");
    assert!(!code.join("fresh").exists());
    refused(create(&mut app, &folder, true));
    assert!(!folder.join(".git").exists());
}

/// `chasm ctl project new` makes a project by its name in the only root,
/// or under `--root`.
#[test]
fn ctl_makes_a_project_by_name_in_a_root() {
    let live = Live::with_config(&[], &[], ROOTS);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = t\n\temail = t@t\n",
    )
    .unwrap();
    let code = home.join("code");
    fs::create_dir_all(&code).unwrap();
    let new = |target: &str, root: Option<&Path>, init: bool| {
        live.ctl(Ctl::ProjectNew {
            target: target.into(),
            root: root.map(Path::to_owned),
            init,
        })
    };
    match new("acme", None, false) {
        Response::ProjectAdded { kind, root, .. } => {
            assert_eq!(kind, "git");
            assert_eq!(Path::new(&root), code.join("acme"));
        }
        other => panic!("{other:?}"),
    }
    let elsewhere = home.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    match new("beta", Some(&elsewhere), false) {
        Response::ProjectAdded { root, .. } => assert_eq!(Path::new(&root), elsewhere.join("beta")),
        other => panic!("{other:?}"),
    }
    match new("acme", None, false) {
        Response::Error(message) => {
            assert!(message.contains("git repository already"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}

/// The projects the sidebar lists, as the `Workspace` topic has them.
fn sidebar(app: &App, workspace: TopicHandle) -> Vec<ProjectId> {
    match app.store.get(workspace).map(|t| &t.view) {
        Some(View::Workspace(view)) => view.sidebar_projects.clone(),
        _ => panic!("not the workspace"),
    }
}

#[test]
fn the_sidebar_lists_projects_in_the_order_the_app_keeps_them() {
    use chasm_protocol::SidebarPlace::{After, Before};

    let mut live = Live::new(&[]);
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    app.wait("the snapshot", |app| {
        matches!(
            app.store.get(workspace).map(|t| &t.view),
            Some(View::Workspace(_))
        )
    });
    assert_eq!(sidebar(&app, workspace), []);

    let ids: Vec<ProjectId> = ["a", "b", "c"]
        .into_iter()
        .map(|name| {
            let dir = live.env.home.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            open(&mut app, &dir)
        })
        .collect();
    let [a, b, c] = [&ids[0], &ids[1], &ids[2]];
    let keep = |projects: Vec<ProjectId>| Action::KeepSidebarProjects { projects };
    let order = |app: &mut App, want: &[&ProjectId]| {
        app.wait("the list", |app| {
            sidebar(app, workspace).iter().eq(want.iter().copied())
        })
    };

    // New projects go last; keeping one again, or one chasmd doesn't know,
    // changes nothing.
    assert_eq!(
        app.act(keep(vec![b.clone(), a.clone(), ProjectId("nope".into())])),
        done(None)
    );
    assert_eq!(app.act(keep(vec![a.clone(), c.clone()])), done(None));
    order(&mut app, &[b, a, c]);

    let move_to = |project: &ProjectId, to| Action::MoveSidebarProject {
        project: project.clone(),
        to,
    };
    assert_eq!(app.act(move_to(c, Before(b.clone()))), done(None));
    order(&mut app, &[c, b, a]);
    assert_eq!(app.act(move_to(c, After(a.clone()))), done(None));
    order(&mut app, &[b, a, c]);
    // Both must be listed.
    let missing = ProjectId("nope".into());
    assert_eq!(
        app.act(move_to(&missing, Before(a.clone()))),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );

    assert_eq!(
        app.act(Action::RemoveSidebarProject { project: a.clone() }),
        done(None)
    );
    order(&mut app, &[b, c]);
    // A removed project without work stays closed to an automatic keep,
    // and listing it on purpose reopens it last.
    assert_eq!(app.act(keep(vec![a.clone()])), done(None));
    let list = |project: &ProjectId| Action::ListSidebarProject {
        project: project.clone(),
    };
    assert_eq!(app.act(list(b)), done(None));
    assert_eq!(app.act(list(a)), done(None));
    order(&mut app, &[b, c, a]);
    assert_eq!(
        app.act(list(&missing)),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
    assert_eq!(
        app.act(Action::RemoveSidebarProject { project: a.clone() }),
        done(None)
    );
    order(&mut app, &[b, c]);

    // It is the daemon's, not the window's.
    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    app.wait("the snapshot", |app| {
        matches!(
            app.store.get(workspace).map(|t| &t.view),
            Some(View::Workspace(v)) if v.sidebar_projects.iter().eq([b, c])
        )
    });
}

#[test]
fn project_close_rejects_changed_or_busy_work_and_commits_the_retry() {
    use chasm_model::{RunSeq, SessionId};
    use chasm_protocol::layout::{Binding, LayoutAction, LayoutTarget};
    use chasm_protocol::{Disposition, ProjectClosePlan, ProjectCloseTab, WorktreeRef};

    // Any of the three agents can claim the first script at startup.
    let live = Live::with_config(&["### respond\n"; 3], &[], "terminal:\n  shell: /bin/sh\n");
    let (mut app, index) = app_with_index(&live);
    let mut other = App::with_kind(&live, chasm_protocol::ClientKind::Ctl);
    let workspace = app.subscribe(Topic::Workspace {});
    let dir = live.env.home.path().join("closing");
    fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    let project = open(&mut app, &dir);
    let worktree = WorktreeRef {
        project: project.clone(),
        path: dir.canonicalize().unwrap().to_str().unwrap().into(),
    };
    let keep = Action::KeepSidebarProjects {
        projects: vec![project.clone()],
    };
    let tabs = |app: &App| {
        let View::Workspace(view) = &app.store.get(workspace).unwrap().view else {
            panic!("no workspace")
        };
        view.layouts
            .get(&worktree)
            .into_iter()
            .flat_map(|l| &l.windows)
            .map(|w| ProjectCloseTab {
                worktree: worktree.clone(),
                window: w.id,
                panes: w
                    .root
                    .leaves()
                    .into_iter()
                    .map(|(p, b)| (p, b.clone()))
                    .collect(),
            })
            .collect::<Vec<_>>()
    };
    let detach = |app: &mut App, session: SessionId| {
        let binding = Binding::Agent { session };
        app.wait("the agent's tab", |app| {
            tabs(app)
                .iter()
                .any(|tab| tab.panes.iter().any(|(_, b)| *b == binding))
        });
        let View::Workspace(view) = &app.store.get(workspace).unwrap().view else {
            panic!("no workspace")
        };
        let layout = &view.layouts[&worktree];
        let (window, _) = layout.find(&binding).unwrap();
        assert_eq!(
            app.act(Action::Layout(LayoutAction::CloseTab {
                target: LayoutTarget {
                    worktree: worktree.clone(),
                    base_rev: Some(layout.rev)
                },
                window,
            })),
            done(None)
        );
    };
    let new_agent = || new_session(&live, &dir).parse::<SessionId>().unwrap();
    let first = new_agent();
    let hidden = new_agent();
    detach(&mut app, hidden);
    let db = live.env.db();
    // A session of a different (possibly no longer configured) profile
    // can still have a cwd inside the project.
    db.execute(
        "UPDATE sessions SET profile_id = 'other' WHERE session_id = ?1",
        [hidden.to_string()],
    )
    .unwrap();
    assert_eq!(app.act(keep.clone()), done(None));
    assert_eq!(
        app.act(Action::Send {
            session: first,
            text: "work existing".into(),
            attachments: Vec::new(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        }),
        done(None)
    );

    app.wait_turn(&live, index, first);
    let active = app.summary(index, first).unwrap();
    let close = |plan| Action::CloseProject {
        project: project.clone(),
        plan,
    };
    let plan = ProjectClosePlan {
        agents: vec![first],
        active_agents: vec![(
            first,
            chasm_protocol::ProjectCloseActivity::observed(active.clock, true, false).unwrap(),
        )],
        tabs: tabs(&app),
        ..Default::default()
    };
    let second = new_agent();
    detach(&mut app, second);
    let changed = ActResult::Rejected {
        reason: Rejection::ProjectCloseChanged {},
    };
    assert_eq!(app.act(close(plan.clone())), changed);

    let plan = ProjectClosePlan {
        agents: vec![first, second],
        ..plan
    };
    let open_shell = |app: &mut App| {
        let ActResult::Done {
            created: Some(Created::Terminal { terminal }),
            ..
        } = app.act(Action::CreateShell {
            worktree: worktree.clone(),
        })
        else {
            panic!("could not start a shell")
        };
        (terminal, RunSeq(1))
    };
    let (terminal, run) = open_shell(&mut other);
    assert_eq!(app.act(close(plan.clone())), changed);
    app.wait("the shell process", |app| {
        rows(app, index).iter().any(|row| {
            matches!(row,
                Row::Terminal(t) if t.id == terminal
                    && t.lifecycle == chasm_protocol::TerminalLifecycle::Running {}
            )
        })
    });
    let current_tabs = tabs(&app);
    assert_eq!(current_tabs.len(), 2);
    let plan = ProjectClosePlan {
        tabs: current_tabs.clone(),
        tab_terminals: vec![(terminal, run)],
        ..plan
    };
    db.execute(
        "INSERT INTO rewind_files (action_id, kind, session_id, rewind, top, target, keep,
          started_at) VALUES ('busy', 'rewind', ?1, 'r', '/nowhere', 't', 'k', 0)",
        [second.to_string()],
    )
    .unwrap();
    assert_eq!(
        app.act(close(plan.clone())),
        ActResult::Rejected {
            reason: Rejection::WorktreeBusy {}
        }
    );
    for agent in [first, second] {
        assert!(
            session(&app, index, &agent.to_string())
                .unwrap()
                .disposition
                .is_none()
        );
    }
    assert_eq!(tabs(&app), current_tabs);
    assert_eq!(sidebar(&app, workspace), std::slice::from_ref(&project));
    assert!(
        rows(&app, index)
            .iter()
            .any(|row| matches!(row, Row::Terminal(t) if t.id == terminal))
    );
    db.execute("DELETE FROM rewind_files WHERE action_id = 'busy'", [])
        .unwrap();

    let id = chasm_client::new_action_id();
    assert_eq!(app.act_as(id, close(plan.clone())), done(None));
    assert_eq!(app.act_as(id, close(plan)), done(None));
    for agent in [first, second] {
        assert!(matches!(
            session(&app, index, &agent.to_string())
                .unwrap()
                .disposition,
            Some(Disposition::Archived { .. })
        ));
    }
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispositions WHERE session_id = ?1 AND kind = 'archived')",
            [hidden.to_string()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    );
    assert!(tabs(&app).is_empty());
    assert!(
        !rows(&app, index)
            .iter()
            .any(|row| matches!(row, Row::Terminal(t) if t.id == terminal))
    );
    assert!(sidebar(&app, workspace).is_empty());
    support::wait_until("the closed shell and agent exit", || {
        db.query_row(
            "SELECT COUNT(*) = 2 FROM runs WHERE session_id IN (?1, ?2) AND run_id = '1'",
            [terminal.to_string(), first.to_string()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    });

    assert_eq!(other.act(keep.clone()), done(None));
    app.fetch(FetchReq::Repos {}).unwrap();
    assert!(sidebar(&app, workspace).is_empty());
    open_shell(&mut other);
    assert_eq!(other.act(keep), done(None));
    app.wait("the reopened project", |app| {
        sidebar(app, workspace).contains(&project)
    });
}

#[test]
fn project_close_ends_the_terminal_and_keeps_its_snoozed_neighbor() {
    use chasm_protocol::layout::{
        Axis, Binding, LayoutAction, LayoutTarget, PlaceResource, Placed, Placement, Side,
    };
    use chasm_protocol::{
        Disposition, ProjectClosePlan, ProjectCloseTab, SnoozeUntil, TerminalLifecycle, WorktreeRef,
    };

    let mut live = Live::with_config(&[""], &[], "terminal:\n  shell: /bin/sh\n");
    let (mut app, index) = app_with_index(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    let dir = live.env.home.path().join("closing");
    fs::create_dir(&dir).unwrap();
    let project = open(&mut app, &dir);
    let worktree = WorktreeRef {
        project: project.clone(),
        path: dir.canonicalize().unwrap().to_str().unwrap().into(),
    };
    let layout = |app: &App| {
        let View::Workspace(view) = &app.store.get(workspace).unwrap().view else {
            panic!("no workspace");
        };
        view.layouts.get(&worktree).cloned()
    };
    let place = |app: &mut App, resource, at| {
        let base_rev = layout(app).map(|l| l.rev);
        app.act(Action::Layout(LayoutAction::Place {
            target: LayoutTarget {
                worktree: worktree.clone(),
                base_rev,
            },
            resource,
            at,
        }))
    };
    let ActResult::Done {
        created:
            Some(Created::Placed {
                window,
                pane,
                resource: Placed::Agent { session },
                ..
            }),
        ..
    } = place(
        &mut app,
        PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
            last_picked: false,
        },
        Placement::NewTab {
            name: None,
            activate: true,
        },
    )
    else {
        panic!("could not place agent")
    };
    let ActResult::Done {
        created:
            Some(Created::Placed {
                resource: Placed::Terminal { terminal, run },
                ..
            }),
        ..
    } = place(
        &mut app,
        PlaceResource::Shell { cwd: None },
        Placement::Split {
            window,
            pane,
            axis: Axis::LeftRight,
            side: Side::After,
        },
    )
    else {
        panic!("could not split terminal")
    };
    assert_eq!(
        app.act(Action::KeepSidebarProjects {
            projects: vec![project.clone()]
        }),
        done(None)
    );
    assert_eq!(
        app.act(Action::Snooze {
            session,
            until: SnoozeUntil::UntilNeeded {}
        }),
        done(None)
    );
    app.wait("the live terminal and snoozed agent", |app| {
        matches!(app.summary(index, session).and_then(|s| s.disposition), Some(Disposition::Snoozed { .. }))
            && rows(app, index).iter().any(|r| matches!(r, Row::Terminal(t) if t.id == terminal && t.lifecycle == TerminalLifecycle::Running {}))
    });
    let snooze = app.summary(index, session).unwrap().disposition;
    let panes = layout(&app).unwrap().windows[0]
        .root
        .leaves()
        .into_iter()
        .map(|(pane, binding)| (pane, binding.clone()))
        .collect::<Vec<_>>();
    assert!(panes.contains(&(pane, Binding::Agent { session })));
    assert_eq!(
        app.act(Action::RemoveSidebarProject {
            project: project.clone()
        }),
        ActResult::Rejected {
            reason: Rejection::ProjectCloseChanged {}
        }
    );
    assert_eq!(
        app.act(Action::CloseProject {
            project,
            plan: ProjectClosePlan {
                tabs: vec![ProjectCloseTab {
                    worktree: worktree.clone(),
                    window,
                    panes
                }],
                tab_terminals: vec![(terminal, run)],
                ..Default::default()
            },
        }),
        done(None)
    );
    assert!(layout(&app).is_none());
    assert!(sidebar(&app, workspace).is_empty());
    assert!(
        !rows(&app, index)
            .iter()
            .any(|r| matches!(r, Row::Terminal(t) if t.id == terminal))
    );
    assert_eq!(app.summary(index, session).unwrap().disposition, snooze);
    assert_eq!(app.act(Action::DiscardUntouched {}), done(None));
    assert_eq!(app.summary(index, session).unwrap().disposition, snooze);

    drop(app);
    live.kill9();
    live.start();
    let (mut app, index) = app_with_index(&live);
    assert_eq!(app.summary(index, session).unwrap().disposition, snooze);
    assert_eq!(
        app.act(Action::Archive {
            session,
            force: false
        }),
        ActResult::Done {
            created: Some(Created::Discarded {}),
            draft_rev: None
        }
    );
}

fn done(draft_rev: Option<chasm_protocol::DraftRev>) -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev,
    }
}

fn preview(app: &mut App, path: &Path) -> RootPreview {
    let path = path.to_string_lossy().into_owned();
    match app.fetch(FetchReq::RootPreview { path }) {
        Ok(FetchBody::RootPreview { preview }) => preview,
        other => panic!("{other:?}"),
    }
}

/// With no project roots, none is scanned and the common folders holding
/// repositories are suggested; a root added from the app is written into
/// the config file, scanned, and taken out again with its key.
#[test]
fn project_roots_are_suggested_added_and_removed() {
    let live = Live::new(&[]);
    let home = fs::canonicalize(live.env.home.path()).unwrap();
    let code = home.join("code");
    for name in ["beta", "alpha"] {
        let repo = code.join(name);
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
    }
    let (mut app, _) = app_with_index(&live);
    let fetch = |app: &mut App| match app.fetch(FetchReq::Repos {}) {
        Ok(FetchBody::Repos {
            repos,
            roots,
            suggestions,
        }) => (repos, roots, suggestions),
        other => panic!("{other:?}"),
    };
    let (repos, roots, suggestions) = fetch(&mut app);
    assert!(
        repos.iter().all(|r| r.kind == ProjectKind::Home),
        "{repos:?}"
    );
    assert!(roots.is_empty(), "{roots:?}");
    let suggested: Vec<_> = (suggestions.roots.iter())
        .map(|r| (r.path.clone(), r.repos.clone()))
        .collect();
    let at = code.to_string_lossy().into_owned();
    assert_eq!(
        suggested,
        [(at.clone(), vec!["alpha".into(), "beta".into()])]
    );

    assert_eq!(preview(&mut app, &home), RootPreview::Home {});
    assert_eq!(
        preview(&mut app, &home.join("gone")),
        RootPreview::Missing {}
    );
    assert_eq!(
        preview(&mut app, &code),
        RootPreview::Found {
            repos: vec!["alpha".into(), "beta".into()]
        }
    );
    match app.act(Action::AddProjectRoot { path: at.clone() }) {
        ActResult::Done { .. } => {}
        other => panic!("{other:?}\n{}", live.log()),
    }
    let written = fs::read_to_string(live.env.config_path()).unwrap();
    assert_eq!(written, "project_roots:\n  - ~/code\n");
    let (repos, roots, suggestions) = fetch(&mut app);
    let names: Vec<_> = (repos.iter())
        .filter(|r| r.kind != ProjectKind::Home)
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].status, RootStatus::Scanned { count: 2 });
    assert!(suggestions.is_empty(), "{suggestions:?}");
    assert_eq!(preview(&mut app, &code), RootPreview::Already {});
    match app.act(Action::AddProjectRoot { path: at.clone() }) {
        ActResult::Rejected {
            reason: Rejection::BadProjectRoot { .. },
        } => {}
        other => panic!("{other:?}"),
    }

    match app.act(Action::RemoveProjectRoot { path: at }) {
        ActResult::Done { .. } => {}
        other => panic!("{other:?}\n{}", live.log()),
    }
    assert_eq!(fs::read_to_string(live.env.config_path()).unwrap(), "");
    let (repos, roots, _) = fetch(&mut app);
    assert!(
        repos.iter().all(|r| r.kind == ProjectKind::Home),
        "{repos:?}"
    );
    assert!(roots.is_empty());
}

#[test]
fn custom_project_names_rename_persist_promote_and_stay_display_only() {
    let mut live = Live::with_config(&[], &[], ROOTS);
    let home = live.env.home.path().to_path_buf();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = t\n\temail = t@example.com\n",
    )
    .unwrap();

    // Workmux-style layout: two projects whose primary checkouts are both named "master".
    let app_master = home.join("code/app/master");
    let billing_master = home.join("code/billing/master");
    for repo in [&app_master, &billing_master] {
        fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "master"]);
        git(repo, &["config", "user.email", "t@example.com"]);
        git(repo, &["config", "user.name", "t"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }
    let app_wt = home.join("code/app/feature-login");
    git(
        &app_master,
        &[
            "worktree",
            "add",
            "-q",
            app_wt.to_str().unwrap(),
            "-b",
            "feature-login",
        ],
    );
    let app_sub = app_wt.join("nested/dir");
    fs::create_dir_all(&app_sub).unwrap();

    let (mut app, index) = app_with_index(&live);

    // Register via ProjectAdd with --name.
    let billing_id = match live.ctl(Ctl::ProjectAdd {
        path: billing_master.clone(),
        name: Some("billing".into()),
    }) {
        Response::ProjectAdded {
            project_id,
            name,
            renamed,
            ..
        } => {
            assert_eq!(name, "master");
            assert_eq!(renamed.as_deref(), Some("billing"));
            ProjectId(project_id)
        }
        other => panic!("{other:?}"),
    };
    app.wait("billing custom name", |app| {
        rows(app, index).iter().any(|r| {
            matches!(
                r,
                Row::Project(p)
                    if p.id == billing_id
                        && p.name == "master"
                        && p.renamed.as_deref() == Some("billing")
                        && p.display_name() == "billing"
            )
        })
    });

    // ProjectAdd without --name leaves existing renamed untouched;
    // ProjectAdd with a new --name updates the override idempotently.
    match live.ctl(Ctl::ProjectAdd {
        path: billing_master.clone(),
        name: None,
    }) {
        Response::ProjectAdded {
            project_id,
            renamed,
            ..
        } => {
            assert_eq!(project_id, billing_id.0);
            assert_eq!(renamed.as_deref(), Some("billing"));
        }
        other => panic!("{other:?}"),
    }
    match live.ctl(Ctl::ProjectAdd {
        path: billing_master.clone(),
        name: Some("billing-v2".into()),
    }) {
        Response::ProjectAdded {
            project_id,
            renamed,
            ..
        } => {
            assert_eq!(project_id, billing_id.0);
            assert_eq!(renamed.as_deref(), Some("billing-v2"));
        }
        other => panic!("{other:?}"),
    }
    app.wait("billing updated via ProjectAdd --name", |app| {
        project(app, index, &billing_id).renamed.as_deref() == Some("billing-v2")
    });

    // Open app/master without a custom name, then rename via Action::RenameProject
    // with control chars and extra whitespace.
    let app_id = open(&mut app, &app_master);
    assert_eq!(project(&app, index, &app_id).name, "master");
    assert_eq!(project(&app, index, &app_id).renamed, None);

    assert_eq!(
        app.act(Action::RenameProject {
            project: app_id.clone(),
            name: "  app:\tcore\x00\nservice  ".into(),
        }),
        done(None)
    );
    app.wait("app normalized rename", |app| {
        project(app, index, &app_id).renamed.as_deref() == Some("app: core service")
    });
    assert_eq!(project(&app, index, &app_id).name, "master");

    // Rename via linked worktree nested subdir resolves via common_git_dir.
    match live.ctl(Ctl::ProjectRename {
        path: app_sub.clone(),
        name: Some("billing".into()), // duplicate display names are allowed
    }) {
        Response::ProjectRenamed {
            project_id,
            name,
            renamed,
            ..
        } => {
            assert_eq!(project_id, app_id.0);
            assert_eq!(name, "master");
            assert_eq!(renamed.as_deref(), Some("billing"));
        }
        other => panic!("{other:?}"),
    }
    app.wait("duplicate display name published", |app| {
        project(app, index, &app_id).renamed.as_deref() == Some("billing")
    });

    // Rename back to "app" and verify ProjectRefresh + daemon restart preserve it.
    match live.ctl(Ctl::ProjectRename {
        path: app_wt.clone(),
        name: Some("app".into()),
    }) {
        Response::ProjectRenamed { renamed, .. } => assert_eq!(renamed.as_deref(), Some("app")),
        other => panic!("{other:?}"),
    }
    assert_eq!(live.ctl(Ctl::ProjectRefresh), Response::Done);
    app.wait("app after refresh", |app| {
        project(app, index, &app_id).renamed.as_deref() == Some("app")
    });

    // Session info reports the custom display name.
    let sid = new_session(&live, &app_wt);
    let session_id: chasm_model::SessionId = sid.parse().unwrap();
    match app.fetch(FetchReq::SessionInfo {
        session: session_id,
    }) {
        Ok(FetchBody::SessionInfo { info }) => {
            assert_eq!(info.project.as_deref(), Some("app"));
        }
        other => panic!("{other:?}"),
    }

    // Setting name equal to derived directory name clears renamed to None.
    assert_eq!(
        app.act(Action::RenameProject {
            project: billing_id.clone(),
            name: "master".into(),
        }),
        done(None)
    );
    app.wait("billing cleared by derived match", |app| {
        project(app, index, &billing_id).renamed.is_none()
    });

    // Setting again then resetting via CLI --reset clears renamed.
    match live.ctl(Ctl::ProjectRename {
        path: billing_master.clone(),
        name: Some("billing".into()),
    }) {
        Response::ProjectRenamed { renamed, .. } => assert_eq!(renamed.as_deref(), Some("billing")),
        other => panic!("{other:?}"),
    }
    match live.ctl(Ctl::ProjectRename {
        path: billing_master.clone(),
        name: None,
    }) {
        Response::ProjectRenamed { name, renamed, .. } => {
            assert_eq!(name, "master");
            assert_eq!(renamed, None);
        }
        other => panic!("{other:?}"),
    }

    // Empty name via CLI is rejected; unregistered path points to project add.
    match live.ctl(Ctl::ProjectRename {
        path: app_master.clone(),
        name: Some("  \t\n ".into()),
    }) {
        Response::Error(msg) => assert!(msg.contains("--reset"), "{msg}"),
        other => panic!("{other:?}"),
    }
    match live.ctl(Ctl::ProjectAdd {
        path: app_master.clone(),
        name: Some("   ".into()),
    }) {
        Response::Error(msg) => assert!(msg.contains("--reset"), "{msg}"),
        other => panic!("{other:?}"),
    }
    let unknown_dir = home.join("unregistered");
    fs::create_dir_all(&unknown_dir).unwrap();
    match live.ctl(Ctl::ProjectRename {
        path: unknown_dir.clone(),
        name: Some("nope".into()),
    }) {
        Response::Error(msg) => assert!(msg.contains("chasm ctl project add"), "{msg}"),
        other => panic!("{other:?}"),
    }

    // Unknown ProjectId is rejected as NotFound.
    assert_eq!(
        app.act(Action::RenameProject {
            project: ProjectId("no-such-project".into()),
            name: "x".into(),
        }),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );

    // Home project cannot be renamed via Action, ProjectRename, or ProjectAdd --name.
    let home_id = open(&mut app, &home);
    assert_eq!(
        app.act(Action::RenameProject {
            project: home_id.clone(),
            name: "my-home".into(),
        }),
        ActResult::Rejected {
            reason: Rejection::Unsupported {}
        }
    );
    match live.ctl(Ctl::ProjectRename {
        path: home.clone(),
        name: Some("my-home".into()),
    }) {
        Response::Error(msg) => assert!(msg.contains("Home"), "{msg}"),
        other => panic!("{other:?}"),
    }
    match live.ctl(Ctl::ProjectAdd {
        path: home.clone(),
        name: Some("my-home".into()),
    }) {
        Response::Error(msg) => assert!(msg.contains("Home"), "{msg}"),
        other => panic!("{other:?}"),
    }

    // Folder project rename succeeds, no_git reports display name, and survives git init promotion.
    let folder = home.join("notes-dir");
    fs::create_dir_all(&folder).unwrap();
    let folder_id = open(&mut app, &folder);
    assert_eq!(
        app.act(Action::RenameProject {
            project: folder_id.clone(),
            name: "Team Notes".into(),
        }),
        done(None)
    );
    app.wait("folder renamed", |app| {
        project(app, index, &folder_id).renamed.as_deref() == Some("Team Notes")
    });
    match app.act(Action::CreateWorktree {
        start: None,
        project: folder_id.clone(),
        name: "feat".into(),
        base: None,
        pr: None,
        prompt: None,
        attachments: Vec::new(),
        agent: false,
        harness: chasm_model::Harness::Claude,
        from: None,
        model: None,
        effort: None,
        issue: None,
        issue_title: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(f),
        } => assert!(
            f.message.contains("Team Notes is a folder"),
            "{}",
            f.message
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        app.act(Action::CreateProject {
            path: folder.to_str().unwrap().into(),
            init: true,
        }),
        ActResult::Done {
            created: Some(Created::Project {
                project: folder_id.clone(),
                root: fs::canonicalize(&folder).unwrap().to_str().unwrap().into(),
            }),
            draft_rev: None,
        }
    );
    app.wait("folder promoted to git preserving custom name", |app| {
        let p = project(app, index, &folder_id);
        p.kind == ProjectKind::Git && p.renamed.as_deref() == Some("Team Notes")
    });

    // Closed project preserves renamed in FetchReq::Repos and across daemon restart.
    assert_eq!(
        app.act(Action::RemoveSidebarProject {
            project: folder_id.clone(),
        }),
        done(None)
    );
    let fetched = repos(&mut app);
    let folder_repo = fetched
        .iter()
        .find(|r| r.project.as_ref() == Some(&folder_id))
        .expect("closed project listed in repos");
    assert_eq!(folder_repo.name, "Team Notes");

    // Survives daemon restart.
    drop(app);
    live.kill9();
    live.start();
    let (mut app, index) = app_with_index(&live);
    app.wait("renamed projects survive restart", |app| {
        rows(app, index).iter().any(|r| {
            matches!(r, Row::Project(p) if p.id == app_id && p.renamed.as_deref() == Some("app"))
        }) && rows(app, index).iter().any(|r| {
            matches!(
                r,
                Row::Project(p)
                    if p.id == folder_id && p.renamed.as_deref() == Some("Team Notes")
            )
        })
    });
    // Derived name stays untouched for operational consumers.
    assert_eq!(project(&app, index, &app_id).name, "master");
    assert_eq!(project(&app, index, &folder_id).name, "notes-dir");

    // A registered folder project nested inside a git repo (and one that ran
    // `git init` before catalog promotion) still resolves to the folder
    // project on `ProjectRename`, never mutating the parent repository.
    let parent_repo = home.join("nested-parent");
    let nested_folder = parent_repo.join("sub-folder");
    fs::create_dir_all(&nested_folder).unwrap();
    let nested_id = open(&mut app, &nested_folder);
    git(&parent_repo, &["init", "-q", "-b", "main"]);
    git(&parent_repo, &["config", "user.email", "t@example.com"]);
    git(&parent_repo, &["config", "user.name", "t"]);
    git(
        &parent_repo,
        &["commit", "-q", "--allow-empty", "-m", "init"],
    );
    let parent_id = open(&mut app, &parent_repo);
    match live.ctl(Ctl::ProjectRename {
        path: nested_folder.clone(),
        name: Some("Nested Folder".into()),
    }) {
        Response::ProjectRenamed {
            project_id,
            renamed,
            ..
        } => {
            assert_eq!(project_id, nested_id.0);
            assert_eq!(renamed.as_deref(), Some("Nested Folder"));
        }
        other => panic!("{other:?}"),
    }
    app.wait(
        "nested folder renamed without touching parent repo",
        |app| {
            project(app, index, &nested_id).renamed.as_deref() == Some("Nested Folder")
                && project(app, index, &parent_id).renamed.is_none()
        },
    );
    // Also immediately after `git init` inside the folder before catalog refresh.
    git(&nested_folder, &["init", "-q", "-b", "main"]);
    match live.ctl(Ctl::ProjectRename {
        path: nested_folder.clone(),
        name: Some("Pre Promotion".into()),
    }) {
        Response::ProjectRenamed {
            project_id,
            renamed,
            ..
        } => {
            assert_eq!(project_id, nested_id.0);
            assert_eq!(renamed.as_deref(), Some("Pre Promotion"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_project_lists_the_images_its_repository_could_be_known_by() {
    let live = Live::new(&[]);
    let repo = fs::canonicalize(live.env.home.path()).unwrap().join("app");
    fs::create_dir_all(repo.join("docs")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let commit = |file: &str| {
        fs::write(repo.join(file), "<svg/>").unwrap();
        git(&repo, &["add", "."]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                file,
            ],
        );
    };
    commit("docs/logo.svg");
    let (mut app, index) = app_with_index(&live);
    let id = open(&mut app, &repo);
    let paths = |app: &App| -> Vec<(PathBuf, Option<PathBuf>)> {
        (project(app, index, &id).images.into_iter())
            .map(|image| (image.path.into(), image.dark.map(PathBuf::from)))
            .collect()
    };
    let logo = (repo.join("docs/logo.svg"), None);
    app.wait("the logo", |app| paths(app) == [logo.clone()]);

    // A commit in the main checkout has them listed again.
    commit("icon.svg");
    commit("icon-dark.svg");
    let icon = (repo.join("icon.svg"), Some(repo.join("icon-dark.svg")));
    app.wait("the icon", |app| paths(app) == [icon.clone(), logo.clone()]);

    // The user's own choice is kept beside them, through another load.
    let set = |app: &mut App, icon: Option<ProjectIcon>| {
        let result = app.act(Action::SetProjectIcon {
            project: id.clone(),
            icon: icon.clone(),
        });
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
        app.wait("the choice", |app| project(app, index, &id).icon == icon);
    };
    set(&mut app, Some(ProjectIcon::Letter {}));
    commit("logo.svg");
    app.wait("the other logo", |app| paths(app).len() == 3);
    assert_eq!(project(&app, index, &id).icon, Some(ProjectIcon::Letter {}));
    set(&mut app, None);

    // The repository's own image is used where it is.
    let image = |path: &Path| ProjectIcon::Image {
        path: path.to_string_lossy().into_owned(),
    };
    set(&mut app, Some(image(&repo.join("logo.svg"))));

    // Another is copied, and again once edited.
    let drawn = repo.join("drawn.svg");
    let copy = |app: &mut App, content: &str| {
        let before = project(app, index, &id).icon;
        fs::write(&drawn, content).unwrap();
        let result = app.act(Action::SetProjectIcon {
            project: id.clone(),
            icon: Some(image(&drawn)),
        });
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
        app.wait("the copy", |app| project(app, index, &id).icon != before);
        fs::remove_file(&drawn).unwrap();
        let Some(ProjectIcon::Image { path }) = project(app, index, &id).icon else {
            panic!("no image");
        };
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        path
    };
    let first = copy(&mut app, "<svg/>");
    let second = copy(&mut app, "<svg></svg>");
    assert_ne!(first, second);
    // An app elsewhere may read it.
    let paths = vec![second.clone()];
    let facts = app.fetch(FetchReq::FileFacts { paths });
    assert!(
        matches!(&facts, Ok(FetchBody::FileFacts { facts })
            if matches!(facts[..], [chasm_protocol::FileFact::File { bytes: 11, .. }])),
        "{facts:?}"
    );

    // A file that is no image, or gone, changes nothing.
    fs::write(&drawn, "text").unwrap();
    for path in [drawn.clone(), repo.join("gone.svg")] {
        let result = app.act(Action::SetProjectIcon {
            project: id.clone(),
            icon: Some(image(&path)),
        });
        assert!(
            matches!(
                result,
                ActResult::Rejected {
                    reason: Rejection::BadProjectIcon { .. },
                    ..
                }
            ),
            "{result:?}"
        );
    }
    assert_eq!(
        project(&app, index, &id).icon,
        Some(image(Path::new(&second)))
    );

    // Home takes one too.
    let home = open(&mut app, live.env.home.path());
    let icon = Some(ProjectIcon::Emoji {
        emoji: "🏠".into()
    });
    let result = app.act(Action::SetProjectIcon {
        project: home.clone(),
        icon: icon.clone(),
    });
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    app.wait("Home's icon", |app| project(app, index, &home).icon == icon);
}

#[test]
fn host_info_advertises_remote_browse_and_serves_directory_and_checkout_fetches() {
    use chasm_protocol::CheckoutValidation;

    let live = Live::with_config(&[], &[], ROOTS);
    let home = live.env.home.path().to_path_buf();
    let root = home.join("browse");
    let repo = root.join("alpha");
    let folder = root.join("beta");
    let file = root.join("note.txt");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&folder).unwrap();
    fs::write(&file, "hello").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);

    let (mut app, _index) = app_with_index(&live);

    match app.fetch(FetchReq::HostInfo {}) {
        Ok(FetchBody::HostInfo { info }) => {
            assert!(info.remote_browse, "expected remote_browse = true");
            assert!(info.remote_launch, "expected remote_launch = true");
        }
        other => panic!("expected HostInfo, got {other:?}"),
    }

    let first_page = app
        .fetch(FetchReq::BrowseDirectory {
            path: root.to_str().unwrap().to_owned(),
            after: None,
            limit: 1,
        })
        .unwrap();
    let next_cursor = match first_page {
        FetchBody::BrowseDirectory { entries, next, .. } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name, "alpha");
            next.expect("expected pagination cursor")
        }
        other => panic!("expected BrowseDirectory, got {other:?}"),
    };

    match app.fetch(FetchReq::BrowseDirectory {
        path: root.to_str().unwrap().to_owned(),
        after: Some(next_cursor),
        limit: 10,
    }) {
        Ok(FetchBody::BrowseDirectory { entries, next, .. }) => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name, "beta");
            assert!(next.is_none());
        }
        other => panic!("expected BrowseDirectory page 2, got {other:?}"),
    }

    match app.fetch(FetchReq::ValidateCheckout {
        path: repo.to_str().unwrap().to_owned(),
    }) {
        Ok(FetchBody::ValidateCheckout {
            result:
                CheckoutValidation::Valid {
                    kind: ProjectKind::Git,
                    branch,
                    ..
                },
        }) => {
            assert_eq!(branch.as_deref(), Some("main"));
        }
        other => panic!("expected valid git checkout, got {other:?}"),
    }

    match app.fetch(FetchReq::ValidateCheckout {
        path: folder.to_str().unwrap().to_owned(),
    }) {
        Ok(FetchBody::ValidateCheckout {
            result:
                CheckoutValidation::Valid {
                    kind: ProjectKind::Folder,
                    ..
                },
        }) => {}
        other => panic!("expected valid folder checkout, got {other:?}"),
    }

    match app.fetch(FetchReq::ValidateCheckout {
        path: file.to_str().unwrap().to_owned(),
    }) {
        Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::NotDirectory {},
        }) => {}
        other => panic!("expected NotDirectory, got {other:?}"),
    }

    match app.fetch(FetchReq::ValidateCheckout {
        path: root.join("missing").to_str().unwrap().to_owned(),
    }) {
        Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::Missing {},
        }) => {}
        other => panic!("expected Missing, got {other:?}"),
    }
}

#[test]
fn file_facts_tell_only_of_the_projects_folders() {
    use chasm_protocol::FileFact;

    let live = Live::with_config(&[], &[], ROOTS);
    let home = live.env.home.path().canonicalize().unwrap();
    let (mut app, _index) = app_with_index(&live);
    let folder = home.join("notes");
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join("a.md"), "hello").unwrap();
    fs::write(home.join("secret"), "s").unwrap();
    std::os::unix::fs::symlink(home.join("secret"), folder.join("link")).unwrap();
    let paths: Vec<String> = ["a.md", "sub", "none", "link", "../secret"]
        .iter()
        .map(|name| folder.join(name).to_str().unwrap().to_owned())
        .collect();
    let mut facts = |paths: &[String]| match app.fetch(FetchReq::FileFacts {
        paths: paths.to_vec(),
    }) {
        Ok(FetchBody::FileFacts { facts }) => facts,
        other => panic!("{other:?}"),
    };
    assert_eq!(facts(&paths), [FileFact::Outside {}; 5]);

    let root = folder.to_str().unwrap().to_owned();
    open(&mut app, &folder);
    // The folders found before stand for a moment.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match app.fetch(FetchReq::ProjectFolders {}) {
            Ok(FetchBody::ProjectFolders { folders }) if folders.contains(&root) => break,
            Ok(FetchBody::ProjectFolders { .. }) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => panic!("{other:?}"),
        }
    }
    let Ok(FetchBody::FileFacts { facts }) = app.fetch(FetchReq::FileFacts { paths }) else {
        panic!("no facts")
    };
    let FileFact::File { bytes, modified_ms } = facts[0] else {
        panic!("{facts:?}")
    };
    assert!(bytes == 5 && modified_ms > 0);
    assert_eq!(
        facts[1..],
        [
            FileFact::Folder {},
            FileFact::Missing {},
            FileFact::Outside {},
            FileFact::Outside {}
        ]
    );
    let many = vec![root; chasm_protocol::MAX_FILE_FACTS + 1];
    assert!(app.fetch(FetchReq::FileFacts { paths: many }).is_err());
}

/// Muting a project is stored with it: it holds over a restart, and for one
/// taken out of the sidebar and opened again.
#[test]
fn a_muted_project_stays_muted_until_it_is_unmuted() {
    let mut live = Live::new(&[]);
    let home = live.env.home.path().to_path_buf();
    let folder = home.join("notes");
    fs::create_dir_all(&folder).unwrap();
    let (mut app, index) = app_with_index(&live);
    let id = open(&mut app, &folder);
    let home_id = open(&mut app, &home);
    let mute = |project: &ProjectId, muted| Action::MuteProject {
        project: project.clone(),
        muted,
    };
    assert!(!project(&app, index, &id).muted);
    assert_eq!(app.act(mute(&id, true)), done(None));
    app.wait("muted", |app| project(app, index, &id).muted);
    assert!(!project(&app, index, &home_id).muted);
    assert_eq!(
        app.act(mute(&ProjectId("no-such-project".into()), true)),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );

    assert_eq!(
        app.act(Action::RemoveSidebarProject {
            project: id.clone()
        }),
        done(None)
    );
    drop(app);
    live.kill9();
    live.start();
    let (mut app, index) = app_with_index(&live);
    assert_eq!(open(&mut app, &folder), id);
    app.wait("still muted", |app| project(app, index, &id).muted);

    assert_eq!(app.act(mute(&id, false)), done(None));
    app.wait("unmuted", |app| !project(app, index, &id).muted);
}

/// What a new worktree lacks is told by name until the project's config
/// brings it, and hiding that holds over a restart.
#[test]
fn missing_env_files_are_named_and_the_hint_stays_hidden() {
    let mut live = Live::new(&[]);
    let repo = live.env.home.path().join("code/app");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join(".gitignore"), ".env*\n").unwrap();
    fs::write(repo.join(".env.local"), "KEY=hunter2\n").unwrap();
    let (mut app, index) = app_with_index(&live);
    let id = open(&mut app, &repo);
    let missing = |app: &mut App| {
        let project = id.clone();
        match app.fetch(FetchReq::MissingEnv { project }) {
            Ok(FetchBody::MissingEnv { files }) => files,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(missing(&mut app), [".env.local"]);
    let config = "worktree: {files: {copy: ['.env*']}}";
    fs::write(repo.join(".chasm.yaml"), config).unwrap();
    assert!(missing(&mut app).is_empty());

    let hide = |project: &ProjectId| Action::HideEnvHint {
        project: project.clone(),
    };
    assert_eq!(
        app.act(hide(&ProjectId("no-such-project".into()))),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
    assert!(!project(&app, index, &id).env_hint_hidden);
    assert_eq!(app.act(hide(&id)), done(None));
    app.wait("hidden", |app| project(app, index, &id).env_hint_hidden);
    drop(app);
    live.kill9();
    live.start();
    let (app, index) = app_with_index(&live);
    assert!(project(&app, index, &id).env_hint_hidden);
}
