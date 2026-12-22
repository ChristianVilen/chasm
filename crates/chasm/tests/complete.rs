#![cfg(unix)]
//! What the shell's completion of `chasm` offers.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// What bash is offered for the last of `words`, in `dir`.
fn offered(dir: &Path, words: &[&str]) -> Vec<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_chasm"))
        .current_dir(dir)
        .env("COMPLETE", "bash")
        .env("_CLAP_IFS", "\n")
        .env("_CLAP_COMPLETE_INDEX", (words.len() - 1).to_string())
        .arg("--")
        .args(words)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let mut names: Vec<_> = (String::from_utf8(out.stdout).unwrap().lines())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

#[test]
fn branches_complete_from_what_was_fetched() {
    let home = tempfile::tempdir().unwrap();
    let (repo, origin) = (home.path().join("repo"), home.path().join("origin.git"));
    let at = origin.to_str().unwrap();
    git(home.path(), &["init", "-q", "--bare", at]);
    git(home.path(), &["init", "-q", "-b", "main", "repo"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&repo, &["branch", "fix-login"]);
    git(&repo, &["branch", "topic"]);
    git(&repo, &["remote", "add", "origin", at]);
    git(&repo, &["push", "-q", "origin", "main", "topic"]);
    git(&repo, &["branch", "-q", "-D", "topic"]);
    // Completing asks no remote.
    std::fs::remove_dir_all(&origin).unwrap();

    let all = ["fix-login", "main", "origin/topic"];
    let named = |words: &[&str]| {
        let mut found = offered(&repo, words);
        found.retain(|w| !w.starts_with('-'));
        found
    };
    assert_eq!(named(&["chasm", "add", ""]), all);
    assert_eq!(named(&["chasm", "worktree", "add", "fi"]), ["fix-login"]);
    assert_eq!(named(&["chasm", "add", "origin/"]), ["origin/topic"]);
    assert_eq!(
        named(&["chasm", "agent", "new", "--branch", "ori"]),
        ["origin/topic"]
    );
    assert_eq!(named(&["chasm", "add", "x", "--base", "m"]), ["main"]);
    // Outside a repository there is nothing to offer, and no error.
    let outside = tempfile::tempdir().unwrap();
    let found = offered(outside.path(), &["chasm", "add", "fi"]);
    assert_eq!(found, Vec::<String>::new());
}
