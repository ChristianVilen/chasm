//! Recovery against real `chasm-shim` processes running `fake-claude`, and
//! fabricated run directories for states a live shim can't be put in on
//! demand. Covers every row of the run table and the outbox table, the
//! singleton, and `kill -9` of chasmd.

use crate::support;

use std::collections::HashMap;
use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use chasm_client::ctl::{self, Phase, RunState};
use chasm_daemon::outbox;
use chasm_daemon::recovery::{InterruptReason, LIFE_LOG, LifeRecord};
use chasm_daemon::{db, seal};
use chasm_fake::claude;
use chasm_run::procs;
use chasm_run::sample;
use chasm_run::session_dir::{
    self, ABANDONED, CHILD, ChildInfo, EXIT, ExitInfo, IN_LOG, INTENT, InRecord,
};
use chasm_shim_protocol::{
    Error as FrameError, Event, Features, Request, WriteState, encode_msg, read_msg, write_msg,
};
use support::*;

fn write(conn: &mut (UnixStream, BufReader<UnixStream>), row: &outbox::Row) {
    let request = Request::Write {
        req_id: row.req_id,
        bytes: row.payload.clone(),
    };
    write_msg(&mut conn.0, &request).unwrap();
}

/// Waits for a `WriteAck` of `req_id` with `state`.
fn ack(conn: &mut (UnixStream, BufReader<UnixStream>), req_id: u128, state: WriteState) {
    loop {
        if let Event::WriteAck {
            req_id: id,
            state: s,
        } = next(conn)
            && id == req_id
            && s == state
        {
            return;
        }
    }
}

fn life(dir: &Path) -> Vec<LifeRecord> {
    session_dir::scan_log(&dir.join(LIFE_LOG)).unwrap().records
}

/// A process in a group of its own, standing in for a child.
fn sleeper(env: &[(&str, &str)]) -> Child {
    Command::new("/bin/sleep")
        .arg("60")
        .envs(env.iter().copied())
        .process_group(0)
        .spawn()
        .unwrap()
}

// Run table, row 1: lock held.
#[test]
fn held_lock_attaches_with_a_new_epoch() {
    let env = Env::new();
    let shim = env.shim("s1", &env.run("r1"), "### hang\n");
    let daemon = env.daemon();
    assert_eq!(daemon.epoch(), 1);
    let status = daemon.status();
    assert_eq!(status.phase, Phase::Ready);
    assert!(status.scheduler_enabled);
    let attached = run_state(&status, &env.run("r1"));
    assert_eq!(
        attached.state,
        RunState::Attached {
            child_pid: shim.child().pid
        }
    );
    // The shim fixture is built from the same sources as chasmd.
    assert_eq!(attached.build_id, status.build_id);
    assert!(
        status
            .build_id
            .as_deref()
            .is_some_and(|id| id != env!("CARGO_PKG_VERSION")),
        "{:?}",
        status.build_id
    );
    drop(daemon);
    let daemon = env.daemon();
    assert_eq!(daemon.epoch(), 2);
    assert!(matches!(
        run_state(&daemon.status(), &env.run("r1")).state,
        RunState::Attached { .. }
    ));
    assert!(alive(shim.child().pid));

    // Fenced by a controller with an equal epoch, as by another chasmd:
    // this one leaves the run blocked rather than fence it back.
    let mut other = shim.controller(daemon.epoch());
    wait_until("the run to be blocked", || {
        matches!(
            run_state(&daemon.status(), &env.run("r1")).state,
            RunState::Blocked
        )
    });
    // chasmd stays fenced off: the other controller hears nothing for a
    // while, then its write goes through.
    let quiet = std::time::Instant::now() + std::time::Duration::from_millis(500);
    other
        .0
        .set_read_timeout(Some(std::time::Duration::from_millis(100)))
        .unwrap();
    while std::time::Instant::now() < quiet {
        match read_msg::<Event>(&mut other.1) {
            Ok(Some(Event::Refused { reason, .. })) => panic!("other refused: {reason:?}"),
            Ok(Some(_)) => {}
            Ok(None) => panic!("the other controller was closed"),
            Err(FrameError::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => panic!("the other controller failed: {e}"),
        }
    }
    other.0.set_read_timeout(Some(TIMEOUT)).unwrap();
    let req_id = 7;
    let write = Request::Write {
        req_id,
        bytes: user_line("w").into_bytes(),
    };
    write_msg(&mut other.0, &write).unwrap();
    ack(&mut other, req_id, WriteState::Written);
    assert!(alive(shim.child().pid));
}

// A shim held up for longer than chasmd waits for its HelloAck still serves
// the Hello chasmd gave up on, maybe after the one that followed it.
#[test]
fn a_run_fenced_by_an_abandoned_hello_is_attached_again() {
    let env = Env::new();
    let run = env.run("r1");
    let shim = env.shim("s1", &run, "### hang\n");
    // Takes chasmd's first Hello and never answers.
    let socket = env.paths.shim_socket_path("s1", &run).unwrap();
    let aside = socket.with_extension("aside");
    fs::rename(&socket, &aside).unwrap();
    let silent = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // SAFETY: each test is a process of its own.
    unsafe { std::env::set_var("CHASM_TEST_HELLO_TIMEOUT_MS", "1000") };
    let daemon = env.daemon();
    fs::remove_file(&socket).unwrap();
    fs::rename(&aside, &socket).unwrap();
    drop(silent);
    let attached = || {
        matches!(
            run_state(&daemon.status(), &run).state,
            RunState::Attached { .. }
        )
    };
    wait_until("the run to be attached", attached);

    // The shim serves the abandoned Hello.
    let mut late = shim.controller(daemon.epoch());
    loop {
        if let Event::Refused { reason, .. } = next(&mut late) {
            assert_eq!(reason, chasm_shim_protocol::Refusal::Fenced);
            break;
        }
    }
    wait_until("the run to be attached again", attached);
}

// A shim that can't bind its socket fails before spawning, so the run
// reads as a failed spawn, not a crash with a child to clean up.
#[test]
fn bind_failure_is_a_failed_spawn() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, _fake) = env.intent("s1", &run, "### hang\n");
    // A child that leaves a mark as soon as it runs.
    let spawned = dir.join("spawned");
    let mut intent: session_dir::Intent = session_dir::read_json(&dir, INTENT).unwrap().unwrap();
    intent.argv = ["/usr/bin/touch".into(), spawned.to_str().unwrap().into()].into();
    session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
    env.paths.ensure_shim_socket_dir().unwrap();
    let socket = env.paths.shim_socket_path("s1", &run).unwrap();
    let _squatter = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let shim = env
        .shim_command()
        .arg("--agent")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!shim.success());
    assert!(!dir.join(CHILD).exists());
    assert!(!spawned.exists(), "the child ran");
    let status = run_state(&env.daemon().status(), &run);
    assert_eq!(status.state, RunState::SpawnFailed);
    assert!(status.signaled.is_empty());
}

// A PTY run in the run tree: chasmd is its controller, follows its
// metadata, and records its exit.
#[test]
fn pty_run_is_attached_and_followed_to_its_exit() {
    let env = Env::new();
    let run = env.run("t1");
    let mut shim = env.pty(
        "s1",
        &run,
        &[
            "/bin/sh",
            "-c",
            r"printf '\033]0;chasm-title\007'; exec sleep 60",
        ],
    );
    let daemon = env.daemon();
    let pid = shim.child().pid;
    wait_until("the title", || {
        run_state(&daemon.status(), &run).title.as_deref() == Some("chasm-title")
    });
    let status = run_state(&daemon.status(), &run);
    assert_eq!(status.state, RunState::Attached { child_pid: pid });
    assert_eq!(status.kind, Some(chasm_shim_protocol::ShimKind::Pty));
    assert!(daemon.status().scheduler_enabled);

    // SAFETY: no preconditions.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    shim.wait_exit();
    wait_until("the exit", || {
        run_state(&daemon.status(), &run).state
            == RunState::Exited {
                status: None,
                signal: Some(libc::SIGKILL),
            }
    });
    assert!(life(&shim.dir).is_empty());
}

// Run table, row 2: lock free, no child.json. Also the orphan a shim leaves
// if it dies between spawning its child and writing child.json.
#[test]
fn spawn_failed_pauses_and_ends_an_unrecorded_child() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, fake) = env.intent("s1", &run, "### hang\n");
    let intent: session_dir::Intent = session_dir::read_json(&dir, INTENT).unwrap().unwrap();
    let mut orphan = Command::new(claude::fake_claude())
        .env("FAKE_CLAUDE_DIR", fake.path())
        .env(session_dir::RUN_TOKEN_ENV, &intent.run_token)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("fake-claude to start", || {
        fake.path().join("record-0").exists()
    });
    env.enqueue("s1", &run, "p1", &user_line("hi"));

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &run);
    assert_eq!(status.state, RunState::SpawnFailed);
    assert_eq!(status.signaled, [orphan.id() as i32]);
    let exit = orphan.wait().unwrap();
    assert_eq!(exit.signal(), Some(libc::SIGTERM));
    // No shim recorded a child, so none was written to.
    assert_eq!(env.outbox_status("p1"), outbox::Status::Unsent);
    assert!(dir.join(INTENT).exists(), "the run is kept");
    assert_eq!(
        daemon
            .shared()
            .with_db(|db| seal::ended(db, "s1", &run).unwrap()),
        Some(seal::End::SpawnFailed)
    );
    drop(daemon);
    let status = run_state(&env.daemon().status(), &run);
    assert_eq!(status.state, RunState::SpawnFailed);
    assert!(status.signaled.is_empty(), "handled once");

    // A shim that reaches the run only now, as one started just before its
    // chasmd died would, refuses it instead of starting a child.
    assert!(dir.join(ABANDONED).exists());
    let late = env
        .shim_command()
        .arg("--agent")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!late.success());
    assert!(!dir.join(CHILD).exists());
}

// Run table, row 3: the shim crashed on this boot.
#[test]
fn crashed_shim_ends_its_child_and_records_the_interruption() {
    let env = Env::new();
    let mut shim = env.shim("s1", &env.run("r1"), "### hang\n");
    let child = shim.child();
    shim.process.kill().unwrap();
    shim.wait_exit();
    assert!(alive(child.pid), "the child outlives its shim");

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert!(status.signaled.contains(&child.pid), "{status:?}");
    wait_until("the child to end", || !alive(child.pid));
    let records = life(&shim.dir);
    assert!(
        matches!(
            records.as_slice(),
            [LifeRecord::Interrupted {
                reason: InterruptReason::ShimCrash,
                epoch: 1,
                ..
            }]
        ),
        "{records:?}"
    );
    assert!(shim.dir.join(CHILD).exists(), "files are kept");
    drop(daemon);
    let daemon = env.daemon();
    assert_eq!(
        run_state(&daemon.status(), &env.run("r1")).state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert_eq!(life(&shim.dir).len(), 1, "recorded once");
}

// A crashed run's child that ignores SIGTERM is killed after the grace,
// even if chasmd restarts before it has passed.
#[test]
fn crashed_shims_child_that_ignores_sigterm_is_killed() {
    let env = Env::new();
    let marks = tempfile::tempdir().unwrap();
    let ready = marks.path().join("ready");
    let script = format!(
        "trap '' TERM HUP; : > '{}'; exec sleep 600",
        ready.display()
    );
    let mut shim = env.pty("s1", &env.run("r1"), &["/bin/sh", "-c", &script]);
    let child = shim.child();
    wait_until("the trap", || ready.exists());
    shim.process.kill().unwrap();
    shim.wait_exit();

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert!(status.signaled.contains(&child.pid), "{status:?}");
    assert!(alive(child.pid), "SIGTERM is ignored");
    drop(daemon);
    let _daemon = env.daemon();
    wait_until("the child to be killed", || !alive(child.pid));
}

/// A run directory whose shim died, with `child.json` describing `child`.
fn fabricated(env: &Env, run: &str, child: ChildInfo) -> PathBuf {
    let dir = env.run_dir("s1", run);
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    dir
}

// Run table, row 3: a run from an earlier boot is never signaled.
#[test]
fn run_from_another_boot_is_not_signaled() {
    let env = Env::new();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let start_us = sample::proc(pid).unwrap().start_us;
    let dir = fabricated(
        &env,
        &env.run("r1"),
        ChildInfo {
            pid,
            pgid: pid,
            boot_uuid: "00000000-0000-0000-0000-000000000000".into(),
            start_us,
            run_id: env.run("r1"),
            run_token: String::new(),
            coalition: None,
        },
    );
    let status = run_state(&env.daemon().status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::HostRestart
        }
    );
    assert!(status.signaled.is_empty());
    assert!(sleeper.try_wait().unwrap().is_none(), "not signaled");
    assert_eq!(life(&dir).len(), 1);
    sleeper.kill().unwrap();
}

// Run table, row 3: a group whose leader isn't the recorded process is
// never signaled.
#[test]
fn reused_pid_is_not_signaled() {
    let env = Env::new();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let start_us = sample::proc(pid).unwrap().start_us;
    fabricated(
        &env,
        &env.run("r1"),
        ChildInfo {
            pid,
            pgid: pid,
            boot_uuid: procs::boot_session_uuid().unwrap(),
            start_us: start_us - 1,
            run_id: env.run("r1"),
            run_token: String::new(),
            coalition: None,
        },
    );
    let status = run_state(&env.daemon().status(), &env.run("r1"));
    assert_eq!(
        status.state,
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash
        }
    );
    assert!(status.signaled.is_empty(), "{status:?}");
    assert!(sleeper.try_wait().unwrap().is_none(), "not signaled");
    sleeper.kill().unwrap();
}

// Run table, row 4: the child exited.
#[test]
fn exited_run_is_sealed_and_kept() {
    let env = Env::new();
    let mut shim = env.shim("s1", &env.run("r1"), "### exit 7\n");
    shim.wait_exit();
    let daemon = env.daemon();
    let exited = RunState::Exited {
        status: Some(7),
        signal: None,
    };
    assert_eq!(run_state(&daemon.status(), &env.run("r1")).state, exited);
    assert!(shim.dir.join(EXIT).exists());
    assert!(life(&shim.dir).is_empty());
    drop(daemon);
    assert_eq!(
        run_state(&env.daemon().status(), &env.run("r1")).state,
        exited
    );
}

// Outbox table, every row whose shim is dead, including a run with no
// directory at all.
#[test]
fn dead_run_rows_are_settled_from_in_log() {
    let env = Env::new();
    let dir = env.run_dir("s1", &env.run("r1"));
    let child = ChildInfo {
        pid: 1,
        pgid: 1,
        boot_uuid: String::new(),
        start_us: 0,
        run_id: env.run("r1"),
        run_token: String::new(),
        coalition: None,
    };
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    let exit = ExitInfo {
        status: Some(0),
        signal: None,
        final_offset: 0,
        spool_broken_at: None,
        ran_ms: None,
        typed: false,
    };
    session_dir::write_json_atomic(&dir, EXIT, &exit).unwrap();
    let row = |p: &str| env.enqueue("s1", &env.run("r1"), p, &user_line(p));
    let (written, failed, accepted) = (row("w"), row("f"), row("a"));
    row("m");
    env.enqueue("s2", &env.run("r-gone"), "gone", "x");
    env.enqueue("s3", &env.run("r-failed"), "failed-spawn", "x");
    seal::record_end(
        &env.db(),
        "s3",
        &env.run("r-failed"),
        seal::End::SpawnFailed,
        None,
        0,
    )
    .unwrap();
    let accept = |req_id, obs_seq| InRecord::Accepted {
        req_id,
        epoch: 1,
        out_offset: 0,
        obs_seq,
        wall_ms: 0,
        payload: Vec::new(),
    };
    let mut log = Vec::new();
    for record in [
        accept(written.req_id, 1),
        InRecord::Written {
            req_id: written.req_id,
            obs_seq: 2,
        },
        accept(failed.req_id, 3),
        InRecord::Failed {
            req_id: failed.req_id,
            obs_seq: 4,
        },
        accept(accepted.req_id, 5),
    ] {
        log.extend(encode_msg(&record).unwrap());
    }
    // A torn final record is truncated, not mistaken for evidence.
    let torn = encode_msg(&InRecord::Written {
        req_id: accepted.req_id,
        obs_seq: 6,
    })
    .unwrap();
    log.extend(&torn[..torn.len() - 1]);
    fs::write(dir.join(IN_LOG), &log).unwrap();

    let daemon = env.daemon();
    assert_eq!(env.outbox_status("w"), outbox::Status::Written);
    assert_eq!(env.outbox_status("f"), outbox::Status::Failed);
    assert_eq!(env.outbox_status("a"), outbox::Status::Uncertain);
    assert_eq!(env.outbox_status("m"), outbox::Status::Uncertain);
    // No directory: nothing shows whether a child read it.
    assert_eq!(env.outbox_status("gone"), outbox::Status::Uncertain);
    assert_eq!(
        run_state(&daemon.status(), &env.run("r-gone")).state,
        RunState::Missing
    );
    // No directory, but recorded as a failed spawn: nothing was sent.
    assert_eq!(env.outbox_status("failed-spawn"), outbox::Status::Unsent);
}

// Outbox table, every row whose shim is alive.
#[test]
fn live_run_rows_are_settled_resent_or_awaited() {
    let env = Env::new();
    // Written and failed before chasmd starts: the child reads one line,
    // then closes stdin.
    let a = env.shim(
        "sa",
        &env.run("ra"),
        &format!(
            ">>> {}### close-stdin\n### write $FAKE_CLAUDE_DIR/closed \"\"\n### hang\n",
            user_line("w")
        ),
    );
    let w = env.enqueue("sa", &env.run("ra"), "w", &user_line("w"));
    let f = env.enqueue("sa", &env.run("ra"), "f", &user_line("f"));
    let mut conn = a.controller(0);
    write(&mut conn, &w);
    ack(&mut conn, w.req_id, WriteState::Written);
    wait_until("stdin to close", || a.fake.path().join("closed").exists());
    write(&mut conn, &f);
    ack(&mut conn, f.req_id, WriteState::Failed);
    drop(conn);

    // Missing: chasmd sends it.
    let b = env.shim(
        "sb",
        &env.run("rb"),
        &format!(">>> {}### hang\n", user_line("m")),
    );
    let m = env.enqueue("sb", &env.run("rb"), "m", &user_line("m"));

    // Accepted only: the child never reads, so the write blocks on a full
    // pipe after it is logged.
    let c = env.shim("sc", &env.run("rc"), "### hang\n");
    let big = format!("{}\n", "x".repeat(1 << 20));
    let pending = env.enqueue("sc", &env.run("rc"), "a", &big);
    let mut conn = c.controller(0);
    write(&mut conn, &pending);
    ack(&mut conn, pending.req_id, WriteState::Accepted);
    drop(conn);

    let daemon = env.daemon();
    assert_eq!(env.outbox_status("w"), outbox::Status::Written);
    assert_eq!(env.outbox_status("f"), outbox::Status::Failed);
    wait_until("the resent write", || {
        env.outbox_status("m") == outbox::Status::Written
    });
    assert_eq!(accepted_counts(&b.in_log())[&m.req_id], 1);
    let entry = |id: &str| {
        (daemon
            .outbox(0, ctl::OUTBOX_PAGE)
            .unwrap()
            .entries
            .into_iter())
        .find(|e| e.intent_id.ends_with(&format!(":{id}")))
        .unwrap()
    };
    let awaited = entry("a");
    assert_eq!(awaited.status, outbox::Status::Pending);
    assert!(awaited.awaiting_ack, "{awaited:?}");
    assert_eq!(accepted_counts(&c.in_log())[&pending.req_id], 1);

    // The child dies with the write unfinished: the shim acknowledges the
    // failure to chasmd, then exits, and chasmd records the run's end.
    // SAFETY: no preconditions.
    unsafe { libc::kill(c.child().pid, libc::SIGKILL) };
    wait_until("the awaited ack", || {
        env.outbox_status("a") == outbox::Status::Failed
    });
    wait_until("the run's end", || {
        matches!(
            run_state(&daemon.status(), &env.run("rc")).state,
            RunState::Exited {
                signal: Some(libc::SIGKILL),
                ..
            }
        )
    });
}

// Acceptance: one chasmd per channel; another channel is independent.
#[test]
fn second_chasmd_on_a_channel_refuses_and_another_channel_starts() {
    let env = Env::new();
    let mut first = env.chasmd();
    env.ready(first.id());
    let mut second = env.chasmd();
    let exit = second.wait().unwrap();
    assert_eq!(exit.code(), Some(3));
    assert_eq!(env.status().unwrap().pid, first.id());
    assert_eq!(
        db::epoch(&env.db()).unwrap(),
        1,
        "the refused chasmd changed nothing"
    );

    let other = Env::new();
    let mut third = other.chasmd();
    other.ready(third.id());

    for (env, child) in [(&env, &mut first), (&other, &mut third)] {
        ctl::request(&env.paths, &ctl::Request::Shutdown).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(
            !env.paths.runtime_dir.join("chasmd.sock").exists(),
            "socket unlinked on exit"
        );
    }
}

#[test]
fn a_chasmd_of_the_same_channel_under_another_home_refuses() {
    let env = Env::new();
    let first = env.daemon_unrecovered();
    let other_home = tempfile::tempdir().unwrap();
    let other =
        chasm_core::channel::ChannelPaths::new(env.paths.channel.clone(), other_home.path(), uid());
    // The runtime directory doesn't depend on HOME: the same sockets.
    assert_eq!(other.runtime_dir, env.paths.runtime_dir);
    let Err(e) = chasm_daemon::Daemon::start(other) else {
        panic!("a second chasmd started on the channel");
    };
    assert!(e.to_string().contains("another home"), "{e}");
    assert!(env.paths.runtime_dir.join("chasmd.sock").exists());
    drop(first);
}

// Acceptance: kill -9 of chasmd while a write is accepted by the shim but
// not yet settled in the outbox, then a restart, reattaches to the running
// shim with a higher epoch, settles that write and writes nothing twice.
#[test]
fn kill_9_restart_reattaches_without_duplicate_writes() {
    let env = Env::new();
    let run = env.run("r1");
    // The child reads nothing until released, so the first write stays
    // accepted, blocked on a full pipe, across chasmd's death.
    let one = user_line(&"x".repeat(1 << 20));
    let shim = env.shim(
        "s1",
        &run,
        &format!(
            "### await $FAKE_CLAUDE_DIR/release\n>>> {one}>>> {}### no-input 500\n\
             ### write $FAKE_CLAUDE_DIR/done \"\"\n### hang\n",
            user_line("two")
        ),
    );
    let child = shim.child();
    let first_row = env.enqueue("s1", &run, "one", &one);

    let mut first = env.chasmd();
    let before = env.ready(first.id());
    wait_until("the shim to log the first write", || {
        accepted_counts(&shim.in_log()).contains_key(&first_row.req_id)
    });
    assert_eq!(env.outbox_status("one"), outbox::Status::Pending);
    first.kill().unwrap();
    first.wait().unwrap();
    env.wait_lock_free();

    // The same trigger again is the same intent; a new one is added.
    env.enqueue("s1", &run, "one", &one);
    env.enqueue("s1", &run, "two", &user_line("two"));
    let mut second = env.chasmd();
    let after = env.ready(second.id());
    assert!(
        after.epoch > before.epoch,
        "{} > {}",
        after.epoch,
        before.epoch
    );
    assert_eq!(
        run_state(&after, &run).state,
        RunState::Attached {
            child_pid: child.pid
        }
    );
    assert_eq!(env.outbox_status("one"), outbox::Status::Pending);
    fs::write(shim.fake.path().join("release"), "").unwrap();
    wait_until("both writes", || {
        env.outbox_status("one") == outbox::Status::Written
            && env.outbox_status("two") == outbox::Status::Written
    });
    // fake-claude exits 99 on a line it doesn't expect, and checks that
    // nothing follows the two lines.
    wait_until("the child to read both lines", || {
        shim.fake.path().join("done").exists()
    });
    let counts = accepted_counts(&shim.in_log());
    assert_eq!(counts.len(), 2, "{counts:?}");
    assert!(counts.values().all(|&n| n == 1), "{counts:?}");
    assert!(alive(child.pid));
    assert!(!shim.dir.join(EXIT).exists());
    second.kill().unwrap();
    second.wait().unwrap();
}

// Run IDs are only unique per session: rows go to their own session's run.
#[test]
fn same_run_id_in_two_sessions_is_two_runs() {
    let env = Env::new();
    // The same literal run ID in both sessions, as a per-session counter
    // would give.
    let run = "r1";
    let a = env.shim("sa", run, &format!(">>> {}### hang\n", user_line("a")));
    let mut b = env.shim("sb", run, &format!(">>> {}### hang\n", user_line("b")));
    let ra = env.enqueue("sa", run, "a", &user_line("a"));
    let rb = env.enqueue("sb", run, "b", &user_line("b"));
    let daemon = env.daemon();
    wait_until("both writes", || {
        env.outbox_status("a") == outbox::Status::Written
            && env.outbox_status("b") == outbox::Status::Written
    });
    assert_eq!(
        accepted_counts(&a.in_log()),
        HashMap::from([(ra.req_id, 1)])
    );
    assert_eq!(
        accepted_counts(&b.in_log()),
        HashMap::from([(rb.req_id, 1)])
    );
    let attached = daemon
        .status()
        .runs
        .iter()
        .filter(|r| matches!(r.state, RunState::Attached { .. }))
        .count();
    assert_eq!(attached, 2);

    // Ending one run ends only its own processes.
    let mut a = a;
    // SAFETY: no preconditions.
    unsafe { libc::kill(a.child().pid, libc::SIGKILL) };
    a.wait_exit();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(alive(b.child().pid), "the other session's child survives");
    assert!(b.process.try_wait().unwrap().is_none());
}

// Two runs of one session have a socket each and are attached side by side.
#[test]
fn two_runs_of_a_session_are_attached_side_by_side() {
    let env = Env::new();
    let (r1, r2) = (env.run("r1"), env.run("r2"));
    let a = env.shim("s1", &r1, "### hang\n");
    let b = env.shim("s1", &r2, "### hang\n");
    assert_ne!(a.socket, b.socket);
    let status = env.daemon().status();
    assert_eq!(
        run_state(&status, &r1).state,
        RunState::Attached {
            child_pid: a.child().pid
        }
    );
    assert_eq!(
        run_state(&status, &r2).state,
        RunState::Attached {
            child_pid: b.child().pid
        }
    );
}

// Rule 5: a shim that holds its lock but answers only after recovery's
// attach timeout keeps the scheduler off until chasmd attaches to it in the
// background.
#[test]
fn delayed_shim_keeps_its_session_closed_until_attached() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, _fake) = env.intent("s1", &run, "### hang\n");
    let lock = session_dir::SessionLock::try_acquire(&dir)
        .unwrap()
        .unwrap();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let child = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid: procs::boot_session_uuid().unwrap(),
        start_us: sample::proc(pid).unwrap().start_us,
        run_id: run.clone(),
        run_token: String::new(),
        coalition: None,
    };
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();

    let daemon = env.daemon_unrecovered();
    // Only the run's own session waits for it.
    assert!(daemon.recover().is_empty());
    let status = daemon.status();
    assert_eq!(status.phase, Phase::Ready);
    assert!(status.scheduler_enabled);
    assert_eq!(status.blockers.len(), 1, "{:?}", status.blockers);
    assert_eq!(status.blocked_sessions, ["s1"]);
    assert_eq!(run_state(&status, &run).state, RunState::Blocked);
    assert!(
        sleeper.try_wait().unwrap().is_none(),
        "a held lock is a live run"
    );

    // The shim's socket appears late; chasmd attaches and opens the session.
    env.paths.ensure_shim_socket_dir().unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(env.paths.shim_socket_path("s1", &run).unwrap())
            .unwrap();
    let (mut conn, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let hello: Request = read_msg(&mut reader).unwrap().unwrap();
    assert!(
        matches!(hello, Request::Hello { epoch: 1, .. }),
        "{hello:?}"
    );
    let ack = Event::HelloAck {
        protocol: chasm_shim_protocol::PROTOCOL,
        kind: chasm_shim_protocol::ShimKind::Agent,
        build_id: "test".into(),
        child_pid: pid,
        pgid: pid,
        out_start: 0,
        out_end: 0,
        session_id: Some("s1".into()),
        run_id: Some(run.clone()),
        features: Features::EMPTY,
    };
    write_msg(&mut conn, &ack).unwrap();
    wait_until("the session to open", || {
        daemon.status().blocked_sessions.is_empty()
    });
    let status = daemon.status();
    assert!(status.blocked_sessions.is_empty());
    assert!(status.blockers.is_empty(), "{:?}", status.blockers);
    let attached = run_state(&status, &run);
    assert_eq!(attached.state, RunState::Attached { child_pid: pid });
    // The shim's own build, kept apart from chasmd's.
    assert_eq!(attached.build_id.as_deref(), Some("test"));
    assert_ne!(attached.build_id, status.build_id);

    // The child exits; the shim closes the connection and keeps its lock
    // a while for other clients. That is no recovery work, so the session
    // stays open.
    sleeper.kill().unwrap();
    let _ = sleeper.wait();
    let exited = Event::Exited {
        status: None,
        signal: Some(libc::SIGKILL),
        final_offset: 0,
    };
    write_msg(&mut conn, &exited).unwrap();
    let exit = ExitInfo {
        status: None,
        signal: Some(libc::SIGKILL),
        final_offset: 0,
        spool_broken_at: None,
        ran_ms: None,
        typed: false,
    };
    session_dir::write_json_atomic(&dir, EXIT, &exit).unwrap();
    drop((conn, reader, listener));
    let want = RunState::Exited {
        status: None,
        signal: Some(libc::SIGKILL),
    };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < until {
        let status = daemon.status();
        assert!(status.blockers.is_empty(), "{:?}", status.blockers);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(run_state(&daemon.status(), &run).state, want);
    // The end is recorded on `Exited`, while the shim still holds its lock.
    assert_eq!(
        seal::ended(&env.db(), "s1", &run).unwrap(),
        Some(seal::End::Exited {
            status: None,
            signal: Some(libc::SIGKILL)
        })
    );
    drop(lock);
    wait_until("the run to be sealed", || {
        let status = daemon.status();
        assert!(status.blockers.is_empty(), "{:?}", status.blockers);
        life(&dir).is_empty() && run_state(&status, &run).state == want && {
            let db = env.db();
            seal::ended(&db, "s1", &run).unwrap().is_some()
        }
    });
}

/// A shim that answers in a protocol chasmd doesn't speak is left running
/// with its child, and its run blocked.
#[test]
fn a_shim_of_another_protocol_is_left_blocked() {
    let env = Env::new();
    let run = env.run("r1");
    let (dir, _fake) = env.intent("s1", &run, "### hang\n");
    let _lock = session_dir::SessionLock::try_acquire(&dir)
        .unwrap()
        .unwrap();
    let mut sleeper = sleeper(&[]);
    let pid = sleeper.id() as i32;
    let child = ChildInfo {
        pid,
        pgid: pid,
        boot_uuid: procs::boot_session_uuid().unwrap(),
        start_us: sample::proc(pid).unwrap().start_us,
        run_id: run.clone(),
        run_token: String::new(),
        coalition: None,
    };
    session_dir::write_json_atomic(&dir, CHILD, &child).unwrap();
    env.paths.ensure_shim_socket_dir().unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(env.paths.shim_socket_path("s1", &run).unwrap())
            .unwrap();
    let shim = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let _hello: Request = read_msg(&mut reader).unwrap().unwrap();
        let ack = Event::HelloAck {
            protocol: chasm_shim_protocol::PROTOCOL + 1,
            kind: chasm_shim_protocol::ShimKind::Agent,
            build_id: "newer".into(),
            child_pid: pid,
            pgid: pid,
            out_start: 0,
            out_end: 0,
            session_id: Some("s1".into()),
            run_id: Some(run.clone()),
            features: Features::EMPTY,
        };
        write_msg(&mut conn, &ack).unwrap();
        (conn, reader, run)
    });

    let daemon = env.daemon_unrecovered();
    daemon.recover();
    let (_conn, _reader, run) = shim.join().unwrap();
    wait_until("the run to be blocked by the protocol", || {
        let status = run_state(&daemon.status(), &run);
        status.state == RunState::Blocked && status.detail.contains("protocol")
    });
    assert!(sleeper.try_wait().unwrap().is_none(), "the child runs on");
    sleeper.kill().unwrap();
    let _ = sleeper.wait();
}

/// Restores a directory's mode when dropped.
struct Mode(PathBuf, u32);

impl Drop for Mode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
}

// Rule 5: runs that can't be listed may be live, so the scheduler stays
// off.
#[test]
fn unreadable_runs_directory_keeps_the_gate_closed() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    let dir = env.run_dir("s1", &env.run("r1"));
    let runs = dir.parent().unwrap().to_owned();
    let _restore = Mode(runs.clone(), 0o755);
    fs::set_permissions(&runs, fs::Permissions::from_mode(0o000)).unwrap();
    let daemon = env.daemon_unrecovered();
    let blockers = daemon.recover();
    assert!(
        blockers
            .iter()
            .any(|b| b.contains("cannot list the runs of session s1")),
        "{blockers:?}"
    );
    let status = daemon.status();
    assert_eq!(status.phase, Phase::Failed);
    assert!(!status.scheduler_enabled);
    assert_eq!(status.blockers, blockers);
}

// A run whose spool broke is recorded with the gap, from exit.json or, if
// its shim died before writing that, from the marker.
#[test]
fn broken_spool_is_recorded_with_the_run() {
    let env = Env::new();
    let child = |run: &str| ChildInfo {
        pid: 1,
        pgid: 1,
        boot_uuid: String::new(),
        start_us: 0,
        run_id: run.to_owned(),
        run_token: String::new(),
        coalition: None,
    };
    let (exited, crashed) = (env.run("exited"), env.run("crashed"));
    let dir = fabricated(&env, &exited, child(&exited));
    let exit = ExitInfo {
        status: Some(0),
        signal: None,
        final_offset: 10,
        spool_broken_at: Some(10),
        ran_ms: None,
        typed: false,
    };
    session_dir::write_json_atomic(&dir, EXIT, &exit).unwrap();
    let dir = fabricated(&env, &crashed, child(&crashed));
    let marker = session_dir::SpoolBroken {
        out_offset: 3,
        error: "File too large".into(),
    };
    session_dir::write_json_atomic(&dir, session_dir::SPOOL_BROKEN, &marker).unwrap();

    for _ in 0..2 {
        let status = env.daemon().status();
        assert_eq!(run_state(&status, &exited).spool_broken_at, Some(10));
        let crashed = run_state(&status, &crashed);
        assert!(
            matches!(crashed.state, RunState::Interrupted { .. }),
            "{crashed:?}"
        );
        assert_eq!(crashed.spool_broken_at, Some(3));
        // A broken spool is reported, not a blocker.
        assert!(status.scheduler_enabled, "{:?}", status.blockers);
    }
}

/// A run whose shim was killed while it held output for a full disk is
/// recorded with the gap, once the disk has room for the record.
#[test]
fn a_shim_killed_holding_output_is_recorded_with_the_gap() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    let run = env.run("held");
    let child = ChildInfo {
        pid: 1,
        pgid: 1,
        boot_uuid: String::new(),
        start_us: 0,
        run_id: run.clone(),
        run_token: String::new(),
        coalition: None,
    };
    let dir = fabricated(&env, &run, child);
    fs::write(dir.join(session_dir::OUT), "{}\n{").unwrap();
    fs::write(dir.join(session_dir::KEEPS_SAVED), "").unwrap();
    fs::File::create(dir.join(session_dir::LOCK)).unwrap();
    // No new file fits: `life.log` can't be written.
    let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let full = env.home.path().join("full");
    fs::write(&full, "").unwrap();
    // SAFETY: each test is a process of its own.
    unsafe { std::env::set_var("CHASM_TEST_DISK_FULL", &full) };

    let daemon = env.daemon();
    let status = run_state(&daemon.status(), &run);
    assert!(status.retrying, "{status:?}");
    mode(0o700);
    fs::remove_file(&full).unwrap();
    wait_until("the end to be recorded", || {
        let status = run_state(&daemon.status(), &run);
        matches!(status.state, RunState::Interrupted { .. }) && status.spool_broken_at == Some(4)
    });
}

// A shim whose spool broke refuses writes without logging them, so chasmd
// settles a refused row as unsent and shows where the spool broke.
#[test]
fn write_refused_by_a_broken_spool_is_unsent() {
    let env = Env::new();
    let run = env.run("r1");
    let shim = env.shim_limited("s1", &run, "### big 200000\n### hang\n", 64 * 1024);
    wait_until("the spool to break", || {
        shim.dir.join(session_dir::SPOOL_BROKEN).exists()
    });
    env.enqueue("s1", &run, "late", &user_line("late"));
    let daemon = env.daemon();
    wait_until("the row to settle", || {
        env.outbox_status("late") != outbox::Status::Pending
    });
    assert_eq!(env.outbox_status("late"), outbox::Status::Unsent);
    let status = daemon.status();
    let run_status = run_state(&status, &run);
    assert_eq!(
        run_status.state,
        RunState::Attached {
            child_pid: shim.child().pid
        }
    );
    assert!(run_status.spool_broken_at.is_some());
    assert!(status.scheduler_enabled, "{:?}", status.blockers);
    assert!(shim.in_log().is_empty());
}

/// A test that ends while a shim it started is still starting leaves
/// neither the shim, nor its child, nor the channel's runtime directory,
/// which a shim binding its socket late would make again.
#[test]
fn a_dropped_env_ends_a_shim_still_starting() {
    let env = Env::new();
    let paths = env.paths.clone();
    let run = env.run("starting");
    let (dir, _cwd) = env.pty_intent("s", &run, &["/bin/sh", "-c", "sleep 600"]);
    let mut shim = env
        .shim_command()
        .arg("--pty")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(env);
    assert_eq!(shim.wait().unwrap().signal(), Some(libc::SIGKILL));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!paths.runtime_dir.exists());
    assert_eq!(procs::channel_processes(&paths, 0).unwrap(), vec![]);
}

/// A run's child that outlives its shim, as a PTY's shell that ignores the
/// hangup does, is ended with the test by way of the run's `child.json`:
/// it names neither the channel nor its run in what macOS shows of it.
#[test]
fn a_dropped_env_ends_a_child_its_shim_left() {
    let env = Env::new();
    let run = env.run("orphan");
    // `:` after `sleep` keeps a shell such as bash from running it in its
    // own place.
    let mut shim = env.pty("s", &run, &["/bin/sh", "-c", "trap '' HUP; sleep 600; :"]);
    let child = shim.child();
    let recorded = sample::proc(child.pid).expect("the child runs");
    assert_eq!(recorded.start_us, child.start_us);
    // The trap is set once the shell runs `sleep`.
    wait_until("the shell to start sleep", || {
        !procs::descendants(child.pid).unwrap().is_empty()
    });
    shim.process.kill().unwrap();
    shim.process.wait().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(alive(child.pid), "the child outlives its shim");
    // Before the shim's handle, which would end the child itself.
    drop(env);
    assert!(
        sample::proc(child.pid).is_none_or(|p| p.zombie || p.start_us != child.start_us),
        "the child outlived the test"
    );
}

/// chasmd goes on when its log can't be written.
#[cfg(target_os = "linux")]
#[test]
fn a_log_on_a_full_disk_stops_nothing() {
    let env = Env::new();
    std::os::unix::fs::symlink("/dev/full", env.chasmd_log()).unwrap();
    let status = env.daemon().status();
    assert!(status.scheduler_enabled, "{:?}", status.blockers);
}

/// A file system of its own that only `holder` has mounted, seen by others
/// through `/proc` at `path`.
#[cfg(target_os = "linux")]
struct SmallDisk {
    holder: std::process::Child,
    path: std::path::PathBuf,
    _at: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl SmallDisk {
    fn new(size: &str) -> Self {
        let at = tempfile::tempdir().unwrap();
        let mut holder = std::process::Command::new("unshare")
            .args(["-Um", "--map-current-user", "--keep-caps", "sh", "-c"])
            .arg(r#"mount -t tmpfs -o size="$1" small "$2" && echo && exec sleep 600"#)
            .arg("sh")
            .arg(size)
            .arg(at.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut mounted = [0];
        std::io::Read::read_exact(holder.stdout.as_mut().unwrap(), &mut mounted).unwrap();
        let path = format!("/proc/{}/root{}", holder.id(), at.path().display()).into();
        Self {
            holder,
            path,
            _at: at,
        }
    }

    /// Takes all the room left; the file to delete to have it back.
    fn fill(&self) -> std::path::PathBuf {
        use std::io::Write as _;
        let path = self.path.join("filler");
        let mut file = fs::File::create(&path).unwrap();
        let mut len = 1 << 16;
        while len > 0 {
            if file.write_all(&vec![1; len]).is_err() {
                len /= 2;
            }
        }
        path
    }
}

#[cfg(target_os = "linux")]
impl Drop for SmallDisk {
    fn drop(&mut self) {
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

/// An agent whose shim was killed while it waited for room is recorded as
/// ended once there is some, with what it printed told as missing. Only the run's files
/// are on the full disk here, so chasmd's own can still be written.
#[cfg(target_os = "linux")]
#[test]
fn a_run_that_ended_on_a_full_disk_is_settled_once_there_is_room() {
    let env = Env::new();
    let disk = SmallDisk::new("4m");
    let run = env.run("r1");
    let sessions = env.paths.data_dir.join(chasm_run::SESSIONS_DIR);
    fs::create_dir_all(&env.paths.data_dir).unwrap();
    let real = disk.path.join("sessions");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &sessions).unwrap();
    let go = disk.path.join("go");
    let script = format!(
        "### await {}\n{{\"type\":\"result\",\"result\":\"answer\"}}\n### exit 0\n",
        go.display()
    );
    let mut shim = env.shim("s1", &run, &script);
    let daemon = env.daemon();
    assert!(matches!(
        run_state(&daemon.status(), &run).state,
        RunState::Attached { .. }
    ));
    let filler = disk.fill();
    fs::File::create(&go).unwrap();
    wait_until("output to be held", || session_dir::output_held(&shim.dir));
    shim.process.kill().unwrap();
    shim.process.wait().unwrap();
    // chasmd has looked at the run once the shim was gone.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let full = run_state(&daemon.status(), &run).clone();
    fs::remove_file(&filler).unwrap();
    let by = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let settled = |s: &chasm_client::ctl::RunStatus| {
        s.state != RunState::Blocked && s.spool_broken_at.is_some()
    };
    while !settled(&run_state(&daemon.status(), &run)) && std::time::Instant::now() < by {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let status = daemon.status();
    let after = run_state(&status, &run);
    // What a restart of chasmd makes of it.
    drop(daemon);
    let again = env.daemon();
    let restarted = run_state(&again.status(), &run).clone();
    assert!(
        settled(&after),
        "20 s after there is room: {after:?}\nwhile full: {full:?}\nafter a restart: {restarted:?}"
    );
}
