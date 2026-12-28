//! How often chasmd asks git for a project's worktrees: a real chasmd whose
//! `git` is a wrapper logging each call.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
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
fn startup_lists_each_project_once() {
    let mut fx = Fixture::new();
    let before = fx.catalog_calls();
    fx.new_session(&fx.linked);
    fx.barrier();
    // Finding the session's project and listing its worktrees, then the
    // barrier's two: no other project is listed, and the session's
    // directory isn't loaded again once the Index sees it.
    assert_eq!(fx.catalog_calls() - before, 2 + 2);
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
