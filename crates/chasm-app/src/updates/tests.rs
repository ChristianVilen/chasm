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

#[gpui::test]
fn the_item_follows_an_offer_from_download_to_ready(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    assert_eq!(item(&updates, cx), None, "nothing to say without an offer");

    updates.update(cx, |u, cx| u.fake_offer(offer("0.4.0", CHANGELOG), cx));
    assert_eq!(
        item(&updates, cx),
        Some(("Downloading 0.4.0 · 0%".into(), Tone::Quiet, Glyph::Bar(0.))),
    );
    updates.update(cx, |u, cx| {
        u.progressed(
            Progress {
                done: 273,
                total: 1000,
            },
            cx,
        )
    });
    assert_eq!(
        item(&updates, cx),
        Some((
            "Downloading 0.4.0 · 27%".into(),
            Tone::Quiet,
            Glyph::Bar(0.273)
        )),
    );
    updates.update(cx, |u, cx| u.fake_ready("/x.tar.gz".into(), cx));
    assert_eq!(
        item(&updates, cx),
        Some(("Update 0.4.0".into(), Tone::Accent, Glyph::Update)),
    );
    assert!(updates.read_with(cx, |u, _| u.can_restart()));
}

#[gpui::test]
fn a_failed_download_waits_and_an_unverified_one_fails(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.downloaded(Err(Error::Network("connection reset".into())), cx);
    });
    assert_eq!(
        item(&updates, cx),
        Some((
            "Update 0.4.0 · download failed".into(),
            Tone::Wait,
            Glyph::Update
        )),
    );
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.downloaded(Err(Error::Verification("SHA-256 doesn't match".into())), cx);
    });
    assert_eq!(
        item(&updates, cx),
        Some((
            "Update 0.4.0 · not verified".into(),
            Tone::Fail,
            Glyph::Update
        )),
    );
}

#[gpui::test]
fn a_manual_check_shows_in_the_bar_and_an_automatic_one_doesnt(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_check(Check::Running { manual: false }, cx)
    });
    assert_eq!(item(&updates, cx), None);
    updates.update(cx, |u, cx| {
        u.fake_check(Check::Running { manual: true }, cx)
    });
    assert_eq!(
        item(&updates, cx),
        Some(("Checking for updates…".into(), Tone::Quiet, Glyph::Spinner)),
    );
    // Nothing newer: a toast says so, and the item goes.
    updates.update(cx, |u, cx| u.checked(Ok(None), cx));
    assert_eq!(item(&updates, cx), None);
    let toast = updates.update(cx, |u, _| u.take_toast());
    assert_eq!(
        toast,
        Some(Toast {
            text: "Chasm 0.2.1 is the latest version".into(),
            whats_new: false,
        })
    );
    // A background check that fails says nothing.
    updates.update(cx, |u, cx| {
        u.fake_check(Check::Running { manual: false }, cx);
        u.checked(Err(Error::Network("timed out".into())), cx);
    });
    assert_eq!(
        updates.read_with(cx, |u, _| u.check_state().clone()),
        Check::Idle
    );
    assert_eq!(updates.update(cx, |u, _| u.take_request()), None);
    // One the user asked for opens the sheet with why.
    updates.update(cx, |u, cx| {
        u.fake_check(Check::Running { manual: true }, cx);
        u.checked(Err(Error::Network("timed out".into())), cx);
    });
    assert_eq!(
        updates.read_with(cx, |u, _| u.check_state().clone()),
        Check::Failed {
            message: "timed out".into(),
            network: true
        }
    );
    assert_eq!(
        updates.update(cx, |u, _| u.take_request()),
        Some(Mode::Update)
    );
}

#[gpui::test]
fn restarting_and_an_installed_build_take_over_the_item(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_newer_installed(Some("0.4.0".into()), cx);
    });
    assert_eq!(
        item(&updates, cx),
        Some((
            "New version ready · Restart".into(),
            Tone::Accent,
            Glyph::Update
        )),
    );
    updates.update(cx, |u, cx| u.fake_phase(Phase::Restarting, cx));
    assert_eq!(
        item(&updates, cx),
        Some(("Restarting…".into(), Tone::Accent, Glyph::Spinner)),
    );
}

#[gpui::test]
fn later_mutes_a_ready_update_until_a_newer_one(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let with_state = || Setup {
        state: Some(StateDir::new(dir.path())),
        ..setup("0.2.1", stable())
    };
    let updates = install(with_state(), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.later(cx);
    });
    assert_eq!(
        item(&updates, cx),
        Some(("Update 0.4.0".into(), Tone::Seen, Glyph::Update)),
    );
    // Remembered across launches, once the write in the background ends.
    cx.run_until_parked();
    let again = install(with_state(), cx);
    again.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
    });
    assert_eq!(item(&again, cx).map(|i| i.1), Some(Tone::Seen));
    // A newer release asks again.
    again.update(cx, |u, cx| {
        u.fake_offer(offer("0.5.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
    });
    assert_eq!(item(&again, cx).map(|i| i.1), Some(Tone::Accent));
}

#[gpui::test]
fn a_release_says_whats_new_after_an_update_but_not_on_its_first_run(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let release = |current: &str| Setup {
        release: true,
        state: Some(StateDir::new(dir.path())),
        ..setup(current, stable())
    };
    let first = install(release("0.3.0"), cx);
    assert_eq!(first.update(cx, |u, _| u.take_toast()), None);
    cx.run_until_parked();
    assert_eq!(
        StateDir::new(dir.path())
            .load()
            .last_seen_version
            .as_deref(),
        Some("0.3.0")
    );

    let updated = install(release("0.4.0"), cx);
    assert_eq!(
        updated.update(cx, |u, _| u.take_toast()),
        Some(Toast {
            text: "Updated to 0.4.0".into(),
            whats_new: true,
        })
    );
    updated.update(cx, |u, cx| u.whats_new(cx));
    assert_eq!(
        updated.update(cx, |u, _| u.take_request()),
        Some(Mode::WhatsNew {
            from: Some(Version::new(0, 3, 0))
        })
    );

    cx.run_until_parked();
    // Said once.
    let relaunched = install(release("0.4.0"), cx);
    assert_eq!(relaunched.update(cx, |u, _| u.take_toast()), None);
    // A source build says nothing and records nothing.
    let source = install(
        Setup {
            state: Some(StateDir::new(dir.path())),
            ..setup("0.5.0", stable())
        },
        cx,
    );
    assert_eq!(source.update(cx, |u, _| u.take_toast()), None);
    cx.run_until_parked();
    assert_eq!(
        StateDir::new(dir.path())
            .load()
            .last_seen_version
            .as_deref(),
        Some("0.4.0")
    );
}

/// The sheet over `updates` in a window, and how many times it closed.
fn mount(
    mode: Mode,
    updates: Entity<Updates>,
    cx: &mut TestAppContext,
) -> (Entity<UpdateSheet>, Rc<Cell<usize>>, &mut VisualTestContext) {
    cx.update(|cx| {
        sheet::init(cx);
        cx.bind_keys([KeyBinding::new(
            crate::keymap::RESTART_KEY,
            crate::shell::RestartApp,
            None,
        )]);
    });
    let (sheet, cx) = cx.add_window_view(|window, cx| UpdateSheet::new(mode, updates, window, cx));
    let closed = Rc::new(Cell::new(0));
    let count = closed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&sheet, move |_, _: &Closed, _| count.set(count.get() + 1))
            .detach();
    });
    cx.run_until_parked();
    (sheet, closed, cx)
}

fn top(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} wasn't drawn"));
    f32::from(bounds.origin.y)
}

#[gpui::test]
fn the_sheet_lists_releases_newest_first_and_breaking_changes_first(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
    });
    let (_, _, cx) = mount(Mode::Update, updates, cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(2000.)));
    cx.run_until_parked();
    assert!(top(cx, "update-release-0.4.0") < top(cx, "update-release-0.3.0"));
    assert!(
        cx.debug_bounds("update-release-0.2.1").is_none(),
        "had already"
    );
    let order = [
        "update-group-0.4.0-Breaking",
        "update-group-0.4.0-New",
        "update-group-0.4.0-Improved",
        "update-group-0.4.0-Performance",
        "update-group-0.4.0-Fixes",
        "update-group-0.4.0-Changed",
    ];
    for pair in order.windows(2) {
        assert!(top(cx, pair[0]) < top(cx, pair[1]), "{pair:?}");
    }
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
    let (_, closed, cx) = mount(Mode::Update, updates.clone(), cx);
    assert!(cx.debug_bounds("update-progress").is_some());
    cx.simulate_keystrokes(crate::keymap::RESTART_KEY);
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));

    updates.update(cx, |u, cx| u.fake_ready("/x.tar.gz".into(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-progress").is_none());
    cx.simulate_keystrokes(crate::keymap::RESTART_KEY);
    cx.run_until_parked();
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
fn restarting_hides_later_and_esc_does_nothing(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.fake_perform(Arc::new(|_, _| {
            std::thread::sleep(std::time::Duration::from_secs(3600));
            Ok(())
        }));
    });
    let (_, closed, cx) = mount(Mode::Update, updates.clone(), cx);
    assert!(cx.debug_bounds("update-later").is_some());
    updates.update(cx, |u, cx| u.fake_phase(Phase::Restarting, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-later").is_none());
    assert!(cx.debug_bounds("update-restart").is_some());
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 0);
    assert!(updates.read_with(cx, |u, _| u.restarting()));
}

#[gpui::test]
fn each_failure_offers_its_way_on(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_phase(Phase::DownloadFailed("connection reset".into()), cx);
    });
    let (_, _, cx) = mount(Mode::Update, updates.clone(), cx);
    assert!(cx.debug_bounds("update-say").is_some());
    let retry = cx.debug_bounds("update-retry").expect("Retry");
    cx.simulate_click(retry.center(), gpui::Modifiers::none());
    assert!(matches!(
        updates.read_with(cx, |u, _| u.phase().clone()),
        Phase::Downloading(_)
    ));

    updates.update(cx, |u, cx| {
        u.fake_phase(Phase::VerifyFailed("SHA-256 doesn't match".into()), cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-retry").is_some(), "Download again");
    assert!(cx.debug_bounds("update-restart").is_none());
}

#[gpui::test]
fn a_failed_check_says_so_and_the_sheet_closes_once_nothing_is_left(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_check(
            Check::Failed {
                message: "github.com: operation timed out".into(),
                network: true,
            },
            cx,
        )
    });
    let (_, closed, cx) = mount(Mode::Update, updates.clone(), cx);
    assert!(cx.debug_bounds("update-retry").is_some());
    assert!(cx.debug_bounds("update-notes").is_none(), "a small sheet");
    updates.update(cx, |u, cx| {
        u.fake_check(Check::Running { manual: true }, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-retry").is_none());
    updates.update(cx, |u, cx| u.checked(Ok(None), cx));
    cx.run_until_parked();
    assert_eq!(closed.get(), 1);
}

#[gpui::test]
fn held_drafts_turn_restart_into_discard(cx: &mut TestAppContext) {
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", CHANGELOG), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
        u.fake_held(Some(2), cx);
    });
    let (_, closed, cx) = mount(Mode::Update, updates.clone(), cx);
    assert!(cx.debug_bounds("update-say").is_some());
    // Back to drafts closes the sheet and forgets the hold, without
    // putting the update off.
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 1);
    assert_eq!(
        updates.read_with(cx, |u, _| (u.held(), u.seen())),
        (None, false)
    );
}

#[gpui::test]
fn keys_scroll_the_notes_and_esc_puts_the_update_off(cx: &mut TestAppContext) {
    let mut long = String::from("# Changelog\n\n## v0.4.0 (2027-01-25)\n\n");
    for i in 0..80 {
        long.push_str(&format!("- Fix: Entry {i} of a long release.\n"));
    }
    let updates = install(setup("0.2.1", stable()), cx);
    updates.update(cx, |u, cx| {
        u.fake_offer(offer("0.4.0", &long), cx);
        u.fake_ready("/x.tar.gz".into(), cx);
    });
    let (sheet, closed, cx) = mount(Mode::Update, updates.clone(), cx);
    let y = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.scroll_y());
    assert_eq!(y(cx), 0.);
    cx.simulate_keystrokes("j");
    cx.run_until_parked();
    assert_eq!(y(cx), -LINE_FOR_TESTS);
    cx.simulate_keystrokes("k");
    cx.run_until_parked();
    assert_eq!(y(cx), 0.);
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    let page = -y(cx);
    assert!(
        page > LINE_FOR_TESTS,
        "a page scrolls more than a line: {page}"
    );
    cx.simulate_keystrokes("shift-g");
    cx.run_until_parked();
    let bottom = y(cx);
    assert!(bottom < -page);
    cx.simulate_keystrokes("j");
    cx.run_until_parked();
    assert_eq!(y(cx), bottom, "no further than the end");
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    assert_eq!(y(cx), 0.);

    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 1);
    assert!(updates.read_with(cx, |u, _| u.seen()));
}

#[gpui::test]
fn a_source_build_says_how_to_update_it(cx: &mut TestAppContext) {
    let source = Err(NotUpdatable::SourceBuild {
        exe: "/repo/target/debug/chasm-app".into(),
    });
    let updates = install(setup("0.2.0", source), cx);
    updates.update(cx, |u, cx| u.check_for_updates(cx));
    assert_eq!(
        updates.update(cx, |u, _| u.take_request()),
        Some(Mode::Update)
    );
    assert_eq!(item(&updates, cx), None);
    let (sheet, _, cx) = mount(Mode::Update, updates, cx);
    let notes = cx
        .debug_bounds("update-release-notes")
        .expect("Release notes");
    cx.simulate_click(notes.center(), gpui::Modifiers::none());
    assert_eq!(
        sheet.read_with(cx, |s, _| s.mode().clone()),
        Mode::WhatsNew { from: None }
    );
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
    let (_, _, cx) = mount(Mode::Update, updates, cx);
    assert!(cx.debug_bounds("update-release").is_some());
    assert!(cx.debug_bounds("update-restart").is_none());
}

const LINE_FOR_TESTS: f32 = 60.;

#[test]
fn release_dates_read_in_full() {
    assert_eq!(long_date("2027-01-25"), "25 January 2027");
    assert_eq!(long_date("2026-12-08"), "8 December 2026");
    assert_eq!(long_date("someday"), "someday");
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
    let (_, _, cx) = mount(Mode::Update, updates.clone(), cx);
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
    cx.run_until_parked();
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
fn a_build_without_a_release_key_checks_nothing_on_its_own(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let updates = install(
        Setup {
            release: true,
            updater: Some(updater(dir.path(), None)),
            state: Some(StateDir::new(dir.path())),
            checks_on: Arc::new(|| true),
            ..setup("0.2.1", stable())
        },
        cx,
    );
    updates.update(cx, |u, cx| u.schedule(None, cx));
    assert!(updates.read_with(cx, |u, _| u.timer.is_none()));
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
        cx.run_until_parked();
        assert_eq!(updates.read_with(cx, |u, _| u.held()), Some(2));
    }
    assert_eq!(saves.get(), 2);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    updates.update(cx, |u, cx| u.restart(true, cx));
    cx.run_until_parked();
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
    cx.run_until_parked();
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
