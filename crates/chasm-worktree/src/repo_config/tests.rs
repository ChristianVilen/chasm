use std::fs;
use std::sync::Barrier;

use super::*;
use crate::create::set_base;
use crate::testing::{git, repo, tools};

fn get(dir: &Path, key: &str) -> Option<String> {
    git::maybe(&tools(), dir, ["config", "--local", "--get", key]).unwrap()
}

/// Runs `write` while another process has the config locked, which lets go
/// of it a moment later.
fn while_locked<T>(dir: &Path, write: impl FnOnce() -> T) -> T {
    let lock = dir.join(".git/config.lock");
    fs::write(&lock, "").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            fs::remove_file(&lock).unwrap();
        });
        write()
    })
}

#[test]
fn writers_at_the_same_moment_all_succeed() {
    let tmp = repo(&[("a", "")]);
    let dir = tmp.path();
    git(dir, &["worktree", "add", "-q", "-b", "wt", "linked"]);
    let (linked, together) = (dir.join("linked"), Barrier::new(16));
    std::thread::scope(|s| {
        for n in 0..16 {
            let (linked, together) = (&linked, &together);
            s.spawn(move || {
                // One repository, whichever of its worktrees is named.
                let at = if n % 2 == 0 { dir } else { linked };
                together.wait();
                set_base(&tools(), at, &format!("w{n}"), &format!("b{n}")).unwrap();
            });
        }
    });
    for n in 0..16 {
        let base = get(dir, &format!("branch.w{n}.chasm-base"));
        assert_eq!(base, Some(format!("b{n}")));
    }
}

#[test]
fn another_processs_lock_is_waited_for() {
    let tmp = repo(&[("a", "")]);
    let (dir, tools) = (tmp.path(), tools());
    git(dir, &["config", "branch.w.chasm-parent-branch", "old"]);
    while_locked(dir, || set_base(&tools, dir, "w", "main")).unwrap();
    assert_eq!(get(dir, "branch.w.chasm-base").as_deref(), Some("main"));
    assert_eq!(get(dir, "branch.w.chasm-parent-branch"), None);

    let config = RepoConfig::lock(&tools, dir).unwrap();
    while_locked(dir, || config.rename_section("branch.w", "branch.x")).unwrap();
    assert_eq!(get(dir, "branch.x.chasm-base").as_deref(), Some("main"));
    while_locked(dir, || config.unset("branch.x.chasm-base", Some("^main$"))).unwrap();
    assert_eq!(get(dir, "branch.x.chasm-base"), None);
    config.set("branch.x.remote", "origin").unwrap();
    while_locked(dir, || config.remove_section("branch.x")).unwrap();
    assert_eq!(get(dir, "branch.x.remote"), None);

    // Nothing to change is no failure.
    config.unset("branch.x.remote", None).unwrap();
    config.remove_section("branch.x").unwrap();
    config.rename_section("branch.x", "branch.y").unwrap();
}

#[test]
fn a_lock_that_stays_fails_the_write_and_is_left_there() {
    let tmp = repo(&[("a", "")]);
    let lock = tmp.path().join(".git/config.lock");
    fs::write(&lock, "").unwrap();
    let e = set_base(&tools(), tmp.path(), "w", "main").unwrap_err();
    assert!(locked(&e), "{e}");
    assert!(lock.exists());
}
