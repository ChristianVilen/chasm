//! Background watches end to end, on a fake clock with a fake source and
//! checking model: quiet checks leave no trace, a hit is one batch whose
//! prompt wakes the agent once, after any turn it is in, and stopping,
//! archiving, a restart and a signed-out source end or pause checks as
//! they should.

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
/// The end of the block, which is all of chasm's prompt about new findings.
const BLOCK_END: &str = "</chasm-watch-findings>";
/// The `prompts.source` of chasm's prompts about new findings.
const WAKE: &str = r#"{"Chasm":{"reason":{"Watch":{}}}}"#;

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
                    "title": format!("Crash report {id}"),
                    "url": format!("https://example.com/{id}"),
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
                    "summary": format!("issue {id}"),
                    "reason": "in startup",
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
            title: "Crash".into(),
            brief: "Only crashes on startup.".into(),
            matches: "Issues that report a crash".into(),
            trigger: WatchTrigger::FirstQualifying {},
            lifetime: WatchLifetime::Ongoing {},
            repeat: chasm_protocol::Repeat::Every { every_ms: EVERY_MS },
            sources: vec![WatchSource {
                source: "issues".into(),
                argv: vec![self.path("feed").to_str().unwrap().into()],
                output: Default::default(),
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
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// Adds `fakes`' watch to `session`; it checks at once.
fn start(live: &Live, app: &mut App, fakes: &Fakes, session: SessionId) -> WatchId {
    match add(app, session, fakes.proposal()) {
        ActResult::Done {
            created: Some(Created::Watch { id }),
            ..
        } => id,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn add(app: &mut App, session: SessionId, proposal: WatchProposal) -> ActResult {
    app.act(Action::AddWatch {
        session,
        proposal: Box::new(proposal),
        replaces: None,
        from: None,
    })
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

fn received(live: &Live) -> String {
    fs::read_to_string(live.fake.path().join("received-0")).unwrap_or_default()
}

fn wakes(live: &Live, status: &str) -> i64 {
    live.env
        .db()
        .query_row(
            "SELECT count(*) FROM prompts WHERE source = ?1 AND status = ?2",
            [WAKE, status],
            |r| r.get(0),
        )
        .unwrap()
}

fn send(app: &mut App, session: SessionId, text: &str) {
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
}

#[test]
fn watches_check_quietly_then_wake_the_agent_once_per_batch() {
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
    // sees. An empty issue needs no model.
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

    // Two hits in one check are one batch, a card in the chat, and a
    // prompt that wakes the agent to tell the user about them. Its reply
    // makes the session unread.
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
    assert_eq!(items, [("a", "issue a"), ("b", "issue b")]);
    wait_until("the agent hears of the batch", || {
        received(&live).contains(BLOCK_END)
    });
    app.wait("the card and the unread reply", |app| {
        app.live(chat)
            .is_some_and(|l| l.findings.iter().map(|f| f.id).eq([batch.id]))
            && app.summary(index, session).is_some_and(|s| s.unseen)
            && app.raised.contains(&session)
    });
    let heard = received(&live);
    assert_eq!(heard.matches(BLOCK).count(), 1, "{heard}");
    let wake = heard.lines().rfind(|l| l.contains(BLOCK)).unwrap();
    let wake: serde_json::Value = serde_json::from_str(wake).unwrap();
    let wake = wake["message"]["content"].as_str().expect("text content");
    assert!(wake.starts_with(BLOCK), "{heard}");
    assert!(wake.trim_end().ends_with(BLOCK_END), "{heard}");
    assert!(heard.contains("[issues:a] issue a"), "{heard}");
    assert!(heard.contains("[issues:b] issue b"), "{heard}");
    assert!(!heard.contains("[issues:q]"), "{heard}");
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 1);
    assert_eq!(wakes(&live, "dispatched"), 1);
    let carried = "SELECT count(*) FROM watch_findings WHERE carried_by IS NOT NULL";
    assert_eq!(count(&live, carried), 1);
    wait_until("its turn's end", || {
        live.live_state(&id).turn == chasm_model::TurnState::Idle {}
    });

    // The same issues again are checked and silent.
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
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 1);

    // The user's reply doesn't carry the batch again.
    send(&mut app, session, "does a fold?");
    wait_until("the reply", || received(&live).contains("does a fold?"));
    assert_eq!(
        received(&live).matches(BLOCK).count(),
        1,
        "{}",
        received(&live)
    );
    assert_eq!(count(&live, carried), 1);
}

/// A batch found while the agent works waits for its turn to end, never
/// steered into it, and a batch found meanwhile joins it in one prompt.
#[test]
fn a_busy_agent_hears_of_its_findings_after_its_turn_in_one_prompt() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&["### respond"], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    start(&live, &mut app, &fakes, session);
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
    let busy = |live: &Live| {
        matches!(
            live.live_state(&id).turn,
            chasm_model::TurnState::Running { .. }
        )
    };
    // The turn waits on an approval until the test gives it.
    send(&mut app, session, "approval");
    wait_until("the approval", || {
        !live.live_state(&id).open_requests.is_empty()
    });

    fakes.set(&[("q", false), ("a", true)]);
    next_check(&live, &mut app, session);
    assert_eq!(wakes(&live, "queued"), 1);
    fakes.set(&[("q", false), ("a", true), ("b", true)]);
    next_check(&live, &mut app, session);
    assert_eq!(findings(&mut app, session).len(), 2);
    assert_eq!(wakes(&live, "queued"), 1);
    assert!(busy(&live));
    assert!(!received(&live).contains(BLOCK), "{}", received(&live));
    let request = live.live_state(&id).open_requests[0].id.clone();
    let approved = app.act(Action::Approve {
        session,
        request,
        mode: None,
        from: None,
        chat: None,
    });
    assert!(matches!(approved, ActResult::Done { .. }), "{approved:?}");

    wait_until("the agent hears of both", || {
        received(&live).contains(BLOCK_END)
    });
    let heard = received(&live);
    assert!(heard.find("approval") < heard.find(BLOCK), "{heard}");
    assert_eq!(heard.matches(BLOCK).count(), 1, "{heard}");
    assert!(heard.contains("[issues:a] issue a"), "{heard}");
    assert!(heard.contains("[issues:b] issue b"), "{heard}");
    assert_eq!(wakes(&live, "dispatched"), 1);
    assert_eq!(wakes(&live, "queued"), 0);
    let carried = "SELECT count(*) FROM watch_findings WHERE carried_by IS NOT NULL";
    assert_eq!(count(&live, carried), 2);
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
    // Neither agent was prompted.
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);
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
    // The interrupted check used up no run, and the rerun succeeded.
    assert_eq!((watch.attempts, watch.failures), (1, 0), "{watch:?}");
    assert_eq!(fakes.calls(), 2);
    // The rerun reported it; later checks never again.
    next_check(&live, &mut app, session);
    assert_eq!(findings(&mut app, session), found);
    assert_eq!(fakes.calls(), 3);
}

/// A pause the user didn't make wakes the agent once with its reason; one
/// they made doesn't.
#[test]
fn a_watch_that_needs_a_sign_in_pauses_and_tells_its_agent_once() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&["### respond"], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = start(&live, &mut app, &fakes, session);
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
    let act = |app: &mut App, action| {
        let done = app.act(action);
        assert!(matches!(done, ActResult::Done { .. }), "{done:?}");
    };
    let watch = id.clone();
    act(&mut app, Action::PauseWatch { session, watch });
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);
    let watch = id.clone();
    act(&mut app, Action::ResumeWatch { session, watch });
    wait_until("the check it resumes with", || {
        summary(&mut app, session).attempts == 2
    });

    fakes.flag("signed-out", true);
    next_check(&live, &mut app, session);
    let watch = summary(&mut app, session);
    let WatchState::Paused { reason, .. } = &watch.state else {
        panic!("{watch:?}")
    };
    match reason {
        WatchPause::Blocked { detail } => assert!(detail.contains("needs a sign-in"), "{detail}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(watch.next_ms, None, "{watch:?}");
    assert_eq!(watch.findings, 0, "a pause is no finding");
    let told = findings(&mut app, session);
    let [notice] = told.as_slice() else {
        panic!("one notice: {told:?}")
    };
    assert_eq!(notice.paused.as_ref(), Some(reason));
    assert!(notice.items.is_empty());
    wait_until("the agent hears of it", || {
        received(&live).contains(BLOCK_END)
    });
    let heard = received(&live);
    assert!(heard.contains("needs a sign-in"), "{heard}");
    assert!(
        heard.contains(&format!("chasm agent watch resume {}", id.0)),
        "{heard}"
    );

    // Paused, it doesn't run, nor is its agent told again.
    let far = watch.last_attempt_ms.unwrap() + 10 * EVERY_MS as i64;
    pass(&live, far);
    // Only the complete checks used up runs.
    assert_eq!(summary(&mut app, session).attempts, 2);
    assert_eq!(fakes.calls(), 2);
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 1);
    assert_eq!(wakes(&live, "dispatched"), 1);
}

/// Offline for hours, with its program replaced meanwhile, a watch goes on
/// by itself and reports what it missed.
#[test]
fn a_watch_outlasts_being_offline_and_its_program_being_replaced() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&["### respond"], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    start(&live, &mut app, &fakes, session);
    wait_until("the first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
    script(
        &fakes.path("feed"),
        "echo 'error connecting to api.github.com' >&2; exit 1",
    );
    for n in 1..=12 {
        next_check(&live, &mut app, session);
        let watch = summary(&mut app, session);
        assert_eq!(watch.failures, n, "{watch:?}");
        assert!(matches!(watch.state, WatchState::Active {}), "{watch:?}");
    }
    assert_eq!(count(&live, "SELECT count(*) FROM prompts"), 0);

    fakes.set(&[("a", true)]);
    let feed = fakes.path("feed.json");
    script(
        &fakes.path("feed"),
        &format!("# 2.0\ncat '{}'", feed.display()),
    );
    next_check(&live, &mut app, session);
    assert_eq!(summary(&mut app, session).failures, 0);
    let found = findings(&mut app, session);
    assert_eq!(found.len(), 1, "{found:?}");
    wait_until("the agent hears of the batch", || {
        received(&live).contains("[issues:a] issue a")
    });
}

/// What keeps a watch from running fails adding it, which then adds
/// nothing.
#[test]
fn a_watch_that_cannot_run_is_not_added() {
    let fakes = Fakes::new();
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let mut missing = fakes.proposal();
    missing.sources[0].argv = vec!["no-such-lookup".into()];
    let mut unknown = fakes.proposal();
    unknown.model.as_mut().unwrap().model = "no-such-model".into();
    for (proposal, why) in [(missing, "no-such-lookup"), (unknown, "no-such-model")] {
        match add(&mut app, session, proposal) {
            ActResult::Rejected {
                reason: chasm_protocol::Rejection::BadWatch { reason },
            } => assert!(reason.contains(why), "{reason}"),
            other => panic!("{other:?}\n{}", live.log()),
        }
    }
    assert_eq!(count(&live, "SELECT count(*) FROM watches"), 0);
    // Without a model named, a cheap one its agent lists is picked.
    let mut open = fakes.proposal();
    open.model = None;
    let added = add(&mut app, session, open);
    assert!(matches!(added, ActResult::Done { .. }), "{added:?}");
    let model = summary(&mut app, session).model.expect("a model");
    assert_eq!(
        (model.harness, model.model.as_str()),
        (Harness::Claude, "haiku")
    );
}

/// An archive ends a session's watch and says so; its undo, after a restart
/// of chasmd, brings back that one and not the one stopped before, with what
/// it has reported.
#[test]
fn undoing_an_archive_after_a_restart_brings_its_watch_back() {
    let fakes = Fakes::new();
    fakes.set(&[("a", true)]);
    let mut live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", fakes.judge_bin())]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let session = new_session(&live, &mut app);
    let stopped = start(&live, &mut app, &fakes, session);
    wait_until("its first check", || {
        summary(&mut app, session).last_ok_ms.is_some()
    });
    let done = app.act(Action::StopWatch {
        session,
        watch: stopped.clone(),
    });
    assert!(matches!(done, ActResult::Done { .. }), "{done:?}");
    let watch = start(&live, &mut app, &fakes, session);
    let all = |app: &mut App| match app.fetch(FetchReq::Watches {
        scope: WatchScope::Session { session },
    }) {
        Ok(FetchBody::Watches { watches }) => watches,
        other => panic!("{other:?}"),
    };
    let get = |app: &mut App, id: &WatchId| {
        let found = all(app).into_iter().find(|w| w.id == *id);
        found.expect("the watch")
    };
    wait_until("the second's first check", || {
        get(&mut app, &watch).last_ok_ms.is_some()
    });
    app.wait("the row to say it is armed", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.armed.as_ref().is_some_and(|a| a.watches == 1))
    });

    let archive = chasm_client::new_action_id();
    let done = app.act_as(
        archive,
        Action::Archive {
            session,
            force: true,
        },
    );
    let ActResult::Done {
        created: Some(Created::Archived { stopped: counted }),
        ..
    } = done
    else {
        panic!("{done:?}");
    };
    assert_eq!(counted.words(), "1 watch");
    assert!(matches!(
        get(&mut app, &watch).state,
        WatchState::Ended { .. }
    ));
    app.wait("the row to say nothing is", |app| {
        (app.summary(index, session)).is_some_and(|s| s.armed.is_none())
    });

    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    app.wait("the session", |app| app.summary(index, session).is_some());
    wait_until("the undo", || {
        matches!(
            app.act(Action::UndoArchive { session, archive }),
            ActResult::Done { created: None, .. }
        )
    });
    let back = get(&mut app, &watch);
    assert!(matches!(back.state, WatchState::Active {}), "{back:?}");
    let next = back.next_ms.expect("its next check");
    assert!(matches!(
        get(&mut app, &stopped).state,
        WatchState::Ended { .. }
    ));
    app.wait("the row to say it is armed again", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.armed.as_ref().is_some_and(|a| a.watches == 1))
    });
    // It remembers what it reported.
    let told = findings(&mut app, session).len();
    let calls = fakes.calls();
    pass(&live, next);
    assert!(get(&mut app, &watch).last_ok_ms.is_some_and(|ok| ok > 0));
    assert!(fakes.calls() >= calls);
    assert_eq!(findings(&mut app, session).len(), told);
}
