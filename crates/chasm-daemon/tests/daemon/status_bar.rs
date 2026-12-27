//! The user's status bar items against a real chasmd: their programs, what
//! a client holding the topic gets, and what it can do to them.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use chasm_client::{TopicHandle, View};
use chasm_model::config::{BarEntry, BarMove, BarPart, BarSide};
use chasm_model::status_bar::{Focus, words};
use chasm_protocol::{
    ActResult, Action, ClientKind, Rejection, StatusItemAct, StatusItemRow, StatusItemState, Topic,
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

fn arrange(entry: &str, to: BarMove) -> Action {
    Action::ArrangeStatusBar {
        entry: entry.parse().unwrap(),
        to,
    }
}

#[test]
fn an_item_is_shown_clicked_moved_and_removed() {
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
    let show = || arrange("disk.sh", BarMove::Show { side: None });
    assert_eq!(app.act(show()), not_found);

    // The folder comes after the client, and a program there runs once it
    // is put in the bar.
    save(&live, "disk.sh", &program("81%"));
    let is_off = |app: &App| {
        row(app, handle, "disk.sh").is_some_and(|row| row.state == StatusItemState::Off {})
    };
    app.wait("the item", is_off);
    let config = || fs::read_to_string(live.env.config_path()).unwrap();
    let done = |acked: ActResult| assert!(matches!(acked, ActResult::Done { .. }), "{acked:?}");
    done(app.act(show()));
    let listed = "# mine\neditor: zed\nstatus_bar:\n  \
                  left: [connection, agents, memory, pull_request, disk.sh]\n";
    assert_eq!(config(), listed);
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
    // Moved, it runs on.
    let to = BarMove::To {
        side: BarSide::Right,
        before: Some(BarEntry::Part(BarPart::Usage)),
    };
    done(app.act(arrange("disk.sh", to)));
    let moved = "# mine\neditor: zed\nstatus_bar:\n  \
                 left: [connection, agents, memory, pull_request]\n  \
                 right: [update, disk.sh, usage]\n";
    assert_eq!(config(), moved);
    assert!(old.iter().all(|pid| support::alive(*pid)));
    done(app.act(arrange("disk.sh", BarMove::Hide {})));
    assert_eq!(config(), "# mine\neditor: zed\n");
    app.wait("it to be off", is_off);
    wait_gone(old);
    assert!(matches!(
        app.act(click()),
        ActResult::Rejected {
            reason: Rejection::BadStatusItem { .. }
        }
    ));
    // One of Chasm's own, and by hand in the config file.
    done(app.act(arrange("memory", BarMove::Hide {})));
    let without = "# mine\neditor: zed\nstatus_bar:\n  left: [connection, agents, pull_request]\n";
    assert_eq!(config(), without);
    (live.env).write_config("status_bar:\n  right: [disk.sh, gone.py]\n");
    wait_shows(&mut app, handle, "disk.sh", "81%");

    let old = pids(&live);
    let removed = app.act(act(StatusItemAct::Remove {}));
    assert!(matches!(removed, ActResult::Done { .. }), "{removed:?}");
    app.wait("it to go", |app| row(app, handle, "disk.sh").is_none());
    assert!(trash.join("disk.sh").exists());
    assert_eq!(config(), "status_bar:\n  right: [gone.py]\n");
    wait_gone(old);
    // One whose program is gone can still leave the bar.
    done(app.act(arrange("gone.py", BarMove::Hide {})));
    assert_eq!(config(), "status_bar:\n  right: []\n");
}

#[test]
fn the_focus_is_the_app_s_and_no_other_client_s() {
    let live = Live::new(&[]);
    let asks = "echo '{\"focus\": true, \"bar\": [\"ready\"]}'\n\
                while read -r line; do echo \"$line\" >> ../heard\n\
                echo '{\"bar\": [\"told\"]}'; done";
    save(&live, "asks.sh", asks);
    live.env.write_config("status_bar: { left: [asks.sh] }\n");
    let focus = |project: &str| Focus {
        project: Some(project.to_owned()),
        ..Focus::default()
    };
    let mut cli = App::with_kind(&live, ClientKind::Ctl);
    let handle = cli.subscribe(Topic::StatusBar {});
    wait_shows(&mut cli, handle, "asks.sh", "ready");
    cli.client.status_focus(focus("cli"));
    // Answered after what was sent before.
    let gone = Action::StatusItem {
        file: "gone.sh".to_owned(),
        act: StatusItemAct::Restart {},
    };
    cli.act(gone);
    let mut app = App::new(&live);
    app.client.status_focus(focus("app"));
    let handle = app.subscribe(Topic::StatusBar {});
    wait_shows(&mut app, handle, "asks.sh", "told");
    let heard = fs::read_to_string(live.env.home.path().join("heard")).unwrap();
    let told = r#"{"focus":{"project":"app","path":null,"worktree":null,"branch":null}}"#;
    assert_eq!(heard.trim(), told);
}

/// A program that has to be killed is gone by the time chasmd is, so the
/// next chasmd never runs a second one beside it.
#[test]
fn programs_end_before_chasmd_does() {
    let mut live = Live::new(&[]);
    let deaf = format!("trap '' TERM\n{}\nwhile :; do sleep 1; done", program("up"));
    save(&live, "deaf.sh", &deaf);
    live.env.write_config("status_bar: { left: [deaf.sh] }\n");
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::StatusBar {});
    wait_shows(&mut app, handle, "deaf.sh", "up");
    let first = pids(&live);
    live.ctl(chasm_daemon::ctl::Request::Shutdown);
    live.wait_exit();
    assert!(!first.iter().any(|pid| support::alive(*pid)));

    // SIGTERM, as at a logout.
    save(&live, "deaf.sh", &program("up"));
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
