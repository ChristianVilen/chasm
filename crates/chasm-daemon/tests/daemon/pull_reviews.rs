//! The review threads of a worktree's pull request end to end: a real
//! chasmd with a stub `gh`, and an agent that takes what is sent.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{TopicHandle, View, new_action_id};
use chasm_daemon::publish::pr::GH_BIN_ENV;
use chasm_model::ActionId;
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchReq, FilePatch, Place, PlacedThread, ProjectId, PullReview,
    ReviewFailure, SendMode, ThreadSeen, ThreadSpot, ThreadState, Topic, Unplaced, WorktreeRef,
};
use support::app::App;
use support::live::{Live, link_script};

use crate::queued_edits::Queue;

/// Answers the poller with `pull.json` and a read of the threads with the
/// page after the cursor, `page-CURSOR.json` or `page-.json`. With `fail`
/// beside it, a read of the threads prints that and fails; with `down`,
/// everything but the rate limit does. While `wait` is there, a read waits.
/// `calls` has what was asked, and `reads` a line for each read.
const GH: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
printf '%s\n' "$*" | tr '\n' ' ' >> "$dir/calls"; echo >> "$dir/calls"
case "$*" in *rate_limit) cat "$dir/limits.json"; exit 0 ;; esac
[ -e "$dir/down" ] && { cat "$dir/down" >&2; exit 1; }
case "$*" in
  *reviewThreads*) ;;
  *headRefName:*) cat "$dir/pull.json"; exit 0 ;;
  *) echo "gh: offline" >&2; exit 1 ;;
esac
echo read >> "$dir/reads"
while [ -e "$dir/wait" ]; do sleep 0.05; done
[ -e "$dir/fail" ] && { cat "$dir/fail" >&2; exit 1; }
after=''
for arg; do case "$arg" in c=*) after="${arg#c=}" ;; esac; done
cat "$dir/page-$after.json"
"#;

/// What gh prints when its credentials were refused.
const SIGNED_OUT: &str = "gh: Bad credentials (HTTP 401)";

/// chasmd's pull request schedule runs twenty times faster, and refs are
/// probed all the time: what waits 15 s waits 750 ms.
const FAST: [(&str, &str); 2] = [
    ("CHASM_TEST_PR_UNIT_MS", "50"),
    ("CHASM_TEST_PR_PROBE_MS", "200"),
];

const BEFORE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\n";
const HEAD: &str = "one\ntwo\nTHREE\nfour\nfive\nsix\nseven\nEIGHT\nnine\n";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A branch with an open pull request, #219, and its review.
struct Review {
    gh: tempfile::TempDir,
    head: String,
    base: String,
}

fn thread(id: &str, side: &str, line: u32, hunk: &str, comments: &[&str]) -> serde_json::Value {
    let comments: Vec<_> = (comments.iter().enumerate())
        .map(|(n, body)| {
            serde_json::json!({
                "id": format!("{id}-{n}"), "body": body,
                "createdAt": format!("2026-12-0{}T10:00:00Z", n + 1),
                "url": "https://github.com/acme/widget/pull/219#discussion_r1",
                "diffHunk": hunk, "isMinimized": false, "viewerDidAuthor": false,
                "author": {"login": "maria-lind", "__typename": "User"},
            })
        })
        .collect();
    serde_json::json!({
        "id": id, "isResolved": false, "isOutdated": false, "subjectType": "LINE",
        "path": "a.txt", "originalLine": line, "diffSide": side, "startDiffSide": null,
        "first": {"nodes": [{"line": line, "startLine": null, "commit": null}]},
        "comments": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": comments},
    })
}

impl Review {
    fn new() -> Self {
        let gh = tempfile::tempdir().unwrap();
        link_script(&gh.path().join("gh"), GH);
        Self {
            gh,
            head: String::new(),
            base: String::new(),
        }
    }

    fn var(&self) -> (&'static str, &'static str) {
        let gh = self.gh.path().join("gh");
        (GH_BIN_ENV, String::leak(gh.to_str().unwrap().to_owned()))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.gh.path().join(name)
    }

    fn lines(&self, name: &str) -> usize {
        fs::read_to_string(self.file(name)).map_or(0, |text| text.lines().count())
    }

    /// The branch's pull requests are `nodes`, whichever repositories are
    /// asked.
    fn pulls(&self, nodes: &[serde_json::Value]) {
        let found = serde_json::json!({"b0": {"nodes": nodes}});
        let pull = serde_json::json!({"data": {"r0": found, "r1": found}});
        fs::write(self.file("pull.tmp"), pull.to_string()).unwrap();
        fs::rename(self.file("pull.tmp"), self.file("pull.json")).unwrap();
    }

    /// Pull request `number` of the branch, from `head` into `base`.
    fn node(&self, number: u64, head: &str, base: &str, host: &str) -> serde_json::Value {
        serde_json::json!({
            "number": number, "url": format!("https://{host}/{base}/pull/{number}"),
            "state": "OPEN", "isDraft": false, "reviewDecision": null,
            "headRefOid": self.head, "baseRefName": "main", "headRefName": "fix",
            "updatedAt": "2026-12-05T10:00:00Z", "headRepository": {"nameWithOwner": head},
            "baseRepository": {"nameWithOwner": base}, "statusCheckRollup": null,
        })
    }

    fn page(&self, after: &str, next: Option<&str>, threads: &[serde_json::Value]) {
        let page = serde_json::json!({"data": {"repository": {"pullRequest": {
            "state": "OPEN", "updatedAt": "2026-12-05T10:00:00Z",
            "headRefOid": self.head, "baseRefOid": self.base,
            "reviewThreads": {
                "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
                "nodes": threads,
            },
        }}}});
        fs::write(self.file(&format!("page-{after}.json")), page.to_string()).unwrap();
    }

    /// The branch's checkout, added to `live` as a project.
    fn checkout(&mut self, live: &Live) -> WorktreeRef {
        let origin = ("origin", "git@github.com:Acme/widget.git");
        let worktree = self.checkout_at(live, "widget", &[origin]);
        let node = self.node(219, "Acme/widget", "Acme/widget", "github.com");
        self.pulls(&[node]);
        worktree
    }

    /// The branch's checkout beside the repository `dir` of the home, with
    /// `remotes`, to whose `origin` it was pushed, added to `live` as a
    /// project.
    fn checkout_at(&mut self, live: &Live, dir: &str, remotes: &[(&str, &str)]) -> WorktreeRef {
        let repo = live.env.home.path().join(dir);
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("a.txt"), BEFORE).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        self.base = git(&repo, &["rev-parse", "HEAD"]);
        let fix = live.env.home.path().join(format!("{dir}-fix"));
        let add = ["worktree", "add", "-q", fix.to_str().unwrap(), "-b", "fix"];
        git(&repo, &add);
        fs::write(fix.join("a.txt"), HEAD).unwrap();
        git(&fix, &["commit", "-qam", "two"]);
        self.head = git(&fix, &["rev-parse", "HEAD"]);
        for (name, url) in remotes {
            git(&repo, &["remote", "add", name, url]);
        }
        let refs = [("main", &self.base), ("fix", &self.head)];
        for (name, oid) in refs {
            let name = format!("refs/remotes/origin/{name}");
            git(&repo, &["update-ref", &name, oid]);
        }
        let Response::ProjectAdded { project_id, .. } = live.ctl(Ctl::ProjectAdd {
            path: repo,
            name: None,
        }) else {
            panic!("not added");
        };
        let path = fs::canonicalize(fix).unwrap();
        WorktreeRef {
            project: ProjectId(project_id),
            path: path.to_str().unwrap().to_owned(),
        }
    }
}

/// A thread on the line that the branch changed.
fn loud() -> serde_json::Value {
    let hunk = "@@ -3 +3 @@\n-three\n+THREE";
    thread("one", "RIGHT", 3, hunk, &["Loud"])
}

fn shown(app: &App, handle: TopicHandle) -> Option<PullReview> {
    match &app.store.get(handle)?.view {
        View::PullReview(review) => Some((**review).clone()),
        _ => None,
    }
}

fn wait(
    app: &mut App,
    handle: TopicHandle,
    what: &str,
    cond: impl Fn(&PullReview) -> bool,
) -> PullReview {
    app.wait(what, |app| shown(app, handle).is_some_and(|r| cond(&r)));
    shown(app, handle).unwrap()
}

/// Where the threads of `review` are in `worktree`.
fn place(app: &mut App, worktree: &WorktreeRef, review: &PullReview) -> Vec<PlacedThread> {
    let at = review.at.clone().unwrap();
    let threads = (review.threads.iter())
        .map(|t| ThreadSpot {
            thread: t.id.clone(),
            path: t.path.clone(),
            on: t.on.clone(),
        })
        .collect();
    match app.fetch(FetchReq::PlaceThreads {
        worktree: worktree.clone(),
        pull: review.pull.clone().unwrap(),
        head: at.head,
        base: at.base,
        threads,
    }) {
        Ok(FetchBody::ThreadsPlaced { threads }) => threads,
        other => panic!("{other:?}"),
    }
}

/// Lets chasmd's git run the stand-in for ssh of [`pushed_elsewhere`].
const STAND_IN_SSH: (&str, &str) = ("GIT_ALLOW_PROTOCOL", "file:ssh");

/// Someone else pushed to the pull request of `worktree`, with `review` at
/// their commit, and to the branch it is into: neither is in the repository
/// here, whose remote is the one returned.
fn pushed_elsewhere(live: &Live, review: &mut Review) -> PathBuf {
    let home = live.env.home.path();
    let (repo, remote) = (home.join("widget"), home.join("remote.git"));
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    git(
        &repo,
        &["push", "-q", &path(&remote_at(&remote)), "main", "fix"],
    );
    let other = home.join("elsewhere");
    git(home, &["clone", "-q", &path(&remote), &path(&other)]);
    git(&other, &["switch", "-q", "fix"]);
    fs::write(other.join("a.txt"), format!("zero\n{HEAD}")).unwrap();
    git(&other, &["commit", "-qam", "theirs"]);
    review.head = git(&other, &["rev-parse", "HEAD"]);
    git(&other, &["switch", "-q", "main"]);
    git(
        &other,
        &["commit", "-q", "--allow-empty", "-m", "main goes on"],
    );
    review.base = git(&other, &["rev-parse", "HEAD"]);
    git(&other, &["push", "-q", "origin", "main", "fix"]);
    // GitHub is asked over ssh, which this stands in for.
    let ssh = home.join("ssh");
    let serve = format!("#!/bin/sh\nexec git upload-pack '{}'\n", path(&remote));
    link_script(&ssh, &serve);
    git(&repo, &["config", "core.sshCommand", &path(&ssh)]);
    git(&repo, &["config", "ssh.variant", "ssh"]);
    remote
}

fn remote_at(dir: &Path) -> PathBuf {
    fs::create_dir(dir).unwrap();
    git(dir, &["init", "-q", "--bare", "-b", "main"]);
    dir.to_owned()
}

/// The threads of [`pushed_elsewhere`]: one on each side, and on the file.
fn threads_there(review: &Review) {
    let mut file = thread("file", "RIGHT", 1, "", &["c"]);
    file["subjectType"] = "FILE".into();
    file["line"] = serde_json::Value::Null;
    file["originalLine"] = serde_json::Value::Null;
    let threads = [
        thread("new", "RIGHT", 4, "@@ -3 +4 @@\n-three\n+THREE", &["a"]),
        thread("old", "LEFT", 8, "@@ -8 +9 @@\n-eight", &["b"]),
        file,
    ];
    review.page("", None, &threads);
}

fn whys(placed: &[PlacedThread]) -> Vec<Option<Unplaced>> {
    (placed.iter())
        .map(|p| match &p.at {
            Place::Nowhere { why } => Some(*why),
            _ => None,
        })
        .collect()
}

fn seen(review: &PullReview, at: usize) -> ThreadSeen {
    let thread = &review.threads[at];
    ThreadSeen {
        thread: thread.id.clone(),
        comment: thread.comments.last().unwrap().id.clone(),
        sent: None,
    }
}

fn ok(result: ActResult) {
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

/// Every page is read while someone looks. A failure is told beside the
/// threads read before, and asking again reads them anew.
#[test]
fn threads_are_read_whole_and_kept_through_a_failure() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var()]);
    let worktree = review.checkout(&live);
    let one = thread(
        "one",
        "RIGHT",
        3,
        "@@ -3 +3 @@\n-three\n+THREE",
        &["Loud", "Yes"],
    );
    let two = thread("two", "LEFT", 8, "@@ -8 +8 @@\n-eight", &["Why?"]);
    review.page("", Some("next"), &[one]);
    review.page("next", None, std::slice::from_ref(&two));
    fs::write(review.file("wait"), "").unwrap();

    let mut app = App::new(&live);
    let topic = Topic::PullReview {
        worktree: worktree.clone(),
    };
    let handle = app.subscribe(topic);
    let first = wait(&mut app, handle, "the first read", |r| r.reading);
    assert_eq!(first.pull.as_ref().unwrap().owner, "acme");
    assert_eq!(first.at, None);
    fs::remove_file(review.file("wait")).unwrap();
    let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    assert_eq!(read.at.as_ref().unwrap().head, review.head);
    assert_eq!(read.threads.len(), 2);
    assert_eq!(read.threads[0].comments[1].body, "Yes");
    assert!(read.threads.iter().all(|t| t.checked));
    assert!(!read.reading && read.failure.is_none());

    fs::write(review.file("fail"), SIGNED_OUT).unwrap();
    let again = Action::ReadReview {
        worktree: worktree.clone(),
    };
    ok(app.act(again.clone()));
    let failed = wait(&mut app, handle, "the failure", |r| r.failure.is_some());
    assert!(
        matches!(failed.failure, Some(ReviewFailure::SignedOut { .. })),
        "{failed:?}"
    );
    assert_eq!(failed.threads, read.threads);

    fs::remove_file(review.file("fail")).unwrap();
    review.page("", None, &[two]);
    ok(app.act(again));
    let read = wait(&mut app, handle, "the read after it", |r| {
        r.failure.is_none() && !r.reading
    });
    assert_eq!(read.threads.len(), 1);
}

/// Threads are placed on the content the patch on screen has, and nowhere
/// where the lines changed.
#[test]
fn threads_are_placed_on_the_patch_shown() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var()]);
    let worktree = review.checkout(&live);
    review.page(
        "",
        None,
        &[
            thread("kept", "RIGHT", 3, "@@ -3 +3 @@\n-three\n+THREE", &["a"]),
            thread("changed", "RIGHT", 8, "@@ -8 +8 @@\n-eight\n+EIGHT", &["b"]),
            thread("removed", "LEFT", 8, "@@ -8 +8 @@\n-eight", &["c"]),
        ],
    );
    let file = Path::new(&worktree.path).join("a.txt");
    fs::write(&file, format!("zero\n{}", HEAD.replace("EIGHT", "Eight"))).unwrap();
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::PullReview {
        worktree: worktree.clone(),
    });
    let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    let placed = place(&mut app, &worktree, &read);
    let patch = app.fetch(FetchReq::ChangedFile {
        worktree,
        scope: chasm_protocol::ChangeScope::Branch {},
        path: "a.txt".into(),
        old_path: None,
        ignore_whitespace: false,
    });
    let Ok(FetchBody::ChangedFile {
        patch: FilePatch::Hunks { ids, .. },
    }) = patch
    else {
        panic!("{patch:?}");
    };
    let lines = |at: &Place| match at {
        Place::Lines {
            blob, first, last, ..
        } => (blob.clone(), *first, *last),
        _ => panic!("{placed:?}"),
    };
    assert_eq!(lines(&placed[0].at), (ids.new.unwrap(), 4, 4));
    let changed = Place::Nowhere {
        why: Unplaced::Changed {},
    };
    assert_eq!(placed[1].at, changed);
    assert_eq!(lines(&placed[2].at), (ids.old.unwrap(), 8, 8));
}

/// Commits the repository lacks are fetched for the threads on them, which
/// don't wait for it, and nothing in the repository names them after.
#[test]
fn commits_pushed_elsewhere_are_fetched_to_place_threads() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var(), STAND_IN_SSH]);
    let worktree = review.checkout(&live);
    let dir = PathBuf::from(&worktree.path);
    pushed_elsewhere(&live, &mut review);
    threads_there(&review);
    let refs = git(&dir, &["for-each-ref"]);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::PullReview {
        worktree: worktree.clone(),
    });
    let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    let fetching = Some(Unplaced::Fetching {});
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [fetching, fetching, fetching]);
    let read = wait(&mut app, handle, "the fetch", |r| r.fetched == 1);
    let placed = place(&mut app, &worktree, &read);
    assert!(
        matches!(
            (&placed[0].at, &placed[1].at, &placed[2].at),
            (
                Place::Lines {
                    first: 3,
                    last: 3,
                    ..
                },
                Place::Lines {
                    first: 8,
                    last: 8,
                    ..
                },
                Place::File {}
            )
        ),
        "{placed:?}"
    );
    assert_eq!(git(&dir, &["for-each-ref"]), refs);
    let fetch_head = git(&dir, &["rev-parse", "--git-path", "FETCH_HEAD"]);
    assert!(!dir.join(fetch_head).exists());
}

/// One commit that can't be had holds up no other: not one asked for with
/// it, nor the next push.
#[test]
fn each_commit_is_fetched_for_itself() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var(), STAND_IN_SSH]);
    let worktree = review.checkout(&live);
    let remote = pushed_elsewhere(&live, &mut review);
    review.base = "0123456789012345678901234567890123456789".into();
    threads_there(&review);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::PullReview {
        worktree: worktree.clone(),
    });
    let mut read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    let fetching = Some(Unplaced::Fetching {});
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [fetching, fetching, fetching]);
    read.fetched = wait(&mut app, handle, "the fetch", |r| r.fetched == 1).fetched;
    let no_base = Some(Unplaced::BaseMissing {});
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [None, no_base, None]);

    let other = remote.with_file_name("elsewhere");
    git(&other, &["switch", "-q", "fix"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "more"]);
    git(&other, &["push", "-q", "origin", "fix"]);
    read.at.as_mut().unwrap().head = git(&other, &["rev-parse", "HEAD"]);
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [fetching, fetching, fetching]);
    wait(&mut app, handle, "the next fetch", |r| r.fetched == 2);
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [None, no_base, None]);
}

/// A fetch could bring a shallow clone's whole history along.
#[test]
fn nothing_is_fetched_into_a_shallow_clone() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var(), STAND_IN_SSH]);
    let worktree = review.checkout(&live);
    pushed_elsewhere(&live, &mut review);
    let dir = Path::new(&worktree.path);
    let shallow = dir.join(git(dir, &["rev-parse", "--git-path", "shallow"]));
    fs::write(shallow, format!("{}\n", git(dir, &["rev-parse", "HEAD~1"]))).unwrap();
    threads_there(&review);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::PullReview {
        worktree: worktree.clone(),
    });
    let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    let missing = Some(Unplaced::HeadMissing {});
    let placed = place(&mut app, &worktree, &read);
    assert_eq!(whys(&placed), [missing, missing, missing]);
}

/// What is sent follows its prompt: queued, taken back, put back, sent once
/// it goes, and still so when chasmd starts again. Sent twice under one ID,
/// as after a lost connection, it goes once.
#[test]
fn sent_threads_follow_their_prompt_and_outlive_chasmd() {
    let mut review = Review::new();
    let own = "Review comment on your changes:\n\na.rs:7\nKeep this";
    let text = &format!("{own}\n\nThe review comment from #7 follows. Fix it.\n\n1. b.rs:4\n");
    let mut q = Queue::new(&[], &[&text.replace("\n", "\\n")], &[review.var()]);
    let worktree = review.checkout(&q.live);
    let hunk = "@@ -3 +3 @@\n-three\n+THREE";
    let threads = ["one", "two"].map(|id| thread(id, "RIGHT", 3, hunk, &["Loud"]));
    review.page("", None, &threads);
    let topic = Topic::PullReview { worktree };
    let handle = q.app.subscribe(topic.clone());
    let read = wait(&mut q.app, handle, "the threads", |r| r.threads.len() == 2);
    let pull = read.pull.clone().unwrap();

    let state = |app: &App, at: usize| shown(app, handle).unwrap().threads[at].state.clone();
    ok(q.app.act(Action::LeaveOutThreads {
        pull: pull.clone(),
        threads: vec![seen(&read, 1)],
        left_out: true,
    }));
    // Shown by the time it is acknowledged.
    assert!(!shown(&q.app, handle).unwrap().threads[1].checked);

    let (session, prompt) = (q.session, new_action_id());
    let send = Action::SendReview {
        session,
        text: text.into(),
        mode: SendMode::Queue,
        threads: (pull, vec![seen(&read, 0)]),
    };
    ok(q.app.act_as(prompt, send.clone()));
    assert_eq!(state(&q.app, 0), ThreadState::Queued { session, prompt });
    let mut other = App::with_kind(&q.live, chasm_protocol::ClientKind::Ctl);
    ok(other.act_as(prompt, send));

    ok(q.app.act(Action::RemoveQueued { session, prompt }));
    wait(&mut q.app, handle, "it taken back", |r| {
        r.threads[0].checked
    });
    let draft = |q: &Queue| -> String {
        let of = [session.to_string()];
        (q.live.env.db())
            .query_row("SELECT text FROM drafts WHERE session_id = ?1", of, |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_eq!(draft(&q), own);
    ok(q.app.act(Action::RestoreQueued { session, prompt }));
    assert_eq!(draft(&q), "");
    wait(&mut q.app, handle, "it put back", |r| !r.threads[0].checked);
    q.end_turn();
    let sent = |of: ActionId| {
        move |r: &PullReview| {
            matches!(r.threads.first().map(|t| &t.state),
                Some(ThreadState::Sent { prompt, .. }) if *prompt == of)
        }
    };
    wait(&mut q.app, handle, "it sent", sent(prompt));
    support::wait_until("the agent to have it", || q.sent().len() == 2);
    assert_eq!(q.sent(), ["first", text]);

    drop(other);
    q.live.kill9();
    q.live.start();
    let mut app = App::with_kind(&q.live, chasm_protocol::ClientKind::Ctl);
    let handle = app.subscribe(topic);
    let read = wait(&mut app, handle, "it still sent", sent(prompt));
    assert!(!read.threads[1].checked);
}

/// Opened ten times in a row, the review is read once; asked for, at once; and
/// once more for an app that starts, however soon.
#[test]
fn a_review_opened_again_soon_is_not_read_again() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var()]);
    let worktree = review.checkout(&live);
    review.page("", None, &[loud()]);
    let topic = Topic::PullReview {
        worktree: worktree.clone(),
    };
    let open = |app: &mut App| {
        for _ in 0..10 {
            let handle = app.subscribe(topic.clone());
            wait(app, handle, "the threads", |r| r.at.is_some() && !r.reading);
            app.client.unsubscribe(handle);
        }
    };
    let mut app = App::new(&live);
    open(&mut app);
    assert_eq!(review.lines("reads"), 1);
    let handle = app.subscribe(topic.clone());
    let first = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    ok(app.act(Action::ReadReview { worktree }));
    // To its end: an app that starts during a read waits for that one.
    wait(&mut app, handle, "another read", |r| {
        r.at != first.at && !r.reading
    });
    assert_eq!(review.lines("reads"), 2);
    drop(app);
    let mut app = App::new(&live);
    open(&mut app);
    assert_eq!(review.lines("reads"), 3);
}

/// While `gh` can't answer, it isn't known whether a pushed branch has a
/// pull request, and that is told. Once it can, all of it is read without
/// anyone asking.
#[test]
fn a_pull_request_that_cannot_be_looked_for_is_told_and_found_later() {
    let mut review = Review::new();
    fs::write(review.file("down"), SIGNED_OUT).unwrap();
    let vars = [review.var(), FAST[0], FAST[1]];
    let live = Live::with_vars(&[], &vars);
    let worktree = review.checkout(&live);
    review.page("", None, &[loud()]);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::PullReview {
        worktree: worktree.clone(),
    });
    let told = wait(&mut app, handle, "the failure", |r| r.failure.is_some());
    let signed_out = ReviewFailure::SignedOut {
        host: "github.com".into(),
    };
    assert_eq!((told.pull, told.failure), (None, Some(signed_out)));
    fs::remove_file(review.file("down")).unwrap();
    let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
    assert_eq!((read.threads.len(), read.failure), (1, None));

    // The same once the pull request is known.
    fs::write(review.file("fail"), SIGNED_OUT).unwrap();
    ok(app.act(Action::ReadReview { worktree }));
    wait(&mut app, handle, "the next failure", |r| {
        r.failure.is_some() && r.threads.len() == 1
    });
    fs::remove_file(review.file("fail")).unwrap();
    wait(&mut app, handle, "it read again", |r| r.failure.is_none());
}

/// A pull request from a fork is read where it is into, one on GitHub
/// Enterprise from there, and a draft like any other.
#[test]
fn a_review_is_read_from_the_repository_the_pull_request_is_into() {
    let fork = [
        ("origin", "git@github.com:me/widget.git"),
        ("upstream", "git@github.com:Acme/widget.git"),
    ];
    let enterprise = [("origin", "git@ghe.example.com:Acme/widget.git")];
    for (remotes, head, host) in [
        (&fork[..], "me/widget", "github.com"),
        (&enterprise[..], "Acme/widget", "ghe.example.com"),
    ] {
        let mut review = Review::new();
        let vars = [
            review.var(),
            FAST[0],
            FAST[1],
            ("GH_HOST", "ghe.example.com"),
        ];
        let live = Live::with_vars(&[], &vars);
        let worktree = review.checkout_at(&live, "widget", remotes);
        review.page("", None, &[loud()]);
        let mut node = review.node(219, head, "Acme/widget", host);
        node["isDraft"] = true.into();
        review.pulls(&[node]);
        let mut app = App::new(&live);
        let handle = app.subscribe(Topic::PullReview {
            worktree: worktree.clone(),
        });
        let read = wait(&mut app, handle, "the threads", |r| r.at.is_some());
        let pull = read.pull.unwrap();
        assert_eq!((pull.host.as_str(), pull.owner.as_str()), (host, "acme"));
        let calls = fs::read_to_string(review.file("calls")).unwrap();
        let read = calls.lines().find(|l| l.contains("reviewThreads")).unwrap();
        assert!(read.contains(&format!("--hostname {host} ")), "{read}");
        assert!(
            read.contains("o=acme") && read.contains("n=widget"),
            "{read}"
        );

        fs::write(review.file("fail"), SIGNED_OUT).unwrap();
        ok(app.act(Action::ReadReview { worktree }));
        let failed = wait(&mut app, handle, "the failure", |r| r.failure.is_some());
        let of = host.to_owned();
        assert_eq!(failed.failure, Some(ReviewFailure::SignedOut { host: of }));
    }
}

/// A used-up rate limit says when it ends, and nothing is asked until then
/// but what the user asks for.
#[test]
fn a_rate_limit_is_waited_out() {
    let mut review = Review::new();
    let live = Live::with_vars(&[], &[review.var(), FAST[0], FAST[1]]);
    let worktree = review.checkout(&live);
    let limited = "gh: API rate limit already exceeded for user ID 1009.";
    fs::write(review.file("fail"), limited).unwrap();
    let limits = r#"{"resources":{"graphql":{"limit":5000,"remaining":0,"reset":4102444800}}}"#;
    fs::write(review.file("limits.json"), limits).unwrap();
    let topic = Topic::PullReview { worktree };
    let mut app = App::new(&live);
    let handle = app.subscribe(topic.clone());
    let told = wait(&mut app, handle, "the failure", |r| r.failure.is_some());
    let until_ms = Some(4_102_444_800_000);
    assert_eq!(told.failure, Some(ReviewFailure::RateLimited { until_ms }));
    let mut other = App::with_kind(&live, chasm_protocol::ClientKind::Ctl);
    let handle = other.subscribe(topic);
    wait(&mut other, handle, "it again", |r| r.failure.is_some());
    let quiet = std::time::Duration::from_millis(700);
    assert!(!other.holds_within(quiet, |_| review.lines("reads") > 1));
}
