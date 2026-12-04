//! End-to-end against the installed workmux. Skipped, with a note on stderr,
//! when no workmux with `--headless` is on PATH.

mod support;

use std::path::PathBuf;
use std::time::Duration;

use chasm_catalog::{Catalog, CreateRequest, FailureKind, create_worktree, list_worktrees};
use support::Sandbox;

/// A sandbox whose tools use the real workmux, or `None` when unavailable.
fn real_workmux() -> Option<Sandbox> {
    let mut sandbox = Sandbox::new();
    let help = std::process::Command::new("workmux")
        .args(["add", "--help"])
        .env_clear()
        .envs(sandbox.tools.env.iter().cloned())
        .output();
    let Ok(help) = help else {
        eprintln!("skipped: no workmux on PATH");
        return None;
    };
    if !String::from_utf8_lossy(&help.stdout).contains("--headless") {
        eprintln!("skipped: no workmux with --headless on PATH");
        return None;
    }
    sandbox.tools.workmux = PathBuf::from("workmux");
    Some(sandbox)
}

fn setup(sandbox: &Sandbox, post_create: &str) -> Catalog {
    let repo = sandbox.repo();
    std::fs::write(
        repo.join(".workmux.yaml"),
        format!("post_create:\n  - {post_create:?}\n"),
    )
    .unwrap();
    Catalog::load(&sandbox.tools, &repo).unwrap()
}

fn request(branch: &str) -> CreateRequest<'_> {
    CreateRequest {
        branch,
        base: None,
        name: None,
        timeout: Duration::from_secs(60),
    }
}

#[test]
fn creates_a_worktree_and_reports_hook_output() {
    let Some(sandbox) = real_workmux() else {
        return;
    };
    let catalog = setup(&sandbox, "echo hook-out; echo hook-err >&2");

    let created = create_worktree(&sandbox.tools, &catalog.project, &request("feature/x"))
        .unwrap_or_else(|failure| panic!("{failure}\n{}", failure.log.text));
    assert_eq!(created.branch, "feature/x");
    assert_eq!(created.post_create_hooks_run, 1);
    assert!(created.worktree_path.is_dir());
    assert!(
        created.log.text.contains("hook-out"),
        "{}",
        created.log.text
    );
    assert!(
        created.log.text.contains("hook-err"),
        "{}",
        created.log.text
    );

    let worktrees = list_worktrees(&sandbox.tools, &catalog.project).unwrap();
    let path = &created.worktree_path;
    let listed = worktrees
        .iter()
        .find(|w| &w.path == path)
        .expect("created worktree listed");
    assert_eq!(listed.branch_name(), Some("feature/x"));
}

#[test]
fn failing_post_create_hook_returns_its_output() {
    let Some(sandbox) = real_workmux() else {
        return;
    };
    let catalog = setup(&sandbox, "echo marker-before-failure; exit 7");

    let failure =
        create_worktree(&sandbox.tools, &catalog.project, &request("doomed")).unwrap_err();
    assert!(
        matches!(failure.kind, FailureKind::Exited(_)),
        "{failure:?}"
    );
    assert!(
        // workmux's error chain quotes the hook command, so only a line of
        // its own shows the hook's output came through.
        failure
            .log
            .text
            .lines()
            .any(|line| line == "marker-before-failure"),
        "{}",
        failure.log.text
    );
    assert!(
        failure.log.text.contains("exit code 7"),
        "{}",
        failure.log.text
    );

    // workmux rolls the worktree back when a hook fails.
    let worktrees = list_worktrees(&sandbox.tools, &catalog.project).unwrap();
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
}
