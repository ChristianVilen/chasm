#![cfg(unix)]
//! Where a pull request's lines are in a worktree, by real git.

#![allow(clippy::disallowed_methods)]

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_catalog::github::threads::Lines;
use chasm_catalog::placing::{Found, Lost, Placed, Spot, Versions, place};
use proptest::prelude::*;
use support::Sandbox;

/// Ten lines, each another.
const FILE: &str = "one\ntwo\nthree\nfour\n    five();\nsix\nseven\neight\nnine\nten\n";

/// A worktree whose branch changed `a.rs`, and the commits of its pull
/// request.
struct Pull {
    sandbox: Sandbox,
    dir: PathBuf,
    head: String,
    base: String,
}

impl Pull {
    fn new() -> Self {
        let sandbox = Sandbox::new();
        let repo = sandbox.repo();
        std::fs::write(repo.join("a.rs"), "zero\none\ntwo\nold\n").unwrap();
        sandbox.git(&repo, &["add", "."]);
        sandbox.git(&repo, &["commit", "-q", "-m", "a"]);
        let base = sandbox.git(&repo, &["rev-parse", "HEAD"]);
        sandbox.git(
            &repo,
            &["worktree", "add", "-q", "../feature", "-b", "feature"],
        );
        let dir = sandbox.path("feature");
        std::fs::write(dir.join("a.rs"), FILE).unwrap();
        sandbox.git(&dir, &["commit", "-q", "-am", "b"]);
        let head = sandbox.git(&dir, &["rev-parse", "HEAD"]);
        Self {
            dir,
            head: head.trim().to_owned(),
            base: base.trim().to_owned(),
            sandbox,
        }
    }

    /// The lines of each of `spots`, asked for by their numbers.
    fn place(&self, spots: &[Spot]) -> Vec<Result<Found, Lost>> {
        (self.placed(spots).into_iter())
            .map(|p| p.lines.map(|found| found.expect("lines asked for")))
            .collect()
    }

    fn placed(&self, spots: &[Spot]) -> Vec<Placed> {
        let versions = Versions {
            head: &self.head,
            base: &self.base,
            from: &self.base,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        place(&self.sandbox.tools, &self.dir, versions, spots, deadline).unwrap()
    }

    /// The lines `spot` is on once `a.rs` has `text`.
    fn after(&self, text: &str, spot: Spot) -> Result<(u32, u32), Lost> {
        std::fs::write(self.dir.join("a.rs"), text).unwrap();
        let found = self.place(&[spot]).remove(0)?;
        assert_eq!(found.blob, self.blob(&self.dir.join("a.rs")));
        Ok((found.first, found.last))
    }

    fn blob(&self, file: &Path) -> String {
        let id = self
            .sandbox
            .git(&self.dir, &["hash-object", file.to_str().unwrap()]);
        id.trim().to_owned()
    }
}

/// `    five();`, line 5.
fn five() -> Spot {
    Spot {
        path: "a.rs".into(),
        lines: Some(Lines {
            old: false,
            start: None,
            line: 5,
            commit: None,
            hunk: "@@ -1,4 +1,10 @@\n+four\n+    five();".into(),
        }),
    }
}

/// `old`, line 4 of the file before, which the pull request removed.
fn old() -> Spot {
    Spot {
        path: "a.rs".into(),
        lines: Some(Lines {
            old: true,
            start: None,
            line: 4,
            commit: None,
            hunk: "@@ -1,4 +1,10 @@\n two\n-old".into(),
        }),
    }
}

/// `a.rs` alone.
fn whole() -> Spot {
    Spot {
        path: "a.rs".into(),
        lines: None,
    }
}

type At = Result<Option<(u32, u32)>, Lost>;

/// Where `placed` is: its path and lines.
fn at(placed: &Placed) -> (&str, At) {
    let lines = placed.lines.as_ref().map_err(|lost| *lost);
    let lines = lines.map(|found| found.as_ref().map(|f| (f.first, f.last)));
    (&placed.path, lines)
}

/// GitHub can leave a thread's numbers at the commit it was written on.
#[test]
fn lines_are_counted_in_the_commit_they_name() {
    let mut pull = Pull::new();
    let written = pull.head.clone();
    std::fs::write(pull.dir.join("a.rs"), format!("new\nnew\n{FILE}")).unwrap();
    pull.sandbox
        .git(&pull.dir, &["commit", "-q", "-am", "later"]);
    let head = pull.sandbox.git(&pull.dir, &["rev-parse", "HEAD"]);
    pull.head = head.trim().to_owned();
    let named = |mut spot: Spot, commit: &str| {
        spot.lines.as_mut().unwrap().commit = Some(commit.to_owned());
        spot
    };
    let gone = "0".repeat(40);
    let found = pull.place(&[five(), named(five(), &written), named(five(), &gone)]);
    let at = |n: usize| found[n].as_ref().map(|f| (f.first, f.last));
    assert_eq!(at(0), Err(&Lost::Changed));
    assert_eq!(at(1), Ok((7, 7)));
    assert_eq!(at(2), Err(&Lost::HeadMissing));
}

#[test]
fn whitespace_alone_is_no_change() {
    let pull = Pull::new();
    let reindented = FILE.replace("    five();", "\tfive();");
    assert_eq!(pull.after(&reindented, five()), Ok((5, 5)));
    assert_eq!(pull.after(&FILE.replace('\n', "\r\n"), five()), Ok((5, 5)));
    assert_eq!(pull.after(FILE.trim_end(), five()), Ok((5, 5)));
}

#[test]
fn a_changed_or_doubtful_line_is_nowhere() {
    let pull = Pull::new();
    let changed = FILE.replace("five()", "fifth()");
    assert_eq!(pull.after(&changed, five()), Err(Lost::Changed));
    // Deleted, and the same text far below.
    let moved = format!("{}    five();\n", FILE.replace("    five();\n", ""));
    assert_eq!(pull.after(&moved, five()), Err(Lost::Changed));
    // Its block again right above it.
    let block = "four\n    five();\nsix\n";
    let copied = FILE.replace(block, &format!("{block}{block}"));
    assert_eq!(pull.after(&copied, five()), Err(Lost::Changed));
    // Its block moved down.
    let down = FILE
        .replace(block, "")
        .replace("nine\n", &format!("nine\n{block}"));
    assert_eq!(pull.after(&down, five()), Err(Lost::Changed));
}

#[test]
fn a_removed_line_is_found_in_what_the_changes_start_from() {
    let pull = Pull::new();
    let old = old();
    let found = pull.place(std::slice::from_ref(&old)).remove(0).unwrap();
    assert_eq!((found.first, found.last), (4, 4));
    let blob = pull
        .sandbox
        .git(&pull.dir, &["rev-parse", &format!("{}:a.rs", pull.base)]);
    assert_eq!(found.blob, blob.trim());
    // What the pull request starts from can't be told: the other branch's
    // last commit isn't here, or has nothing in common with it. The other
    // side is found all the same.
    let tree = pull.sandbox.git(&pull.dir, &["write-tree"]);
    let alone = (pull.sandbox).git(&pull.dir, &["commit-tree", "-m", "alone", tree.trim()]);
    let from = pull.base.clone();
    for base in ["0123456789012345678901234567890123456789", alone.trim()] {
        let versions = Versions {
            head: &pull.head,
            base,
            from: &from,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let spots = [old.clone(), five()];
        let found = place(&pull.sandbox.tools, &pull.dir, versions, &spots, deadline).unwrap();
        assert_eq!(at(&found[0]), ("a.rs", Err(Lost::BaseMissing)));
        assert_eq!(at(&found[1]), ("a.rs", Ok(Some((5, 5)))));
    }
}

#[test]
fn files_not_in_git_are_looked_at_and_ones_gone_are_not_guessed() {
    let pull = Pull::new();
    pull.sandbox.git(&pull.dir, &["rm", "-q", "a.rs"]);
    assert_eq!(pull.place(&[five()]), [Err(Lost::FileGone)]);
    assert_eq!(
        at(&pull.placed(&[whole()])[0]),
        ("a.rs", Err(Lost::FileGone))
    );
    pull.sandbox.git(&pull.dir, &["commit", "-q", "-m", "gone"]);
    // A new file of that name, untracked.
    let text = format!("top\n{FILE}");
    assert_eq!(pull.after(&text, five()), Ok((6, 6)));
    let elsewhere = pull.dir.with_file_name("elsewhere.rs");
    std::fs::write(&elsewhere, FILE).unwrap();
    std::fs::remove_file(pull.dir.join("a.rs")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, pull.dir.join("a.rs")).unwrap();
    assert_eq!(pull.place(&[five()]), [Err(Lost::FileGone)]);
}

#[test]
fn a_file_renamed_since_is_followed() {
    let pull = Pull::new();
    pull.sandbox.git(&pull.dir, &["mv", "a.rs", "b.rs"]);
    std::fs::write(pull.dir.join("b.rs"), format!("top\n{FILE}")).unwrap();
    // Staged, committed, and never told to git.
    for step in 0..3 {
        match step {
            1 => drop(
                pull.sandbox
                    .git(&pull.dir, &["commit", "-q", "-am", "moved"]),
            ),
            2 => drop(pull.sandbox.git(&pull.dir, &["reset", "-q", &pull.head])),
            _ => {}
        }
        let found = pull.placed(&[five(), whole()]);
        assert_eq!(at(&found[0]), ("b.rs", Ok(Some((6, 6)))), "step {step}");
        assert_eq!(at(&found[1]), ("b.rs", Ok(None)), "step {step}");
    }
    // Another file took the old name: that is where GitHub's path leads.
    std::fs::write(pull.dir.join("a.rs"), "another\n").unwrap();
    assert_eq!(at(&pull.placed(&[five()])[0]), ("a.rs", Err(Lost::Changed)));
}

/// What happens to a file between the pull request and now.
#[derive(Clone, Debug)]
struct Since {
    /// Lines cut and put in: at which, how many out, how many in.
    edits: Vec<(usize, usize, usize)>,
    renamed: bool,
    committed: bool,
}

fn since() -> impl Strategy<Value = Since> {
    let edits = proptest::collection::vec((0usize..60, 0usize..3, 0usize..3), 0..5);
    (edits, any::<bool>(), any::<bool>()).prop_map(|(edits, renamed, committed)| Since {
        edits,
        renamed,
        committed,
    })
}

/// `lines` after `edits`, and what is put in told from what was there.
fn edited(lines: &[String], edits: &[(usize, usize, usize)]) -> Vec<String> {
    let mut lines = lines.to_vec();
    for (n, (at, out, put)) in edits.iter().enumerate() {
        let at = at % (lines.len() + 1);
        let end = (at + out).min(lines.len());
        lines.splice(at..end, (0..*put).map(|i| format!("put in {n} {i}")));
    }
    lines
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// By real git, in a file renamed or not, on either side: the lines
    /// found are the ones written on, and lines whose file is there with
    /// them and both around them are found.
    #[test]
    fn lines_found_in_a_worktree_are_the_ones_written_on(
        since in since(),
        pulled in proptest::collection::vec((0usize..60, 1usize..3, 0usize..3), 1..4),
        pull_renames in any::<bool>(),
        picks in proptest::collection::vec((any::<proptest::sample::Index>(), any::<bool>()), 6),
    ) {
        let pull = Pull::new();
        let git = |args: &[&str]| pull.sandbox.git(&pull.dir, args).trim().to_owned();
        let put = |name: &str, lines: &[String]| {
            std::fs::write(pull.dir.join(name), lines.join("\n") + "\n").unwrap();
        };
        let before: Vec<String> = (0..60).map(|n| format!("line {n} of the file")).collect();
        put("a.rs", &before);
        git(&["commit", "-q", "-am", "before"]);
        let base = git(&["rev-parse", "HEAD"]);
        let head_name = if pull_renames { "b.rs" } else { "a.rs" };
        if pull_renames {
            git(&["mv", "a.rs", "b.rs"]);
        }
        let at_head = edited(&before, &pulled);
        put(head_name, &at_head);
        git(&["commit", "-q", "--allow-empty", "-am", "pulled"]);
        let head = git(&["rev-parse", "HEAD"]);
        let now_name = if since.renamed { "c.rs" } else { head_name };
        if since.renamed {
            git(&["mv", head_name, "c.rs"]);
        }
        let now = edited(&at_head, &since.edits);
        put(now_name, &now);
        if since.committed {
            git(&["commit", "-q", "--allow-empty", "-am", "since"]);
        }
        let pull = Pull { head, base, ..pull };
        let spots: Vec<(Spot, &[String], usize)> = (picks.iter())
            .map(|(pick, old)| {
                let text = if *old { &before } else { &at_head };
                let line = pick.index(text.len());
                let hunk = format!("@@ -1 +1 @@\n {}", text[line]);
                let lines = Some(Lines { old: *old, start: None, line: line as u32 + 1, commit: None, hunk });
                (Spot { path: head_name.into(), lines }, text.as_slice(), line)
            })
            .collect();
        let asked: Vec<Spot> = spots.iter().map(|(spot, ..)| spot.clone()).collect();
        for (placed, (spot, text, line)) in pull.placed(&asked).iter().zip(&spots) {
            let old = spot.lines.as_ref().unwrap().old;
            let (name, there) = if old { ("a.rs", &before) } else { (now_name, &now) };
            prop_assert_eq!(&placed.path, name);
            match &placed.lines {
                Ok(found) => {
                    let found = found.as_ref().unwrap();
                    prop_assert_eq!(&there[found.first as usize - 1], &text[*line]);
                }
                Err(lost) => {
                    prop_assert_eq!(*lost, Lost::Changed);
                    let wider = &text[line.saturating_sub(1)..(line + 2).min(text.len())];
                    prop_assert!(!there.windows(wider.len()).any(|w| w == wider));
                }
            }
        }
    }
}
