#![cfg(target_os = "macos")]

//! The shim on a real simulator. Not run by default: start a simulator of
//! your own and name it.
//!
//! `CHASM_LIVE_UDID=... RROUTE=0 scripts/nextest -p chasm-device-shim --test live --run-ignored ignored-only`

// Most of it is for the scripted device.
#[allow(dead_code)]
mod common;

use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use chasm_device_protocol::run::{self, BackendIntent, Limits};
use chasm_device_protocol::*;
use common::*;

/// The processes that read the log of simulator `udid`.
fn log_readers(udid: &str) -> Vec<String> {
    let out = Command::new("/bin/ps")
        .args(["-axo", "pid=,args="])
        .output()
        .unwrap();
    // Not the script that starts it.
    let is_reader = |line: &&str| {
        line.contains(udid) && line.contains("simctl spawn") && !line.contains("/bin/sh")
    };
    let all = String::from_utf8_lossy(&out.stdout);
    all.lines().filter(is_reader).map(str::to_owned).collect()
}

fn wait_readers(udid: &str, count: usize) {
    /// A restarted shim first says what the device was, and takes its time
    /// to connect to it on a busy Mac.
    const SLOW: Duration = Duration::from_secs(90);
    let end = Instant::now() + SLOW;
    loop {
        let found = log_readers(udid);
        if found.len() == count {
            return;
        }
        assert!(Instant::now() < end, "not {count}: {found:#?}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "needs a simulator of your own"]
fn the_log_reader_ends_with_its_shim() {
    let udid = std::env::var("CHASM_LIVE_UDID").expect("names the simulator");
    let backend = BackendIntent::IosSimulator {
        udid: udid.clone(),
        device_set: None,
    };
    let tmp = tempfile::tempdir().unwrap();
    let mut run = Run::start_on(backend, tmp, Limits::default(), run::user_away_ms());
    let logs = |state: &DeviceState| state.capabilities.logs == Availability::Available;
    run.wait_state(logs);
    wait_readers(&udid, 1);
    run.kill();
    wait_readers(&udid, 0);
    run.restart();
    run.wait_state(logs);
    wait_readers(&udid, 1);
    let (mut daemon, _) = run.connect(Role::Daemon, 1);
    daemon.send(&Request::Shutdown {});
    run.wait_exit();
    wait_readers(&udid, 0);
}
