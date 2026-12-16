#![cfg(windows)]

#[test]
fn unsupported_terminals_leave_the_session_untouched() {
    let mode = "--pty";
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
        .arg(mode)
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("{mode} is not supported on Windows yet")),
        "{stderr}"
    );
    assert!(dir.path().read_dir().unwrap().next().is_none());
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
    let intent = serde_json::json!({
        "session_id":"01JF0TESTSESSION000000000A","run_id":"1",
        "channel":format!("test-job-{}",std::process::id()),"run_token":token,
        "argv":[script,"safe & echo injected>bad"],"cwd":dir
    });
    session_dir::write_json_atomic(dir, INTENT, &intent).unwrap();
    let mut shim = Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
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
    let probed = procs::signal_leftovers(&token, None, info.start_us, &info.boot_uuid, 0).unwrap();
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
    let intent = serde_json::json!({
        "session_id":"01JF0TESTSESSION000000000A","run_id":"1",
        "channel":format!("test-gate-{}",std::process::id()),"run_token":session_dir::new_run_token().unwrap(),
        "argv":["cmd.exe","/d","/c","echo ran>ran"],"cwd":dir
    });
    session_dir::write_json_atomic(dir, INTENT, &intent).unwrap();
    let mut shim = Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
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
