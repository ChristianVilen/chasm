//! Stopping a run the user asked to stop, with real shims running an agent
//! that ignores SIGTERM and leaves background tasks running, one in its
//! own process group: the run and its tasks end, its end draws no
//! attention, and a stop recorded before a chasmd died is made by the next.

use crate::support;

use std::fs;
use std::time::Instant;

use chasm_client::ctl::{Request as Ctl, Response, RunState};
use chasm_client::{Event, View};
use chasm_daemon::seal;
use chasm_daemon::stop::{GRACE, Requested};
use chasm_fake::claude;
use chasm_model::{RunSeq, SessionId};
use chasm_protocol::{
    ActResult, Action, Rejection, SessionStatus, SessionSummary, StopState, Topic,
};
use chasm_run::session_dir::{self, CHILD, ChildInfo};
use rusqlite::OptionalExtension;
use support::app::App;
use support::live::Live;
use support::{alive, wait_until};

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const INIT_OK: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[]}}}"#;
/// Names the provider session the agent's next run resumes.
const SYSTEM: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp","session_id":"3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915","tools":[],"model":"m","permissionMode":"default","uuid":"init-u"}"#;

/// A chasmd whose agents ignore SIGTERM, each starting two background tasks
/// that ignore it too, one in its own process group, and writing their
/// pids to `<run token>.pids` in the fake directory.
fn live() -> Live {
    let live = Live::new(&[]);
    fs::write(
        live.fake.path().join("script-default"),
        format!("### ignore-term\n>>> {INIT}\n{INIT_OK}\n{SYSTEM}\n### hang\n"),
    )
    .unwrap();
    let fake = live.fake.path().display();
    live.replace_claude(&format!(
        "#!/bin/sh\n\
             trap '' TERM\n\
             sleep 600 &\n\
             echo $! >> '{fake}/'\"$CHASM_RUN_ID\".pids\n\
             perl -e 'setpgrp(0, 0); sleep 600' &\n\
             echo $! >> '{fake}/'\"$CHASM_RUN_ID\".pids\n\
             FAKE_CLAUDE_DIR='{fake}' exec '{}' \"$@\"\n",
        claude::fake_claude().display()
    ));
    live
}

/// A run's agent and its two background tasks, once all have started.
fn processes(live: &Live, session: &str, run: &str) -> Vec<i32> {
    let dir = live.dir(session, run);
    let mut pids = Vec::new();
    wait_until("the agent and its tasks to start", || {
        let Ok(Some(child)) = session_dir::read_json::<ChildInfo>(&dir, CHILD) else {
            return false;
        };
        let file = live.fake.path().join(format!("{}.pids", child.run_token));
        let tasks: Vec<i32> = fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        pids = [child.pid].into_iter().chain(tasks).collect();
        pids.len() == 3
    });
    pids
}

fn stop(live: &Live, session: &str, run: &str) -> Requested {
    match live.ctl(Ctl::StopRun {
        session_id: session.into(),
        run_id: run.into(),
    }) {
        Response::StopRequested(requested) => requested,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// The recorded end of a run: its exit status and signal.
fn end(live: &Live, session: &str, run: &str) -> Option<(Option<i32>, Option<i32>)> {
    live.env
        .db()
        .query_row(
            "SELECT exit_status, exit_signal FROM runs WHERE session_id = ?1 AND run_id = ?2",
            [session, run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
}

fn completed(live: &Live, session: &str, run: &str) -> bool {
    live.env
        .db()
        .query_row(
            "SELECT completed_ms FROM stop_intents WHERE session_id = ?1 AND run_id = ?2",
            [session, run],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()
        .unwrap()
        .flatten()
        .is_some()
}

fn term_sent(live: &Live, session: &str, run: &str) -> bool {
    live.env
        .db()
        .query_row(
            "SELECT term_ms FROM stop_intents WHERE session_id = ?1 AND run_id = ?2",
            [session, run],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()
        .unwrap()
        .flatten()
        .is_some()
}

/// A full disk that has no room to record a stop doesn't keep the agent
/// from being stopped, SIGKILL after SIGTERM included; the stop is recorded
/// once there is room.
#[test]
fn an_agent_is_stopped_while_the_stop_cannot_be_recorded() {
    let mut live = live();
    live.kill9();
    live.vars.push(("CHASM_TEST_DISK_FULL", "/"));
    live.start();
    let (session, run) = live.new_session();
    let pids = processes(&live, &session, &run);
    let db = live.env.db();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON stop_intents \
         BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
    )
    .unwrap();
    assert_eq!(stop(&live, &session, &run), Requested::Accepted);
    wait_until("SIGKILL to end the agent", || !alive(pids[0]));
    db.execute_batch("DROP TRIGGER full").unwrap();
    wait_until("the stop to complete", || completed(&live, &session, &run));
    assert_eq!(
        seal::stopped_by_chasm(&db, &session, &run).unwrap(),
        Some(seal::ChasmStop::Requested)
    );
}

fn index(live: &Live) -> (App, chasm_client::TopicHandle) {
    let mut app = App::new(live);
    let handle = app.subscribe(Topic::Index {});
    app.wait("the index snapshot", |app| {
        app.store
            .get(handle)
            .is_some_and(|t| !matches!(t.view, View::Empty))
    });
    (app, handle)
}

/// Applies events until the session's row satisfies `cond`, failing on any
/// attention raised for it, and returns the row.
#[track_caller]
fn row(
    app: &mut App,
    handle: chasm_client::TopicHandle,
    session: SessionId,
    what: &str,
    cond: impl Fn(&SessionSummary) -> bool,
) -> SessionSummary {
    let deadline = Instant::now() + support::TIMEOUT;
    loop {
        if let Some(row) = app.summary(handle, session)
            && cond(&row)
        {
            return row;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = app.events.recv_timeout(left) else {
            panic!(
                "timed out waiting for {what}: {:?}",
                app.summary(handle, session)
            );
        };
        let _ = app.store.apply(event.clone());
        if let Event::Attention {
            cause_id,
            session: s,
            ..
        } = &event
        {
            assert_ne!(*s, session, "attention raised: {cause_id}");
        }
    }
}

fn ended_quietly(row: &SessionSummary) -> bool {
    matches!(row.status, SessionStatus::Ended { stopped: true, .. })
        && row.stop.is_none()
        && row.effective_attention.is_none()
}

#[test]
fn a_stop_escalates_and_ends_the_run_and_its_tasks_but_nothing_else() {
    let live = live();
    let (a, run) = live.new_session();
    let (b, b_run) = live.new_session();
    let sa: SessionId = a.parse().unwrap();
    live.sent(&a, INIT);
    let pids = processes(&live, &a, &run);
    let others = processes(&live, &b, &b_run);
    let (mut app, handle) = index(&live);

    row(&mut app, handle, sa, "the agent idle", |r| {
        r.status == SessionStatus::Idle {}
    });

    // A stop of a run other than the live one stops nothing.
    let seq = RunSeq(run.parse().unwrap());
    assert_eq!(
        app.act(Action::StopAgent {
            session: sa,
            expected_run: Some(RunSeq(seq.0 + 1)),
        }),
        ActResult::Rejected {
            reason: Rejection::AlreadyResolved {}
        }
    );
    assert!(
        pids.iter().all(|p| alive(*p)),
        "a stop of another run ended it"
    );

    let started = Instant::now();
    assert_eq!(
        app.act(Action::StopAgent {
            session: sa,
            expected_run: Some(seq),
        }),
        ActResult::Done {
            created: None,
            draft_rev: None
        }
    );
    row(
        &mut app,
        handle,
        sa,
        "the run ended, quietly",
        ended_quietly,
    );
    assert!(
        started.elapsed() >= GRACE / 2,
        "SIGTERM was ignored until SIGKILL"
    );
    assert_eq!(end(&live, &a, &run), Some((None, Some(libc::SIGKILL))));
    wait_until("the stop to finish cleaning up", || {
        completed(&live, &a, &run)
    });
    for pid in pids {
        assert!(!alive(pid), "{pid} of the stopped run is left");
    }
    // The other session's run and tasks are untouched.
    for pid in others {
        assert!(alive(pid), "{pid} of another run ended");
    }
    let status = live.env.status().unwrap();
    let other = status
        .runs
        .iter()
        .find(|r| r.session_id == b && r.run_id == b_run)
        .unwrap();
    assert!(matches!(other.state, RunState::Attached { .. }));

    // Nothing runs to stop now.
    assert_eq!(
        app.act(Action::StopAgent {
            session: sa,
            expected_run: None,
        }),
        ActResult::Rejected {
            reason: Rejection::AlreadyResolved {}
        }
    );

    // Asking again changes nothing; an ended run's stop is no stop.
    assert_eq!(stop(&live, &a, &run), Requested::Again { completed: true });
    assert!(matches!(
        live.ctl(Ctl::StopRun {
            session_id: b.clone(),
            run_id: "99".into(),
        }),
        Response::Error(_)
    ));
    assert!(!app.raised.contains(&sa), "the stop raised attention");
}

#[test]
fn a_stop_recorded_before_chasmd_died_is_made_by_the_next() {
    let mut live = live();
    let (a, a_run) = live.new_session();
    let (b, b_run) = live.new_session();
    let (c, c_run) = live.new_session();
    let a_pids = processes(&live, &a, &a_run);
    let b_pids = processes(&live, &b, &b_run);
    let c_pids = processes(&live, &c, &c_run);

    // B's stop was signaled, A's not yet, when chasmd dies.
    let (mut app, handle) = index(&live);
    assert_eq!(stop(&live, &b, &b_run), Requested::Accepted);
    let stopping = row(
        &mut app,
        handle,
        b.parse().unwrap(),
        "the stop shown",
        |s| s.stop.is_some(),
    );
    let shown = stopping.stop.unwrap();
    assert_eq!(
        (shown.run, shown.state),
        (RunSeq(b_run.parse().unwrap()), StopState::Stopping {})
    );
    drop(app);
    wait_until("SIGTERM to be sent", || term_sent(&live, &b, &b_run));
    live.kill9();
    live.env
        .db()
        .execute(
            "INSERT INTO stop_intents (session_id, run_id, requested_ms) VALUES (?1, ?2, 0)",
            [&a, &a_run],
        )
        .unwrap();
    assert!(a_pids.iter().chain(&b_pids).all(|p| alive(*p)));

    live.start();
    let (mut app, handle) = index(&live);
    for (session, run, pids) in [(&a, &a_run, &a_pids), (&b, &b_run, &b_pids)] {
        let id: SessionId = session.parse().unwrap();
        row(&mut app, handle, id, "the stop made", ended_quietly);
        assert_eq!(end(&live, session, run), Some((None, Some(libc::SIGKILL))));
        assert!(completed(&live, session, run));
        for pid in pids {
            assert!(!alive(*pid), "{pid} of a stopped run is left");
        }
        assert_eq!(
            stop(&live, session, run),
            Requested::Again { completed: true }
        );
    }
    for pid in c_pids {
        assert!(alive(pid), "{pid} of another run ended");
    }

    // And the next chasmd shows them as they ended, quietly. chasmd takes
    // one app at a time, so this one mustn't reconnect first.
    drop(app);
    live.kill9();
    live.start();
    let (mut app, handle) = index(&live);
    for session in [&a, &b] {
        row(
            &mut app,
            handle,
            session.parse().unwrap(),
            "the stopped run after a restart",
            ended_quietly,
        );
    }
}
