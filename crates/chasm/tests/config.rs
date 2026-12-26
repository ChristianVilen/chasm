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

/// Runs `chasm` in `dir`, where `config.yaml` is its config file.
fn chasm_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(chasm_bin())
        .args(args)
        .env("CHASM_CHANNEL", "test-config")
        .env("CHASM_CONFIG", dir.join("config.yaml"))
        .current_dir(dir)
        .output()
        .unwrap()
}

const DEVICES_ON: &str = "devices:\n  enabled: true\n";

#[test]
fn an_app_is_built_only_with_devices_on() {
    let dir = tempfile::tempdir().unwrap();
    let error = || {
        let out = chasm_in(dir.path(), &["device", "build"]);
        assert!(!out.status.success());
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(error().contains("devices.enabled"), "{}", error());
    // Then there is nothing to build here.
    fs::write(dir.path().join("config.yaml"), DEVICES_ON).unwrap();
    assert!(!error().contains("devices.enabled"), "{}", error());
}

#[test]
fn the_device_guide_says_that_devices_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let guide = || stdout(&chasm_in(dir.path(), &["skill", "device"]));
    assert!(guide().contains("devices.enabled"));
    assert!(!guide().contains("chasm device launch"));
    fs::write(dir.path().join("config.yaml"), DEVICES_ON).unwrap();
    assert!(guide().contains("chasm device launch"));
}

/// The rows of the project's own `devices` settings.
fn project_rows(shown: &str) -> Vec<&str> {
    let user = |l: &&str| l.contains("devices.enabled") || l.contains("devices.max");
    (shown.lines())
        .filter(|l| l.contains("devices.") && !user(l))
        .collect()
}

#[test]
fn a_projects_device_settings_show_once_devices_are_on_or_they_are_set() {
    let dir = tempfile::tempdir().unwrap();
    let git = Command::new("git").arg("init").arg(dir.path()).output();
    assert!(git.unwrap().status.success());
    let shown = || stdout(&chasm_in(dir.path(), &["config", "show", "--project"]));
    assert!(shown().contains("ci.notify_success"));
    assert!(project_rows(&shown()).is_empty(), "{}", shown());
    let settings = dir.path().join(".chasm.yaml");
    for (key, value) in [
        ("slim", "false"),
        ("keep", "[push]"),
        ("probe", "false"),
        ("exact_lines", "true"),
    ] {
        fs::write(&settings, format!("devices:\n  {key}: {value}\n")).unwrap();
        let shown = shown();
        let rows = project_rows(&shown);
        assert_eq!(rows.len(), 1, "{shown}");
        assert!(rows[0].contains(&format!("devices.{key}")), "{shown}");
        assert!(rows[0].contains(value), "{shown}");
    }
    fs::remove_file(&settings).unwrap();
    fs::write(dir.path().join("config.yaml"), DEVICES_ON).unwrap();
    for key in ["slim", "keep", "probe", "exact_lines"] {
        let key = format!("devices.{key}");
        assert!(shown().contains(&key), "{key}: {}", shown());
    }
}

#[test]
fn import_is_exclusive_and_project_inspection_never_runs_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
    let run = |args: &[&str]| {
        Command::new(chasm_bin())
            .arg("config")
            .args(args)
            .current_dir(dir)
            .env("HOME", dir)
            .env("CHASM_CHANNEL", "test-config")
            .env("XDG_CONFIG_HOME", dir)
            .env("CHASM_CONFIG", dir.join("personal"))
            .output()
            .unwrap()
    };
    let legacy = dir.join(".workmux.yaml");
    let native = dir.join(".chasm.yaml");
    let text = "post_create: ['touch ran', 'echo $WM_HANDLE']\nworktree_prefix: personal\n";
    fs::write(&legacy, text).unwrap();
    assert!(stdout(&run(&["import", "workmux"])).contains("CHASM_HANDLE"));
    assert!(!native.exists());
    let write = || run(&["import", "workmux", "--write"]);
    let out = write();
    assert!(out.status.success(), "{out:?}");
    assert!(!fs::read_to_string(&native).unwrap().contains("personal"));
    assert!(stdout(&run(&["show", "--project"])).contains(".chasm.yaml"));
    assert!(run(&["check", "--project"]).status.success());
    fs::write(&native, "ci: {notify_success: yes}").unwrap();
    assert!(!run(&["check", "--project"]).status.success());
    assert!(!write().status.success());
    assert_eq!(
        fs::read_to_string(&native).unwrap(),
        "ci: {notify_success: yes}"
    );
    assert_eq!(fs::read_to_string(&legacy).unwrap(), text);
    fs::remove_file(&native).unwrap();
    fs::write(legacy, "merge_strategy: squash").unwrap();
    assert!(!write().status.success());
    assert!(!native.exists() && !dir.join("ran").exists());
}
