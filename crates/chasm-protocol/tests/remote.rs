use chasm_model::{ActionId, Harness, InstanceId, SessionId};
use chasm_protocol::ctl::{Phase, Status};
use chasm_protocol::{
    Action, CheckoutValidation, ClientKind, ClientMsg, Created, DaemonPhase, DirectoryEntry,
    FetchBody, FetchError, FetchReq, FileFact, HostInfo, LaunchAgent, LaunchRequestId,
    LaunchStatus, LaunchTarget, PROTOCOL, ProjectId, ProjectKind, Refusal, Rejection,
    RemoteActivity, RemoteActivityKind, RemoteLaunch, ServerMsg, WorktreeRef,
};
use serde::Deserialize;

fn instance() -> InstanceId {
    "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
}

fn action_id(ch: char) -> ActionId {
    format!("01ARZ3NDEKTSV4RRFFQ69G5FA{ch}").parse().unwrap()
}

fn session_id(ch: char) -> SessionId {
    format!("01ARZ3NDEKTSV4RRFFQ69G5FB{ch}").parse().unwrap()
}

#[test]
fn stable_handshake_messages_keep_wire_shape() {
    let hello = r#"{
        "Hello": {
            "protocol_min": 125,
            "protocol_max": 126,
            "channel": "stable",
            "client": "App",
            "build_id": "abc",
            "build_seq": 42
        }
    }"#;
    let decoded: ClientMsg = serde_json::from_str(hello).unwrap();
    assert_eq!(
        decoded,
        ClientMsg::Hello {
            protocol_min: 125,
            protocol_max: 126,
            channel: "stable".into(),
            client: ClientKind::App,
            build_id: "abc".into(),
            build_seq: 42,
        }
    );
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::from_str::<serde_json::Value>(hello).unwrap()
    );

    let refused = r#"{
        "Refused": {
            "reason": {
                "Protocol": {
                    "min": 125,
                    "max": 125,
                    "build_id": "old",
                    "build_seq": 10
                }
            }
        }
    }"#;
    let decoded: ServerMsg = serde_json::from_str(refused).unwrap();
    assert_eq!(
        decoded,
        ServerMsg::Refused {
            reason: Refusal::Protocol {
                min: 125,
                max: 125,
                build_id: "old".into(),
                build_seq: 10,
            },
        }
    );
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::from_str::<serde_json::Value>(refused).unwrap()
    );

    let upgrade = r#"{"ShutdownForUpgrade":{"build_seq":99}}"#;
    let decoded: ClientMsg = serde_json::from_str(upgrade).unwrap();
    assert_eq!(decoded, ClientMsg::ShutdownForUpgrade { build_seq: 99 });
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::from_str::<serde_json::Value>(upgrade).unwrap()
    );
}

#[test]
fn welcome_and_status_skew_in_both_directions() {
    // Newer client decodes older daemon Welcome lacking store_id.
    let old_welcome = r#"{
        "Welcome": {
            "protocol": 125,
            "instance": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "build_id": "old",
            "build_seq": 10,
            "projection_epoch": 7,
            "phase": {"Ready": {}}
        }
    }"#;
    let decoded: ServerMsg = serde_json::from_str(old_welcome).unwrap();
    assert_eq!(
        decoded,
        ServerMsg::Welcome {
            protocol: 125,
            instance: instance(),
            build_id: "old".into(),
            build_seq: 10,
            projection_epoch: 7,
            phase: DaemonPhase::Ready {},
            store_id: String::new(),
        }
    );

    // Older client structural decoder ignores new store_id on Welcome.
    #[derive(Deserialize)]
    #[allow(dead_code)]
    enum OldServerMsg {
        Welcome {
            protocol: u16,
            instance: InstanceId,
            build_id: String,
            build_seq: u64,
            projection_epoch: u64,
            phase: DaemonPhase,
        },
    }
    let new_welcome = ServerMsg::Welcome {
        protocol: PROTOCOL,
        instance: instance(),
        build_id: "new".into(),
        build_seq: 11,
        projection_epoch: 7,
        phase: DaemonPhase::Ready {},
        store_id: "0123456789abcdef0123456789abcdef".into(),
    };
    let json = serde_json::to_string(&new_welcome).unwrap();
    let OldServerMsg::Welcome {
        protocol,
        build_seq,
        ..
    } = serde_json::from_str(&json).unwrap();
    assert_eq!(protocol, PROTOCOL);
    assert_eq!(build_seq, 11);

    // Older Status payload lacking identity fields defaults cleanly.
    let old_status = r#"{
        "pid": 123,
        "channel": "stable",
        "epoch": 4,
        "phase": "Ready",
        "scheduler_enabled": true,
        "runs": [],
        "outbox": {"pending":0,"awaiting_ack":0,"written":0,"uncertain":0,"failed":0,"unsent":0}
    }"#;
    let status: Status = serde_json::from_str(old_status).unwrap();
    assert_eq!(status.store_id, "");
    assert_eq!(status.instance, None);
    assert_eq!(status.protocol, 0);
    assert_eq!(status.build_seq, 0);
    assert_eq!(status.phase, Phase::Ready);

    // Older Status decoder ignores new identity fields on a populated new Status.
    #[derive(Deserialize)]
    struct OldStatus {
        pid: u32,
        channel: String,
        epoch: u64,
        phase: Phase,
        scheduler_enabled: bool,
    }
    let new_status = Status {
        pid: 456,
        channel: "stable".into(),
        epoch: 5,
        store_id: "0123456789abcdef0123456789abcdef".into(),
        instance: Some(instance()),
        protocol: PROTOCOL,
        build_seq: 12,
        phase: Phase::Ready,
        scheduler_enabled: true,
        build_id: Some("new".into()),
        blockers: Vec::new(),
        blocked_sessions: Vec::new(),
        stopping: false,
        keeping_awake: false,
        path: None,
        runs: Vec::new(),
        outbox: Default::default(),
    };
    let old: OldStatus =
        serde_json::from_str(&serde_json::to_string(&new_status).unwrap()).unwrap();
    assert_eq!(old.pid, 456);
    assert_eq!(old.channel, "stable");
    assert_eq!(old.epoch, 5);
    assert_eq!(old.phase, Phase::Ready);
    assert!(old.scheduler_enabled);
}

#[test]
fn remote_types_round_trip_and_unknown_variants_fail() {
    let req_id = LaunchRequestId(action_id('1'));
    let wt = WorktreeRef {
        project: ProjectId("p1".into()),
        path: "/srv/repo".into(),
    };

    let host_info = FetchBody::HostInfo {
        info: Box::new(HostInfo {
            store_id: "deadbeef".into(),
            channel: "stable".into(),
            instance: instance(),
            protocol: PROTOCOL,
            build_id: "b1".into(),
            build_seq: 42,
            hostname: Some("build".into()),
            platform: Some("linux-x86_64".into()),
            home: Some("/home/dev".into()),
            phase: DaemonPhase::Ready {},
            scheduler_enabled: true,
            remote_launch: false,
            remote_browse: false,
            remote_transfer: false,
        }),
    };
    assert_eq!(
        serde_json::from_str::<FetchBody>(&serde_json::to_string(&host_info).unwrap()).unwrap(),
        host_info
    );

    let actions = [
        Action::LaunchRemote {
            launch: Box::new(RemoteLaunch {
                request_id: req_id,
                store_id: "deadbeef".into(),
                channel: "stable".into(),
                digest: Some("abcd".into()),
                project: ProjectId("p1".into()),
                target: LaunchTarget::NewWorktree {
                    start: Some("main".into()),
                    base: Some("main".into()),
                    name: Some("csv-fix".into()),
                },
                agent: LaunchAgent {
                    harness: Harness::Claude,
                    profile: Some("work".into()),
                    model: Some("opus".into()),
                    effort: Some("high".into()),
                    mode: None,
                    approvals: None,
                    tier: None,
                    confirm_tier: false,
                },
                prompt: "fix csv".into(),
                attachments: Vec::new(),
                snapshot: None,
                trust_setup: false,
            }),
        },
        Action::CancelLaunch {
            store_id: "deadbeef".into(),
            channel: "stable".into(),
            request_id: req_id,
        },
    ];
    for action in actions {
        assert_eq!(
            serde_json::from_str::<Action>(&serde_json::to_string(&action).unwrap()).unwrap(),
            action
        );
    }

    let statuses = [
        LaunchStatus::Missing {},
        LaunchStatus::Preparing {
            worktree: Some(wt.clone()),
            branch: Some("csv-fix".into()),
        },
        LaunchStatus::SettingUp {
            worktree: Some(wt.clone()),
            branch: Some("csv-fix".into()),
            step: Some("post_create".into()),
        },
        LaunchStatus::Accepted {
            session: session_id('1'),
            prompt: action_id('2'),
            worktree: wt.clone(),
            branch: Some("csv-fix".into()),
        },
        LaunchStatus::Refused {
            reason: "signed out".into(),
            left: None,
        },
        LaunchStatus::Canceled { left: None },
    ];
    for status in statuses {
        let created = Created::Launch {
            request_id: req_id,
            status: Box::new(status.clone()),
        };
        assert_eq!(
            serde_json::from_str::<Created>(&serde_json::to_string(&created).unwrap()).unwrap(),
            created
        );
        let body = FetchBody::LaunchStatus {
            request_id: req_id,
            status,
        };
        assert_eq!(
            serde_json::from_str::<FetchBody>(&serde_json::to_string(&body).unwrap()).unwrap(),
            body
        );
    }

    assert_eq!(
        serde_json::from_str::<Rejection>(
            &serde_json::to_string(&Rejection::WrongStore {}).unwrap()
        )
        .unwrap(),
        Rejection::WrongStore {}
    );

    let reqs = [
        FetchReq::HostInfo {},
        FetchReq::LaunchStatus { request_id: req_id },
        FetchReq::ActivitySince {
            after_seq: 10,
            limit: 50,
        },
        FetchReq::BrowseDirectory {
            path: "/srv".into(),
            after: Some("alpha".into()),
            limit: 100,
        },
        FetchReq::ValidateCheckout {
            path: "/srv/repo".into(),
        },
        FetchReq::ProjectFolders {},
        FetchReq::FileFacts {
            paths: vec!["/srv/repo/a.md".into(), "~/repo/b.md".into()],
        },
        FetchReq::NamedCommits {
            worktree: chasm_protocol::WorktreeRef {
                project: ProjectId("p1".into()),
                path: "/srv/repo".into(),
            },
            hashes: vec!["1a2b3c4".into()],
        },
    ];
    for req in reqs {
        assert_eq!(
            serde_json::from_str::<FetchReq>(&serde_json::to_string(&req).unwrap()).unwrap(),
            req
        );
    }

    let activity = FetchBody::ActivitySince {
        rows: vec![RemoteActivity {
            seq: 11,
            kind: RemoteActivityKind::WorkerMerged {},
            session: session_id('2'),
            parent: Some(session_id('1')),
            worktree: Some("/srv/wt".into()),
            project: Some(ProjectId("p1".into())),
            summary: Some("merged quoted-fields".into()),
            at_ms: 123456,
        }],
        seq: 11,
        truncated: false,
    };
    assert_eq!(
        serde_json::from_str::<FetchBody>(&serde_json::to_string(&activity).unwrap()).unwrap(),
        activity
    );

    let browse = FetchBody::BrowseDirectory {
        path: "/srv".into(),
        parent: Some("/".into()),
        entries: vec![DirectoryEntry {
            name: "repo".into(),
            path: "/srv/repo".into(),
        }],
        next: None,
    };
    assert_eq!(
        serde_json::from_str::<FetchBody>(&serde_json::to_string(&browse).unwrap()).unwrap(),
        browse
    );

    let validations = [
        CheckoutValidation::Valid {
            path: "/srv/repo".into(),
            kind: ProjectKind::Git,
            project: Some(ProjectId("p1".into())),
            profile: Some("default".into()),
            main: Some("/srv/repo".into()),
            branch: Some("main".into()),
            head: Some("abcdef".into()),
        },
        CheckoutValidation::Missing {},
        CheckoutValidation::NotDirectory {},
        CheckoutValidation::Unreadable {
            message: "permission denied".into(),
        },
        CheckoutValidation::Invalid {
            message: "bare repo".into(),
        },
    ];
    for result in validations {
        let body = FetchBody::ValidateCheckout { result };
        assert_eq!(
            serde_json::from_str::<FetchBody>(&serde_json::to_string(&body).unwrap()).unwrap(),
            body
        );
    }

    for body in [
        FetchBody::ProjectFolders {
            folders: vec!["/srv/repo".into()],
        },
        FetchBody::FileFacts {
            facts: vec![
                FileFact::Missing {},
                FileFact::Outside {},
                FileFact::File {
                    bytes: 5,
                    modified_ms: 7,
                },
                FileFact::Folder {},
                FileFact::Other {},
            ],
        },
        FetchBody::NamedCommits {
            commits: vec![None],
        },
    ] {
        assert_eq!(
            serde_json::from_str::<FetchBody>(&serde_json::to_string(&body).unwrap()).unwrap(),
            body
        );
    }

    for err in [
        FetchError::Unsupported {},
        FetchError::InvalidInput {
            message: "bad cursor".into(),
        },
    ] {
        assert_eq!(
            serde_json::from_str::<FetchError>(&serde_json::to_string(&err).unwrap()).unwrap(),
            err
        );
    }

    assert!(serde_json::from_str::<FetchReq>(r#"{"UnknownFutureVariant":{}}"#).is_err());
    assert!(serde_json::from_str::<Action>(r#"{"UnknownFutureVariant":{}}"#).is_err());
}
