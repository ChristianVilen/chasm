//! Worktree diff stats against disposable repositories.

#![allow(clippy::disallowed_methods)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use chasm_catalog::{Catalog, DiffStat, Tools, WorktreeStat};
use support::Sandbox;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Each worktree's branch stat.
fn stats(tools: &Tools, repo: &Path) -> Vec<Option<DiffStat>> {
    split(tools, repo)
        .iter()
        .map(|s| s.map(|s| s.branch))
        .collect()
}

fn split(tools: &Tools, repo: &Path) -> Vec<Option<WorktreeStat>> {
    Catalog::load(tools, repo)
        .unwrap()
        .diff_stats(tools, TIMEOUT)
}

fn stat(files: u64, added: u64, deleted: u64) -> Option<DiffStat> {
    Some(DiffStat {
        files,
        added,
        deleted,
    })
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// `repo` with a three-line `a.txt` on main and a linked worktree `feature`
/// branched from it, after which main moves on.
fn diverged(sandbox: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    let repo = sandbox.repo();
    write(&repo.join("a.txt"), "one\ntwo\nthree\n");
    sandbox.git(&repo, &["add", "a.txt"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "a"]);
    sandbox.git(
        &repo,
        &["worktree", "add", "-q", "../feature", "-b", "feature"],
    );
    write(&repo.join("README"), "fixture\nmain only\n");
    sandbox.git(&repo, &["commit", "-q", "-am", "main moves on"]);
    (repo, sandbox.path("feature"))
}

#[test]
fn linked_worktree_counts_commits_staged_unstaged_and_untracked_since_the_merge_base() {
    let sandbox = Sandbox::new();
    let (repo, feature) = diverged(&sandbox);
    assert_eq!(stats(&sandbox.tools, &repo), [stat(0, 0, 0), stat(0, 0, 0)]);

    write(&feature.join("b.txt"), "b1\nb2\n");
    sandbox.git(&feature, &["add", "b.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "b"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\n");
    sandbox.git(&feature, &["add", "a.txt"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\nfour\n");
    write(&feature.join("untracked.txt"), "u1\nu2\n");

    // b.txt +2; a.txt +2 -1; untracked.txt +2. main's README commit is not
    // in the diff.
    assert_eq!(stats(&sandbox.tools, &repo)[1], stat(3, 6, 1));
}

#[test]
fn main_checkout_counts_staged_unstaged_and_untracked_against_head() {
    let sandbox = Sandbox::new();
    let (repo, _) = diverged(&sandbox);
    write(&repo.join("new.txt"), "n\n");
    sandbox.git(&repo, &["add", "new.txt"]);
    write(&repo.join("a.txt"), "one\nthree\n");
    std::fs::create_dir(repo.join("dir")).unwrap();
    write(&repo.join("dir/*glob"), "g1\ng2\n");
    write(&repo.join(".git/info/exclude"), "ignored.txt\n");
    write(&repo.join("ignored.txt"), "i\n");
    sandbox.git(&repo, &["init", "-q", "nested"]);
    write(&repo.join("nested/inner.txt"), "x\n");

    // new.txt +1; a.txt -1; dir/*glob +2. Ignored files and nested
    // repositories don't count.
    assert_eq!(stats(&sandbox.tools, &repo)[0], stat(3, 3, 1));
    // Untracked files were added to a copy of the index, not the index.
    assert_eq!(
        sandbox.git(&repo, &["diff", "--cached", "--name-only"]),
        "new.txt\n"
    );
}

#[test]
fn detached_worktree_counts_against_the_merge_base() {
    let sandbox = Sandbox::new();
    let (repo, _) = diverged(&sandbox);
    sandbox.git(
        &repo,
        &["worktree", "add", "-q", "--detach", "../detached", "HEAD~1"],
    );
    let detached = sandbox.path("detached");
    write(&detached.join("c.txt"), "c\n");
    sandbox.git(&detached, &["add", "c.txt"]);
    sandbox.git(&detached, &["commit", "-q", "-m", "c"]);
    write(&detached.join("a.txt"), "one\ntwo\n");

    let catalog = Catalog::load(&sandbox.tools, &repo).unwrap();
    let stats = catalog.diff_stats(&sandbox.tools, TIMEOUT);
    let i = catalog
        .worktrees
        .iter()
        .position(|w| w.path == std::fs::canonicalize(&detached).unwrap())
        .unwrap();
    assert!(catalog.worktrees[i].detached);
    assert_eq!(
        stats[i].unwrap().branch,
        DiffStat {
            files: 2,
            added: 1,
            deleted: 1
        }
    );
}

#[test]
fn renames_count_once_and_binary_files_add_no_lines() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("blob.bin"), "a\0b");
    sandbox.git(&repo, &["add", "blob.bin"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "blob"]);
    sandbox.git(&repo, &["mv", "README", "README.md"]);
    write(&repo.join("blob.bin"), "a\0c");

    assert_eq!(stats(&sandbox.tools, &repo)[0], stat(2, 0, 0));
}

#[test]
fn stat_only_changes_are_clean_and_leave_the_index_alone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let index = repo.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    // Same content, new mtime: only a refreshed index knows it is clean.
    let readme = std::fs::File::options()
        .write(true)
        .open(repo.join("README"))
        .unwrap();
    readme
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();

    assert_eq!(stats(&sandbox.tools, &repo), [stat(0, 0, 0)]);
    assert_eq!(std::fs::read(&index).unwrap(), before);
    assert!(!repo.join(".git/index.lock").exists());
}

#[test]
fn unborn_head_has_no_stat() {
    let sandbox = Sandbox::new();
    let repo = sandbox.path("repo");
    std::fs::create_dir(&repo).unwrap();
    sandbox.git(&repo, &["init", "-q", "-b", "main"]);
    write(&repo.join("staged.txt"), "s\n");
    sandbox.git(&repo, &["add", "staged.txt"]);

    assert_eq!(stats(&sandbox.tools, &repo), [None]);
}

/// A git that fails, or hangs, only for `diff`.
fn stub_git(sandbox: &Sandbox, on_diff: &str) -> Tools {
    let real = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let script = sandbox.script(
        "stub-git",
        &format!(
            "for arg; do [ \"$arg\" = diff ] && {{ {on_diff}; }}; done\nexec '{}' \"$@\"\n",
            real.trim()
        ),
    );
    Tools {
        git: script,
        ..sandbox.tools.clone()
    }
}

#[test]
fn failing_git_gives_no_stat() {
    let sandbox = Sandbox::new();
    let (repo, _) = diverged(&sandbox);
    let tools = stub_git(&sandbox, "exit 1");

    assert_eq!(stats(&tools, &repo), [None, None]);
}

#[test]
fn hanging_git_is_killed_and_gives_no_stat() {
    let sandbox = Sandbox::new();
    let (repo, _) = diverged(&sandbox);
    let tools = stub_git(&sandbox, "sleep 30");
    let catalog = Catalog::load(&tools, &repo).unwrap();

    let start = Instant::now();
    let stats = catalog.diff_stats(&tools, Duration::from_millis(300));
    assert_eq!(stats, [None, None]);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_worktree_that_was_never_checked_out_has_no_stat() {
    let sandbox = Sandbox::new();
    let (repo, _) = diverged(&sandbox);
    sandbox.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "../bare-files",
            "-b",
            "bare-files",
        ],
    );
    // Its HEAD's files are absent, not deleted by the branch; a file
    // written there alone doesn't make it checked out.
    let path = sandbox.path("bare-files");
    write(&path.join("c.txt"), "c\n");
    let catalog = Catalog::load(&sandbox.tools, &repo).unwrap();
    let at = (catalog.worktrees.iter())
        .position(|w| w.path.canonicalize().unwrap() == path.canonicalize().unwrap())
        .unwrap();
    let stats = catalog.diff_stats(&sandbox.tools, TIMEOUT);
    assert_eq!(stats[at], None);
    assert_eq!(stats.iter().filter(|s| s.is_some()).count(), 2);
}

fn ds(files: u64, added: u64, deleted: u64) -> DiffStat {
    DiffStat {
        files,
        added,
        deleted,
    }
}

#[test]
fn committed_only_work_has_no_uncommitted_stat() {
    let sandbox = Sandbox::new();
    let (repo, feature) = diverged(&sandbox);
    write(&feature.join("b.txt"), "b1\nb2\n");
    sandbox.git(&feature, &["add", "b.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "b"]);
    write(&feature.join("c.txt"), "c\n");
    sandbox.git(&feature, &["add", "c.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "c"]);

    let got = split(&sandbox.tools, &repo)[1].unwrap();
    assert_eq!(
        got,
        WorktreeStat {
            branch: ds(2, 3, 0),
            uncommitted: ds(0, 0, 0),
            commits: 2,
        }
    );
}

#[test]
fn uncommitted_only_work_equals_the_branch_stat() {
    let sandbox = Sandbox::new();
    let (repo, feature) = diverged(&sandbox);
    write(&feature.join("a.txt"), "one\nTWO\nthree\n");

    let got = split(&sandbox.tools, &repo)[1].unwrap();
    assert_eq!(got.uncommitted, ds(1, 1, 1));
    assert_eq!(got.branch, got.uncommitted);
    assert_eq!(got.commits, 0);
}

#[test]
fn both_count_apart_and_the_branch_stat_holds_the_uncommitted_work() {
    let sandbox = Sandbox::new();
    let (repo, feature) = diverged(&sandbox);
    write(&feature.join("b.txt"), "b1\nb2\n");
    sandbox.git(&feature, &["add", "b.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "b"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\n");
    sandbox.git(&feature, &["add", "a.txt"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\nfour\n");

    let got = split(&sandbox.tools, &repo)[1].unwrap();
    // The commit adds b.txt (+2); the edit adds +2 -1 to a.txt.
    assert_eq!(got.uncommitted, ds(1, 2, 1));
    assert_eq!(got.branch, ds(2, 4, 1));
    assert_eq!(got.commits, 1);
}

#[test]
fn untracked_files_count_as_uncommitted() {
    let sandbox = Sandbox::new();
    let (repo, feature) = diverged(&sandbox);
    write(&feature.join("new.txt"), "n1\nn2\nn3\n");

    let got = split(&sandbox.tools, &repo)[1].unwrap();
    assert_eq!(got.uncommitted, ds(1, 3, 0));
    assert_eq!(got.commits, 0);
    // The main checkout is its own base: both stats are its edits.
    let main = split(&sandbox.tools, &repo)[0].unwrap();
    assert_eq!(main.branch, main.uncommitted);
}
