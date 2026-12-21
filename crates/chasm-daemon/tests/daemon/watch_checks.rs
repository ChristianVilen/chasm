//! Watch checks run on chasmd's clock: a confirmed watch checks at once
//! and commits its finding, without a turn of its session.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use chasm_model::{Harness, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchReq, WatchKeyRule, WatchLifetime, WatchLimits,
    WatchModel, WatchProposal, WatchSource, WatchTrigger,
};
use support::app::App;
use support::live::{Live, now_ns};
use support::wait_until;

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn findings(app: &mut App, session: SessionId) -> Vec<chasm_protocol::WatchFinding> {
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

#[test]
fn a_confirmed_watch_checks_at_once_then_when_the_clock_says() {
    let bin = tempfile::tempdir().unwrap();
    let feed = bin.path().join("feed");
    script(
        &feed,
        r#"echo '{"results":[{"id":"a","title":"Crash report","url":"https://example.com/a"}]}'"#,
    );
    let judge = bin.path().join("judge");
    let calls = bin.path().join("calls");
    script(
        &judge,
        &format!(
            "echo x >> '{}'\necho '{}'",
            calls.display(),
            r#"{"outcome":"ok","items":[{"index":0,"verdict":"yes","summary":"Crash","reason":"Panics at startup"}]}"#
        ),
    );
    let judge: &'static str = Box::leak(judge.to_str().unwrap().to_owned().into_boxed_str());
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", judge)]);
    let mut app = App::new(&live);
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    let session = match app.act(Action::NewSession {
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
    };
    let proposal = WatchProposal {
        title: "Crash".into(),
        brief: "Only crashes on startup.".into(),
        matches: "Issues that report a crash".into(),
        trigger: WatchTrigger::FirstQualifying {},
        lifetime: WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 60_000 },
        sources: vec![WatchSource {
            source: "issues".into(),
            argv: vec![feed.to_str().unwrap().into()],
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
    };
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
    let confirmed = app.act(Action::ConfirmWatch {
        session,
        watch,
        rev,
    });
    assert!(matches!(confirmed, ActResult::Done { .. }), "{confirmed:?}");
    // The deadline thread checks it at once.
    wait_until("the first finding", || {
        !findings(&mut app, session).is_empty()
    });
    let found = findings(&mut app, session);
    assert_eq!(found.len(), 1);
    assert!(format!("{found:?}").contains("Crash"), "{found:?}");
    let calls_now = || fs::read_to_string(&calls).unwrap().lines().count();
    assert_eq!(calls_now(), 1);
    // Not due again until its next slot.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let ran = live.ctl(chasm_client::ctl::Request::Watches { now_ms: Some(now) });
    assert!(
        matches!(ran, chasm_client::ctl::Response::WatchesRan),
        "{ran:?}"
    );
    assert_eq!(calls_now(), 1);
    let ran = live.ctl(chasm_client::ctl::Request::Watches {
        now_ms: Some(now + 61_000),
    });
    assert!(
        matches!(ran, chasm_client::ctl::Response::WatchesRan),
        "{ran:?}"
    );
    assert_eq!(calls_now(), 2);
    // The item was reported once; the session never had a turn.
    assert_eq!(findings(&mut app, session).len(), 1);
    assert!(live.live_state(&session.to_string()).last_turn.is_none());
}

fn runs(app: &mut App, session: SessionId, watch: &chasm_protocol::WatchId) -> usize {
    match app.fetch(FetchReq::Watch {
        session,
        watch: watch.clone(),
    }) {
        Ok(FetchBody::Watch { watch }) => {
            (watch.runs.iter()).filter(|r| r.outcome.is_some()).count()
        }
        other => panic!("{other:?}"),
    }
}

/// A watch without a model, of a page's text, reports each change of it
/// once, and never runs a model.
#[test]
fn a_watch_without_a_model_reports_a_changed_page() {
    let bin = tempfile::tempdir().unwrap();
    let page = bin.path().join("page.txt");
    fs::write(&page, "All systems operational\n").unwrap();
    let status = bin.path().join("status");
    script(&status, &format!("cat '{}'", page.display()));
    let judge = bin.path().join("judge");
    let calls = bin.path().join("calls");
    script(&judge, &format!("echo x >> '{}'; exit 1", calls.display()));
    let judge: &'static str = Box::leak(judge.to_str().unwrap().to_owned().into_boxed_str());
    let live = Live::with_vars(&[], &[("CHASM_WATCH_BIN", judge)]);
    let mut app = App::new(&live);
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    let session = match app.act(Action::NewSession {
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
    };
    let proposal = WatchProposal {
        title: "Status page".into(),
        brief: String::new(),
        matches: String::new(),
        trigger: WatchTrigger::Changed {},
        lifetime: WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 60_000 },
        sources: vec![WatchSource {
            source: "status".into(),
            argv: vec![status.to_str().unwrap().into()],
            output: chasm_protocol::WatchOutput::Text {},
            records: String::new(),
            key: WatchKeyRule::Constant { key: "page".into() },
            link: None,
            fields: vec![],
            coverage: "the whole page".into(),
        }],
        model: None,
        ignore: vec![],
        seeds: vec![],
        seeds_complete: false,
        max_runs: None,
        expires_in_ms: None,
        limits: WatchLimits::default(),
        caveats: vec![],
    };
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
    let confirmed = app.act(Action::ConfirmWatch {
        session,
        watch: watch.clone(),
        rev,
    });
    assert!(matches!(confirmed, ActResult::Done { .. }), "{confirmed:?}");
    // The first check records the page silently.
    wait_until("the first check", || runs(&mut app, session, &watch) == 1);
    assert!(findings(&mut app, session).is_empty());
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let check = |n: i64| {
        let ran = live.ctl(chasm_client::ctl::Request::Watches {
            now_ms: Some(start + n * 61_000),
        });
        assert!(
            matches!(ran, chasm_client::ctl::Response::WatchesRan),
            "{ran:?}"
        );
    };
    // Unchanged, silent.
    check(1);
    assert_eq!(runs(&mut app, session, &watch), 2);
    assert!(findings(&mut app, session).is_empty());
    // Changed: one finding of the new text.
    fs::write(&page, "Degraded performance\n").unwrap();
    check(2);
    let found = findings(&mut app, session);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].changed, "{found:?}");
    assert_eq!(found[0].items[0].summary, "Degraded performance");
    assert_eq!(found[0].items[0].reason, "");
    // The same change isn't reported again.
    check(3);
    assert_eq!(runs(&mut app, session, &watch), 4);
    assert_eq!(findings(&mut app, session).len(), 1);
    assert!(!calls.exists(), "a model ran");
}
