#![cfg(unix)]
//! Project resolution and worktree listing against disposable repositories.

#![allow(clippy::disallowed_methods)]

mod support;

use std::path::Path;

use chasm_catalog::{Catalog, CatalogError, list_worktrees};
use support::Sandbox;

fn canon(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap()
}

#[test]
fn resolves_same_project_from_any_path_in_the_repository() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    std::fs::create_dir_all(repo.join("src/deep")).unwrap();
    sandbox.git(
        &repo,
        &["worktree", "add", "-q", "../linked tree", "-b", "feature"],
    );
    let linked = sandbox.path("linked tree");
    std::fs::create_dir(linked.join("sub")).unwrap();
    std::os::unix::fs::symlink(&repo, sandbox.path("alias")).unwrap();

    let expected = Catalog::load(&sandbox.tools, &repo).unwrap().project;
    assert_eq!(expected.git_dir, canon(&repo.join(".git")));
    assert_eq!(expected.root, canon(&repo));
    assert_eq!(expected.name(), "repo");

    for path in [
        repo.join("src/deep"),
        repo.join("README"),
        repo.join(".git"),
        linked.clone(),
        linked.join("sub"),
        sandbox.path("alias/src"),
    ] {
        let project = Catalog::load(&sandbox.tools, &path).unwrap().project;
        assert_eq!(project, expected, "from {}", path.display());
    }
}

#[test]
fn lists_linked_detached_locked_and_prunable_worktrees() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.git(
        &repo,
        &["worktree", "add", "-q", "../with space", "-b", "feat/space"],
    );
    sandbox.git(&repo, &["worktree", "add", "-q", "--detach", "../detached"]);
    sandbox.git(
        &repo,
        &["worktree", "lock", "--reason", "on usb", "../with space"],
    );
    sandbox.git(&repo, &["worktree", "add", "-q", "../gone", "-b", "gone"]);
    std::fs::remove_dir_all(sandbox.path("gone")).unwrap();

    let catalog = Catalog::load(&sandbox.tools, &repo).unwrap();
    let worktrees = &catalog.worktrees;
    assert_eq!(worktrees.len(), 4);

    let main = &worktrees[0];
    assert_eq!(main.path, canon(&repo));
    assert_eq!(main.branch_name(), Some("main"));
    assert!(!main.detached && main.locked.is_none() && main.prunable.is_none());

    let find = |path: &Path| worktrees.iter().find(|w| w.path == path).unwrap();
    let spaced = find(&canon(&sandbox.path("with space")));
    assert_eq!(spaced.branch.as_deref(), Some("refs/heads/feat/space"));
    assert_eq!(spaced.locked.as_deref(), Some("on usb"));

    let detached = find(&canon(&sandbox.path("detached")));
    assert!(detached.detached);
    assert_eq!(detached.branch, None);
    assert_eq!(detached.head, main.head);

    // The deleted directory cannot be canonicalised, so git's path is kept.
    let gone = worktrees
        .iter()
        .find(|w| w.branch_name() == Some("gone"))
        .unwrap();
    assert!(gone.prunable.is_some());
    assert!(gone.path.ends_with("gone"));

    assert_eq!(
        &list_worktrees(&sandbox.tools, &catalog.project).unwrap(),
        worktrees
    );
}

#[test]
fn a_damaged_repository_does_not_list_the_one_around_it() {
    let sandbox = Sandbox::new();
    let outer = sandbox.repo();
    let inner = outer.join("inner");
    std::fs::create_dir(&inner).unwrap();
    sandbox.git(&inner, &["init", "-q"]);
    let project = Catalog::load(&sandbox.tools, &inner).unwrap().project;
    assert_eq!(list_worktrees(&sandbox.tools, &project).unwrap().len(), 1);

    std::fs::remove_file(inner.join(".git/HEAD")).unwrap();
    let e = list_worktrees(&sandbox.tools, &project).unwrap_err();
    assert!(e.to_string().contains("not a git repository"), "{e}");
}

#[test]
fn ignores_inherited_repository_variables() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let other = sandbox.path("other");
    std::fs::create_dir(&other).unwrap();
    sandbox.git(&other, &["init", "-q"]);
    let mut tools = sandbox.tools.clone();
    tools
        .env
        .push(("GIT_DIR".into(), other.join(".git").into()));
    tools.env.push(("GIT_WORK_TREE".into(), other.into()));

    let project = Catalog::load(&tools, &repo).unwrap().project;
    assert_eq!(project.root, canon(&repo));
}

#[test]
fn resolves_a_submodule_to_its_checkout() {
    let sandbox = Sandbox::new();
    let library = sandbox.repo();
    let host = sandbox.path("host");
    std::fs::create_dir(&host).unwrap();
    sandbox.git(&host, &["init", "-q", "-b", "main"]);
    sandbox.git(
        &host,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "-q",
            "add",
            library.to_str().unwrap(),
            "lib dir",
        ],
    );

    let catalog = Catalog::load(&sandbox.tools, &host.join("lib dir")).unwrap();
    assert_eq!(
        catalog.project.git_dir,
        canon(&host.join(".git/modules/lib dir"))
    );
    assert_eq!(catalog.project.root, canon(&host.join("lib dir")));
    assert_eq!(catalog.worktrees[0].path, catalog.project.root);
}

#[test]
fn resolves_a_file_symlink_from_its_own_directory() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let other = sandbox.path("other");
    std::fs::create_dir(&other).unwrap();
    sandbox.git(&other, &["init", "-q"]);
    std::fs::write(other.join("target"), "").unwrap();
    std::os::unix::fs::symlink(other.join("target"), repo.join("link")).unwrap();

    let project = Catalog::load(&sandbox.tools, &repo.join("link"))
        .unwrap()
        .project;
    assert_eq!(project.root, canon(&repo));
}

#[test]
fn rejects_bare_repositories_and_plain_directories() {
    let sandbox = Sandbox::new();
    let bare = sandbox.path("bare.git");
    sandbox.git(sandbox.dir.path(), &["init", "-q", "--bare", "bare.git"]);
    assert!(matches!(
        Catalog::load(&sandbox.tools, &bare),
        Err(CatalogError::Bare { .. })
    ));

    let plain = sandbox.path("plain");
    std::fs::create_dir(&plain).unwrap();
    assert!(matches!(
        Catalog::load(&sandbox.tools, &plain),
        Err(CatalogError::NotARepository { .. })
    ));
    assert!(matches!(
        Catalog::load(&sandbox.tools, &sandbox.path("missing")),
        Err(CatalogError::Io { .. })
    ));
}
