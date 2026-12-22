use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chasm_client::{ConnState, Event, Incompatible};
use chasm_protocol::{DaemonPhase, Refusal};
use gpui::TestAppContext;

use super::*;

/// What the faked installation and new app did.
pub(crate) struct Fake {
    pub dir: tempfile::TempDir,
    pub installed: Arc<Mutex<String>>,
    pub fails: Arc<AtomicBool>,
    /// Whether each start was in front.
    pub starts: Arc<Mutex<Vec<bool>>>,
    pub quits: Arc<AtomicUsize>,
    pub front: bool,
}

impl Fake {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            installed: Arc::new(Mutex::new("new".to_owned())),
            fails: Arc::default(),
            starts: Arc::default(),
            quits: Arc::default(),
            front: false,
        }
    }

    pub fn setup(&self) -> Setup {
        let (installed, fails) = (self.installed.clone(), self.fails.clone());
        let (starts, quits) = (self.starts.clone(), self.quits.clone());
        let front = self.front;
        Setup {
            data_dir: self.dir.path().to_owned(),
            build_id: "old".to_owned(),
            supported: true,
            installed: Arc::new(move || Ok(installed.lock().unwrap().clone())),
            start: Arc::new(move |front| {
                starts.lock().unwrap().push(front);
                match fails.load(Ordering::Relaxed) {
                    true => bail!("no such app"),
                    false => Ok(()),
                }
            }),
            quit: Rc::new(move |_| {
                quits.fetch_add(1, Ordering::Relaxed);
            }),
            front: Rc::new(move |_| front),
        }
    }

    pub fn starts(&self) -> usize {
        self.starts.lock().unwrap().len()
    }

    pub fn quits(&self) -> usize {
        self.quits.load(Ordering::Relaxed)
    }
}

pub(crate) fn newer(build_id: &str) -> Refusal {
    Refusal::Protocol {
        min: chasm_protocol::PROTOCOL + 1,
        max: chasm_protocol::PROTOCOL + 1,
        build_id: build_id.to_owned(),
        build_seq: chasm_build::BUILD_SEQ + 1,
    }
}

pub(crate) fn refuse(refusal: Refusal, cx: &mut App) {
    let refused = ConnState::Incompatible(Incompatible::Refused(refusal));
    SyncHub::global(cx).update(cx, |hub, cx| {
        hub.apply_events(vec![Event::State(refused)], cx);
    });
}

pub(crate) fn connect(cx: &mut App) {
    SyncHub::global(cx).update(cx, |hub, cx| {
        hub.apply_events(
            vec![
                crate::sync::state::tests::welcome(DaemonPhase::Ready {}),
                Event::State(ConnState::Ready),
            ],
            cx,
        );
    });
}

fn start(fake: &Fake, cx: &mut TestAppContext) -> Entity<Relaunch> {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        Actions::init(cx);
        crate::kept::init(fake.dir.path(), cx);
        Relaunch::init(fake.setup(), cx)
    })
}

fn phase(relaunch: &Entity<Relaunch>, cx: &mut TestAppContext) -> Phase {
    relaunch.read_with(cx, |r, _| r.phase().clone())
}

fn wait(time: Duration, cx: &mut TestAppContext) {
    for _ in 0..time.as_millis().div_ceil(POLL.as_millis()) {
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn an_app_refused_by_a_newer_chasmd_restarts_itself(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let relaunch = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    assert_eq!(phase(&relaunch, cx), Phase::Updating);
    cx.run_until_parked();
    // Another app is in front, and stays there.
    assert_eq!(*fake.starts.lock().unwrap(), [false]);
    assert_eq!(fake.quits(), 1);
    let launch = take_launch(fake.dir.path()).expect("how to open");
    assert!(!launch.front && !launch.window);
    assert_eq!(take_launch(fake.dir.path()), None, "asked once");
}

#[gpui::test]
fn the_new_app_is_in_front_if_this_one_was(cx: &mut TestAppContext) {
    let fake = Fake {
        front: true,
        ..Fake::new()
    };
    start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    cx.run_until_parked();
    assert_eq!(*fake.starts.lock().unwrap(), [true]);
    assert!(take_launch(fake.dir.path()).unwrap().front);
    let args = |front| -> Vec<_> { open_command(front).get_args().map(OsString::from).collect() };
    assert_eq!(args(true), ["-n"]);
    assert_eq!(args(false), ["-n", "-g"]);
}

#[gpui::test]
fn other_refusals_never_restart_it(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let relaunch = start(&fake, cx);
    let older = Refusal::Protocol {
        min: chasm_protocol::PROTOCOL - 1,
        max: chasm_protocol::PROTOCOL - 1,
        build_id: "older".into(),
        build_seq: chasm_build::BUILD_SEQ.saturating_sub(1),
    };
    let channel = "other".to_owned();
    for refusal in [
        older,
        Refusal::UiLocked {},
        Refusal::WrongChannel { channel },
    ] {
        cx.update(|cx| refuse(refusal, cx));
        // Nor when asked, as only a restart into a newer build helps.
        relaunch.update(cx, |r, cx| r.restart(cx));
        wait(INSTALL_WAIT, cx);
        assert_eq!(phase(&relaunch, cx), Phase::Idle);
    }
    cx.update(connect);
    wait(INSTALL_WAIT, cx);
    assert_eq!((fake.starts(), fake.quits()), (0, 0));
}

#[gpui::test]
fn it_waits_for_the_installed_app_to_be_replaced(cx: &mut TestAppContext) {
    let fake = Fake::new();
    *fake.installed.lock().unwrap() = "old".into();
    let relaunch = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    wait(Duration::from_secs(3), cx);
    assert_eq!(phase(&relaunch, cx), Phase::Updating);
    assert_eq!(fake.starts(), 0, "still this build on disk");
    *fake.installed.lock().unwrap() = "new".into();
    wait(POLL, cx);
    assert_eq!((fake.starts(), fake.quits()), (1, 1));
}

#[gpui::test]
fn an_app_never_replaced_is_not_started_again(cx: &mut TestAppContext) {
    let fake = Fake::new();
    *fake.installed.lock().unwrap() = "old".into();
    let relaunch = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    wait(INSTALL_WAIT + POLL, cx);
    assert!(matches!(phase(&relaunch, cx), Phase::Failed(_)));
    assert_eq!(fake.starts(), 0);
}

#[gpui::test]
fn each_installed_build_is_tried_once(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let first = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    cx.run_until_parked();
    assert_eq!(fake.starts(), 1);
    drop(first);

    // The app it started is refused by the same chasmd.
    let second = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    wait(INSTALL_WAIT, cx);
    assert!(matches!(phase(&second, cx), Phase::Failed(_)));
    assert_eq!(fake.starts(), 1, "it doesn't loop");
    // The user may try again, and another install is tried on its own.
    second.update(cx, |r, cx| r.restart(cx));
    cx.run_until_parked();
    assert_eq!(fake.starts(), 2);
    drop(second);

    *fake.installed.lock().unwrap() = "newest".into();
    start(&fake, cx);
    cx.update(|cx| refuse(newer("newest"), cx));
    cx.run_until_parked();
    assert_eq!(fake.starts(), 3);
}

#[gpui::test]
fn a_new_app_that_does_not_start_leaves_this_one_and_says_so(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.fails.store(true, Ordering::Relaxed);
    let relaunch = start(&fake, cx);
    cx.update(|cx| refuse(newer("new"), cx));
    cx.run_until_parked();
    let Phase::Failed(why) = phase(&relaunch, cx) else {
        panic!("not failed");
    };
    assert!(why.contains("no such app"), "{why}");
    // Another refusal, as after a retry, starts nothing on its own.
    cx.update(|cx| refuse(newer("new"), cx));
    wait(INSTALL_WAIT, cx);
    assert_eq!((fake.starts(), fake.quits()), (1, 0));
    // Once chasmd takes the app again, nothing is left to say.
    cx.update(connect);
    cx.run_until_parked();
    assert_eq!(phase(&relaunch, cx), Phase::Idle);
}

#[gpui::test]
fn a_platform_that_cannot_restart_says_what_to_do(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let relaunch = cx.update(|cx| {
        SyncHub::init_offline(cx);
        let supported = false;
        Relaunch::init(
            Setup {
                supported,
                ..fake.setup()
            },
            cx,
        )
    });
    cx.update(|cx| refuse(newer("new"), cx));
    relaunch.update(cx, |r, cx| r.restart(cx));
    cx.run_until_parked();
    let Phase::Failed(why) = phase(&relaunch, cx) else {
        panic!("not failed");
    };
    assert!(why.contains("Quit Chasm and open it again"), "{why}");
    assert_eq!(fake.starts(), 0);
}

#[test]
fn a_launch_of_long_ago_is_not_this_ones() {
    let dir = tempfile::tempdir().unwrap();
    let record = Record {
        attempted: Some("1:new".into()),
        launch: Some(Launch {
            front: false,
            window: true,
            at_ms: chasm_update::now_ms() - LAUNCH_AGE_MS - 1000,
        }),
    };
    record.write(dir.path()).unwrap();
    assert_eq!(take_launch(dir.path()), None);
    assert_eq!(
        Record::read(dir.path()).attempted.as_deref(),
        Some("1:new"),
        "the build stays tried"
    );
}

/// Drafts of a remote host aren't kept on disk, so the restart flushes them,
/// waits up to IMPORT_WAIT, holds with a banner if they are still unsaved
/// (e.g. server offline), and proceeds once cleared.
#[gpui::test]
fn it_waits_for_drafts_on_remote_hosts_and_holds_until_saved(cx: &mut TestAppContext) {
    use crate::hosts::{HostId, ServerId, ServerRecord};

    let fake = Fake::new();
    let relaunch = start(&fake, cx);
    let server = ServerId::parse("srv-build").unwrap();
    let session = format!("{:026}", 7).parse().unwrap();
    let actions = cx.update(|cx| {
        let registry = HostRegistry::global(cx);
        let record = ServerRecord::new(server.clone(), "build", "build.lan", "store", "stable");
        registry.update(cx, |r, cx| r.attach_remote_offline(record, cx).unwrap());
        let host = registry.read(cx).get(&HostId::Remote(server)).unwrap();
        let empty = chasm_protocol::Draft {
            text: String::new(),
            attachments: Vec::new(),
            rev: chasm_protocol::DraftRev(1),
        };
        host.actions().update(cx, |a, cx| {
            a.live_draft(session, &empty, cx);
            a.edited(session, "half a thought", cx);
        });
        host.actions().clone()
    });
    cx.update(|cx| refuse(newer("new"), cx));
    wait(POLL * 4, cx);
    assert_eq!(phase(&relaunch, cx), Phase::Updating);
    assert_eq!((fake.starts(), fake.quits()), (0, 0));

    // Once IMPORT_WAIT elapses with the remote draft still unsaved, hold
    // instead of silently discarding it.
    wait(IMPORT_WAIT, cx);
    assert_eq!(
        phase(&relaunch, cx),
        Phase::Held("your drafts on other servers are saved")
    );
    assert_eq!((fake.starts(), fake.quits()), (0, 0));

    actions.update(cx, |a, _| a.forget(session));
    wait(POLL * 2, cx);
    assert_eq!((fake.starts(), fake.quits()), (1, 1));
}
