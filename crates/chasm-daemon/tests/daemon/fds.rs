//! chasmd's open files stay bounded as sessions, subscriptions and fetches
//! grow.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chasm_client::ctl::{Response, RunState};
use chasm_model::SessionId;
use chasm_protocol::{FetchReq, Topic};

use crate::support::app::App;
use crate::support::live::Live;

const SESSIONS: usize = 100;
const RUNNING: usize = 15;
/// chasmd's descriptors of its SQLite files with every session's actor
/// alive: its long-lived connections and the actors' leases, however many
/// sessions there are. One connection per actor held over 400.
const MAX_SQLITE_FDS: usize = 64;

/// The paths of the files `pid` has open.
fn open_files(pid: u32) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = std::process::Command::new("lsof")
            .args(["-n", "-P", "-p", &pid.to_string(), "-F", "n"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.strip_prefix('n'))
            .map(PathBuf::from)
            .collect()
    }
}

/// How many of the files `pid` has open are SQLite's, by name.
fn sqlite_fds(pid: u32) -> BTreeMap<String, usize> {
    let mut by_name = BTreeMap::new();
    for path in open_files(pid) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.contains(".sqlite") {
            *by_name.entry(name.into_owned()).or_default() += 1;
        }
    }
    by_name
}

fn total(by_name: &BTreeMap<String, usize>) -> usize {
    by_name.values().sum()
}

#[test]
fn sqlite_connections_stay_bounded_as_sessions_grow() {
    let hang = "### hang\n";
    let exit = "### exit 0\n";
    // fake-claude takes scripts in start order, which the count of each
    // doesn't depend on.
    let scripts: Vec<&str> = (0..SESSIONS)
        .map(|n| if n < RUNNING { hang } else { exit })
        .collect();
    let live = Live::new(&scripts);
    let pid = live.chasmd.as_ref().unwrap().id();
    let mut app = App::new(&live);
    let mut sessions = Vec::new();
    let mut peak = 0;
    for _ in 0..SESSIONS {
        // An exit script can finish before chasmd replies to SessionNew.
        let id: SessionId = match live.new_session_response() {
            Response::SessionStarted {
                session_id,
                state:
                    RunState::Attached { .. }
                    | RunState::Exited {
                        status: Some(0),
                        signal: None,
                    },
                ..
            } => session_id.parse().unwrap(),
            other => panic!("{other:?}\n{}", live.log()),
        };
        let handle = app.subscribe(Topic::Live { session: id });
        sessions.push((id, handle));
        peak = peak.max(total(&sqlite_fds(pid)));
    }
    for &(id, handle) in &sessions {
        app.wait(&format!("session {id}'s live state"), |app| {
            app.live(handle).is_some()
        });
    }
    let fetches = sessions
        .iter()
        .flat_map(|&(session, _)| {
            [
                FetchReq::Peek {
                    session,
                    tail: 20,
                    preview: false,
                },
                FetchReq::Peek {
                    session,
                    tail: 5,
                    preview: true,
                },
            ]
        })
        .collect();
    for answer in app.fetch_all(fetches) {
        answer.unwrap();
    }
    let settled = sqlite_fds(pid);
    peak = peak.max(total(&settled));
    eprintln!(
        "chasmd {pid}: {settled:?} SQLite fds with {SESSIONS} subscribed sessions, \
         peak {peak}, {} open files",
        open_files(pid).len()
    );
    assert!(
        peak <= MAX_SQLITE_FDS,
        "chasmd held up to {peak} SQLite fds for {SESSIONS} sessions, {settled:?} at the end\n{}",
        live.log()
    );
}
