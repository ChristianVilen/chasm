#![cfg(unix)]
//! `chasm config` reads the file named by `CHASM_CONFIG` for its channel.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod support;

use support::chasm_bin;

fn chasm_config(file: &Path, args: &[&str]) -> Output {
    Command::new(chasm_bin())
        .arg("config")
        .args(args)
        .env("CHASM_CHANNEL", "test-config")
        .env("CHASM_CONFIG", file)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn path_prints_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yaml");
    let out = chasm_config(&file, &["path"]);
    assert!(out.status.success());
    assert_eq!(stdout(&out), format!("{}\n", file.display()));
}

#[test]
fn check_prints_problems_and_fails_on_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yaml");
    let shown = file.display();

    let out = chasm_config(&file, &["check"]);
    assert!(out.status.success());
    assert_eq!(
        stdout(&out),
        format!("{shown}: no such file; every setting has its default\n")
    );

    fs::write(&file, "editr: zed\n").unwrap();
    let out = chasm_config(&file, &["check"]);
    assert!(out.status.success(), "a warning isn't an error");
    assert_eq!(
        stdout(&out),
        format!("{shown}:1: warning: editr: unknown key\n")
    );

    fs::write(&file, "retention:\n  keep: soon\n").unwrap();
    let out = chasm_config(&file, &["check"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stdout(&out),
        format!(
            "{shown}:2: retention.keep: expected a duration like 7d, 10m or 30s, not \"soon\"\n"
        )
    );
}

/// chasmd counts the rows a profile the checked file lacks owns.
#[test]
fn check_and_edit_warn_of_rows_owned_by_a_profile_the_file_lacks() {
    let chasm = support::Chasm::prepare("owners", 0);
    let file = chasm.home.path().join("config.yaml");
    fs::write(&file, "profiles:\n  work: {}\n  gone: {}\n").unwrap();
    let run = |args: &[&str]| {
        chasm
            .command(args)
            .env("CHASM_CONFIG", &file)
            .env_remove("VISUAL")
            .env("EDITOR", "true")
            .output()
            .unwrap()
    };
    let notes = chasm.home.path().join("notes");
    fs::create_dir(&notes).unwrap();
    for args in [
        &["ctl", "start"][..],
        &["ctl", "profile", "place", notes.to_str().unwrap(), "gone"],
    ] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", support::text(&out));
    }
    fs::write(&file, "profiles:\n  work: {}\n").unwrap();
    for args in [&["config", "check"][..], &["config", "edit"]] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: a warning isn't an error");
        let text = stdout(&out);
        assert!(
            text.contains("warning: ") && text.contains("gone"),
            "{args:?}: {text}"
        );
    }
}

#[test]
fn show_annotates_each_setting_with_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yaml");
    fs::write(
        &file,
        "editor: zed\nchannels:\n  test-config:\n    retention: { keep: 1h }\n",
    )
    .unwrap();
    let out = chasm_config(&file, &["show"]);
    assert!(out.status.success());
    let text = stdout(&out);
    let line = |key: &str| {
        text.lines()
            .find(|l| l.starts_with(&format!("{key} ")))
            .unwrap_or_else(|| panic!("{key} in {text}"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(line("editor"), "editor zed # file");
    assert_eq!(
        line("retention.keep"),
        "retention.keep 1h # channels.test-config"
    );
    assert_eq!(
        line("retention.prune_every"),
        "retention.prune_every 10m # default"
    );

    fs::write(&file, "editor: [\n").unwrap();
    let out = chasm_config(&file, &["show"]);
    assert!(!out.status.success());
}
