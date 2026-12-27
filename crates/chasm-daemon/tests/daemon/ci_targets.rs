//! CI watches of a named branch, tag or workflow run, against a stand-in
//! `gh` that answers from files.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_model::{ChasmSource, ItemBody, PromptSource, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, CiCommand, CiTarget, Created, FetchBody, FetchError, FetchReq, SendMode,
    Topic,
};
use serde_json::{Value, json};

use crate::commands::send;
use crate::support::app::App;
use crate::support::live::{Live, link_script};
use crate::support::wait_until;

/// Answers a GraphQL read of a ref from the file named after it, and a REST
/// read from the file named after its path.
const GH: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
case "$*" in
 *'pullRequests(headRefName:$branch'*) echo '{"data":{"repository":{"pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}';;
 *graphql*refs/*) name=$(printf %s "$*" | sed 's/.*"refs\/\([^"]*\)".*/\1/' | tr / _)
   test -e "$name" && cat "$name" || echo '{"data":{"repository":{"ref":null}}}';;
 *graphql*) echo '{}';;
 *) for last; do :; done
   name=$(printf %s "${last%%\?*}" | tr / _)
   test -e "$name" && cat "$name" || { echo 'gh: Not Found (HTTP 404)' >&2; exit 1; };;
esac
"#;
const RUN: &str = "repos_acme_widget_actions_runs_5";

struct Fx {
    /// chasmd takes one app at a time.
    app: RefCell<Option<App>>,
    live: Live,
    stub: tempfile::TempDir,
    main: PathBuf,
    /// A linked worktree with a detached HEAD.
    release: PathBuf,
    id: String,
    session: SessionId,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn sha(c: &str) -> String {
    c.repeat(40)
}
/// A job of the commit's checks: its ID and conclusion, "" while it runs.
fn check((id, conclusion): &(&str, &str)) -> Value {
    let status = match *conclusion {
        "" => "IN_PROGRESS",
        _ => "COMPLETED",
    };
    let steps = if id.starts_with("unrun") { 0 } else { 4 };
    json!({"id":id,"name":id,"checkSuite":{"id":"s","workflowRun":{"databaseId":5}},
        "status":status,"conclusion":conclusion,"steps":{"totalCount":steps}})
}
fn commit(head: &str, checks: &[(&str, &str)]) -> Value {
    let any = |c: &str| checks.iter().any(|(_, x)| *x == c);
    let state = match () {
        _ if any("FAILURE") || any("CANCELLED") => "FAILURE",
        _ if any("") => "PENDING",
        _ => "SUCCESS",
    };
    let roll = (!checks.is_empty()).then(|| {
        json!({"state":state,"contexts":{"totalCount":checks.len(),
            "pageInfo":{"hasNextPage":false},
            "nodes":checks.iter().map(check).collect::<Vec<_>>()}})
    });
    json!({"oid":head,"statusCheckRollup":roll})
}

impl Fx {
    fn new() -> Self {
        let stub = tempfile::tempdir().unwrap();
        let gh = stub.path().join("gh");
        link_script(&gh, GH);
        let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
        let live = Live::with_config(
            &["### respond", "### respond"],
            &[
                (chasm_daemon::publish::pr::GH_BIN_ENV, gh),
                ("CHASM_TEST_PR_UNIT_MS", "10"),
            ],
            "",
        );
        let main = live.env.home.path().canonicalize().unwrap().join("widget");
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(
            &main,
            &["remote", "add", "origin", "git@github.com:acme/widget.git"],
        );
        git(&main, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&main, &["branch", "-q", "-u", "origin/main"]);
        let release = main.with_file_name("release");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                release.to_str().unwrap(),
            ],
        );
        git(
            &release,
            &["commit", "-q", "--allow-empty", "-m", "release"],
        );
        assert!(matches!(
            live.ctl(Ctl::ProjectAdd {
                path: main.clone(),
                name: None,
            }),
            Response::ProjectAdded { .. }
        ));
        let Response::SessionStarted { session_id, .. } = live.ctl(Ctl::SessionNew {
            cwd: main.clone(),
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
        }) else {
            panic!()
        };
        let session = session_id.parse().unwrap();
        let mut app = App::new(&live);
        app.act(send(session, "done", SendMode::Queue));
        wait_until("first turn", || {
            live.live_state(&session_id).last_turn_end.is_some()
        });
        Self {
            app: RefCell::new(Some(app)),
            live,
            stub,
            main,
            release,
            id: session_id,
            session,
        }
    }
    fn write(&self, name: &str, answer: Value) {
        // Whole at once: chasmd may be reading.
        let new = self.stub.path().join("new");
        fs::write(&new, answer.to_string()).unwrap();
        fs::rename(new, self.stub.path().join(name)).unwrap();
    }
    fn git_ref(&self, name: &str, target: Value) {
        self.write(
            name,
            json!({"data":{"repository":{"ref":{"target":target}}}}),
        );
    }
    /// Run 5 in `attempt`, and that attempt's jobs: ID, conclusion, runner.
    fn run(&self, attempt: u64, conclusion: Option<&str>, jobs: &[(&str, Option<&str>, &str)]) {
        let status = |c: Option<&str>| c.map_or("in_progress", |_| "completed");
        let jobs: Vec<_> = jobs
            .iter()
            .map(|(id, c, runner)| {
                json!({"node_id":id,"name":id,"status":status(*c),"conclusion":c,
                    "runner_name":runner,"completed_at":c.map(|_| "2026-12-23T00:00:00Z")})
            })
            .collect();
        self.write(
            &format!("{RUN}_attempts_{attempt}_jobs"),
            json!({"total_count":jobs.len(),"jobs":jobs}),
        );
        self.write(
            RUN,
            json!({"name":"Release","run_attempt":attempt,"status":status(conclusion),
                "conclusion":conclusion,"head_sha":sha("a"),"check_suite_node_id":"CS",
                "run_started_at":"2026-12-22T00:00:00Z"}),
        );
    }
    fn fetch(&self, command: CiCommand) -> Result<String, String> {
        let session = self.session;
        match self
            .app
            .borrow_mut()
            .as_mut()
            .unwrap()
            .fetch(FetchReq::Ci { session, command })
        {
            Ok(FetchBody::Ci { text }) => Ok(text),
            Err(FetchError::Internal { message }) => Err(message),
            other => panic!("{other:?}"),
        }
    }
    fn watch(&self, target: CiTarget, head: Option<&str>) -> Result<String, String> {
        self.fetch(CiCommand::WatchTarget {
            target,
            dir: self.release.to_str().unwrap().into(),
            head: head.map(str::to_owned),
            success: Some(true),
            after_run: None,
            takeover: None,
        })
    }
    fn ordinary(&self, head: Option<&str>) -> Result<String, String> {
        self.fetch(CiCommand::Watch {
            head: head.map(str::to_owned),
            success: Some(true),
            after_run: None,
            takeover: None,
        })
    }
    fn status(&self) -> String {
        self.fetch(CiCommand::Status).unwrap()
    }
    /// Archives the session; whether that stopped a CI watch.
    fn archive(&self) -> bool {
        let archive = Action::Archive {
            session: self.session,
            force: false,
        };
        match self.app.borrow_mut().as_mut().unwrap().act(archive) {
            ActResult::Done { created, .. } => {
                matches!(created, Some(Created::Archived { stopped }) if stopped.ci_watches == 1)
            }
            other => panic!("{other:?}"),
        }
    }
    fn restore(&self) {
        let session = self.session;
        wait_until("the restore", || {
            let mut app = self.app.borrow_mut();
            let restored = app.as_mut().unwrap().act(Action::Restore { session });
            matches!(restored, ActResult::Done { .. })
        });
    }
    /// The latest word on CI in the chat.
    fn notice(&self) -> String {
        let latest = "SELECT text FROM ci_notices ORDER BY rowid DESC LIMIT 1";
        let db = self.live.env.db();
        db.query_row(latest, [], |r| r.get(0)).unwrap()
    }
    fn unwatch(&self) {
        self.fetch(CiCommand::Stop { generation: None }).unwrap();
    }
    /// What the session was woken with.
    fn wakes(&self) -> Vec<String> {
        (self.live.timeline(&self.id).into_iter())
            .filter_map(|(_, item)| match item.body {
                ItemBody::UserMessage {
                    text,
                    source:
                        Some(PromptSource::Chasm {
                            reason: ChasmSource::Ci {},
                        }),
                    ..
                } => Some(text),
                _ => None,
            })
            .collect()
    }
    fn woken(&self, n: usize) -> String {
        wait_until(&format!("wake {n}"), || self.wakes().len() >= n);
        let wakes = self.wakes();
        assert_eq!(wakes.len(), n, "{wakes:#?}");
        wakes[n - 1].clone()
    }
}

fn run5() -> CiTarget {
    CiTarget::Run { id: 5 }
}
fn tag() -> CiTarget {
    CiTarget::Tag { name: "v1".into() }
}
fn branch(name: &str) -> CiTarget {
    CiTarget::Branch { name: name.into() }
}

#[test]
fn ci_run_is_followed_into_its_retries_across_a_restart() {
    let mut fx = Fx::new();
    fx.run(1, None, &[("build", None, "")]);
    let text = fx.watch(run5(), None).unwrap();
    assert!(
        text.contains("github.com/acme/widget/actions/runs/5"),
        "{text}"
    );
    assert!(text.contains("attempt 1 · Pending"), "{text}");
    fx.run(1, Some("failure"), &[("build", Some("cancelled"), "")]);
    let text = fx.woken(1);
    assert!(
        text.contains("build · cancelled before a runner took it"),
        "{text}"
    );
    assert!(text.contains("0 failed, 1 never ran"), "{text}");
    // Nothing a checkout does pauses it.
    git(&fx.main, &["checkout", "-qb", "elsewhere"]);
    assert!(!fx.status().contains("paused"));
    fx.app.take();
    fx.live.kill9();
    fx.live.start();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("session after restart", |a| {
        a.summary(index, fx.session).is_some()
    });
    fx.app.replace(Some(app));
    fx.run(2, None, &[("build-2", None, "")]);
    wait_until("the retry", || fx.status().contains("attempt 2 · Pending"));
    fx.run(2, Some("success"), &[("build-2", Some("success"), "r")]);
    let text = fx.woken(2);
    assert!(text.contains("attempt 2 · Passing · 1 passed"), "{text}");
    fs::remove_file(fx.stub.path().join(RUN)).unwrap();
    let text = fx.woken(3);
    assert!(
        text.contains("workflow run 5 is no longer on GitHub"),
        "{text}"
    );
    wait_until("the end", || fx.status() == "Not watching CI");
}

#[test]
fn ci_tag_covers_late_checks_and_tells_of_a_move_and_deletion() {
    let fx = Fx::new();
    let annotated = |c: Value| json!({"oid":sha("e"),"target":c});
    let at = |head: &str, checks: &[(&str, &str)]| {
        fx.git_ref("tags_v1", annotated(commit(&sha(head), checks)))
    };
    at("a", &[("mac", "SUCCESS")]);
    let text = fx.watch(tag(), Some(&sha("a"))).unwrap();
    assert!(text.contains("/acme/widget/releases/tag/v1"), "{text}");
    assert!(text.contains("Passing so far"), "{text}");
    assert!(fx.woken(1).contains("Passing · 1 passed"));
    // Another workflow starts, and its checks are told as well.
    at("a", &[("mac", "SUCCESS"), ("publish", "")]);
    wait_until("the late check", || fx.status().contains("1 running"));
    at("a", &[("mac", "SUCCESS"), ("publish", "FAILURE")]);
    assert!(fx.woken(2).contains("publish · Failing"));
    at("a", &[("mac", "SUCCESS"), ("publish-2", "SUCCESS")]);
    assert!(fx.woken(3).contains("2 passed"));
    at("b", &[("unrun", "CANCELLED"), ("mac-2", "")]);
    let text = fx.woken(4);
    let moved = format!("The tag moved from {} to {}", sha("a"), sha("b"));
    assert!(text.contains(&moved), "{text}");
    assert!(
        text.contains("unrun · cancelled before a runner took it"),
        "{text}"
    );
    fs::remove_file(fx.stub.path().join("tags_v1")).unwrap();
    assert!(fx.woken(5).contains("tag v1 is no longer on GitHub"));
    wait_until("the end", || fx.status() == "Not watching CI");
}

#[test]
fn ci_named_branch_doesnt_depend_on_the_checkout() {
    let fx = Fx::new();
    let head = git(&fx.release, &["rev-parse", "HEAD"]);
    fx.git_ref("heads_main", commit(&sha("a"), &[("main-check", "")]));
    fx.git_ref("heads_candidate", commit(&sha("b"), &[("old", "SUCCESS")]));
    // A push GitHub doesn't show yet is waited for.
    let pushed = "refs/remotes/origin/candidate";
    git(&fx.release, &["update-ref", pushed, "HEAD"]);
    let text = fx.watch(branch("candidate"), Some(&head)).unwrap();
    assert!(text.contains("/acme/widget/tree/candidate"), "{text}");
    assert!(text.contains(&format!("expected {head}")), "{text}");
    fx.git_ref("heads_candidate", commit(&head, &[("ci", "FAILURE")]));
    assert!(fx.woken(1).contains("ci · Failing"));
    // One watch per session, whichever way it was named.
    fx.run(1, None, &[]);
    for other in [fx.watch(run5(), None), fx.ordinary(None)] {
        assert_eq!(
            other,
            Err("already watching another target, unwatch first".into())
        );
    }
    fx.unwatch();

    // The session's main isn't at the release's commit: say what is.
    let refused = fx.ordinary(Some(&head)).unwrap_err();
    for part in ["/tree/main", &sha("a"), "--branch candidate"] {
        assert!(refused.contains(part), "{refused}");
    }
    git(&fx.release, &["update-ref", "-d", pushed]);
    git(&fx.release, &["tag", "v1"]);
    let refused = fx.ordinary(Some(&head)).unwrap_err();
    assert!(refused.contains("--tag v1 or --run ID"), "{refused}");
    assert_eq!(fx.status(), "Not watching CI");
    // Its own commits are what it was asked to follow.
    let own = git(&fx.main, &["rev-parse", "HEAD"]);
    let text = fx.ordinary(Some(&own)).unwrap();
    assert!(text.contains(&format!("expected {own}")), "{text}");
    fx.unwatch();
}

#[test]
fn ci_target_errors_come_at_once() {
    let fx = Fx::new();
    fx.run(1, None, &[]);
    fx.git_ref("tags_v1", commit(&sha("a"), &[]));
    let err = |target, head: Option<&str>| fx.watch(target, head).unwrap_err();
    let missing = CiTarget::Run { id: 6 };
    assert_eq!(
        err(missing, None),
        "no workflow run 6 in acme/widget on GitHub"
    );
    let missing = CiTarget::Tag { name: "v2".into() };
    assert_eq!(err(missing, None), "no tag v2 in acme/widget on GitHub");
    assert_eq!(
        err(branch("gone"), None),
        "no branch gone in acme/widget on GitHub"
    );
    for target in [run5(), tag()] {
        let text = err(target, Some(&sha("c")));
        assert!(
            text.contains(&format!("is at {}, not {}", sha("a"), sha("c"))),
            "{text}"
        );
    }
    assert_eq!(
        err(run5(), Some("abc")),
        "expected a full 40-digit SHA".to_owned()
    );
    assert_eq!(fx.status(), "Not watching CI");
    // Without a target, a detached checkout has nothing to follow.
    git(&fx.main, &["checkout", "-q", "--detach"]);
    let text = fx.ordinary(None).unwrap_err();
    assert!(
        text.starts_with("detached HEAD") && text.contains("--run"),
        "{text}"
    );
    assert!(fx.watch(tag(), None).is_ok());
}

/// A watch in the form v0.1.8 stored it goes on as it was.
#[test]
fn ci_watch_of_the_previous_release_goes_on() {
    let mut fx = Fx::new();
    fx.git_ref("heads_main", commit(&sha("a"), &[("ci", "")]));
    fx.ordinary(None).unwrap();
    fx.app.take();
    fx.live.kill9();
    let db = fx.live.env.db();
    let state: String = db
        .query_row("SELECT state FROM ci_watches", [], |r| r.get(0))
        .unwrap();
    let mut state: Value = serde_json::from_str(&state).unwrap();
    let keep = |v: &mut Value, keys: &[&str]| {
        let v = v.as_object_mut().unwrap();
        v.retain(|k, _| keys.contains(&k.as_str()));
        assert_eq!(v.len(), keys.len());
    };
    keep(
        &mut state,
        &[
            "generation",
            "session",
            "project",
            "git_dir",
            "remote_branch",
            "revision",
            "path",
            "branch",
            "base",
            "number",
            "success",
            "history",
        ],
    );
    keep(
        &mut state["history"],
        &[
            "snapshot",
            "expected",
            "mismatch",
            "misses",
            "expired",
            "suppressed",
            "delivered",
            "green",
            "failures",
            "warned",
            "quiet",
        ],
    );
    db.execute("UPDATE ci_watches SET state=?1", [state.to_string()])
        .unwrap();
    drop(db);
    fx.live.start();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("session after restart", |a| {
        a.summary(index, fx.session).is_some()
    });
    fx.app.replace(Some(app));
    assert!(fx.status().contains("/tree/main"), "{}", fx.status());
    fx.git_ref("heads_main", commit(&sha("a"), &[("ci", "SUCCESS")]));
    let text = fx.woken(1);
    assert!(
        text.contains("Passing · 1 passed, 0 failed, 0 running"),
        "{text}"
    );
    // It is still the checkout's.
    git(&fx.main, &["checkout", "-qb", "elsewhere"]);
    assert!(fx.status().contains("paused"));
}

/// The watch an archive ended goes on after a restart and a restore, and
/// tells what happened since. One whose target is gone by then ends with a
/// notice, without waking the agent.
#[test]
fn a_restored_session_watches_ci_again() {
    let mut fx = Fx::new();
    fx.git_ref("heads_topic", commit(&sha("a"), &[("ci", "")]));
    // Nothing watched, nothing stopped or brought back.
    assert!(!fx.archive());
    fx.restore();
    assert_eq!(fx.status(), "Not watching CI");

    fx.watch(branch("topic"), None).unwrap();
    assert!(fx.archive());
    assert_eq!(fx.status(), "Not watching CI");
    fx.app.take();
    fx.live.kill9();
    fx.live.start();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("session after restart", |a| {
        a.summary(index, fx.session).is_some()
    });
    fx.app.replace(Some(app));
    fx.git_ref("heads_topic", commit(&sha("a"), &[("ci", "FAILURE")]));
    assert!(fx.wakes().is_empty());
    let before = fx.live.live_state(&fx.id).last_turn;
    fx.restore();
    assert!(fx.woken(1).contains("ci · Failing"));
    // The wake-up shows before its turn ends, and a session at work isn't
    // archived.
    wait_until("the turn it was woken for to end", || {
        let live = fx.live.live_state(&fx.id);
        live.last_turn != before && live.turn == TurnState::Idle {}
    });

    assert!(fx.archive());
    fs::remove_file(fx.stub.path().join("heads_topic")).unwrap();
    fx.restore();
    wait_until("the end", || fx.status() == "Not watching CI");
    let notice = fx.notice();
    assert!(
        notice.contains("CI watch ended, its target is no longer on GitHub"),
        "{notice}"
    );
    assert_eq!(fx.wakes().len(), 1);
}

/// A restore doesn't take a watch back from the session that has it now,
/// and one paused on another branch isn't armed.
#[test]
fn a_restored_session_leaves_ci_to_who_watches_it_now() {
    let fx = Fx::new();
    fx.git_ref("heads_main", commit(&sha("a"), &[("ci", "")]));
    fx.ordinary(None).unwrap();
    let index = (fx.app.borrow_mut().as_mut().unwrap()).subscribe(Topic::Index {});
    let armed = |on: bool| {
        let mut app = fx.app.borrow_mut();
        app.as_mut().unwrap().wait(&format!("armed {on}"), |app| {
            (app.summary(index, fx.session)).is_some_and(|s| s.armed.is_some() == on)
        });
    };
    armed(true);
    git(&fx.main, &["checkout", "-qb", "elsewhere"]);
    armed(false);
    git(&fx.main, &["checkout", "-q", "main"]);
    armed(true);
    assert!(fx.archive());
    let Response::SessionStarted { session_id, .. } = fx.live.ctl(Ctl::SessionNew {
        cwd: fx.main.clone(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) else {
        panic!()
    };
    let other = FetchReq::Ci {
        session: session_id.parse().unwrap(),
        command: CiCommand::Watch {
            head: None,
            success: None,
            after_run: None,
            takeover: None,
        },
    };
    assert!(fx.app.borrow_mut().as_mut().unwrap().fetch(other).is_ok());
    fx.restore();
    assert_eq!(fx.status(), "Not watching CI");
    let notice = fx.notice();
    assert!(
        notice.contains(&format!("{session_id} watches it now")),
        "{notice}"
    );
}
