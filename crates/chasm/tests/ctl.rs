use std::process::{Command, Output};

fn ctl_channel(channel: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chasm"));
    cmd.args(["ctl", "channel"]);
    match channel {
        Some(channel) => cmd.env("CHASM_CHANNEL", channel),
        None => cmd.env_remove("CHASM_CHANNEL"),
    };
    cmd.output().unwrap()
}

#[test]
fn prints_overridden_channel_and_paths() {
    let out = ctl_channel(Some("test-ctl"));
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let uid = current_uid();
    assert!(stdout.contains("channel=test-ctl\n"), "{stdout}");
    assert!(
        stdout.contains("/Library/Application Support/chasm/test-ctl\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("runtime_dir=/tmp/chasm-{uid}/test-ctl\n")),
        "{stdout}"
    );
}

#[test]
fn default_channel_is_dev_in_debug_builds() {
    let out = ctl_channel(None);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let expected = if cfg!(debug_assertions) {
        "channel=dev-"
    } else {
        "channel=stable\n"
    };
    assert!(stdout.starts_with(expected), "{stdout}");
}

#[test]
fn rejects_invalid_channel() {
    let out = ctl_channel(Some("../escape"));
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("invalid channel"), "{stderr}");
}

fn current_uid() -> String {
    let out = Command::new("id").arg("-u").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
