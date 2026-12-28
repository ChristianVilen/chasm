//! What the window does with an automation and its runs.

use chasm_model::Harness;
use chasm_protocol::{
    Action, AttentionRank, AutomationChange, AutomationDetail, AutomationId, AutomationOutcome,
    AutomationRow, AutomationRunId, AutomationRunRef, AutomationRunRow, Created, FetchBody,
    FetchError, FetchReq, Rejection, Repeat, ReportKind, SessionRole,
};
use gpui::{Modifiers, TestAppContext, VisualTestContext};

use super::machines_tests::{Machines, chats, mount, server, titled};
use super::*;
use crate::sidebar::automation_acts::Act;
use crate::sidebar::model::tests::{id as sid, project, worktree};
use crate::workspace::{AutomationKey, RunKey};
use chasm_client::Event;

const LOCAL: HostId = HostId::Local;

fn automation_id() -> AutomationId {
    AutomationId(ulid::Ulid(1).to_string())
}

fn run_id(n: u128) -> AutomationRunId {
    AutomationRunId(ulid::Ulid(100 + n).to_string())
}

/// The automation in view with its run `run`.
fn at(run: Option<u128>) -> Selection {
    Selection::Automation {
        id: AutomationKey::of(&automation_id()).unwrap(),
        run: run.and_then(|n| RunKey::of(&run_id(n))),
    }
}

/// Run `n`, with the chat of that number.
fn run(n: u8, outcome: Option<AutomationOutcome>) -> AutomationRunRow {
    AutomationRunRow {
        id: run_id(n.into()),
        n: n.into(),
        due_ms: Some(1_000),
        begun_ms: 1_000,
        late: None,
        session: Some(sid(n)),
        skipped: 0,
        overrun_ms: None,
        worktree: None,
        branch: None,
        left: None,
        waits: false,
        chat_deleted: false,
        merged: false,
        gone: false,
        removed: false,
        back: false,
        ended_ms: outcome.is_some().then_some(2_000),
        outcome,
        seen: false,
    }
}

fn found() -> Option<AutomationOutcome> {
    Some(AutomationOutcome::Reported {
        kind: ReportKind::Attention,
        text: "Two errors in the log".into(),
    })
}

pub(super) fn automation(latest: Option<AutomationRunRow>) -> AutomationRow {
    AutomationRow {
        id: automation_id(),
        name: "Daily check".into(),
        project: ProjectId("p".into()),
        profile: None,
        place: Default::default(),
        repeat: Repeat::Every {
            every_ms: 3_600_000,
        },
        harness: Harness::Claude,
        mode: chasm_model::AgentMode::Auto,
        model: None,
        effort: None,
        created_ms: 0,
        rev: chasm_model::ActionId(ulid::Ulid(1)),
        next_ms: Some(4_000_000_000_000),
        utc_offset_s: None,
        paused: None,
        failing: None,
        latest,
        waiting: Vec::new(),
        finding: None,
        runs_rev: 0,
        notices: Vec::new(),
    }
}

/// Chats 1 and 2, `automation`, and the chats of its runs `runs`.
fn rows(automation: AutomationRow, runs: &[u8]) -> Vec<Row> {
    let mut rows = chats(&[1, 2]);
    rows.extend(runs.iter().map(|&n| {
        let mut row = titled(n, "Daily check");
        if let Row::Session(s) = &mut row {
            s.role = SessionRole::AutomationRun {};
            s.run_of = Some(AutomationRunRef {
                automation: automation_id(),
                run: run_id(n.into()),
            });
        }
        row
    }));
    rows.push(Row::Automation(Box::new(automation)));
    rows
}

fn click(target: &str, cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    let at = (cx.debug_bounds(Box::leak(target.to_owned().into_boxed_str())))
        .unwrap_or_else(|| panic!("no {target}"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked_with_frame();
}

fn click_row(cx: &mut VisualTestContext) {
    click(&format!("automation-{}", automation_id().0), cx);
}

fn keys(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked_with_frame();
}

fn has(target: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    cx.debug_bounds(target).is_some()
}

fn chat(m: &Machines, cx: &mut VisualTestContext) -> Option<SessionId> {
    m.shell(&LOCAL, cx).read_with(cx, |s, cx| {
        let chat = s.selected_chat().map(|c| c.read(cx).session());
        assert_eq!(chat, s.chat_in_view());
        chat
    })
}

fn told_seen(m: &Machines, cx: &mut VisualTestContext) -> Vec<AutomationRunId> {
    m.hub(&LOCAL, cx).read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter_map(|(_, a)| match a {
                Action::MarkAutomationRunSeen { run } => Some(run.clone()),
                _ => None,
            })
            .collect()
    })
}

#[gpui::test]
fn a_run_counts_as_seen_once_it_ended_on_screen(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    let shell = m.shell(&LOCAL, cx);
    shell.update(cx, |s, _| {
        s.show_window_for_tests();
        s.window_active = true;
    });
    m.connect(&LOCAL, rows(automation(Some(run(3, None))), &[3]), 1, cx);
    click_row(cx);
    assert!(told_seen(&m, cx).is_empty());
    m.index(&LOCAL, rows(automation(Some(run(3, found()))), &[3]), cx);
    assert_eq!(told_seen(&m, cx), [run_id(3)]);
}

#[gpui::test]
fn one_deleted_by_an_agent_closes_its_page_and_undo_opens_it(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    let with = rows(automation(Some(run(3, found()))), &[3]);
    m.connect(&LOCAL, with.clone(), 1, cx);
    m.go(&LOCAL, 2, cx);
    click_row(cx);
    m.index(&LOCAL, chats(&[1, 2]), cx);
    m.grant(&LOCAL, 2, cx);
    assert_eq!(m.shown(cx).1, Some(Selection::Agent(sid(2))));

    click("toast-action", cx);
    let undone = |a: &Action| matches!(a, Action::UndoDeleteAutomation { .. });
    answer_act(&m, &LOCAL, undone, done(None), cx);
    m.index(&LOCAL, with.clone(), cx);
    assert_eq!(m.shown(cx).1, Some(at(Some(3))));
    assert_eq!(chat(&m, cx), Some(sid(3)));
}

/// Answers the last action `kind` takes.
fn answer_act(
    m: &Machines,
    host: &HostId,
    kind: impl Fn(&Action) -> bool,
    result: ActResult,
    cx: &mut VisualTestContext,
) {
    m.hub(host, cx).update(cx, |hub, cx| {
        let asked = hub.acted().iter().rev().find(|(_, a)| kind(a));
        let action_id = asked.expect("nothing was asked").0;
        hub.apply_events(vec![Event::Ack { action_id, result }], cx);
    });
    cx.run_until_parked_with_frame();
}

fn done(created: Option<Created>) -> ActResult {
    ActResult::Done {
        created,
        draft_rev: None,
    }
}

fn detail(row: AutomationRow, prompt: &str) -> AutomationDetail {
    AutomationDetail {
        row,
        prompt: prompt.into(),
        runs: Vec::new(),
        more: false,
    }
}

fn answer_detail(m: &Machines, detail: AutomationDetail, cx: &mut VisualTestContext) {
    m.answer(
        &LOCAL,
        |what| matches!(what, FetchReq::Automation { .. }),
        Ok(FetchBody::Automation {
            automation: Box::new(detail),
        }),
        cx,
    );
}

/// `automation` as it is after its `n`th change.
fn changed(n: u128) -> AutomationRow {
    AutomationRow {
        rev: chasm_model::ActionId(ulid::Ulid(n)),
        ..automation(Some(run(3, found())))
    }
}

/// The page's editor, opened with its prompt "Look".
fn edit(m: &Machines, cx: &mut VisualTestContext) {
    m.connect(&LOCAL, rows(changed(1), &[3]), 1, cx);
    click_row(cx);
    click("automation-edit", cx);
    answer_detail(m, detail(changed(1), "Look"), cx);
    assert!(has("automation-editor", cx));
}

fn sent(m: &Machines, cx: &mut VisualTestContext) -> Vec<(u128, AutomationChange)> {
    m.hub(&LOCAL, cx).read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter_map(|(_, a)| match a {
                Action::ChangeAutomation { base, change, .. } => {
                    Some((base.unwrap().0.0, (**change).clone()))
                }
                _ => None,
            })
            .collect()
    })
}

fn is_change(a: &Action) -> bool {
    matches!(a, Action::ChangeAutomation { .. })
}

const SAVE: &str = chasm_editor::secondary!("enter");

#[gpui::test]
fn what_is_unsaved_waits_while_another_page_shows(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    edit(&m, cx);
    // Nothing changed, so there is nothing to save.
    keys(SAVE, cx);
    assert!(sent(&m, cx).is_empty());
    keys("end", cx);
    cx.simulate_input(" two");
    m.go(&LOCAL, 2, cx);
    assert!(!has("automation-editor", cx));
    click_row(cx);
    assert!(has("automation-editor", cx));
    keys(SAVE, cx);
    let change = AutomationChange {
        name: Some("Daily check two".into()),
        ..Default::default()
    };
    assert_eq!(sent(&m, cx), [(1, change)]);

    let mut saved = changed(2);
    saved.name = "Daily check two".into();
    let created = Created::Automation {
        automation: Box::new(saved),
    };
    answer_act(&m, &LOCAL, is_change, done(Some(created)), cx);
    assert!(!has("automation-editor", cx));
    assert_eq!(chat(&m, cx), Some(sid(3)));
}

fn asks(m: &Machines, cx: &mut VisualTestContext) -> bool {
    (m.shell(&LOCAL, cx)).read_with(cx, |s, _| s.sheet.is_some())
}

#[gpui::test]
fn esc_asks_before_it_drops_what_is_unsaved(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    edit(&m, cx);
    keys("escape", cx);
    assert!(!has("automation-editor", cx));

    click("automation-edit", cx);
    answer_detail(&m, detail(changed(1), "Look"), cx);
    cx.simulate_input("x");
    keys("escape", cx);
    assert!(asks(&m, cx));
    keys("escape", cx);
    assert!(has("automation-editor", cx) && !asks(&m, cx));
    keys("escape", cx);
    keys("enter", cx);
    assert!(!has("automation-editor", cx));
    assert!(sent(&m, cx).is_empty());

    // What was sent can't be taken back.
    click("automation-edit", cx);
    answer_detail(&m, detail(changed(1), "Look"), cx);
    cx.simulate_input("x");
    keys(SAVE, cx);
    keys("escape", cx);
    assert!(!asks(&m, cx) && has("automation-editor", cx));
}

/// One changed since is taken in under the draft, which can be saved over
/// it then.
#[gpui::test]
fn a_refused_change_is_kept_and_saves_over_what_is_there_now(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    edit(&m, cx);
    keys("end", cx);
    cx.simulate_input("!");
    keys(SAVE, cx);
    let stale = ActResult::Rejected {
        reason: Rejection::AutomationChanged {},
    };
    answer_act(&m, &LOCAL, is_change, stale, cx);
    answer_detail(&m, detail(changed(2), "Look twice"), cx);
    keys(SAVE, cx);
    let change = AutomationChange {
        name: Some("Daily check!".into()),
        ..Default::default()
    };
    assert_eq!(sent(&m, cx), [(1, change.clone()), (2, change)]);
}

#[gpui::test]
fn one_deleted_under_unsaved_changes_keeps_them_until_closed(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    edit(&m, cx);
    cx.simulate_input("x");
    let gone = Key::Automation {
        id: automation_id(),
    };
    m.index_without(&LOCAL, rows(changed(1), &[3]), vec![gone], cx);
    m.answer(
        &LOCAL,
        |what| matches!(what, FetchReq::Automation { .. }),
        Err(FetchError::NotFound {}),
        cx,
    );
    assert!(has("automation-editor", cx) && has("toast-action", cx));
    keys(SAVE, cx);
    assert!(sent(&m, cx).is_empty());
    keys("escape", cx);
    keys("enter", cx);
    m.grant(&LOCAL, 1, cx);
    assert_eq!(m.shown(cx).1, Some(Selection::Agent(sid(1))));
}

#[gpui::test]
fn the_next_window_has_what_was_unsaved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    cx.update(|_, cx| crate::kept::init(dir.path(), cx));
    edit(&m, cx);
    keys("end", cx);
    cx.simulate_input(" two");
    cx.update(|window, cx| super::relaunch::leave_typed(window, cx));

    let mut app = cx.new_app();
    let (m, mut cx) = mount(&[], &mut app);
    let cx = &mut cx;
    cx.update(|_, cx| crate::kept::init(dir.path(), cx));
    // Changed meanwhile, which is taken in under what was typed.
    m.connect(&LOCAL, rows(changed(2), &[3]), 1, cx);
    answer_detail(&m, detail(changed(2), "Look twice"), cx);
    click_row(cx);
    keys(SAVE, cx);
    let change = AutomationChange {
        name: Some("Daily check two".into()),
        ..Default::default()
    };
    assert_eq!(sent(&m, cx), [(2, change)]);
}

/// The runs that wait, failed or found something are counted and visited
/// among the agents: one that waits by its chat, one that couldn't start
/// without any.
#[gpui::test]
fn next_attention_counts_and_visits_the_runs(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    let failed = AutomationRunRow {
        session: None,
        ..run(
            4,
            Some(AutomationOutcome::Failed {
                code: "start".into(),
                message: "claude isn't installed".into(),
            }),
        )
    };
    let older = AutomationRow {
        finding: Some(run(3, found())),
        ..automation(Some(failed.clone()))
    };
    let counts = |m: &Machines, cx: &mut VisualTestContext| {
        m.shell(&LOCAL, cx).read_with(cx, |s, _| {
            let runs = s.model.runs_attention();
            let of = |rank| runs.iter().filter(|r| r.rank == rank).count();
            (
                of(AttentionRank::NeedsYou),
                of(AttentionRank::FinishedUnread),
            )
        })
    };
    m.connect(&LOCAL, rows(older, &[3]), 1, cx);
    assert_eq!(counts(&m, cx), (1, 1));
    let attention = chasm_editor::by_platform!("shift-cmd-a", "ctrl-shift-a");
    for run in [4, 3, 4] {
        keys(attention, cx);
        assert_eq!(m.shown(cx).1, Some(at(Some(run))));
    }

    // One that asks counts once, for what its chat asks.
    let mut asking = rows(automation(Some(run(5, None))), &[5]);
    for row in &mut asking {
        if let Row::Session(s) = row
            && s.run_of.is_some()
        {
            s.effective_attention = Some(chasm_protocol::EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason: chasm_protocol::AttentionReason::Question {},
                cause_id: "req".into(),
                cause_ms: 1,
            });
        }
    }
    m.index(&LOCAL, asking, cx);
    assert_eq!(counts(&m, cx), (1, 0));
    keys(attention, cx);
    assert_eq!(m.shown(cx).1, Some(at(Some(5))));

    // Worked since, and seen: nothing is left.
    let quiet = Some(AutomationOutcome::Reported {
        kind: ReportKind::Quiet,
        text: "All well".into(),
    });
    m.index(&LOCAL, rows(automation(Some(run(6, quiet))), &[6]), cx);
    assert_eq!(counts(&m, cx), (0, 0));
}

/// Answers the page's question for the automation's runs with `runs`.
fn answer_runs(
    m: &Machines,
    row: AutomationRow,
    runs: Vec<AutomationRunRow>,
    cx: &mut VisualTestContext,
) {
    let detail = chasm_protocol::AutomationDetail {
        row,
        prompt: "Look at the **log**".into(),
        runs,
        more: false,
    };
    m.answer(
        &LOCAL,
        |what| matches!(what, FetchReq::Automation { before: None, .. }),
        Ok(FetchBody::Automation {
            automation: Box::new(detail),
        }),
        cx,
    );
}

/// The page asks for the runs once, and again as one of them changed, also
/// one its row doesn't have; not as other rows change, nor over and over
/// where chasmd can't tell.
#[gpui::test]
fn the_runs_are_asked_for_again_only_as_they_change(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    let mut row = automation(Some(run(5, found())));
    m.connect(&LOCAL, rows(row.clone(), &[4, 5]), 1, cx);
    click_row(cx);
    let asked = |m: &Machines, cx: &mut VisualTestContext| {
        cx.run_until_parked_with_frame();
        m.hub(&LOCAL, cx).read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter(|(_, what)| matches!(what, FetchReq::Automation { .. }))
                .count()
        })
    };
    let runs = || [5, 4].map(|n| run(n, found())).to_vec();
    answer_runs(&m, row.clone(), runs(), cx);
    assert_eq!(asked(&m, cx), 1);
    m.index(&LOCAL, rows(row.clone(), &[3, 4, 5]), cx);
    assert_eq!(asked(&m, cx), 1);
    row.runs_rev += 1;
    m.index(&LOCAL, rows(row.clone(), &[3, 4, 5]), cx);
    assert_eq!(asked(&m, cx), 2);
    m.answer(
        &LOCAL,
        |what| matches!(what, FetchReq::Automation { .. }),
        Err(FetchError::Internal {
            message: "busy".into(),
        }),
        cx,
    );
    assert_eq!(asked(&m, cx), 2);
    m.index(&LOCAL, rows(row, &[4, 5]), cx);
    assert_eq!(asked(&m, cx), 3);
}

fn acted(m: &Machines, what: impl Fn(&Action) -> bool, cx: &mut VisualTestContext) -> usize {
    m.hub(&LOCAL, cx).read_with(cx, |hub, _| {
        (hub.acted().iter()).filter(|(_, a)| what(a)).count()
    })
}

/// The page of a run whose worktree was removed offers to restore it, for as
/// long as chasmd has it, and nothing else says that it went.
#[gpui::test]
fn a_removed_worktree_is_restored_from_its_run_s_page(cx: &mut TestAppContext) {
    let (m, mut cx) = mount(&[], cx);
    let cx = &mut cx;
    let mut stopped = run(3, Some(AutomationOutcome::Stopped {}));
    stopped.worktree = Some("/w/3".into());
    (stopped.gone, stopped.removed) = (true, true);
    m.connect(&LOCAL, rows(automation(Some(stopped)), &[]), 1, cx);
    let shell = m.shell(&LOCAL, cx);
    assert!(!shell.read_with(cx, |s, _| s.tells_of(&w3())));
    click_row(cx);
    assert!(shell.read_with(cx, |s, _| s.tells_of(&w3())));
    assert!(!has("automation-restore", cx));
    let of = |snapshot: &str, path: &str| chasm_protocol::RemovedWorktree {
        snapshot: snapshot.into(),
        path: path.into(),
        branch: None,
        removed_ms: 0,
        reason: None,
        pr: None,
        landed: false,
    };
    let told = FetchBody::RemovedWorktrees {
        snapshots: vec![of("other", "/w/4"), of("newest", "/w/3"), of("old", "/w/3")],
        base: None,
    };
    let asked = |what: &FetchReq| matches!(what, FetchReq::RemovedWorktrees { .. });
    m.answer(&LOCAL, asked, Ok(told), cx);
    click("automation-restore", cx);
    let restores =
        |a: &Action| matches!(a, Action::RestoreWorktree { snapshot, .. } if snapshot == "newest");
    assert_eq!(acted(&m, restores, cx), 1);
}

fn w3() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w/3".into(),
    }
}

#[gpui::test]
fn a_server_s_automation_opens_and_runs_there(cx: &mut TestAppContext) {
    let build = server("build");
    let (m, mut cx) = mount(&["build"], cx);
    let cx = &mut cx;
    m.connect(&LOCAL, chats(&[1]), 1, cx);
    m.connect(&build, rows(automation(None), &[]), 1, cx);
    m.shell(&LOCAL, cx).update(cx, |s, cx| {
        s.folds.toggle_automations();
        cx.emit(WindowEvent::ActOn(Hosted::new(
            server("build"),
            Box::new(SidebarEvent::Select(at(None))),
        )));
    });
    cx.run_until_parked_with_frame();
    assert_eq!(m.shown(cx), (build.clone(), Some(at(None))));

    // It unfolded the section, whose row does the same.
    m.root
        .update_in(cx, |r, window, cx| r.activate_host(LOCAL, window, cx));
    cx.run_until_parked_with_frame();
    assert_eq!(m.shown(cx).0, LOCAL);
    click_row(cx);
    assert_eq!(m.shown(cx), (build.clone(), Some(at(None))));

    let id = AutomationKey::of(&automation_id()).unwrap();
    let run = SidebarEvent::Automation(id, Act::RunNow);
    m.root.update_in(cx, |r, window, cx| {
        r.handle_hosted_sidebar_event(server("build"), run, window, cx)
    });
    cx.run_until_parked_with_frame();
    let runs = |host: &HostId, cx: &mut VisualTestContext| {
        m.hub(host, cx).read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter(|(_, a)| matches!(a, Action::RunAutomation { .. }))
                .count()
        })
    };
    assert_eq!((runs(&LOCAL, cx), runs(&build, cx)), (0, 1));
}

/// This machine and `dev`, which has the same project by another ID after
/// another one, are connected, and `off` is not.
fn two_machines(cx: &mut TestAppContext) -> (Machines, HostId, VisualTestContext) {
    let (m, mut window_cx) = mount(&["dev", "off"], cx);
    let cx = &mut window_cx;
    let dev = server("dev");
    let mut there = vec![
        project("a", "Another", "/a"),
        project("q", "One", "/q"),
        worktree("q", "/q", Some("main"), true),
        Row::Daemon(chasm_protocol::DaemonRow {
            profiles: Vec::new(),
            phase: chasm_protocol::DaemonPhase::Ready {},
            harnesses: Vec::new(),
            usage: Vec::new(),
            plugin_problem: None,
            disk_full: false,
        }),
    ];
    there.push(titled(9, "there"));
    m.connect(&dev, there, 9, cx);
    (m, dev, window_cx)
}

/// An automation with the ID `n`.
fn numbered(n: u128) -> AutomationRow {
    AutomationRow {
        id: AutomationId(ulid::Ulid(n).to_string()),
        ..automation(None)
    }
}

/// It is paused here, added there and only then deleted here. One that
/// is refused there goes on here, and the editor stays.
#[gpui::test]
fn the_editor_moves_it_to_the_same_project_of_another_machine(cx: &mut TestAppContext) {
    let (m, dev, mut cx) = two_machines(cx);
    let cx = &mut cx;
    edit(&m, cx);
    click("automation-machine", cx);
    click("menu-item-1", cx);
    let row = |n, paused| {
        done(Some(Created::Automation {
            automation: Box::new(AutomationRow {
                paused,
                ..numbered(n)
            }),
        }))
    };
    let pauses = |a: &Action| matches!(a, Action::PauseAutomation { paused: true, .. });
    let adds = |a: &Action| {
        matches!(a, Action::AddAutomation { automation }
            if automation.project.0 == "q" && automation.prompt == "Look" && !automation.paused)
    };
    let deletes = |a: &Action| matches!(a, Action::DeleteAutomation { .. });
    let resumes = |a: &Action| matches!(a, Action::PauseAutomation { paused: false, .. });
    let user = Some(chasm_protocol::AutomationPause::User {});
    let refused = ActResult::Rejected {
        reason: Rejection::Expired {},
    };
    for (added, deleted) in [(refused, 0), (row(7, None), 1)] {
        keys(SAVE, cx);
        answer_act(&m, &LOCAL, pauses, row(1, user.clone()), cx);
        assert_eq!(acted(&m, deletes, cx), 0);
        answer_act(&m, &dev, adds, added, cx);
        assert_eq!(acted(&m, deletes, cx), deleted);
        assert_eq!(acted(&m, resumes, cx), 1);
        assert!(has("automation-editor", cx));
    }
    let mut there = chats(&[9]);
    there.push(Row::Automation(Box::new(numbered(7))));
    m.index(&dev, there, cx);
    answer_act(&m, &LOCAL, deletes, done(None), cx);
    assert!(!has("automation-editor", cx));
    let id = AutomationKey::of(&numbered(7).id).unwrap();
    assert_eq!(
        m.shown(cx),
        (dev, Some(Selection::Automation { id, run: None }))
    );
}
