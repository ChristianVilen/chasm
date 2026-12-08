//! Opening projects from the app: the repositories chasmd offers, and
//! registering one with `OpenProject`.

#![allow(clippy::disallowed_methods)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use chasm_client::View;
use chasm_protocol::{ActResult, Action, Created, FetchBody, FetchReq, Rejection, Repo, Row, Topic};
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

fn repos(app: &mut App) -> Vec<Repo> {
    match app.fetch(FetchReq::Repos {}) {
        Ok(FetchBody::Repos { repos }) => repos,
        other => panic!("{other:?}"),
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
    let plain = code.join("notes");
    fs::create_dir_all(&plain).unwrap();

    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the daemon's row", |app| {
        app.store.get(index).is_some_and(|t| match &t.view {
            View::Index(rows) => rows.values().any(|r| matches!(r, Row::Daemon(_))),
            _ => false,
        })
    });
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

    let refused = app.act(Action::OpenProject {
        path: plain.to_str().unwrap().into(),
    });
    assert!(
        matches!(
            refused,
            ActResult::Rejected {
                reason: Rejection::NotARepository { .. }
            }
        ),
        "{refused:?}"
    );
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
