use std::fs;
use std::path::Path;

use super::*;

fn tools() -> Tools {
    Tools {
        git: "git".into(),
        env: vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
            ("HOME".into(), "/nonexistent".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ],
        lease: None,
        worktree: Default::default(),
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = tools()
        .command(Path::new("git"))
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(dir: &Path, path: &str) -> Option<String> {
    fs::read_to_string(dir.join(path)).ok()
}

/// A repository with a commit, a staged change, an unstaged one on the
/// same file, an untracked file and an ignored one.
fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    write(dir, ".gitignore", "ignored.txt\n");
    write(dir, "a.txt", "a1\n");
    write(dir, "b.txt", "b1\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "one"]);
    write(dir, "a.txt", "a staged\n");
    git(dir, &["add", "a.txt"]);
    write(dir, "a.txt", "a unstaged\n");
    write(dir, "sub/untracked.txt", "u\n");
    write(dir, "ignored.txt", "i1\n");
    tmp
}

const REF: &str = "refs/chasm/checkpoints/s/one";

#[test]
fn restore_puts_files_and_index_back_and_leaves_ignored_files() {
    let tmp = repo();
    let dir = tmp.path();
    let status = git(dir, &["status", "--porcelain"]);
    let cp = capture(&tools(), &dir.join("sub"), REF, 1_000).unwrap();
    assert!(cp.head.is_some());
    // The agent's turns: edits, a deletion, new files, a commit, and an
    // ignored file changing.
    write(dir, "a.txt", "a agent\n");
    fs::remove_file(dir.join("b.txt")).unwrap();
    write(dir, "new/made.txt", "new\n");
    write(dir, "sub/untracked.txt", "u2\n");
    write(dir, "ignored.txt", "i2\n");
    write(dir, "c.txt", "c\n");
    git(dir, &["add", "c.txt"]);
    git(dir, &["commit", "-q", "-m", "two"]);

    let preview = preview(&tools(), dir, &cp).unwrap();
    let mut paths = preview.paths.clone();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            ('A', "b.txt".to_owned()),
            ('D', "c.txt".to_owned()),
            ('D', "new/made.txt".to_owned()),
            ('M', "a.txt".to_owned()),
            ('M', "sub/untracked.txt".to_owned()),
        ]
    );
    assert_eq!(preview.commits_since, 1);
    assert!(!preview.head_elsewhere);

    let undo_ref = "refs/chasm/checkpoints/s/undo-1";
    let undo = restore(&tools(), dir, &cp, undo_ref, 2_000).unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a unstaged\n"));
    assert_eq!(read(dir, "b.txt").as_deref(), Some("b1\n"));
    assert_eq!(read(dir, "sub/untracked.txt").as_deref(), Some("u\n"));
    assert_eq!(read(dir, "new/made.txt"), None);
    assert!(!dir.join("new").exists(), "the emptied directory goes");
    assert_eq!(read(dir, "c.txt"), None);
    assert_eq!(read(dir, "ignored.txt").as_deref(), Some("i2\n"));
    // HEAD stays; against the checkpoint's HEAD the status is as it was.
    assert_eq!(git(dir, &["log", "--format=%s", "-1"]).trim(), "two");
    git(dir, &["reset", "-q", "--soft", "HEAD~1"]);
    git(dir, &["read-tree", &cp.index_tree]);
    assert_eq!(git(dir, &["status", "--porcelain"]), status);
    assert_eq!(git(dir, &["cat-file", "-p", ":a.txt"]), "a staged\n");

    // The undo checkpoint puts the agent's files back.
    git(dir, &["reset", "-q", "--soft", &undo.head.clone().unwrap()]);
    restore(
        &tools(),
        dir,
        &undo,
        "refs/chasm/checkpoints/s/undo-2",
        3_000,
    )
    .unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a agent\n"));
    assert_eq!(read(dir, "new/made.txt").as_deref(), Some("new\n"));
    assert_eq!(read(dir, "b.txt"), None);
}

/// A capture taken again, as for a prompt whose dispatch was retried
/// after other turns ran, holds the files as they are then.
#[test]
fn a_second_capture_replaces_the_first() {
    let tmp = repo();
    let dir = tmp.path();
    let first = capture(&tools(), dir, REF, 1_000).unwrap();
    write(dir, "a.txt", "later\n");
    let again = capture(&tools(), dir, REF, 2_000).unwrap();
    assert_ne!(first.work_tree, again.work_tree);
    assert_eq!(load(&tools(), dir, REF).unwrap(), Some(again));
    // A snapshot names nothing until published.
    write(dir, "a.txt", "later still\n");
    let unpublished = snapshot(&tools(), dir, REF, 3_000).unwrap();
    assert_ne!(load(&tools(), dir, REF).unwrap(), Some(unpublished.clone()));
    publish(&tools(), dir, &unpublished).unwrap();
    assert_eq!(load(&tools(), dir, REF).unwrap(), Some(unpublished));
}

#[test]
fn a_repository_with_no_commit_checkpoints_too() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    write(dir, "a.txt", "a\n");
    let cp = capture(&tools(), dir, REF, 1_000).unwrap();
    assert_eq!(cp.head, None);
    write(dir, "a.txt", "b\n");
    write(dir, "b.txt", "b\n");
    restore(&tools(), dir, &cp, "refs/chasm/checkpoints/s/u", 2_000).unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a\n"));
    assert_eq!(read(dir, "b.txt"), None);
    assert_eq!(git(dir, &["status", "--porcelain"]), "?? a.txt\n");
}

#[test]
fn a_repository_without_a_worktree_here_is_not_git() {
    let tmp = repo();
    git(tmp.path(), &["init", "-q", "--bare", "bare"]);
    let outside = tempfile::tempdir().unwrap();
    for dir in [
        tmp.path().join("bare"),
        tmp.path().join(".git"),
        outside.path().to_owned(),
    ] {
        assert_eq!(
            capture(&tools(), &dir, REF, 0),
            Err(Unavailable::NotGit),
            "{dir:?}"
        );
    }
}

#[test]
fn a_worktree_with_conflicts_has_no_checkpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    let commit = |text: &str| {
        write(dir, "a.txt", text);
        write(dir, "é.txt", text);
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", text]);
    };
    commit("base\n");
    git(dir, &["branch", "other"]);
    commit("main\n");
    git(dir, &["checkout", "-q", "other"]);
    commit("other\n");
    let merge = tools()
        .command(Path::new("git"))
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "merge", "main"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let mut paths = match capture(&tools(), dir, REF, 0) {
        Err(Unavailable::Conflicted { paths }) => paths,
        other => panic!("{other:?}"),
    };
    paths.sort();
    assert_eq!(paths, ["a.txt", "é.txt"]);
    assert_eq!(load(&tools(), dir, REF), Ok(None));
    // Resolved, though the merge isn't committed.
    write(dir, "a.txt", "both\n");
    git(dir, &["add", "."]);
    capture(&tools(), dir, REF, 0).unwrap();
}

#[test]
fn list_and_delete() {
    let tmp = repo();
    let dir = tmp.path();
    capture(&tools(), dir, REF, 5_000).unwrap();
    capture(&tools(), dir, "refs/chasm/checkpoints/s/two", 6_000).unwrap();
    capture(&tools(), dir, "refs/chasm/checkpoints/t/one", 7_000).unwrap();
    let mut s = list(&tools(), dir, "refs/chasm/checkpoints/s/").unwrap();
    s.sort();
    assert_eq!(
        s,
        vec![
            (REF.to_owned(), 5_000),
            ("refs/chasm/checkpoints/s/two".to_owned(), 6_000)
        ]
    );
    delete(
        &tools(),
        dir,
        &[REF.to_owned(), "refs/chasm/checkpoints/s/gone".to_owned()],
    )
    .unwrap();
    assert_eq!(list(&tools(), dir, PREFIX).unwrap().len(), 2);
}

#[test]
fn a_linked_worktree_restores_its_own_index() {
    let tmp = repo();
    let main = tmp.path();
    git(main, &["stash", "-u", "-q"]);
    let linked = tempfile::tempdir().unwrap();
    let path = linked.path().join("wt");
    git(
        main,
        &["worktree", "add", "-q", path.to_str().unwrap(), "-b", "wt"],
    );
    write(&path, "a.txt", "wt\n");
    let cp = capture(&tools(), &path, REF, 1_000).unwrap();
    write(&path, "a.txt", "wt agent\n");
    restore(&tools(), &path, &cp, "refs/chasm/checkpoints/s/u", 2_000).unwrap();
    assert_eq!(read(&path, "a.txt").as_deref(), Some("wt\n"));
    assert_eq!(read(main, "a.txt").as_deref(), Some("a1\n"));
    // The ref is the repository's, seen from either worktree.
    assert!(load(&tools(), main, REF).unwrap().is_some());
}

/// A file the checkpoint holds that git ignores now, as it was untracked
/// and ignored since, isn't written over: no checkpoint of the files
/// found could put it back.
#[test]
fn restore_refuses_to_overwrite_a_file_ignored_since() {
    let tmp = repo();
    let dir = tmp.path();
    write(dir, "local.env", "shared\n");
    git(dir, &["add", "local.env"]);
    let cp = capture(&tools(), dir, REF, 1_000).unwrap();
    git(dir, &["rm", "-q", "--cached", "local.env"]);
    fs::write(dir.join(".git/info/exclude"), "local.env\n").unwrap();
    write(dir, "local.env", "private\n");

    let refused = restore(&tools(), dir, &cp, "refs/chasm/checkpoints/s/undo-1", 2_000);
    assert!(
        matches!(&refused, Err(Unavailable::Failed { message, .. }) if message.contains("local.env")),
        "{refused:?}"
    );
    assert_eq!(read(dir, "local.env").as_deref(), Some("private\n"));
}

/// A file the checkpoint holds where a directory is now isn't written
/// over the ignored files in that directory either, and the preview
/// says so.
#[test]
fn restore_refuses_to_replace_a_directory_holding_ignored_files() {
    let tmp = repo();
    let dir = tmp.path();
    write(dir, "build", "a file\n");
    git(dir, &["add", "build"]);
    let cp = capture(&tools(), dir, REF, 1_000).unwrap();
    git(dir, &["rm", "-q", "-f", "build"]);
    fs::write(dir.join(".git/info/exclude"), "build/local.env\n").unwrap();
    write(dir, "build/README", "tracked\n");
    git(dir, &["add", "build/README"]);
    write(dir, "build/local.env", "private\n");

    // The preview says so before a rewind is asked for.
    let previewed = preview(&tools(), dir, &cp);
    assert!(
        matches!(&previewed, Err(Unavailable::Failed { message, .. })
            if message.contains("build/local.env")),
        "{previewed:?}"
    );
    let refused = restore(&tools(), dir, &cp, "refs/chasm/checkpoints/s/undo-1", 2_000);
    assert!(
        matches!(&refused, Err(Unavailable::Failed { message, .. })
            if message.contains("build/local.env")),
        "{refused:?}"
    );
    assert_eq!(read(dir, "build/local.env").as_deref(), Some("private\n"));
}

/// A path whose file is as it was but is staged differently changes too:
/// the restore puts the index back.
#[test]
fn preview_counts_a_path_only_staged_differently() {
    let tmp = repo();
    let dir = tmp.path();
    let cp = capture(&tools(), dir, REF, 1_000).unwrap();
    // Staged since, with the file itself back as it was.
    write(dir, "a.txt", "a staged since\n");
    git(dir, &["add", "a.txt"]);
    write(dir, "a.txt", "a unstaged\n");
    // Changed in both.
    write(dir, "b.txt", "b2\n");
    git(dir, &["add", "b.txt"]);

    let preview = preview(&tools(), dir, &cp).unwrap();
    assert_eq!(
        preview.paths,
        vec![('M', "a.txt".to_owned()), ('M', "b.txt".to_owned())]
    );
    restore(&tools(), dir, &cp, "refs/chasm/checkpoints/s/undo-1", 2_000).unwrap();
    assert_eq!(git(dir, &["cat-file", "-p", ":a.txt"]), "a staged\n");
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a unstaged\n"));
}

fn clean_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    write(dir, "base.txt", "base\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "base"]);
    tmp
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn authored_paths_includes_committed_edits_and_excludes_pull_merge_rebase_checkout() {
    let t = tools();
    let remote_tmp = tempfile::tempdir().unwrap();
    let remote = remote_tmp.path();
    git(remote, &["init", "-q", "--bare", "-b", "main"]);

    let tmp = clean_repo();
    let dir = tmp.path();
    git(dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(dir, &["push", "-q", "-u", "origin", "main"]);

    // 1. HEAD unchanged -> Authored::All.
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/1", 1_000).unwrap();
    write(dir, "edit.txt", "edited\n");
    let to = capture(&t, dir, "refs/chasm/checkpoints/s/end-1", 2_000).unwrap();
    assert_eq!(
        authored_paths(&t, dir, &from, &to, 1, None).unwrap(),
        Authored::All
    );

    // 2. Agent makes TWO commits touching distinct files (exercises stdin
    //    delivery with deadline) -> both committed files included.
    let started = now_secs();
    let deadline = Some(Instant::now() + std::time::Duration::from_secs(10));
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/2", started * 1000).unwrap();
    write(dir, "committed_first.txt", "first commit\n");
    git(dir, &["add", "committed_first.txt"]);
    git(dir, &["commit", "-q", "-m", "agent commit 1"]);
    write(dir, "committed_second.txt", "second commit\n");
    git(dir, &["add", "committed_second.txt"]);
    git(dir, &["commit", "-q", "-m", "agent commit 2"]);
    let to = capture(
        &t,
        dir,
        "refs/chasm/checkpoints/s/end-2",
        (started + 1) * 1000,
    )
    .unwrap();
    let Authored::Paths(authored) = authored_paths(&t, dir, &from, &to, started, deadline).unwrap()
    else {
        panic!("expected Authored::Paths");
    };
    assert!(authored.contains("committed_first.txt"), "{authored:?}");
    assert!(authored.contains("committed_second.txt"), "{authored:?}");
    // Reset edit.txt to clean working tree for the remaining scenarios.
    fs::remove_file(dir.join("edit.txt")).unwrap();
    git(dir, &["push", "-q", "origin", "main"]);

    // 3. Fast-forward git pull -> pulled file excluded.
    let other_tmp = tempfile::tempdir().unwrap();
    let other = other_tmp.path();
    git(other, &["clone", "-q", remote.to_str().unwrap(), "."]);
    write(other, "pulled.txt", "from remote\n");
    git(other, &["add", "pulled.txt"]);
    git(other, &["commit", "-q", "-m", "upstream"]);
    git(other, &["push", "-q", "origin", "main"]);

    let started = now_secs();
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/3", started * 1000).unwrap();
    git(dir, &["pull", "-q", "--ff-only", "origin", "main"]);
    let to = capture(
        &t,
        dir,
        "refs/chasm/checkpoints/s/end-3",
        (started + 1) * 1000,
    )
    .unwrap();
    let Authored::Paths(authored) = authored_paths(&t, dir, &from, &to, started, deadline).unwrap()
    else {
        panic!("expected Authored::Paths");
    };
    assert!(
        !authored.contains("pulled.txt"),
        "fast-forward pull should be excluded: {authored:?}"
    );

    // 4. Clean merge -> merged branch file excluded; agent's own edit included.
    git(dir, &["checkout", "-q", "-b", "incoming"]);
    write(dir, "merged.txt", "from incoming\n");
    git(dir, &["add", "merged.txt"]);
    git(dir, &["commit", "-q", "-m", "incoming"]);
    git(dir, &["checkout", "-q", "main"]);
    write(dir, "main_side.txt", "main\n");
    git(dir, &["add", "main_side.txt"]);
    git(dir, &["commit", "-q", "-m", "main side"]);

    let started = now_secs();
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/4", started * 1000).unwrap();
    git(dir, &["merge", "-q", "--no-edit", "incoming"]);
    write(dir, "after_merge.txt", "mine\n");
    let to = capture(
        &t,
        dir,
        "refs/chasm/checkpoints/s/end-4",
        (started + 1) * 1000,
    )
    .unwrap();
    let Authored::Paths(authored) = authored_paths(&t, dir, &from, &to, started, deadline).unwrap()
    else {
        panic!("expected Authored::Paths");
    };
    assert!(!authored.contains("merged.txt"), "{authored:?}");
    assert!(authored.contains("after_merge.txt"), "{authored:?}");
    fs::remove_file(dir.join("after_merge.txt")).unwrap();

    // 5. Rebase onto updated branch -> upstream file excluded from intersection.
    git(dir, &["checkout", "-q", "-b", "feature"]);
    write(dir, "feature.txt", "feat\n");
    git(dir, &["add", "feature.txt"]);
    git(dir, &["commit", "-q", "-m", "feat"]);
    git(dir, &["checkout", "-q", "main"]);
    write(dir, "upstream_rebase.txt", "up\n");
    git(dir, &["add", "upstream_rebase.txt"]);
    git(dir, &["commit", "-q", "-m", "up"]);
    git(dir, &["checkout", "-q", "feature"]);

    let started = now_secs();
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/5", started * 1000).unwrap();
    git(dir, &["rebase", "-q", "main"]);
    let to = capture(
        &t,
        dir,
        "refs/chasm/checkpoints/s/end-5",
        (started + 1) * 1000,
    )
    .unwrap();
    let Authored::Paths(authored) = authored_paths(&t, dir, &from, &to, started, deadline).unwrap()
    else {
        panic!("expected Authored::Paths");
    };
    assert!(
        !authored.contains("upstream_rebase.txt"),
        "rebased upstream file should be excluded: {authored:?}"
    );

    // 6. Checkout another branch -> switched files excluded; edit after checkout included.
    let started = now_secs();
    let from = capture(&t, dir, "refs/chasm/checkpoints/s/6", started * 1000).unwrap();
    git(dir, &["checkout", "-q", "main"]);
    write(dir, "after_checkout.txt", "mine\n");
    let to = capture(
        &t,
        dir,
        "refs/chasm/checkpoints/s/end-6",
        (started + 1) * 1000,
    )
    .unwrap();
    let Authored::Paths(authored) = authored_paths(&t, dir, &from, &to, started, deadline).unwrap()
    else {
        panic!("expected Authored::Paths");
    };
    assert!(!authored.contains("feature.txt"), "{authored:?}");
    assert!(authored.contains("after_checkout.txt"), "{authored:?}");
}
