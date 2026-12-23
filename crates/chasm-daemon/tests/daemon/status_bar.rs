//! The user's status bar items against a real chasmd: their programs, what
//! a client holding the topic gets, and what it can do to them.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use chasm_client::{TopicHandle, View};
use chasm_model::status_bar::words;
use chasm_protocol::{
    ActResult, Action, Rejection, StatusItemAct, StatusItemRow, StatusItemState, Topic,
};
use support::app::App;
use support::live::Live;

fn folder(live: &Live) -> PathBuf {
    live.env.home.path().join("statusbar")
}

fn save(live: &Live, file: &str, text: &str) {
    let temp = live.env.home.path().join("saving");
    fs::create_dir_all(folder(live)).unwrap();
    fs::write(&temp, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(&temp, folder(live).join(file)).unwrap();
}

/// Shows `text`, and each click after it.
fn program(text: &str) -> String {
    format!(
        "sleep 600 & echo $! > ../child\necho $$ > ../pid\necho '{{\"bar\": [\"{text}\"]}}'\n\
         while read -r line; do echo '{{\"bar\": [\"clicked\"]}}'; done"
    )
}

fn row(app: &App, handle: TopicHandle, file: &str) -> Option<StatusItemRow> {
    match &app.store.get(handle)?.view {
        View::StatusBar(items) => items.get(file).cloned(),
        _ => None,
    }
}

fn wait_shows(app: &mut App, handle: TopicHandle, file: &str, text: &str) {
    app.wait(text, |app| {
        let picture = row(app, handle, file).and_then(|row| row.picture);
        picture.is_some_and(|picture| words(&picture.bar) == text)
    });
}

fn pids(live: &Live) -> [i32; 2] {
    ["pid", "child"].map(|name| {
        let text = fs::read_to_string(live.env.home.path().join(name)).unwrap();
        text.trim().parse().unwrap()
    })
}

fn wait_gone(pids: [i32; 2]) {
    support::wait_until("the program and what it started to end", || {
        !pids.iter().any(|pid| support::alive(*pid))
    });
}

#[test]
fn an_item_is_shown_clicked_switched_and_removed() {
    let mut live = Live::with_config(&[], &[], "# mine\neditor: zed\n");
    let trash = live.env.home.path().join("trash");
    fs::create_dir(&trash).unwrap();
    live.kill9();
    live.os_vars
        .push(("CHASM_TEST_TRASH", trash.clone().into_os_string()));
    live.start();
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::StatusBar {});
    app.wait("the topic", |app| app.store.get(handle).is_some());
    let act = |act: StatusItemAct| Action::StatusItem {
        file: "disk.sh".to_owned(),
        act,
    };
    let not_found = ActResult::Rejected {
        reason: Rejection::NotFound {},
    };
    assert_eq!(app.act(act(StatusItemAct::Restart {})), not_found);

    // The folder comes after the client.
    save(&live, "disk.sh", &program("81%"));
    wait_shows(&mut app, handle, "disk.sh", "81%");
    let click = || act(StatusItemAct::Click { id: "more".into() });
    assert!(matches!(app.act(click()), ActResult::Done { .. }));
    wait_shows(&mut app, handle, "disk.sh", "clicked");

    let old = pids(&live);
    assert!(matches!(
        app.act(act(StatusItemAct::Restart {})),
        ActResult::Done { .. }
    ));
    wait_shows(&mut app, handle, "disk.sh", "81%");
    wait_gone(old);

    let old = pids(&live);
    let off = app.act(act(StatusItemAct::Switch { on: false }));
    assert!(matches!(off, ActResult::Done { .. }), "{off:?}");
    let config = || fs::read_to_string(live.env.config_path()).unwrap();
    assert_eq!(
        config(),
        "# mine\neditor: zed\nstatus_bar:\n  off: [disk.sh]\n"
    );
    app.wait("it to be off", |app| {
        row(app, handle, "disk.sh").is_some_and(|row| row.state == StatusItemState::Off {})
    });
    wait_gone(old);
    assert!(matches!(
        app.act(click()),
        ActResult::Rejected {
            reason: Rejection::BadStatusItem { .. }
        }
    ));
    app.act(act(StatusItemAct::Switch { on: true }));
    assert_eq!(config(), "# mine\neditor: zed\n");
    wait_shows(&mut app, handle, "disk.sh", "81%");

    // By hand in the config file, too.
    live.env.write_config("status_bar:\n  off: [disk.sh]\n");
    app.wait("it to be off", |app| {
        row(app, handle, "disk.sh").is_some_and(|row| row.state == StatusItemState::Off {})
    });
    live.env.write_config("status_bar:\n  off: [gone.py]\n");
    wait_shows(&mut app, handle, "disk.sh", "81%");

    let old = pids(&live);
    let removed = app.act(act(StatusItemAct::Remove {}));
    assert!(matches!(removed, ActResult::Done { .. }), "{removed:?}");
    app.wait("it to go", |app| row(app, handle, "disk.sh").is_none());
    assert!(trash.join("disk.sh").exists());
    assert_eq!(config(), "status_bar:\n  off: [gone.py]\n");
    wait_gone(old);
}

/// A program that has to be killed is gone by the time chasmd is, so the
/// next chasmd never runs a second one beside it.
#[test]
fn programs_end_before_chasmd_does() {
    let mut live = Live::new(&[]);
    let deaf = format!("trap '' TERM\n{}\nwhile :; do sleep 1; done", program("up"));
    save(&live, "deaf.sh", &deaf);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::StatusBar {});
    wait_shows(&mut app, handle, "deaf.sh", "up");
    let first = pids(&live);
    live.ctl(chasm_daemon::ctl::Request::Shutdown);
    live.wait_exit();
    assert!(!first.iter().any(|pid| support::alive(*pid)));

    // SIGTERM, as at a logout.
    fs::remove_file(live.env.home.path().join("pid")).unwrap();
    live.start();
    let pid = live.env.home.path().join("pid");
    app.wait("the next program", |_| pid.exists());
    wait_shows(&mut app, handle, "deaf.sh", "up");
    let second = pids(&live);
    let chasmd = live.chasmd.as_ref().unwrap().id() as i32;
    // SAFETY: no preconditions.
    unsafe { libc::kill(chasmd, libc::SIGTERM) };
    live.wait_exit();
    assert!(!second.iter().any(|pid| support::alive(*pid)));
}
