//! A worktree's history and the changes of its commits, asked of a chasmd
//! over real repositories.

use crate::commands::{SID, assistant, replay, result, send, system_init, user_line};
use crate::support;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chasm_client::View;
use chasm_model::{SessionId, TurnState};
use chasm_protocol::ctl::{Request as Ctl, Response};
use chasm_protocol::{
    ActResult, Action, ChangeScope, Changes, Created, DiffStat, FetchBody, FetchReq, FilePatch,
    HistoryCommit, MAX_BASE_COMMITS, MAX_EARLIER_COMMITS, MAX_HISTORY_COMMITS, ProjectId, SendMode,
    Topic, WorktreeHistory, WorktreeRef,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

/// git in `dir`: whether it succeeded, and what it printed.
fn try_git(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success(), text)
}

#[track_caller]
fn git(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = try_git(dir, args);
    assert!(ok, "git {args:?}: {out}");
    out
}

/// Writes `file` in `dir` and commits it; the commit's hash.
fn commit(dir: &Path, file: &str, text: &str, message: &str) -> String {
    fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// An app chasmd answers: one shown the index of a chasmd that has a
/// project.
fn connected(live: &Live) -> App {
    let mut app = App::new(live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the index", |app| {
        matches!(app.store.get(index).map(|t| &t.view), Some(View::Index(rows)) if !rows.is_empty())
    });
    app
}

struct Repo {
    app: App,
    live: Live,
    project: ProjectId,
    /// Holds the repository and its worktrees.
    dir: PathBuf,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Repo {
    /// A repository made by `make` in an empty directory, its agents
    /// playing `scripts`.
    fn made(scripts: &[&str], make: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let root = dir.join("repo");
        fs::create_dir(&root).unwrap();
        make(&root);
        let live = Live::new(scripts);
        let project = match live.ctl(Ctl::ProjectAdd {
            path: root.clone(),
            name: None,
        }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            app: connected(&live),
            live,
            project,
            dir,
            root,
            _tmp: tmp,
        }
    }

    /// With a commit on `main`, and a worktree of branch `feature` there.
    fn new(scripts: &[&str]) -> (Self, PathBuf) {
        let repo = Self::made(scripts, |root| {
            git(root, &["init", "-q", "-b", "main"]);
            commit(root, "shared", "one\ntwo\nthree\n", "init");
        });
        let feature = repo.worktree("feature");
        (repo, feature)
    }

    fn worktree(&self, branch: &str) -> PathBuf {
        let path = self.dir.join(branch);
        let at = path.to_str().unwrap();
        git(&self.root, &["worktree", "add", "-q", at, "-b", branch]);
        path
    }

    fn at(&self, path: &Path) -> WorktreeRef {
        WorktreeRef {
            project: self.project.clone(),
            path: path.to_str().unwrap().to_owned(),
        }
    }

    #[track_caller]
    fn history_of(&mut self, path: &Path, session: Option<SessionId>) -> WorktreeHistory {
        let worktree = self.at(path);
        match self
            .app
            .fetch(FetchReq::WorktreeHistory { worktree, session })
        {
            Ok(FetchBody::WorktreeHistory { history }) => *history,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn history(&mut self, path: &Path) -> WorktreeHistory {
        self.history_of(path, None)
    }

    #[track_caller]
    fn changes(&mut self, path: &Path, scope: ChangeScope) -> Changes {
        let worktree = self.at(path);
        match self.app.fetch(FetchReq::Changes {
            worktree,
            scope,
            turns_of: None,
            ignore_whitespace: false,
        }) {
            Ok(FetchBody::Changes { changes }) => changes,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn lines(&mut self, path: &Path, scope: ChangeScope, file: &str) -> Vec<String> {
        let worktree = self.at(path);
        match self.app.fetch(FetchReq::ChangedFile {
            worktree,
            scope,
            path: file.into(),
            old_path: None,
            ignore_whitespace: false,
        }) {
            Ok(FetchBody::ChangedFile {
                patch: FilePatch::Hunks { hunks, .. },
            }) => hunks.into_iter().flat_map(|h| h.lines).collect(),
            other => panic!("{other:?}"),
        }
    }

    /// What `FilesMoved` answers after `seen`.
    #[track_caller]
    fn moved(&mut self, path: &Path, seen: u64) -> u64 {
        let worktree = self.at(path);
        match self.app.fetch(FetchReq::FilesMoved { worktree, seen }) {
            Ok(FetchBody::FilesMoved { moved }) => moved,
            other => panic!("{other:?}"),
        }
    }

    /// The count once nothing is left to tell of what was done so far.
    fn settled(&mut self, path: &Path) -> u64 {
        std::thread::sleep(Duration::from_millis(300));
        let mut seen = self.moved(path, 0);
        loop {
            std::thread::sleep(Duration::from_millis(300));
            match self.moved(path, 0) {
                now if now > seen => seen = now,
                _ => return seen,
            }
        }
    }

    fn session(&mut self, cwd: &Path) -> SessionId {
        match self.app.act(Action::NewSession {
            parent: None,
            harness: chasm_model::Harness::Claude,
            cwd: cwd.to_str().unwrap().to_owned(),
            resume: None,
            fork: false,
            ask_approvals: false,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        }) {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => session,
            other => panic!("{other:?}\n{}", self.live.log()),
        }
    }

    /// Runs `work` while `session` is at work on `prompt`, its `n`th turn,
    /// which ends once the file `gate` is there.
    fn turn<T>(
        &mut self,
        session: SessionId,
        prompt: &str,
        n: u32,
        gate: &Path,
        work: impl FnOnce() -> T,
    ) -> T {
        let id = session.to_string();
        let sent = self.app.act(send(session, prompt, SendMode::Queue));
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
        wait_until("the turn to run", || {
            let state = self.live.live_state(&id);
            matches!(state.turn, TurnState::Running { .. })
                && state.last_turn.is_some_and(|t| t.n == n)
        });
        let out = work();
        fs::write(gate, "").unwrap();
        wait_until("the turn to end", || {
            self.live.live_state(&id).turn == TurnState::Idle {}
        });
        next_second();
        out
    }
}

/// Waits until a commit is dated after all that is done by now, as commits
/// are dated by the second.
fn next_second() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let into = Duration::from_nanos(now.subsec_nanos().into());
    std::thread::sleep(Duration::from_millis(1050) - into);
}

/// A script of a turn for each prompt, each ending once its gate, a file, is
/// there.
fn gated(sid: &str, turns: &[(&str, &Path)]) -> String {
    let mut s = String::new();
    for (i, (prompt, gate)) in turns.iter().enumerate() {
        let n = i + 1;
        let uuid = format!("00000000-0000-4000-8000-{n:012}");
        let with = |line: String| line.replace(SID, sid);
        s += &format!(">>> {}\n", user_line(&uuid, prompt));
        if i == 0 {
            s += &format!("{}\n", with(system_init()));
        }
        s += &format!(
            "{}\n### await {}\n{}\n{}\n",
            with(replay(&uuid, prompt)),
            gate.display(),
            with(assistant(&format!("msg_{n}"), "done")),
            with(result()),
        );
    }
    s + "### eof\n"
}

fn subjects(commits: &[HistoryCommit]) -> Vec<&str> {
    commits.iter().map(|c| c.subject.as_str()).collect()
}

fn paths(changes: &Changes) -> Vec<&str> {
    assert_eq!(changes.unavailable, None);
    changes.files.iter().map(|f| f.path.as_str()).collect()
}

fn one(oid: &str) -> ChangeScope {
    range(oid, oid)
}

fn range(first: &str, last: &str) -> ChangeScope {
    ChangeScope::Commits {
        first: first.into(),
        last: last.into(),
    }
}

fn stat(files: u64, added: u64, deleted: u64) -> Option<DiffStat> {
    Some(DiffStat {
        files,
        added,
        deleted,
    })
}

/// The branch's commits, its base's, and the changes of one, of a range, of
/// a merge, of a range up to the files now and of a commit on the base.
#[test]
fn a_history_lists_the_branch_and_its_base_and_shows_any_of_their_changes() {
    let (mut repo, wt) = Repo::new(&[]);
    let init = git(&wt, &["rev-parse", "HEAD"]);
    let first = commit(&wt, "a", "a\n", "add a\n\nWhy a is needed.\n\nMore.");
    git(&wt, &["checkout", "-q", "-b", "side"]);
    commit(&wt, "s1", "s\n", "side one");
    commit(&wt, "s2", "s\n", "side two");
    git(&wt, &["checkout", "-q", "feature"]);
    let second = commit(&wt, "b", "b\n", "add b");
    git(&wt, &["merge", "-q", "--no-ff", "side", "-m", "merge side"]);
    let merge = git(&wt, &["rev-parse", "HEAD"]);
    let last = commit(&wt, "shared", "one\nTWO\nthree\n", "change two");
    let on_base = commit(&repo.root, "m", "m\n", "main moves");
    fs::write(wt.join("a"), "a\nmore\n").unwrap();
    fs::write(wt.join("loose"), "x\n").unwrap();

    let h = repo.history(&wt);
    assert_eq!(h.branch.as_deref(), Some("feature"));
    assert_eq!(h.head.as_deref(), Some(last.as_str()));
    assert_eq!(
        subjects(&h.commits),
        ["change two", "merge side", "add b", "add a"]
    );
    assert_eq!(h.total, 4);
    assert_eq!(h.commits[1].parents.len(), 2);
    assert_eq!(h.commits[3].body, "Why a is needed.\n\nMore.");
    assert!(h.commits[0].body.is_empty() && h.commits[0].author == "t");
    let base = h.base.as_ref().unwrap();
    assert_eq!(base.name, "main");
    assert_eq!(base.tip.as_deref(), Some(on_base.as_str()));
    assert_eq!(base.fork.as_deref(), Some(init.as_str()));
    assert_eq!(subjects(&base.new), ["main moves"]);
    assert_eq!(base.conflicts, Some(Vec::new()));
    assert_eq!(subjects(&h.earlier), ["init"]);
    assert!(!h.earlier_more);
    assert_eq!(h.uncommitted, stat(2, 2, 0));
    assert_eq!(h.everything, stat(6, 7, 1));
    assert_eq!(h.last_turn, None);
    assert!(h.remote.is_none() && h.rebase.is_none() && h.turns.is_empty());

    let shown = repo.changes(&wt, one(&first));
    assert_eq!(paths(&shown), ["a"]);
    assert!(!shown.live);
    assert_eq!(
        (shown.from, shown.to),
        (Some(init.clone()), Some(first.clone()))
    );
    assert_eq!(paths(&repo.changes(&wt, one(&merge))), ["s1", "s2"]);
    let both = repo.changes(&wt, range(&second, &merge));
    assert_eq!(paths(&both), ["b", "s1", "s2"]);
    // Kept from the first time, the list is the same.
    assert_eq!(repo.changes(&wt, range(&second, &merge)).files, both.files);
    assert_eq!(repo.lines(&wt, range(&second, &merge), "s1"), ["+s"]);
    assert_eq!(paths(&repo.changes(&wt, one(&on_base))), ["m"]);
    assert_eq!(paths(&repo.changes(&wt, one(&init))), ["shared"]);
    let since = ChangeScope::Since {
        first: second.clone(),
    };
    let shown = repo.changes(&wt, since.clone());
    assert!(shown.live);
    assert_eq!(paths(&shown), ["a", "b", "loose", "s1", "s2", "shared"]);
    assert_eq!(repo.lines(&wt, since.clone(), "a"), [" a", "+more"]);

    // From a commit's own files, those of uncommitted changes included.
    let from = |commit: &str| ChangeScope::From {
        commit: commit.to_owned(),
    };
    let shown = repo.changes(&wt, from(&second));
    assert!(shown.live);
    assert_eq!(paths(&shown), ["a", "loose", "s1", "s2", "shared"]);
    assert_eq!(repo.lines(&wt, from(&second), "loose"), ["+x"]);

    // Once reset away its range is still what it was, but nothing runs
    // from it to the files now, unlike from its files.
    git(&wt, &["reset", "-q", "--hard", &first]);
    assert!(repo.changes(&wt, since).unavailable.is_some());
    assert_eq!(paths(&repo.changes(&wt, from(&second))), ["b", "loose"]);
    for bad in ["HEAD", &first[..10], &"0".repeat(40), "--output=x"] {
        assert!(repo.changes(&wt, from(bad)).unavailable.is_some(), "{bad}");
    }
    assert_eq!(paths(&repo.changes(&wt, one(&second))), ["b"]);
    for bad in ["HEAD", "main", &first[..10], &"0".repeat(40), "--output=x"] {
        assert!(repo.changes(&wt, one(bad)).unavailable.is_some(), "{bad}");
    }
}

/// Files both sides changed are told before a rebase, leaving the worktree,
/// its index and the repository's objects as they were.
#[test]
fn conflicts_with_the_base_are_predicted_without_a_trace() {
    let (mut repo, wt) = Repo::new(&[]);
    commit(&wt, "shared", "one\nours\nthree\n", "ours");
    commit(&repo.root, "shared", "one\ntheirs\nthree\n", "theirs");
    let before = (
        git(&wt, &["status", "--porcelain=v2", "--branch"]),
        git(&wt, &["count-objects", "-v"]),
        fs::read(repo.root.join(".git/worktrees/feature/index")).unwrap(),
    );
    let base = repo.history(&wt).base.unwrap();
    assert_eq!(base.conflicts, Some(vec!["shared".to_owned()]));
    assert_eq!(base.conflicts_total, 1);
    let after = (
        git(&wt, &["status", "--porcelain=v2", "--branch"]),
        git(&wt, &["count-objects", "-v"]),
        fs::read(repo.root.join(".git/worktrees/feature/index")).unwrap(),
    );
    assert!(before == after, "{:?}\n{:?}", before.1, after.1);
    commit(&wt, "shared", "one\ntheirs\nthree\n", "agree");
    assert_eq!(repo.history(&wt).base.unwrap().conflicts, Some(vec![]));
}

/// Pushed commits, new ones, amended ones, and ones someone else pushed.
#[test]
fn commits_say_whether_they_are_pushed_and_the_branch_whether_they_were_rewritten() {
    let (mut repo, wt) = Repo::new(&[]);
    git(&repo.dir, &["init", "-q", "--bare", "origin.git"]);
    git(&repo.root, &["remote", "add", "origin", "../origin.git"]);
    git(&repo.root, &["push", "-q", "origin", "main"]);
    // As a branch made from the remote's base tracks it.
    git(&wt, &["branch", "-q", "--set-upstream-to=origin/main"]);
    commit(&wt, "a", "a\n", "a");
    assert_eq!(repo.history(&wt).remote, None);

    git(&wt, &["push", "-q", "origin", "feature"]);
    let pushed = git(&wt, &["rev-parse", "HEAD"]);
    commit(&wt, "b", "b\n", "b");
    let h = repo.history(&wt);
    let remote = h.remote.unwrap();
    assert_eq!(
        (remote.remote.as_str(), remote.branch.as_str()),
        ("origin", "feature")
    );
    assert_eq!(remote.commit, pushed);
    assert_eq!(
        (remote.ahead, remote.behind, remote.rewritten),
        (1, 0, false)
    );
    let told: Vec<_> = h.commits.iter().map(|c| c.pushed).collect();
    assert_eq!(told, [false, true]);

    git(&wt, &["push", "-q", "origin", "feature"]);
    git(&wt, &["commit", "-q", "--amend", "-m", "b, better"]);
    let h = repo.history(&wt);
    let remote = h.remote.unwrap();
    assert_eq!(
        (remote.ahead, remote.behind, remote.rewritten),
        (1, 1, true)
    );
    let told: Vec<_> = h.commits.iter().map(|c| c.pushed).collect();
    assert_eq!(told, [false, true]);

    git(&wt, &["push", "-qf", "origin", "feature"]);
    git(
        &repo.dir,
        &["clone", "-q", "-b", "feature", "origin.git", "other"],
    );
    let other = repo.dir.join("other");
    commit(&other, "c", "c\n", "theirs");
    git(&other, &["push", "-q", "origin", "feature"]);
    git(&wt, &["fetch", "-q"]);
    let remote = repo.history(&wt).remote.unwrap();
    assert_eq!(
        (remote.ahead, remote.behind, remote.rewritten),
        (0, 1, false)
    );

    // The main checkout has no base; its commits are the earlier ones.
    commit(&repo.root, "m", "m\n", "unpushed");
    let root = repo.root.clone();
    let h = repo.history(&root);
    assert!(h.base.is_none() && h.commits.is_empty());
    assert_eq!(h.branch.as_deref(), Some("main"));
    let told: Vec<_> = (h.earlier.iter())
        .map(|c| (c.subject.as_str(), c.pushed))
        .collect();
    assert_eq!(told, [("unpushed", false), ("init", true)]);
    assert_eq!(h.everything, stat(0, 0, 0));
}

#[test]
fn a_detached_head_and_a_branch_with_no_commit_have_a_history() {
    let (mut repo, wt) = Repo::new(&[]);
    commit(&wt, "a", "a\n", "a");
    git(&wt, &["checkout", "-q", "--detach"]);
    commit(&wt, "b", "b\n", "b");
    let h = repo.history(&wt);
    assert_eq!(h.branch, None);
    assert_eq!(h.base.unwrap().name, "main");
    assert_eq!(subjects(&h.commits), ["b", "a"]);
    assert!(h.rebase.is_none());
    assert_eq!(h.everything, stat(2, 2, 0));

    // An orphan branch: nothing committed, nothing shared with the base.
    git(&wt, &["checkout", "-q", "--orphan", "fresh"]);
    let h = repo.history(&wt);
    assert_eq!((h.head, h.branch.as_deref()), (None, Some("fresh")));
    assert!(h.commits.is_empty() && h.earlier.is_empty());
    assert_eq!(h.uncommitted, stat(3, 5, 0));
    let base = h.base.unwrap();
    assert_eq!((base.fork, base.conflicts), (None, None));
    commit(&wt, "c", "c\n", "a root of its own");
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["a root of its own"]);
    assert_eq!(h.base.unwrap().fork, None);
    let root = h.commits[0].oid.clone();
    assert_eq!(
        paths(&repo.changes(&wt, one(&root))),
        ["a", "b", "c", "shared"]
    );
}

#[test]
fn a_repository_with_nothing_committed_has_a_history() {
    let mut empty = Repo::made(&[], |root| {
        git(root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("new"), "1\n").unwrap();
    });
    let root = empty.root.clone();
    let h = empty.history(&root);
    assert_eq!((h.head, h.branch.as_deref()), (None, Some("main")));
    assert!(h.base.is_none() && h.earlier.is_empty() && !h.earlier_more);
    assert_eq!(h.uncommitted, stat(1, 1, 0));
}

#[test]
fn a_shallow_clone_shows_what_it_has() {
    let mut repo = Repo::made(&[], |root| {
        let source = root.with_file_name("source");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        for n in 1..=5 {
            commit(&source, "f", &format!("{n}\n"), &format!("c{n}"));
        }
        let url = format!("file://{}", source.display());
        let to = root.to_str().unwrap();
        git(&source, &["clone", "-q", "--depth", "2", &url, to]);
    });
    let root = repo.root.clone();
    let h = repo.history(&root);
    assert_eq!(subjects(&h.earlier), ["c5", "c4"]);
    let cut: Vec<_> = h.earlier.iter().map(|c| c.cut_off).collect();
    assert_eq!(cut, [false, true]);
    assert!(h.earlier_more);
    let [newest, oldest] = [&h.earlier[0].oid, &h.earlier[1].oid];
    assert_eq!(repo.lines(&root, one(newest), "f"), ["-4", "+5"]);
    let shown = repo.changes(&root, one(oldest));
    assert!(shown.files.is_empty());
    assert!(shown.unavailable.unwrap().contains("shallow"));

    let wt = repo.worktree("feature");
    commit(&wt, "g", "g\n", "mine");
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["mine"]);
    assert_eq!(subjects(&h.earlier), ["c5", "c4"]);
}

/// `n` commits on `branch` of the repository at `root`, made at once.
fn many(root: &Path, branch: &str, n: usize) {
    let mut input = String::new();
    let from = git(root, &["rev-parse", branch]);
    for i in 0..n {
        let from = match i {
            0 => format!("from {from}\n"),
            _ => String::new(),
        };
        let message = format!("{branch} {i}");
        input += &format!(
            "commit refs/heads/{branch}\ncommitter t <t@t> {} +0000\ndata {}\n{message}\n{from}\
             M 100644 inline {branch}-{}\ndata 2\n{}\n\n",
            1_700_000_000 + i,
            message.len(),
            i % 50,
            i % 7,
        );
    }
    let mut import = Command::new("git")
        .current_dir(root)
        .args(["fast-import", "--quiet", "--force"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = import.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    assert!(import.wait().unwrap().success());
}

#[test]
fn long_lists_are_cut_and_say_how_much_there_is() {
    let mut repo = Repo::made(&[], |root| {
        git(root, &["init", "-q", "-b", "main"]);
        commit(root, "shared", "1\n", "init");
        many(root, "main", 40);
        git(root, &["reset", "-q", "--hard"]);
        git(root, &["branch", "feature"]);
        many(root, "feature", MAX_HISTORY_COMMITS + 120);
        many(root, "main", MAX_BASE_COMMITS + 20);
        git(root, &["reset", "-q", "--hard"]);
    });
    let wt = repo.dir.join("feature");
    git(
        &repo.root,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "feature"],
    );
    let h = repo.history(&wt);
    assert_eq!(h.commits.len(), MAX_HISTORY_COMMITS);
    assert_eq!(h.total as usize, MAX_HISTORY_COMMITS + 120);
    let newest = format!("feature {}", MAX_HISTORY_COMMITS + 119);
    assert_eq!(h.commits[0].subject, newest);
    let base = h.base.unwrap();
    assert_eq!(base.new.len(), MAX_BASE_COMMITS);
    assert_eq!(base.new_total as usize, MAX_BASE_COMMITS + 20);
    assert_eq!(base.conflicts, Some(vec![]));
    assert_eq!(h.earlier.len(), MAX_EARLIER_COMMITS);
    assert!(h.earlier_more);
    let (first, last) = (&h.commits[60].oid, &h.commits[0].oid);
    let shown = repo.changes(&wt, range(first, last));
    assert_eq!(shown.files.len(), 50);
}

/// A rebase that stops at a conflict, the files as they are resolved, and
/// what is left of it once aborted.
#[test]
fn a_stopped_rebase_shows_where_it_is_and_its_files_as_they_stand() {
    let (mut repo, wt) = Repo::new(&[]);
    commit(&wt, "a", "a\n", "one");
    fs::write(wt.join("extra"), "e\n").unwrap();
    let conflicting = commit(&wt, "shared", "one\nours\nthree\n", "two");
    commit(&wt, "b", "b\n", "three");
    let tip = commit(&wt, "c", "c\n", "four");
    let onto = commit(&repo.root, "shared", "one\ntheirs\nthree\n", "theirs");
    assert_eq!(
        repo.changes(&wt, ChangeScope::Stopped {}).unavailable,
        Some("no rebase is under way".to_owned())
    );
    let seen = repo.settled(&wt);
    assert!(!try_git(&wt, &["rebase", "-q", "main"]).0);
    assert_ne!(repo.moved(&wt, seen), seen);

    let h = repo.history(&wt);
    assert_eq!(h.branch.as_deref(), Some("feature"));
    assert_eq!(subjects(&h.commits), ["one"]);
    // Those it goes onto are still what the base has new.
    let base = h.base.as_ref().unwrap();
    assert_eq!((subjects(&base.new), base.new_total), (vec!["theirs"], 1));
    assert!(!subjects(&h.earlier).contains(&"theirs"));
    let rebase = h.rebase.unwrap();
    assert_eq!(rebase.onto.as_deref(), Some(onto.as_str()));
    assert_eq!(rebase.before.as_deref(), Some(tip.as_str()));
    let at = rebase.commit.unwrap();
    assert_eq!(
        (at.oid.as_str(), at.subject.as_str()),
        (conflicting.as_str(), "two")
    );
    assert_eq!((rebase.done, rebase.left, rebase.applied), (1, 2, false));
    assert_eq!(subjects(&rebase.todo), ["four", "three"]);
    let conflicts: Vec<_> = (rebase.conflicts.iter())
        .map(|c| (c.path.as_str(), c.markers, c.resolved))
        .collect();
    assert_eq!(conflicts, [("shared", true, false)]);
    let shown = repo.changes(&wt, ChangeScope::Stopped {});
    assert_eq!(paths(&shown), ["extra", "shared"]);
    let lines = repo.lines(&wt, ChangeScope::Stopped {}, "shared");
    assert!(lines.iter().any(|l| l.starts_with("+<<<<<<<")), "{lines:?}");
    assert!(lines.contains(&"+ours".to_owned()), "{lines:?}");

    // Resolved in the file, then added.
    fs::write(wt.join("shared"), "one\nboth\nthree\n").unwrap();
    wait_until("the resolved file to show", || {
        repo.lines(&wt, ChangeScope::Stopped {}, "shared") == [" one", "-theirs", "+both", " three"]
    });
    let rebase = repo.history(&wt).rebase.unwrap();
    assert_eq!(rebase.conflicts_total, 1);
    assert!(!rebase.conflicts[0].markers && rebase.conflicts[0].resolved);
    git(&wt, &["add", "shared"]);
    let rebase = repo.history(&wt).rebase.unwrap();
    assert!(rebase.conflicts.is_empty() && rebase.commit.is_some());

    let seen = repo.settled(&wt);
    git(&wt, &["rebase", "--abort"]);
    assert_ne!(repo.moved(&wt, seen), seen);
    let h = repo.history(&wt);
    assert!(h.rebase.is_none());
    assert_eq!(subjects(&h.commits), ["four", "three", "two", "one"]);

    // git's other way to rebase keeps its state elsewhere.
    assert!(!try_git(&wt, &["rebase", "-q", "--apply", "main"]).0);
    let rebase = repo.history(&wt).rebase.unwrap();
    assert_eq!(rebase.commit.unwrap().subject, "two");
    assert_eq!((rebase.done, rebase.left), (1, 2));
    assert_eq!(subjects(&rebase.todo), ["four", "three"]);
}

/// `FilesMoved` ends its wait for a commit, a commit on the base and a
/// push, none of which change the worktree's files.
#[test]
fn a_wait_for_changes_ends_when_commits_the_base_or_the_remote_move() {
    let (mut repo, wt) = Repo::new(&[]);
    git(&repo.dir, &["init", "-q", "--bare", "origin.git"]);
    git(&repo.root, &["remote", "add", "origin", "../origin.git"]);
    let root = repo.root.clone();
    let steps: [(&str, &Path, &[&str]); 4] = [
        (
            "a commit",
            &wt,
            &["commit", "-q", "--allow-empty", "-m", "c"],
        ),
        (
            "the base",
            &root,
            &["commit", "-q", "--allow-empty", "-m", "m"],
        ),
        ("a push", &wt, &["push", "-q", "origin", "feature"]),
        ("the branch", &wt, &["checkout", "-q", "-b", "renamed"]),
    ];
    for (what, dir, args) in steps {
        let seen = repo.settled(&wt);
        let asked = Instant::now();
        git(dir, args);
        assert_ne!(repo.moved(&wt, seen), seen, "{what}");
        assert!(asked.elapsed() < Duration::from_secs(10), "{what}");
    }
}

/// The count told with the state is `FilesMoved`'s, so a client that reads
/// after it waits from there: for what changes since, and nothing before.
#[test]
fn the_state_tells_the_count_to_wait_past() {
    let (mut repo, wt) = Repo::new(&[]);
    let counted = |repo: &mut Repo| {
        let worktree = repo.at(&wt);
        match repo.app.fetch(FetchReq::GitState { worktree }) {
            Ok(FetchBody::GitState { moved, .. }) => moved.expect("a count"),
            other => panic!("{other:?}"),
        }
    };
    let settled = repo.settled(&wt);
    let seen = counted(&mut repo);
    // Reading the state changed nothing.
    assert_eq!((seen, repo.moved(&wt, 0)), (settled, settled));
    std::fs::write(wt.join("later.txt"), "later\n").unwrap();
    assert!(repo.moved(&wt, seen) > seen);
}

/// Read again and again, a branch's changes start where it left its base,
/// whatever moves that: the base's branch, checked out nowhere, the base
/// recorded in git's config, or the main branch the project's names.
#[test]
fn a_branch_read_before_follows_its_base() {
    let (mut repo, wt) = Repo::new(&[]);
    let root = repo.root.clone();
    git(&root, &["branch", "dev"]);
    git(&root, &["config", "branch.feature.workmux-base", "dev"]);
    let mut last = commit(&wt, "mine", "1\n", "mine");
    let from = |repo: &mut Repo, path: &Path| {
        let from = repo.changes(path, ChangeScope::Branch {}).from.unwrap();
        let history = repo.history(path);
        let base = history.base.unwrap();
        assert_eq!(base.fork.as_ref(), Some(&from), "both start there");
        (base.name, from, history.commits.len())
    };
    let init = git(&root, &["rev-parse", "main"]);
    repo.settled(&wt);
    assert_eq!(from(&mut repo, &wt), ("dev".into(), init.clone(), 1));

    // Written to, nothing of it moves.
    fs::write(wt.join("mine"), "2\n").unwrap();
    repo.settled(&wt);
    assert_eq!(from(&mut repo, &wt), ("dev".into(), init.clone(), 1));

    // The base has the branch's commit now.
    let seen = repo.settled(&wt);
    git(&root, &["branch", "-f", "dev", "feature"]);
    repo.moved(&wt, seen);
    assert_eq!(from(&mut repo, &wt), ("dev".into(), last, 0));

    // HEAD is read each time, so nobody waits for a commit to be seen.
    last = commit(&wt, "mine", "3\n", "again");
    let (_, _, ahead) = from(&mut repo, &wt);
    assert_eq!(ahead, 1);
    assert_eq!(repo.history(&wt).head, Some(last));

    let seen = repo.settled(&wt);
    git(&root, &["config", "--unset", "branch.feature.workmux-base"]);
    repo.moved(&wt, seen);
    assert_eq!(from(&mut repo, &wt), ("main".into(), init.clone(), 2));

    // Nor for the project's config, which no watch may cover.
    git(&root, &["branch", "trunk"]);
    repo.settled(&wt);
    fs::write(wt.join(".chasm.yaml"), "worktree: {main_branch: trunk}\n").unwrap();
    assert_eq!(from(&mut repo, &wt), ("trunk".into(), init, 2));
}

/// chasm's own settings name the main branch too, and no change to a
/// worktree tells of them.
#[test]
fn a_files_patch_follows_the_main_branch_the_settings_name() {
    let (mut repo, wt) = Repo::new(&[]);
    commit(&wt, "first", "1\n", "first");
    git(&repo.root, &["branch", "trunk", "feature"]);
    commit(&wt, "second", "2\n", "second");
    repo.settled(&wt);
    let paths = |repo: &mut Repo| -> Vec<String> {
        let changes = repo.changes(&wt, ChangeScope::Branch {});
        changes.files.into_iter().map(|f| f.path).collect()
    };
    assert_eq!(paths(&mut repo), ["first", "second"]);
    assert_eq!(repo.lines(&wt, ChangeScope::Branch {}, "first"), ["+1"]);

    repo.live
        .env
        .write_config("worktree: { main_branch: trunk }\n");
    wait_until("the changes since trunk", || paths(&mut repo) == ["second"]);
    let worktree = repo.at(&wt);
    let patch = repo.app.fetch(FetchReq::ChangedFile {
        worktree,
        scope: ChangeScope::Branch {},
        path: "first".into(),
        old_path: None,
        ignore_whitespace: false,
    });
    assert!(
        matches!(
            patch,
            Ok(FetchBody::ChangedFile {
                patch: FilePatch::Unchanged {}
            })
        ),
        "{patch:?}"
    );
}

/// Commits of two sessions' turns and of the user between them, before and
/// after they are rebased and amended.
#[test]
fn commits_are_of_the_turns_they_were_made_in_even_once_rewritten() {
    let gates = tempfile::tempdir().unwrap();
    let gate = |name: &str| gates.path().join(name);
    let (g1, g2, g3) = (gate("1"), gate("2"), gate("3"));
    let other = "7a1b2c3d-5b1d-4e7a-9c30-8d2f61b4a915";
    let (mut repo, wt) = Repo::new(&[
        &gated(SID, &[("first thing", &g1), ("second thing", &g3)]),
        &gated(other, &[("other thing", &g2)]),
    ]);
    let a = repo.session(&wt);
    repo.turn(a, "first thing", 1, &g1, || {
        commit(&wt, "a1", "1\n", "a one");
        commit(&wt, "a2", "1\n", "a two");
    });
    commit(&wt, "u", "u\n", "by hand");
    next_second();
    let b = repo.session(&wt);
    repo.turn(b, "other thing", 1, &g2, || {
        commit(&wt, "b", "b\n", "b one")
    });
    repo.turn(a, "second thing", 2, &g3, || {
        commit(&wt, "a3", "3\n", "a three");
    });

    let told = |h: &WorktreeHistory| -> Vec<(String, Option<(SessionId, String)>)> {
        (h.commits.iter())
            .map(|c| {
                let turn = c.turn.map(|t| &h.turns[t as usize]);
                (
                    c.subject.clone(),
                    turn.map(|t| (t.session, t.title.clone())),
                )
            })
            .collect()
    };
    let expected: Vec<(String, Option<(SessionId, String)>)> = [
        ("a three", Some((a, "second thing"))),
        ("b one", Some((b, "other thing"))),
        ("by hand", None),
        ("a two", Some((a, "first thing"))),
        ("a one", Some((a, "first thing"))),
    ]
    .map(|(s, t)| (s.to_owned(), t.map(|(id, title)| (id, title.to_owned()))))
    .into();
    let h = repo.history_of(&wt, Some(a));
    assert_eq!(told(&h), expected);
    assert_eq!(h.turns.len(), 3);
    assert_eq!(h.turns[0].agent, chasm_model::Harness::Claude);
    let last = h.last_turn.unwrap();
    assert_eq!(last.title, "second thing");
    assert_eq!(last.changed, stat(1, 1, 0));
    let last = repo.history_of(&wt, Some(b)).last_turn.unwrap();
    assert_eq!(last.changed, stat(2, 2, 0));

    // Rebased onto a base that moved, and the newest amended: their hashes
    // are ones no checkpoint has seen.
    commit(&repo.root, "m", "m\n", "main moves");
    git(&wt, &["rebase", "-q", "main"]);
    git(
        &wt,
        &["commit", "-q", "--amend", "--no-edit", "--allow-empty"],
    );
    let h = repo.history(&wt);
    assert_eq!(told(&h), expected);

    // Made elsewhere during a turn and brought in later, it is of none.
    let when = h.commits[0].authored_ms / 1000;
    let date = format!("@{when} +0000");
    let made = Command::new("git")
        .current_dir(&repo.root)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "foreign"])
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    let foreign = String::from_utf8(made.stdout).unwrap().trim().to_owned();
    git(&wt, &["reset", "-q", "--hard", &foreign]);
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["foreign"]);
    // `a`'s turn is its latest: nothing after it says HEAD lacked it, but
    // for `b`'s, which ended before the commit was made.
    assert!(h.turns.iter().all(|t| t.session == a), "{:?}", h.turns);
}

#[test]
fn hashes_name_the_commits_of_their_own_repository() {
    let (mut repo, feature) = Repo::new(&[]);
    let own = commit(&feature, "own", "one\n", "on the branch");
    let main = git(&repo.root, &["rev-parse", "main"]);
    let elsewhere = tempfile::tempdir().unwrap();
    git(elsewhere.path(), &["init", "-q", "-b", "main"]);
    let other = commit(elsewhere.path(), "other", "x\n", "elsewhere");

    let hashes = [&own[..8], &main, &other, "deadbeef"].map(str::to_owned);
    let mut ask = |path: &Path, hashes: &[String]| {
        let worktree = repo.at(path);
        repo.app.fetch(FetchReq::NamedCommits {
            worktree,
            hashes: hashes.to_vec(),
        })
    };
    let Ok(FetchBody::NamedCommits { commits }) = ask(&feature, &hashes) else {
        panic!("no commits");
    };
    let found: Vec<_> = (commits.iter())
        .map(|c| c.as_ref().map(|c| (c.oid.as_str(), c.subject.as_str())))
        .collect();
    assert_eq!(
        found,
        [
            Some((own.as_str(), "on the branch")),
            Some((main.as_str(), "init")),
            None,
            None
        ]
    );
    // Only a project's worktrees, only hashes and not too many.
    assert!(ask(elsewhere.path(), &hashes).is_err());
    assert!(ask(&feature, &["HEAD".to_owned()]).is_err());
    assert!(ask(&feature, &["deadbeef\nHEAD".to_owned()]).is_err());
    assert!(ask(&feature, &vec![own; 257]).is_err());
}

/// A branch that started from the remote's copy of its base, ahead of the
/// local one, has only its own commits and changes.
#[test]
fn the_remotes_commits_of_the_base_arent_the_branchs() {
    let mut repo = Repo::made(&[], |root| {
        git(root, &["init", "-q", "-b", "main"]);
        commit(root, "shared", "one\n", "init");
        let origin = root.with_file_name("origin.git");
        let origin = origin.to_str().unwrap();
        git(root, &["init", "-q", "--bare", origin]);
        git(root, &["remote", "add", "origin", origin]);
        commit(root, "newer", "newer\n", "the remote's");
        git(root, &["push", "-q", "-u", "origin", "main"]);
        git(root, &["reset", "-q", "--hard", "HEAD~1"]);
    });
    let start = git(&repo.root, &["rev-parse", "origin/main"]);
    let wt = repo.dir.join("feature");
    let at = wt.to_str().unwrap();
    let add = ["worktree", "add", "-q", "--no-track", at, "-b", "feature"];
    git(&repo.root, &[&add[..], &["origin/main"]].concat());

    let h = repo.history(&wt);
    assert_eq!((h.total, h.everything), (0, stat(0, 0, 0)));
    commit(&wt, "own", "own\n", "own");
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["own"]);
    assert_eq!((h.total, h.everything), (1, stat(1, 1, 0)));
    let base = h.base.unwrap();
    assert_eq!(base.name, "main");
    assert_eq!(base.fork.as_deref(), Some(start.as_str()));
    assert!(base.new.is_empty());

    // The same once the local base has commits of its own.
    commit(&repo.root, "mine", "mine\n", "mine");
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["own"]);
    assert_eq!(h.everything, stat(1, 1, 0));
    let base = h.base.unwrap();
    assert_eq!(subjects(&base.new), ["mine"]);
    assert_eq!(base.conflicts, Some(Vec::new()));

    // And once it has caught up.
    git(&repo.root, &["reset", "-q", "--hard", "origin/main"]);
    let h = repo.history(&wt);
    assert_eq!(subjects(&h.commits), ["own"]);
    assert_eq!(h.everything, stat(1, 1, 0));
}
