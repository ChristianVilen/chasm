//! Pull requests on worktree rows end to end: a real chasmd running a stub
//! `gh` against a repository with a GitHub remote.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{ChannelConnector, Client, Config, Events, Store, View};
use chasm_daemon::publish::pr::GH_BIN_ENV;
use chasm_protocol::{ActResult, Action, Checks, ClientKind, PrState, Row, Topic, WorktreeRow};
use support::TIMEOUT;
use support::app::App;
use support::live::{Live, link_script};

/// Logs its arguments and prints `$DIR/answer`, or fails if there is none:
/// signed out with `$DIR/signed-out`, else offline.
const STUB: &str = r#"
echo "$@" >> "$DIR/calls"
[ -e "$DIR/signed-out" ] && { echo "To get started with GitHub CLI, please run:  gh auth login" >&2; exit 4; }
[ -e "$DIR/answer" ] || { echo "gh: offline" >&2; exit 1; }
cat "$DIR/answer"
"#;

/// chasmd's pull request schedule runs five times faster: a push is read
/// after 1s rather than 5s, pending checks every 6s rather than 30s. Refs
/// are still probed only every 20s, longer than the tests wait.
const PR_UNIT: (&str, &str) = ("CHASM_TEST_PR_UNIT_MS", "200");

/// Longer than the scaled focus probe: refs not read for this long are
/// read when a window becomes active.
const PAST_FOCUS_PROBE: Duration = Duration::from_millis(1200);

fn answer(dir: &Path, number: u64, state: &str, draft: bool, checks: &str) {
    let json = format!(
        r#"{{"data":{{"r0":{{"b0":{{"nodes":[{{"number":{number},"url":"https://github.com/acme/widget/pull/{number}","state":"{state}","isDraft":{draft},"reviewDecision":null,"headRepository":{{"nameWithOwner":"acme/widget"}},"statusCheckRollup":{{"state":"{checks}"}}}}]}}}}}}}}"#
    );
    fs::write(dir.join("answer.tmp"), json).unwrap();
    fs::rename(dir.join("answer.tmp"), dir.join("answer")).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Rows of the Index topic, waited on.
struct Index {
    client: Client,
    events: Events,
    store: Store,
    handle: chasm_client::TopicHandle,
}

impl Index {
    fn new(live: &Live) -> Self {
        let (client, events) = Client::start(
            Config {
                channel: live.env.paths.channel.to_string(),
                kind: ClientKind::App,
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
            },
            ChannelConnector::new(live.env.paths.clone(), false),
        );
        let handle = client.subscribe(Topic::Index {});
        let mut store = Store::new();
        store.track(handle, Topic::Index {});
        Self {
            client,
            events,
            store,
            handle,
        }
    }

    /// Waits until the linked worktree's row satisfies `cond`.
    fn wait(&mut self, what: &str, cond: impl Fn(&WorktreeRow) -> bool) -> WorktreeRow {
        self.wait_any(what, |w| !w.main && cond(w))
    }

    /// Waits until some worktree's row satisfies `cond`.
    fn wait_any(&mut self, what: &str, cond: impl Fn(&WorktreeRow) -> bool) -> WorktreeRow {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(View::Index(rows)) = self.store.get(self.handle).map(|s| &s.view)
                && let Some(w) = rows.iter().find_map(|(_, r)| match r {
                    Row::Worktree(w) if cond(w) => Some(w.clone()),
                    _ => None,
                })
            {
                return w;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            self.store
                .apply(event)
                .unwrap_or_else(|d| panic!("{what}: desync {d:?}"));
        }
    }
}

/// A branch's pull request shows on its worktree, follows a push, and is
/// shown from the database after a restart before `gh` answers. Once `gh`
/// is signed out, it isn't shown.
#[test]
fn a_worktrees_pull_request_follows_pushes_and_survives_a_restart() {
    let stub = tempfile::tempdir().unwrap();
    let gh = stub.path().join("gh");
    link_script(
        &gh,
        &format!("#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\n{STUB}"),
    );
    answer(stub.path(), 7, "OPEN", false, "SUCCESS");
    let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
    let mut live = Live::with_vars(&[], &[(GH_BIN_ENV, gh), PR_UNIT]);

    let repo = live.env.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:Acme/widget.git"],
    );
    git(
        &repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/origin/feature", &head]);

    let mut index = Index::new(&live);
    let Response::ProjectAdded { .. } = live.ctl(Ctl::ProjectAdd {
        path: repo.clone(),
        name: None,
    }) else {
        panic!("not added");
    };
    let row = index.wait("the open pull request", |w| w.pr.is_some());
    let pr = row.pr.unwrap();
    assert_eq!(row.branch.as_deref(), Some("feature"));
    assert_eq!(
        (pr.number, pr.state, pr.checks),
        (7, PrState::Open, Some(Checks::Passing))
    );
    assert_eq!(pr.url, "https://github.com/acme/widget/pull/7");
    let calls = fs::read_to_string(stub.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    // Only reads, with the branch and repository as variables.
    assert!(calls.starts_with("api graphql --hostname github.com -f query=query("));
    assert!(calls.contains("-f b0=feature") && calls.contains("-f o0=acme"));

    // A push moves the tracking ref: noticed when a window becomes active,
    // once the refs weren't read for a few (scaled) seconds.
    answer(stub.path(), 7, "OPEN", true, "PENDING");
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "y"]);
    let pushed = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/feature", &pushed],
    );
    std::thread::sleep(PAST_FOCUS_PROBE);
    index.client.focused();
    let row = index.wait("the draft after the push", |w| {
        w.pr.as_ref().is_some_and(|p| p.state == PrState::Draft)
    });
    assert_eq!(row.pr.unwrap().checks, Some(Checks::Pending));

    // After a restart, with gh failing, the stored answer shows.
    fs::remove_file(stub.path().join("answer")).unwrap();
    drop(index);
    live.kill9();
    live.start();
    let mut index = Index::new(&live);
    live.ctl(Ctl::ProjectAdd {
        path: repo,
        name: None,
    });
    index.wait("the stored pull request", |w| {
        w.pr.as_ref().is_some_and(|p| p.state == PrState::Draft)
    });

    // Pending checks are read again within 30 (scaled) seconds, signed out.
    fs::write(stub.path().join("signed-out"), "").unwrap();
    index.wait("no pull request when signed out", |w| w.pr.is_none());
}

/// HEADs moved outside chasm, in the main checkout and in a linked
/// worktree, show within a second or so without a refresh: a switched
/// branch with its own pull request, a detached HEAD with none, and a
/// commit's new HEAD.
#[test]
fn heads_moved_outside_chasm_follow_with_their_pull_requests() {
    let stub = tempfile::tempdir().unwrap();
    let gh = stub.path().join("gh");
    link_script(
        &gh,
        &format!("#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\n{STUB}"),
    );
    answer(stub.path(), 7, "OPEN", false, "SUCCESS");
    let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
    let live = Live::with_vars(&[], &[(GH_BIN_ENV, gh), PR_UNIT]);

    let repo = live.env.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:Acme/widget.git"],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    for branch in ["feature", "other"] {
        git(&repo, &["branch", branch]);
        let tracking = format!("refs/remotes/origin/{branch}");
        git(&repo, &["update-ref", &tracking, &head]);
    }
    git(&repo, &["checkout", "-q", "feature"]);
    git(&repo, &["worktree", "add", "-q", "../repo-wt", "-b", "two"]);
    let linked = live.env.home.path().join("repo-wt");

    let mut index = Index::new(&live);
    let Response::ProjectAdded { .. } = live.ctl(Ctl::ProjectAdd {
        path: repo.clone(),
        name: None,
    }) else {
        panic!("not added");
    };
    index.wait_any("the main checkout's pull request", |w| {
        w.main
            && w.branch.as_deref() == Some("feature")
            && w.pr.as_ref().is_some_and(|p| p.number == 7)
    });
    index.wait("the linked worktree's row", |w| {
        w.branch.as_deref() == Some("two")
    });

    let outside =
        |index: &mut Index, what: &str, change: &dyn Fn(), cond: &dyn Fn(&WorktreeRow) -> bool| {
            let at = Instant::now();
            change();
            let row = index.wait_any(what, cond);
            let took = at.elapsed();
            assert!(took < Duration::from_secs(3), "{what} took {took:?}");
            row
        };
    // The switched branch shows at once, and the old pull request goes
    // with the old branch; the new one's lookup follows.
    answer(stub.path(), 8, "OPEN", false, "SUCCESS");
    let row = outside(
        &mut index,
        "the main checkout's switched branch",
        &|| drop(git(&repo, &["checkout", "-q", "other"])),
        &|w| w.main && w.branch.as_deref() == Some("other"),
    );
    assert!(row.pr.as_ref().is_none_or(|p| p.number == 8), "{row:?}");
    index.wait_any("the switched branch's pull request", |w| {
        w.main
            && w.branch.as_deref() == Some("other")
            && w.pr.as_ref().is_some_and(|p| p.number == 8)
    });
    outside(
        &mut index,
        "the main checkout's detached HEAD",
        &|| drop(git(&repo, &["checkout", "-q", "--detach"])),
        &|w| w.main && w.branch.is_none() && w.pr.is_none(),
    );

    // A linked worktree's commit moves its HEAD, and a switch its branch.
    let row = outside(
        &mut index,
        "the linked worktree's commit",
        &|| drop(git(&linked, &["commit", "-q", "--allow-empty", "-m", "y"])),
        &|w| !w.main && w.head.as_deref() != Some(head.as_str()),
    );
    assert_eq!(row.head, Some(git(&linked, &["rev-parse", "HEAD"])));
    outside(
        &mut index,
        "the linked worktree's switched branch",
        &|| drop(git(&linked, &["switch", "-q", "-c", "three"])),
        &|w| !w.main && w.branch.as_deref() == Some("three"),
    );
}

/// A merged pull request whose head is HEAD shows the branch's commits as
/// in it, not unpushed, once the remote branch is gone; a commit on top
/// makes HEAD differ, which isn't evidence.
#[test]
fn a_merged_pull_request_at_head_is_merge_evidence() {
    let stub = tempfile::tempdir().unwrap();
    let gh = stub.path().join("gh");
    link_script(
        &gh,
        &format!("#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\n{STUB}"),
    );
    let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
    let live = Live::with_vars(&[], &[(GH_BIN_ENV, gh)]);

    let repo = live.env.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let main = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", &main]);
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:Acme/widget.git"],
    );
    git(
        &repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    let wt = repo.parent().unwrap().join("repo-wt");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let head = git(&wt, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/origin/feature", &head]);
    let json = format!(
        r#"{{"data":{{"r0":{{"b0":{{"nodes":[{{"number":9,"url":"https://github.com/acme/widget/pull/9","state":"MERGED","isDraft":false,"reviewDecision":null,"headRefOid":"{head}","baseRefName":"main","headRepository":{{"nameWithOwner":"acme/widget"}},"baseRepository":{{"nameWithOwner":"acme/widget"}},"statusCheckRollup":null}}]}}}}}}}}"#
    );
    fs::write(stub.path().join("answer"), json).unwrap();

    let mut index = Index::new(&live);
    let Response::ProjectAdded { project_id, .. } = live.ctl(Ctl::ProjectAdd {
        path: repo.clone(),
        name: None,
    }) else {
        panic!("not added");
    };
    let row = index.wait("the merged pull request", |w| w.pr.is_some());
    assert_eq!(row.pr.unwrap().head_sha.as_deref(), Some(head.as_str()));
    // Squash-merged, and the remote branch deleted and pruned.
    git(&repo, &["update-ref", "-d", "refs/remotes/origin/feature"]);

    let mut app = support::app::App::with_kind(&live, ClientKind::Ctl);
    let worktree = chasm_protocol::WorktreeRef {
        project: chasm_protocol::ProjectId(project_id),
        path: fs::canonicalize(&wt)
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    };
    let deadline = Instant::now() + TIMEOUT;
    let mut inspect = || loop {
        match app.fetch(chasm_protocol::FetchReq::InspectWorktree {
            worktree: worktree.clone(),
        }) {
            Ok(chasm_protocol::FetchBody::InspectWorktree { inspection }) => break *inspection,
            // Not welcomed yet.
            Err(chasm_protocol::FetchError::Internal { message })
                if message == "disconnected" && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50))
            }
            other => panic!("{other:?}"),
        }
    };
    let found = inspect();
    let merge = found.merge.clone().expect("evidence on a branch");
    assert!(merge.merged_at_head(), "{merge:?}");
    assert_eq!(merge.base_ref.as_deref(), Some("origin/main"));
    assert_eq!(merge.in_base, Some(false), "squashed, so not in main");
    assert_eq!(found.unpushed_count, 1);
    assert_eq!(found.commits_lost(true), 0, "it is in the merged PR");
    assert_eq!(found.commits_kept(), "its commit is in merged PR #9");

    git(&wt, &["commit", "-q", "--allow-empty", "-m", "follow-up"]);
    let found = inspect();
    let merge = found.merge.clone().unwrap();
    assert!(merge.merged_differs() && !merge.merged_at_head());
    assert_eq!(found.commits_lost(true), 2);
}

/// With `worktree.remove_on_merge` naming its project, a worktree whose
/// open pull request merges at its HEAD is removed, with its branch, once
/// no app shows it, and the app is told.
#[test]
fn a_worktree_is_removed_when_its_pull_request_merges() {
    merged_removal(false, false)
}
/// An agent at work in it keeps it, whatever merged its branch.
#[test]
fn automatic_removal_waits_for_an_agent_at_work() {
    merged_removal(false, true)
}
#[test]
fn automatic_removal_stops_at_a_failed_pre_remove() {
    merged_removal(true, false)
}
fn merged_removal(fail_hook: bool, busy: bool) {
    let stub = tempfile::tempdir().unwrap();
    let gh = stub.path().join("gh");
    link_script(
        &gh,
        &format!("#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\n{STUB}"),
    );
    let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
    let script = crate::worktrees::mid_turn();
    let scripts: &[&str] = if busy { &[&script] } else { &[] };
    let live = Live::with_config(
        scripts,
        &[
            (GH_BIN_ENV, gh),
            PR_UNIT,
            ("CHASM_TEST_MERGE_REMOVAL_UNIT_MS", "100"),
        ],
        "worktree:\n  remove_on_merge: [repo]\n",
    );

    let repo = live.env.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let main = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", &main]);
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:Acme/widget.git"],
    );
    git(
        &repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    let wt = fs::canonicalize(repo.parent().unwrap().join("repo-wt")).unwrap();
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let head = git(&wt, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/origin/feature", &main]);
    let pull = |state: &str| {
        let json = format!(
            r#"{{"data":{{"r0":{{"b0":{{"nodes":[{{"number":9,"url":"https://github.com/acme/widget/pull/9","state":"{state}","isDraft":false,"reviewDecision":null,"headRefOid":"{head}","baseRefName":"main","headRepository":{{"nameWithOwner":"acme/widget"}},"baseRepository":{{"nameWithOwner":"acme/widget"}},"statusCheckRollup":null}}]}}}}}}}}"#
        );
        fs::write(stub.path().join("answer.tmp"), json).unwrap();
        fs::rename(stub.path().join("answer.tmp"), stub.path().join("answer")).unwrap();
    };
    pull("OPEN");
    if fail_hook {
        fs::write(
            repo.join(".chasm.yaml"),
            "worktree: {hooks: {pre_remove: ['exit 9']}}",
        )
        .unwrap();
    }
    let mut index = Index::new(&live);
    let Response::ProjectAdded { project_id, .. } = live.ctl(Ctl::ProjectAdd {
        path: repo.clone(),
        name: None,
    }) else {
        panic!("not added");
    };
    index.wait("the open pull request", |w| w.pr.is_some());
    let worktree = chasm_protocol::WorktreeRef {
        project: chasm_protocol::ProjectId(project_id),
        path: wt.to_string_lossy().into_owned(),
    };
    // The app shows it.
    index.client.showing(chasm_client::Showing {
        worktrees: vec![worktree.clone()],
        ..Default::default()
    });

    // Pushed and merged: read again when a window becomes active.
    pull("MERGED");
    git(&repo, &["update-ref", "refs/remotes/origin/feature", &head]);
    std::thread::sleep(PAST_FOCUS_PROBE);
    index.client.focused();
    index.wait("the merged pull request", |w| {
        w.pr.as_ref().is_some_and(|p| p.state == PrState::Merged)
    });
    // Past its grace and quiet windows, shown, it stays. Once is enough.
    if !fail_hook && !busy {
        std::thread::sleep(Duration::from_secs(3));
        assert!(wt.exists(), "removed while shown");
    }

    if busy {
        let mut ctl = App::with_kind(&live, ClientKind::Ctl);
        let session = match ctl.act(Action::NewSession {
            parent: None,
            harness: chasm_model::Harness::Claude,
            cwd: worktree.path.clone(),
            resume: None,
            fork: false,
            ask_approvals: false,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        }) {
            ActResult::Done {
                created: Some(chasm_protocol::Created::Session { session }),
                ..
            } => session,
            other => panic!("{other:?}"),
        };
        ctl.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: "one".into(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        index.client.showing(chasm_client::Showing::default());
        support::wait_until("the removal to be held by the agent", || {
            let query =
                "SELECT COALESCE(MAX(hold), '') FROM merge_removals WHERE state = 'waiting'";
            let hold: String = live.env.db().query_row(query, [], |r| r.get(0)).unwrap();
            hold.contains("an agent is at work")
        });
        assert!(wt.exists());
        return;
    }

    // Shown no more, it goes, and the app is told.
    index.client.showing(chasm_client::Showing::default());
    let deadline = Instant::now() + TIMEOUT;
    if fail_hook {
        loop {
            if live.env.db().query_row("SELECT EXISTS(SELECT 1 FROM merge_removals WHERE state='gave_up' AND hold!='')",[],|row|row.get::<_,bool>(0)).unwrap(){
                assert!(wt.exists());
                assert_eq!(git(&repo,&["rev-parse","feature"]),head);
                return
            }
            assert!(Instant::now() < deadline, "no failed removal");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let removed = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match index.events.recv_timeout(left) {
            Ok(chasm_client::Event::WorktreeRemoved {
                worktree,
                pr,
                snapshot,
                ..
            }) => break (worktree, pr, snapshot),
            Ok(event) => {
                let _ = index.store.apply(event);
            }
            Err(_) => panic!(
                "not removed: {}",
                fs::read_to_string(live.env.chasmd_log()).unwrap_or_default()
            ),
        }
    };
    assert_eq!(removed.0, worktree);
    assert_eq!(removed.1, 9);
    assert!(removed.2.starts_with("refs/"), "{}", removed.2);
    assert!(!wt.exists());
    assert_eq!(git(&repo, &["branch", "--list", "feature"]), "");
}
