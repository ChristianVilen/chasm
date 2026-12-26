//! The library in an app on a real simulator.
//!
//! `tests/live.sh` makes the device, installs the app and runs these, one at a
//! time. They need its environment, so an ordinary test run leaves them out.
#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use chasm_device_probe::{Raw, Unread, launch_env, library, read};
use serde_json::Value;

const APP: &str = "dev.chasm.probe-fixture";

/// The app, launched with the library.
struct App {
    pid: u32,
    log: PathBuf,
    dir: tempfile::TempDir,
}

fn setting(name: &str) -> String {
    std::env::var(name).expect("run these with tests/live.sh")
}

fn simctl(args: &[&str], env: &BTreeMap<String, String>) -> Result<String, String> {
    let output = Command::new("xcrun")
        .args(["simctl", "--set", &setting("CHASM_LIVE_SET")])
        .args(args)
        .envs(env.iter().map(|(k, v)| (format!("SIMCTL_CHILD_{k}"), v)))
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(String::from_utf8(output.stdout).unwrap().trim().to_owned()),
        false => Err(format!("simctl {args:?}: {output:?}")),
    }
}

#[track_caller]
fn wait_for<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(it) = found() {
            return it;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "no {what}");
        sleep(Duration::from_millis(50));
    }
}

impl App {
    fn launch(screen: &str, probed: bool) -> Self {
        // A socket's path has to be short.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let sockets = dir.path().join("s");
        std::fs::create_dir(&sockets).unwrap();
        let none = BTreeMap::new();
        let env = match probed {
            true => launch_env(&none, &library(dir.path()).unwrap(), &sockets),
            false => none.clone(),
        };
        let udid = setting("CHASM_LIVE_UDID");
        let container = simctl(&["get_app_container", &udid, APP, "data"], &none).unwrap();
        let log = PathBuf::from(container).join("Documents/log.jsonl");
        let _ = std::fs::remove_file(&log);
        let launch = [
            "launch",
            "--terminate-running-process",
            &udid,
            APP,
            "-screen",
            screen,
        ];
        // Right after a boot the system refuses for a while.
        let told = wait_for("launch", || simctl(&launch, &env).ok());
        let pid = told.rsplit(' ').next().unwrap().parse().unwrap();
        Self { pid, log, dir }
    }

    fn active(screen: &str) -> Self {
        Self::launch(screen, true).appeared()
    }

    fn appeared(self) -> Self {
        wait_for("screen", || self.events("active").pop());
        self
    }

    fn events(&self, kind: &str) -> Vec<Value> {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["e"] == kind)
            .collect()
    }

    fn read(&self) -> Result<Raw, Unread> {
        read(&self.dir.path().join("s"), self.pid)
    }
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn text_cut_inside_an_emoji_hides_nothing() {
    let raw = App::active("views").read().unwrap();
    let find = |text: &str| raw.views.iter().find(|v| v.text.as_deref() == Some(text));
    let cut = find("Cut \u{fffd}").expect("the view with the cut text");
    assert_eq!(find("Inside").unwrap().parent, Some(cut.view));
    assert!(find("Whole").is_some());
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn what_was_typed_is_not_told() {
    let raw = App::active("views").read().unwrap();
    let told = format!("{raw:?}");
    assert!(!told.contains("hunter"), "{told}");
    let field = raw
        .views
        .iter()
        .find(|v| v.id.as_deref() == Some("password"));
    assert_eq!(field.unwrap().text.as_deref(), Some("Password"));
    // Text that can't be edited is the app's own.
    assert!(
        raw.views
            .iter()
            .any(|v| v.text.as_deref() == Some("Printed"))
    );
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn views_are_freed_as_without_the_library() {
    let lives = |probed| {
        let app = App::launch("views", probed).appeared();
        (app.events("made"), app.events("coded"))
    };
    let (made, coded) = lives(true);
    assert_eq!((&made[0]["most"], &made[0]["left"]), (&1.into(), &0.into()));
    assert_eq!((made, coded), lives(false));
}

#[test]
#[ignore = "needs a simulator; run tests/live.sh"]
fn the_apps_crash_reporter_hears_nothing_of_the_reader() {
    for screen in ["traps", "throws"] {
        let app = App::active(screen);
        // It ends at that view, and the ones before it are told.
        let raw = app.read().unwrap();
        assert!(raw.cut && !raw.views.is_empty(), "{screen}");
        assert_eq!(app.events("reported"), [] as [Value; 0], "{screen}");
        // The app goes on.
        assert!(app.read().is_ok(), "{screen}");
    }
}
