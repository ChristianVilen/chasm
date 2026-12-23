//! A worker's row under its lead, which stands for its agent and its
//! worktree. Hovered, it shows the buttons of any session's line over its
//! time, clear of its diff stats and of what a merge or a setup says at its
//! end; rested on, a card of both.

use chasm_protocol::{
    Action, AttentionReason, DiffStat, EffectiveAttention, FetchReq, JobOwner, JobRole, Row,
    SessionStatus,
};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{acted, workspace_events};
use super::*;
use crate::resources::Latest;
use crate::resources::tests::{job, snapshot};
use crate::sidebar::model::tests::{id, project, session, setup_row, worktree};

const BRANCH: &str = "a-worker-branch-too-long-for-the-narrowest-sidebar";

/// A lead, agent 1, and its worker, agent 2, in a worktree of its own,
/// after `change` to the worker's rows and with `more` rows.
fn shown(
    cx: &mut TestAppContext,
    status: SessionStatus,
    change: impl Fn(&mut Row),
    more: Vec<Row>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    // Placed in its worktree, as chasmd does.
    let agent = |n, path: &str, status, parent| {
        let mut row = session(n, path, Some("p"), status);
        if let Row::Session(s) = &mut row {
            s.parent = parent;
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: path.into(),
            });
        }
        row
    };
    let mut worker = agent(2, "/w", status, Some(id(1)));
    let mut checkout = worktree("p", "/w", Some(BRANCH), false);
    change(&mut worker);
    change(&mut checkout);
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        worktree("p", "/lead", Some("lead"), false),
        checkout,
        agent(1, "/lead", SessionStatus::Idle {}, None),
        worker,
    ];
    rows.extend(more);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    assert!(
        part(cx, "worker-branch").is_some(),
        "the worker isn't nested"
    );
    (shell, cx)
}

/// Where the worker's `part` is drawn, if it is.
fn part(cx: &mut VisualTestContext, part: &str) -> Option<Bounds<Pixels>> {
    let selector = format!("{part}-{}", id(2));
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn hover(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

/// Rests the pointer on the start of the worker's row.
fn hover_row(cx: &mut VisualTestContext) {
    let row = part(cx, "agent").expect("the worker has a row");
    hover(cx, point(row.left() + px(6.), row.center().y));
}

fn asks(row: &mut Row) {
    if let Row::Session(s) = row {
        let reason = AttentionReason::Question {};
        s.effective_attention = Some(EffectiveAttention {
            rank: reason.rank(),
            reason,
            cause_id: "q".into(),
            cause_ms: 1,
        });
    }
}

fn arms(row: &mut Row) {
    if let Row::Session(s) = row {
        s.armed = Some(chasm_protocol::Armed {
            ci: true,
            ..Default::default()
        });
    }
}

fn changed(row: &mut Row) {
    if let Row::Worktree(w) = row {
        w.uncommitted = Some(DiffStat {
            files: 1,
            added: 2,
            deleted: 1,
        });
    }
}

#[gpui::test]
fn a_hovered_worker_offers_its_menu_and_archive(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    assert_eq!((part(cx, "menu"), part(cx, "archive")), (None, None));
    hover_row(cx);
    let menu = part(cx, "menu").expect("no menu button");
    let archive = part(cx, "archive").expect("no Archive button");
    assert!(menu.right() <= archive.left());
    cx.simulate_click(archive.center(), Modifiers::none());
    cx.run_until_parked();
    let archived = acted(cx)
        .into_iter()
        .any(|(_, a)| matches!(a, Action::Archive { session, .. } if session == id(2)));
    assert!(archived, "{:?}", acted(cx));
}

/// Nothing in the row moves between the click and its going, whether
/// chasmd first drops its tab or archives it.
#[gpui::test]
fn an_archived_worker_keeps_its_row_until_it_goes(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    hover_row(cx);
    let parts = ["agent", "menu", "archive", "worker-branch"];
    let before = parts.map(|p| part(cx, p));
    let archive = before[2].expect("no Archive button").center();
    cx.simulate_click(archive, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(parts.map(|p| part(cx, p)), before);
    let mut gone = session(2, "/w", Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut gone {
        s.parent = Some(id(1));
        s.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 1 });
    }
    super::tests::index_delta(cx, 1, vec![chasm_protocol::Op::Upsert(Box::new(gone))]);
    assert_eq!(part(cx, "agent"), None);
}

#[gpui::test]
fn a_working_worker_offers_only_its_menu(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Working {}, |_| {}, vec![]);
    hover_row(cx);
    assert_eq!(part(cx, "archive"), None);
    let menu = part(cx, "menu").expect("no menu button").center();
    cx.simulate_click(menu, Modifiers::none());
    cx.run_until_parked();
    let selected = shell.read_with(cx, |s, _| s.selected());
    assert_ne!(selected, Some(Selection::Agent(id(2))), "the row took it");
}

/// The worktree's stats in both kinds, small enough for a wide sidebar.
fn changed_twice(row: &mut Row) {
    changed(row);
    if let Row::Worktree(w) = row {
        w.branch = Some("fix".into());
        w.base = Some("main".into());
        w.commits = 2;
        w.diff = Some(DiffStat {
            files: 3,
            added: 9,
            deleted: 4,
        });
    }
}

const UNCOMMITTED: &str = "uncommitted-/w";
const COMMITTED: &str = "branch-/w";

#[gpui::test]
fn the_buttons_cover_the_time_alone_and_move_nothing(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    for change in [|_: &mut Row| {}, changed, changed_twice, asks] {
        for status in [SessionStatus::Idle {}, SessionStatus::Working {}] {
            for zoom in [1., 22. / 14.] {
                let (_, cx) = shown(cx, status.clone(), change, vec![]);
                cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
                cx.run_until_parked();
                let parts = |cx: &mut VisualTestContext| {
                    (
                        part(cx, "worker-branch").unwrap(),
                        cx.debug_bounds(UNCOMMITTED),
                        cx.debug_bounds(COMMITTED),
                        part(cx, "worker-end").expect("no room for the buttons"),
                    )
                };
                let at_rest = parts(cx);
                hover_row(cx);
                assert_eq!(at_rest, parts(cx));
                let (branch, uncommitted, committed, end) = at_rest;
                let menu = part(cx, "menu").expect("no menu button");
                let last = part(cx, "archive").unwrap_or(menu);
                assert!(last.right() <= part(cx, "agent").unwrap().right());
                assert!(menu.left() >= end.left(), "{menu:?} {end:?}");
                let mut before = branch;
                for stat in [uncommitted, committed].into_iter().flatten() {
                    // Each is right after what is before it.
                    let gap = stat.left() - before.right();
                    assert!(gap >= px(0.) && gap <= px(8. * zoom), "{gap:?}");
                    before = stat;
                }
                assert!(before.right() <= end.left(), "{before:?} {end:?}");
            }
        }
    }
}

/// The clock of a session with something armed takes its room from the
/// name: the status, the start of the name and the time stay in place.
#[gpui::test]
fn the_clock_of_something_armed_moves_nothing_else(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    for zoom in [1., 22. / 14.] {
        let mut at = Vec::new();
        for armed in [false, true] {
            // A lead's worker, and agent 3 on a line of its own.
            let mut own = session(3, "/repo", Some("p"), SessionStatus::Working {});
            let arm = |row: &mut Row| {
                if armed {
                    arms(row)
                }
            };
            arm(&mut own);
            let both = |row: &mut Row| {
                changed_twice(row);
                arm(row);
            };
            let (_, cx) = shown(cx, SessionStatus::Working {}, both, vec![own]);
            cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            cx.run_until_parked();
            let mut bounds = |part: &str, n| {
                let selector = format!("{part}-{}", id(n));
                cx.debug_bounds(Box::leak(selector.into_boxed_str()))
            };
            let branch = bounds("worker-branch", 2).unwrap();
            let ends = [bounds("worker-end", 2), bounds("agent-end", 3)].map(Option::unwrap);
            for (n, end) in [(2, ends[0]), (3, ends[1])] {
                let clock = bounds("armed", n);
                assert_eq!(clock.is_some(), armed);
                if let Some(clock) = clock {
                    assert!(clock.right() <= end.left(), "{clock:?} {end:?}");
                    assert!(n == 3 || clock.left() >= branch.right());
                }
            }
            at.push((branch.origin, ends));
        }
        assert_eq!(at[0], at[1]);
    }
}

#[gpui::test]
fn a_hovered_row_s_stats_open_the_changes(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Idle {}, changed_twice, vec![]);
    hover_row(cx);
    let at = cx.debug_bounds(COMMITTED).expect("no committed stat");
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
    let open = shell.read_with(cx, |s, _| s.changes.as_ref().is_some_and(|c| c.open));
    assert!(open, "{:?}", acted(cx));
}

#[gpui::test]
fn the_buttons_stand_before_a_setup(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let op = "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap();
    let setup = setup_row(op, "/w", chasm_protocol::WorktreeOpState::Running {});
    for zoom in [1., 22. / 14.] {
        let more = vec![Row::WorktreeOp(Box::new(setup.clone()))];
        let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, more);
        cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
        cx.run_until_parked();
        let end = part(cx, "worker-end").expect("the row says nothing");
        let branch = part(cx, "worker-branch");
        hover_row(cx);
        assert_eq!(part(cx, "worker-end"), Some(end));
        assert_eq!(part(cx, "worker-branch"), branch);
        let archive = part(cx, "archive").expect("no Archive button");
        assert!(archive.right() <= end.left());
        assert!(end.right() <= part(cx, "agent").unwrap().right());
        // Past the row's number and status.
        let (row, menu) = (part(cx, "agent").unwrap(), part(cx, "menu").unwrap());
        assert!(menu.left() >= row.left() + px(38. * zoom), "{menu:?}");
    }
}

/// Lets the shell show cards, with chasmd's sample of one process of the
/// worker's agent and a command it runs.
fn sample(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let job = |role, pid| {
        let mut job = job(JobOwner::Agent { session: id(2) }, role, pid, 1 << 20);
        job.worktree = Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        });
        job
    };
    let jobs = vec![job(JobRole::Runtime {}, 7), job(JobRole::Command {}, 8)];
    shell.update(cx, |shell, cx| {
        shell.window_visible = true;
        let latest = Latest {
            jobs: Some(std::rc::Rc::new(snapshot(jobs, None))),
            memory: Default::default(),
            model: shell.model.clone(),
        };
        Latest::set_for_host(shell.host.id(), latest, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

const CARD: &str = "worker-hover-card";
const TIP: &str = "stats-tip-/w";

/// Rests at `at`: whether the card shows. The stats' tooltip mustn't show
/// with it at any time.
fn rest(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) -> bool {
    hover(cx, at);
    let mut card = false;
    for _ in 0..30 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        card = cx.debug_bounds(CARD).is_some();
        assert!(!(card && cx.debug_bounds(TIP).is_some()), "both show");
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
    }
    card
}

#[gpui::test]
fn one_card_tells_of_the_worktree_and_its_agent(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Idle {}, changed_twice, vec![]);
    sample(&shell, cx);
    for at in [UNCOMMITTED, COMMITTED] {
        let at = cx.debug_bounds(at).unwrap().center();
        assert!(rest(cx, at));
    }
    let card = cx.debug_bounds(CARD).unwrap();
    let [heading, agent, processes] =
        ["card-heading", "card-agent", "card-processes"].map(|part| {
            cx.debug_bounds(part)
                .unwrap_or_else(|| panic!("the card has no {part}"))
        });
    assert!(heading.bottom() < agent.top() && agent.bottom() < processes.top());
    // It stays as the pointer moves along the row.
    let row = part(cx, "agent").unwrap();
    assert!(rest(cx, point(row.left() + px(6.), row.center().y)));
    assert_eq!(cx.debug_bounds(CARD), Some(card));
    // Its buttons end it.
    let menu = part(cx, "menu").unwrap().center();
    assert!(!rest(cx, menu));
    // The worktree of a card shown is sampled often.
    let watched =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| !s.jobs_watch.worktrees.is_empty());
    assert!(!watched(cx));
    hover_row(cx);
    let stats = cx.debug_bounds(COMMITTED).unwrap();
    assert!(rest(cx, stats.center()));
    assert!(watched(cx));
}

#[gpui::test]
fn a_selected_worker_s_card_leaves_its_chat_out(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Idle {}, changed_twice, vec![]);
    sample(&shell, cx);
    let row = part(cx, "agent").unwrap();
    let at = point(row.left() + px(6.), row.center().y);
    assert!(rest(cx, at));
    // Pressed, it shows no card until the pointer leaves it.
    cx.simulate_click(at, Modifiers::none());
    assert!(!rest(cx, at));
    hover(cx, point(px(700.), px(400.)));
    shell.update(cx, |s, cx| s.show_loose(Selection::Agent(id(2)), cx));
    cx.run_until_parked();
    assert!(rest(cx, at));
    assert!(cx.debug_bounds("card-heading").is_some());
    assert!(cx.debug_bounds("card-processes").is_some());
    assert!(cx.debug_bounds("card-agent").is_none());
}

#[gpui::test]
fn resting_on_the_buttons_opens_no_hover_card(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    let peeks = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(crate::sidebar::peek::DWELL * 2);
        cx.run_until_parked();
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter(
                    |(_, req)| matches!(req, FetchReq::Peek { session, .. } if *session == id(2)),
                )
                .count()
        })
    };
    hover_row(cx);
    let archive = part(cx, "archive").unwrap().center();
    hover(cx, archive);
    assert_eq!(peeks(cx), 0);
    hover_row(cx);
    assert_eq!(peeks(cx), 1);
}
