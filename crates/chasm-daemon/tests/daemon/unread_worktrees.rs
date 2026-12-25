//! What a chasmd that starts says of its projects before it has read their
//! worktrees, and of one it can't read.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{TopicHandle, View};
use chasm_protocol::{ProjectRow, Row, Topic};
use support::app::App;
use support::live::{Live, link_script};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn project<'a>(app: &'a App, index: TopicHandle, name: &str) -> Option<&'a ProjectRow> {
    let View::Index(rows) = &app.store.get(index)?.view else {
        return None;
    };
    rows.values().find_map(|r| match r {
        Row::Project(p) if p.name == name => Some(p),
        _ => None,
    })
}

/// Whether the images of the project named `name` are unread, and how many
/// it lists.
fn images(app: &App, index: TopicHandle, name: &str) -> (bool, usize) {
    let project = project(app, index, name).unwrap();
    (project.images_unread, project.images.len())
}

/// Whether the project named `name` is unread, and how many worktrees it
/// lists; `None` while the index lacks it.
fn told(app: &App, index: TopicHandle, name: &str) -> Option<(bool, usize)> {
    let View::Index(rows) = &app.store.get(index)?.view else {
        return None;
    };
    let project = project(app, index, name)?;
    let listed = (rows.values())
        .filter(|r| matches!(r, Row::Worktree(w) if w.project == project.id))
        .count();
    Some((project.worktrees_unread, listed))
}

#[test]
fn a_restarted_chasmd_tells_worktrees_not_read_from_none() {
    let repos = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(repos.path()).unwrap();
    let real = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap();
    // Lists no worktrees while `gate` is there.
    let bin = base.join("bin");
    fs::create_dir(&bin).unwrap();
    link_script(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *'worktree list'*)\n\
             while [ -e \"$0.gate\" ]; do sleep 0.05; done;; esac\nexec '{}' \"$@\"\n",
            real.trim()
        ),
    );
    let gate = bin.join("git.gate");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut live = Live::with_vars(&[], &[("PATH", Box::leak(path.into_boxed_str()))]);
    for name in ["read", "lost"] {
        let root = base.join(name);
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("icon.svg"), "<svg/>").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                &format!("../{name}-feat"),
            ],
        );
        let added = live.ctl(Ctl::ProjectAdd {
            path: root,
            name: None,
        });
        assert!(matches!(added, Response::ProjectAdded { .. }), "{added:?}");
    }

    live.kill9();
    fs::rename(base.join("lost"), base.join("elsewhere")).unwrap();
    fs::write(&gate, "").unwrap();
    live.start();
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the projects", |app| told(app, index, "lost").is_some());
    assert_eq!(told(&app, index, "read"), Some((true, 0)));
    assert_eq!(told(&app, index, "lost"), Some((true, 0)));
    for name in ["read", "lost"] {
        assert_eq!(images(&app, index, name), (true, 0));
    }

    fs::remove_file(&gate).unwrap();
    app.wait("both to be read", |app| {
        let read = told(app, index, "read").unwrap();
        // Its worktrees come with the word that they were read.
        assert!(matches!(read, (true, 0) | (false, 2)), "{read:?}");
        read == (false, 2) && told(app, index, "lost") == Some((false, 0))
    });
    app.wait("the images", |app| {
        let read = images(app, index, "read");
        // They come with the word that they were looked for.
        assert!(matches!(read, (true, 0) | (false, 1)), "{read:?}");
        read == (false, 1) && images(app, index, "lost") == (false, 0)
    });
}
