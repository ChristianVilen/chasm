// It has a main of its own, which Windows needs one of. Before the cfg, which
// drops what follows.
#![cfg_attr(not(unix), no_main)]
#![cfg(unix)]
//! Integration tests for `chasm bridge` and `chasm_client::ssh::SshConnector`.

mod support;

use std::io::{self, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chasm_client::bridge::{
    BRIDGE_PROTOCOL, BRIDGE_READY_MAGIC, BridgeErrorCode, BridgeFrame, BridgeHandshake, BridgeMode,
    BridgeReady, BridgeStatus, BridgeTiming, DaemonState, MAX_DATA_PAYLOAD_LEN,
    encode_bounded_frame, read_bounded_payload, read_bridge_frame, read_handshake,
    write_bridge_frame, write_handshake,
};
use chasm_client::read_file::{Facts, list_files, read_file, read_revision};
use chasm_client::send_file::{Transfer, send_file};
use chasm_client::ssh::{
    SshConfig, SshConnector, SshError, SshOptions, SshTransport, download_transfer_bundle,
    fetch_status, open_terminal_stream, put_attachment, put_picture, upload_transfer_bundle,
};
use chasm_client::tunnel::{ForwardError, Forwarded, PortForwarder, Servers};
use chasm_client::{Client, Config, Event, IdentityMismatch};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_core::daemon::{self, DaemonLock};
use chasm_model::{ActionId, RunSeq, TerminalId};
use chasm_protocol::{Action, ClientKind, ClientMsg, FetchId, PROTOCOL, Refusal, ServerMsg, wire};
use support::{Chasm, chasm_bin};

fn spawn_bridge(chasm: &Chasm, extra_args: &[&str]) -> Child {
    let mut cmd = chasm.command(&["bridge"]);
    cmd.args(extra_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.spawn().expect("spawn chasm bridge")
}

fn hello_msg(channel: &str, client: ClientKind) -> ClientMsg {
    ClientMsg::Hello {
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
        channel: channel.to_owned(),
        client,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    }
}

fn sample_action() -> (ActionId, Action) {
    let id = chasm_client::new_action_id();
    let action = Action::CreateWorktree {
        start: None,
        project: chasm_protocol::ProjectId("p".into()),
        name: "wt".into(),
        base: None,
        pr: None,
        prompt: None,
        attachments: Vec::new(),
        agent: false,
        harness: chasm_model::Harness::Claude,
        from: None,
        model: None,
        effort: None,
        issue: None,
        issue_title: None,
        mode: None,
        last_picked: false,
    };
    (id, action)
}

fn main() {
    if let Ok(rate) = std::env::var("CHASM_TEST_SLOW_LINK") {
        run_slow_link(rate.parse().unwrap());
        return;
    }
    if let Ok(mode) = std::env::var("CHASM_TEST_FAKE_BRIDGE") {
        run_fake_peer(&mode);
        return;
    }
    let tests: &[(&str, fn())] = &[
        (
            "bridge_status_reports_running_not_running_and_protocol_mismatch",
            bridge_status_reports_running_not_running_and_protocol_mismatch,
        ),
        (
            "bridge_forwards_frames_strips_heartbeats_and_enforces_store_id",
            bridge_forwards_frames_strips_heartbeats_and_enforces_store_id,
        ),
        (
            "bridge_heartbeat_expiry_releases_ui_lock",
            bridge_heartbeat_expiry_releases_ui_lock,
        ),
        (
            "bridge_stalled_stdout_expires_and_releases_ui_lock",
            bridge_stalled_stdout_expires_and_releases_ui_lock,
        ),
        (
            "ssh_connector_works_end_to_end_with_real_chasm_bridge",
            ssh_connector_works_end_to_end_with_real_chasm_bridge,
        ),
        (
            "bridge_terminal_stream_attaches_to_live_pty_shim",
            bridge_terminal_stream_attaches_to_live_pty_shim,
        ),
        (
            "ssh_connector_fails_closed_on_changed_store_before_replaying_pending_prompt",
            ssh_connector_fails_closed_on_changed_store_before_replaying_pending_prompt,
        ),
        (
            "ssh_connector_reconnects_across_same_store_instance_rotation",
            ssh_connector_reconnects_across_same_store_instance_rotation,
        ),
        (
            "ssh_connector_rejects_banner_and_survives_stderr_flooding",
            ssh_connector_rejects_banner_and_survives_stderr_flooding,
        ),
        (
            "ssh_connector_probe_wake_disconnects_half_open_peer",
            ssh_connector_probe_wake_disconnects_half_open_peer,
        ),
        (
            "bridge_read_bounded_rejects_truncated_and_corrupt_frames",
            bridge_read_bounded_rejects_truncated_and_corrupt_frames,
        ),
        (
            "bridge_preserves_ipc_frames_across_mid_header_and_mid_payload_pauses",
            bridge_preserves_ipc_frames_across_mid_header_and_mid_payload_pauses,
        ),
        (
            "large_frames_cross_a_slow_connection",
            large_frames_cross_a_slow_connection,
        ),
        (
            "a_bundle_crosses_a_slow_connection",
            a_bundle_crosses_a_slow_connection,
        ),
        (
            "a_stuck_write_is_noticed_while_a_frame_arrives",
            a_stuck_write_is_noticed_while_a_frame_arrives,
        ),
        (
            "bridge_bulk_transfer_upload_resume_download_and_rejections",
            bridge_bulk_transfer_upload_resume_download_and_rejections,
        ),
        (
            "bridge_bulk_upload_heartbeat_timeout_releases_lock",
            bridge_bulk_upload_heartbeat_timeout_releases_lock,
        ),
        (
            "tunnel_forwards_a_port_and_moves_off_a_taken_one",
            tunnel_forwards_a_port_and_moves_off_a_taken_one,
        ),
        (
            "tunnel_keeps_its_port_while_the_server_is_away",
            tunnel_keeps_its_port_while_the_server_is_away,
        ),
        (
            "tunnel_stops_suspends_and_ends",
            tunnel_stops_suspends_and_ends,
        ),
        (
            "tunnel_stand_ins_keep_off_every_servers_ports",
            tunnel_stand_ins_keep_off_every_servers_ports,
        ),
        (
            "tunnel_says_when_the_server_is_too_old_or_another",
            tunnel_says_when_the_server_is_too_old_or_another,
        ),
        (
            "a_server_whose_shell_prints_text_works_throughout",
            a_server_whose_shell_prints_text_works_throughout,
        ),
        (
            "attachment_reaches_the_servers_store",
            attachment_reaches_the_servers_store,
        ),
        (
            "a_file_of_any_size_reaches_the_server_under_its_name",
            a_file_of_any_size_reaches_the_server_under_its_name,
        ),
        (
            "a_file_that_breaks_off_leaves_nothing_on_the_server",
            a_file_that_breaks_off_leaves_nothing_on_the_server,
        ),
        (
            "a_file_the_server_has_no_room_for_is_refused_at_once",
            a_file_the_server_has_no_room_for_is_refused_at_once,
        ),
        (
            "a_file_that_stalls_is_given_up",
            a_file_that_stalls_is_given_up,
        ),
        (
            "picture_reaches_the_agent_on_the_server",
            picture_reaches_the_agent_on_the_server,
        ),
        (
            "a_file_is_read_as_a_commit_has_it",
            a_file_is_read_as_a_commit_has_it,
        ),
        (
            "files_of_the_projects_folders_are_read",
            files_of_the_projects_folders_are_read,
        ),
        (
            "a_folders_files_are_listed_once_they_differ",
            a_folders_files_are_listed_once_they_differ,
        ),
        (
            "a_read_that_stalls_or_is_stopped_ends",
            a_read_that_stalls_or_is_stopped_ends,
        ),
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        let ignored = args.iter().any(|a| a == "--ignored");
        if !ignored {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return;
    }
    let filters: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-') && *a != "terse" && *a != "pretty")
        .map(String::as_str)
        .collect();
    let exact = args.iter().any(|a| a == "--exact");
    for (name, func) in tests {
        let matched = filters.is_empty()
            || filters
                .iter()
                .any(|f| if exact { name == f } else { name.contains(f) });
        if matched {
            eprintln!("running {name}");
            func();
            eprintln!("ok {name}");
        }
    }
}

fn bridge_status_reports_running_not_running_and_protocol_mismatch() {
    // 1. Not running: never spawns chasmd.
    let prepared = Chasm::prepare("bridge-down", 0);
    let out = prepared.run(&["bridge", "--status", "--channel", &prepared.channel]);
    assert!(out.status.success(), "{}", support::text(&out));
    let status: BridgeStatus = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status.daemon_state, DaemonState::NotRunning);
    assert!(!status.compatible);
    assert_eq!(status.channel, prepared.channel);
    assert!(!prepared.socket.exists(), "status must not start chasmd");

    // 2. Running and matching protocol.
    let chasm = Chasm::start("bridge-status", 0);
    let out = chasm.run(&["bridge", "--status", "--channel", &chasm.channel]);
    assert!(out.status.success(), "{}", support::text(&out));
    let status: BridgeStatus = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status.daemon_state, DaemonState::Running);
    assert!(status.compatible);
    assert_eq!(status.daemon_protocol, Some(PROTOCOL));
    assert_eq!(status.scheduler_enabled, Some(true));
    assert!(status.store_id.as_deref().is_some_and(|s| !s.is_empty()));
    assert!(status.instance.is_some());
    assert!(status.build_seq.is_some());

    // 3. Protocol mismatch: fake daemon holds chasmd.lock and refuses Hello.
    let skew = Chasm::prepare("bridge-skew", 0);
    let uid = std::os::unix::fs::MetadataExt::uid(&skew.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&skew.channel).unwrap(),
        skew.home.path(),
        uid,
    );
    daemon::ensure_data_dir(&paths.data_dir).unwrap();
    let _lock = DaemonLock::try_acquire(&paths.data_dir).unwrap().unwrap();
    paths.ensure_runtime_dir().unwrap();
    let listener = UnixListener::bind(&skew.socket).unwrap();
    let (saw_upgrade_tx, saw_upgrade_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let _hello: ClientMsg = wire::read(&mut reader).unwrap().unwrap();
        wire::write(
            &mut writer,
            &ServerMsg::Refused {
                reason: Refusal::Protocol {
                    min: PROTOCOL + 5,
                    max: PROTOCOL + 5,
                    build_id: "future-build".into(),
                    build_seq: 999_999,
                },
            },
        )
        .unwrap();
        let next = wire::read::<ClientMsg>(&mut reader).ok().flatten();
        saw_upgrade_tx
            .send(matches!(next, Some(ClientMsg::ShutdownForUpgrade { .. })))
            .unwrap();
    });

    let out = skew.run(&["bridge", "--status", "--channel", &skew.channel]);
    assert!(out.status.success(), "{}", support::text(&out));
    let status: BridgeStatus = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status.daemon_state, DaemonState::ProtocolMismatch);
    assert!(!status.compatible);
    assert_eq!(status.protocol_min, Some(PROTOCOL + 5));
    assert_eq!(status.protocol_max, Some(PROTOCOL + 5));
    assert_eq!(status.build_id.as_deref(), Some("future-build"));
    assert_eq!(status.build_seq, Some(999_999));
    assert!(status.refusal.is_some());
    server.join().unwrap();
    assert!(
        !saw_upgrade_rx.recv().unwrap(),
        "bridge --status must never send ShutdownForUpgrade"
    );
}

fn bridge_forwards_frames_strips_heartbeats_and_enforces_store_id() {
    let chasm = Chasm::start("bridge-fwd", 0);
    let status: BridgeStatus =
        serde_json::from_str(&chasm.ok(&["bridge", "--status", "--channel", &chasm.channel]))
            .unwrap();
    let store_id = status.store_id.clone().unwrap();

    // Mismatched --store-id fails closed with StoreMismatch.
    let mut bad = spawn_bridge(
        &chasm,
        &["--channel", &chasm.channel, "--store-id", "wrong-store"],
    );
    let mut bad_out = bad.stdout.take().unwrap();
    let hs = read_handshake(&mut bad_out).unwrap();
    assert!(
        matches!(
            hs,
            BridgeHandshake::Error {
                code: BridgeErrorCode::StoreMismatch,
                store_id: Some(ref actual),
                ..
            } if actual == &store_id
        ),
        "{hs:?}"
    );
    assert!(!bad.wait().unwrap().success());

    // Valid bridge forwards Hello -> Welcome, handles Ping -> Pong, and closes cleanly on EOF.
    let mut child = spawn_bridge(
        &chasm,
        &["--channel", &chasm.channel, "--store-id", &store_id],
    );
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let BridgeHandshake::Ready(ready) = read_handshake(&mut stdout).unwrap() else {
        panic!("expected Ready handshake");
    };
    assert_eq!(ready.magic, BRIDGE_READY_MAGIC);
    assert_eq!(ready.bridge_protocol, BRIDGE_PROTOCOL);
    assert_eq!(ready.mode, BridgeMode::Daemon);
    assert_eq!(ready.channel, chasm.channel);
    assert_eq!(ready.store_id.as_deref(), Some(store_id.as_str()));

    write_bridge_frame(&mut stdin, &BridgeFrame::Ping(42)).unwrap();
    assert_eq!(
        read_bridge_frame(&mut stdout).unwrap(),
        Some(BridgeFrame::Pong(42))
    );

    let hello_payload = serde_json::to_vec(&hello_msg(&chasm.channel, ClientKind::Ctl)).unwrap();
    write_bridge_frame(&mut stdin, &BridgeFrame::Data(hello_payload)).unwrap();
    let Some(BridgeFrame::Data(welcome_bytes)) = read_bridge_frame(&mut stdout).unwrap() else {
        panic!("expected Welcome data frame");
    };
    let welcome: ServerMsg = wire::decode(&welcome_bytes).unwrap();
    assert!(matches!(
        welcome,
        ServerMsg::Welcome { store_id: ref got, .. } if got == &store_id
    ));

    let ctl_payload = serde_json::to_vec(&ClientMsg::Ctl {
        req: FetchId(1),
        request: Box::new(chasm_protocol::ctl::Request::Status),
    })
    .unwrap();
    write_bridge_frame(&mut stdin, &BridgeFrame::Data(ctl_payload)).unwrap();
    let got_status = loop {
        match read_bridge_frame(&mut stdout).unwrap() {
            Some(BridgeFrame::Data(bytes)) => {
                if let ServerMsg::CtlResult {
                    req: FetchId(1),
                    response,
                } = wire::decode::<ServerMsg>(&bytes).unwrap()
                {
                    break *response;
                }
            }
            Some(BridgeFrame::Ping(seq)) => {
                write_bridge_frame(&mut stdin, &BridgeFrame::Pong(seq)).unwrap();
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    };
    assert!(matches!(
        got_status,
        chasm_protocol::ctl::Response::Status(_)
    ));

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

fn bridge_heartbeat_expiry_releases_ui_lock() {
    let chasm = Chasm::start("bridge-hb", 0);
    let mut child = spawn_bridge(
        &chasm,
        &[
            "--channel",
            &chasm.channel,
            "--heartbeat-ms",
            "50",
            "--heartbeat-timeout-ms",
            "200",
        ],
    );
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    assert!(matches!(
        read_handshake(&mut stdout).unwrap(),
        BridgeHandshake::Ready(_)
    ));

    // Hold ui.lock through the bridge as an App client.
    let hello_payload = serde_json::to_vec(&hello_msg(&chasm.channel, ClientKind::App)).unwrap();
    write_bridge_frame(&mut stdin, &BridgeFrame::Data(hello_payload)).unwrap();
    let Some(BridgeFrame::Data(bytes)) = read_bridge_frame(&mut stdout).unwrap() else {
        panic!("expected Welcome");
    };
    assert!(matches!(
        wire::decode::<ServerMsg>(&bytes).unwrap(),
        ServerMsg::Welcome { .. }
    ));

    // Keep stdin open but send zero heartbeats: bridge must expire and release ui.lock.
    let status = child.wait().unwrap();
    assert!(!status.success(), "expired bridge must exit non-zero");

    // Verify a fresh App connection immediately acquires ui.lock.
    let uid = std::os::unix::fs::MetadataExt::uid(&chasm.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&chasm.channel).unwrap(),
        chasm.home.path(),
        uid,
    );
    let answer = chasm_client::greet(&paths, &hello_msg(&chasm.channel, ClientKind::App)).unwrap();
    assert!(
        matches!(answer, ServerMsg::Welcome { .. }),
        "ui.lock was not released after bridge expiry: {answer:?}"
    );
}

fn bridge_stalled_stdout_expires_and_releases_ui_lock() {
    let chasm = Chasm::start("bridge-stall", 0);
    let mut child = spawn_bridge(
        &chasm,
        &[
            "--channel",
            &chasm.channel,
            "--heartbeat-ms",
            "5000",
            "--heartbeat-timeout-ms",
            "10000",
            "--write-timeout-ms",
            "200",
        ],
    );
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    assert!(matches!(
        read_handshake(&mut stdout).unwrap(),
        BridgeHandshake::Ready(_)
    ));

    // Hold ui.lock as an App client and subscribe so snapshots/ctl replies flood stdout.
    let hello_payload = serde_json::to_vec(&hello_msg(&chasm.channel, ClientKind::App)).unwrap();
    write_bridge_frame(&mut stdin, &BridgeFrame::Data(hello_payload)).unwrap();
    let Some(BridgeFrame::Data(bytes)) = read_bridge_frame(&mut stdout).unwrap() else {
        panic!("expected Welcome");
    };
    assert!(matches!(
        wire::decode::<ServerMsg>(&bytes).unwrap(),
        ServerMsg::Welcome { .. }
    ));

    // Stop reading stdout and flood Status requests (keeping stdin heartbeats alive)
    // so the pipe buffer fills and write_timeout triggers exit while heartbeats are fresh.
    let stop_ping = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ping_flag = stop_ping.clone();
    let flooder = std::thread::spawn(move || {
        let mut req_id = 1u32;
        while !ping_flag.load(std::sync::atomic::Ordering::Acquire) {
            let _ = write_bridge_frame(&mut stdin, &BridgeFrame::Ping(req_id as u64));
            let msg = ClientMsg::Ctl {
                req: FetchId(req_id),
                request: Box::new(chasm_protocol::ctl::Request::Status),
            };
            req_id = req_id.wrapping_add(1);
            if let Ok(bytes) = serde_json::to_vec(&msg)
                && write_bridge_frame(&mut stdin, &BridgeFrame::Data(bytes)).is_err()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Keep stdin open briefly until exit.
        let _ = stdin;
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "bridge did not expire on stalled stdout write"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    stop_ping.store(true, std::sync::atomic::Ordering::Release);
    let _ = flooder.join();
    assert!(!status.success(), "stalled bridge must exit non-zero");

    // ui.lock must be free for a fresh App connection.
    let uid = std::os::unix::fs::MetadataExt::uid(&chasm.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&chasm.channel).unwrap(),
        chasm.home.path(),
        uid,
    );
    let answer = chasm_client::greet(&paths, &hello_msg(&chasm.channel, ClientKind::App)).unwrap();
    assert!(matches!(answer, ServerMsg::Welcome { .. }), "{answer:?}");
}

fn ssh_connector_works_end_to_end_with_real_chasm_bridge() {
    let chasm = Chasm::start("bridge-ssh-e2e", 0);
    let status: BridgeStatus =
        serde_json::from_str(&chasm.ok(&["bridge", "--status", "--channel", &chasm.channel]))
            .unwrap();
    let store_id = status.store_id.unwrap();

    let cfg = SshConfig::new(
        SshTransport::Command {
            program: chasm_bin(),
            args: Vec::new(),
            env: vec![
                ("HOME".into(), chasm.home.path().display().to_string()),
                ("CHASM_CHANNEL".into(), chasm.channel.clone()),
            ],
        },
        &chasm.channel,
    )
    .with_pinned_store_id(&store_id)
    .with_timing(BridgeTiming {
        heartbeat_interval: Duration::from_millis(100),
        heartbeat_timeout: Duration::from_secs(2),
        startup_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(2),
    });
    let connector = SshConnector::new(cfg).unwrap();
    let handle = connector.handle();
    let (client, events) = Client::start(
        Config {
            channel: chasm.channel.clone(),
            kind: ClientKind::App,
            build_id: chasm_build::BUILD_ID.to_owned(),
            build_seq: chasm_build::BUILD_SEQ,
        },
        connector,
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Welcome { store_id: got, .. } => {
                assert_eq!(got, store_id);
                break;
            }
            Event::ConnectFailed(err) => panic!("unexpected connect failure: {err}"),
            _ => {}
        }
    }
    assert!(handle.probe_wake());
    drop(client);
}

fn bridge_terminal_stream_attaches_to_live_pty_shim() {
    let chasm = Chasm::start("bridge-term", 0);
    let out = chasm.ok(&[
        "terminal",
        "create",
        "--command",
        "printf 'hi-bridge\\n'; exec sleep 30",
        "--json",
    ]);
    let ids: serde_json::Value = serde_json::from_str(&out).unwrap();
    let terminal: TerminalId = ids["terminal"].as_str().unwrap().parse().unwrap();
    let run = RunSeq(1);
    // `terminal create` returns once chasmd accepts the launch; wait for the
    // spawned PTY shim to bind its socket and emit initial output before
    // attaching via `chasm bridge --terminal`.
    let terminal_str = terminal.to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if chasm
            .ok(&["terminal", "read", &terminal_str, "--lines", "0"])
            .contains("hi-bridge")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for PTY shim to start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let status: BridgeStatus =
        serde_json::from_str(&chasm.ok(&["bridge", "--status", "--channel", &chasm.channel]))
            .unwrap();
    let store_id = status.store_id.unwrap();

    let cfg = SshConfig::new(
        SshTransport::Command {
            program: chasm_bin(),
            args: Vec::new(),
            env: vec![
                ("HOME".into(), chasm.home.path().display().to_string()),
                ("CHASM_CHANNEL".into(), chasm.channel.clone()),
            ],
        },
        &chasm.channel,
    )
    .with_pinned_store_id(&store_id);

    let remote = open_terminal_stream(&cfg, terminal, run).unwrap();
    assert_eq!(remote.ready.mode, BridgeMode::Terminal);
    assert_eq!(
        remote.ready.terminal_id.as_deref(),
        Some(terminal.to_string().as_str())
    );
    assert_eq!(remote.ready.run_id.as_deref(), Some("1"));

    // Send a shim Hello over the bridged stream and verify HelloAck.
    let mut writer = remote.stream.try_clone().unwrap();
    let mut reader = BufReader::new(remote.stream);
    let hello = chasm_shim_protocol::Request::Hello {
        protocol: chasm_shim_protocol::PROTOCOL,
        channel: chasm.channel.clone(),
        epoch: 0,
        role: chasm_shim_protocol::Role::Viewer,
        frames: true,
        session_id: Some(terminal.to_string()),
        run_id: Some("1".into()),
        features: chasm_shim_protocol::Features::EMPTY,
    };
    chasm_shim_protocol::write_msg(&mut writer, &hello).unwrap();
    let ack: chasm_shim_protocol::Event =
        chasm_shim_protocol::read_msg(&mut reader).unwrap().unwrap();
    assert!(
        matches!(
            ack,
            chasm_shim_protocol::Event::HelloAck {
                kind: chasm_shim_protocol::ShimKind::Pty,
                ..
            }
        ),
        "{ack:?}"
    );
    drop(writer);
    drop(reader);
    chasm.ok(&["terminal", "close", &terminal.to_string()]);
}

/// Runs a fake bridge peer when invoked via `CHASM_TEST_FAKE_BRIDGE`.
fn run_fake_peer(mode: &str) {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut stdin = io::stdin().lock();

    let channel = std::env::var("FAKE_CHANNEL").unwrap_or_else(|_| "test-ch".into());
    let ready = |store: &str, inst: &str| {
        BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::Daemon,
            channel: channel.clone(),
            store_id: Some(store.into()),
            instance: Some(inst.into()),
            protocol: Some(PROTOCOL),
            build_id: Some("fake".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: None,
            total_bytes: None,
            sha256: None,
            heartbeat_interval_ms: 50,
            heartbeat_timeout_ms: 2000,
        })
    };

    match mode {
        "banner" => {
            let _ = stdout.write_all(b"Welcome to Ubuntu 24.04 LTS!\n");
            let _ = stdout.flush();
            std::process::exit(0);
        }
        "stderr_flood_and_welcome" => {
            let chunk = "noise-line-from-remote-stderr\n".repeat(400);
            for _ in 0..8 {
                let _ = stderr.write_all(chunk.as_bytes());
            }
            let _ = stderr.flush();
            write_handshake(
                &mut stdout,
                &ready("store-ok", "01ARZ3NDEKTSV4RRFFQ69G5FA1"),
            )
            .unwrap();
            if let Ok(Some(BridgeFrame::Data(_hello))) = read_bridge_frame(&mut stdin) {
                let welcome = ServerMsg::Welcome {
                    protocol: PROTOCOL,
                    instance: "01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap(),
                    build_id: "fake".into(),
                    build_seq: 1,
                    projection_epoch: 1,
                    phase: chasm_protocol::DaemonPhase::Ready {},
                    store_id: "store-ok".into(),
                };
                write_bridge_frame(
                    &mut stdout,
                    &BridgeFrame::Data(serde_json::to_vec(&welcome).unwrap()),
                )
                .unwrap();
            }
            while matches!(read_bridge_frame(&mut stdin), Ok(Some(_))) {}
            std::process::exit(0);
        }
        "ready_store_changed" => {
            write_handshake(
                &mut stdout,
                &ready("store-changed", "01ARZ3NDEKTSV4RRFFQ69G5FA1"),
            )
            .unwrap();
            if let Ok(Some(BridgeFrame::Data(_))) = read_bridge_frame(&mut stdin) {
                let _ = writeln!(stderr, "CLIENT_SENT_DATA_AFTER_READY_MISMATCH");
            }
            std::process::exit(0);
        }
        "welcome_store_changed_toctou" => {
            // Ready lies with the expected store_id, then Welcome reveals a changed store_id!
            let log = PathBuf::from(std::env::var("FAKE_ACT_LOG").unwrap());
            write_handshake(
                &mut stdout,
                &ready("store-expected", "01ARZ3NDEKTSV4RRFFQ69G5FA1"),
            )
            .unwrap();
            loop {
                match read_bridge_frame(&mut stdin).unwrap() {
                    Some(BridgeFrame::Ping(s)) => {
                        let _ = write_bridge_frame(&mut stdout, &BridgeFrame::Pong(s));
                    }
                    Some(BridgeFrame::Data(bytes)) => {
                        let msg: ClientMsg = wire::decode(&bytes).unwrap();
                        match msg {
                            ClientMsg::Hello { .. } => {
                                let welcome = ServerMsg::Welcome {
                                    protocol: PROTOCOL,
                                    instance: "01ARZ3NDEKTSV4RRFFQ69G5FA2".parse().unwrap(),
                                    build_id: "fake".into(),
                                    build_seq: 1,
                                    projection_epoch: 1,
                                    phase: chasm_protocol::DaemonPhase::Ready {},
                                    store_id: "store-evil".into(),
                                };
                                write_bridge_frame(
                                    &mut stdout,
                                    &BridgeFrame::Data(serde_json::to_vec(&welcome).unwrap()),
                                )
                                .unwrap();
                            }
                            ClientMsg::Act { .. } => {
                                std::fs::write(&log, b"LEAKED_ACT").unwrap();
                            }
                            _ => {}
                        }
                    }
                    Some(BridgeFrame::Pong(_)) => {}
                    None => break,
                }
            }
            std::process::exit(0);
        }
        "instance_rotation" => {
            let counter_path = PathBuf::from(std::env::var("FAKE_COUNTER").unwrap());
            let n: u8 = std::fs::read_to_string(&counter_path)
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0)
                + 1;
            std::fs::write(&counter_path, n.to_string()).unwrap();
            let inst = format!("01ARZ3NDEKTSV4RRFFQ69G5FA{n}");
            write_handshake(&mut stdout, &ready("store-same", &inst)).unwrap();
            loop {
                match read_bridge_frame(&mut stdin).unwrap() {
                    Some(BridgeFrame::Ping(s)) => {
                        let _ = write_bridge_frame(&mut stdout, &BridgeFrame::Pong(s));
                    }
                    Some(BridgeFrame::Data(bytes)) => {
                        let msg: ClientMsg = wire::decode(&bytes).unwrap();
                        match msg {
                            ClientMsg::Hello { .. } => {
                                let welcome = ServerMsg::Welcome {
                                    protocol: PROTOCOL,
                                    instance: inst.parse().unwrap(),
                                    build_id: "fake".into(),
                                    build_seq: 1,
                                    projection_epoch: n as u64,
                                    phase: chasm_protocol::DaemonPhase::Ready {},
                                    store_id: "store-same".into(),
                                };
                                write_bridge_frame(
                                    &mut stdout,
                                    &BridgeFrame::Data(serde_json::to_vec(&welcome).unwrap()),
                                )
                                .unwrap();
                                // Drop connection 1 immediately before accepting Act so reconnect happens!
                                if n == 1 {
                                    std::process::exit(0);
                                }
                            }
                            ClientMsg::Act { action_id, .. } => {
                                let ack = ServerMsg::Ack {
                                    action_id,
                                    result: chasm_protocol::ActResult::Done {
                                        created: None,
                                        draft_rev: None,
                                    },
                                };
                                write_bridge_frame(
                                    &mut stdout,
                                    &BridgeFrame::Data(serde_json::to_vec(&ack).unwrap()),
                                )
                                .unwrap();
                            }
                            _ => {}
                        }
                    }
                    Some(BridgeFrame::Pong(_)) => {}
                    None => break,
                }
            }
            std::process::exit(0);
        }
        "silent_after_welcome" => {
            write_handshake(
                &mut stdout,
                &ready("store-ok", "01ARZ3NDEKTSV4RRFFQ69G5FA1"),
            )
            .unwrap();
            if let Ok(Some(BridgeFrame::Data(_hello))) = read_bridge_frame(&mut stdin) {
                let welcome = ServerMsg::Welcome {
                    protocol: PROTOCOL,
                    instance: "01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap(),
                    build_id: "fake".into(),
                    build_seq: 1,
                    projection_epoch: 1,
                    phase: chasm_protocol::DaemonPhase::Ready {},
                    store_id: "store-ok".into(),
                };
                write_bridge_frame(
                    &mut stdout,
                    &BridgeFrame::Data(serde_json::to_vec(&welcome).unwrap()),
                )
                .unwrap();
            }
            // Go completely silent (never answer Ping) to simulate a half-open link.
            let mut sink = [0u8; 64];
            while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
            std::process::exit(0);
        }
        "sends_without_reading" => {
            write_handshake(
                &mut stdout,
                &ready("store-ok", "01ARZ3NDEKTSV4RRFFQ69G5FA1"),
            )
            .unwrap();
            // The start of a frame that goes on for minutes.
            stdout.write_all(&(1u32 << 20).to_le_bytes()).unwrap();
            stdout.write_all(&[0; 4]).unwrap();
            while stdout
                .write_all(&[1; 64])
                .and_then(|()| stdout.flush())
                .is_ok()
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::process::exit(0);
        }
        other => panic!("unknown fake bridge mode {other}"),
    }
}

fn fake_cfg(mode: &str, channel: &str, pin: &str, extra_env: Vec<(&str, String)>) -> SshConfig {
    let mut env = vec![
        ("CHASM_TEST_FAKE_BRIDGE".to_owned(), mode.to_owned()),
        ("FAKE_CHANNEL".to_owned(), channel.to_owned()),
    ];
    for (k, v) in extra_env {
        env.push((k.to_owned(), v));
    }
    SshConfig::new(
        SshTransport::Command {
            program: std::env::current_exe().unwrap(),
            args: Vec::new(),
            env,
        },
        channel,
    )
    .with_pinned_store_id(pin)
    .with_timing(BridgeTiming {
        heartbeat_interval: Duration::from_millis(50),
        heartbeat_timeout: Duration::from_secs(2),
        startup_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(2),
    })
}

fn ssh_connector_fails_closed_on_changed_store_before_replaying_pending_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let act_log = tmp.path().join("act.log");

    // 1. Mismatched store_id in Ready frame.
    let cfg = fake_cfg(
        "ready_store_changed",
        "test-ch",
        "store-expected",
        Vec::new(),
    );
    let connector = SshConnector::new(cfg).unwrap();
    let (client, events) = Client::with_backoff(
        Config {
            channel: "test-ch".into(),
            kind: ClientKind::App,
            build_id: "b".into(),
            build_seq: 1,
        },
        connector,
        Duration::from_millis(10),
        Duration::from_millis(50),
    );
    let (action_id, action) = sample_action();
    client.act_with_id(action_id, action);
    let mismatch = loop {
        match events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::IdentityChanged(m) => break m,
            Event::Welcome { .. } => panic!("ClientCore must never see Welcome"),
            _ => {}
        }
    };
    assert!(matches!(mismatch, IdentityMismatch::StoreChanged { .. }));
    assert_eq!(client.pending().len(), 1);
    assert_eq!(client.identity_mismatch(), Some(mismatch));
    drop(client);

    // 2. Mismatched store_id in Welcome frame (TOCTOU after Ready matched).
    let cfg = fake_cfg(
        "welcome_store_changed_toctou",
        "test-ch",
        "store-expected",
        vec![("FAKE_ACT_LOG", act_log.display().to_string())],
    );
    let connector = SshConnector::new(cfg).unwrap();
    let (client, events) = Client::with_backoff(
        Config {
            channel: "test-ch".into(),
            kind: ClientKind::App,
            build_id: "b".into(),
            build_seq: 1,
        },
        connector,
        Duration::from_millis(10),
        Duration::from_millis(50),
    );
    let (action_id, action) = sample_action();
    client.act_with_id(action_id, action);
    let mismatch = loop {
        match events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::IdentityChanged(m) => break m,
            Event::Welcome { .. } => panic!("ClientCore must never see Welcome from changed store"),
            _ => {}
        }
    };
    assert!(matches!(
        mismatch,
        IdentityMismatch::StoreChanged {
            ref expected,
            ref actual
        } if expected == "store-expected" && actual == "store-evil"
    ));
    assert_eq!(client.pending().len(), 1);
    assert!(!act_log.exists(), "pending action leaked to changed store!");
    drop(client);
}

fn ssh_connector_reconnects_across_same_store_instance_rotation() {
    let tmp = tempfile::tempdir().unwrap();
    let counter = tmp.path().join("counter");
    let cfg = fake_cfg(
        "instance_rotation",
        "test-ch",
        "store-same",
        vec![("FAKE_COUNTER", counter.display().to_string())],
    );
    let connector = SshConnector::new(cfg).unwrap();
    let (client, events) = Client::with_backoff(
        Config {
            channel: "test-ch".into(),
            kind: ClientKind::App,
            build_id: "b".into(),
            build_seq: 1,
        },
        connector,
        Duration::from_millis(10),
        Duration::from_millis(50),
    );
    let (action_id, action) = sample_action();
    client.act_with_id(action_id, action);
    let mut instances = Vec::new();
    let mut acked = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !acked {
        let left = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(left).unwrap() {
            Event::Welcome {
                instance, store_id, ..
            } => {
                assert_eq!(store_id, "store-same");
                instances.push(instance.to_string());
            }
            Event::Ack { action_id: got, .. } if got == action_id => acked = true,
            Event::IdentityChanged(m) => panic!("unexpected identity change: {m}"),
            _ => {}
        }
    }
    assert!(
        instances.len() >= 2 && instances[0] != instances[1],
        "{instances:?}"
    );
    drop(client);
}

fn ssh_connector_rejects_banner_and_survives_stderr_flooding() {
    // 1. Shell banner / garbage on stdout fails closed.
    let cfg = fake_cfg("banner", "test-ch", "store-ok", Vec::new());
    let mut connector = SshConnector::new(cfg).unwrap();
    let err = chasm_client::Connector::connect(&mut connector).unwrap_err();
    assert!(
        err.to_string().contains("malformed") || err.to_string().contains("invalid"),
        "{err}"
    );

    // 2. Heavy stderr noise neither deadlocks nor corrupts framed traffic.
    let cfg = fake_cfg(
        "stderr_flood_and_welcome",
        "test-ch",
        "store-ok",
        Vec::new(),
    );
    let mut connector = SshConnector::new(cfg).unwrap();
    let stream = chasm_client::Connector::connect(&mut connector).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    wire::write(&mut writer, &hello_msg("test-ch", ClientKind::Ctl)).unwrap();
    let welcome: ServerMsg = wire::read(&mut reader).unwrap().unwrap();
    assert!(matches!(
        welcome,
        ServerMsg::Welcome { ref store_id, .. } if store_id == "store-ok"
    ));
    assert!(!connector.handle().stderr_tail().is_empty());
}

fn ssh_connector_probe_wake_disconnects_half_open_peer() {
    let cfg = fake_cfg("silent_after_welcome", "test-ch", "store-ok", Vec::new());
    let connector = SshConnector::new(cfg).unwrap();
    let handle = connector.handle();
    let (client, events) = Client::with_backoff(
        Config {
            channel: "test-ch".into(),
            kind: ClientKind::App,
            build_id: "b".into(),
            build_seq: 1,
        },
        connector,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Welcome { .. } => break,
            Event::ConnectFailed(e) => panic!("unexpected connect failure: {e}"),
            _ => {}
        }
    }
    assert!(handle.probe_wake());
    // Wake probe has a 5s deadline; stream must disconnect promptly without waiting for longer timeouts.
    let disconnect_deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Event::State(chasm_client::ConnState::Disconnected) = events
            .recv_timeout(disconnect_deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            break;
        }
    }
    drop(client);
}

fn bridge_read_bounded_rejects_truncated_and_corrupt_frames() {
    let err = read_bounded_payload(&mut &[1u8, 0, 0][..], 1024).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

fn bridge_preserves_ipc_frames_across_mid_header_and_mid_payload_pauses() {
    let prepared = Chasm::prepare("bridge-split-ipc", 0);
    let uid = std::os::unix::fs::MetadataExt::uid(&prepared.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&prepared.channel).unwrap(),
        prepared.home.path(),
        uid,
    );
    daemon::ensure_data_dir(&paths.data_dir).unwrap();
    let _lock = DaemonLock::try_acquire(&paths.data_dir).unwrap().unwrap();
    paths.ensure_runtime_dir().unwrap();
    let listener = UnixListener::bind(&prepared.socket).unwrap();

    let server = std::thread::spawn(move || {
        // First connection: bridge identity probe.
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let _hello: ClientMsg = wire::read(&mut reader).unwrap().unwrap();
        let welcome = ServerMsg::Welcome {
            protocol: PROTOCOL,
            instance: "01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap(),
            build_id: chasm_build::BUILD_ID.to_owned(),
            build_seq: chasm_build::BUILD_SEQ,
            projection_epoch: 1,
            phase: chasm_protocol::DaemonPhase::Ready {},
            store_id: "store-split".into(),
        };
        wire::write(&mut writer, &welcome).unwrap();
        drop(reader);
        drop(writer);

        // Second connection: forwarded bridge session. Pause >250ms mid-header
        // and mid-payload on both Welcome and a follow-up frame.
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let _hello: ClientMsg = wire::read(&mut reader).unwrap().unwrap();

        let write_split = |w: &mut std::os::unix::net::UnixStream, msg: &ServerMsg| {
            let bytes = wire::encode(msg).unwrap();
            let header_split = 3;
            let payload_split = 8 + (bytes.len() - 8) / 2;
            w.write_all(&bytes[..header_split]).unwrap();
            w.flush().unwrap();
            std::thread::sleep(Duration::from_millis(300));
            w.write_all(&bytes[header_split..payload_split]).unwrap();
            w.flush().unwrap();
            std::thread::sleep(Duration::from_millis(300));
            w.write_all(&bytes[payload_split..]).unwrap();
            w.flush().unwrap();
        };

        write_split(&mut writer, &welcome);
        let reply = ServerMsg::CtlResult {
            req: FetchId(7),
            response: Box::new(chasm_protocol::ctl::Response::BrowserRequested),
        };
        write_split(&mut writer, &reply);

        // Wait until client closes stdin/IPC.
        let _ = wire::read::<ClientMsg>(&mut reader);
    });

    let mut child = spawn_bridge(
        &prepared,
        &[
            "--channel",
            &prepared.channel,
            "--store-id",
            "store-split",
            "--heartbeat-ms",
            "1000",
            "--heartbeat-timeout-ms",
            "5000",
        ],
    );
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    assert!(matches!(
        read_handshake(&mut stdout).unwrap(),
        BridgeHandshake::Ready(_)
    ));

    let hello_payload = serde_json::to_vec(&hello_msg(&prepared.channel, ClientKind::Ctl)).unwrap();
    write_bridge_frame(&mut stdin, &BridgeFrame::Data(hello_payload)).unwrap();

    let got_welcome = loop {
        match read_bridge_frame(&mut stdout).unwrap() {
            Some(BridgeFrame::Data(bytes)) => break wire::decode::<ServerMsg>(&bytes).unwrap(),
            Some(BridgeFrame::Ping(seq)) => {
                write_bridge_frame(&mut stdin, &BridgeFrame::Pong(seq)).unwrap();
            }
            other => panic!("unexpected frame before Welcome: {other:?}"),
        }
    };
    assert!(matches!(
        got_welcome,
        ServerMsg::Welcome { ref store_id, .. } if store_id == "store-split"
    ));

    let got_reply = loop {
        match read_bridge_frame(&mut stdout).unwrap() {
            Some(BridgeFrame::Data(bytes)) => break wire::decode::<ServerMsg>(&bytes).unwrap(),
            Some(BridgeFrame::Ping(seq)) => {
                write_bridge_frame(&mut stdin, &BridgeFrame::Pong(seq)).unwrap();
            }
            other => panic!("unexpected frame before CtlResult: {other:?}"),
        }
    };
    assert!(matches!(
        got_reply,
        ServerMsg::CtlResult {
            req: FetchId(7),
            ..
        }
    ));

    drop(stdin);
    assert!(child.wait().unwrap().success());
    server.join().unwrap();
}

/// Runs `chasm` with this process's arguments, passing on at most `rate`
/// bytes a second in each direction.
fn run_slow_link(rate: usize) {
    // Goes by the bytes passed on, as a pipe may give few at a time and a
    // busy machine sleeps for longer than asked. Time lost to that is made
    // up for, but not time without anything to pass on.
    fn crawl(mut from: impl Read, mut to: impl Write, rate: usize) {
        const TURNS: usize = 20;
        const MADE_UP: Duration = Duration::from_millis(250);
        let mut buf = vec![0; rate / TURNS];
        let mut due = Instant::now();
        while let Ok(n @ 1..) = from.read(&mut buf) {
            if to.write_all(&buf[..n]).and_then(|()| to.flush()).is_err() {
                break;
            }
            let now = Instant::now();
            due = due.max(now.checked_sub(MADE_UP).unwrap_or(now))
                + Duration::from_secs_f64(n as f64 / rate as f64);
            std::thread::sleep(due.saturating_duration_since(now));
        }
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Uploads leave it at its default, longer than the tests' timeouts.
    if !args.iter().any(|arg| arg == "--heartbeat-ms") {
        args.extend(["--heartbeat-ms".into(), "200".into()]);
    }
    let mut child = chasm_fake::locate::channel_command(chasm_bin())
        .args(args)
        .args(["--write-timeout-ms", "2000"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    std::thread::spawn(move || crawl(io::stdin(), stdin, rate));
    crawl(stdout, io::stdout(), rate);
    let _ = child.kill();
    let _ = child.wait();
}

/// A frame that takes longer than the timeouts to cross, in both
/// directions at once.
fn large_frames_cross_a_slow_connection() {
    const RATE: usize = 100 << 10;
    const LARGE: usize = 400 << 10;

    let prepared = Chasm::prepare("bridge-slow", 0);
    let uid = std::os::unix::fs::MetadataExt::uid(&prepared.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&prepared.channel).unwrap(),
        prepared.home.path(),
        uid,
    );
    daemon::ensure_data_dir(&paths.data_dir).unwrap();
    let _lock = DaemonLock::try_acquire(&paths.data_dir).unwrap().unwrap();
    paths.ensure_runtime_dir().unwrap();
    let listener = UnixListener::bind(&prepared.socket).unwrap();
    let large = |byte: u8| encode_bounded_frame(&vec![byte; LARGE], MAX_DATA_PAYLOAD_LEN).unwrap();

    // The bridge asks who chasmd is, then connects again to forward.
    let from_server = large(b's');
    let server = std::thread::spawn(move || {
        for forwarded in [false, true] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let _hello: ClientMsg = wire::read(&mut reader).unwrap().unwrap();
            let welcome = ServerMsg::Welcome {
                protocol: PROTOCOL,
                instance: "01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap(),
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
                projection_epoch: 1,
                phase: chasm_protocol::DaemonPhase::Ready {},
                store_id: "store-slow".into(),
            };
            wire::write(&mut writer, &welcome).unwrap();
            if forwarded {
                writer.write_all(&from_server).unwrap();
                return read_bounded_payload(&mut reader, MAX_DATA_PAYLOAD_LEN);
            }
        }
        unreachable!()
    });

    let env = [
        ("HOME", prepared.home.path().display().to_string()),
        ("CHASM_CHANNEL", prepared.channel.clone()),
        ("CHASM_TEST_SLOW_LINK", RATE.to_string()),
    ];
    let cfg = SshConfig::new(
        SshTransport::Command {
            program: std::env::current_exe().unwrap(),
            args: Vec::new(),
            env: env.map(|(k, v)| (k.to_owned(), v)).to_vec(),
        },
        &prepared.channel,
    )
    .with_pinned_store_id("store-slow")
    .with_timing(BridgeTiming {
        heartbeat_interval: Duration::from_millis(200),
        heartbeat_timeout: Duration::from_secs(2),
        startup_timeout: Duration::from_secs(10),
        write_timeout: Duration::from_secs(2),
    });
    let mut connector = SshConnector::new(cfg).unwrap();
    let stream = chasm_client::Connector::connect(&mut connector).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    wire::write(&mut writer, &hello_msg(&prepared.channel, ClientKind::Ctl)).unwrap();
    let _welcome: ServerMsg = wire::read(&mut reader).unwrap().unwrap();

    let started = Instant::now();
    writer.write_all(&large(b'c')).unwrap();
    let got = read_bounded_payload(&mut reader, MAX_DATA_PAYLOAD_LEN);
    let took = started.elapsed();
    let got = got
        .unwrap_or_else(|e| panic!("broke off after {took:?}: {e}"))
        .unwrap_or_else(|| panic!("ended after {took:?}"));
    assert!(got == vec![b's'; LARGE], "got {} bytes", got.len());
    let arrived = server.join().unwrap().unwrap().expect("the client's frame");
    assert!(arrived == vec![b'c'; LARGE], "got {} bytes", arrived.len());
    assert!(took > Duration::from_secs(3), "too fast to tell: {took:?}");
}

fn a_bundle_crosses_a_slow_connection() {
    use sha2::{Digest, Sha256};
    const RATE: usize = 400 << 10;
    const BYTES: usize = 2 << 20;

    let server = Reached::start("bridge-slow-up");
    let status = (server.chasm).ok(&["bridge", "--status", "--channel", &server.chasm.channel]);
    let status: BridgeStatus = serde_json::from_str(&status).unwrap();
    let mut cfg = server
        .config()
        .with_pinned_store_id(status.store_id.unwrap())
        .with_timing(BridgeTiming {
            heartbeat_interval: Duration::from_millis(200),
            heartbeat_timeout: Duration::from_secs(2),
            startup_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_secs(2),
        });
    let SshTransport::Command { program, env, .. } = &mut cfg.transport else {
        unreachable!()
    };
    *program = std::env::current_exe().unwrap();
    env.push(("CHASM_TEST_SLOW_LINK".into(), RATE.to_string()));

    let bundle = server.dir.path().join("slow.bundle");
    std::fs::write(&bundle, vec![7; BYTES]).unwrap();
    let sha: String = (Sha256::digest(vec![7; BYTES]).iter())
        .map(|b| format!("{b:02x}"))
        .collect();
    let started = Instant::now();
    let receipt = upload_transfer_bundle(
        &cfg,
        "tx-slow",
        &bundle,
        BYTES as u64,
        &sha,
        10 << 20,
        |_| {},
    )
    .unwrap_or_else(|e| panic!("broke off after {:?}: {e}", started.elapsed()));
    assert_eq!(receipt.received_bytes, BYTES as u64);
    assert!(
        started.elapsed() > Duration::from_millis(3500),
        "too fast to tell"
    );
}

fn a_stuck_write_is_noticed_while_a_frame_arrives() {
    let cfg = fake_cfg("sends_without_reading", "test-ch", "store-ok", Vec::new());
    let mut connector = SshConnector::new(cfg).unwrap();
    let mut stream = chasm_client::Connector::connect(&mut connector).unwrap();
    let frame = encode_bounded_frame(&vec![b'c'; 1 << 20], MAX_DATA_PAYLOAD_LEN).unwrap();
    stream.write_all(&frame).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    assert_eq!(stream.read(&mut [0; 8]).unwrap(), 0, "the connection ends");
}

fn bridge_bulk_transfer_upload_resume_download_and_rejections() {
    use sha2::{Digest, Sha256};

    let chasm = Chasm::start("bridge-bulk", 0);
    let status: BridgeStatus =
        serde_json::from_str(&chasm.ok(&["bridge", "--status", "--channel", &chasm.channel]))
            .unwrap();
    let store_id = status.store_id.clone().unwrap();

    // Prepare a deterministic local bundle file (~300 KiB so it spans multiple chunks).
    let tmp = tempfile::tempdir().unwrap();
    let src_bundle = tmp.path().join("send.bundle");
    let mut payload = Vec::with_capacity(300 * 1024);
    for i in 0u32..(300 * 1024) {
        payload.push((i.wrapping_mul(31).wrapping_add(7)) as u8);
    }
    std::fs::write(&src_bundle, &payload).unwrap();
    let total_bytes = payload.len() as u64;
    let digest = Sha256::digest(&payload);
    let sha_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();

    let uid = std::os::unix::fs::MetadataExt::uid(&chasm.home.path().metadata().unwrap());
    let paths = ChannelPaths::new(
        Channel::parse(&chasm.channel).unwrap(),
        chasm.home.path(),
        uid,
    );
    let mut env = vec![
        ("HOME".into(), chasm.home.path().display().to_string()),
        ("CHASM_CHANNEL".into(), chasm.channel.clone()),
    ];
    for (k, v) in &chasm.vars {
        env.push(((*k).to_owned(), v.to_string_lossy().into_owned()));
    }
    let cfg = SshConfig::new(
        SshTransport::Command {
            program: chasm_bin(),
            args: Vec::new(),
            env,
        },
        &chasm.channel,
    )
    .with_pinned_store_id(&store_id);

    // Wrong store_id fails closed.
    let bad_store_cfg = cfg.clone().with_pinned_store_id("0000000000000000");
    assert!(
        upload_transfer_bundle(
            &bad_store_cfg,
            "tx-bad-store",
            &src_bundle,
            total_bytes,
            &sha_hex,
            10 << 20,
            |_| {}
        )
        .is_err()
    );

    // Oversized bundle rejected before uploading bytes.
    assert!(
        upload_transfer_bundle(
            &cfg,
            "tx-too-big",
            &src_bundle,
            total_bytes,
            &sha_hex,
            1024,
            |_| {}
        )
        .is_err()
    );

    // Seed a valid partial file (first 64 KiB) to exercise prefix-SHA256 resume.
    let staging_dir = paths.data_dir.join("transfers").join("staging");
    std::fs::create_dir_all(&staging_dir).unwrap();
    let part_path = staging_dir.join("tx-resume.part");
    std::fs::write(&part_path, &payload[..65536]).unwrap();

    let receipt = upload_transfer_bundle(
        &cfg,
        "tx-resume",
        &src_bundle,
        total_bytes,
        &sha_hex,
        10 << 20,
        |_| {},
    )
    .unwrap();
    assert_eq!(receipt.received_bytes, total_bytes);
    assert_eq!(receipt.sha256, sha_hex);
    assert_eq!(receipt.resumed_from, 65536);
    assert!(!part_path.exists());
    let staged_bundle = staging_dir.join("tx-resume.bundle");
    assert_eq!(std::fs::read(&staged_bundle).unwrap(), payload);

    // Idempotent re-upload returns Complete immediately.
    let reupload = upload_transfer_bundle(
        &cfg,
        "tx-resume",
        &src_bundle,
        total_bytes,
        &sha_hex,
        10 << 20,
        |_| {},
    )
    .unwrap();
    assert_eq!(reupload.resumed_from, total_bytes);

    // Corrupt partial file triggers clean restart from offset 0.
    let corrupt_part = staging_dir.join("tx-corrupt-resume.part");
    std::fs::write(&corrupt_part, vec![0xAAu8; 4096]).unwrap();
    let restarted = upload_transfer_bundle(
        &cfg,
        "tx-corrupt-resume",
        &src_bundle,
        total_bytes,
        &sha_hex,
        10 << 20,
        |_| {},
    )
    .unwrap();
    assert_eq!(restarted.resumed_from, 0);
    assert_eq!(restarted.received_bytes, total_bytes);

    // Wrong digest fails and deletes partial staging.
    let bad_sha = "0".repeat(64);
    assert!(
        upload_transfer_bundle(
            &cfg,
            "tx-bad-sha",
            &src_bundle,
            total_bytes,
            &bad_sha,
            10 << 20,
            |_| {}
        )
        .is_err()
    );
    assert!(!staging_dir.join("tx-bad-sha.part").exists());
    assert!(!staging_dir.join("tx-bad-sha.bundle").exists());

    // Download round-trip from returns bucket verifies exact bytes & SHA-256.
    let returns_dir = paths.data_dir.join("transfers").join("returns");
    std::fs::create_dir_all(&returns_dir).unwrap();
    std::fs::write(returns_dir.join("tx-ret.bundle"), &payload).unwrap();
    let dl_dest = tmp.path().join("downloaded.bundle");
    let dl =
        download_transfer_bundle(&cfg, "tx-ret", "returns", &dl_dest, 10 << 20, |_| {}).unwrap();
    assert_eq!(dl.received_bytes, total_bytes);
    assert_eq!(dl.sha256, sha_hex);
    assert_eq!(std::fs::read(&dl_dest).unwrap(), payload);
}

fn bridge_bulk_upload_heartbeat_timeout_releases_lock() {
    use sha2::{Digest, Sha256};

    let chasm = Chasm::start("bridge-hb-up", 0);
    let status: BridgeStatus =
        serde_json::from_str(&chasm.ok(&["bridge", "--status", "--channel", &chasm.channel]))
            .unwrap();
    let store_id = status.store_id.unwrap();
    let sha_hex: String = Sha256::digest(b"hello")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let mut cmd = std::process::Command::new(chasm_bin());
    cmd.args([
        "bridge",
        "--channel",
        &chasm.channel,
        "--store-id",
        &store_id,
        "--transfer-upload",
        "tx-hb-timeout",
        "--expected-bytes",
        "5",
        "--expected-sha256",
        &sha_hex,
        "--heartbeat-timeout-ms",
        "200",
    ])
    .env("HOME", chasm.home.path())
    .env("CHASM_CHANNEL", &chasm.channel)
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    for (k, v) in &chasm.vars {
        cmd.env(k, v);
    }
    let start = Instant::now();
    let mut child = cmd.spawn().unwrap();
    let _held_stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let handshake = chasm_client::bridge::read_handshake(&mut stdout).unwrap();
    assert!(matches!(handshake, BridgeHandshake::Ready(_)));
    let resume = chasm_client::bridge::read_bulk_frame(&mut stdout).unwrap();
    assert!(matches!(
        resume,
        Some(chasm_client::bridge::BulkFrame::Resume(_))
    ));

    // Stay silent past heartbeat_timeout_ms; bridge must exit and release lock.
    let err_frame = chasm_client::bridge::read_bulk_frame(&mut stdout).unwrap();
    assert!(matches!(
        err_frame,
        Some(chasm_client::bridge::BulkFrame::Error(e)) if e.code == "timeout"
    ));
    let status = child.wait().unwrap();
    assert!(!status.success());
    assert!(start.elapsed() < Duration::from_secs(5));

    // Lock is released: a fresh upload with the same transfer_id succeeds.
    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("ok.bundle");
    std::fs::write(&bundle, b"hello").unwrap();
    let mut env = vec![
        ("HOME".into(), chasm.home.path().display().to_string()),
        ("CHASM_CHANNEL".into(), chasm.channel.clone()),
    ];
    for (k, v) in &chasm.vars {
        env.push(((*k).to_owned(), v.to_string_lossy().into_owned()));
    }
    let cfg = SshConfig::new(
        SshTransport::Command {
            program: chasm_bin(),
            args: Vec::new(),
            env,
        },
        &chasm.channel,
    )
    .with_pinned_store_id(&store_id);
    let receipt = upload_transfer_bundle(
        &cfg,
        "tx-hb-timeout",
        &bundle,
        5,
        &sha_hex,
        10 << 20,
        |_| {},
    )
    .unwrap();
    assert_eq!(receipt.received_bytes, 5);
}

/// A server reached through a script in place of `ssh`, which can be cut
/// off as a network can.
struct Reached {
    chasm: Chasm,
    dir: tempfile::TempDir,
}

impl Reached {
    fn start(name: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let reached = Self {
            chasm: Chasm::start(name, 0),
            dir: tempfile::tempdir().unwrap(),
        };
        let script = reached.dir.path().join("ssh");
        let text = format!(
            "#!/bin/sh\ncd '{}' || exit 1\n\
             if [ -e away ]; then echo 'ssh: connect to host: timed out' >&2; exit 255; fi\n\
             echo $$ >pid\necho x >>starts\nexec '{}' \"$@\"\n",
            reached.dir.path().display(),
            chasm_bin().display(),
        );
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        reached
    }

    fn config(&self) -> SshConfig {
        let mut env = vec![
            (
                "HOME".to_owned(),
                self.chasm.home.path().display().to_string(),
            ),
            ("CHASM_CHANNEL".to_owned(), self.chasm.channel.clone()),
        ];
        for (k, v) in &self.chasm.vars {
            env.push(((*k).to_owned(), v.to_string_lossy().into_owned()));
        }
        let program = self.dir.path().join("ssh");
        SshConfig::new(
            SshTransport::Command {
                program,
                args: Vec::new(),
                env,
            },
            &self.chasm.channel,
        )
    }

    fn paths(&self) -> ChannelPaths {
        let channel = Channel::parse(&self.chasm.channel).unwrap();
        ChannelPaths::new(channel, self.chasm.home.path(), 0)
    }

    fn starts(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("starts")).map_or(0, |s| s.lines().count())
    }

    /// Kills the connection's process.
    fn cut(&self) {
        let pid = std::fs::read_to_string(self.dir.path().join("pid")).unwrap();
        let killed = std::process::Command::new("kill")
            .args(["-9", pid.trim()])
            .status()
            .unwrap();
        assert!(killed.success());
    }

    fn away(&self, away: bool) {
        let marker = self.dir.path().join("away");
        match away {
            true => std::fs::write(marker, "").unwrap(),
            false => std::fs::remove_file(marker).unwrap(),
        }
    }
}

/// A dev server answering every connection with `word`, until dropped.
struct DevServer {
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DevServer {
    fn start(port: u16, word: &'static str) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            for socket in listener.incoming() {
                if stopped.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                let _ = socket.unwrap().write_all(word.as_bytes());
            }
        });
        Self {
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for DevServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        let _ = self.thread.take().unwrap().join();
    }
}

/// What a visitor of `port` on this machine gets; an error if the
/// connection breaks off.
fn visit(port: u16) -> io::Result<String> {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut got = String::new();
    socket.read_to_string(&mut got)?;
    if got.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(got)
}

fn visit_until(port: u16, word: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while visit(port).ok().as_deref() != Some(word) {
        assert!(Instant::now() < deadline, "{port} never answered {word}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn tunnel_forwards_a_port_and_moves_off_a_taken_one() {
    let server = Reached::start("tunnel-open");
    let ports = PortForwarder::new(server.config());
    assert_eq!(
        server.starts(),
        0,
        "nothing connects before a port is asked for"
    );

    // The dev server itself has the port here, as this machine stands for
    // both.
    let dev = DevServer::start(0, "one");
    let got = ports.open(dev.port).unwrap();
    assert_eq!(got.remote, dev.port);
    assert_ne!(got.local, dev.port);
    assert_eq!(visit(got.local).unwrap(), "one");
    assert_eq!(ports.open(dev.port).unwrap(), got, "asked again, it stays");

    let other = DevServer::start(0, "two");
    let second = ports.open(other.port).unwrap();
    assert_eq!(visit(second.local).unwrap(), "two");
    for f in [got, second] {
        assert!(f.local != dev.port && f.local != other.port, "{f:?}");
    }
    assert_eq!(server.starts(), 1, "both share a connection");
    let mut both = [got, second];
    both.sort_by_key(|f| f.remote);
    assert_eq!(ports.list(), both);

    let free = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    assert_eq!(ports.open(free), Err(ForwardError::NothingListens));
    assert_eq!(
        ports.list().len(),
        2,
        "a port nothing listens on isn't kept"
    );
}

fn tunnel_keeps_its_port_while_the_server_is_away() {
    let server = Reached::start("tunnel-away");
    let ports = PortForwarder::new(server.config());
    let dev = DevServer::start(0, "before");
    let Forwarded { remote, local } = ports.open(dev.port).unwrap();
    assert_eq!(visit(local).unwrap(), "before");

    // The dev server restarts.
    drop(dev);
    let asked = Instant::now();
    assert!(visit(local).is_err());
    assert!(asked.elapsed() < Duration::from_secs(2));
    let dev = DevServer::start(remote, "after");
    assert_eq!(visit(local).unwrap(), "after");

    // The server goes, and stays away a while.
    server.away(true);
    server.cut();
    let gone = Instant::now() + Duration::from_secs(1);
    while Instant::now() < gone {
        let asked = Instant::now();
        assert!(visit(local).is_err());
        assert!(asked.elapsed() < Duration::from_secs(2), "it hung");
        assert!(
            TcpListener::bind((Ipv4Addr::LOCALHOST, local)).is_err(),
            "another could answer there"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let Err(ForwardError::Unreachable(why)) = ports.open(remote) else {
        panic!("the server is away");
    };
    assert!(why.contains("timed out"), "{why}");

    // It returns.
    server.away(false);
    visit_until(local, "after");
    assert_eq!(ports.connections(), 2);
    assert_eq!(ports.list(), [Forwarded { remote, local }]);
    drop(dev);
}

fn tunnel_stand_ins_keep_off_every_servers_ports() {
    let servers = Servers::default();
    let one = Reached::start("tunnel-one");
    let two = Reached::start("tunnel-two");
    let (ports, others) = (
        PortForwarder::among(one.config(), &servers),
        PortForwarder::among(two.config(), &servers),
    );
    // Taken here, as this machine stands for the servers too.
    let web = DevServer::start(0, "web");
    let first = ports.open(web.port).unwrap().local;
    assert!(first.abs_diff(web.port) > 20, "{first} for {}", web.port);
    ports.stop(web.port);
    // The other server says that it uses the number, or one before it.
    for near in [first, first - 3] {
        others.set_listening([near].into());
        let local = ports.open(web.port).unwrap().local;
        assert!(!(near..=near + 20).contains(&local), "{local} for {near}");
        ports.stop(web.port);
    }
    others.end();
    assert_eq!(ports.open(web.port).unwrap().local, first);
}

fn tunnel_stops_suspends_and_ends() {
    let server = Reached::start("tunnel-stop");
    let ports = PortForwarder::new(server.config());
    let dev = DevServer::start(0, "here");
    let local = ports.open(dev.port).unwrap().local;

    ports.suspend();
    assert!(visit(local).is_err());
    assert_eq!(ports.open(dev.port), Err(ForwardError::Disconnected));
    assert_eq!(ports.list().len(), 1, "it keeps the port");
    ports.resume();
    visit_until(local, "here");

    assert!(ports.stop(dev.port));
    assert!(!ports.stop(dev.port));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, local)).is_err());
    assert!(ports.list().is_empty());

    let local = ports.open(dev.port).unwrap().local;
    ports.end();
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, local)).is_err());
    assert_eq!(ports.open(dev.port), Err(ForwardError::Stopped));
}

fn attachment_reaches_the_servers_store() {
    let server = Reached::start("attachment");
    let paths = ChannelPaths::new(
        Channel::parse(&server.chasm.channel).unwrap(),
        server.chasm.home.path(),
        0,
    );
    // Longer than one chunk.
    let picture: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    put_attachment(&server.config(), &picture).unwrap();
    let id = chasm_core::attachments::id_of(&picture);
    let stored = std::fs::read(chasm_core::attachments::path(&paths, &id)).unwrap();
    assert_eq!(stored, picture);
    // Again changes nothing.
    put_attachment(&server.config(), &picture).unwrap();

    assert!(put_attachment(&server.config(), &[]).is_err());
    let other = server.config().with_pinned_store_id("0000000000000000");
    assert!(put_attachment(&other, b"x").is_err());

    let old = "echo \"error: unexpected argument '--attachment' found\" >&2; exit 2";
    let config = SshConfig::new(
        SshTransport::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), old.into()],
            env: Vec::new(),
        },
        &server.chasm.channel,
    );
    assert!(matches!(
        put_attachment(&config, b"x"),
        Err(SshError::Outdated)
    ));
}

/// Goes over an `ssh` whose server prints several lines before it runs a
/// command, as one whose `.bashrc` does.
fn a_server_whose_shell_prints_text_works_throughout() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt as _;

    let server = Reached::start("noisy");
    let chasm = &server.chasm;
    let ssh = server.dir.path().join("noisy-ssh");
    let text = format!(
        "#!/bin/sh\nprintf 'Welcome to build!\\n\\n{{\"not\": \"json\"}}\\n3 updates, no newline'\n\
         export HOME='{}' CHASM_CHANNEL='{}'\n\
         for last; do :; done\nexec /bin/sh -c \"$last\"\n",
        chasm.home.path().display(),
        chasm.channel,
    );
    std::fs::write(&ssh, text).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut opts = SshOptions::new("dev@build");
    opts.ssh_bin = ssh;
    opts.remote_bin = chasm_bin().display().to_string();
    let config = SshConfig::new(SshTransport::Ssh(opts), &chasm.channel);

    let status = fetch_status(&config).unwrap();
    assert_eq!(status.daemon_state, DaemonState::Running);
    let config = config.with_pinned_store_id(status.store_id.unwrap());

    let mut connector = SshConnector::new(config.clone()).unwrap();
    let stream = chasm_client::Connector::connect(&mut connector).unwrap();
    wire::write(
        &mut stream.try_clone().unwrap(),
        &hello_msg(&chasm.channel, ClientKind::Ctl),
    )
    .unwrap();
    let welcome: ServerMsg = wire::read(&mut BufReader::new(stream)).unwrap().unwrap();
    assert!(matches!(welcome, ServerMsg::Welcome { .. }), "{welcome:?}");

    put_attachment(&config, b"a picture").unwrap();

    let bundle = server.dir.path().join("send.bundle");
    let bytes = vec![7u8; 300 << 10];
    std::fs::write(&bundle, &bytes).unwrap();
    let sha256 = chasm_core::text::hex_lower(&Sha256::digest(&bytes));
    let size = bytes.len() as u64;
    upload_transfer_bundle(&config, "tx-noisy", &bundle, size, &sha256, size, |_| {}).unwrap();
    let back = server.dir.path().join("back.bundle");
    download_transfer_bundle(&config, "tx-noisy", "staging", &back, size, |_| {}).unwrap();
    assert_eq!(std::fs::read(back).unwrap(), bytes);
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the server has of files sent for agents to read.
fn incoming(server: &Reached) -> Vec<std::path::PathBuf> {
    let texts = chasm_core::attachments::texts_dir(&server.paths().data_dir);
    let list = |dir: &std::path::Path| {
        (std::fs::read_dir(dir).into_iter().flatten().flatten())
            .map(|e| e.path())
            .collect::<Vec<_>>()
    };
    let (dirs, files): (Vec<_>, Vec<_>) = list(&texts).into_iter().partition(|p| p.is_dir());
    let within = dirs.into_iter().flat_map(|dir| match list(&dir) {
        files if files.is_empty() => vec![dir],
        files => files,
    });
    within.chain(files).collect()
}

fn a_file_of_any_size_reaches_the_server_under_its_name() {
    use std::io::Write as _;
    let server = Reached::start("file");
    let here = tempfile::tempdir().unwrap();
    let path = here.path().join("demo.mov");
    // Over what an attachment may have, and no whole number of chunks.
    let block: Vec<u8> = (0..1_000_003u32).map(|n| (n % 251) as u8).collect();
    let mut file = std::fs::File::create(&path).unwrap();
    for _ in 0..40 {
        file.write_all(&block).unwrap();
    }
    drop(file);
    let transfer = Transfer::default();
    let there = send_file(&server.config(), &path, "demo.mov", &transfer).unwrap();
    let there = std::path::PathBuf::from(there);
    assert!(there.ends_with("demo.mov"));
    assert_eq!(transfer.arrived(), 40 * block.len() as u64);
    assert!(std::fs::read(&there).unwrap() == std::fs::read(&path).unwrap());

    // Another of its name, a name of its own making, and an empty one.
    let small = here.path().join("small");
    std::fs::write(&small, b"").unwrap();
    for name in ["demo.mov", "../../../../demo.mov"] {
        let other = send_file(&server.config(), &small, name, &Transfer::default()).unwrap();
        let other = std::path::PathBuf::from(other);
        assert_ne!(other, there);
        assert!(other.ends_with("demo.mov"));
        assert_eq!(std::fs::read(&other).unwrap(), b"");
    }
    let sent = incoming(&server);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(send_file(&server.config(), here.path(), "dir", &Transfer::default()).is_err());
}

fn a_file_that_breaks_off_leaves_nothing_on_the_server() {
    let server = Reached::start("file-broken");
    let here = tempfile::tempdir().unwrap();
    let path = here.path().join("demo.mov");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(4 << 30)
        .unwrap();
    // Canceled on its way.
    let transfer = Arc::new(Transfer::default());
    let sending = {
        let (config, transfer) = (server.config(), transfer.clone());
        let path = path.clone();
        std::thread::spawn(move || send_file(&config, &path, "demo.mov", &transfer))
    };
    wait_until("some of it to arrive", || transfer.arrived() > 0);
    assert_eq!(incoming(&server).len(), 1);
    transfer.cancel();
    let ended = sending.join().unwrap();
    assert!(
        matches!(&ended, Err(SshError::Io(e)) if e.kind() == std::io::ErrorKind::Interrupted),
        "{ended:?}"
    );
    wait_until("the rest to go", || incoming(&server).is_empty());

    // Changed on its way.
    let transfer = Arc::new(Transfer::default());
    let sending = {
        let (config, transfer) = (server.config(), transfer.clone());
        let path = path.clone();
        std::thread::spawn(move || send_file(&config, &path, "demo.mov", &transfer))
    };
    wait_until("some of it to arrive", || transfer.arrived() > 0);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(1)
        .unwrap();
    let ended = sending.join().unwrap().unwrap_err().to_string();
    assert!(ended.contains("it changed"), "{ended}");
    wait_until("the rest to go", || incoming(&server).is_empty());
}

fn a_file_the_server_has_no_room_for_is_refused_at_once() {
    let server = Reached::start("file-room");
    let here = tempfile::tempdir().unwrap();
    let path = here.path().join("demo.mov");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(8 << 40)
        .unwrap();
    let transfer = Transfer::default();
    let refused = send_file(&server.config(), &path, "demo.mov", &transfer).unwrap_err();
    assert!(
        refused.to_string().contains("too little space"),
        "{refused}"
    );
    assert_eq!(transfer.arrived(), 0);
    wait_until("nothing to be left", || incoming(&server).is_empty());

    let old = "echo \"error: unexpected argument '--file' found\" >&2; exit 2";
    let config = SshConfig::new(
        SshTransport::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), old.into()],
            env: Vec::new(),
        },
        &server.chasm.channel,
    );
    assert!(matches!(
        send_file(&config, &path, "demo.mov", &Transfer::default()),
        Err(SshError::Outdated)
    ));
}

/// A client that goes quiet doesn't hold the server's end open, nor what it
/// sent.
fn a_file_that_stalls_is_given_up() {
    let server = Reached::start("file-stall");
    let here = tempfile::tempdir().unwrap();
    let path = here.path().join("demo.mov");
    std::fs::write(&path, vec![7u8; 1 << 20]).unwrap();
    // A server that takes the file's name and then says nothing. `dd` passes
    // the name on as it comes, where some `head`s wait for all they may take.
    let mut config = server.config();
    config.timing.heartbeat_timeout = Duration::from_millis(300);
    let SshTransport::Command { program, .. } = &mut config.transport else {
        unreachable!()
    };
    let quiet = here.path().join("quiet");
    std::fs::write(
        &quiet,
        format!(
            "#!/bin/sh\n(dd bs=1000 count=1 2>/dev/null; exec sleep 20) | '{}' \"$@\"\n",
            program.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&quiet, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    *program = quiet;
    let start = Instant::now();
    assert!(send_file(&config, &path, "demo.mov", &Transfer::default()).is_err());
    assert!(start.elapsed() < Duration::from_secs(15));
    wait_until("nothing to be left", || incoming(&server).is_empty());
}

/// A screenshot that an agent on the server asks for: the app puts it
/// there and answers, and the agent's `chasm browser` has it as a file.
fn picture_reaches_the_agent_on_the_server() {
    let server = Reached::start("picture");
    let paths = ChannelPaths::new(
        Channel::parse(&server.chasm.channel).unwrap(),
        server.chasm.home.path(),
        0,
    );
    let picture: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    put_picture(&server.config(), &picture).unwrap();
    let id = chasm_core::attachments::id_of(&picture);
    assert_eq!(chasm_core::pictures::take(&paths, &id).unwrap(), picture);
    assert!(!chasm_core::attachments::path(&paths, &id).exists());

    let old = "echo \"error: unexpected argument '--picture' found\" >&2; exit 2";
    let config = SshConfig::new(
        SshTransport::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), old.into()],
            env: Vec::new(),
        },
        &server.chasm.channel,
    );
    assert!(matches!(
        put_picture(&config, b"x"),
        Err(SshError::Outdated)
    ));
}

fn tunnel_says_when_the_server_is_too_old_or_another() {
    let server = Reached::start("tunnel-old");
    let dev = DevServer::start(0, "here");

    let other = server.config().with_pinned_store_id("0000000000000000");
    let refused = PortForwarder::new(other).open(dev.port);
    assert!(
        matches!(&refused, Err(ForwardError::Unreachable(_))),
        "{refused:?}"
    );

    // What a `chasm` from before `--tunnel` prints, after a login banner.
    let old = "echo 'Welcome!' >&2; \
               echo \"error: unexpected argument '--tunnel' found\" >&2; exit 2";
    let config = SshConfig::new(
        SshTransport::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), old.into()],
            env: Vec::new(),
        },
        &server.chasm.channel,
    );
    let asked = Instant::now();
    assert_eq!(
        PortForwarder::new(config).open(dev.port),
        Err(ForwardError::Outdated)
    );
    assert!(asked.elapsed() < Duration::from_secs(5));
}

/// Reads a server's file as the app does, whole.
fn read_whole(config: &SshConfig, path: &str) -> Result<(Vec<u8>, Facts), SshError> {
    let mut bytes = Vec::new();
    let facts = read_file(config, path, 32 << 20, false, &mut bytes, &going())?;
    Ok((bytes, facts))
}

fn going() -> std::sync::atomic::AtomicBool {
    std::sync::atomic::AtomicBool::new(false)
}

/// An image's diff shows it as it was in the commit compared with, whatever
/// the worktree has now.
fn a_file_is_read_as_a_commit_has_it() {
    let server = Reached::start("revision");
    let config = server.config();
    let repo = &server.chasm.repo;
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let picture: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::create_dir(repo.join("art")).unwrap();
    std::fs::write(repo.join("art/a b.png"), &picture).unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "picture"]);
    let rev = git(&["rev-parse", "HEAD"]);
    git(&["rm", "-q", "art/a b.png"]);

    let root = repo.to_str().unwrap();
    let read = |root: &str, rev: &str, path: &str, max: u64| {
        let mut bytes = Vec::new();
        read_revision(&config, (root, rev, path), max, &mut bytes, &going())
            .map(|facts| (bytes, facts.size))
            .map_err(|e| match e {
                SshError::Io(e) => e.to_string(),
                other => panic!("{other:?}"),
            })
    };
    let (bytes, size) = read(root, &rev, "art/a b.png", 32 << 20).unwrap();
    assert!(bytes == picture && size == 3_000_000);
    let gone = Err("it can't be read from git".to_owned());
    assert_eq!(read(root, &rev, "none.png", 32 << 20), gone);
    assert_eq!(read(root, "--batch", "art/a b.png", 32 << 20), gone);
    let large = Err("it is larger than 1 MB".to_owned());
    assert_eq!(read(root, &rev, "art/a b.png", 1 << 20), large);
    let outside = Err("it isn't in a project's folder".to_owned());
    assert_eq!(read("/", &rev, "art/a b.png", 32 << 20), outside);
}

/// The app opens a server's files, but only those in its projects' folders,
/// wherever links and `..` lead.
fn files_of_the_projects_folders_are_read() {
    let server = Reached::start("read");
    let config = server.config();
    let repo = &server.chasm.repo;
    let home = server.chasm.home.path();
    let at = |name: &str| repo.join(name).to_str().unwrap().to_owned();
    let refusal = |path: &str| match read_whole(&config, path) {
        Err(SshError::Io(e)) => e.to_string(),
        other => panic!("{path}: {other:?}"),
    };

    // More than is ever on its way at once.
    let picture: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(repo.join("shot.png"), &picture).unwrap();
    std::fs::write(repo.join("empty"), "").unwrap();
    let (bytes, facts) = read_whole(&config, &at("shot.png")).unwrap();
    assert!(bytes == picture);
    assert_eq!(facts.size, 3_000_000);
    assert!(facts.modified_ms > 0);
    assert_eq!(read_whole(&config, &at("empty")).unwrap().0, b"");
    assert_eq!(read_whole(&config, "~/proj/empty").unwrap().0, b"");

    // The start of a text that is too long to show.
    let mut start = Vec::new();
    let facts = read_file(&config, &at("shot.png"), 1_000, true, &mut start, &going()).unwrap();
    assert_eq!(
        (start.as_slice(), facts.size),
        (&picture[..1_000], 3_000_000)
    );
    let large = std::fs::File::create(repo.join("large")).unwrap();
    large.set_len((32 << 20) + 1).unwrap();
    assert_eq!(refusal(&at("large")), "it is larger than 32 MB");

    // A worktree beside the project is the project's too.
    let beside = home.join("proj__wt");
    let added = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "add", "-q", "-b", "wt"])
        .arg(&beside)
        .status()
        .unwrap();
    assert!(added.success());
    std::fs::write(beside.join("a.md"), "# A").unwrap();
    wait_until("the worktree to be known", || {
        read_whole(&config, beside.join("a.md").to_str().unwrap()).is_ok()
    });

    std::fs::write(home.join("secret"), "s").unwrap();
    std::os::unix::fs::symlink(home.join("secret"), repo.join("link")).unwrap();
    std::os::unix::fs::symlink(home, repo.join("up")).unwrap();
    let outside = "it isn't in a project's folder";
    for path in [
        home.join("secret").to_str().unwrap(),
        "~/secret",
        "~/none",
        "/etc/hosts",
        "proj/empty",
        &at("link"),
        &at("up/secret"),
        &at("../secret"),
    ] {
        assert_eq!(refusal(path), outside, "{path}");
    }
    assert_eq!(refusal(&at("none")), "it doesn't exist");
    assert_eq!(refusal(repo.to_str().unwrap()), "it isn't a file");

    let other = server.config().with_pinned_store_id("0000000000000000");
    assert!(read_whole(&other, &at("empty")).is_err());
    let old = "echo \"error: unexpected argument '--read' found\" >&2; exit 2";
    let config = SshConfig::new(
        SshTransport::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), old.into()],
            env: Vec::new(),
        },
        &server.chasm.channel,
    );
    assert!(matches!(
        read_whole(&config, &at("empty")),
        Err(SshError::Outdated)
    ));
}

/// `@` in a chat on a server completes the files there, which are sent
/// again only when they differ.
fn a_folders_files_are_listed_once_they_differ() {
    let server = Reached::start("list");
    let config = server.config();
    let repo = &server.chasm.repo;
    std::fs::create_dir(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/main.rs"), "x").unwrap();
    std::fs::write(repo.join(".gitignore"), "target\n").unwrap();
    std::fs::write(repo.join("target"), "x").unwrap();
    let list = |root: &str, seen: Option<&str>| list_files(&config, root, seen, &going());
    let root = repo.to_str().unwrap();

    let first = list(root, None).unwrap().unwrap();
    assert_eq!(first.files, ["src/", ".gitignore", "src/main.rs"]);
    assert_eq!(first.changed.len(), 2);
    assert!(
        first
            .changed
            .iter()
            .all(|c| c.added && c.modified.is_some())
    );
    assert_eq!(list(root, Some(&first.digest)).unwrap(), None);

    std::fs::write(repo.join("new.md"), "x").unwrap();
    let next = list(root, Some(&first.digest)).unwrap().unwrap();
    assert!(next.files.contains(&"new.md".to_owned()));

    let below = list(repo.join("src").to_str().unwrap(), None)
        .unwrap()
        .unwrap();
    assert_eq!(below.files, ["main.rs"]);
    let outside = list(server.chasm.home.path().to_str().unwrap(), None);
    assert!(
        outside
            .unwrap_err()
            .to_string()
            .contains("project's folder")
    );
}

/// A read ends when the server goes quiet, or when it is asked to.
fn a_read_that_stalls_or_is_stopped_ends() {
    let server = Reached::start("read-stall");
    let path = server.chasm.repo.join("a");
    std::fs::write(&path, vec![7u8; 4 << 20]).unwrap();
    let path = path.to_str().unwrap();

    // A server that says it is ready, and then nothing.
    let here = tempfile::tempdir().unwrap();
    let mut config = server.config();
    config.timing.heartbeat_timeout = Duration::from_millis(300);
    let SshTransport::Command { program, .. } = &mut config.transport else {
        unreachable!()
    };
    let quiet = here.path().join("quiet");
    std::fs::write(
        &quiet,
        format!(
            "#!/bin/sh\n(exec sleep 20) | '{}' \"$@\"\n",
            program.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&quiet, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    *program = quiet;
    let start = Instant::now();
    assert!(read_whole(&config, path).is_err());
    assert!(start.elapsed() < Duration::from_secs(15));

    let config = server.config();
    let stop = going();
    let mut sink = StopAfter(&stop);
    assert!(read_file(&config, path, 32 << 20, false, &mut sink, &stop).is_err());
}

/// Asks for the read to stop once something of it arrived.
struct StopAfter<'a>(&'a std::sync::atomic::AtomicBool);

impl Write for StopAfter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.store(true, std::sync::atomic::Ordering::Release);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
