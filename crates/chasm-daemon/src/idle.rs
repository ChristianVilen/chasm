//! Exit when idle, for throwaway channels: a `demo-*` chasmd left behind by
//! a demo nobody stopped ends itself, and its shims with it.
//!
//! chasmd is idle while no app holds the channel's UI lock and no agent runs
//! other than chasm's own fake ones ([`FAKE_AGENTS`]), so a real agent's
//! work is never cut short. An agent run chasmd is starting, or can't tell
//! the state of, counts as running. Once idle for the whole timeout, chasmd
//! stops taking work, hangs up its terminals and ends its agents through
//! their shims, which then exit, and shuts down. The last look and the
//! stop happen under the database lock a launch records its run under, so
//! no run starts in between unseen.

use std::fs::OpenOptions;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use chasm_shim_protocol::ShimKind;
use rusqlite::Connection;

use crate::Shared;
use crate::ctl::RunState;
use crate::publish::UI_LOCK;

/// How often idleness is checked.
const POLL: Duration = Duration::from_secs(15);
/// How long the runs get to end before chasmd exits.
const GRACE: Duration = Duration::from_secs(5);
/// Agents of chasm's own that never count as running.
const FAKE_AGENTS: [&str; 4] = ["fake-claude", "fake-agy", "fake-codex", "fake-pi"];

/// Watches in the background and, once chasmd has been idle for `after`,
/// ends its runs and sends on `shutdown`.
pub(crate) fn watch(shared: Arc<Shared>, after: Duration, shutdown: Sender<()>) {
    thread::spawn(move || {
        let poll = POLL.min(after);
        let mut since = Instant::now();
        loop {
            thread::sleep(poll);
            if !idle(&shared, &shared.db()) {
                since = Instant::now();
            } else if since.elapsed() >= after {
                if stop_if_idle(&shared) {
                    eprintln!("chasmd: idle for {}s; exiting", after.as_secs());
                    end_runs(&shared);
                    shared.devices.end();
                    let _ = shutdown.send(());
                    return;
                }
                since = Instant::now();
            }
        }
    });
}

/// Stops taking work if chasmd is still idle: whether it did.
fn stop_if_idle(shared: &Shared) -> bool {
    // A launch records its run as starting under this lock, after checking
    // that chasmd takes work.
    // Stopping takes the database's lock again, so it waits for this one.
    let first = {
        let db = shared.db();
        if !idle(shared, &db) {
            return false;
        }
        shared.begin_stop()
    };
    if first {
        shared.finish_stop();
    }
    true
}

/// No app is connected, no agent but a fake one runs, and no stop is
/// left to finish.
fn idle(shared: &Shared, db: &Connection) -> bool {
    !app_connected(shared) && !real_agent_running(shared) && !stopping(db)
}

/// Whether a stop, or the cleanup of what a crashed run left, hasn't
/// completed: chasmd would leave its processes running. Unknown counts as
/// one.
fn stopping(db: &Connection) -> bool {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM stop_intents WHERE completed_ms IS NULL)",
        [],
        |r| r.get(0),
    )
    .unwrap_or(true)
}

/// Whether an app holds the UI lock. Held here only for the test, so an
/// app's `Hello` meanwhile waits it out.
fn app_connected(shared: &Shared) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(shared.paths.data_dir.join(UI_LOCK))
    else {
        // Unknown: not idle.
        return true;
    };
    file.try_lock().is_err()
}

/// Whether an agent runs that isn't a fake one, or one starts or can't be
/// told apart from a running one: it is being launched, chasmd hasn't
/// attached to it yet, or its shim holds its lock but doesn't answer.
fn real_agent_running(shared: &Shared) -> bool {
    // A first run's or a resume's launch is prepared before it starts.
    if !shared.scheduling.is_empty() || shared.any_resuming() {
        return true;
    }
    let st = shared.state();
    if st.launching > 0 {
        return true;
    }
    let mut children = Vec::new();
    for run in st.runs.values() {
        // A run just launched is recorded before its kind is known.
        if run.kind == Some(ShimKind::Pty) {
            continue;
        }
        match run.state {
            RunState::Attached { child_pid } if run.kind == Some(ShimKind::Agent) => {
                children.push(child_pid)
            }
            RunState::Starting | RunState::Blocked => return true,
            _ => {}
        }
    }
    drop(st);
    children.into_iter().any(|pid| {
        // An agent whose executable can't be read counts as real.
        let exe = (pid > 1).then(|| chasm_run::procs::exe_path(pid)).flatten();
        !exe.is_some_and(|exe| {
            exe.file_name().is_some_and(|name| {
                FAKE_AGENTS.iter().any(|fake| {
                    #[cfg(windows)]
                    {
                        name.eq_ignore_ascii_case(std::ffi::OsStr::new(&format!("{fake}.exe")))
                    }
                    #[cfg(unix)]
                    {
                        name == *fake
                    }
                })
            })
        })
    })
}

/// Sends SIGHUP to every terminal's shell and SIGTERM to every agent
/// through their shims, and SIGKILL to those still running after
/// [`GRACE`]. Each shim exits once its child has.
fn end_runs(shared: &Shared) {
    let runs: Vec<_> = shared
        .state()
        .runs
        .iter()
        .filter(|(_, r)| matches!(r.state, RunState::Attached { .. }))
        .filter_map(|(key, r)| r.kind.map(|kind| (key.clone(), kind)))
        .collect();
    for (key, kind) in &runs {
        let sig = match kind {
            ShimKind::Pty => chasm_core::os::Signal::Hangup.raw(),
            ShimKind::Agent => chasm_core::os::Signal::Terminate.raw(),
        };
        crate::live::signal(shared, key, *kind, sig);
    }
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline && attached(shared) {
        thread::sleep(Duration::from_millis(100));
    }
    for (key, kind) in &runs {
        crate::live::signal(shared, key, *kind, chasm_core::os::Signal::Kill.raw());
    }
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline && attached(shared) {
        thread::sleep(Duration::from_millis(100));
    }
}

fn attached(shared: &Shared) -> bool {
    shared
        .state()
        .runs
        .values()
        .any(|r| matches!(r.state, RunState::Attached { .. }))
}

#[cfg(all(test, unix))]
mod tests {
    use chasm_core::channel::{Channel, ChannelPaths};

    use super::*;
    use crate::Daemon;
    use crate::ctl::RunStatus;
    use crate::recovery::status;

    #[test]
    fn a_run_being_started_or_unresolved_keeps_chasmd_busy() {
        let home = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-idle-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, home.path(), uid);
        let _end = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = Daemon::start(paths).unwrap();
        let shared = daemon.shared();
        // No app connects in a test.
        let idle = || !real_agent_running(shared);
        assert!(idle(), "nothing runs");

        shared.state().launching += 1;
        assert!(!idle(), "a launch is being prepared");
        shared.state().launching -= 1;

        // Recorded as starting before its kind is known.
        shared.set_run(status("s", "1", RunState::Starting));
        assert!(!idle(), "a run is starting");
        shared.set_run(status("s", "1", RunState::Blocked));
        assert!(!idle(), "a run can't be told apart");
        shared.set_run(status("s", "1", RunState::Missing));
        shared.set_run(RunStatus {
            kind: Some(ShimKind::Pty),
            ..status("t", "1", RunState::Starting)
        });
        assert!(idle(), "a terminal doesn't count");

        shared
            .db()
            .execute(
                "INSERT INTO stop_intents (session_id, run_id, requested_ms, cleanup) \
                 VALUES ('s', '1', 0, 1)",
                [],
            )
            .unwrap();
        assert!(stopping(&shared.db()), "a cleanup is left to finish");
        assert!(!stop_if_idle(shared));
        shared
            .db()
            .execute("UPDATE stop_intents SET completed_ms = 1", [])
            .unwrap();

        assert!(stop_if_idle(shared));
        assert!(shared.state().stopping, "the last look stops taking work");
    }
}
