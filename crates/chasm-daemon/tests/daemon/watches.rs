//! Background watches end to end, on a fake clock with a fake source and
//! checking model: quiet checks leave no trace, a hit is one batch carried
//! once, and stopping, archiving, a restart and a signed-out source end or
//! pause checks as they should.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_model::{Harness, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchReq, SendMode, Topic, WatchFinding, WatchId,
    WatchKeyRule, WatchLifetime, WatchLimits, WatchModel, WatchPause, WatchProposal, WatchScope,
    WatchSource, WatchState, WatchSummary, WatchTrigger,
};
use support::app::App;
use support::live::{Live, now_ns};
use support::wait_until;

const EVERY_MS: u64 = 900_000;
const BLOCK: &str = "<chasm-watch-findings>";

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A source and checking model whose answers the test sets: the source
/// prints `feed.json` or, while `signed-out` exists, fails asking for a
/// sign-in; the model counts its calls, waits while `hold` exists and
/// prints `judge.json`.
struct Fakes {
    dir: tempfile::TempDir,
}

impl Fakes {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().display();
        script(
            &dir.path().join("feed"),
            &format!(
                "if [ -e '{d}/signed-out' ]; then echo 'Error: not logged in' >&2; exit 1; fi\n\
                 cat '{d}/feed.json'"
            ),
        );
        script(
            &dir.path().join("judge"),
            &format!(
                "echo x >> '{d}/calls'\n\
                 while [ -e '{d}/hold' ]; do sleep 0.05; done\n\
                 cat '{d}/judge.json'"
            ),
        );
        let fakes = Self { dir };
        fakes.set(&[("q", false)]);
        fakes
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn judge_bin(&self) -> &'static str {
        Box::leak(
            self.path("judge")
                .to_str()
                .unwrap()
                .to_owned()
                .into_boxed_str(),
        )
    }

    /// Lists `items` and judges each one as given.
    fn set(&self, items: &[(&str, bool)]) {
        let results: Vec<_> = items
            .iter()
            .map(|(id, _)| {
                serde_json::json!({
                    "id": id,
                    "title": format!("Pikler triangle {id}"),
                    "url": format!("https://www.tori.fi/{id}"),
                })
            })
            .collect();
        let verdicts: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(index, (id, yes))| {
                serde_json::json!({
                    "index": index,
                    "verdict": if *yes { "yes" } else { "no" },
                    "summary": format!("listing {id}"),
                    "reason": "in Vantaa",
                })
            })
            .collect();
        fs::write(
            self.path("feed.json"),
            serde_json::json!({ "results": results }).to_string(),
        )
        .unwrap();
        fs::write(
            self.path("judge.json"),
            serde_json::json!({ "outcome": "ok", "items": verdicts }).to_string(),
        )
        .unwrap();
    }

    fn flag(&self, name: &str, on: bool) {
        if on {
            fs::write(self.path(name), "").unwrap();
        } else {
            let _ = fs::remove_file(self.path(name));
        }
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn proposal(&self) -> WatchProposal {
        WatchProposal {
            title: "Pikler".into(),
            brief: "Only in Uusimaa.".into(),
            matches: "Listings for sale".into(),
            trigger: WatchTrigger::FirstQualifying {},
            lifetime: WatchLifetime::Ongoing {},
            every_ms: EVERY_MS,
            sources: vec![WatchSource {
                source: "tori".into(),
                argv: vec![self.path("feed").to_str().unwrap().into()],
                records: "/results".into(),
                key: WatchKeyRule::Pointer {
                    pointer: "/id".into(),
                },
                link: Some("/url".into()),
                fields: vec![],
                coverage: "newest 30".into(),
            }],
            model: Some(WatchModel {
                harness: Harness::Claude,
                model: "haiku".into(),
                effort: None,
            }),
            ignore: vec![],
            seeds: vec![],
            seeds_complete: false,
            max_runs: None,
            expires_in_ms: None,
            limits: WatchLimits::default(),
            caveats: vec![],
        }
    }
}

fn new_session(live: &Live, app: &mut App) -> SessionId {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    match app.act(Action::NewSession {
        parent: None,
        harness: Harness::Claude,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// Proposes and confirms `fakes`' watch on `session`; it checks at once.
fn start(live: &Live, app: &mut App, fakes: &Fakes, session: SessionId) -> WatchId {
    let (watch, rev) = match app.act(Action::ProposeWatch {
        session,
        proposal: Box::new(fakes.proposal()),
        replaces: None,
        from: None,
    }) {
        ActResult::Done {
            created: Some(Created::Watch { id, rev }),
            ..
        } => (id, rev),
        other => panic!("{other:?}\n{}", live.log()),
    };
    let confirmed = app.act(Action::ConfirmWatch {
        session,
        watch: watch.clone(),
        rev,
    });
    assert!(matches!(confirmed, ActResult::Done { .. }), "{confirmed:?}");
    watch
}

fn summary(app: &mut App, session: SessionId) -> WatchSummary {
    match app.fetch(FetchReq::Watches {
        scope: WatchScope::Session { session },
    }) {
        Ok(FetchBody::Watches { mut watches }) => {
            assert_eq!(watches.len(), 1, "{watches:?}");
            watches.remove(0)
        }
        other => panic!("{other:?}"),
    }
}

fn findings(app: &mut App, session: SessionId) -> Vec<WatchFinding> {
    match app.fetch(FetchReq::WatchFindings {
        session,
        watch: None,
        before: None,
        limit: 10,
    }) {
        Ok(FetchBody::WatchFindings { findings, .. }) => findings,
        other => panic!("{other:?}"),
    }
}

/// Runs the checks due at `now_ms` to their end.
fn pass(live: &Live, now_ms: i64) {
    let ran = live.ctl(Ctl::Watches {
        now_ms: Some(now_ms),
    });
    assert!(matches!(ran, Response::WatchesRan), "{ran:?}");
}

/// Moves the fake clock to the watch's next check and runs it.
fn next_check(live: &Live, app: &mut App, session: SessionId) {
    let next = summary(app, session).next_ms.expect("an active watch");
    pass(live, next);
}

fn count(live: &Live, sql: &str) -> i64 {
    live.env.db().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn watches_check_quietly_then_report_one_batch_carried_once() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&["### respond"], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let session = new_session(&live, &mut app);
    let chat = app.subscribe(Topic::Live { session });
    let id = session.to_string();
    let sessions = count(&live, "SELECT count(*) FROM sessions");
    start(&live, &mut app, &fakes, session);
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
    assert_eq!(fakes.calls(), 1);

    // 96 checks, a day's worth, that find nothing change nothing anyone
    // sees. An empty listing needs no model.
    fakes.set(&[]);
    // Its row, but for the start defaults chasmd fills in as it learns
    // the harnesses' models.
    let row = |app: &App| {
        app.summary(index, session).map(|mut s| {
            s.defaults = None;
            s
        })
    };
    let before = row(&app).expect("its row");
    let raised = app.raised.len();
    let notices = app.notices.len();
    let first = summary(&mut app, session).next_ms.unwrap();
    for i in 0..96 {
        let at = first + i * EVERY_MS as i64;
        pass(&live, at);
        let watch = summary(&mut app, session);
        assert_eq!(watch.last_ok_ms, Some(at), "check {i}: {watch:?}");
        assert_eq!(watch.next_ms, Some(at + EVERY_MS as i64), "{watch:?}");
    }
    let watch = summary(&mut app, session);
    assert_eq!(
        (watch.attempts, watch.failures, watch.findings),
        (97, 0, 0),
        "{watch:?}"
    );
    assert_eq!(fakes.calls(), 1);
    assert!(findings(&mut app, session).is_empty());
    assert!(app.live(chat).is_some_and(|l| l.findings.is_empty()));
    assert_eq!(row(&app), Some(before.clone()));
    assert!(!before.unseen, "{before:?}");
    assert_eq!(app.raised.len(), raised);
    assert_eq!(app.notices.len(), notices);
    assert_eq!(count(&live, "SELECT count(*) FROM sessions"), sessions);
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);
    assert_eq!(count(&live, "SELECT count(*) FROM prompt_history"), 0);
    assert_eq!(count(&live, "SELECT count(*) FROM reports"), 0);
    assert_eq!(count(&live, "SELECT count(*) FROM runs"), 0);
    assert!(live.timeline(&id).is_empty());
    assert!(live.live_state(&id).last_turn.is_none());

    // Two hits in one check are one batch, a card in the chat, and the
    // session is unread.
    fakes.set(&[("q", false), ("a", true), ("b", true)]);
    next_check(&live, &mut app, session);
    let found = findings(&mut app, session);
    let [batch] = found.as_slice() else {
        panic!("one batch: {found:?}");
    };
    let mut items: Vec<_> = (batch.items.iter())
        .map(|i| (i.key.id.as_str(), i.summary.as_str()))
        .collect();
    items.sort_unstable();
    assert_eq!(items, [("a", "listing a"), ("b", "listing b")]);
    app.wait("the card and the unread finding", |app| {
        app.live(chat)
            .is_some_and(|l| l.findings.iter().map(|f| f.id).eq([batch.id]))
            && app.summary(index, session).is_some_and(|s| s.unseen)
            && app.raised.contains(&session)
    });

    // The same listings again are checked and silent.
    let raised = app.raised.len();
    let calls = fakes.calls();
    let attempts = summary(&mut app, session).attempts;
    for _ in 0..3 {
        next_check(&live, &mut app, session);
    }
    let watch = summary(&mut app, session);
    assert_eq!(
        (watch.attempts, watch.failures, watch.findings),
        (attempts + 3, 0, 1),
        "{watch:?}"
    );
    assert_eq!(fakes.calls(), calls + 3);
    assert_eq!(findings(&mut app, session), found);
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);

    // The user's reply carries the batch to the agent once.
    let received = || fs::read_to_string(live.fake.path().join("received-0")).unwrap_or_default();
    let send = |app: &mut App, text: &str| {
        let sent = app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: text.into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: true,
        });
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    };
    send(&mut app, "does a fold?");
    // The session's actor published the checks before it took the reply.
    assert_eq!(app.raised.len(), raised);
    wait_until("the reply", || received().contains("does a fold?"));
    let heard = received();
    assert_eq!(heard.matches(BLOCK).count(), 1, "{heard}");
    assert!(heard.contains("[tori:a] listing a"), "{heard}");
    assert!(heard.contains("[tori:b] listing b"), "{heard}");
    assert!(!heard.contains("[tori:q]"), "{heard}");
    send(&mut app, "thanks");
    wait_until("the next reply", || received().contains("thanks"));
    assert_eq!(received().matches(BLOCK).count(), 1, "{}", received());
    let carried = "SELECT count(*) FROM watch_findings WHERE carried_by IS NOT NULL";
    assert_eq!(count(&live, carried), 1);
}

#[test]
fn watches_stop_when_stopped_or_their_session_is_archived() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let a = new_session(&live, &mut app);
    let b = new_session(&live, &mut app);
    let wa = start(&live, &mut app, &fakes, a);
    start(&live, &mut app, &fakes, b);
    wait_until("both first checks", || {
        summary(&mut app, a).last_ok_ms.is_some() && summary(&mut app, b).last_ok_ms.is_some()
    });
    assert_eq!(fakes.calls(), 2);

    let done = app.act(Action::StopWatch {
        session: a,
        watch: wa,
    });
    assert!(matches!(done, ActResult::Done { .. }), "{done:?}");
    let done = app.act(Action::Archive {
        session: b,
        force: false,
    });
    assert!(matches!(done, ActResult::Done { .. }), "{done:?}");
    for (session, what) in [(a, "stopped"), (b, "archived")] {
        let watch = summary(&mut app, session);
        assert!(
            matches!(watch.state, WatchState::Ended { .. }),
            "{what}: {watch:?}"
        );
        assert_eq!(watch.next_ms, None, "{what}: {watch:?}");
    }
    let far = summary(&mut app, a).last_attempt_ms.unwrap() + 10 * EVERY_MS as i64;
    pass(&live, far);
    assert_eq!(fakes.calls(), 2);
    assert_eq!(summary(&mut app, a).attempts, 1);
    assert_eq!(summary(&mut app, b).attempts, 1);
}

#[test]
fn watches_rerun_a_check_a_restart_interrupted_once() {
    let fakes = Fakes::new();
    fakes.set(&[("a", true)]);
    fakes.flag("hold", true);
    let mut live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    start(&live, &mut app, &fakes, session);
    wait_until("the first check to start", || fakes.calls() == 1);
    drop(app);
    live.kill9();
    fakes.flag("hold", false);
    live.start();

    let mut app = App::new(&live);
    // The client may still be connecting.
    wait_until("the check again", || {
        matches!(
            app.fetch(FetchReq::WatchFindings { session, watch: None, before: None, limit: 10 }),
            Ok(FetchBody::WatchFindings { findings, .. }) if !findings.is_empty()
        )
    });
    let found = findings(&mut app, session);
    assert_eq!(found.len(), 1, "{found:?}");
    let watch = summary(&mut app, session);
    assert!(matches!(watch.state, WatchState::Active {}), "{watch:?}");
    // The interrupted check counted, and the rerun succeeded.
    assert_eq!((watch.attempts, watch.failures), (2, 0), "{watch:?}");
    assert_eq!(fakes.calls(), 2);
    // The rerun reported it; later checks never again.
    next_check(&live, &mut app, session);
    assert_eq!(findings(&mut app, session), found);
    assert_eq!(fakes.calls(), 3);
}

#[test]
fn watches_pause_when_a_source_needs_a_sign_in() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    start(&live, &mut app, &fakes, session);
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });

    fakes.flag("signed-out", true);
    next_check(&live, &mut app, session);
    let watch = summary(&mut app, session);
    match &watch.state {
        WatchState::Paused {
            reason: WatchPause::Blocked { detail },
            ..
        } => assert!(detail.contains("needs a sign-in"), "{detail}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(watch.next_ms, None, "{watch:?}");
    // Paused, it doesn't run, and the session gets no prompt.
    let far = watch.last_attempt_ms.unwrap() + 10 * EVERY_MS as i64;
    pass(&live, far);
    assert_eq!(summary(&mut app, session).attempts, 2);
    assert_eq!(fakes.calls(), 1);
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);
    assert!(findings(&mut app, session).is_empty());
}

/// A draft proposed before its program was installed starts once it is:
/// confirming finds the fix and shows it as a new revision, which then
/// starts.
#[test]
fn a_draft_whose_program_was_installed_since_starts_at_its_new_revision() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let mut proposal = fakes.proposal();
    let later = fakes.path("later");
    proposal.sources[0].argv = vec![later.to_str().unwrap().into()];
    let (watch, rev) = match app.act(Action::ProposeWatch {
        session,
        proposal: Box::new(proposal),
        replaces: None,
        from: None,
    }) {
        ActResult::Done {
            created: Some(Created::Watch { id, rev }),
            ..
        } => (id, rev),
        other => panic!("{other:?}\n{}", live.log()),
    };
    fs::copy(fakes.path("feed"), &later).unwrap();
    let confirmed = app.act(Action::ConfirmWatch {
        session,
        watch: watch.clone(),
        rev,
    });
    let ActResult::Rejected {
        reason: chasm_protocol::Rejection::WatchChanged { rev: new, .. },
    } = confirmed
    else {
        panic!("{confirmed:?}")
    };
    assert_eq!(new.0, rev.0 + 1);
    let draft = summary(&mut app, session);
    assert_eq!(draft.rev, new, "{draft:?}");
    assert!(matches!(draft.state, WatchState::Draft { .. }), "{draft:?}");
    let confirmed = app.act(Action::ConfirmWatch {
        session,
        watch,
        rev: new,
    });
    assert!(matches!(confirmed, ActResult::Done { .. }), "{confirmed:?}");
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
}
