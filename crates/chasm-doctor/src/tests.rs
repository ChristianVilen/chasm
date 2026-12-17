use super::*;
use chasm_client::ctl::*;
use chasm_core::channel::Channel;
use chasm_protocol::{
    Availability, ClientMsg, DaemonPhase, DaemonRow, Harness, HarnessRow, ProfileRow, Row,
    ServerMsg, TopicSnapshot, wire,
};
use std::{fs, os::unix::net::UnixListener, process::Command};

#[test]
fn isolated_run() {
    if std::env::var_os("DOCTOR_CHILD").is_some() {
        fixture();
        return;
    }
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    fs::write(dir.path().join("fixture-marker"), "").unwrap();
    for channel in ["private-channel", "private-invalid!"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::isolated_run", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("PATH", dir.path())
            .env("CHASMD_BIN", "fdfind")
            .env("CHASM_CHANNEL", channel)
            .env("DOCTOR_CHILD", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("fixture completed"));
    }
}

fn fixture() {
    let home = chasm_core::os::home_dir().unwrap();
    assert!(home.starts_with("/tmp") && home.join("fixture-marker").is_file());
    if Channel::current().is_err() {
        let r = run(None, &Cancellation::default(), |_| {});
        assert!(
            r.findings
                .iter()
                .any(|f| f.check == "channel" && f.severity == Error)
        );
        assert!(r.findings.iter().any(|f| f.check == "git"));
        private(&r);
        println!("fixture completed");
        return;
    }
    let mut paths = ChannelPaths::current().unwrap();
    paths.runtime_dir = home.clone();
    let config = chasm_config::path_from_process().unwrap();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(config, "private-key: private-secret\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::write(home.join("fdfind"), "").unwrap();
    fs::set_permissions(home.join("fdfind"), fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = Cancellation::default();
    let partial = run(Some(paths.clone()), &cancel, |r| {
        assert_eq!(r.completed, 1);
        private(r);
        cancel.cancel()
    });
    assert_eq!(partial.state, State::Cancelled);
    assert_eq!(partial.safe().severity, None);
    assert!(partial.completed < partial.total);
    let mut updates = vec![];
    let expired = run_for(
        Some(paths.clone()),
        &Cancellation::default(),
        |r| updates.push(r.completed),
        "Caller version",
        Duration::ZERO,
        None,
    );
    assert_eq!(updates, [COUNT]);
    assert_eq!(
        expired
            .findings
            .iter()
            .filter(|f| f.reason == Some(Reason::TimedOut))
            .count(),
        COUNT
    );
    assert_eq!(expired.findings[0].check, "build");
    let offline = run(Some(paths.clone()), &Cancellation::default(), |_| {});
    assert!(
        offline
            .findings
            .iter()
            .any(|f| f.check == "status" && f.reason == Some(Reason::Missing))
    );
    assert!(!paths.data_dir.exists());
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(paths.data_dir.join("app-banners-enabled"), "").unwrap();
    assert_eq!(local::notifications(&paths)[0].severity, Pass);
    assert!(
        offline
            .findings
            .iter()
            .any(|f| f.check == "fd" && f.severity == Pass)
    );
    assert!(
        offline
            .findings
            .iter()
            .any(|f| f.line == Some(1) && f.action == Some(Action::OpenConfig))
    );
    private(&offline);
    let config = chasm_config::path_from_process().unwrap();
    fs::write(&config, "a: [").unwrap();
    let errors = local::config(&paths)
        .iter()
        .filter(|r| r.severity == Error)
        .count();
    let bin = offline
        .findings
        .iter()
        .find(|f| f.check == "chasmd")
        .unwrap()
        .severity;
    fs::File::create(&config)
        .unwrap()
        .set_len(1024 * 1024 + 1)
        .unwrap();
    let large = local::config(&paths);
    assert_eq!(large[0].severity, Error);
    assert!(large[0].value.contains("limit"));
    let mut aliases = String::from("a: &a0 [1]\n");
    for i in 1..20 {
        let prev = i - 1;
        aliases.push_str(&format!("b{i}: &a{i} [*a{prev}, *a{prev}]\n"));
    }
    for text in [aliases, format!("{}{}", "[".repeat(60), "]".repeat(60))] {
        fs::write(&config, text).unwrap();
        assert_eq!(local::config(&paths)[0].reason, Some(Reason::Unavailable));
    }
    fs::remove_file(&config).unwrap();
    assert!(
        Command::new("/usr/bin/mkfifo")
            .arg(&config)
            .status()
            .unwrap()
            .success()
    );
    let fifo = run(Some(paths.clone()), &Cancellation::default(), |_| {});
    let reason = fifo
        .findings
        .iter()
        .find(|f| f.check == "config")
        .unwrap()
        .reason;
    assert_eq!((errors, bin, reason), (1, Pass, Some(Reason::Invalid)));
    fs::remove_file(config).unwrap();
    let socket = paths.socket_path(chasm_core::daemon::SOCKET).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..4 {
            let (mut peer, _) = listener.accept().unwrap();
            assert!(matches!(
                wire::read::<ClientMsg>(&mut peer).unwrap(),
                Some(ClientMsg::Hello { .. })
            ));
            let msg = match wire::read::<ClientMsg>(&mut peer).unwrap().unwrap() {
                ClientMsg::Ctl { req, request } => ServerMsg::CtlResult {
                    req,
                    response: Box::new(match *request {
                        Request::Status => Response::Status(status()),
                        Request::Profiles => Response::Profiles(ProfileReport {
                            profiles: vec![],
                            projects: vec![],
                            places: vec![],
                            unknown: UnknownProfiles {
                                sessions: 1,
                                ids: vec!["private-old".into()],
                                ..Default::default()
                            },
                        }),
                        _ => panic!(),
                    }),
                },
                ClientMsg::Subscribe {
                    sub,
                    topic: chasm_protocol::Topic::Workspace {},
                } => ServerMsg::Snapshot {
                    sub,
                    seq: 1,
                    body: TopicSnapshot::Workspace {
                        config: Some(Box::new(
                            serde_json::from_value(serde_json::json!({
                                "path": "/private-daemon/config.yaml", "text_size": 14,
                                "terminal_font": chasm_config::TerminalFont::default(),
                                "interaction": chasm_protocol::Interaction::default(),
                                "notification_sounds": chasm_config::NotificationSounds::default()
                            }))
                            .unwrap(),
                        )),
                        ui_state: None,
                        display: None,
                        profile: None,
                        sidebar_projects: vec![],
                        rows: vec![],
                    },
                },
                ClientMsg::Subscribe { sub, .. } => ServerMsg::Snapshot {
                    sub,
                    seq: 1,
                    body: TopicSnapshot::Index {
                        rows: vec![Row::Daemon(DaemonRow {
                            phase: DaemonPhase::Ready {},
                            harnesses: vec![],
                            usage: vec![],
                            plugin_problem: None,
                            profiles: vec![ProfileRow {
                                id: "private-id".into(),
                                label: "private-label".into(),
                                color: String::new(),
                                roots: vec![],
                                default: true,
                                harnesses: vec![HarnessRow {
                                    harness: Harness::Codex,
                                    availability: Availability::Unavailable {
                                        reason: "private-error".into(),
                                    },
                                }],
                            }],
                        })],
                    },
                },
                _ => panic!(),
            };
            wire::write(&mut peer, &msg).unwrap();
        }
    });
    let r = run(Some(paths.clone()), &Cancellation::default(), private);
    assert_eq!(r.state, State::Complete);
    assert!(
        r.findings
            .iter()
            .any(|f| f.check == "shims" && f.severity == Info && f.count == Some(1)),
        "{r:?}"
    );
    server.join().unwrap();
    assert!(r.findings.iter().any(|f| f.check == "daemon_config"
        && f.config_source == Some(ConfigSource::Daemon)
        && f.severity == Warning));
    assert!(
        r.findings
            .iter()
            .any(|f| f.check == "validation" && f.config_source == Some(ConfigSource::Caller))
    );
    assert_eq!(r.section_severity(Harnesses), Some(Warning));
    assert!(
        r.findings
            .iter()
            .any(|f| f.check == "profiles" && f.count == Some(1))
    );
    assert!(
        r.findings
            .iter()
            .any(|f| f.id.contains("private-id") && f.label.contains("private-label"))
    );
    private(&r);
    assert_eq!(daemon::status(&paths)[0].reason, Some(Reason::Refused));
    println!("fixture completed");
}
fn private(r: &Report) {
    let safe = r.safe();
    assert_eq!(safe.findings.len(), r.findings.len());
    for s in [r.text(), serde_json::to_string(&safe).unwrap()] {
        for token in ["private-", "/tmp/", "12345678"] {
            assert!(!s.contains(token), "{s}")
        }
    }
}

fn status() -> Status {
    Status {
        pid: 12345678,
        channel: "private-channel".into(),
        epoch: 1,
        phase: Phase::Ready,
        scheduler_enabled: true,
        build_id: Some("private-build".into()),
        blockers: vec!["private-error".into()],
        blocked_sessions: vec![],
        stopping: false,
        keeping_awake: false,
        runs: vec![RunStatus {
            session_id: "private-session".into(),
            run_id: "private-run".into(),
            state: RunState::Attached { child_pid: 2 },
            signaled: vec![],
            detail: String::new(),
            kind: None,
            build_id: Some("private-older".into()),
            child_start_us: None,
            title: None,
            cwd: None,
            fg: None,
            spool_broken_at: None,
            retrying: false,
        }],
        outbox: Default::default(),
    }
}
#[test]
fn handshake_refusal_and_stalled_peer() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let mut paths = ChannelPaths::new(Channel::parse("doctor-fixture").unwrap(), home.path(), 0);
    paths.runtime_dir = home.path().into();
    let socket = paths.socket_path(chasm_core::daemon::SOCKET).unwrap();
    let listener = UnixListener::bind(socket).unwrap();
    let server = std::thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        wire::read::<ClientMsg>(&mut peer).unwrap().unwrap();
        let Some(ClientMsg::Ctl { req, .. }) = wire::read::<ClientMsg>(&mut peer).unwrap() else {
            panic!()
        };
        wire::write(
            &mut peer,
            &ServerMsg::CtlResult {
                req,
                response: Box::new(Response::Error("private-query".into())),
            },
        )
        .unwrap();
        for refused in [true, false] {
            let (mut peer, _) = listener.accept().unwrap();
            for _ in 0..2 {
                wire::read::<ClientMsg>(&mut peer).unwrap().unwrap();
            }
            if refused {
                wire::write(
                    &mut peer,
                    &ServerMsg::Refused {
                        reason: chasm_protocol::Refusal::Protocol {
                            min: 0,
                            max: 0,
                            build_id: "private-build".into(),
                            build_seq: 0,
                        },
                    },
                )
                .unwrap();
            } else {
                for _ in 0..20 {
                    if wire::write(&mut peer, &ServerMsg::DaemonReady {}).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    });
    assert_eq!(daemon::profiles(&paths)[0].evidence, ["private-query"]);
    let rows = daemon::status(&paths);
    assert_eq!(rows[0].reason, Some(Reason::Incompatible));
    let e = Session::connect(&paths)
        .unwrap()
        .request_with_timeout(&Request::Status, Duration::from_millis(60))
        .unwrap_err();
    assert!(
        matches!(
            e.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ),
        "{e:?}"
    );
    server.join().unwrap();
}
#[test]
fn failed_recovery_and_blocked_sessions() {
    let mut s = status();
    s.phase = Phase::Failed;
    s.scheduler_enabled = false;
    let rows = daemon::status_rows(s);
    assert!(
        rows.iter()
            .any(|r| r.check == "recovery" && r.severity == Error)
    );
    let mut s = status();
    s.blocked_sessions.push("private-session".into());
    let rows = daemon::status_rows(s);
    assert!(
        rows.iter()
            .any(|r| r.check == "scheduler" && r.severity == Warning && r.count == Some(1))
    );
}

#[test]
fn saturated_probe_does_not_block_independent_checks() {
    let (tx, rx) = mpsc::channel();
    let token = Cancellation::default();
    let mut release = Vec::new();
    for _ in 0..4 {
        let (send, recv) = mpsc::channel::<()>();
        release.push(send);
        start(&tx, 0, &token, move || {
            let _ = recv.recv();
            (vec![], None)
        });
    }
    start(&tx, 0, &token, || (vec![], None));
    assert!(rx.try_recv().unwrap().1.is_none());
    start(&tx, 1, &token, || (vec![], None));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().0, 1);
    drop(release);
    for _ in 0..4 {
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn app_presence_is_independent_of_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("Private.app/Contents/MacOS");
    fs::create_dir_all(&bin).unwrap();
    let caller = bin.join("chasm");
    let missing = local::app_installation(Some(&caller));
    assert_eq!(missing[0].severity, Warning);
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bin.join("chasm-app")).unwrap();
    fs::write(bin.join("../Info.plist"), "").unwrap();
    let found = local::app_installation(Some(&caller));
    assert_eq!(found[0].severity, Pass);
    if cfg!(target_os = "macos") {
        assert_eq!((missing[1].severity, found[1].severity), (Warning, Pass));
    }
}

#[test]
fn optional_timeout_and_worker_failure_are_distinct() {
    let gh = (Tools, "gh", "gh");
    assert_eq!(unfinished(gh, true)[0].severity, Warning);
    assert_eq!(unfinished(gh, true)[0].reason, Some(Reason::TimedOut));
    assert_eq!(unfinished(gh, false)[0].reason, Some(Reason::WorkerFailed));
    assert_eq!(unfinished((Tools, "git", "git"), true)[0].severity, Error);
}
