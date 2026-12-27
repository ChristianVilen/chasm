//! The last run's rows, dimmed until the live ones are in: what they show,
//! that nothing on them acts then or later, and what stays on disk.

use std::time::Duration;

use chasm_client::Event;
use chasm_protocol::{Op, SessionStatus, Topic};
use gpui::{TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount_launching};
use super::tests::{acted, id, index_delta, workspace_events};
use super::*;
use crate::afterimage::{self, Stored};
use crate::sidebar::folds::Folds;
use crate::sidebar::model::tests::{project, session, worktree};

fn titled(n: u8, title: &str) -> Row {
    let Row::Session(mut s) = session(n, "/p", Some("p"), SessionStatus::Idle {}) else {
        unreachable!()
    };
    s.title = Some(title.into());
    Row::Session(s)
}

fn rows(sessions: &[(u8, &str)]) -> Vec<Row> {
    let mut rows = vec![
        project("p", "One", "/p"),
        worktree("p", "/p", Some("main"), true),
    ];
    rows.extend(sessions.iter().map(|(n, title)| titled(*n, title)));
    rows
}

fn line(n: u8) -> String {
    format!("agent-{}", id::<chasm_model::SessionId>(n))
}

fn shows(cx: &mut VisualTestContext, n: u8) -> bool {
    let line: &'static str = line(n).leak();
    cx.debug_bounds(line).is_some()
}

fn apply(cx: &mut VisualTestContext, events: Vec<Event>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked();
}

fn index_in(cx: &mut VisualTestContext, rows: Vec<Row>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
    apply(cx, index_events(handle, true, 0, rows));
}

fn workspace_in(cx: &mut VisualTestContext) {
    let events = workspace_events(cx, 0, Vec::new());
    apply(cx, events);
}

fn dimmed<'a>(
    cx: &'a mut TestAppContext,
    last: &[Row],
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, cx) = mount_launching(cx);
    cx.update(|_, cx| {
        chasm_ui::menu::init(cx);
        // Not the machine's setting, which mounting took up.
        cx.set_reduce_motion(false);
    });
    shell.update(cx, |shell, cx| {
        shell.dim_for_test(last, cx);
        shell.sidebar_rev += 1;
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn holds(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| shell.launch_holds())
}

#[gpui::test]
fn the_last_rows_show_until_the_live_ones_replace_them(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx, &rows(&[(1, "stays"), (2, "went")]));
    assert!(shows(cx, 1) && shows(cx, 2) && !shows(cx, 3));
    // The model is empty: nothing takes the picture for what there is.
    shell.read_with(cx, |shell, _| {
        assert!(!shell.loaded && shell.model.projects.is_empty())
    });

    index_in(cx, rows(&[(1, "stays"), (3, "new")]));
    assert!(holds(&shell, cx), "the workspace is still to come");
    assert!(shows(cx, 2) && !shows(cx, 3));
    workspace_in(cx);
    assert!(!holds(&shell, cx));
    // The one that went fades out first.
    std::thread::sleep(Duration::from_millis(500));
    shell.update(cx, |shell, cx| shell.end_launch_for_test(cx));
    cx.run_until_parked();
    assert!(shows(cx, 1) && !shows(cx, 2) && shows(cx, 3));
}

#[gpui::test]
fn a_click_on_a_dimmed_row_does_nothing_then_or_later(cx: &mut TestAppContext) {
    let last = rows(&[(1, "one"), (2, "two")]);
    let (shell, cx) = dimmed(cx, &last);
    for n in [1, 2] {
        let at = cx.debug_bounds(line(n).leak()).unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.run_until_parked();
    }
    assert!(acted(cx).is_empty());
    index_in(cx, last);
    workspace_in(cx);
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    assert!(!holds(&shell, cx));
    // It says which projects it lists, as every launch does.
    let acted: Vec<_> = (acted(cx).into_iter())
        .filter(|(_, a)| !matches!(a, Action::KeepSidebarProjects { .. }))
        .collect();
    assert!(acted.is_empty(), "{acted:?}");
}

#[gpui::test]
fn settings_open_over_dimmed_rows(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx, &rows(&[(1, "one")]));
    let at = cx.debug_bounds("sidebar-settings").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.settings.is_some()));
    assert!(holds(&shell, cx));
    // The page has the main area to itself.
    shell.update(cx, |shell, cx| {
        shell.age_launch_for_test(Duration::from_secs(5));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("launch-logo").is_none());
}

#[gpui::test]
fn reduce_motion_swaps_the_rows_at_once_and_says_nothing(cx: &mut TestAppContext) {
    let last = rows(&[(1, "went")]);
    let (shell, cx) = dimmed(cx, &last);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let quiet = |cx: &mut VisualTestContext| {
        cx.debug_bounds("launch-line").is_none() && cx.debug_bounds("launch-logo").is_none()
    };
    assert!(quiet(cx));
    index_in(cx, rows(&[(2, "new")]));
    assert!(quiet(cx));
    workspace_in(cx);
    assert!(quiet(cx));
    assert!(!shows(cx, 1) && shows(cx, 2));
    shell.read_with(cx, |shell, cx| {
        assert!(!shell.sidebar_rest(cx).rests() && !shell.tabs_rest(cx).rests())
    });
}

#[gpui::test]
fn a_failure_shows_over_dimmed_rows_without_the_logo(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx, &rows(&[(1, "one")]));
    let old = |cx: &mut VisualTestContext| {
        shell.update(cx, |shell, cx| {
            shell.age_launch_for_test(Duration::from_secs(5));
            cx.notify();
        });
        cx.run_until_parked();
    };
    old(cx);
    assert!(cx.debug_bounds("launch-logo").is_some());
    assert!(cx.debug_bounds("launch-line").is_some());
    let detail = "exit 1".to_owned();
    apply(
        cx,
        vec![Event::State(chasm_client::ConnState::CrashLoop { detail })],
    );
    old(cx);
    std::thread::sleep(style::motion::LOADING_DELAY);
    old(cx);
    assert!(cx.debug_bounds("launch-failed").is_some());
    assert!(cx.debug_bounds("launch-logo").is_none());
    assert!(holds(&shell, cx), "the rows stay a picture");
}

/// Starts a launch in `dir`, where the last one kept `last`.
fn relaunch(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    dir: &std::path::Path,
    last: &[Row],
) {
    let view = Default::default();
    let stored = Stored::neutral(last, &view, &Folds::default(), false, Default::default());
    assert!(afterimage::write(dir, &stored.to_bytes().unwrap()));
    shell.update(cx, |shell, cx| {
        shell.paths.data_dir = dir.to_owned();
        shell.begin_launch(cx);
        shell.sidebar_rev += 1;
        cx.notify();
    });
    cx.run_until_parked();
}

fn on_disk(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join(afterimage::FILE)).unwrap()
}

#[gpui::test]
fn a_title_deleted_while_the_app_was_closed_goes_as_the_rows_come(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, cx) = mount_launching(cx);
    relaunch(&shell, cx, dir.path(), &rows(&[(1, "secret"), (2, "kept")]));
    assert!(shows(cx, 1) && on_disk(dir.path()).contains("secret"));
    // Before the workspace, and without waiting for changes to settle.
    index_in(cx, rows(&[(2, "kept")]));
    let text = on_disk(dir.path());
    assert!(!text.contains("secret") && text.contains("kept"));
}

#[gpui::test]
fn a_title_deleted_while_the_app_runs_goes_at_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, cx) = mount_launching(cx);
    let last = rows(&[(1, "secret"), (2, "kept")]);
    relaunch(&shell, cx, dir.path(), &last);
    index_in(cx, last);
    workspace_in(cx);
    assert!(on_disk(dir.path()).contains("secret"));
    let gone = Op::Remove(titled(1, "secret").key());
    index_delta(cx, 1, vec![gone]);
    let text = on_disk(dir.path());
    assert!(!text.contains("secret") && text.contains("kept"));
}

#[gpui::test]
fn changes_are_kept_once_they_settle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, cx) = mount_launching(cx);
    relaunch(&shell, cx, dir.path(), &rows(&[(1, "one")]));
    index_in(cx, rows(&[(1, "one"), (2, "two")]));
    workspace_in(cx);
    assert!(!on_disk(dir.path()).contains("two"));
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert!(on_disk(dir.path()).contains("two"));
}

#[gpui::test]
fn a_launch_without_a_readable_afterimage_goes_without(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(afterimage::FILE), "{\"version\":[0,1]}").unwrap();
    let (shell, cx) = mount_launching(cx);
    shell.update(cx, |shell, cx| {
        shell.paths.data_dir = dir.path().to_owned();
        shell.begin_launch(cx);
    });
    assert!(!holds(&shell, cx));
    index_in(cx, rows(&[(1, "one")]));
    workspace_in(cx);
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert!(Stored::read(dir.path()).is_some());
}

/// The frames a launch asks for, for `ms` on the real clock. Nothing else
/// has the window drawn.
fn play(cx: &mut VisualTestContext, ms: u64) {
    let end = std::time::Instant::now() + Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn the_cover_and_the_logo_go_by_themselves(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx, &rows(&[(1, "one")]));
    shell.update(cx, |shell, cx| {
        shell.age_launch_for_test(Duration::from_secs(5));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("launch-logo").is_some());
    index_in(cx, rows(&[(1, "one")]));
    workspace_in(cx);
    assert!(cx.debug_bounds("launch-cover").is_some());
    play(cx, 700);
    assert!(cx.debug_bounds("launch-cover").is_none());
    assert!(cx.debug_bounds("launch-logo").is_none());
    // Then it asks for no more frames.
    assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
}

#[gpui::test]
fn without_an_afterimage_rows_wait_for_the_workspace(cx: &mut TestAppContext) {
    let (shell, cx) = mount_launching(cx);
    index_in(cx, rows(&[(1, "one")]));
    assert!(!shows(cx, 1), "their order and profile aren't known");
    assert!(!holds(&shell, cx), "nothing dimmed to hold");
    workspace_in(cx);
    assert!(shows(cx, 1));
}

#[gpui::test]
fn a_long_recovery_says_how_far_it_is_under_the_logo(cx: &mut TestAppContext) {
    use chasm_client::ConnState;
    use chasm_protocol::DaemonPhase;

    let (shell, cx) = dimmed(cx, &rows(&[(1, "one")]));
    let phase = DaemonPhase::Recovering {
        done: 13,
        total: 20,
    };
    apply(
        cx,
        vec![
            Event::State(ConnState::Negotiating),
            crate::sync::state::tests::welcome(phase),
        ],
    );
    shell.update(cx, |shell, cx| {
        shell.age_launch_for_test(Duration::from_secs(5));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("launch-logo").is_some());
    assert!(cx.debug_bounds("launch-line").is_some());
    let line = shell
        .update(cx, |shell, cx| shell.launch_waits(cx))
        .unwrap();
    assert!(line.contains("13/20"), "{line}");
}
