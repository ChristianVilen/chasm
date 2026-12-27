//! How often chasmd asks git for a project's worktrees: a real chasmd whose
//! `git` is a wrapper logging each call.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_protocol::{Action, FetchBody, FetchReq, Topic};
use support::app::App;
use support::live::{Live, link_script};
use support::wait_until;

struct Fixture {
    live: Live,
    log: PathBuf,
    /// Two projects' main worktrees; the first has a linked one.
    roots: [PathBuf; 2],
    linked: PathBuf,
    _repos: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let repos = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(repos.path()).unwrap();
        let roots = ["a", "b"].map(|name| {
            let root = base.join(name);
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
            root
        });
        let linked = base.join("a-feat");
        git(
            &roots[0],
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                linked.to_str().unwrap(),
            ],
        );
        fs::create_dir(linked.join("sub")).unwrap();

        let log = base.join("git.log");
        let bin = base.join("bin");
        fs::create_dir(&bin).unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        // Shared by every test, so macOS assesses it once: the log's path
        // is read from beside the link.
        link_script(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\nIFS= read -r log < \"$0.log-path\"\necho \"$*\" >> \"$log\"\nexec '{}' \"$@\"\n",
                real.trim()
            ),
        );
        fs::write(bin.join("git.log-path"), format!("{}\n", log.display())).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let path: &'static str = Box::leak(path.into_boxed_str());
        let live = Live::with_vars(
            &["### respond\n"; 8],
            &[
                ("PATH", path),
                (chasm_daemon::publish::pr::GH_BIN_ENV, "/nonexistent/gh"),
                ("CHASM_TEST_PR_UNIT_MS", "50"),
                ("CHASM_TEST_PR_PROBE_MS", "200"),
            ],
        );
        for root in &roots {
            match live.ctl(Ctl::ProjectAdd {
                path: root.clone(),
                name: None,
            }) {
                Response::ProjectAdded { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        Self {
            live,
            log,
            roots,
            linked,
            _repos: repos,
        }
    }

    /// The calls listing worktrees or finding a path's repository; diff
    /// stats run in the background and aren't counted.
    fn catalog_calls(&self) -> usize {
        fs::read_to_string(&self.log).map_or(0, |log| {
            log.lines()
                .filter(|l| l.ends_with("--git-common-dir") || l.contains("worktree list"))
                .count()
        })
    }

    /// Loads the second project, after every load asked for before:
    /// two calls of its own.
    fn barrier(&self) {
        match self.live.ctl(Ctl::ProjectAdd {
            path: self.roots[1].clone(),
            name: None,
        }) {
            Response::ProjectAdded { .. } => {}
            other => panic!("{other:?}"),
        }
    }

    fn new_session(&self, cwd: &Path) -> chasm_model::SessionId {
        match self.live.ctl(Ctl::SessionNew {
            cwd: cwd.into(),
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
        }) {
            Response::SessionStarted { session_id, .. } => session_id.parse().unwrap(),
            other => panic!("{other:?}\n{}", self.live.log()),
        }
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

#[test]
fn cleanup_candidates_list_worktrees_once_per_project() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("initial index", |app| {
        app.store.get(index).is_some_and(|t| t.is_current())
    });
    let before = fs::read_to_string(&fx.log).unwrap();
    match app.fetch(FetchReq::CleanupCandidates { project: None }) {
        Ok(FetchBody::CleanupCandidates { rows, failed }) => {
            assert!(failed.is_empty(), "{failed:?}");
            assert_eq!(rows.len(), 1);
            assert_eq!(Path::new(&rows[0].worktree.path), fx.linked);
        }
        other => panic!("{other:?}"),
    }
    let log = fs::read_to_string(&fx.log).unwrap();
    let scan = log.strip_prefix(&before).unwrap();
    for root in &fx.roots {
        let listing = format!("-C {} worktree list", root.display());
        assert_eq!(scan.matches(&listing).count(), 1, "{listing} in {scan}");
    }
}

/// A project whose folder was deleted has nothing to clean up: listing
/// every project leaves it out, asking for it says why, and its failures
/// are logged once however often it is tried.
#[test]
fn a_project_whose_folder_is_gone_is_said_once() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("initial index", |app| {
        app.store.get(index).is_some_and(|t| t.is_current())
    });
    let gone = &fx.roots[1];
    // Only the refs of a project on GitHub are read again by themselves
    // once they could be read.
    let origin = "git@github.com:acme/b.git";
    git(gone, &["remote", "add", "origin", origin]);
    let project = match fx.live.ctl(Ctl::ProjectAdd {
        path: gone.clone(),
        name: None,
    }) {
        Response::ProjectAdded { project_id, .. } => chasm_protocol::ProjectId(project_id),
        other => panic!("{other:?}"),
    };
    fs::remove_dir_all(gone).unwrap();

    let mut candidates = |project| match app.fetch(FetchReq::CleanupCandidates { project }) {
        Ok(FetchBody::CleanupCandidates { rows, failed }) => (rows, failed),
        other => panic!("{other:?}"),
    };
    let (rows, failed) = candidates(None);
    assert_eq!(rows.len(), 1);
    assert!(failed.is_empty(), "{failed:?}");
    let (rows, failed) = candidates(Some(project.clone()));
    assert!(rows.is_empty());
    let [(of, why)] = &failed[..] else {
        panic!("{failed:?}")
    };
    assert_eq!(*of, project);
    assert!(
        why.contains("is missing") && !why.contains("os error"),
        "{why}"
    );

    // Finding whose session it is lists every project.
    let session = fx.new_session(&fx.linked);
    let tried = |command: &str| {
        let call = format!("-C {} {command}", gone.display());
        fs::read_to_string(&fx.log).unwrap().matches(&call).count()
    };
    let before = tried("worktree list");
    for _ in 0..3 {
        app.act(Action::SetHarness {
            session,
            harness: chasm_model::Harness::Claude,
        });
    }
    assert!(tried("worktree list") >= before + 3);
    // Its refs are read again by themselves.
    let before = tried("remote -v");
    wait_until("the missing project's refs to be tried again", || {
        tried("remote -v") >= before + 2
    });
    let log = fx.live.log();
    for what in ["list the worktrees", "read the refs"] {
        // A read under way as the folder went fails at another of its git
        // commands than those after it, which is another failure.
        let of = format!("cannot {what} of {}", gone.display());
        let mut said: Vec<&str> = log.lines().filter(|l| l.contains(&of)).collect();
        let times = said.len();
        said.sort_unstable();
        said.dedup();
        assert!(times > 0 && times == said.len(), "{of}: {log}");
    }
}

#[test]
fn a_new_session_lists_only_its_own_project() {
    let fx = Fixture::new();
    let before = fx.catalog_calls();
    fx.new_session(&fx.linked);
    fx.barrier();
    // Finding the session's project and listing its worktrees, then the
    // barrier's two: no other project is listed, and the session's
    // directory isn't loaded again once the Index sees it.
    assert_eq!(fx.catalog_calls() - before, 2 + 2);
}

#[test]
fn startup_lists_each_project_once() {
    let mut fx = Fixture::new();
    fx.new_session(&fx.linked);
    fx.new_session(&fx.linked.join("sub"));
    fx.new_session(&fx.roots[0]);
    fx.live.kill9();
    fs::remove_file(&fx.log).unwrap();
    fx.live.start();
    // Startup loads both projects, then each session's directory; the
    // barrier follows them.
    wait_until("both projects to be listed", || {
        fs::read_to_string(&fx.log)
            .is_ok_and(|log| log.lines().filter(|l| l.contains("worktree list")).count() >= 2)
    });
    fx.barrier();
    assert_eq!(fx.catalog_calls(), 2 * 2 + 2);
}

#[test]
fn a_repository_nested_in_a_listed_worktree_is_its_own_project() {
    let mut fx = Fixture::new();
    let nested = fx.linked.join("sub").join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    git(
        &nested,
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
    fx.new_session(&nested);
    fx.live.kill9();
    fx.live.start();
    let projects = |fx: &Fixture| -> Vec<String> {
        let db = fx.live.env.db();
        let mut stmt = db
            .prepare("SELECT root FROM projects ORDER BY root")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    fx.barrier();
    let mut want: Vec<String> = [&fx.roots[0], &fx.roots[1], &nested]
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    want.sort();
    assert_eq!(projects(&fx), want);
}

#[test]
fn asking_for_a_listed_worktrees_project_lists_nothing_again() {
    let fx = Fixture::new();
    let project_of = |path: &Path| match fx.live.ctl(Ctl::ProjectOf { path: path.into() }) {
        Response::ProjectIs { project_id } => project_id,
        other => panic!("{other:?}"),
    };
    // The diff stat of a worktree reads its index's path.
    let diff_stats = |dir: &Path| {
        let needle = format!("-C {} rev-parse ", dir.display());
        fs::read_to_string(&fx.log).map_or(0, |log| {
            log.lines()
                .filter(|l| l.contains(&needle) && l.contains("--git-path index"))
                .count()
        })
    };
    // The fixture's own loads have had their stats read.
    wait_until("the fixture's diff stats", || diff_stats(&fx.roots[1]) == 1);
    let before = fx.catalog_calls();
    let stats_before = diff_stats(&fx.roots[0]) + diff_stats(&fx.linked);

    let project = project_of(&fx.roots[0]);
    for _ in 0..10 {
        assert_eq!(project_of(&fx.linked), project);
        assert_eq!(project_of(&fx.linked.join("sub")), project);
        assert_eq!(project_of(&fx.roots[0]), project);
    }
    fx.barrier();
    // Stats are read in the order loads queue them, so the barrier's come
    // after any the lookups queued.
    wait_until("the barrier's diff stats", || diff_stats(&fx.roots[1]) == 2);
    assert_eq!(fx.catalog_calls() - before, 2, "only the barrier's");
    assert_eq!(
        diff_stats(&fx.roots[0]) + diff_stats(&fx.linked),
        stats_before
    );

    // A worktree made behind chasmd's back is listed once its project's
    // watch notices it, and then asking for it lists nothing again.
    let added = fx.linked.with_file_name("a-new");
    git(
        &fx.roots[0],
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "new",
            added.to_str().unwrap(),
        ],
    );
    // Stats are read only for listed worktrees. The watch can list the
    // project more than once: the diff thread may probe for a stale listing
    // before the reload. The barrier waits out any load already asked for.
    wait_until("the watch to list the new worktree", || {
        diff_stats(&added) > 0
    });
    fx.barrier();
    let before = fx.catalog_calls();
    assert_eq!(project_of(&added), project);
    assert_eq!(project_of(&added), project);
    assert_eq!(fx.catalog_calls() - before, 0);
}

/// An agent writing moves no branch, so a refresh of what it wrote asks git
/// for the files alone, and not again where the branch started.
#[test]
fn a_file_written_asks_git_nothing_of_the_branches() {
    let f = Fixture::new();
    let mut app = App::new(&f.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the index", |app| app.store.get(index).is_some());
    let project = match f.live.ctl(Ctl::ProjectAdd {
        path: f.roots[0].clone(),
        name: None,
    }) {
        Response::ProjectAdded { project_id, .. } => chasm_protocol::ProjectId(project_id),
        other => panic!("{other:?}"),
    };
    let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
    let commit = [&commit[..], &["--allow-empty", "-m", "c"]].concat();
    git(&f.linked, &commit);
    let worktree = chasm_protocol::WorktreeRef {
        project,
        path: f.linked.to_str().unwrap().to_owned(),
    };
    let mut refresh = || {
        // The events of what was written before are in.
        std::thread::sleep(std::time::Duration::from_millis(1500));
        fs::write(&f.log, "").unwrap();
        for what in [
            FetchReq::Changes {
                worktree: worktree.clone(),
                scope: chasm_protocol::ChangeScope::Branch {},
                turns_of: None,
                ignore_whitespace: false,
            },
            FetchReq::WorktreeHistory {
                worktree: worktree.clone(),
                session: None,
            },
        ] {
            app.fetch(what).unwrap();
        }
        let log = fs::read_to_string(&f.log).unwrap();
        let asks = |line: &&str| {
            ["show-ref", "symbolic-ref", "merge-base", " log "]
                .iter()
                .any(|sub| line.contains(sub))
        };
        log.lines()
            .filter(asks)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_ne!(refresh(), Vec::<String>::new(), "read once");
    fs::write(f.linked.join("new"), "1").unwrap();
    assert_eq!(refresh(), Vec::<String>::new());
    git(&f.linked, &commit);
    assert_ne!(refresh(), Vec::<String>::new(), "a branch moved");
}
