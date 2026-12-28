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
    assert!(offline.findings.iter().any(|f| f.check == "fd"
        && f.severity == Pass
        && f.safe.value == "Found on this process PATH"));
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
                            disk_full: false,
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
                                    sign_in: String::new(),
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
        store_id: String::new(),
        instance: None,
        protocol: 0,
        build_seq: 0,
        phase: Phase::Ready,
        scheduler_enabled: true,
        build_id: Some("private-build".into()),
        blockers: vec!["private-error".into()],
        blocked_sessions: vec![],
        stopping: false,
        keeping_awake: false,
        path: None,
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
fn tools_are_searched_on_the_daemon_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for name in ["chasm", "gh", "fdfind"] {
        fs::write(dir.path().join(name), "").unwrap();
        fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let mut paths = ChannelPaths::new(Channel::parse("doctor-path").unwrap(), home.path(), 0);
    paths.runtime_dir = home.path().into();
    let listener =
        UnixListener::bind(paths.socket_path(chasm_core::daemon::SOCKET).unwrap()).unwrap();
    let reported = format!("/nonexistent:{}", dir.path().display());
    let server = std::thread::spawn({
        let reported = reported.clone();
        move || {
            let (mut peer, _) = listener.accept().unwrap();
            wire::read::<ClientMsg>(&mut peer).unwrap().unwrap();
            let Some(ClientMsg::Ctl { req, .. }) = wire::read::<ClientMsg>(&mut peer).unwrap()
            else {
                panic!()
            };
            let mut s = status();
            s.path = Some(reported);
            let response = Box::new(Response::Status(s));
            wire::write(&mut peer, &ServerMsg::CtlResult { req, response }).unwrap();
        }
    });
    let (rows, path) = daemon::checked_status(&paths);
    server.join().unwrap();
    assert_eq!(rows[0].check, "status");
    assert_eq!(path.as_deref(), Some(reported.as_str()));
    let search = local::Search::daemon(path);
    let cli = &local::cli(&search)[0];
    assert_eq!(
        (cli.severity, cli.safe.value),
        (Pass, "Found on the daemon PATH")
    );
    let tools = local::TOOLS
        .iter()
        .enumerate()
        .map(|(n, &(name, ..))| (name, local::tool(n, &search).remove(0)))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(tools["gh"].safe.value, "Found on the daemon PATH");
    assert!(tools["fd"].value.ends_with("fdfind"));
    assert_eq!(
        (tools["fzf"].severity, tools["fzf"].safe.value),
        (Warning, "Missing from the daemon PATH")
    );
    assert!(!tools["fzf"].evidence[0].contains("process"));
}
