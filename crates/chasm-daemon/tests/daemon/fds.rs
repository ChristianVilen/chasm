//! chasmd's open files stay bounded as sessions, subscriptions and fetches
//! grow.

use std::collections::BTreeMap;
use std::path::Path;

use chasm_client::ctl::{self, Response, RunState};
use chasm_model::SessionId;
use chasm_protocol::{FetchBody, FetchReq, Topic};

use crate::support::app::App;
use crate::support::live::Live;
use crate::support::wait_until;

const SESSIONS: usize = 100;
const RUNNING: usize = 15;
/// chasmd's descriptors of its SQLite files with every session's actor
/// alive: its long-lived connections and the actors' leases, however many
/// sessions there are. One connection per actor held over 400.
const MAX_SQLITE_FDS: usize = 64;

#[derive(Debug, Default)]
struct Fds {
    total: usize,
    sockets: usize,
    sqlite: BTreeMap<String, usize>,
}

impl Fds {
    fn record(&mut self, socket: bool, path: &Path) {
        self.total += 1;
        self.sockets += usize::from(socket);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.contains(".sqlite") {
            *self.sqlite.entry(name.into_owned()).or_default() += 1;
        }
    }

    fn sqlite_count(&self) -> usize {
        self.sqlite.values().sum()
    }
}

fn open_files(pid: u32) -> Fds {
    let mut fds = Fds::default();
    #[cfg(target_os = "linux")]
    for entry in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap() {
        // The descriptor may close between listing and reading the link.
        if let Ok(path) = std::fs::read_link(entry.unwrap().path()) {
            fds.record(
                path.as_os_str().as_encoded_bytes().starts_with(b"socket:["),
                &path,
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = std::process::Command::new("lsof")
            .args(["-n", "-P", "-p", &pid.to_string(), "-F", "ftn"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "lsof: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Only numeric descriptors count. lsof also lists the working
        // directory and mapped files, including SQLite's shared memory.
        for file in String::from_utf8_lossy(&out.stdout).split("\nf").skip(1) {
            let mut fields = file.lines();
            if fields.next().unwrap_or_default().parse::<u32>().is_err() {
                continue;
            }
            let mut socket = false;
            let mut path = Path::new("");
            for field in fields {
                if field == "tunix" {
                    socket = true;
                } else if let Some(name) = field.strip_prefix('n') {
                    path = Path::new(name);
                }
            }
            fds.record(socket, path);
        }
    }
    assert!(fds.total > 0, "no descriptors found for chasmd {pid}");
    fds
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
        peak = peak.max(open_files(pid).sqlite_count());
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
                    before: None,
                },
                FetchReq::Peek {
                    session,
                    tail: 5,
                    preview: true,
                    before: None,
                },
            ]
        })
        .collect();
    for answer in app.fetch_all(fetches) {
        answer.unwrap();
    }
    let settled = open_files(pid);
    peak = peak.max(settled.sqlite_count());
    eprintln!(
        "chasmd {pid}: {settled:?} with {SESSIONS} subscribed sessions, peak {peak} SQLite fds"
    );
    assert!(settled.sqlite.contains_key("chasm.sqlite"));
    assert!(
        peak <= MAX_SQLITE_FDS,
        "chasmd held up to {peak} SQLite fds for {SESSIONS} sessions, {settled:?} at the end\n{}",
        live.log()
    );
}

#[test]
fn each_client_and_attached_run_uses_one_socket_descriptor() {
    let live = Live::new(&["### hang\n"; 3]);
    let pid = live.chasmd.as_ref().unwrap().id();
    // The listener and the accept thread's handle to it.
    let listeners = 2;
    let mut clients = Vec::new();
    for _ in 0..8 {
        let mut client = ctl::Session::connect(&live.env.paths).unwrap();
        assert!(matches!(
            client.request(&ctl::Request::Status),
            Ok(Response::Status(_))
        ));
        clients.push(client);
    }
    // A client must be serviceable with just the descriptor accept gave it.
    wait_until("only the listening sockets and clients", || {
        open_files(pid).sockets == listeners + clients.len()
    });
    for _ in 0..3 {
        live.new_session();
    }
    drop(clients);
    wait_until("only the listening sockets and shims", || {
        open_files(pid).sockets == listeners + 3
    });
}

#[test]
fn overlapping_repo_listings_bound_their_sqlite_readers() {
    let live = Live::new(&[]);
    let pid = live.chasmd.as_ref().unwrap().id();
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    app.wait("index snapshot", |a| {
        a.store
            .get(index)
            .is_some_and(|t| matches!(t.view, chasm_client::View::Index(_)))
    });
    // Give concurrent scans enough work to overlap.
    for i in 0..80 {
        std::fs::create_dir_all(live.env.home.path().join(format!("code/repo-{i}/.git"))).unwrap();
    }
    // Include the indexer's own readers in the baseline even on a slow start.
    wait_until("history indexed", || {
        matches!(
            app.fetch(FetchReq::SearchHistory {
                query: "test".into(),
                limit: 1,
                profile: None,
            }),
            Ok(FetchBody::SearchHistory {
                indexing: false,
                ..
            })
        )
    });
    app.fetch(FetchReq::Repos {}).unwrap();
    let before = open_files(pid);
    for answer in app.fetch_all(vec![FetchReq::Repos {}; 16]) {
        answer.unwrap();
    }
    let after = open_files(pid);
    // A single listing has already opened both databases. A second worker
    // can leave one more descriptor parked for each, however many queued.
    for name in ["chasm.sqlite", "history.sqlite"] {
        assert!(
            after.sqlite[name] <= before.sqlite[name] + 1,
            "{before:?} -> {after:?}"
        );
    }
}
