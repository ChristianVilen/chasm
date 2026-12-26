use chasm_protocol::layout::{Placed, WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{DaemonRow, SessionStatus};
use gpui::{TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, id, last_acted, serve_chats, workspace_events_for_profile};
use super::*;
use crate::sidebar::model::tests::{of, profile_row, project, session, worktree};
use chasm_protocol::DaemonPhase;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Start {
    Placed,
    Loose,
}

pub(super) fn agent(n: u8, status: SessionStatus) -> Row {
    of("work", session(n, "/repo", Some("p"), status))
}

fn on_github(mut row: Row) -> Row {
    if let Row::Project(project) = &mut row {
        project.github = Some(chasm_protocol::ProjectGithub {
            url: "https://github.com/acme/app".into(),
            choice: None,
            level: None,
            new_issues: 1,
            new_prs: 1,
            open_issues: 1,
            open_prs: 1,
        });
    }
    row
}

pub(super) fn repo() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/repo".into(),
    }
}

pub(super) fn shown(
    cx: &mut TestAppContext,
    start: Start,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let rows = vec![
        Row::Daemon(DaemonRow {
            profiles: vec![profile_row("work", "Work"), profile_row("home", "Home")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        }),
        of("work", on_github(project("p", "Repo", "/repo"))),
        worktree("p", "/repo", Some("main"), true),
        agent(0, SessionStatus::Idle {}),
        agent(1, SessionStatus::New {}),
    ];
    let selected = Row::WorkspaceSelection(WorkspaceSelection {
        rev: LayoutRev(1),
        worktree: Some(repo()),
    });
    let workspace = workspace_events_for_profile(cx, 0, vec![selected], Some("work".into()));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    if start == Start::Loose {
        navigate(&shell, cx, 0);
    }
    (shell, cx)
}

pub(super) fn navigate(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.show_loose(Selection::Agent(id(n)), cx)
    });
    cx.run_until_parked();
    serve_chats(cx);
}

fn return_to(shell: &Entity<Shell>, cx: &mut VisualTestContext, start: Start, n: u8) {
    match start {
        Start::Placed => {
            shell.update(cx, |shell, cx| shell.leave_loose(cx));
            cx.run_until_parked();
            serve_chats(cx);
        }
        Start::Loose => navigate(shell, cx, n),
    }
}

pub(super) fn sent(cx: &mut VisualTestContext, start: Start) -> ActionId {
    last_acted(cx, |action| match start {
        Start::Placed => matches!(
            action,
            Action::Layout(LayoutAction::Place {
                resource: PlaceResource::Agent { .. },
                ..
            })
        ),
        Start::Loose => matches!(
            action,
            Action::NewSession {
                last_picked: true,
                ..
            }
        ),
    })
    .expect("requested agent")
    .0
}

fn request(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| shell.start_worktree(window, cx));
    cx.run_until_parked();
}

fn begin(
    cx: &mut TestAppContext,
    start: Start,
) -> (Entity<Shell>, &mut VisualTestContext, ActionId) {
    let (shell, cx) = shown(cx, start);
    request(&shell, cx);
    let launch = sent(cx, start);
    (shell, cx, launch)
}

pub(super) fn check_form(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8, open: bool) {
    shell.read_with(cx, |shell, cx| {
        let chat = shell.selected_chat().unwrap().read(cx);
        assert_eq!(chat.session(), id::<SessionId>(n));
        assert_eq!(chat.starts_worktree(), open);
    });
}

fn choose_form(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8, keep_open: bool) {
    check_form(shell, cx, n, false);
    request(shell, cx);
    check_form(shell, cx, n, true);
    if !keep_open {
        request(shell, cx);
        check_form(shell, cx, n, false);
    }
}

pub(super) fn done(created: Option<Created>) -> ActResult {
    ActResult::Done {
        created,
        draft_rev: None,
    }
}

pub(super) fn workspace(cx: &mut VisualTestContext, layout: WorktreeLayout) {
    let rev = layout.rev;
    let selected = WorkspaceSelection {
        rev,
        worktree: Some(layout.worktree.clone()),
    };
    let rows = vec![
        Row::WorktreeLayout(layout),
        Row::WorkspaceSelection(selected),
    ];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let seq = hub.read_with(cx, |hub, _| {
        hub.state()
            .snapshots(hub.handle(&Topic::Workspace {}).unwrap())
    });
    let events = workspace_events_for_profile(cx, seq, rows, Some("work".into()));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked();
}

pub(super) fn placement(cx: &mut VisualTestContext) -> (Created, WorktreeLayout) {
    let (window, pane, session) = (id(10), id(11), id(2));
    let mut layout = WorktreeLayout::new(repo(), LayoutRev(2));
    layout
        .open_window(window, pane, Binding::Agent { session }, None, true)
        .unwrap();
    workspace(cx, layout.clone());
    let placed = Created::Placed {
        row: None,
        window,
        pane,
        resource: Placed::Agent { session },
    };
    (placed, layout)
}

pub(super) fn created(cx: &mut VisualTestContext, start: Start, action: ActionId) {
    let result = match start {
        Start::Placed => placement(cx).0,
        Start::Loose => Created::Session { session: id(2) },
    };
    ack(cx, action, done(Some(result)));
}

pub(super) fn index(cx: &mut VisualTestContext, snapshot: bool, rows: Vec<Row>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, snapshot, 1, rows), cx);
    });
    cx.run_until_parked();
    serve_chats(cx);
}

pub(super) fn facts(cx: &mut VisualTestContext) {
    index(cx, false, vec![agent(2, SessionStatus::New {})]);
}

fn ask_profile(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    action: ActionId,
    key: &str,
) -> Option<ActionId> {
    let reason = Rejection::ProfileRequired {
        path: "/repo".into(),
    };
    ack(cx, action, ActResult::Rejected { reason });
    shell.update_in(cx, |shell, window, cx| {
        shell.run(prefix::Cmd::LastProfile, window, cx);
        assert!(shell.switcher.is_some());
        assert!(shell.switching.is_none());
    });
    cx.simulate_keystrokes(key);
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| assert!(shell.switcher.is_none()));
    last_acted(cx, |a| matches!(a, Action::AssignPlaceProfile { .. })).map(|(id, _)| id)
}

fn retry(cx: &mut TestAppContext, start: Start) {
    let (shell, cx, first) = begin(cx, start);
    navigate(&shell, cx, 1);
    check_form(&shell, cx, 1, false);
    let assign = ask_profile(&shell, cx, first, "enter").unwrap();
    ack(cx, assign, done(None));
    let mut launch = sent(cx, start);
    assert_ne!(launch, first);
    if start == Start::Placed {
        workspace(cx, WorktreeLayout::new(repo(), LayoutRev(1)));
        let reason = Rejection::LayoutConflict {
            current: Some(LayoutRev(1)),
        };
        ack(cx, launch, ActResult::Rejected { reason });
        let retry = sent(cx, start);
        assert_ne!(retry, launch);
        let rebased = last_acted(cx, |a| {
            matches!(a,
                Action::Layout(LayoutAction::Place { target, .. }) if target.base_rev == Some(LayoutRev(1))
            )
        });
        assert_eq!(rebased.map(|(id, _)| id), Some(retry));
        launch = retry;
    }
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    // Dismissing another session's form must leave this request intact.
    choose_form(&shell, cx, 1, false);
    navigate(&shell, cx, 0);
    created(cx, start, launch);
    check_form(&shell, cx, 2, false);
    // Its Index row arrives while a different blank Git chat is active.
    navigate(&shell, cx, 1);
    facts(cx);
    check_form(&shell, cx, 1, false);
    return_to(&shell, cx, start, 2);
    check_form(&shell, cx, 2, true);
    // The request is spent. The same command now toggles the form.
    request(&shell, cx);
    check_form(&shell, cx, 2, false);
    navigate(&shell, cx, 1);
    return_to(&shell, cx, start, 2);
    check_form(&shell, cx, 2, false);
    request(&shell, cx);
    check_form(&shell, cx, 2, true);
    assert_eq!(sent(cx, start), launch);
}

#[gpui::test]
fn placed_agent_waits_for_its_own_chat_through_profile_and_layout_retries(cx: &mut TestAppContext) {
    retry(cx, Start::Placed);
}

#[gpui::test]
fn loose_agent_waits_for_its_own_chat_through_profile_retry(cx: &mut TestAppContext) {
    retry(cx, Start::Loose);
}

fn cancel_and_reject(cx: &mut TestAppContext, start: Start) {
    let (shell, cx, first) = begin(cx, start);
    assert!(ask_profile(&shell, cx, first, "escape").is_none());
    navigate(&shell, cx, 1);
    check_form(&shell, cx, 1, false);
    return_to(&shell, cx, start, 0);
    request(&shell, cx);
    let second = sent(cx, start);
    assert_ne!(first, second);
    let reason = Rejection::NotFound {};
    ack(cx, second, ActResult::Rejected { reason });
    shell.update(cx, |shell, cx| shell.new_agent(cx));
    let plain = sent(cx, start);
    assert_ne!(plain, second);
    navigate(&shell, cx, 1);
    check_form(&shell, cx, 1, false);
    created(cx, start, plain);
    facts(cx);
    check_form(&shell, cx, 2, false);
}

#[gpui::test]
fn cancelled_or_rejected_placement_leaves_the_next_chat_alone(cx: &mut TestAppContext) {
    cancel_and_reject(cx, Start::Placed);
}

#[gpui::test]
fn cancelled_or_rejected_loose_start_leaves_the_next_chat_alone(cx: &mut TestAppContext) {
    cancel_and_reject(cx, Start::Loose);
}

fn late_placement(cx: &mut TestAppContext, keep_open: bool) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    let (placed, _) = placement(cx);
    facts(cx);
    choose_form(&shell, cx, 2, keep_open);
    ack(cx, launch, done(Some(placed)));
    check_form(&shell, cx, 2, keep_open);
}

#[gpui::test]
fn a_late_result_respects_a_form_the_user_opened(cx: &mut TestAppContext) {
    late_placement(cx, true);
}

#[gpui::test]
fn a_late_result_respects_a_form_the_user_closed(cx: &mut TestAppContext) {
    late_placement(cx, false);
}

fn switch_tabs_before_result(cx: &mut TestAppContext, keep_open: bool) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    let (placed, mut layout) = placement(cx);
    facts(cx);
    choose_form(&shell, cx, 2, keep_open);

    layout.rev = LayoutRev(3);
    let other = Binding::Agent { session: id(1) };
    layout
        .open_window(id(12), id(13), other, None, true)
        .unwrap();
    workspace(cx, layout.clone());
    serve_chats(cx);
    check_form(&shell, cx, 1, false);
    ack(cx, launch, done(Some(placed)));
    check_form(&shell, cx, 1, false);
    shell.read_with(cx, |shell, _| {
        assert!(shell.dismissed_worktree_forms.is_empty())
    });

    layout.rev = LayoutRev(4);
    layout.select_window(id(10)).unwrap();
    workspace(cx, layout);
    serve_chats(cx);
    check_form(&shell, cx, 2, keep_open);
    request(&shell, cx);
    check_form(&shell, cx, 2, !keep_open);
    assert_eq!(sent(cx, Start::Placed), launch);
}

#[gpui::test]
fn a_late_placement_respects_dismissal_across_tabs(cx: &mut TestAppContext) {
    switch_tabs_before_result(cx, false);
}

#[gpui::test]
fn a_late_placement_keeps_the_form_open_across_tabs(cx: &mut TestAppContext) {
    switch_tabs_before_result(cx, true);
}

fn send_worktree(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    &mut VisualTestContext,
    ActionId,
    WorktreeLayout,
) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    let (placed, layout) = placement(cx);
    facts(cx);
    ack(cx, launch, done(Some(placed)));
    check_form(&shell, cx, 2, true);
    cx.update(|window, cx| {
        Actions::global(cx).update(cx, |a, cx| {
            a.edited(id(2), "  fix it  ", cx);
            a.set_attachments(
                id(2),
                vec![chasm_model::Attachment::Image {
                    blob: "a".repeat(64).parse().unwrap(),
                    media_type: "image/png".into(),
                    width: 1,
                    height: 1,
                    bytes: 1,
                    name: None,
                    layout: None,
                    callouts: None,
                }],
                cx,
            );
        });
        shell
            .read(cx)
            .selected_chat()
            .unwrap()
            .read(cx)
            .composer_focus(cx)
            .unwrap()
            .focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (op, _) = last_acted(cx, |a| {
        matches!(a, Action::CreateWorktree { prompt: Some(text), attachments, .. }
        if text == "fix it" && attachments.len() == 1)
    })
    .unwrap();
    (shell, cx, op, layout)
}

fn send_and_switch(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext, ActionId) {
    let (shell, cx, op, mut layout) = send_worktree(cx);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().downgrade());
    layout.rev = LayoutRev(3);
    layout
        .open_window(
            id(12),
            id(13),
            Binding::Agent { session: id(1) },
            None,
            true,
        )
        .unwrap();
    workspace(cx, layout);
    serve_chats(cx);
    check_form(&shell, cx, 1, false);
    assert!(chat.upgrade().is_none());
    (shell, cx, op)
}

fn worktree_created() -> ActResult {
    done(Some(Created::Worktree {
        path: "/other".into(),
        session: Some(id(3)),
        existing: false,
    }))
}

fn saved(rev: u64) -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: Some(chasm_protocol::DraftRev(rev)),
    }
}

#[gpui::test]
fn a_worktree_sent_before_switching_tabs_discards_the_saved_source(cx: &mut TestAppContext) {
    let (shell, cx, op) = send_and_switch(cx);
    let (save, _) = last_acted(cx, |a| matches!(a, Action::SetDraft { .. })).unwrap();
    ack(cx, op, worktree_created());
    ack(cx, save, saved(2));
    let (clear, _) = last_acted(cx, |a| {
        matches!(a, Action::SetDraft { session, text, attachments, base_rev }
        if *session == id(2) && text.is_empty() && attachments.is_empty() && base_rev.0 == 2)
    })
    .expect("clear the sent draft");
    let archive =
        |a: &Action| matches!(a, Action::Archive { session, force: false } if *session == id(2));
    assert!(last_acted(cx, archive).is_none());
    ack(cx, clear, saved(3));
    assert!(last_acted(cx, archive).is_some());
    check_form(&shell, cx, 1, false);
}

fn listed(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) -> bool {
    shell.read_with(cx, |shell, _| !shell.gone.sessions.contains(&id(n)))
}

/// The line of the draft goes with the answer that brings the new agent's,
/// and comes back if chasmd keeps the session.
#[gpui::test]
fn a_used_draft_leaves_the_sidebar_as_its_agent_comes(cx: &mut TestAppContext) {
    let (shell, cx, op, _) = send_worktree(cx);
    assert!(listed(&shell, cx, 2));
    ack(cx, op, worktree_created());
    let archive = |a: &Action| matches!(a, Action::Archive { .. });
    assert!(last_acted(cx, archive).is_none());
    assert!(!listed(&shell, cx, 2));
    for rev in 2..4 {
        let (save, _) = last_acted(cx, |a| matches!(a, Action::SetDraft { .. })).unwrap();
        ack(cx, save, saved(rev));
        assert!(!listed(&shell, cx, 2));
    }
    let (archive, _) = last_acted(cx, archive).unwrap();
    let reason = Rejection::NotFound {};
    ack(cx, archive, ActResult::Rejected { reason });
    assert!(listed(&shell, cx, 2));
}

#[gpui::test]
fn a_used_draft_typed_in_again_is_listed_again(cx: &mut TestAppContext) {
    let (shell, cx, op) = send_and_switch(cx);
    ack(cx, op, worktree_created());
    assert!(!listed(&shell, cx, 2));
    cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.edited(id(2), "next", cx)));
    cx.run_until_parked();
    assert!(listed(&shell, cx, 2));
}

/// The new agent's chat, opened by the answer to its launch, with its
/// `Live` not in yet. `setup` tells whether its worktree's setup still runs.
fn opened_before_live(cx: &mut TestAppContext, setup: bool) -> (&mut VisualTestContext, ActionId) {
    use crate::sidebar::model::tests::setup_row;
    use chasm_protocol::{WorktreeOpRow, WorktreeOpState};
    let (shell, cx, op, _) = send_worktree(cx);
    let mut rows = vec![agent(3, SessionStatus::New {})];
    if setup {
        rows.push(Row::WorktreeOp(Box::new(WorktreeOpRow {
            session: Some(id(3)),
            ..setup_row(op, "/other", WorktreeOpState::Running {})
        })));
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 2, rows), cx);
    });
    ack(cx, op, worktree_created());
    check_form(&shell, cx, 3, false);
    (cx, op)
}

/// A session's `Live` with the prompt it was made with still queued.
fn first_queued(op: ActionId) -> chasm_protocol::LiveSnapshot {
    chasm_protocol::LiveSnapshot {
        queued: vec![chasm_protocol::QueuedPrompt {
            action: op,
            text: "fix it".into(),
            attachments: Vec::new(),
            mode: chasm_protocol::SendMode::Queue,
            source: None,
            queued_ms: 0,
            editable: true,
        }],
        ..crate::chat::tests::live(1, "")
    }
}

/// A chat that opens with its agent's prompt has nothing to load, and can
/// be used once it is in.
fn nothing_shows_loading(cx: &mut VisualTestContext) {
    assert!(!cx.update(|_, cx| SyncHub::global(cx).read(cx).state().can_act()));
    assert!(cx.debug_bounds("loading-messages").is_none());
    assert!(cx.debug_bounds("read-only").is_none());
}

#[gpui::test]
fn a_started_chat_shows_its_prompt_before_its_state_is_in(cx: &mut TestAppContext) {
    let (cx, op) = opened_before_live(cx, false);
    assert!(cx.debug_bounds("prompt-bubble").is_some());
    nothing_shows_loading(cx);
    super::tests::serve_chats_with(cx, first_queued(op));
    assert!(cx.debug_bounds("prompt-bubble").is_some());
}

#[gpui::test]
fn a_prompt_that_waits_for_the_setup_isnt_shown_as_sent(cx: &mut TestAppContext) {
    let (cx, op) = opened_before_live(cx, true);
    assert!(cx.debug_bounds("prompt-bubble").is_none());
    assert!(cx.debug_bounds("Add more while you wait").is_some());
    nothing_shows_loading(cx);
    super::tests::serve_chats_with(cx, first_queued(op));
    assert!(cx.debug_bounds("prompt-bubble").is_none());
}

#[gpui::test]
fn a_launch_in_the_selected_chat_shows_the_new_agent(cx: &mut TestAppContext) {
    let (shell, cx, op, _) = send_worktree(cx);
    ack(cx, op, worktree_created());
    check_form(&shell, cx, 3, false);
}

#[gpui::test]
fn a_launch_reply_before_the_next_frame_respects_navigation(cx: &mut TestAppContext) {
    let (shell, cx, op, _) = send_worktree(cx);
    shell.update(cx, |shell, cx| {
        shell.show_loose(Selection::Agent(id(1)), cx);
        shell.hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id: op,
                    result: worktree_created(),
                }],
                cx,
            );
        });
    });
    cx.run_until_parked();
    check_form(&shell, cx, 1, false);
}

#[gpui::test]
fn launch_progress_consumes_the_draft_once_even_offscreen(cx: &mut TestAppContext) {
    use crate::sidebar::model::tests::setup_row;
    use chasm_protocol::{WorktreeOpRow, WorktreeOpState};
    let (shell, cx, op) = send_and_switch(cx);
    let row = Row::WorktreeOp(Box::new(WorktreeOpRow {
        session: Some(id(3)),
        ..setup_row(op, "/other", WorktreeOpState::Running {})
    }));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 2, vec![row]), cx);
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, cx| {
            assert!(a.draft(id(2)).unwrap().is_blank());
            a.edited(id(2), "next", cx);
        })
    });
    ack(cx, op, worktree_created());
    check_draft(cx, "next", 0);
    check_form(&shell, cx, 1, false);
}

fn check_draft(cx: &mut VisualTestContext, text: &str, images: usize) {
    cx.update(|_, cx| {
        let actions = Actions::global(cx);
        let draft = actions.read(cx).draft(id(2)).unwrap();
        assert_eq!(draft.text(), text);
        assert_eq!(draft.attachments().len(), images);
    });
    assert!(last_acted(cx, |a| matches!(a, Action::Archive { .. })).is_none());
}

#[gpui::test]
fn a_launch_leaves_an_edited_draft_alone(cx: &mut TestAppContext) {
    let (_shell, cx, op) = send_and_switch(cx);
    cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.edited(id(2), "next", cx)));
    ack(cx, op, worktree_created());
    check_draft(cx, "next", 1);
}

#[gpui::test]
fn a_launch_respects_an_attachment_change_alone(cx: &mut TestAppContext) {
    let (_shell, cx, op) = send_and_switch(cx);
    cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.set_attachments(id(2), vec![], cx)));
    ack(cx, op, worktree_created());
    check_draft(cx, "  fix it  ", 0);
}

#[gpui::test]
fn a_stopped_launch_preserves_the_whole_draft(cx: &mut TestAppContext) {
    let (_shell, cx, op) = send_and_switch(cx);
    let reason = Rejection::WorktreeFailed(chasm_protocol::WorktreeFailure {
        stage: chasm_protocol::WorktreeStage::Stopped,
        message: "stopped".into(),
        exit_code: None,
        output: String::new(),
        truncated: false,
    });
    ack(cx, op, ActResult::Rejected { reason });
    check_draft(cx, "  fix it  ", 1);
}

#[gpui::test]
fn a_rejected_launch_leaves_the_form_ready_to_retry(cx: &mut TestAppContext) {
    let (shell, cx, op, _) = send_worktree(cx);
    ack(
        cx,
        op,
        ActResult::Rejected {
            reason: Rejection::WorktreeBusy {},
        },
    );
    check_draft(cx, "  fix it  ", 1);
    check_form(&shell, cx, 2, true);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (retry, _) = last_acted(cx, |a| matches!(a, Action::CreateWorktree { .. })).unwrap();
    assert_ne!(retry, op);
}

#[gpui::test]
fn choosing_an_existing_worktree_dismisses_the_form_before_placement(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    let (placed, _) = placement(cx);
    facts(cx);
    cx.update(|_, cx| crate::chat::launch::init(cx));
    cx.simulate_keystrokes("alt-l");
    cx.run_until_parked();
    check_form(&shell, cx, 2, false);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    check_form(&shell, cx, 2, false);
    navigate(&shell, cx, 1);
    ack(cx, launch, done(Some(placed)));
    assert_ne!(sent(cx, Start::Placed), launch);
    return_to(&shell, cx, Start::Placed, 2);
    check_form(&shell, cx, 2, false);
}

#[gpui::test]
fn reopening_the_location_menu_overrides_an_earlier_dismissal(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    let (placed, _) = placement(cx);
    facts(cx);
    choose_form(&shell, cx, 2, false);
    navigate(&shell, cx, 1);
    return_to(&shell, cx, Start::Placed, 2);
    cx.update(|_, cx| crate::chat::launch::init(cx));
    cx.simulate_keystrokes("alt-l down enter");
    cx.run_until_parked();
    check_form(&shell, cx, 2, true);
    // The result can arrive before the next frame drops the reopened chat.
    shell.update(cx, |shell, cx| {
        shell.show_loose(Selection::Agent(id(1)), cx);
        shell.hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id: launch,
                    result: done(Some(placed)),
                }],
                cx,
            );
        });
    });
    cx.run_until_parked();
    check_form(&shell, cx, 1, false);
    return_to(&shell, cx, Start::Placed, 2);
    check_form(&shell, cx, 2, true);
}

/// The location list only shows where else the prompt can run.
#[gpui::test]
fn closing_the_location_list_leaves_the_place_as_it_was(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    created(cx, Start::Placed, launch);
    facts(cx);
    cx.update(|_, cx| crate::chat::launch::init(cx));
    let listed = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            shell.selected_chat().unwrap().read(cx).lists_locations()
        })
    };
    for open in [true, false] {
        check_form(&shell, cx, 2, open);
        for beside in [false, true] {
            cx.simulate_keystrokes("alt-l");
            cx.run_until_parked();
            assert!(listed(&shell, cx));
            // Nor is an open list a choice.
            check_form(&shell, cx, 2, open);
            if beside {
                let at = gpui::point(gpui::px(600.), gpui::px(200.));
                cx.simulate_click(at, Default::default());
            } else {
                cx.simulate_keystrokes("escape");
            }
            cx.run_until_parked();
            assert!(!listed(&shell, cx));
            check_form(&shell, cx, 2, open);
        }
        if open {
            request(&shell, cx);
        }
    }
    cx.simulate_keystrokes("alt-l down enter");
    cx.run_until_parked();
    check_form(&shell, cx, 2, true);
}

#[gpui::test]
fn a_late_loose_result_respects_dismissal_across_chats(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Loose);
    facts(cx);
    navigate(&shell, cx, 2);
    choose_form(&shell, cx, 2, false);
    navigate(&shell, cx, 1);
    created(cx, Start::Loose, launch);
    check_form(&shell, cx, 2, false);
    shell.read_with(cx, |shell, _| {
        assert!(shell.dismissed_worktree_forms.is_empty())
    });
}

#[gpui::test]
fn history_keeps_a_covered_chat_from_spending_the_request(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    created(cx, Start::Placed, launch);
    shell.update_in(cx, |shell, window, cx| shell.open_history(window, cx));
    cx.run_until_parked();
    facts(cx);
    check_form(&shell, cx, 2, false);
    shell.update(cx, |shell, cx| shell.close_page(cx));
    cx.run_until_parked();
    check_form(&shell, cx, 2, true);
}

#[gpui::test]
fn settings_and_history_take_each_other_s_place_and_close(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Placed);
    created(cx, Start::Placed, launch);
    shell.update_in(cx, |shell, window, cx| shell.open_settings(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.settings.is_some() && shell.history.is_none() && shell.page_open())
    });
    // A covered chat waits under Settings as it does under History.
    facts(cx);
    check_form(&shell, cx, 2, false);
    shell.update_in(cx, |shell, window, cx| shell.open_history(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.settings.is_none() && shell.history.is_some())
    });
    shell.update_in(cx, |shell, window, cx| shell.open_settings(window, cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.settings.is_some() && shell.history.is_none())
    });
    shell.update(cx, |shell, cx| shell.close_page(cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| assert!(!shell.page_open()));
    check_form(&shell, cx, 2, true);
}

fn busy_retry(cx: &mut TestAppContext, intent: AgentIntent) {
    let (shell, cx) = shown(cx, Start::Loose);
    shell.update(cx, |shell, cx| {
        shell.new_agent_with_intent(intent.clone(), cx)
    });
    let launch = sent(cx, Start::Loose);
    let assign = ask_profile(&shell, cx, launch, "enter").unwrap();
    shell.update(cx, |shell, cx| shell.new_agent(cx));
    let other = sent(cx, Start::Loose);
    assert_ne!(other, launch);
    ack(cx, assign, done(None));
    assert_eq!(sent(cx, Start::Loose), other);
    if intent == AgentIntent::Chat {
        shell.read_with(cx, |shell, _| {
            let (hint, _) = shell.hint.as_ref().unwrap();
            assert!(hint.contains("start the agent again"));
        });
    }
    ack(cx, other, done(Some(Created::Session { session: id(1) })));
    let retry = sent(cx, Start::Loose);
    if intent == AgentIntent::Chat {
        assert_eq!(retry, other);
        return;
    }
    assert_ne!(retry, other);
    created(cx, Start::Loose, retry);
    facts(cx);
    check_form(&shell, cx, 2, true);
}

#[gpui::test]
fn a_worktree_retry_waits_for_an_in_flight_chat(cx: &mut TestAppContext) {
    busy_retry(cx, AgentIntent::NewWorktree);
}

#[gpui::test]
fn an_ordinary_retry_yields_to_an_in_flight_chat(cx: &mut TestAppContext) {
    busy_retry(cx, AgentIntent::Chat);
}

#[gpui::test]
fn a_profile_change_during_assignment_cancels_the_start(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Loose);
    let assign = ask_profile(&shell, cx, launch, "enter").unwrap();
    let events = workspace_events_for_profile(cx, 1, vec![], Some("home".into()));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    ack(cx, assign, done(None));
    assert_eq!(sent(cx, Start::Loose), launch);
}

#[gpui::test]
fn an_unseen_session_missing_from_a_fresh_snapshot_is_forgotten(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Loose);
    created(cx, Start::Loose, launch);
    index(cx, true, vec![]);
    shell.read_with(cx, |shell, _| {
        assert!(shell.pending_worktree_forms.is_empty())
    });
}

#[gpui::test]
fn a_session_outside_a_project_does_not_wait_for_a_form(cx: &mut TestAppContext) {
    let (shell, cx, launch) = begin(cx, Start::Loose);
    created(cx, Start::Loose, launch);
    let row = of("work", session(2, "/outside", None, SessionStatus::New {}));
    index(cx, false, vec![row]);
    shell.read_with(cx, |shell, _| {
        assert!(shell.pending_worktree_forms.is_empty())
    });
}

#[gpui::test]
fn an_unselected_worktree_uses_a_listed_git_project(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let events = workspace_events_for_profile(cx, 1, vec![], Some("work".into()));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    let mut folder = project("f", "AAA", "/folder");
    if let Row::Project(f) = &mut folder {
        f.kind = ProjectKind::Folder;
    }
    let rows = vec![
        of("work", folder),
        worktree("f", "/folder", None, true),
        of(
            "work",
            session(3, "/folder", Some("f"), SessionStatus::Idle {}),
        ),
    ];
    index(cx, false, rows);
    request(&shell, cx);
    let (_, action) = last_acted(cx, |a| {
        matches!(a, Action::Layout(LayoutAction::Place { .. }))
    })
    .expect("requested placement");
    assert!(matches!(
        action,
        Action::Layout(LayoutAction::Place {
            target,
            resource: PlaceResource::Agent {
                last_picked: true,
                ..
            },
            ..
        }) if target == workspace::target(&repo())
    ));
}

#[gpui::test]
fn an_exited_slot_gives_its_keys_to_the_new_run_unless_focus_moved(cx: &mut TestAppContext) {
    use crate::sidebar::model::tests::terminal;
    use chasm_protocol::{
        TerminalKind, TerminalLifecycle as Life,
        layout::{Axis, Side},
    };
    cx.update(chasm_ui::theme::init);
    cx.update(crate::chooser::init);
    let (shell, cx) = shown(cx, Start::Placed);
    let (_, mut layout) = placement(cx);
    let Row::Terminal(mut t) = terminal(3, "p", "/repo", TerminalKind::Shell) else {
        unreachable!()
    };
    let tid = t.id;
    t.lifecycle = Life::Exited {
        status: Some(127),
        signal: None,
    };
    index(
        cx,
        false,
        vec![agent(2, SessionStatus::New {}), Row::Terminal(t.clone())],
    );
    layout
        .split_background(
            id(10),
            id(11),
            id(12),
            id(13),
            Binding::Terminal { terminal: tid },
            Axis::LeftRight,
            Side::After,
        )
        .unwrap();
    layout.select_pane(id(10), id(12)).unwrap();
    layout.rev = LayoutRev(3);
    workspace(cx, layout);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let publish = |cx: &mut VisualTestContext, seq, run, lifecycle| {
        let row = Row::Terminal(chasm_protocol::TerminalRow {
            run: RunSeq(run),
            lifecycle,
            ..t.clone()
        });
        hub.update(cx, |hub, cx| {
            let topic = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(topic, false, seq, vec![row]), cx);
        });
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("enter");
    assert!(last_acted(cx, |a| matches!(a, Action::ReopenTerminal { .. })).is_some());
    publish(cx, 2, 2, Life::Starting {});
    publish(cx, 3, 2, Life::Running {});
    shell.update_in(cx, |s, w, cx| {
        assert!(s.terminals[&tid].pane.focus_handle(cx).is_focused(w))
    });
    publish(
        cx,
        4,
        2,
        Life::Exited {
            status: Some(1),
            signal: None,
        },
    );
    cx.simulate_keystrokes("enter");
    publish(cx, 5, 3, Life::Starting {});
    publish(cx, 6, 3, Life::Running {});
    shell.update_in(cx, |s, w, cx| {
        assert!(s.terminals[&tid].pane.focus_handle(cx).is_focused(w))
    });
    publish(cx, 7, 4, Life::Starting {});
    shell.update_in(cx, |s, w, cx| s.open_palette(None, w, cx));
    publish(cx, 8, 4, Life::Running {});
    shell.update_in(cx, |s, w, cx| {
        assert!(!s.terminals[&tid].pane.focus_handle(cx).is_focused(w))
    });
    cx.simulate_keystrokes("escape");
    shell.update_in(cx, |s, w, cx| {
        assert!(s.chooser.is_none());
        assert!(s.terminals[&tid].pane.focus_handle(cx).is_focused(w))
    });
    publish(cx, 9, 5, Life::Starting {});
    shell.update_in(cx, |s, w, cx| w.focus(&s.focus, cx));
    publish(cx, 10, 5, Life::Running {});
    shell.update_in(cx, |s, w, _| assert!(s.focus.is_focused(w)));
}

/// A tab of `/repo` beside its chat, whose terminal, running `command`,
/// waits for the worktree's setup, and is selected.
fn waiting<'a>(
    cx: &'a mut TestAppContext,
    command: Option<&str>,
) -> (
    Entity<Shell>,
    chasm_protocol::TerminalRow,
    &'a mut VisualTestContext,
) {
    use crate::sidebar::model::tests::terminal;
    use chasm_protocol::layout::{Axis, Side};
    use chasm_protocol::{TerminalKind, TerminalLifecycle};
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = shown(cx, Start::Placed);
    let (_, mut layout) = placement(cx);
    let Row::Terminal(mut t) = terminal(3, "p", "/repo", TerminalKind::Shell) else {
        unreachable!()
    };
    t.lifecycle = TerminalLifecycle::Waiting {};
    t.command = command.map(|command| chasm_protocol::TerminalCommand {
        command: command.into(),
        name: None,
    });
    t.foreground = None;
    index(
        cx,
        false,
        vec![agent(2, SessionStatus::New {}), Row::Terminal(t.clone())],
    );
    layout
        .split_background(
            id(10),
            id(11),
            id(12),
            id(13),
            Binding::Terminal { terminal: t.id },
            Axis::LeftRight,
            Side::After,
        )
        .unwrap();
    layout.select_pane(id(10), id(12)).unwrap();
    layout.rev = LayoutRev(3);
    workspace(cx, layout);
    (shell, t, cx)
}

fn publish(cx: &mut VisualTestContext, seq: u64, row: Row) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let topic = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(topic, false, seq, vec![row]), cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn what_is_typed_before_a_shell_runs_is_kept_for_it(cx: &mut TestAppContext) {
    let (shell, mut t, cx) = waiting(cx, None);
    assert!(cx.debug_bounds("shell-waits").is_some());
    cx.simulate_keystrokes("l s x backspace enter p");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("wd".into()));
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.run_until_parked();
    let typed = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.typed.get(&t.id).cloned())
    };
    assert_eq!(typed(&shell, cx).as_deref(), Some("ls\npwd"));
    assert!(cx.debug_bounds("shell-typed").is_some());
    t.lifecycle = chasm_protocol::TerminalLifecycle::Running {};
    publish(cx, 2, Row::Terminal(t.clone()));
    assert_eq!(shell.read_with(cx, |s, _| s.typed.len()), 0);
    shell.update_in(cx, |s, w, cx| {
        assert!(s.terminals[&t.id].pane.focus_handle(cx).is_focused(w))
    });
}

#[gpui::test]
fn a_command_that_waits_can_start_once_the_setup_failed(cx: &mut TestAppContext) {
    use crate::sidebar::model::tests::setup_row;
    use chasm_protocol::{WorktreeFailure, WorktreeOpRow, WorktreeOpState, WorktreeStage};
    let (shell, t, cx) = waiting(cx, Some("npm run dev"));
    assert!(cx.debug_bounds("command-waits").is_some());
    // It is no shell: nothing typed is kept for it.
    cx.simulate_keystrokes("l s");
    assert_eq!(shell.read_with(cx, |s, _| s.typed.len()), 0);
    let start: &'static str = Box::leak(format!("start-{}", t.id).into_boxed_str());
    let op = setup_row(id(20), "/repo", WorktreeOpState::Running {});
    publish(cx, 2, Row::WorktreeOp(Box::new(op.clone())));
    assert!(cx.debug_bounds(start).is_none());
    let failure = WorktreeFailure {
        stage: WorktreeStage::Hook,
        message: "npm install failed".into(),
        exit_code: Some(1),
        output: String::new(),
        truncated: false,
    };
    let state = WorktreeOpState::Failed { failure };
    // Without its files there is nothing to start in.
    let placed = WorktreeOpRow {
        state: state.clone(),
        placed: true,
        ..op.clone()
    };
    publish(cx, 3, Row::WorktreeOp(Box::new(placed)));
    assert!(cx.debug_bounds(start).is_none());
    publish(
        cx,
        4,
        Row::WorktreeOp(Box::new(WorktreeOpRow { state, ..op })),
    );
    let at = cx.debug_bounds(start).expect("a start button").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    let asked = last_acted(
        cx,
        |a| matches!(a, Action::StartTerminal { terminal } if *terminal == t.id),
    );
    assert!(asked.is_some());
}

#[gpui::test]
fn script_shortcuts_and_palette_capture_the_same_placed_chat(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let (_, mut layout) = placement(cx);
    facts(cx);
    let yaml = "scripts:\n  dev: { command: start, title: Start server }\n  logs: { command: logs }\nkeys:\n  prefix:\n    d: script dev\n  direct:\n    ctrl-shift-u: script dev\n";
    let saved = shell.update(cx, |shell, cx| {
        let config = chasm_config::parse(yaml, "", std::path::Path::new("/"))
            .config
            .unwrap();
        shell.interaction.keys = config.keys;
        shell.interaction.scripts = config.scripts;
        shell.keymap = crate::keymap::Keymap::new(&shell.interaction);
        let items = shell.palette_items(&shell.palette_origin(false, cx), cx);
        let item = items.iter().find(|i| i.name == "script dev").unwrap();
        assert_eq!(item.title, "Start server");
        assert_eq!(item.keys.len(), 2);
        assert!(item.keys[0].direct && !item.keys[1].direct);
        let terminal = shell.palette_items(&shell.palette_origin(true, cx), cx);
        let dev = terminal.iter().find(|i| i.name == "script dev").unwrap();
        assert_eq!(dev.keys, &item.keys[1..]);
        assert!(
            items
                .iter()
                .any(|i| i.name == "script logs" && i.keys.is_empty())
        );
        let crate::palette::Run::Script(Some(call)) = &item.run else {
            panic!("{item:?}")
        };
        assert_eq!(**call, shell.capture_script(0, cx).unwrap());
        shell.switching = Some(profiles::Switch {
            id: chasm_client::new_action_id(),
            from: shell.profile.clone(),
            to: "other".into(),
        });
        assert!(shell.capture_script(0, cx).is_err());
        crate::keymap::apply(&shell.keymap, cx);
        call.clone()
    });
    cx.simulate_keystrokes("ctrl-shift-u");
    shell.update(cx, |shell, _| {
        assert!(shell.prefix.held.as_ref().is_some_and(|h| h.is("u")));
        shell.switching = None;
        shell.prefix.held = None;
    });
    layout
        .open_window(
            id(21),
            id(22),
            Binding::Agent { session: id(1) },
            None,
            true,
        )
        .unwrap();
    layout.rev = LayoutRev(3);
    workspace(cx, layout);
    assert_eq!(saved.pane, id(11));
    assert_eq!(saved.profile, "work");
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.place.as_ref().unwrap().pane, id(22))
    });
}

/// A click on a stat in an agent's header opens the changes panel on that
/// agent's worktree at the scope the stat counts, for a worktree nested in
/// the main checkout and for the main checkout itself.
#[gpui::test]
fn header_stats_open_their_scope_in_the_changes_panel(cx: &mut TestAppContext) {
    use chasm_protocol::{ChangeScope, DiffStat};
    cx.update(crate::changes::init);
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let stat = |files, added, deleted| {
        Some(DiffStat {
            files,
            added,
            deleted,
        })
    };
    let with_stats = |row: Row, diff, uncommitted, base: Option<&str>| match row {
        Row::Worktree(w) => Row::Worktree(chasm_protocol::WorktreeRow {
            diff,
            uncommitted,
            base: base.map(Into::into),
            commits: 2,
            ..w
        }),
        row => panic!("not a worktree: {row:?}"),
    };
    let nested = "/repo/.worktrees/topic";
    // Placed as chasmd places them.
    let in_worktree = |n, path: &str| match session(n, path, Some("p"), SessionStatus::Idle {}) {
        Row::Session(s) => of(
            "work",
            Row::Session(chasm_protocol::SessionSummary {
                worktree: Some(WorktreeRef {
                    project: ProjectId("p".into()),
                    path: path.into(),
                }),
                ..s
            }),
        ),
        row => row,
    };
    let rows = vec![
        Row::Daemon(DaemonRow {
            profiles: vec![profile_row("work", "Work")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        }),
        of("work", project("p", "Repo", "/repo")),
        with_stats(
            worktree("p", "/repo", Some("main"), true),
            stat(1, 4, 0),
            stat(1, 4, 0),
            None,
        ),
        with_stats(
            worktree("p", nested, Some("topic"), false),
            stat(5, 80, 2),
            stat(1, 3, 1),
            Some("main"),
        ),
        in_worktree(0, nested),
        in_worktree(1, "/repo"),
    ];
    let selected = Row::WorkspaceSelection(WorkspaceSelection {
        rev: LayoutRev(1),
        worktree: Some(repo()),
    });
    let workspace = workspace_events_for_profile(cx, 0, vec![selected], Some("work".into()));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();

    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("the header shows {id}"))
            .center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    };
    let shown = |cx: &mut VisualTestContext| {
        let panel = shell
            .read_with(cx, |s, _| s.shown_changes().cloned())
            .expect("the changes panel is open");
        panel.read_with(cx, |p, _| {
            let (worktree, scope) = p.showing();
            (worktree.cloned(), scope.clone())
        })
    };
    let topic = WorktreeRef {
        project: ProjectId("p".into()),
        path: nested.into(),
    };

    navigate(&shell, cx, 0);
    click(cx, "header-branch-/repo/.worktrees/topic");
    assert_eq!(shown(cx), (Some(topic.clone()), ChangeScope::Branch {}));
    click(cx, "header-uncommitted-/repo/.worktrees/topic");
    assert_eq!(shown(cx), (Some(topic), ChangeScope::Uncommitted {}));

    // The main checkout's branch stat is its uncommitted one, so it shows
    // only that.
    shell.update(cx, |s, cx| s.close_changes(cx));
    navigate(&shell, cx, 1);
    assert!(cx.debug_bounds("header-branch-/repo").is_none());
    click(cx, "header-uncommitted-/repo");
    assert_eq!(shown(cx), (Some(repo()), ChangeScope::Uncommitted {}));
}

#[gpui::test]
fn the_undo_key_outside_a_field_takes_back_an_archive(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Loose);
    cx.update(|_, cx| crate::shell::bind_static(cx));
    let undone = |cx: &mut VisualTestContext| {
        last_acted(cx, |a| matches!(a, Action::UndoArchive { .. })).is_some()
    };
    let composer = shell.read_with(cx, |s, cx| {
        let chat = s.selected_chat().unwrap().read(cx);
        chat.composer_editor().focus_handle(cx)
    });
    // With nothing on offer the key does nothing.
    shell.update_in(cx, |s, w, cx| w.focus(&s.focus, cx));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    shell.update(cx, |s, cx| s.focus_act(id(0), FocusOp::Archive, cx));
    cx.run_until_parked();
    let (archive, _) = last_acted(cx, |a| matches!(a, Action::Archive { .. })).expect("archive");
    ack(cx, archive, done(None));
    let offered = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| Actions::global(cx).read(cx).focus().undo_offer().is_some())
    };
    assert!(offered(cx));
    // A focused field keeps the key, even with nothing of its own to undo.
    cx.update(|w, cx| w.focus(&composer, cx));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    cx.run_until_parked();
    assert!(!undone(cx));
    // Outside it, the key undoes what the toast offers.
    shell.update_in(cx, |s, w, cx| w.focus(&s.focus, cx));
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    cx.run_until_parked();
    assert!(undone(cx));
}

/// Asks for a terminal with `ask` in `/repo`, whose chat has the keys, and
/// returns its action.
fn ask_for_terminal(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    ask: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>),
) -> ActionId {
    shell.update_in(cx, ask);
    let (action, _) = last_acted(cx, |a| {
        matches!(
            a,
            Action::Layout(LayoutAction::Place {
                resource: PlaceResource::Shell { .. },
                ..
            })
        )
    })
    .expect("asked for a terminal");
    action
}

pub(super) fn composer_text(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        let chat = s
            .slots
            .values()
            .find_map(|slot| slot.chat.as_ref())
            .unwrap();
        chat.read(cx).composer_editor().read(cx).text().to_owned()
    })
}

pub(super) fn type_and_paste(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("l s enter");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("pasted".into()));
    cx.simulate_keystrokes(chasm_terminal_view::PASTE_KEY);
    cx.simulate_keystrokes("enter");
}

/// Terminal 3 in a tab of its own beside the chat's, or in a split.
fn with_terminal(split: bool) -> WorktreeLayout {
    use chasm_protocol::layout::{Axis, Side};
    let binding = Binding::Terminal { terminal: id(3) };
    let mut layout = WorktreeLayout::new(repo(), LayoutRev(2));
    let chat = Binding::Agent { session: id(2) };
    layout
        .open_window(id(10), id(11), chat, None, true)
        .unwrap();
    if split {
        layout
            .split_background(
                id(10),
                id(11),
                id(12),
                id(13),
                binding,
                Axis::LeftRight,
                Side::After,
            )
            .unwrap();
        layout.select_pane(id(10), id(12)).unwrap();
    } else {
        layout
            .open_window(id(20), id(12), binding, None, true)
            .unwrap();
    }
    layout.rev = LayoutRev(3);
    layout
}

fn opened() -> ActResult {
    done(Some(Created::Placed {
        row: None,
        window: id(20),
        pane: id(12),
        resource: Placed::Terminal {
            terminal: id(3),
            run: chasm_model::RunSeq(1),
        },
    }))
}

pub(super) fn ready_chat(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(chasm_ui::theme::init);
    cx.update(chasm_terminal_view::bind_keys);
    let (shell, cx) = shown(cx, Start::Placed);
    placement(cx);
    index(cx, false, vec![agent(2, SessionStatus::New {})]);
    shell.update_in(cx, |s, w, cx| {
        let focus = s
            .selected_chat()
            .unwrap()
            .read(cx)
            .composer_focus(cx)
            .unwrap();
        w.focus(&focus, cx);
    });
    cx.run_until_parked();
    (shell, cx)
}

#[gpui::test]
fn what_is_typed_for_a_new_terminal_is_its_own_from_the_key_press(cx: &mut TestAppContext) {
    typed_is_its_own(false, cx);
}

#[gpui::test]
fn what_is_typed_for_a_new_split_is_its_own_from_the_key_press(cx: &mut TestAppContext) {
    typed_is_its_own(true, cx);
}

fn typed_is_its_own(split: bool, cx: &mut TestAppContext) {
    use crate::sidebar::model::tests::terminal;
    let (shell, cx) = ready_chat(cx);
    let composer = shell.read_with(cx, |s, cx| {
        let chat = s.selected_chat().unwrap().read(cx);
        chat.composer_editor().clone()
    });
    let action = ask_for_terminal(&shell, cx, |s, w, cx| match split {
        false => s.new_shell(repo(), cx),
        true => s.run(
            crate::prefix::Cmd::Split {
                agent: false,
                axis: chasm_protocol::layout::Axis::LeftRight,
            },
            w,
            cx,
        ),
    });
    type_and_paste(cx);
    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "");
    let typed = |s: &Shell, cx: &App| {
        let pane = s.opening_panes().next().expect("a terminal on its way");
        pane.read(cx).text_ahead()
    };
    assert_eq!(shell.read_with(cx, typed), "ls\npasted\n");

    // chasmd's rows come before its answer, and the shell runs after it.
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let row = |cx: &mut VisualTestContext, seq, lifecycle| {
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let mut row = terminal(3, "p", "/repo", chasm_protocol::TerminalKind::Shell);
            if let Row::Terminal(row) = &mut row {
                row.id = id(3);
                row.lifecycle = lifecycle;
            }
            hub.apply_events(index_events(index, false, seq, vec![row]), cx);
        });
        cx.run_until_parked();
    };
    row(cx, 2, chasm_protocol::TerminalLifecycle::Starting {});
    workspace(cx, with_terminal(split));
    cx.simulate_keystrokes("x");
    ack(cx, action, opened());
    cx.run_until_parked();
    cx.simulate_keystrokes("y");
    row(cx, 3, chasm_protocol::TerminalLifecycle::Running {});
    cx.simulate_keystrokes("z");
    shell.update_in(cx, |s, w, cx| {
        assert!(s.openings.is_empty());
        let pane = &s.terminals[&id::<TerminalId>(3)].pane;
        assert!(pane.focus_handle(cx).is_focused(w));
        assert_eq!(pane.read(cx).text_ahead(), "ls\npasted\nxyz");
    });
    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "");
}

#[gpui::test]
fn what_is_typed_for_a_terminal_that_is_refused_goes_nowhere(cx: &mut TestAppContext) {
    let (shell, cx) = ready_chat(cx);
    let action = ask_for_terminal(&shell, cx, |s, _, cx| s.new_shell(repo(), cx));
    type_and_paste(cx);
    ack(
        cx,
        action,
        ActResult::Rejected {
            reason: Rejection::NotFound {},
        },
    );
    cx.run_until_parked();
    type_and_paste(cx);
    assert_eq!(composer_text(&shell, cx), "");
    assert!(last_acted(cx, |a| matches!(a, Action::Send { .. })).is_none());
    // Until the user goes back to the composer.
    shell.update_in(cx, |s, w, cx| {
        assert!(s.notice.is_some());
        let focus = s
            .selected_chat()
            .unwrap()
            .read(cx)
            .composer_focus(cx)
            .unwrap();
        w.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("hi");
    assert_eq!(composer_text(&shell, cx), "hi");
}

#[gpui::test]
fn another_choice_takes_the_keys_from_a_terminal_on_its_way(cx: &mut TestAppContext) {
    let (shell, cx) = ready_chat(cx);
    ask_for_terminal(&shell, cx, |s, _, cx| s.new_shell(repo(), cx));
    cx.simulate_keystrokes("l s");
    shell.update(cx, |s, cx| s.show(Selection::Agent(id(2)), cx));
    cx.run_until_parked();
    cx.simulate_input("hi");
    assert_eq!(composer_text(&shell, cx), "hi");
    // It still gets what was typed for it.
    shell.read_with(cx, |s, cx| {
        assert_eq!(
            s.opening_panes().next().unwrap().read(cx).text_ahead(),
            "ls"
        );
    });
}

#[gpui::test]
fn what_is_typed_for_a_popup_shell_is_its_own(cx: &mut TestAppContext) {
    let (shell, cx) = ready_chat(cx);
    let popup = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, w, cx| s.toggle_popup(w, cx));
        type_and_paste(cx);
        last_acted(cx, |a| matches!(a, Action::EnsurePopup { .. }))
            .unwrap()
            .0
    };
    let action = popup(cx);
    shell.read_with(cx, |s, cx| {
        let pane = s.popup.as_ref().unwrap().pane.as_ref().unwrap();
        assert_eq!(pane.read(cx).text_ahead(), "ls\npasted\n");
    });
    ack(
        cx,
        action,
        ActResult::Rejected {
            reason: Rejection::NotFound {},
        },
    );
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.popup.is_none()));
    type_and_paste(cx);
    assert_eq!(composer_text(&shell, cx), "");
}

/// Terminal 3 running in a tab beside the chat's, which shows with the
/// keys in its composer.
fn chat_beside_terminal(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    use crate::sidebar::model::tests::terminal;
    let (shell, cx) = ready_chat(cx);
    let mut row = terminal(3, "p", "/repo", chasm_protocol::TerminalKind::Shell);
    if let Row::Terminal(row) = &mut row {
        row.id = id(3);
        row.lifecycle = chasm_protocol::TerminalLifecycle::Running {};
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 2, vec![row]), cx);
    });
    let mut layout = with_terminal(false);
    layout.select_window(id(10)).unwrap();
    workspace(cx, layout);
    (shell, cx)
}

#[gpui::test]
fn a_picked_tab_has_the_keys_before_chasmd_answers(cx: &mut TestAppContext) {
    let (shell, cx) = chat_beside_terminal(cx);
    let terminal = |s: &Shell, w: &Window, cx: &App| {
        (s.terminals.get(&id::<TerminalId>(3)))
            .is_some_and(|t| t.pane.focus_handle(cx).is_focused(w))
    };
    let picks: [fn(&mut Shell, &mut Window, &mut Context<Shell>); 2] = [
        // Its row in the sidebar, and its tab.
        |s, _, cx| s.show(Selection::Terminal(id(3)), cx),
        |s, w, cx| s.tab_event(TabEvent::Select(id(20)), w, cx),
    ];
    for pick in picks {
        shell.update_in(cx, pick);
        cx.run_until_parked();
        type_and_paste(cx);
        shell.update_in(cx, |s, w, cx| {
            assert_eq!(s.selected(), Some(Selection::Terminal(id(3))));
            assert!(terminal(s, w, cx));
        });
        let draft = shell.read_with(cx, |s, cx| {
            let actions = s.actions.read(cx);
            actions.draft(id(2)).map(|d| d.text().to_owned())
        });
        assert_eq!(draft.unwrap_or_default(), "");

        // Refused, the chat is back with the keys.
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let sent = hub.read_with(cx, |hub, _| hub.acted().to_vec());
        for (action, _) in sent {
            ack(
                cx,
                action,
                ActResult::Rejected {
                    reason: Rejection::NotFound {},
                },
            );
        }
        cx.run_until_parked();
        shell.update(cx, |s, cx| {
            // A row whose place is gone shows its terminal by itself.
            s.leave_loose(cx);
            assert_eq!(
                s.place.as_ref().map(|p| p.shows),
                Some(Selection::Agent(id(2)))
            );
        });
        cx.run_until_parked();
        assert!(!shell.update_in(cx, |s, w, cx| terminal(s, w, cx)));
    }
    cx.simulate_input("hi");
    assert_eq!(composer_text(&shell, cx), "hi");
}

/// The answer to a launch from the chat of 2, whose agent is listed in its
/// new worktree but has no tab yet. Returns the `OpenAgent` that asks for
/// one.
fn agent_without_a_tab(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, &mut VisualTestContext, ActionId) {
    let (shell, cx, op, _) = send_worktree(cx);
    let mut started = session(3, "/other", Some("p"), SessionStatus::New {});
    if let Row::Session(s) = &mut started {
        s.worktree = Some(other());
    }
    let rows = vec![
        worktree("p", "/other", Some("new"), false),
        of("work", started),
    ];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 2, rows), cx);
    });
    ack(cx, op, worktree_created());
    let (open, _) = last_acted(cx, |a| {
        matches!(a, Action::Layout(LayoutAction::OpenAgent { session, .. }) if *session == id(3))
    })
    .expect("a tab for the agent");
    (shell, cx, open)
}

fn other() -> WorktreeRef {
    WorktreeRef {
        path: "/other".into(),
        ..repo()
    }
}

fn archived(cx: &mut VisualTestContext) -> bool {
    last_acted(cx, |a| matches!(a, Action::Archive { .. })).is_some()
}

#[gpui::test]
fn the_prompt_stays_until_its_agents_chat_takes_its_place(cx: &mut TestAppContext) {
    let (shell, cx, open) = agent_without_a_tab(cx);
    // As it was sent, though its line went as the agent's came.
    check_form(&shell, cx, 2, true);
    check_draft(cx, "  fix it  ", 1);
    assert!(cx.debug_bounds("Starting…").is_some());
    assert!(!listed(&shell, cx, 2));
    // What is typed now is for the agent.
    cx.simulate_input("and more");
    cx.run_until_parked();
    check_draft(cx, "  fix it  ", 1);

    let mut layout = WorktreeLayout::new(other(), LayoutRev(1));
    layout
        .open_window(
            id(20),
            id(21),
            Binding::Agent { session: id(3) },
            None,
            true,
        )
        .unwrap();
    workspace(cx, layout);
    ack(cx, open, done(None));
    serve_chats(cx);
    check_form(&shell, cx, 3, false);
    cx.update(|_, cx| {
        let actions = Actions::global(cx);
        let actions = actions.read(cx);
        assert_eq!(actions.draft(id(3)).unwrap().text(), "and more");
    });
    check_let_go(cx);
}

/// The draft of 2 was let go of: it is empty and its session archived.
fn check_let_go(cx: &mut VisualTestContext) {
    assert!(cx.debug_bounds("Starting…").is_none());
    cx.update(|_, cx| {
        let actions = Actions::global(cx);
        assert!(actions.read(cx).draft(id(2)).unwrap().is_blank());
    });
    for rev in 2..4 {
        let (save, _) = last_acted(
            cx,
            |a| matches!(a, Action::SetDraft { session, .. } if *session == id(2)),
        )
        .unwrap();
        ack(cx, save, saved(rev));
    }
    assert!(archived(cx));
}

#[gpui::test]
fn a_refused_tab_for_the_agent_leaves_no_locked_composer(cx: &mut TestAppContext) {
    let (shell, cx, open) = agent_without_a_tab(cx);
    let refused = |reason| ActResult::Rejected { reason };
    ack(cx, open, refused(Rejection::WorktreeBusy {}));
    shell.read_with(cx, |shell, _| assert!(shell.notice.is_some()));
    check_let_go(cx);
}

#[gpui::test]
fn losing_chasmd_as_the_agent_comes_leaves_no_locked_composer(cx: &mut TestAppContext) {
    let (shell, cx, _) = agent_without_a_tab(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.set_explicitly_disconnected(true, cx));
    cx.run_until_parked();
    check_form(&shell, cx, 2, false);
    assert!(cx.debug_bounds("Starting…").is_none());
}

/// What the header and the glyphs of the tab and the row say of `n`.
fn says(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) -> (String, bool) {
    shell.read_with(cx, |shell, _| {
        let row = shell.model.agent(id(n));
        let label = sidebar::status_label(row, true, None);
        let glyph = sidebar::agent_glyph_tone(row).0;
        (label.text, glyph == Icon::StatusRunning)
    })
}

/// They say "Working" with the chat: from the send, through chasmd's queue
/// and the write, until the `Index` tells of the turn.
#[gpui::test]
fn an_agent_works_from_the_moment_its_prompt_is_sent(cx: &mut TestAppContext) {
    use super::watch_tests::serve_live;
    use crate::chat::tests::{live, running_live};
    let working = ("Working".to_owned(), true);
    let idle = ("Idle".to_owned(), false);
    let is = |cx: &mut VisualTestContext, seq, status| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, seq, vec![agent(2, status)]), cx);
        });
        cx.run_until_parked();
    };
    let (shell, cx) = ready_chat(cx);
    is(cx, 2, SessionStatus::Idle {});
    assert_eq!(says(&shell, cx, 2), idle);
    cx.simulate_input("hi");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(says(&shell, cx, 2), working);
    let (send, _) = last_acted(cx, |a| matches!(a, Action::Send { .. })).unwrap();
    ack(cx, send, done(None));
    assert_eq!(says(&shell, cx, 2), working);
    serve_live(cx, 2, running_live(), 1);
    assert_eq!(says(&shell, cx, 2), working, "the Index is late");
    is(cx, 3, SessionStatus::Working {});
    assert_eq!(says(&shell, cx, 2), working);

    // One queued behind the turn doesn't count, and the turn's end shows.
    cx.simulate_input("next");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (send, _) = last_acted(cx, |a| matches!(a, Action::Send { .. })).unwrap();
    let reason = Rejection::NotFound {};
    ack(cx, send, ActResult::Rejected { reason });
    let turn = |l: &chasm_protocol::LiveSnapshot| match l.state.turn {
        chasm_model::TurnState::Running { turn, .. } => Some(turn),
        _ => None,
    };
    let mut over = live(1, "");
    over.state.last_turn = turn(&running_live());
    serve_live(cx, 2, over, 2);
    is(cx, 4, SessionStatus::Idle {});
    assert_eq!(says(&shell, cx, 2), idle);
}

#[gpui::test]
fn an_agent_whose_prompt_is_refused_is_idle_again(cx: &mut TestAppContext) {
    let (shell, cx) = ready_chat(cx);
    cx.simulate_input("hi");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(says(&shell, cx, 2), ("Working".to_owned(), true));
    let (send, _) = last_acted(cx, |a| matches!(a, Action::Send { .. })).unwrap();
    let reason = Rejection::NotFound {};
    ack(cx, send, ActResult::Rejected { reason });
    assert_eq!(says(&shell, cx, 2), ("Idle".to_owned(), false));
}
