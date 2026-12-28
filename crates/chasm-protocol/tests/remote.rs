use chasm_model::InstanceId;
use chasm_protocol::ctl::{Phase, Status};
use chasm_protocol::{ClientKind, ClientMsg, DaemonPhase, PROTOCOL, Refusal, ServerMsg};
use serde::Deserialize;

fn instance() -> InstanceId {
    "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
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
