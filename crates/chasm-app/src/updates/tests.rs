use std::cell::Cell;
use std::rc::Rc;

use chasm_update::{Error, Target};
use gpui::{KeyBinding, TestAppContext, VisualTestContext};

use super::sheet::{Closed, UpdateSheet};
use super::*;

/// Three releases after 0.2.1, their entries out of group order.
const CHANGELOG: &str = "# Changelog

## Unreleased

## v0.4.0 (2027-01-25)

- Fix: The file picker lists a file once.
- New: **Merge from the sidebar.** Press `⇧⌘M` or run `chasm merge`.
- Breaking: `chasm terminal create --command` runs through your login shell.
- UX: Agent banners name the agent.
- Perf: A long chat opens at its latest message.
- Changed: `notifications.sound` takes a sound per kind.

## v0.3.0 (2027-01-11)

- New: Browser pane.
- Fix: Stopping a turn early no longer starts it.

## v0.2.1 (2026-12-28)

- Fix: Shells reopen in their worktree.
";

fn stable() -> Result<Target, NotUpdatable> {
    #[cfg(windows)]
    return Ok(Target::WindowsTree {
        tree: r"C:\nonexistent\Chasm".into(),
    });
    #[cfg(not(windows))]
    Ok(Target::MacBundle {
        bundle: "/nonexistent/Chasm.app".into(),
    })
}

fn setup(current: &str, target: Result<Target, NotUpdatable>) -> Setup {
    Setup {
        current: Version::parse(current).unwrap(),
        build_id: current.to_owned(),
        release: false,
        updater: None,
        state: None,
        installed: target.is_ok(),
        target,
        perform: Arc::new(|_, _| {
            Err(Failure {
                swapped: false,
                unverified: false,
                message: "disk full".into(),
            })
        }),
        checks_on: Arc::new(|| false),
    }
}

fn offer(version: &str, changelog: &str) -> Offer {
    fake::offer(
        &Version::new(0, 2, 1),
        Version::parse(version).unwrap(),
        1000,
        changelog.to_owned(),
    )
}

fn install(setup: Setup, cx: &mut TestAppContext) -> Entity<Updates> {
    cx.update(|cx| Updates::install(setup, cx))
}

fn item(updates: &Entity<Updates>, cx: &mut TestAppContext) -> Option<(String, Tone, Glyph)> {
    updates.read_with(cx, |u, _| {
        u.item().map(|i| (i.label.to_string(), i.tone, i.glyph))
    })
}

/// The sheet over `updates` in a window, and how many times it closed.
fn mount(
    mode: Mode,
    updates: Entity<Updates>,
    cx: &mut TestAppContext,
) -> (Entity<UpdateSheet>, Rc<Cell<usize>>, VisualTestContext) {
    cx.update(|cx| {
        sheet::init(cx);
        cx.bind_keys([KeyBinding::new(
            crate::keymap::RESTART_KEY,
            crate::shell::RestartApp,
            None,
        )]);
    });
    let (sheet, mut window_cx) =
        cx.add_window_view(|window, cx| UpdateSheet::new(mode, updates, window, cx));
    let cx = &mut window_cx;
    let closed = Rc::new(Cell::new(0));
    let count = closed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&sheet, move |_, _: &Closed, _| count.set(count.get() + 1))
            .detach();
    });
    cx.run_until_parked_with_frame();
    (sheet, closed, window_cx)
}

#[gpui::test]
fn the_sheet_shows_the_download_and_restarts_once_it_is_ready(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.progressed(
            Progress {
                done: 400,
                total: 1000,
            },
            cx,
        );
    });
    let (_, closed, mut cx) = mount(Mode::Update, updates.clone(), cx);
    let cx = &mut cx;
    assert!(cx.debug_bounds("update-progress").is_some());
    cx.simulate_keystrokes(crate::keymap::RESTART_KEY);
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));

    updates.update(cx, |u, cx| u.fake_ready("/x.tar.gz".into(), cx));
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds("update-progress").is_none());
    cx.simulate_keystrokes(crate::keymap::RESTART_KEY);
    cx.run_until_parked_with_frame();
    // The test's installer fails before anything changed.
    assert_eq!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::RestartFailed {
            swapped: false,
            message: "disk full".into()
        }
    );
    assert!(cx.debug_bounds("update-say").is_some());
    assert!(cx.debug_bounds("update-retry").is_some());
    assert_eq!(closed.get(), 0);
}

#[gpui::test]
fn an_install_that_cant_update_itself_shows_the_release(cx: &mut TestAppContext) {
    let other = Err(NotUpdatable::UnknownLayout {
        path: "/opt/chasm".into(),
        reason: "moved".into(),
    });
    let updates = install(setup("0.2.1", other), cx);
    updates.update(cx, |u, cx| u.fake_offer(offer("0.4.0", CHANGELOG), cx));
    assert_eq!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Available
    );
    assert_eq!(item(&updates, cx).map(|i| i.0), Some("Update 0.4.0".into()));
    let (_, _, mut cx) = mount(Mode::Update, updates, cx);
    let cx = &mut cx;
    assert!(cx.debug_bounds("update-release").is_some());
    assert!(cx.debug_bounds("update-restart").is_none());
}

/// Counts the calls of a test installer, which succeeds.
fn counting_perform() -> (Perform, Arc<std::sync::atomic::AtomicUsize>) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let perform: Perform = Arc::new(move |_, _| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(Failure {
            swapped: false,
            unverified: false,
            message: "stopped by the test".into(),
        })
    });
    (perform, calls)
}

#[gpui::test]
fn held_drafts_show_for_an_installed_build_too(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    let (perform, calls) = counting_perform();
    updates.update(cx, |u, cx| {
        u.fake_newer_installed(Some("0.4.0".into()), cx);
        u.fake_held(Some(2), cx);
        u.fake_perform(perform);
    });
    let (_, _, mut cx) = mount(Mode::Update, updates.clone(), cx);
    let cx = &mut cx;
    assert!(cx.debug_bounds("update-say").is_some(), "no drafts strip");
    assert!(
        cx.debug_bounds("update-later").is_some(),
        "no Back to drafts"
    );
    // Discard and restart is the explicit way past them.
    let restart = cx
        .debug_bounds("update-restart")
        .expect("Discard and restart");
    cx.simulate_click(restart.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

fn offer_of(version: &str, sha: char) -> Offer {
    let mut offer = offer(version, CHANGELOG);
    offer.asset.sha256 = sha.to_string().repeat(64);
    offer
}

#[gpui::test]
fn a_restart_owns_the_controller_until_it_fails_before_the_swap(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    for phase in [
        Phase::Restarting,
        Phase::RestartFailed {
            swapped: true,
            message: "relaunch failed".into(),
        },
    ] {
        updates.update(cx, |u, cx| {
            u.fake_offer(offer_of("0.4.0", '0'), cx);
            u.fake_ready("/x.tar.gz".into(), cx);
            u.fake_phase(phase.clone(), cx);
            u.checked(Ok(Some(offer_of("0.5.0", '1'))), cx);
        });
        assert_eq!(updates.read_with(cx, |u, _| u.phase().clone()), phase);
        assert_eq!(
            updates.read_with(cx, |u, _| u.offer().map(|o| o.version().to_string())),
            Some("0.4.0".into())
        );
    }
}

#[gpui::test]
fn a_newer_offer_cancels_the_download_it_supersedes(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| u.checked(Ok(Some(offer_of("0.4.0", '0'))), cx));
    let first = updates.read_with(cx, |u, _| u.cancel.clone());
    updates.update(cx, |u, cx| u.checked(Ok(Some(offer_of("0.5.0", '1'))), cx));
    assert!(first.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!updates.read_with(cx, |u, _| {
        u.cancel.load(std::sync::atomic::Ordering::SeqCst)
    }));
}

#[gpui::test]
fn a_rebuilt_release_of_the_same_version_is_downloaded_again(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer_of("0.4.0", '0'), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.checked(Ok(Some(offer_of("0.4.0", '1'))), cx);
    });
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));
}

/// An updater of 0.2.1 over an empty feed, its state in `dir`.
fn updater(dir: &Path, key: Option<&str>) -> Updater {
    Updater {
        feed: chasm_update::Feed::parse(&format!("file://{}", dir.display())).unwrap(),
        trust: chasm_update::Trust {
            public_key: key.map(str::to_owned),
            codesign_requirement: String::new(),
        },
        state: StateDir::new(dir),
        current: chasm_update::Build::parse("0.2.1", 1).unwrap(),
        platform: "test".into(),
    }
}

#[gpui::test]
fn a_release_with_a_key_schedules_an_automatic_check(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let updates = install(
        Setup {
            release: true,
            updater: Some(updater(dir.path(), Some("test key"))),
            state: Some(StateDir::new(dir.path())),
            checks_on: Arc::new(|| true),
            ..setup("0.2.1", stable())
        },
        cx,
    );
    updates.update(cx, |u, cx| u.schedule(Some(FIRST_CHECK), cx));
    assert!(updates.read_with(cx, |u, _| u.automatic() && u.timer.is_some()));
}

#[gpui::test]
fn a_failed_download_of_a_build_that_doesnt_check_isnt_retried(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer_of("0.4.0", '0'), cx);
        u.downloaded(Err(Error::Network("connection reset".into())), cx);
    });
    assert!(updates.read_with(cx, |u, _| u.downloading.is_none()));
    // Retry, the user's own, still downloads.
    updates.update(cx, |u, cx| u.retry(cx));
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));
}

#[gpui::test]
fn only_discard_and_restart_passes_held_drafts(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    let (perform, calls) = counting_perform();
    let saves = Rc::new(Cell::new(0));
    let counted = saves.clone();
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.fake_perform(perform);
        u.fake_save_drafts(move |_| {
            counted.set(counted.get() + 1);
            Task::ready(2)
        });
    });
    for _ in 0..2 {
        updates.update(cx, |u, cx| u.restart(false, cx));
        cx.run_until_parked_with_frame();
        assert_eq!(updates.read_with(cx, |u, _| u.held()), Some(2));
    }
    assert_eq!(saves.get(), 2);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    updates.update(cx, |u, cx| u.restart(true, cx));
    cx.run_until_parked_with_frame();
    assert_eq!(saves.get(), 2);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[gpui::test]
fn a_download_that_fails_to_verify_at_install_is_downloaded_again(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.fake_perform(Arc::new(|_, _| {
            Err(Failure {
                swapped: false,
                unverified: true,
                message: "the archive changed".into(),
            })
        }));
        u.restart(false, cx);
    });
    cx.run_until_parked_with_frame();
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::VerifyFailed(_)
    ));
    assert!(!updates.read_with(cx, |u, _| u.can_restart()));
    updates.update(cx, |u, cx| u.retry(cx));
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));
}
