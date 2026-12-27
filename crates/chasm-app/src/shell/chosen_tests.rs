//! What the commands and the menus do to rows chosen together in the
//! sidebar: the same rows, whichever way they are asked.

use chasm_protocol::{
    Action, AttentionReason, Disposition, EffectiveAttention, FetchReq, Row, SessionStatus,
};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};

use super::chosen::{ActsOn, CHOSEN_HIDDEN};
use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, acted, id, index_delta, workspace_events};
use super::*;
use crate::prefix::Cmd;
use crate::sidebar::ChooseBy;
use crate::sidebar::model::tests::{project, session, worktree};

fn at(path: &str) -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: path.into(),
    }
}

fn agent(n: u8, path: &str, status: SessionStatus, parent: Option<u8>) -> Row {
    let mut row = session(n, path, Some("p"), status);
    if let Row::Session(s) = &mut row {
        s.parent = parent.map(id);
        s.worktree = Some(at(path));
    }
    row
}

fn unread(mut row: Row) -> Row {
    if let Row::Session(s) = &mut row {
        let reason = AttentionReason::TurnCompleted {};
        s.effective_attention = Some(EffectiveAttention {
            rank: reason.rank(),
            reason,
            cause_id: "turn".into(),
            cause_ms: 1,
        });
    }
    row
}

/// Agent 1 leads workers 2 and 3, in `/w` and `/x`. Agents 4 and 5 share
/// `/shared`, 6 is in the main checkout and 7 works in `/busy`. `/quiet`
/// has no agent and shows, its project's fold open. The lead's worktree is in view, and the lead is shown.
fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    cx.update(|_, cx| {
        crate::shell::init(cx);
        chasm_ui::menu::init(cx);
        crate::cleanup::init(cx);
        crate::remove_worktree::init(cx);
    });
    let idle = || SessionStatus::Idle {};
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
    ];
    for path in ["/lead", "/w", "/x", "/shared", "/busy", "/quiet"] {
        rows.push(worktree("p", path, Some(&path[1..]), false));
    }
    rows.extend([
        agent(1, "/lead", idle(), None),
        unread(agent(2, "/w", idle(), Some(1))),
        unread(agent(3, "/x", idle(), Some(1))),
        agent(4, "/shared", idle(), None),
        agent(5, "/shared", idle(), None),
        agent(6, "/repo", idle(), None),
        agent(7, "/busy", SessionStatus::Working {}, None),
    ]);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.worktree = Some(at("/lead"));
        s.folds.toggle_quiet(&ProjectId("p".into()));
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn choose(shell: &Entity<Shell>, ids: &[u8], cx: &mut VisualTestContext) {
    shell.update(cx, |s, cx| {
        s.unchoose(cx);
        for n in ids {
            s.chosen.toggle(id(*n), None);
        }
        cx.notify();
    });
    cx.run_until_parked();
}

fn choose_worktrees(shell: &Entity<Shell>, paths: &[&str], cx: &mut VisualTestContext) {
    shell.update(cx, |s, cx| {
        s.unchoose(cx);
        for path in paths {
            s.sidebar_event(SidebarEvent::ChooseWorktree(at(path), ChooseBy::Toggle), cx);
        }
    });
    cx.run_until_parked();
}

fn run(shell: &Entity<Shell>, cmd: Cmd, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| s.run(cmd, window, cx));
}

/// The worktrees whose removal `Cmd::RemoveWorktree` asks for: in the
/// sheet for several, or in the one for a single worktree. Or its hint.
fn removes(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Result<Vec<WorktreeRef>, String> {
    shell.update_in(cx, |s, window, cx| {
        s.hint = None;
        s.run(Cmd::RemoveWorktree, window, cx);
        match s.pending_sheet.take() {
            Some(PendingSheet::Remove {
                worktree,
                merge: false,
            }) => Ok(vec![worktree]),
            Some(PendingSheet::Cleanup(crate::cleanup::Scope::Picked(all))) => {
                assert!(all.len() > 1, "one worktree has a sheet of its own");
                Ok(all)
            }
            Some(_) => panic!("another sheet"),
            None => Err(s.hint.as_ref().expect("it says why").0.to_string()),
        }
    })
}

fn title(shell: &Entity<Shell>, name: &str, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        let origin = s.palette_origin(false, cx);
        let items = s.palette_items(&origin, cx);
        items.into_iter().find(|i| i.name == name).unwrap().title
    })
}

fn hint(shell: &Entity<Shell>, cmd: Cmd, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| s.blocked(cmd, cx).unwrap().to_string())
}

fn anything_chosen(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| {
        !s.chosen.ids().is_empty() || !s.chosen_worktrees.ids().is_empty()
    })
}

type Items = Vec<chasm_ui::menu::MenuItem<menu::Pick>>;

/// The menu a right click on the row drawn as `row` opens.
fn right_click(shell: &Entity<Shell>, row: String, cx: &mut VisualTestContext) -> Items {
    let row = cx.debug_bounds(Box::leak(row.into_boxed_str())).unwrap();
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.menu_items(s.menu.as_ref().expect("a menu opens"), cx)
            .unwrap()
    })
}

fn agent_row(n: u8) -> String {
    format!("agent-{}", id::<SessionId>(n))
}

#[gpui::test]
fn remove_takes_the_chosen_worktrees_not_the_one_in_view(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    assert_eq!(removes(&shell, cx), Ok(vec![at("/lead")]), "none chosen");

    choose_worktrees(&shell, &["/quiet", "/shared"], cx);
    let mut asked = removes(&shell, cx).unwrap();
    asked.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(asked, [at("/quiet"), at("/shared")]);
    assert!(!anything_chosen(&shell, cx), "asking lets go of them");

    // The main checkout is skipped, which leaves one.
    choose_worktrees(&shell, &["/repo", "/quiet"], cx);
    assert_eq!(removes(&shell, cx), Ok(vec![at("/quiet")]));
    choose_worktrees(&shell, &["/quiet"], cx);
    assert_eq!(removes(&shell, cx), Ok(vec![at("/quiet")]));
}

#[gpui::test]
fn remove_takes_the_worktrees_of_the_chosen_sessions_once_each(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    choose(&shell, &[2, 3], cx);
    assert_eq!(removes(&shell, cx), Ok(vec![at("/w"), at("/x")]));
    choose(&shell, &[4, 5], cx);
    assert_eq!(removes(&shell, cx), Ok(vec![at("/shared")]));
    choose(&shell, &[2, 4, 5, 6], cx);
    let asked = removes(&shell, cx).unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.contains(&at("/w")) && asked.contains(&at("/shared")));
}

#[gpui::test]
fn remove_says_why_when_nothing_chosen_can_go(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let only_main = "Nothing chosen can be removed, only 1 main checkout.";
    choose_worktrees(&shell, &["/repo"], cx);
    assert_eq!(removes(&shell, cx), Err(only_main.into()));
    assert!(anything_chosen(&shell, cx));
    choose(&shell, &[6], cx);
    assert_eq!(removes(&shell, cx), Err(only_main.into()));

    // Rows folded away aren't acted on, nor is the one in view for them.
    choose(&shell, &[2, 3], cx);
    shell.update(cx, |s, _| s.folds.toggle_workers(id(1)));
    assert_eq!(removes(&shell, cx), Err(CHOSEN_HIDDEN.into()));
    for cmd in [Cmd::ArchiveSession, Cmd::SnoozeSession, Cmd::ToggleRead] {
        assert_eq!(hint(&shell, cmd, cx), CHOSEN_HIDDEN);
    }
    // Those archived since don't hold the commands up.
    choose(&shell, &[4], cx);
    let mut gone = agent(4, "/shared", SessionStatus::Idle {}, None);
    if let Row::Session(s) = &mut gone {
        s.disposition = Some(Disposition::Archived { since_ms: 1 });
    }
    index_delta(cx, 1, vec![chasm_protocol::Op::Upsert(Box::new(gone))]);
    shell.update(cx, |s, _| s.worktree = Some(at("/lead")));
    assert_eq!(removes(&shell, cx), Ok(vec![at("/lead")]));
}

/// The real keys, over rows clicked: neither the prefix nor the palette
/// lets go of them.
#[gpui::test]
fn the_prefix_and_the_palette_keep_the_rows_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let click = |cx: &mut VisualTestContext| {
        for n in [2, 3] {
            let row = Box::leak(agent_row(n).into_boxed_str());
            let at = cx.debug_bounds(row).unwrap().center();
            cx.simulate_click(at, alt);
            cx.run_until_parked();
        }
    };
    let inspected = |cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter()).any(|(_, r)| matches!(r, FetchReq::InspectWorktree { .. }))
        })
    };
    click(cx);
    cx.simulate_keystrokes("ctrl-f");
    let both = ActsOn::Sessions(vec![id(2), id(3)]);
    assert_eq!(shell.read_with(cx, |s, cx| s.acts_on(cx)), both);
    cx.simulate_keystrokes("ctrl-x");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.cleanup.is_some() && s.background_removals.is_empty());
    });
    assert!(!inspected(cx), "nothing goes before the sheet is answered");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    click(cx);
    run(&shell, Cmd::CommandPalette, cx);
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, cx| s.acts_on(cx)), both);
    cx.simulate_input("remove 2 worktrees");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.cleanup.is_some()));
}

#[gpui::test]
fn the_palette_names_what_it_does_to_the_rows_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let names = [
        "remove-worktree",
        "archive-session",
        "snooze-session",
        "toggle-read",
    ];
    let titles = |cx: &mut VisualTestContext| names.map(|n| title(&shell, n, cx));
    let alone = titles(cx);
    assert_eq!(alone[..2], ["Remove worktree…", "Archive session"]);
    choose(&shell, &[2, 3], cx);
    assert_eq!(
        titles(cx),
        [
            "Remove 2 worktrees…",
            "Archive 2 sessions",
            "Snooze 2 sessions…",
            "Mark 2 as read"
        ]
    );
    choose(&shell, &[2, 6, 7], cx);
    assert_eq!(
        titles(cx),
        [
            "Remove 2 of 3 worktrees…",
            "Archive 2 of 3 sessions",
            "Snooze 3 sessions…",
            "Mark 1 as read"
        ]
    );
    choose_worktrees(&shell, &["/repo", "/quiet"], cx);
    assert_eq!(titles(cx)[0], "Remove 1 of 2 worktrees…");
    assert_eq!(
        hint(&shell, Cmd::ArchiveSession, cx),
        "The rows chosen are worktrees, not sessions."
    );
    shell.update(cx, |s, cx| s.unchoose(cx));
    assert_eq!(titles(cx), alone);
}

fn archived(cx: &mut VisualTestContext) -> Vec<(ActionId, SessionId)> {
    (acted(cx).into_iter())
        .filter_map(|(action, a)| match a {
            Action::Archive { session, .. } => Some((action, session)),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn archive_takes_every_session_chosen_with_one_undo(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    // The working one stays, as the menu says.
    choose(&shell, &[2, 3, 7], cx);
    run(&shell, Cmd::ArchiveSession, cx);
    cx.run_until_parked();
    let sent = archived(cx);
    let mut sessions: Vec<_> = sent.iter().map(|(_, s)| *s).collect();
    sessions.sort();
    assert_eq!(sessions, [id(2), id(3)]);
    for (action, _) in sent {
        let done = ActResult::Done {
            created: Default::default(),
            draft_rev: None,
        };
        ack(cx, action, done);
    }
    assert!(!anything_chosen(&shell, cx));
    let offer = cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        actions.focus().undo_offer().unwrap().text()
    });
    assert_eq!(offer, "Archived 2 sessions");

    choose(&shell, &[7], cx);
    assert_eq!(
        hint(&shell, Cmd::ArchiveSession, cx),
        "The session can't be archived: turn running."
    );
}

#[gpui::test]
fn snooze_and_mark_read_take_every_session_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    choose(&shell, &[2, 3, 4], cx);
    run(&shell, Cmd::SnoozeSession, cx);
    let target = shell.update(cx, |s, _| s.menu.take().unwrap().target);
    let mut listed = shell.read_with(cx, |s, cx| s.chosen_listed(cx));
    assert_eq!(target, MenuTarget::Sessions(listed.clone()));
    listed.sort();
    assert_eq!(listed, [id(2), id(3), id(4)]);

    run(&shell, Cmd::ToggleRead, cx);
    cx.run_until_parked();
    let mut seen: Vec<SessionId> = (acted(cx).into_iter())
        .filter_map(|(_, a)| match a {
            Action::MarkSeen { session, .. } => Some(session),
            _ => None,
        })
        .collect();
    seen.sort();
    assert_eq!(seen, [id(2), id(3)], "agent 4 has nothing unread");
    choose(&shell, &[4, 5], cx);
    assert_eq!(
        hint(&shell, Cmd::ToggleRead, cx),
        "None of the sessions chosen is unread."
    );
}

#[gpui::test]
fn a_workers_menu_removes_its_worktree(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let items = right_click(&shell, agent_row(2), cx);
    let [.., archive, remove] = &items[..] else {
        panic!("{} items", items.len())
    };
    assert!(archive.label.starts_with("Archive"));
    assert_eq!(remove.label.as_ref(), "Remove worktree…");
    // The last item, by the keys: its own worktree's removal, not that of
    // the one in view.
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let removing: Vec<_> = s.background_removals.keys().cloned().collect();
        assert_eq!(removing, [at("/w")]);
    });
    // A session under its worktree's branch row leaves it to that row.
    let items = right_click(&shell, agent_row(4), cx);
    assert!(!items.iter().any(|i| i.label.contains("Remove")));
}

#[gpui::test]
fn the_menu_of_workers_chosen_together_removes_their_worktrees(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    choose(&shell, &[2, 3], cx);
    let items = right_click(&shell, agent_row(3), cx);
    assert_eq!(items[0].label.as_ref(), "2 workers");
    let [.., archive, remove] = &items[..] else {
        panic!("{} items", items.len())
    };
    assert_eq!(archive.label.as_ref(), "Archive 2 sessions");
    assert_eq!(remove.label.as_ref(), "Remove 2 worktrees…");
    assert_eq!(
        remove.action,
        Some(menu::Pick::RemoveWorktrees(vec![at("/w"), at("/x")]))
    );
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.cleanup.is_some()));
    assert!(!anything_chosen(&shell, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // With another session, the menu and the command take the same ones.
    choose(&shell, &[2, 4, 6], cx);
    let items = right_click(&shell, agent_row(2), cx);
    assert_eq!(items[0].label.as_ref(), "3 sessions");
    let remove = items.last().unwrap();
    assert_eq!(remove.label.as_ref(), "Remove 2 of 3 worktrees…");
    assert_eq!(remove.detail.as_deref(), Some("skips 1 main checkout"));
    let Some(menu::Pick::RemoveWorktrees(picked)) = remove.action.clone() else {
        panic!("it removes nothing")
    };
    shell.update(cx, |s, _| s.menu = None);
    assert_eq!(removes(&shell, cx), Ok(picked));

    choose(&shell, &[4, 6], cx);
    let items = right_click(&shell, agent_row(4), cx);
    assert!(!items.iter().any(|i| i.label.contains("Remove")));
}

#[gpui::test]
fn hiding_the_sidebar_lets_go_of_the_rows(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    choose(&shell, &[2, 3], cx);
    run(&shell, Cmd::ToggleSidebar, cx);
    assert!(!anything_chosen(&shell, cx));
}

type Snoozes = Vec<(
    chasm_protocol::ActionId,
    SessionId,
    chrono::DateTime<chrono::Local>,
)>;

/// What was snoozed until a time, in the order asked.
fn snoozes(cx: &mut VisualTestContext) -> Snoozes {
    (acted(cx).into_iter())
        .filter_map(|(action, a)| match a {
            Action::Snooze {
                session,
                until: chasm_protocol::SnoozeUntil::Deadline { at_ms },
            } => {
                let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap();
                Some((action, session, at.with_timezone(&chrono::Local)))
            }
            _ => None,
        })
        .collect()
}

/// Goes to the field from the snooze menu, by the keys: the row up from the
/// two untimed snoozes.
fn to_field(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let row = shell.update(cx, |s, cx| {
        let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
        let picks = |i: &chasm_ui::menu::MenuItem<menu::Pick>| i.enabled && i.action.is_some();
        let at = (items.iter()).position(|i| i.action == Some(menu::Pick::AnotherTime));
        let at = at.expect("the menu offers another time");
        assert_eq!(items[at + 1].label.as_ref(), "Until it needs you");
        items[..=at].iter().filter(|i| picks(i)).count()
    });
    for _ in 0..row {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(asks(shell, cx));
}

fn asks(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| {
        (s.menu.as_ref()).is_some_and(|m| matches!(m.target, MenuTarget::SnoozeTime(_)))
    })
}

/// The line under the field, and whether Enter takes it.
fn said(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (String, bool) {
    shell.update(cx, |s, cx| {
        let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
        (items[0].label.to_string(), items[0].enabled)
    })
}

fn no(text: &str) -> (String, bool) {
    (text.to_owned(), false)
}

#[gpui::test]
fn a_snooze_takes_a_typed_time_and_can_be_undone(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    // A worker's row offers it as any other.
    right_click(&shell, agent_row(2), cx);
    to_field(&shell, cx);
    assert_eq!(said(&shell, cx), no("Type a time"));
    cx.simulate_keystrokes("enter");
    assert!(asks(&shell, cx), "Enter on an empty field does nothing");

    let before = crate::sidebar::now_ms();
    cx.simulate_keystrokes("9 0 space m");
    cx.run_until_parked();
    assert!(said(&shell, cx).1);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.menu.is_none()));
    let asked = snoozes(cx);
    let [(action, session, at)] = asked[..] else {
        panic!("{asked:?}")
    };
    assert_eq!(session, id(2));
    let took = at.timestamp_millis() - before - 90 * 60_000;
    assert!((0..60_000).contains(&took), "{took}");

    let done = ActResult::Done {
        created: Default::default(),
        draft_rev: None,
    };
    ack(cx, action, done);
    let offer = cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        actions.focus().undo_offer().unwrap().token()
    });
    shell.update(cx, |s, cx| s.undo_focus(session, offer, cx));
    cx.run_until_parked();
    let undone = |a: &Action| matches!(a, Action::UndoSnooze { snooze, .. } if *snooze == action);
    assert!(acted(cx).iter().any(|(_, a)| undone(a)));
}

#[gpui::test]
fn a_typed_time_snoozes_every_session_chosen(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    choose(&shell, &[2, 3, 4], cx);
    run(&shell, Cmd::SnoozeSession, cx);
    cx.run_until_parked();
    to_field(&shell, cx);
    cx.simulate_keystrokes("t o m o r r o w space 1 4 enter");
    cx.run_until_parked();
    let asked = snoozes(cx);
    let mut ids: Vec<_> = asked.iter().map(|(_, id, _)| *id).collect();
    ids.sort();
    assert_eq!(ids, [id(2), id(3), id(4)]);
    for (_, _, at) in &asked {
        assert_eq!(at.format("%H:%M").to_string(), "14:00");
    }
}

#[gpui::test]
fn the_field_waits_for_a_word_before_it_refuses_it(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    right_click(&shell, agent_row(4), cx);
    to_field(&shell, cx);
    let panel = |cx: &mut VisualTestContext| cx.debug_bounds("menu-panel").unwrap();
    let empty = panel(cx);
    let rest = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("t o m o");
    cx.run_until_parked();
    assert_eq!(said(&shell, cx), no("…"));
    assert_eq!(panel(cx), empty);
    rest(cx);
    assert_eq!(said(&shell, cx), no("Not a time Chasm understands"));
    assert_eq!(panel(cx), empty);
    cx.simulate_keystrokes("enter");
    assert!(asks(&shell, cx) && snoozes(cx).is_empty());
    // The rest of the word makes it one.
    cx.simulate_keystrokes("r r o w");
    cx.run_until_parked();
    let (words, takes) = said(&shell, cx);
    assert!(takes && words.ends_with(", 9:00"), "{words}");
    assert_eq!(panel(cx), empty);
    for _ in 0.."tomorrow".len() {
        cx.simulate_keystrokes("backspace");
    }
    rest(cx);
    assert_eq!(said(&shell, cx), no("Type a time"));
    cx.simulate_keystrokes("1 / 5");
    rest(cx);
    assert_eq!(said(&shell, cx), no("Did you mean 1 may or 5 jan?"));
    cx.simulate_keystrokes("enter");
    assert!(asks(&shell, cx) && snoozes(cx).is_empty());
}

#[gpui::test]
fn a_time_that_passes_before_enter_is_not_taken(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    right_click(&shell, agent_row(4), cx);
    to_field(&shell, cx);
    cx.simulate_keystrokes("5 m");
    cx.run_until_parked();
    // Typed ten minutes ago.
    shell.update(cx, |s, cx| {
        let open = s.menu.as_mut().unwrap();
        open.time.typed_ago(chrono::Duration::minutes(10));
        open.picks = None;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(asks(&shell, cx) && snoozes(cx).is_empty());
    assert_eq!(said(&shell, cx), no("That time has passed"));
    // The field still has the keys, and what is typed next counts from now.
    cx.simulate_keystrokes("backspace h enter");
    cx.run_until_parked();
    assert_eq!(snoozes(cx).len(), 1);
}

#[gpui::test]
fn leaving_the_field_gives_the_keys_back(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    let focused = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
    let before = focused(cx);
    let open = |cx: &mut VisualTestContext| {
        right_click(&shell, agent_row(4), cx);
        to_field(&shell, cx);
    };
    // Esc goes back to the item that led here, whatever is typed; Left
    // only from an empty field.
    open(cx);
    cx.simulate_keystrokes("2 left");
    assert!(asks(&shell, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let target = shell.read_with(cx, |s, _| s.menu.as_ref().unwrap().target.clone());
    assert_eq!(target, MenuTarget::Session(id(4)));
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert!(asks(&shell, cx), "it is back on that item");
    assert_eq!(said(&shell, cx), no("Type a time"));
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.menu.is_none()));
    assert_eq!(focused(cx), before);

    open(cx);
    let size = cx.update(|window, _| window.viewport_size());
    let corner = Point::new(size.width - px(5.), size.height - px(5.));
    cx.simulate_click(corner, Modifiers::none());
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.menu.is_none()));
    assert_eq!(snoozes(cx).len(), 0);

    open(cx);
    cx.simulate_keystrokes("2 h enter");
    cx.run_until_parked();
    assert_eq!(snoozes(cx).len(), 1);
    assert_eq!(focused(cx), before);
}

#[gpui::test]
fn the_field_stays_while_its_session_is_there(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    right_click(&shell, agent_row(7), cx);
    to_field(&shell, cx);
    cx.simulate_keystrokes("2 h");
    cx.run_until_parked();
    let line = said(&shell, cx);
    // Its turn ends, then it needs the user: the text stays.
    let idle = agent(7, "/busy", SessionStatus::Idle {}, None);
    let blocked = agent(7, "/busy", SessionStatus::Blocked {}, None);
    for (n, row) in [idle, unread(blocked)].into_iter().enumerate() {
        index_delta(
            cx,
            n as u64 + 1,
            vec![chasm_protocol::Op::Upsert(Box::new(row))],
        );
        cx.run_until_parked();
        assert_eq!(said(&shell, cx), line);
    }
    let mut gone = agent(7, "/busy", SessionStatus::Idle {}, None);
    if let Row::Session(s) = &mut gone {
        s.disposition = Some(Disposition::Archived { since_ms: 1 });
    }
    index_delta(cx, 3, vec![chasm_protocol::Op::Upsert(Box::new(gone))]);
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.menu.is_none()));
    cx.simulate_keystrokes("enter");
    assert!(snoozes(cx).is_empty());
}
