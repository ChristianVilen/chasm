use super::*;
use crate::testing::{commit, git, head, read, repo, snapshot, tools, write};

const REF: &str = "refs/chasm/changes/one-discard";

fn keep_all(dir: &Path, reference: &str) -> Kept {
    let scan = scan(&tools(), dir).unwrap();
    let files: Vec<&Dirty> = scan.files.iter().collect();
    let changes = to_head(&tools(), dir, scan.head.as_deref(), &files).unwrap();
    keep(&tools(), dir, reference, changes, Some(&files), &[], 1_000).unwrap()
}

fn put_all(dir: &Path, kept: &Kept, side: Side) -> Result<(), PutError> {
    put(&tools(), dir, kept, side)
}

fn status(dir: &Path) -> String {
    git(dir, &["status", "--porcelain", "--untracked-files=all"])
}

/// A repository with every kind of change to a file.
#[cfg(unix)]
fn changed() -> tempfile::TempDir {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = repo(&[
        ("edited.txt", "1\n2\n3\n"),
        ("staged.txt", "s1\n"),
        ("both.txt", "b1\n"),
        ("deleted.txt", "d\n"),
        ("dir/removed.txt", "r\n"),
        ("old name.txt", "same\nlines\nhere\n"),
        ("mode.sh", "#!/bin/sh\n"),
        ("becomes-link", "file\n"),
        ("becomes-dir", "file\n"),
        (".gitignore", "ignored\n"),
    ]);
    let dir = tmp.path();
    symlink("edited.txt", dir.join("link")).unwrap();
    write(dir, "blob.bin", b"\0\x01\xff\r\n");
    commit(dir, "more");
    write(dir, "edited.txt", "1\ntwo\n3\n");
    write(dir, "staged.txt", "s2\n");
    git(dir, &["add", "staged.txt"]);
    write(dir, "both.txt", "b2\n");
    git(dir, &["add", "both.txt"]);
    write(dir, "both.txt", "b3\n");
    fs::remove_file(dir.join("deleted.txt")).unwrap();
    git(dir, &["rm", "-q", "dir/removed.txt"]);
    git(dir, &["mv", "old name.txt", "new \"name\".txt"]);
    fs::set_permissions(dir.join("mode.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(dir.join("becomes-link")).unwrap();
    symlink("nowhere", dir.join("becomes-link")).unwrap();
    fs::remove_file(dir.join("becomes-dir")).unwrap();
    write(dir, "becomes-dir/in.txt", "in\n");
    fs::remove_file(dir.join("link")).unwrap();
    symlink("staged.txt", dir.join("link")).unwrap();
    write(dir, "blob.bin", b"\0\x02\xfe\n");
    write(dir, "untracked/é.txt", "u\n");
    write(dir, "private.txt", "p\n");
    fs::set_permissions(dir.join("private.txt"), fs::Permissions::from_mode(0o600)).unwrap();
    write(dir, "later.txt", "later\n");
    git(dir, &["add", "-N", "later.txt"]);
    write(dir, "ignored", "i\n");
    tmp
}

#[cfg(unix)]
#[test]
fn every_kind_of_file_goes_to_head_and_comes_back() {
    let tmp = changed();
    let dir = tmp.path();
    let was = snapshot(dir);
    let kept = keep_all(dir, REF);
    assert_eq!(snapshot(dir), was, "keeping writes nothing");
    put_all(dir, &kept, Side::After).unwrap();
    assert_eq!(status(dir), "");
    assert_eq!(read(dir, "ignored").as_deref(), Some("i\n"));
    assert!(!dir.join("untracked").exists());
    assert_eq!(read(dir, "becomes-dir").as_deref(), Some("file\n"));
    let kept = load(&tools(), dir, REF).unwrap().unwrap();
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(snapshot(dir), was);
    // Again does nothing.
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(snapshot(dir), was);
}

#[cfg(unix)]
#[test]
fn the_copy_outlives_git_s_cleanup() {
    let tmp = changed();
    let dir = tmp.path();
    let was = snapshot(dir);
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    git(dir, &["reflog", "expire", "--expire=now", "--all"]);
    git(dir, &["gc", "-q", "--prune=now"]);
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(snapshot(dir), was);
}

#[test]
fn a_path_on_neither_side_stops_it_before_any_write() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "a2\n");
    write(dir, "b.txt", "b2\n");
    let kept = keep_all(dir, REF);
    write(dir, "b.txt", "newer\n");
    assert_eq!(
        put_all(dir, &kept, Side::After),
        Err(PutError::Moved(vec!["b.txt".into()]))
    );
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a2\n"));
    assert_eq!(read(dir, "b.txt").as_deref(), Some("newer\n"));
    // The same for the index alone.
    git(dir, &["add", "b.txt"]);
    write(dir, "b.txt", "b2\n");
    assert_eq!(
        put_all(dir, &kept, Side::After),
        Err(PutError::Moved(vec!["b.txt".into()]))
    );
}

#[test]
fn an_undo_leaves_newer_work_in_other_files() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "a2\n");
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    write(dir, "b.txt", "newer\n");
    write(dir, "c.txt", "new\n");
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a2\n"));
    assert_eq!(read(dir, "b.txt").as_deref(), Some("newer\n"));
    assert_eq!(read(dir, "c.txt").as_deref(), Some("new\n"));
}

#[test]
fn a_rewrite_cut_short_is_finished_by_the_next() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    let dir = tmp.path();
    for path in ["a.txt", "b.txt", "c.txt"] {
        write(dir, path, "changed\n");
    }
    let kept = keep_all(dir, REF);
    write(dir, "a.txt", "a\n");
    fs::write(beside(dir, "b.txt"), "half").unwrap();
    put_all(dir, &kept, Side::After).unwrap();
    assert_eq!(status(dir), "");
}

#[test]
fn a_failure_on_the_way_takes_the_files_back() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "a2\n");
    write(dir, "b.txt", "b2\n");
    let was = snapshot(dir);
    let mut kept = keep_all(dir, REF);
    let missing = "1".repeat(40);
    let last = kept.changes.last_mut().unwrap();
    let File::Regular { oid, .. } = &mut last.after.file else {
        panic!("{last:?}");
    };
    *oid = missing;
    let e = put_all(dir, &kept, Side::After).unwrap_err();
    assert!(matches!(e, PutError::AsWere(_)), "{e:?}");
    assert_eq!(snapshot(dir), was);
}

#[test]
fn a_new_file_in_the_way_is_never_overwritten() {
    let tmp = repo(&[("a.txt", "a\n")]);
    let dir = tmp.path();
    write(dir, "d/new.txt", "mine\n");
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    write(dir, "d", "a file now\n");
    let e = put_all(dir, &kept, Side::Before).unwrap_err();
    assert!(matches!(e, PutError::AsWere(_)), "{e:?}");
    assert_eq!(read(dir, "d").as_deref(), Some("a file now\n"));
}

#[test]
fn a_copy_is_made_once() {
    let tmp = repo(&[("a.txt", "a\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "a2\n");
    keep_all(dir, REF);
    write(dir, "a.txt", "a3\n");
    let scan = scan(&tools(), dir).unwrap();
    let files: Vec<&Dirty> = scan.files.iter().collect();
    let changes = to_head(&tools(), dir, scan.head.as_deref(), &files).unwrap();
    keep(&tools(), dir, REF, changes, None, &[], 1_000).unwrap_err();
    let kept = load(&tools(), dir, REF).unwrap().unwrap();
    assert_ne!(kept.changes[0].before, kept.changes[0].after);
    forget(&tools(), dir, REF).unwrap();
    assert_eq!(load(&tools(), dir, REF).unwrap(), None);
}

#[test]
fn bytes_no_filter_would_write_come_back() {
    let tmp = repo(&[("a.txt", "a\nb\n")]);
    let dir = tmp.path();
    git(dir, &["config", "core.autocrlf", "true"]);
    write(dir, "a.txt", "a\r\nB\nmixed\r\n");
    let was = fs::read(dir.join("a.txt")).unwrap();
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    // As a checkout writes it.
    assert_eq!(read(dir, "a.txt").as_deref(), Some("a\r\nb\r\n"));
    assert_eq!(status(dir), "");
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(fs::read(dir.join("a.txt")).unwrap(), was);
}

#[test]
fn before_the_first_commit_everything_is_new() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    write(dir, "a.txt", "a\n");
    write(dir, "b.txt", "b\n");
    git(dir, &["add", "a.txt"]);
    let was = snapshot(dir);
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    assert_eq!(status(dir), "");
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(snapshot(dir), was);
}

/// A repository with a submodule at `sub` that has two commits, at the
/// second; with the first.
fn with_submodule() -> (tempfile::TempDir, String) {
    let other = repo(&[("s.txt", "s1\n")]);
    let first = head(other.path());
    write(other.path(), "s.txt", "s2\n");
    commit(other.path(), "two");
    let tmp = repo(&[("a.txt", "a\n")]);
    let url = other.path().to_str().unwrap();
    git(tmp.path(), &["submodule", "--quiet", "add", url, "sub"]);
    commit(tmp.path(), "add submodule");
    (tmp, first)
}

#[test]
fn a_submodule_goes_back_to_its_commit_and_returns() {
    let (tmp, first) = with_submodule();
    let dir = tmp.path();
    let sub = dir.join("sub");
    let second = head(&sub);
    git(&sub, &["checkout", "-q", "-b", "work", &first]);
    let kept = keep_all(dir, REF);
    put_all(dir, &kept, Side::After).unwrap();
    assert_eq!((head(&sub), status(dir)), (second, String::new()));
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(head(&sub), first);
    assert_eq!(git(&sub, &["branch", "--show-current"]).trim(), "work");
}

#[test]
fn what_cant_be_kept_is_refused() {
    let (tmp, first) = with_submodule();
    let dir = tmp.path();
    let sub = dir.join("sub");
    let refused = |dir: &Path| {
        let scan = scan(&tools(), dir).unwrap();
        let files: Vec<&Dirty> = scan.files.iter().collect();
        to_head(&tools(), dir, scan.head.as_deref(), &files).unwrap_err()
    };
    // With changes of its own only, it isn't a change here.
    write(&sub, "s.txt", "own\n");
    assert_eq!(scan(&tools(), dir).unwrap().files, []);
    git(&sub, &["checkout", "-q", "-f", &first]);
    write(&sub, "own.txt", "own\n");
    assert!(refused(dir).contains("changes of its own"));

    let tmp = repo(&[("a.txt", "a\n")]);
    let dir = tmp.path();
    git(dir, &["init", "-q", "nested"]);
    write(dir, "nested/x.txt", "x\n");
    assert!(refused(dir).contains("a repository of its own"));
}

#[test]
fn versions_move_with_each_write() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "a2\n");
    let one = scan(&tools(), dir).unwrap();
    assert_eq!(scan(&tools(), dir).unwrap(), one);
    assert_eq!(one.branch.as_deref(), Some("main"));
    // The same length, so only times tell.
    write(dir, "a.txt", "a3\n");
    let two = scan(&tools(), dir).unwrap();
    assert_ne!(two.files[0].version, one.files[0].version);
    assert_ne!(two.version, one.version);
    git(dir, &["add", "a.txt"]);
    let three = scan(&tools(), dir).unwrap();
    assert_ne!(three.files[0].version, two.files[0].version);
    git(dir, &["switch", "-q", "-c", "other"]);
    let four = scan(&tools(), dir).unwrap();
    assert_eq!(four.files, three.files);
    assert_ne!(four.version, three.version);
}

fn hunk_back(dir: &Path, old: Option<&str>, at: (u32, u32), lines: &[&str]) -> Result<(), String> {
    let scan = scan(&tools(), dir).unwrap();
    let file = scan.files.iter().find(|f| f.file_is_there()).unwrap();
    let head = scan.head.as_deref().unwrap();
    let change = to_head(&tools(), dir, Some(head), &[file])?.remove(0);
    let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    let hunk = HunkRef {
        old_start: at.0,
        new_start: at.1,
        lines: &lines,
    };
    let change = without_hunk(&tools(), dir, head, change, old, &hunk)?;
    let kept = keep(&tools(), dir, REF, vec![change], None, &[], 0)?;
    put_all(dir, &kept, Side::After).map_err(|e| e.to_string())
}

impl Dirty {
    fn file_is_there(&self) -> bool {
        self.mode.is_some()
    }
}

#[test]
fn a_hunk_goes_back_and_the_rest_stays() {
    let tmp = repo(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "one\n2\n3\n4\n5\n6\n7\n8\nnine\nten");
    let was = snapshot(dir);
    hunk_back(dir, None, (1, 1), &["-1", "+one", " 2", " 3", " 4"]).unwrap();
    assert_eq!(
        read(dir, "a.txt").as_deref(),
        Some("1\n2\n3\n4\n5\n6\n7\n8\nnine\nten")
    );
    let kept = load(&tools(), dir, REF).unwrap().unwrap();
    put_all(dir, &kept, Side::Before).unwrap();
    assert_eq!(snapshot(dir), was);
}

#[test]
fn a_hunk_that_isnt_in_the_file_is_refused() {
    let tmp = repo(&[("a.txt", "1\n2\n3\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "one\n2\n3\n");
    let e = hunk_back(dir, None, (1, 1), &["-1", "+uno", " 2"]).unwrap_err();
    assert!(e.contains("discard the whole file"), "{e}");
    assert_eq!(read(dir, "a.txt").as_deref(), Some("one\n2\n3\n"));
}

#[test]
fn hunks_of_added_and_removed_lines_alone() {
    let tmp = repo(&[("a.txt", "1\n2\n3\n")]);
    let dir = tmp.path();
    write(dir, "a.txt", "1\nnew\n2\n3\n");
    hunk_back(dir, None, (1, 2), &["+new"]).unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("1\n2\n3\n"));
    forget(&tools(), dir, REF).unwrap();
    write(dir, "a.txt", "1\n3\n");
    hunk_back(dir, None, (2, 1), &["-2"]).unwrap();
    assert_eq!(read(dir, "a.txt").as_deref(), Some("1\n2\n3\n"));
}

#[test]
fn a_hunk_of_a_renamed_and_staged_file_keeps_the_rename() {
    let tmp = repo(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n")]);
    let dir = tmp.path();
    git(dir, &["mv", "a.txt", "b.txt"]);
    write(dir, "b.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
    git(dir, &["add", "b.txt"]);
    hunk_back(dir, Some("a.txt"), (1, 1), &["-1", "+one", " 2"]).unwrap();
    assert_eq!(status(dir), "R  a.txt -> b.txt\n");
}

#[test]
fn what_someone_wrote_since_is_left_when_the_rest_is_finished() {
    let tmp = repo(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    let dir = tmp.path();
    for path in ["a.txt", "b.txt", "c.txt"] {
        write(dir, path, "changed\n");
    }
    let kept = keep_all(dir, REF);
    write(dir, "a.txt", "a\n");
    write(dir, "b.txt", "newer\n");
    assert_eq!(
        put_rest(&tools(), dir, &kept, Side::After),
        Ok(vec!["b.txt".to_owned()])
    );
    assert_eq!(status(dir), " M b.txt\n");
    assert_eq!(read(dir, "b.txt").as_deref(), Some("newer\n"));
}
