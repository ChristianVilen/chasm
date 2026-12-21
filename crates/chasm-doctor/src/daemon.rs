use super::*;
use chasm_client::ctl::{self, Phase, Request, Response, Session};
use chasm_protocol::{Availability, HarnessRow, Refusal, Row, TopicSnapshot};
use std::io;

pub(super) fn published_config(config: &chasm_protocol::AppConfig) -> Vec<Finding> {
    let mut rows = vec![config_location(
        chasm_config::path_from_process().as_deref(),
        &config.path,
    )];
    let mut occurrences = std::collections::BTreeMap::new();
    for d in &config.diagnostics {
        let error = d.severity == chasm_config::Severity::Error;
        let f = row(
            Configuration,
            "daemon_validation",
            "Daemon at last read",
            if error { Error } else { Warning },
            "Configuration diagnostic",
        )
        .reason(Reason::Invalid)
        .help(
            "The daemon may retain previous settings or use defaults.",
            "Review the daemon's config and save to reload.",
            Action::OpenConfig,
        );
        rows.push(f.diagnostic(d, &mut occurrences));
    }
    rows
}

fn failure(e: &io::Error) -> (Reason, &'static str) {
    use io::ErrorKind::*;
    match ctl::Refused::of(e) {
        Some(Refusal::Protocol { .. } | Refusal::OlderBuild { .. }) => {
            (Reason::Incompatible, "Incompatible daemon")
        }
        Some(_) => (Reason::Refused, "Handshake refused"),
        None => match e.kind() {
            NotFound => (Reason::Missing, "Socket missing"),
            ConnectionRefused => (Reason::Refused, "Connection refused"),
            TimedOut | WouldBlock => (Reason::TimedOut, "Timed out"),
            _ => (Reason::Unavailable, "Unavailable"),
        },
    }
}

pub fn socket(paths: &ChannelPaths) -> Vec<Finding> {
    let result = paths.connection_paths().and_then(|p| {
        let path = p
            .socket_path(chasm_core::daemon::SOCKET)
            .map_err(io::Error::other)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let dir = std::fs::symlink_metadata(&p.runtime_dir)?;
            let socket = std::fs::symlink_metadata(&path)?;
            if !dir.is_dir()
                || dir.uid() != p.uid()
                || dir.mode() & 0o7777 != 0o700
                || !socket.file_type().is_socket()
                || socket.uid() != p.uid()
            {
                return Err(io::Error::other(
                    "Expected an owned socket in a private runtime directory",
                ));
            }
        }
        Ok(path)
    });
    vec![match result {
        Ok(path) => row(
            Daemon,
            "socket",
            "Runtime socket",
            Pass,
            if cfg!(unix) {
                "Private directory and owned socket"
            } else {
                "Endpoint resolved"
            },
        )
        .detail(path.display()),
        Err(e) => {
            let (r, v) = failure(&e);
            row(Daemon, "socket", "Runtime socket", Error, v)
                .reason(r)
                .evidence(e)
                .help(
                    "Clients may be unable to connect safely.",
                    "Open Chasm and check runtime directory ownership and access.",
                    Action::Retry,
                )
        }
    }]
}

fn request(paths: &ChannelPaths, req: Request) -> io::Result<Response> {
    Session::connect_with_timeout(paths, BUDGET)?.request_with_timeout(&req, BUDGET)
}
pub fn status(paths: &ChannelPaths) -> Vec<Finding> {
    checked_status(paths).0
}

/// The status rows and the `PATH` the daemon reported, if it did.
pub(super) fn checked_status(paths: &ChannelPaths) -> (Vec<Finding>, Option<String>) {
    match request(paths, Request::Status) {
        Ok(Response::Status(mut s)) => {
            let path = s.path.take();
            (status_rows(s), path)
        }
        result => {
            let e = match result {
                Ok(Response::Error(message)) => io::Error::other(message),
                Err(e) => e,
                _ => io::Error::other("No status response"),
            };
            let (r, v) = failure(&e);
            let fix = if r == Reason::Incompatible {
                "Update Chasm and restart the daemon with the matching build."
            } else {
                "Open Chasm and retry the connection. Check the daemon log if it still fails."
            };
            let mut rows = vec![
                row(Daemon, "status", "Daemon status", Error, v)
                    .reason(r)
                    .evidence(e)
                    .help(
                        "Agent starts and live updates require a working daemon connection.",
                        fix,
                        Action::Retry,
                    ),
            ];
            for (id, label) in [
                ("protocol", "Protocol"),
                ("recovery", "Recovery"),
                ("scheduler", "Scheduler"),
                ("shims", "Live shims"),
            ] {
                rows.push(
                    row(Daemon, id, label, Skipped, "No daemon status")
                        .reason(Reason::DaemonUnavailable),
                );
            }
            (rows, None)
        }
    }
}

pub(super) fn status_rows(s: ctl::Status) -> Vec<Finding> {
    let different = s
        .build_id
        .as_deref()
        .is_some_and(|v| v != chasm_build::BUILD_ID);
    let mut rows = vec![
        row(
            Daemon,
            "status",
            "Daemon status",
            if different { Info } else { Pass },
            if different {
                "Connected · different build"
            } else {
                "Connected"
            },
        )
        .detail(format!(
            "PID {} · {}",
            s.pid,
            s.build_id.as_deref().unwrap_or("unknown build")
        )),
        row(Daemon, "protocol", "Protocol", Pass, "Compatible")
            .detail(format!("Compatible · {}", chasm_protocol::PROTOCOL)),
        match s.phase {
            Phase::Ready => row(Daemon, "recovery", "Recovery", Pass, "Ready"),
            Phase::Recovering => {
                row(Daemon, "recovery", "Recovery", Info, "In progress").reason(Reason::Recovering)
            }
            Phase::ShuttingDown => row(Daemon, "recovery", "Recovery", Info, "Shutting down"),
            Phase::Failed => row(Daemon, "recovery", "Recovery", Error, "Failed").help(
                "New work is paused.",
                "Check daemon logs for database or scan failures and restart Chasm.",
                Action::Retry,
            ),
        },
    ];
    let mut scheduler = if !s.scheduler_enabled || s.stopping {
        row(
            Daemon,
            "scheduler",
            "Scheduler",
            if s.phase == Phase::Failed {
                Error
            } else {
                Warning
            },
            "Paused",
        )
        .help(
            "New work waits for the daemon.",
            "Wait for recovery or restart to finish and retry.",
            Action::Retry,
        )
    } else if !s.blocked_sessions.is_empty() {
        row(
            Daemon,
            "scheduler",
            "Scheduler",
            Warning,
            "Blocked sessions",
        )
        .count(s.blocked_sessions.len())
        .help(
            "Affected sessions cannot start new work.",
            "Check blocked runs in chasm ctl status and retry after recovery.",
            Action::Retry,
        )
    } else {
        row(Daemon, "scheduler", "Scheduler", Pass, "Enabled")
    };
    scheduler.evidence = s.blockers;
    rows.push(scheduler);
    let live: Vec<_> = s
        .runs
        .iter()
        .filter(|r| matches!(r.state, ctl::RunState::Attached { .. }))
        .collect();
    let different = live
        .iter()
        .filter(|r| matches!((&r.build_id,&s.build_id),(Some(a),Some(b)) if a!=b))
        .count();
    let mut shims = if different > 0 {
        row(
            Daemon,
            "shims",
            "Live shims",
            Info,
            "Compatible shims on other builds",
        )
        .count(different)
    } else if live.is_empty() {
        row(Daemon, "shims", "Live shims", Info, "None attached")
    } else if s.build_id.is_none() || live.iter().any(|r| r.build_id.is_none()) {
        row(Daemon, "shims", "Live shims", Info, "Build data incomplete")
    } else {
        row(Daemon, "shims", "Live shims", Pass, "Matching builds").count(live.len())
    };
    shims.evidence = live.iter().filter_map(|r| r.build_id.clone()).collect();
    rows.push(shims);
    rows
}

fn unavailable(section: Section, id: &'static str, label: &'static str, e: io::Error) -> Finding {
    let (r, v) = failure(&e);
    row(section, id, label, Skipped, v)
        .reason(r)
        .evidence(e)
        .help(
            "The daemon could not supply this check.",
            "Reconnect to the daemon and retry.",
            Action::Retry,
        )
}

fn snapshot(paths: &ChannelPaths, topic: chasm_protocol::Topic) -> io::Result<TopicSnapshot> {
    Session::connect_with_timeout(paths, BUDGET)?.snapshot(topic, BUDGET)
}

pub fn config(paths: &ChannelPaths) -> Vec<Finding> {
    let snapshot = snapshot(paths, chasm_protocol::Topic::Workspace {});
    let Ok(TopicSnapshot::Workspace {
        config: Some(config),
        ..
    }) = snapshot
    else {
        return vec![unavailable(
            Configuration,
            "daemon_config",
            "Daemon config",
            snapshot
                .err()
                .unwrap_or_else(|| io::Error::other("No workspace config")),
        )];
    };
    let mut rows = vec![config_location(
        chasm_config::path_from_process().as_deref(),
        &config.path,
    )];
    if !config.diagnostics.is_empty() {
        let severity = if config
            .diagnostics
            .iter()
            .any(|d| d.severity == chasm_config::Severity::Error)
        {
            Error
        } else {
            Warning
        };
        rows.push(
            row(
                Configuration,
                "daemon_validation",
                "Daemon validation",
                severity,
                "Diagnostics at last read",
            )
            .count(config.diagnostics.len())
            .reason(Reason::Invalid)
            .help(
                "The daemon may retain previous settings or use defaults.",
                "Review the daemon's config in Chasm.",
                Action::OpenConfig,
            ),
        );
    }
    rows
}

fn config_location(caller: Option<&std::path::Path>, daemon: &str) -> Finding {
    let daemon = std::path::Path::new(daemon);
    let location = |severity, value| {
        row(
            Configuration,
            "daemon_config",
            "Daemon config",
            severity,
            value,
        )
    };
    let Some(caller) = caller.filter(|p| {
        p.is_absolute() && daemon.is_absolute() && !daemon.to_string_lossy().contains('\u{fffd}')
    }) else {
        return location(Skipped, "Cannot compare paths").reason(Reason::Unavailable);
    };
    if caller == daemon {
        location(Pass, "Same path as caller")
    } else {
        location(Warning, "Different path from caller").help(
            "Caller validation may describe a different file.",
            "Compare CHASM_CONFIG and home directories in both environments.",
            Action::Recheck,
        )
    }
}

pub fn profiles(paths: &ChannelPaths) -> Vec<Finding> {
    vec![match request(paths, Request::Profiles) {
        Ok(Response::Profiles(p)) if p.unknown.is_empty() => {
            row(Configuration, "profiles", "Unknown profiles", Pass, "None")
        }
        Ok(Response::Profiles(p)) => row(
            Configuration,
            "profiles",
            "Unknown profiles",
            Warning,
            "References to undefined profiles",
        )
        .count(p.unknown.ids.len())
        .evidence(p.unknown.ids.join(", "))
        .help(
            "Affected projects and sessions cannot open.",
            "Restore the missing profiles in config.yaml or move their data to a defined profile.",
            Action::OpenConfig,
        ),
        Ok(Response::Error(message)) => row(
            Configuration,
            "profiles",
            "Unknown profiles",
            Warning,
            "Profile query failed",
        )
        .reason(Reason::Unavailable)
        .evidence(message)
        .help(
            "References to missing profiles could not be checked.",
            "Review daemon logs for database errors and retry.",
            Action::Retry,
        ),
        other => unavailable(
            Configuration,
            "profiles",
            "Unknown profiles",
            other
                .err()
                .unwrap_or_else(|| io::Error::other("No profile report")),
        ),
    }]
}

pub fn index(paths: &ChannelPaths) -> Vec<Finding> {
    match snapshot(paths, chasm_protocol::Topic::Index {}) {
        Ok(TopicSnapshot::Index { rows }) => {
            for r in rows {
                if let Row::Daemon(d) = r {
                    if d.profiles.is_empty() {
                        return harnesses(None, 1, d.harnesses);
                    }
                    return d
                        .profiles
                        .into_iter()
                        .enumerate()
                        .flat_map(|(i, p)| harnesses(Some((&p.id, &p.label)), i + 1, p.harnesses))
                        .collect();
                }
            }
        }
        Ok(TopicSnapshot::Building {}) => {
            return vec![
                row(
                    Harnesses,
                    "index",
                    "Harness availability",
                    Skipped,
                    "Index still building",
                )
                .reason(Reason::Recovering),
            ];
        }
        Err(e) => return vec![unavailable(Harnesses, "index", "Harness availability", e)],
        _ => {}
    }
    vec![unavailable(
        Harnesses,
        "index",
        "Harness availability",
        io::Error::other("No daemon row"),
    )]
}

fn harnesses(profile: Option<(&str, &str)>, number: usize, items: Vec<HarnessRow>) -> Vec<Finding> {
    let (id, label) = profile.unwrap_or(("", "Default"));
    let ready = items.iter().filter(|h| h.availability.ready()).count();
    let mut rows = vec![];
    if ready == 0 {
        rows.push(if items.is_empty() {
            row(
                Harnesses,
                "availability",
                "Harnesses",
                Skipped,
                "No availability data",
            )
            .reason(Reason::Unavailable)
        } else {
            row(
                Harnesses,
                "availability",
                "Harnesses",
                Warning,
                "None ready",
            )
            .help(
                "This profile cannot start agents.",
                "Check the profile, its environment and enabled harness commands.",
                Action::OpenConfig,
            )
        });
    }
    for h in items {
        let name = h.harness.display_name();
        let key = h.harness.as_str();
        rows.push(match h.availability {
            Availability::Ready {} => row(Harnesses, key, name, Pass, "Ready according to daemon"),
            Availability::Missing { path } if path.is_empty() => row(
                Harnesses,
                key,
                name,
                Info,
                "Start check failed · cause unknown",
            )
            .reason(Reason::Unavailable)
            .help(
                "This profile cannot start this harness.",
                "Check profile settings, the launch environment and any command override.",
                Action::OpenConfig,
            ),
            Availability::Missing { path } => {
                row(Harnesses, key, name, Info, "Optional command missing")
                    .reason(Reason::Missing)
                    .evidence(path)
                    .help(
                        "This harness cannot start.",
                        "Install its command on the daemon PATH if needed.",
                        Action::Recheck,
                    )
            }
            Availability::SignedOut {} => row(Harnesses, key, name, Info, "Not signed in")
                .reason(Reason::Unavailable)
                .evidence(h.sign_in)
                .help(
                    "This harness's own status command says no account is signed in.",
                    "Sign in from a session's composer with /login, or run the command shown \
                         in a terminal, then recheck.",
                    Action::Recheck,
                ),
            Availability::Unavailable { reason } => {
                row(Harnesses, key, name, Info, "Unavailable in profile")
                    .reason(Reason::Unavailable)
                    .evidence(reason)
                    .help(
                        "This profile cannot start this harness.",
                        "Check profile settings and configuration directories if needed.",
                        Action::OpenConfig,
                    )
            }
        });
    }
    for f in &mut rows {
        f.id = format!("harness:{id}:{}", f.check);
        f.label = format!("{label} · {}", f.label);
        f.safe.profile = Some(number);
    }
    rows
}

#[test]
fn missing_without_search_path_does_not_diagnose_path() {
    let rows = harnesses(
        None,
        1,
        vec![HarnessRow {
            harness: chasm_protocol::Harness::Codex,
            availability: Availability::Missing {
                path: String::new(),
            },
            sign_in: String::new(),
        }],
    );
    assert_eq!(rows[1].reason, Some(Reason::Unavailable));
    assert!(rows[1].remedy.unwrap().contains("override"));
    assert!(rows.iter().all(|r| !r.remedy.unwrap().contains("PATH")));
}
