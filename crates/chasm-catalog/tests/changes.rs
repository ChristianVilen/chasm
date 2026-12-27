#![cfg(unix)]
//! A worktree's changes and patches against disposable repositories.

#![allow(clippy::disallowed_methods)]

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_catalog::changes::{self, Blobs, ChangedFile, End, Hunk, PATCH_CAP, Patch, Whitespace};
use support::Sandbox;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// `repo` with `a.txt` on main, a linked worktree `feature` branched
/// from it, and a commit main makes after.
fn diverged(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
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

/// Every file of `dir` git doesn't ignore, as a tree, as a checkpoint
/// keeps them.
fn tree(sandbox: &Sandbox, dir: &Path) -> String {
    let scratch = tempfile::tempdir().unwrap();
    let index = scratch.path().join("index");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .env_clear()
            .envs(sandbox.tools.env.iter().cloned())
            .env("GIT_INDEX_FILE", &index)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["add", "-A", "--", "."]);
    git(&["write-tree"])
}

fn names(files: &[ChangedFile]) -> Vec<(char, &str)> {
    files.iter().map(|f| (f.status, f.path.as_str())).collect()
}

fn hunks(patch: Patch) -> Vec<Hunk> {
    match patch {
        Patch::Hunks {
            hunks, truncated, ..
        } => {
            assert!(!truncated);
            hunks
        }
        other => panic!("hunks expected, got {other:?}"),
    }
}

#[test]
fn the_base_scope_holds_commits_since_the_merge_base_and_every_uncommitted_change() {
    let sandbox = Sandbox::new();
    let (_, feature) = diverged(&sandbox);
    write(&feature.join("b.txt"), "b1\nb2\n");
    sandbox.git(&feature, &["add", "b.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "b"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\n");
    sandbox.git(&feature, &["add", "a.txt"]);
    write(&feature.join("a.txt"), "one\nTWO\nthree\nfour\n");
    write(&feature.join("untracked.txt"), "u\n");
    write(&feature.join(".gitignore"), "ignored.txt\n");
    write(&feature.join("ignored.txt"), "i\n");
    let index = std::fs::read(sandbox.path("repo/.git/worktrees/feature/index")).unwrap();

    let base = changes::base(&sandbox.tools, &feature, false, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &feature,
        &base,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    // main's README commit is not in it.
    assert_eq!(
        names(&list.files),
        [
            ('A', ".gitignore"),
            ('M', "a.txt"),
            ('A', "b.txt"),
            ('A', "untracked.txt")
        ]
    );
    assert_eq!(list.files[1].lines, Some((2, 1)));

    let patch = changes::patch(
        &sandbox.tools,
        &feature,
        &base,
        &End::Live,
        "untracked.txt",
        None,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(
        hunks(patch),
        [Hunk {
            old_start: 0,
            new_start: 1,
            lines: vec!["+u".into()],
        }]
    );
    let index_after = std::fs::read(sandbox.path("repo/.git/worktrees/feature/index")).unwrap();
    assert_eq!(index, index_after, "the worktree's index is untouched");
}

#[test]
fn the_uncommitted_scope_starts_at_head() {
    let sandbox = Sandbox::new();
    let (_, feature) = diverged(&sandbox);
    write(&feature.join("b.txt"), "b\n");
    sandbox.git(&feature, &["add", "b.txt"]);
    sandbox.git(&feature, &["commit", "-q", "-m", "b"]);
    write(&feature.join("a.txt"), "one\ntwo\nthree\nfour\n");

    let head = changes::base(&sandbox.tools, &feature, true, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &feature,
        &head,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(names(&list.files), [('M', "a.txt")]);
    let patch = changes::patch(
        &sandbox.tools,
        &feature,
        &head,
        &End::Live,
        "a.txt",
        None,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(
        hunks(patch),
        [Hunk {
            old_start: 1,
            new_start: 1,
            lines: vec![
                " one".into(),
                " two".into(),
                " three".into(),
                "+four".into()
            ],
        }]
    );
}

#[test]
fn an_unborn_branch_starts_from_the_empty_tree() {
    let sandbox = Sandbox::new();
    let repo = sandbox.path("fresh");
    std::fs::create_dir(&repo).unwrap();
    sandbox.git(&repo, &["init", "-q", "-b", "main"]);
    write(&repo.join("new.txt"), "n\n");
    let base = changes::base(&sandbox.tools, &repo, false, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &base,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(names(&list.files), [('A', "new.txt")]);
}

/// A turn runs from the tree taken before it to the tree taken before the
/// next, whatever the files are now.
#[test]
fn a_turn_compares_the_trees_at_its_two_boundaries() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("a.txt"), "1\n2\n3\n");
    let before = tree(&sandbox, &repo);
    write(&repo.join("a.txt"), "1\n2\n3\n4\n");
    write(&repo.join("new.txt"), "n\n");
    let after = tree(&sandbox, &repo);
    // A later turn's edit isn't this turn's.
    write(&repo.join("later.txt"), "l\n");

    let to = End::Tree(after);
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &before,
        &to,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(names(&list.files), [('M', "a.txt"), ('A', "new.txt")]);
    let patch = changes::patch(
        &sandbox.tools,
        &repo,
        &before,
        &to,
        "a.txt",
        None,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(hunks(patch)[0].lines.last().unwrap(), "+4");

    // The latest turn ends at the files now.
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &before,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(
        names(&list.files),
        [('M', "a.txt"), ('A', "later.txt"), ('A', "new.txt")]
    );
}

#[test]
fn a_rename_is_one_file_whose_patch_holds_only_the_edit() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let body: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    write(&repo.join("old.txt"), &body);
    sandbox.git(&repo, &["add", "old.txt"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "old"]);
    sandbox.git(&repo, &["mv", "old.txt", "new.txt"]);
    write(&repo.join("new.txt"), &format!("{body}line 21\n"));

    let head = changes::base(&sandbox.tools, &repo, true, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &head,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(list.files.len(), 1);
    let file = &list.files[0];
    assert_eq!(
        (file.status, &*file.path, file.old_path.as_deref()),
        ('R', "new.txt", Some("old.txt"))
    );
    assert_eq!(file.lines, Some((1, 0)));
    let patch = changes::patch(
        &sandbox.tools,
        &repo,
        &head,
        &End::Live,
        "new.txt",
        Some("old.txt"),
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    let hunks = hunks(patch);
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].new_start, 18);
    assert_eq!(hunks[0].lines.last().unwrap(), "+line 21");
}

#[test]
fn binary_and_mode_only_files_have_no_lines() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    std::fs::write(repo.join("b.bin"), b"\0\x01bin").unwrap();
    write(&repo.join("run.sh"), "echo\n");
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "files"]);
    std::fs::write(repo.join("b.bin"), b"\0\x02bin").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(repo.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let head = changes::base(&sandbox.tools, &repo, true, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &head,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(names(&list.files), [('M', "b.bin"), ('M', "run.sh")]);
    assert_eq!(list.files[0].lines, None);
    let patch = |path| {
        changes::patch(
            &sandbox.tools,
            &repo,
            &head,
            &End::Live,
            path,
            None,
            Whitespace::Shown,
            deadline(),
        )
        .unwrap()
    };
    assert_eq!(patch("b.bin"), Patch::Binary);
    assert_eq!(patch("run.sh"), Patch::Unchanged);
}

#[test]
fn a_file_past_the_patch_cap_is_too_large_and_the_rest_still_list() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let line = "x".repeat(99);
    let big: String = (0..PATCH_CAP / 100 + 1000)
        .map(|_| format!("{line}\n"))
        .collect();
    write(&repo.join("big.txt"), &big);
    write(&repo.join("small.txt"), "s\n");

    let head = changes::base(&sandbox.tools, &repo, true, deadline()).unwrap();
    let list = changes::files(
        &sandbox.tools,
        &repo,
        &head,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert_eq!(names(&list.files), [('A', "big.txt"), ('A', "small.txt")]);
    let patch = |path| {
        changes::patch(
            &sandbox.tools,
            &repo,
            &head,
            &End::Live,
            path,
            None,
            Whitespace::Shown,
            deadline(),
        )
        .unwrap()
    };
    assert_eq!(patch("big.txt"), Patch::TooLarge);
    assert!(matches!(patch("small.txt"), Patch::Hunks { .. }));
}

/// A file that became a directory, or a directory that became a file, is
/// one type change whose patch holds only the file, live or between
/// trees; the directory's files list and read apart.
#[test]
fn a_file_swapped_with_a_directory_is_a_type_change_of_the_file_alone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("config"), "setting\n");
    std::fs::create_dir(repo.join("dir")).unwrap();
    write(&repo.join("dir/inner"), "inner\n");
    let before = tree(&sandbox, &repo);
    std::fs::remove_file(repo.join("config")).unwrap();
    std::fs::create_dir(repo.join("config")).unwrap();
    write(&repo.join("config/a"), "child\n");
    std::fs::remove_dir_all(repo.join("dir")).unwrap();
    write(&repo.join("dir"), "now a file\n");
    // A sibling sorting between the file and its directory's files.
    write(&repo.join("config.txt"), "sibling\n");
    let after = tree(&sandbox, &repo);

    for to in [End::Live, End::Tree(after)] {
        let list = changes::files(
            &sandbox.tools,
            &repo,
            &before,
            &to,
            Whitespace::Shown,
            deadline(),
        )
        .unwrap();
        assert_eq!(
            names(&list.files),
            [
                ('T', "config"),
                ('A', "config.txt"),
                ('A', "config/a"),
                ('T', "dir"),
                ('D', "dir/inner"),
            ],
            "{to:?}"
        );
        let lines = |path: &str| -> Vec<String> {
            let patch = changes::patch(
                &sandbox.tools,
                &repo,
                &before,
                &to,
                path,
                None,
                Whitespace::Shown,
                deadline(),
            );
            hunks(patch.unwrap())
                .into_iter()
                .flat_map(|h| h.lines)
                .collect()
        };
        assert_eq!(lines("config"), ["-setting"], "{to:?}");
        assert_eq!(lines("dir"), ["+now a file"], "{to:?}");
        assert_eq!(lines("config/a"), ["+child"], "{to:?}");
    }
}

/// A file renamed into a directory of its own name shows its own patch,
/// not those of the directory's other files.
#[test]
fn a_file_renamed_into_a_directory_of_its_name_has_its_own_patch() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let text: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    write(&repo.join("config"), &text);
    let before = tree(&sandbox, &repo);
    std::fs::remove_file(repo.join("config")).unwrap();
    std::fs::create_dir(repo.join("config")).unwrap();
    write(
        &repo.join("config/main"),
        &text.replace("line 1\n", "first\n"),
    );
    write(&repo.join("config/extra"), "other\n");
    let after = tree(&sandbox, &repo);

    for to in [End::Live, End::Tree(after)] {
        let list = changes::files(
            &sandbox.tools,
            &repo,
            &before,
            &to,
            Whitespace::Shown,
            deadline(),
        )
        .unwrap();
        let renamed = (list.files.iter())
            .find(|f| f.path == "config/main")
            .expect("listed");
        assert_eq!(renamed.old_path.as_deref(), Some("config"), "{to:?}");
        let patch = changes::patch(
            &sandbox.tools,
            &repo,
            &before,
            &to,
            "config/main",
            Some("config"),
            Whitespace::Shown,
            deadline(),
        );
        let lines: Vec<String> = hunks(patch.unwrap())
            .into_iter()
            .flat_map(|h| h.lines)
            .filter(|l| !l.starts_with(' '))
            .collect();
        assert_eq!(lines, ["-line 1", "+first"], "{to:?}");
    }
}

/// The deadline covers the catalog load that finds the worktree, whose
/// git is stopped once it passes.
#[test]
fn a_slow_catalog_load_runs_out_the_deadline() {
    use std::os::unix::fs::PermissionsExt;
    let mut sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let real = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let slow = sandbox.path("bin/slow-git");
    write(
        &slow,
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = worktree ] && exec sleep 30; done\nexec {} \"$@\"\n",
            real.trim()
        ),
    );
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.tools.git = slow;

    let started = Instant::now();
    let deadline = started + Duration::from_millis(300);
    let err = changes::base(&sandbox.tools, &repo, false, deadline).unwrap_err();
    assert!(err.contains("took too long"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn hidden_whitespace_counts_and_patches_only_other_changes_and_keeps_every_file() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("indent.rs"), "fn a() {\n  b();\n}\n");
    write(&repo.join("mixed.rs"), "one\n  two\nthree\n");
    write(&repo.join("run.sh"), "echo\n");
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "files"]);
    write(&repo.join("indent.rs"), "fn a() {\n    b();\n}\n");
    write(&repo.join("mixed.rs"), "one\n    two\nTHREE\n");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(repo.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let head = changes::base(&sandbox.tools, &repo, true, deadline()).unwrap();
    let list = |whitespace| {
        let list = changes::files(
            &sandbox.tools,
            &repo,
            &head,
            &End::Live,
            whitespace,
            deadline(),
        )
        .unwrap();
        (list.files.iter())
            .map(|f| (f.path.as_str().to_owned(), f.lines, f.whitespace_only))
            .collect::<Vec<_>>()
    };
    let at = |p: &str, l, w| (p.to_owned(), l, w);
    assert_eq!(
        list(Whitespace::Shown),
        [
            at("indent.rs", Some((1, 1)), false),
            at("mixed.rs", Some((2, 2)), false),
            at("run.sh", Some((0, 0)), false),
        ]
    );
    // The reindented file stays, marked; the mode-only one isn't.
    assert_eq!(
        list(Whitespace::Hidden),
        [
            at("indent.rs", Some((0, 0)), true),
            at("mixed.rs", Some((1, 1)), false),
            at("run.sh", Some((0, 0)), false),
        ]
    );

    let patch = |path, whitespace| {
        changes::patch(
            &sandbox.tools,
            &repo,
            &head,
            &End::Live,
            path,
            None,
            whitespace,
            deadline(),
        )
        .unwrap()
    };
    assert_eq!(patch("indent.rs", Whitespace::Hidden), Patch::Unchanged);
    let lines = |patch| -> Vec<String> { hunks(patch).into_iter().flat_map(|h| h.lines).collect() };
    assert_eq!(
        lines(patch("mixed.rs", Whitespace::Hidden)),
        [" one", "     two", "-three", "+THREE"]
    );
    assert_eq!(
        lines(patch("mixed.rs", Whitespace::Shown)),
        [" one", "-  two", "-three", "+    two", "+THREE"]
    );
}

/// The versions a patch compares, and how many unchanged lines are after it.
fn around(sandbox: &Sandbox, dir: &Path, patch: &Patch) -> (Option<Blobs>, u32) {
    let after = changes::lines_after(&sandbox.tools, dir, patch, deadline());
    match patch {
        Patch::Hunks { blobs, .. } => (blobs.clone(), after),
        other => panic!("hunks expected, got {other:?}"),
    }
}

#[test]
fn unchanged_lines_are_read_from_the_versions_compared() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let numbered = |n: usize| format!("  line {n}\n");
    let old: Vec<String> = (1..=60).map(numbered).collect();
    // The last line has no line break.
    write(&repo.join("f.txt"), old.concat().trim_end());
    write(&repo.join("short.txt"), "one\ntwo\nthree\n");
    write(&repo.join("gone.txt"), "gone\n");
    write(&repo.join("was.txt"), &old.concat());
    sandbox.git(&repo, &["add", "."]);
    sandbox.git(&repo, &["commit", "-q", "-m", "files"]);
    let mut new = old.clone();
    new[29] = "changed\n".into();
    // Another indent, which hidden whitespace has in the lines unchanged.
    new[9] = "      line 10\n".into();
    write(&repo.join("f.txt"), new.concat().trim_end());
    write(&repo.join("short.txt"), "one\nTWO\nthree\n");
    write(&repo.join("fresh.txt"), "fresh\n");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    sandbox.git(&repo, &["mv", "was.txt", "now.txt"]);
    write(&repo.join("now.txt"), &new.concat());

    let head = changes::base(&sandbox.tools, &repo, true, deadline()).unwrap();
    let patch = |path, old_path, whitespace| {
        changes::patch(
            &sandbox.tools,
            &repo,
            &head,
            &End::Live,
            path,
            old_path,
            whitespace,
            deadline(),
        )
        .unwrap()
    };
    let shown = patch("f.txt", None, Whitespace::Shown);
    let (blobs, after) = around(&sandbox, &repo, &shown);
    let blobs = blobs.expect("both sides have the file");
    // The last hunk ends at line 33.
    assert_eq!(after, 27);
    let lines = |start, count| {
        changes::old_lines(&sandbox.tools, &repo, &blobs.old, start, count, deadline()).unwrap()
    };
    assert_eq!(lines(34, 2), ["  line 34", "  line 35"]);
    assert_eq!(lines(59, 20), ["  line 59", "  line 60"]);
    // The whole scope's diff tells the same.
    let scope = changes::scope_diff(
        &sandbox.tools,
        &repo,
        &head,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(scope.patch("f.txt", None), Some(shown));

    // With whitespace hidden, the lines are as they are now.
    let quiet = patch("f.txt", None, Whitespace::Hidden);
    assert_eq!(around(&sandbox, &repo, &quiet), (Some(blobs.clone()), 27));
    let kept = |start, count| {
        changes::kept_lines(
            &sandbox.tools,
            &repo,
            (&head, &End::Live),
            ("f.txt", None),
            &blobs,
            start,
            count,
            deadline(),
        )
        .unwrap()
    };
    let now = ["  line 9", "      line 10", "  line 11"].map(str::to_owned);
    assert_eq!(kept(9, 3), Some(now.to_vec()));
    // Changed since, they are of another version.
    write(&repo.join("f.txt"), "all else\n");
    assert_eq!(kept(9, 3), None);
    assert_eq!(lines(34, 1), ["  line 34"]);

    // Renamed, the version before is that of the old path.
    let renamed = patch("now.txt", Some("was.txt"), Whitespace::Shown);
    let (blobs, after) = around(&sandbox, &repo, &renamed);
    assert_eq!((blobs.is_some(), after), (true, 27));
    // Nothing is after a hunk that ends with the file.
    let short = patch("short.txt", None, Whitespace::Shown);
    let (blobs, after) = around(&sandbox, &repo, &short);
    assert_eq!((blobs.is_some(), after), (true, 0));
    // A file only one side has shows whole.
    for path in ["fresh.txt", "gone.txt"] {
        let whole = patch(path, None, Whitespace::Shown);
        assert_eq!(around(&sandbox, &repo, &whole), (None, 0), "{path}");
    }
}

/// Timing of a scope's list and of each file's patch on a seeded
/// repository, printed rather than asserted:
/// `scripts/nextest --target-dir target/test -p chasm-catalog --test changes --run-ignored ignored-only -E 'test(timing)' --no-capture`.
#[test]
#[ignore = "timing, not a check"]
fn timing_of_a_scopes_list_and_patches() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let tracked = 3000;
    for i in 0..tracked {
        let dir = repo.join(format!("src/d{}", i % 60));
        std::fs::create_dir_all(&dir).unwrap();
        let body: String = (0..40).map(|l| format!("line {l} of file {i}\n")).collect();
        write(&dir.join(format!("f{i}.rs")), &body);
    }
    sandbox.git(&repo, &["add", "-A"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "base"]);
    let base = sandbox.git(&repo, &["rev-parse", "HEAD"]);
    let base = base.trim();
    let mut paths = Vec::new();
    for i in 0..40 {
        let path = format!("src/d{}/f{}.rs", i % 60, i);
        let large = i % 10 == 0;
        let body: String = (0..if large { 20_000 } else { 60 })
            .map(|l| format!("changed {l} of file {i}\n"))
            .collect();
        write(&repo.join(&path), &body);
        paths.push(path);
    }
    for i in 0..5 {
        let path = format!("new{i}.txt");
        write(&repo.join(&path), &"fresh\n".repeat(200));
        paths.push(path);
    }
    let time = |what: &str, mut run: Box<dyn FnMut() + '_>| {
        run();
        let start = Instant::now();
        let rounds = 5;
        for _ in 0..rounds {
            run();
        }
        println!("{what}: {:?}", start.elapsed() / rounds);
    };
    let tools = &sandbox.tools;
    time(
        "live list",
        Box::new(|| {
            changes::files(
                tools,
                &repo,
                base,
                &End::Live,
                Whitespace::Shown,
                deadline(),
            )
            .unwrap();
        }),
    );
    for path in [&paths[1], &paths[0], &paths[41]] {
        time(
            &format!("live patch {path}"),
            Box::new(|| {
                changes::patch(
                    tools,
                    &repo,
                    base,
                    &End::Live,
                    path,
                    None,
                    Whitespace::Shown,
                    deadline(),
                )
                .unwrap();
            }),
        );
    }
    sandbox.git(&repo, &["add", "-A"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "work"]);
    let head = sandbox.git(&repo, &["rev-parse", "HEAD"]);
    let end = End::Tree(head.trim().to_owned());
    time(
        "tree list",
        Box::new(|| {
            changes::files(tools, &repo, base, &end, Whitespace::Shown, deadline()).unwrap();
        }),
    );
    for path in [&paths[1], &paths[0]] {
        time(
            &format!("tree patch {path}"),
            Box::new(|| {
                changes::patch(
                    tools,
                    &repo,
                    base,
                    &end,
                    path,
                    None,
                    Whitespace::Shown,
                    deadline(),
                )
                .unwrap();
            }),
        );
    }
}

/// A file's patch cut out of the whole scope's diff is the patch git gives
/// for the file alone, for every kind of change.
#[test]
fn a_patch_cut_from_the_whole_diff_is_the_one_read_alone() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("edit.txt"), "one\ntwo\nthree\n");
    write(&repo.join("gone.txt"), "bye\n");
    write(&repo.join("moved.txt"), "a\nb\nc\nd\ne\nf\ng\nh\n");
    write(&repo.join("with space.txt"), "x\n");
    write(&repo.join("mode.sh"), "echo\n");
    write(&repo.join("bin.dat"), "\0\u{1}\u{2}");
    write(&repo.join("swap"), "a file\n");
    sandbox.git(&repo, &["add", "-A"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "base"]);
    let base = sandbox.git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    write(&repo.join("edit.txt"), "one\n2\nthree\nfour\n");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    std::fs::rename(repo.join("moved.txt"), repo.join("renamed.txt")).unwrap();
    write(&repo.join("with space.txt"), "y\n");
    std::process::Command::new("chmod")
        .args(["+x"])
        .arg(repo.join("mode.sh"))
        .status()
        .unwrap();
    write(&repo.join("bin.dat"), "\0\u{3}\u{4}\u{5}");
    write(&repo.join("fresh.txt"), "new\nfile\n");
    write(&repo.join("odd\"name.txt"), "quoted\n");
    std::fs::remove_file(repo.join("swap")).unwrap();
    std::fs::create_dir(repo.join("swap")).unwrap();
    write(&repo.join("swap/inside.txt"), "now a directory\n");

    let ends = {
        sandbox.git(&repo, &["add", "-A"]);
        let tree = sandbox.git(&repo, &["write-tree"]).trim().to_owned();
        sandbox.git(&repo, &["reset", "-q"]);
        [End::Live, End::Tree(tree)]
    };
    for end in &ends {
        for whitespace in [Whitespace::Shown, Whitespace::Hidden] {
            let list =
                changes::files(&sandbox.tools, &repo, &base, end, whitespace, deadline()).unwrap();
            assert!(list.files.len() >= 9, "{:?}", names(&list.files));
            let whole =
                changes::scope_diff(&sandbox.tools, &repo, &base, end, whitespace, deadline())
                    .unwrap()
                    .expect("small");
            let mut cut = 0;
            for file in &list.files {
                let alone = changes::patch(
                    &sandbox.tools,
                    &repo,
                    &base,
                    end,
                    &file.path,
                    file.old_path.as_deref(),
                    whitespace,
                    deadline(),
                )
                .unwrap();
                match whole.patch(&file.path, file.old_path.as_deref()) {
                    Some(from_whole) => {
                        assert_eq!(from_whole, alone, "{} ({end:?})", file.path);
                        cut += 1;
                    }
                    // Only a path git quotes is read alone.
                    None => assert!(file.path.contains('"'), "{}", file.path),
                }
            }
            assert!(cut >= 8, "{cut}");
        }
    }
}

/// A scope whose diff is more than [`changes::SCOPE_CAP`] isn't cut up.
#[test]
fn a_scope_diff_past_the_cap_is_not_kept() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    write(&repo.join("a.txt"), "a\n");
    sandbox.git(&repo, &["add", "-A"]);
    sandbox.git(&repo, &["commit", "-q", "-m", "base"]);
    let base = sandbox.git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let line = "x".repeat(900) + "\n";
    for i in 0..4 {
        write(&repo.join(format!("big{i}.txt")), &line.repeat(5000));
    }
    let whole = changes::scope_diff(
        &sandbox.tools,
        &repo,
        &base,
        &End::Live,
        Whitespace::Shown,
        deadline(),
    )
    .unwrap();
    assert!(whole.is_none());
}
