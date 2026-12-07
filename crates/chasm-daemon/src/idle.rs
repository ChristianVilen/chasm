//! Exit when idle, for throwaway channels: a `demo-*` chasmd left behind by
//! a demo nobody stopped ends itself, and its shims with it.
//!
//! chasmd is idle while no app holds the channel's UI lock and no agent runs
//! other than chasm's own fake ones ([`FAKE_AGENTS`]), so a real agent's
//! work is never cut short. Once idle for the whole timeout, chasmd stops
//! taking work, hangs up its terminals and ends its agents through their
//! shims, which then exit, and shuts down.

use std::fs::OpenOptions;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use chasm_shim_protocol::ShimKind;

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
            if !idle(&shared) {
                since = Instant::now();
            } else if since.elapsed() >= after {
                eprintln!("chasmd: idle for {}s; exiting", after.as_secs());
                end_runs(&shared);
                let _ = shutdown.send(());
                return;
            }
        }
    });
}

/// No app is connected and no agent but a fake one runs.
fn idle(shared: &Shared) -> bool {
    !app_connected(shared) && !real_agent_running(shared)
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

fn real_agent_running(shared: &Shared) -> bool {
    let children: Vec<i32> = shared
        .state()
        .runs
        .values()
        .filter(|r| r.kind == Some(ShimKind::Agent))
        .filter_map(|r| match r.state {
            RunState::Attached { child_pid } => Some(child_pid),
            _ => None,
        })
        .collect();
    children.into_iter().any(|pid| {
        // An agent whose executable can't be read counts as real.
        !exe_path(pid).is_some_and(|exe| {
            Path::new(&exe)
                .file_name()
                .is_some_and(|name| FAKE_AGENTS.iter().any(|fake| name == *fake))
        })
    })
}

/// The executable of `pid`.
fn exe_path(pid: i32) -> Option<String> {
    if pid <= 1 {
        return None;
    }
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is valid for `buf.len()` bytes.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Stops taking work, then sends SIGHUP to every terminal's shell and
/// SIGTERM to every agent through their shims, and SIGKILL to those still
/// running after [`GRACE`]. Each shim exits once its child has.
fn end_runs(shared: &Shared) {
    shared.stop();
    let runs: Vec<_> = shared
        .state()
        .runs
        .iter()
        .filter(|(_, r)| matches!(r.state, RunState::Attached { .. }))
        .filter_map(|(key, r)| r.kind.map(|kind| (key.clone(), kind)))
        .collect();
    for (key, kind) in &runs {
        let sig = match kind {
            ShimKind::Pty => libc::SIGHUP,
            ShimKind::Agent => libc::SIGTERM,
        };
        crate::live::signal(shared, key, *kind, sig);
    }
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline && attached(shared) {
        thread::sleep(Duration::from_millis(100));
    }
    for (key, kind) in &runs {
        crate::live::signal(shared, key, *kind, libc::SIGKILL);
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
