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
        r#"echo '{"results":[{"id":"a","title":"Pikler triangle","url":"https://www.tori.fi/a"}]}'"#,
    );
    let judge = bin.path().join("judge");
    let calls = bin.path().join("calls");
    script(
        &judge,
        &format!(
            "echo x >> '{}'\necho '{}'",
            calls.display(),
            r#"{"outcome":"ok","items":[{"index":0,"verdict":"yes","summary":"Pikler","reason":"In Vantaa"}]}"#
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
        title: "Pikler".into(),
        brief: "Only in Uusimaa.".into(),
        matches: "Listings for sale".into(),
        trigger: WatchTrigger::FirstQualifying {},
        lifetime: WatchLifetime::Ongoing {},
        every_ms: 60_000,
        sources: vec![WatchSource {
            source: "tori".into(),
            argv: vec![feed.to_str().unwrap().into()],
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
    assert!(format!("{found:?}").contains("Pikler"), "{found:?}");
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
