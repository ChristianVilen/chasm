#![cfg(windows)]

#[test]
fn conpty_records_before_execution_and_drains_on_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let channel = format!("test-pty-{}", std::process::id());
    let session = "01JF0TESTSESSION000000000A";
    // The test timeout is shorter than ping's duration. Only an interrupt
    // that leaves the shell alive can reach the final echo in time.
    let script = "if exist child.json (ping.exe -n 30 127.0.0.1 & echo pty-tail & exit /b 0) \
                  else (exit /b 2)";
    let intent = serde_json::json!({
        "session_id": session, "run_id": "1", "kind": "Pty",
        "channel": channel, "run_token": session_dir::new_run_token().unwrap(),
        "argv": [std::env::var("COMSPEC").unwrap(), "/c", script],
        "cwd": dir
    });
    session_dir::write_json_atomic(dir, INTENT, &intent).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_chasm-shim"));
    chasm_core::os::detach(&mut command);
    let paths = ChannelPaths::for_channel(Channel::parse(&channel).unwrap()).unwrap();
    command
        .env(
            chasm_core::channel::LOCAL_APP_DATA_ENV,
            paths.data_dir.parent().unwrap().parent().unwrap(),
        )
        .env(chasm_core::channel::CHANNEL_ENV, &channel)
        .env("LOCALAPPDATA", dir);
    let mut shim = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .arg("--pty")
        .arg(dir)
        .spawn()
        .unwrap();
    use chasm_core::{
        channel::{Channel, ChannelPaths},
        ipc::IpcStream,
        os::Signal,
    };
    use chasm_shim_protocol::{
        Event, Features, Meta, PROTOCOL, Request, Role, read_msg, write_msg,
    };
    let socket = paths.shim_socket_path(session, "1").unwrap();
    until(|| dir.join(CHILD).exists() || shim.try_wait().unwrap().is_some());
    let mut pipe = IpcStream::connect(&socket).unwrap();
    pipe.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_msg(
        &mut pipe,
        &Request::Hello {
            protocol: PROTOCOL,
            channel,
            epoch: 1,
            role: Role::Controller,
            frames: false,
            session_id: Some(session.into()),
            run_id: None,
            features: Features::ALL,
        },
    )
    .unwrap();
    until(|| {
        let event = read_msg::<Event>(&mut pipe).unwrap().unwrap();
        matches!(event, Event::Meta(Meta::Fg { name }) if name.eq_ignore_ascii_case("ping.exe"))
    });
    let info: ChildInfo = session_dir::read_json(dir, CHILD).unwrap().unwrap();
    let ping = procs::run_members(&info)
        .unwrap()
        .into_iter()
        .find(|&pid| {
            chasm_run::sample::proc(pid).is_some_and(|p| p.name.eq_ignore_ascii_case("ping.exe"))
        })
        .unwrap();
    write_msg(
        &mut pipe,
        &Request::SendSignal {
            signal: Signal::Terminate,
            foreground: Some(ping),
        },
    )
    .unwrap();
    until(|| {
        matches!(
            read_msg::<Event>(&mut pipe).unwrap().unwrap(),
            Event::Refused {
                reason: chasm_shim_protocol::Refusal::Unavailable,
                ..
            }
        )
    });
    write_msg(
        &mut pipe,
        &Request::SendSignal {
            signal: Signal::Interrupt,
            foreground: Some(ping),
        },
    )
    .unwrap();
    until(|| shim.try_wait().unwrap().is_some());
    assert!(shim.wait().unwrap().success());
    let exit: session_dir::ExitInfo = session_dir::read_json(dir, session_dir::EXIT)
        .unwrap()
        .unwrap();
    assert_eq!(exit.status, Some(0));
    assert!(exit.final_offset > 0);
    let frame = fs::read(dir.join(session_dir::LAST_FRAME)).unwrap();
    let frame: chasm_shim_protocol::Frame = chasm_shim_protocol::read_msg(&mut frame.as_slice())
        .unwrap()
        .unwrap();
    assert!(frame.rows.iter().any(|(_, row)| {
        row.cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .contains("pty-tail")
    }));
}

use chasm_run::{
    procs,
    session_dir::{self, CHILD, ChildInfo, INTENT},
};
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

fn until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn batch_agent_is_recorded_and_its_job_dies_with_the_shim() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let script = dir.join("test agent.cmd");
    fs::write(&script, "@echo off\r\nif not exist child.json exit /b 2\r\necho %1\r\nping.exe -n 60 127.0.0.1 >nul\r\n").unwrap();
    let token = session_dir::new_run_token().unwrap();
    let channel = format!("test-job-{}", std::process::id());
    let intent = serde_json::json!({
        "session_id":"01JF0TESTSESSION000000000A","run_id":"1",
        "channel":channel,"run_token":token,
        "argv":[script,"safe & echo injected>bad"],"cwd":dir
    });
    session_dir::write_json_atomic(dir, INTENT, &intent).unwrap();
    let mut shim = Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
        .env(chasm_core::channel::CHANNEL_ENV, &channel)
        .arg("--agent")
        .arg(dir)
        .spawn()
        .unwrap();
    until(|| dir.join(CHILD).exists() || shim.try_wait().unwrap().is_some());
    let info: ChildInfo = session_dir::read_json(dir, CHILD).unwrap().unwrap();
    assert_eq!(chasm_run::sample::start_us(info.pid), Some(info.start_us));
    until(|| {
        procs::run_members(&info).unwrap().into_iter().any(|pid| {
            chasm_run::sample::proc(pid).is_some_and(|p| p.name.eq_ignore_ascii_case("ping.exe"))
        })
    });
    let members = procs::run_members(&info).unwrap();
    assert!(members.contains(&info.pid));
    assert!(!dir.join("bad").exists());
    let probed =
        procs::signal_leftovers(&token, None, None, info.start_us, &info.boot_uuid, 0).unwrap();
    assert!(probed.contains(&info.pid));
    assert!(procs::signal_group_with(&info, 0));
    assert!(procs::run_members(&info).unwrap().contains(&info.pid));
    shim.kill().unwrap();
    shim.wait().unwrap();
    until(|| {
        members
            .iter()
            .all(|&pid| !chasm_core::os::process_alive(pid as u32))
    });
    assert!(procs::run_members(&info).unwrap().is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn suspended_child_dies_even_before_run_job_assignment() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let hold = dir.join("held");
    let channel = format!("test-gate-{}", std::process::id());
    let intent = serde_json::json!({
        "session_id":"01JF0TESTSESSION000000000A","run_id":"1",
        "channel":channel,"run_token":session_dir::new_run_token().unwrap(),
        "argv":["cmd.exe","/d","/c","echo ran>ran"],"cwd":dir
    });
    session_dir::write_json_atomic(dir, INTENT, &intent).unwrap();
    let mut shim = Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
        .env(chasm_core::channel::CHANNEL_ENV, &channel)
        .env("CHASM_SHIM_TEST_HOLD_CHILD", &hold)
        .arg("--agent")
        .arg(dir)
        .spawn()
        .unwrap();
    until(|| hold.exists() || shim.try_wait().unwrap().is_some());
    let pid = fs::read_to_string(hold).unwrap().parse().unwrap();
    assert!(chasm_core::os::process_alive(pid));
    shim.kill().unwrap();
    shim.wait().unwrap();
    until(|| !chasm_core::os::process_alive(pid));
    assert!(!dir.join(CHILD).exists());
    assert!(!dir.join("ran").exists());
}
