use chasm_model::SubagentOutcome;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use super::super::ChatView;
use super::super::subagent_tests::{self, show_scene};
use super::*;
use crate::subagents::fixtures::{self, Scene, State, one, task_id};

fn report_of(outcome: SubagentOutcome, agent: bool) -> Report {
    let state = match outcome {
        SubagentOutcome::Finished => State::Finished,
        SubagentOutcome::Failed => State::Failed,
        SubagentOutcome::Stopped => State::Stopped,
    };
    let scene = one(state);
    let item = &scene.rows[2].item;
    let agent = agent.then(|| subagents::find(Some(&scene.live), &scene.rows, &task_id("a")));
    Report::of(item, false, agent.flatten().as_ref()).unwrap()
}

#[test]
fn a_report_reads_as_how_its_subagent_ended() {
    let finished = report_of(SubagentOutcome::Finished, true);
    assert_eq!(finished.head, "Sonnet 5.5 reported back");
    assert_eq!(finished.title, "Implement redesigned question cards");
    assert_eq!(finished.lines, Some((45, 8)));
    assert_eq!(finished.took.as_deref(), Some("2m 00s"));
    assert_eq!(
        finished.gist.as_deref(),
        Some("Redesigned the question cards.")
    );
    assert!(finished.more);
    assert_eq!(finished.left, None);
    assert_eq!(finished.files.len(), 2);

    let failed = report_of(SubagentOutcome::Failed, true);
    assert_eq!(failed.head, "Sonnet 5.5 failed");
    assert_eq!(failed.took.as_deref(), Some("after 2m 00s"));
    assert_eq!(failed.gist.as_deref(), Some("cargo test failed: 3 tests"));
    assert!(!failed.more);
    assert_eq!(
        failed.left.as_deref(),
        Some("It was 14 steps in and had edited 2 files.")
    );

    let stopped = report_of(SubagentOutcome::Stopped, true);
    assert_eq!(stopped.head, "Sonnet 5.5 was stopped");
    assert_eq!(stopped.gist, None);
    assert!(!stopped.more);
    assert!(stopped.left.is_some());
}

#[test]
fn a_gist_is_the_reports_first_paragraph_as_plain_text() {
    assert_eq!(gist("Done."), ("Done.".into(), true));
    assert_eq!(
        gist("## Summary\n\nPorted **all** `nine` tests\nto the harness.\n\n- one"),
        ("Ported all nine tests to the harness.".into(), false)
    );
    // Code keeps what it says; only its marks go.
    assert_eq!(
        gist("Renamed `__init__.py` and **kept** `a ** b`."),
        ("Renamed __init__.py and kept a ** b.".into(), true)
    );
    // A lead-in that ends in a colon brings the list it leads into.
    assert_eq!(
        gist(
            "`parse` has two callers:\n\n- `main.rs` parses the file.\n- `repl.rs` parses\n  each line.\n\nOnly the REPL."
        ),
        (
            "parse has two callers: main.rs parses the file. repl.rs parses each line.".into(),
            false
        )
    );
    assert_eq!(
        gist("Changed:\n\n1. `a.rs`\n2. `b.rs`"),
        ("Changed: a.rs; b.rs".into(), false)
    );
    // A list right under its lead-in, and one item per paragraph.
    assert_eq!(
        gist("Changed:\n- `a.rs`\n- `b.rs`"),
        ("Changed: a.rs; b.rs".into(), false)
    );
    assert_eq!(
        gist("Changed:\r\n\r\n- a.rs\r\n\r\n- b.rs"),
        ("Changed: a.rs; b.rs".into(), false)
    );
    // An indented line goes on with its item, a nested bullet included.
    assert_eq!(
        gist("Found:\n\n- one fixed in\n  2024. Still open.\n- Backend:\n  - Passed"),
        (
            "Found: one fixed in 2024. Still open. Backend: Passed".into(),
            false
        )
    );
    // A rule is not a list, and an empty item adds nothing.
    assert_eq!(gist("Done:\n\n* * *\n\nMore."), ("Done:".into(), false));
    assert_eq!(gist("Done:\n\n1. \n2. a.rs"), ("Done: a.rs".into(), false));
    // A list that no colon leads into stays out of the gist.
    assert_eq!(gist("Done.\n\n- one"), ("Done.".into(), false));
    // Folded, what it said and how far it got are two sentences.
    let left = Some("It was 3 steps in.");
    assert_eq!(
        collapsed(Some("Ran 3 tests"), left).unwrap(),
        "Ran 3 tests. It was 3 steps in."
    );
    assert_eq!(
        collapsed(Some("Ran 3 tests."), left).unwrap(),
        "Ran 3 tests. It was 3 steps in."
    );
    assert_eq!(collapsed(None, left).unwrap(), "It was 3 steps in.");
    // A report of only headings is still cut to size.
    let (cut, whole) = gist(&format!("# {}", "word ".repeat(100)));
    assert!(!whole && cut.ends_with('…'), "{cut}");
    let long = "word ".repeat(100);
    let (cut, whole) = gist(&long);
    assert!(!whole);
    assert!(cut.ends_with("word…"), "{cut}");
    assert!(cut.len() <= GIST_MAX + "…".len());
}

/// A mounted chat of session 1 showing `scene`.
fn shown<'a>(
    cx: &'a mut TestAppContext,
    scene: &Scene,
) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    let (chat, cx) = subagent_tests::shown(cx, scene);
    cx.run_until_parked();
    (chat, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn every_state_draws_its_cards_and_the_handoff_opens_the_agent(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Starting));
    for (seq, state) in (1..).zip(State::ALL) {
        let scene = one(state);
        show_scene(&scene, seq, cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(cx.debug_bounds("subagent-handoff").is_some(), "{state:?}");
        let reports = cx.debug_bounds("subagent-report").is_some();
        assert_eq!(
            reports,
            matches!(state, State::Finished | State::Failed | State::Stopped),
            "{state:?}"
        );
        click(cx, "subagent-handoff");
        let opened = chat.read_with(cx, |chat, _| chat.subagent_open().cloned());
        // One still being launched has no task to open yet.
        let task = (state != State::Starting).then(|| task_id("a"));
        assert_eq!(opened, task, "{state:?}");
        chat.update_in(cx, |chat, window, cx| chat.close_subagent(window, cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn read_the_report_shows_it_whole_and_see_what_it_did_opens_it(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, &one(State::Finished));
    let report = fixtures::report_id("a");
    let before = cx.debug_bounds("subagent-report").unwrap();
    click(cx, "subagent-report-read");
    assert!(chat.read_with(cx, |chat, _| chat.report_expanded(&report)));
    let after = cx.debug_bounds("subagent-report").unwrap();
    assert!(after.size.height > before.size.height);
    click(cx, "subagent-report-open");
    let opened = chat.read_with(cx, |chat, _| chat.subagent_open().cloned());
    assert_eq!(opened, Some(task_id("a")));
}
