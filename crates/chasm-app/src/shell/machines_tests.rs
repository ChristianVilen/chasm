//! What the window shows and does with servers beside this machine.

use std::cell::Cell;

use chasm_client::{ConnState, Event};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{
    AttentionRank, AttentionReason, DaemonPhase, EffectiveAttention, FetchBody, FetchReq,
    ServerMsg, SessionStatus, SubId, TopicSnapshot,
};
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::hosts::{ServerId, ServerRecord};
use crate::sidebar::model::tests::{id as sid, project, session, worktree};

/// A window over this machine and the servers named.
pub(super) struct Machines {
    pub root: Entity<Root>,
    pub reg: Entity<HostRegistry>,
    _dir: tempfile::TempDir,
}

pub(super) fn server(name: &str) -> HostId {
    HostId::Remote(ServerId::parse(format!("srv-{name}")).unwrap())
}

pub(super) fn mount<'a>(
    servers: &[&str],
    cx: &'a mut TestAppContext,
) -> (Machines, &'a mut VisualTestContext) {
    mount_after(Default::default(), servers, cx)
}

/// [`mount`] once an app that showed `place` quit.
fn mount_after<'a>(
    place: crate::last_place::Place,
    servers: &[&str],
    cx: &'a mut TestAppContext,
) -> (Machines, &'a mut VisualTestContext) {
    mount_with(place, None, servers, cx)
}

/// [`mount_after`], with the servers' records kept in `store`, and those an
/// app before left there besides `servers`.
fn mount_with<'a>(
    place: crate::last_place::Place,
    store: Option<&std::path::Path>,
    servers: &[&str],
    cx: &'a mut TestAppContext,
) -> (Machines, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let reg = cx.update(|cx| {
        chasm_ui::theme::init(cx);
        crate::init_window_appearance(cx);
        chasm_editor::init(cx);
        chasm_ui::menu::init(cx);
        chasm_markup_view::init(cx);
        crate::chooser::init(cx);
        crate::chat::composer::init(cx);
        super::init(cx);
        crate::keymap::apply(&Keymap::default(), cx);
        let reg = HostRegistry::init_offline_in(store, cx);
        crate::actions::Actions::init(cx);
        for name in servers {
            let id = server(name).remote_id().unwrap().clone();
            let record = ServerRecord::new(id, *name, *name, format!("store-{name}"), "stable");
            reg.update(cx, |r, cx| r.attach_remote_offline(record, cx).unwrap());
        }
        reg
    });
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    cx.update(|cx| {
        crate::last_place::init(&paths.data_dir, cx);
        crate::last_place::set(place, cx);
    });
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();
    (
        Machines {
            root,
            reg,
            _dir: dir,
        },
        cx,
    )
}

/// A project `p` checked out at `/p`, with the chats `ns` in it.
pub(super) fn chats(ns: &[u8]) -> Vec<Row> {
    let mut rows = vec![
        project("p", "One", "/p"),
        worktree("p", "/p", Some("main"), true),
    ];
    rows.extend(ns.iter().map(|&n| titled(n, &format!("chat {n}"))));
    rows
}

pub(super) fn titled(n: u8, title: &str) -> Row {
    let mut row = session(n, "/p", Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut row {
        s.title = Some(title.into());
    }
    row
}

/// `row`, a chat waiting for `reason` since `at`.
pub(super) fn waiting(mut row: Row, reason: AttentionReason, at: i64) -> Row {
    if let Row::Session(s) = &mut row {
        let rank = match reason {
            AttentionReason::TurnCompleted {} => AttentionRank::FinishedUnread,
            _ => AttentionRank::NeedsYou,
        };
        s.unseen = true;
        s.effective_attention = Some(EffectiveAttention {
            rank,
            reason,
            cause_id: format!("{}-{at}", s.id),
            cause_ms: at,
        });
    }
    row
}

impl Machines {
    pub fn hub(&self, host: &HostId, cx: &mut VisualTestContext) -> Entity<SyncHub> {
        self.reg
            .read_with(cx, |r, _| r.get(host).unwrap().hub().clone())
    }

    pub fn shell(&self, host: &HostId, cx: &mut VisualTestContext) -> Entity<Shell> {
        self.root
            .read_with(cx, |r, _| r.shell_for(host).unwrap().clone())
    }

    /// `host` connects, or connects again, its chats `rows`, with `at`
    /// shown in its checkout.
    pub fn connect(&self, host: &HostId, rows: Vec<Row>, at: u8, cx: &mut VisualTestContext) {
        let hub = self.hub(host, cx);
        let store_id = match host {
            HostId::Local => String::new(),
            HostId::Remote(id) => id.as_str().replace("srv-", "store-"),
        };
        hub.update(cx, |hub, cx| {
            let mut events = vec![
                Event::State(ConnState::Connecting),
                Event::State(ConnState::Negotiating),
                Event::Welcome {
                    instance: chasm_protocol::InstanceId(chasm_client::new_action_id().0),
                    build_id: chasm_build::BUILD_ID.into(),
                    build_seq: chasm_build::BUILD_SEQ,
                    projection_epoch: 1,
                    phase: DaemonPhase::Ready {},
                    store_id,
                },
                Event::State(ConnState::Synchronizing),
            ];
            let index = hub.handle(&Topic::Index {}).unwrap();
            events.extend(snapshot(index, TopicSnapshot::Index { rows }));
            let workspace = hub.handle(&Topic::Workspace {}).unwrap();
            events.extend(snapshot(workspace, showing(at, hub.state().connection())));
            events.push(Event::State(ConnState::Ready));
            events.push(Event::DaemonReady);
            hub.apply_events(events, cx);
        });
        cx.run_until_parked();
    }

    /// chasmd on `host` shows the chat `at`.
    pub fn select(&self, host: &HostId, at: u8, cx: &mut VisualTestContext) {
        self.hub(host, cx).update(cx, |hub, cx| {
            let workspace = hub.handle(&Topic::Workspace {}).unwrap();
            let rev = 100 + hub.state().snapshots(workspace);
            hub.apply_events(snapshot(workspace, showing(at, rev)), cx);
        });
        cx.run_until_parked();
    }

    /// Answers the pane and worktree selections `host` was last asked for,
    /// showing the chat `at`.
    pub fn grant(&self, host: &HostId, at: u8, cx: &mut VisualTestContext) {
        self.select(host, at, cx);
        self.hub(host, cx).update(cx, |hub, cx| {
            let asked = hub.acted().iter();
            let events = asked
                .filter(|(_, action)| matches!(action, Action::Layout(_)))
                .map(|(id, _)| Event::Ack {
                    action_id: *id,
                    result: ActResult::Done {
                        created: None,
                        draft_rev: None,
                    },
                })
                .collect();
            hub.apply_events(events, cx);
        });
        cx.run_until_parked();
    }

    /// The user picks the chat `n` of `host` in the sidebar.
    pub fn go(&self, host: &HostId, n: u8, cx: &mut VisualTestContext) {
        self.root.update_in(cx, |root, window, cx| {
            let target = Hosted::new(host.clone(), Selection::Agent(sid(n)));
            root.open_selection(target, window, cx);
        });
        cx.run_until_parked();
        self.grant(host, n, cx);
        assert_eq!(
            self.shown(cx),
            (host.clone(), Some(Selection::Agent(sid(n))))
        );
    }

    pub fn drop_connection(&self, host: &HostId, cx: &mut VisualTestContext) {
        self.hub(host, cx).update(cx, |hub, cx| {
            hub.apply_events(vec![Event::State(ConnState::Disconnected)], cx)
        });
        cx.run_until_parked();
    }

    /// Answers the last fetch of `host` that `kind` takes.
    pub fn answer(
        &self,
        host: &HostId,
        kind: impl Fn(&FetchReq) -> bool,
        body: Result<FetchBody, chasm_protocol::FetchError>,
        cx: &mut VisualTestContext,
    ) {
        self.hub(host, cx).update(cx, |hub, cx| {
            let asked = hub.asked().iter().rev().find(|(_, what)| kind(what));
            let req = asked.expect("nothing was asked").0;
            hub.apply_events(vec![Event::Fetched { req, body }], cx);
        });
        cx.run_until_parked();
    }

    /// The index of `host` is `rows` now.
    pub fn index(&self, host: &HostId, rows: Vec<Row>, cx: &mut VisualTestContext) {
        self.hub(host, cx).update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(snapshot(index, TopicSnapshot::Index { rows }), cx);
        });
        cx.run_until_parked();
    }

    /// `rows` as [`Self::index`] has them, and then without those of `keys`:
    /// a change, where another snapshot would be a new start.
    pub fn index_without(
        &self,
        host: &HostId,
        rows: Vec<Row>,
        keys: Vec<Key>,
        cx: &mut VisualTestContext,
    ) {
        let hub = self.hub(host, cx);
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let events = snapshot(handle, TopicSnapshot::Index { rows });
        let Event::Resubscribed { sub, .. } = events[0] else {
            unreachable!();
        };
        let ops = (keys.into_iter()).map(chasm_protocol::Op::Remove).collect();
        let msg = ServerMsg::Delta { sub, seq: 1, ops };
        for events in [events, vec![Event::Topic { handle, msg }]] {
            hub.update(cx, |hub, cx| hub.apply_events(events, cx));
            cx.run_until_parked();
        }
    }

    /// Says that `host`'s activity goes up to `seq`, and has no rows.
    fn answer_activity(&self, host: &HostId, seq: u64, cx: &mut VisualTestContext) {
        let body = FetchBody::ActivitySince {
            rows: Vec::new(),
            seq,
            truncated: false,
        };
        let kind = |what: &FetchReq| matches!(what, FetchReq::ActivitySince { .. });
        self.answer(host, kind, Ok(body), cx);
    }

    /// While away of `host`: its headline and what it lists.
    fn while_away(
        &self,
        host: &HostId,
        cx: &mut VisualTestContext,
    ) -> Option<(String, Vec<Selection>)> {
        self.root.read_with(cx, |root, _| {
            let summary = root.while_away_for(host.remote_id().unwrap())?;
            let targets = summary.links.iter().map(|l| l.target).collect();
            Some((summary.headline.clone(), targets))
        })
    }

    /// [`Self::while_away`] once a reconnect is caught up with.
    fn catch_up(
        &self,
        host: &HostId,
        cx: &mut VisualTestContext,
    ) -> Option<(String, Vec<Selection>)> {
        self.answer_activity(host, 0, cx);
        self.while_away(host, cx)
    }

    /// The machine in view and what it shows.
    pub fn shown(&self, cx: &mut VisualTestContext) -> (HostId, Option<Selection>) {
        self.root.read_with(cx, |root, cx| {
            let shell = root.active_shell().read(cx);
            (root.active_host().clone(), shell.selected())
        })
    }
}

/// A checkout at `/p` with every chat in a window, `at`'s in front.
fn showing(at: u8, rev: u64) -> TopicSnapshot {
    let w = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/p".into(),
    };
    let rev = LayoutRev(rev + 1);
    let mut layout = WorktreeLayout::new(w.clone(), rev);
    for n in 1..=9 {
        let binding = Binding::Agent { session: sid(n) };
        layout
            .open_window(tests::id(n), tests::id(n + 10), binding, None, n == at)
            .unwrap();
    }
    TopicSnapshot::Workspace {
        sidebar_projects: Vec::new(),
        profile: None,
        ui_state: None,
        display: None,
        config: None,
        rows: vec![
            Row::WorkspaceSelection(WorkspaceSelection {
                rev,
                worktree: Some(w),
            }),
            Row::WorktreeLayout(layout),
        ],
    }
}

fn snapshot(handle: chasm_client::TopicHandle, body: TopicSnapshot) -> Vec<Event> {
    thread_local! {
        /// Never one served before: a client ignores those.
        static SERVED: Cell<u32> = const { Cell::new(5000) };
    }
    let sub = SubId(SERVED.replace(SERVED.get() + 1));
    vec![
        Event::Resubscribed { handle, sub },
        Event::Topic {
            handle,
            msg: ServerMsg::Snapshot { sub, seq: 0, body },
        },
    ]
}

#[gpui::test]
fn agents_that_finished_while_a_server_was_away_are_listed(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let build = server("build");
    let done = |n, at| waiting(titled(n, "x"), AttentionReason::TurnCompleted {}, at);
    let mut rows = chats(&[1]);
    rows.push(done(2, 10));
    m.connect(&build, rows.clone(), 1, cx);
    // The first connection ever has nothing to compare with.
    assert_eq!(m.catch_up(&build, cx), None);

    m.drop_connection(&build, cx);
    rows.push(done(3, 20));
    m.connect(&build, rows, 1, cx);
    assert_eq!(
        m.catch_up(&build, cx),
        Some((
            "1 agent finished".to_owned(),
            vec![Selection::Agent(sid(3))]
        ))
    );
}

fn failed(n: u8, at: i64) -> Row {
    let message = "overloaded".into();
    waiting(titled(n, "x"), AttentionReason::TurnFailed { message }, at)
}

/// An app that was killed tells the next one what it knew: only what
/// happened since is news, but for a request that still waits.
#[gpui::test]
fn while_away_lists_each_thing_once_over_restarts(cx: &mut TestAppContext) {
    let store = tempfile::tempdir().unwrap();
    let build = server("build");
    let done = |n, at| waiting(titled(n, "x"), AttentionReason::TurnCompleted {}, at);
    let agents = |ns: &[u8]| ns.iter().map(|&n| Selection::Agent(sid(n))).collect();
    let mut rows = chats(&[1]);

    let mut app = cx.new_app();
    let (m, app) = mount_with(Default::default(), Some(store.path()), &["build"], &mut app);
    m.connect(&build, rows.clone(), 1, app);
    assert_eq!(m.catch_up(&build, app), None);
    // All this happens before the user's eyes.
    rows.extend([
        done(2, 10),
        failed(3, 20),
        waiting(titled(4, "x"), AttentionReason::Question {}, 30),
    ]);
    m.index(&build, rows.clone(), app);
    app.executor().advance_clock(SAVE_KNOWN);
    app.run_until_parked();
    m.answer_activity(&build, 7, app);

    rows.extend([failed(5, 5), done(6, 6)]);
    for listed in [&[4, 5, 6][..], &[4]] {
        let mut app = cx.new_app();
        let (m, app) = mount_with(Default::default(), Some(store.path()), &[], &mut app);
        m.connect(&build, rows.clone(), 1, app);
        let asked = m.hub(&build, app).read_with(app, |hub, _| {
            let asked = hub.asked().iter().rev();
            asked
                .filter_map(|(_, what)| match what {
                    FetchReq::ActivitySince { after_seq, .. } => Some(*after_seq),
                    _ => None,
                })
                .next()
        });
        assert_eq!(asked, Some(7));
        let summary = m.catch_up(&build, app);
        assert_eq!(summary.map(|(_, targets)| targets), Some(agents(listed)));
    }
}

#[gpui::test]
fn while_away_drops_what_was_answered_or_read(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let build = server("build");
    m.connect(&build, chats(&[1, 2, 3]), 1, cx);
    m.catch_up(&build, cx);
    m.drop_connection(&build, cx);
    let question = waiting(titled(2, "x"), AttentionReason::Question {}, 10);
    let approval = AttentionReason::Approval {
        tool: "Bash".into(),
    };
    let approval = waiting(titled(3, "x"), approval, 20);
    let mut rows = chats(&[1]);
    rows.extend([question.clone(), approval.clone()]);
    m.connect(&build, rows, 1, cx);
    let headline = |s: Option<(String, Vec<Selection>)>| s.map(|(headline, _)| headline);
    assert_eq!(
        headline(m.catch_up(&build, cx)).as_deref(),
        Some("1 approval · 1 question")
    );

    // Answered, and another asked since: that isn't from while away.
    let mut rows = chats(&[1]);
    let again = waiting(titled(2, "x"), AttentionReason::Question {}, 30);
    rows.extend([again.clone(), approval]);
    m.index(&build, rows, cx);
    assert_eq!(
        headline(m.while_away(&build, cx)).as_deref(),
        Some("1 approval")
    );
    let mut rows = chats(&[1, 3]);
    rows.push(again);
    m.index(&build, rows, cx);
    assert_eq!(m.while_away(&build, cx), None);
}

#[gpui::test]
fn the_bar_counts_and_opens_every_connected_machines_agents(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let build = server("build");
    m.connect(&HostId::Local, chats(&[1]), 1, cx);
    let counted = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        m.root.read_with(cx, |root, cx| {
            let bar = root.active_shell().read(cx).status_bar.read(cx);
            let agents = bar.state().agents.unwrap();
            (agents.sessions, agents.needs_you)
        })
    };
    assert_eq!(counted(cx), (1, false));
    let mut rows = chats(&[1]);
    rows.push(waiting(titled(3, "x"), AttentionReason::Question {}, 10));
    m.connect(&build, rows, 1, cx);
    assert_eq!(counted(cx), (3, true));

    // From either machine a click opens the session on its own.
    let open = |host: &HostId, n, cx: &mut VisualTestContext| {
        let shell = m.root.read_with(cx, |root, _| root.active_shell().clone());
        let agent = Hosted::new(host.clone(), Selection::Agent(sid(n)));
        shell.update(cx, |shell, cx| {
            shell.status_bar_asked(&status_bar::bar::Asked::Open(agent), cx)
        });
        cx.run_until_parked();
        m.root.read_with(cx, |root, _| root.active_host().clone())
    };
    assert_eq!(open(&build, 3, cx), build);
    assert_eq!(counted(cx), (3, true));
    assert_eq!(open(&HostId::Local, 1, cx), HostId::Local);

    m.drop_connection(&build, cx);
    assert_eq!(counted(cx), (1, false));
}

const BACK: &str = chasm_editor::by_platform!("cmd-[", "ctrl-pageup");
const FORWARD: &str = chasm_editor::by_platform!("cmd-]", "ctrl-pagedown");

#[gpui::test]
fn back_and_forward_go_from_machine_to_machine(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1, 2]), 1, cx);
    m.connect(&build, chats(&[1, 2, 3]), 3, cx);
    let at = |host: &HostId, n| (host.clone(), Some(Selection::Agent(sid(n))));
    assert_eq!(m.shown(cx), at(&here, 1));
    m.go(&build, 1, cx);
    m.go(&here, 2, cx);
    m.go(&build, 2, cx);

    let step = |key: &str, host: &HostId, n, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(m.root.read_with(cx, |r, _| r.active_host().clone()), *host);
        m.grant(host, n, cx);
        assert_eq!(m.shown(cx), at(host, n));
    };
    step(BACK, &here, 2, cx);
    step(BACK, &build, 1, cx);
    // Not chat 3, which the server showed before the user went there.
    step(BACK, &here, 1, cx);
    cx.simulate_keystrokes(BACK);
    assert_eq!(m.shown(cx), at(&here, 1));
    step(FORWARD, &build, 1, cx);
    step(FORWARD, &here, 2, cx);

    // An unreachable server is only gone back to for what it shows still.
    m.drop_connection(&build, cx);
    m.select(&here, 1, cx);
    step(BACK, &here, 2, cx);
    step(BACK, &build, 1, cx);
    // From there Back works though the server can't act.
    step(BACK, &here, 1, cx);

    // A server removed is no longer gone back to.
    m.reg.update(cx, |reg, cx| {
        reg.remove_remote(build.remote_id().unwrap(), cx).unwrap()
    });
    cx.run_until_parked();
    step(FORWARD, &here, 2, cx);
}

#[gpui::test]
fn back_leads_to_the_chat_a_servers_heading_was_opened_from(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    m.connect(&build, chats(&[2, 3]), 3, cx);
    let host = build.clone();
    m.root
        .update_in(cx, |root, window, cx| root.activate_host(host, window, cx));
    cx.run_until_parked();
    let at = |host: &HostId, n| (host.clone(), Some(Selection::Agent(sid(n))));
    assert_eq!(m.shown(cx), at(&build, 3));
    cx.simulate_keystrokes(BACK);
    cx.run_until_parked();
    assert_eq!(m.shown(cx), at(&here, 1));
    cx.simulate_keystrokes(FORWARD);
    cx.run_until_parked();
    assert_eq!(m.shown(cx), at(&build, 3));
}

/// A project copied to a server opens there, so that the sidebar has it,
/// while the user goes on here.
#[gpui::test]
fn a_project_copied_for_a_send_opens_on_its_server(cx: &mut TestAppContext) {
    use chasm_protocol::layout::{LayoutAction, PlaceResource};
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    let mut rows = chats(&[2]);
    rows.push(project("copied", "Copied", "/home/dev/copied"));
    rows.push(worktree("copied", "/home/dev/copied", Some("main"), true));
    m.connect(&build, rows, 2, cx);
    let shown = m.shown(cx);
    let worktree = WorktreeRef {
        project: ProjectId("copied".into()),
        path: "/home/dev/copied".into(),
    };
    let shell = m.shell(&here, cx);
    let id = build.remote_id().unwrap().clone();
    shell.update(cx, |_, cx| {
        cx.emit(WindowEvent::ListRemoteWorktree(id, worktree.clone()))
    });
    cx.run_until_parked();
    let placed: Vec<_> = m.hub(&build, cx).read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter_map(|(_, action)| match action {
                Action::Layout(LayoutAction::Place {
                    target,
                    resource: PlaceResource::Agent { .. },
                    ..
                }) => Some(target.clone()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(placed, [workspace::target(&worktree)]);
    assert_eq!(m.shown(cx), shown);
}

#[gpui::test]
fn a_window_opens_on_the_server_the_last_one_showed(cx: &mut TestAppContext) {
    let build = server("build");
    let page = crate::last_place::Page {
        session: sid(2),
        split: chasm_protocol::layout::Direction::Down,
        url: Some(
            chasm_protocol::BrowserUrl::try_from("http://localhost:4173/a".to_owned()).unwrap(),
        ),
    };
    let place = crate::last_place::Place::new(&build, Some(page));
    let kept = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::last_place::get(cx));
    let (m, cx) = mount_after(place.clone(), &["build"], cx);
    assert_eq!(m.shown(cx), (build.clone(), None));
    m.connect(&HostId::Local, chats(&[1]), 1, cx);
    // Quitting before the server came changes nothing.
    assert_eq!(kept(cx), place);
    m.connect(&build, chats(&[1, 2]), 2, cx);
    assert_eq!(m.shown(cx), (build.clone(), Some(Selection::Agent(sid(2)))));
    if cfg!(not(windows)) {
        let shell = m.shell(&build, cx);
        assert!(shell.read_with(cx, |shell, cx| shell.browser_open(sid(2), cx)));
        assert_eq!(kept(cx), place);
    }
    // Back has nowhere to go: the user saw nothing before.
    cx.simulate_keystrokes(BACK);
    assert_eq!(m.shown(cx).0, build);
}

#[gpui::test]
fn a_server_that_cant_be_reached_doesnt_hold_the_window(cx: &mut TestAppContext) {
    let build = server("build");
    let place = crate::last_place::Place::new(&build, None);
    for touched in [false, true] {
        let mut cx = cx.new_app();
        let (m, cx) = mount_after(place.clone(), &["build"], &mut cx);
        m.connect(&HostId::Local, chats(&[1]), 1, cx);
        assert_eq!(m.shown(cx).0, build);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        cx.run_until_parked();
        assert_eq!(m.shown(cx).0, HostId::Local);
        // The next window tries the server again.
        assert_eq!(cx.update(|_, cx| crate::last_place::get(cx)), place);
        if touched {
            cx.simulate_click(gpui::point(px(500.), px(300.)), gpui::Modifiers::none());
            cx.run_until_parked();
        }
        m.connect(&build, chats(&[1, 2]), 2, cx);
        let expected = if touched {
            HostId::Local
        } else {
            build.clone()
        };
        assert_eq!(m.shown(cx).0, expected);
    }
}

#[gpui::test]
fn a_key_while_waiting_for_a_server_doesnt_leave_its_empty_page(cx: &mut TestAppContext) {
    let build = server("build");
    let place = crate::last_place::Place::new(&build, None);
    let (m, cx) = mount_after(place, &["build"], cx);
    m.connect(&HostId::Local, chats(&[1]), 1, cx);
    let wait = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("x");
    cx.simulate_click(gpui::point(px(500.), px(300.)), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(m.shown(cx).0, build);
    wait(cx);
    assert_eq!(m.shown(cx), (HostId::Local, Some(Selection::Agent(sid(1)))));
    // The user is at work here by now.
    m.connect(&build, chats(&[1, 2]), 2, cx);
    assert_eq!(m.shown(cx).0, HostId::Local);
}

#[gpui::test]
fn what_is_opened_while_waiting_for_a_server_stays_until_closed(cx: &mut TestAppContext) {
    let build = server("build");
    let place = crate::last_place::Place::new(&build, None);
    for comes in [false, true] {
        let mut cx = cx.new_app();
        let (m, cx) = mount_after(place.clone(), &["build"], &mut cx);
        m.connect(&HostId::Local, chats(&[1]), 1, cx);
        let shell = m.shell(&build, cx);
        cx.simulate_keystrokes("x");
        shell.update_in(cx, |s, window, cx| s.open_history(window, cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        cx.run_until_parked();
        assert_eq!(m.shown(cx).0, build);
        assert!(shell.read_with(cx, |s, _| s.history.is_some()));
        if comes {
            m.connect(&build, chats(&[1, 2]), 2, cx);
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.history.is_none()));
        let expected = if comes { build.clone() } else { HostId::Local };
        assert_eq!(m.shown(cx).0, expected);
    }
}

#[gpui::test]
fn a_folded_machine_stays_folded_in_the_next_window(cx: &mut TestAppContext) {
    let build = server("build");
    let fold = |m: &Machines, host: &HostId, cx: &mut VisualTestContext| {
        m.root.update_in(cx, |root, window, cx| {
            let fold = crate::sidebar::hosts::HostAction::ToggleCollapse(host.clone());
            root.handle_host_action(fold, window, cx)
        });
        cx.run_until_parked();
        cx.update(|_, cx| crate::last_place::get(cx))
    };
    let mut first = cx.new_app();
    let (m, first) = mount(&["build", "lab"], &mut first);
    fold(&m, &HostId::Local, first);
    let place = fold(&m, &build, first);
    let written = serde_json::to_vec(&place).unwrap();
    let place = serde_json::from_slice(&written).unwrap();

    let (m, cx) = mount_after(place, &["build", "lab"], cx);
    let folded = |cx: &mut VisualTestContext| {
        m.root
            .read_with(cx, |root, _| root.collapsed_hosts().clone())
    };
    assert_eq!(folded(cx), [HostId::Local, build.clone()].into());
    // Connecting doesn't unfold it, nor does what the file held before.
    m.connect(&build, chats(&[1]), 1, cx);
    assert_eq!(folded(cx), [HostId::Local, build.clone()].into());
    assert!(!fold(&m, &build, cx).folds(&build));
    let old: crate::last_place::Place = serde_json::from_str(r#"{"server":null}"#).unwrap();
    assert!(!old.folds(&HostId::Local));
}

#[gpui::test]
fn a_server_that_goes_keeps_its_ages_as_they_were_then(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let build = server("build");
    m.connect(&build, chats(&[1]), 1, cx);
    let id = build.remote_id().unwrap().clone();
    // Nothing changed there for long.
    m.reg
        .update(cx, |reg, _| reg.note_synced_in_memory(&id, 1000));
    let before = crate::sidebar::now_ms();
    m.drop_connection(&build, cx);
    m.reg.read_with(cx, |reg, _| {
        let entry = reg.entry(&build).unwrap();
        assert!(entry.known_until().is_some_and(|ms| ms >= before));
    });
}

fn past(n: usize) -> chasm_protocol::HistoryHit {
    chasm_protocol::HistoryHit {
        profile: None,
        counts: None,
        harness: chasm_protocol::Harness::Claude,
        native_id: format!("s{n}"),
        title: format!("session {n}"),
        title_matches: Vec::new(),
        missing: Vec::new(),
        cwd: Some("/p".into()),
        last_ms: 1000 - n as i64,
        snippet: None,
        session: None,
        path: String::new(),
        resume_command: String::new(),
        no_fork: None,
        archived: None,
    }
}

fn started(m: &Machines, host: &HostId, cx: &mut VisualTestContext) -> usize {
    m.hub(host, cx).read_with(cx, |hub, _| {
        (hub.acted().iter())
            .filter(|(_, a)| matches!(a, Action::NewSession { .. }))
            .count()
    })
}

#[gpui::test]
fn history_acts_on_a_rows_own_machine(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    let shell = m.shell(&here, cx);
    shell.update_in(cx, |s, window, cx| s.open_history(window, cx));
    // A server that connects while History is open is asked then.
    m.connect(&build, chats(&[1, 2]), 2, cx);
    let list = |host: &HostId, n, cx: &mut VisualTestContext| {
        let body = FetchBody::BrowseHistory {
            hits: vec![past(n)],
            next: None,
            indexing: false,
        };
        let kind = |what: &FetchReq| matches!(what, FetchReq::BrowseHistory { .. });
        m.answer(host, kind, Ok(body), cx);
    };
    list(&build, 1, cx);
    list(&here, 2, cx);
    // Its first row, the server's, is selected.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(m.root.read_with(cx, |r, _| r.active_host().clone()), build);
    assert_eq!((started(&m, &build, cx), started(&m, &here, cx)), (1, 0));
    assert!(shell.read_with(cx, |s, _| s.history.is_none()));
}

#[gpui::test]
fn history_stays_when_the_rows_machine_cant_act(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    m.connect(&build, chats(&[1]), 1, cx);
    let shell = m.shell(&here, cx);
    shell.update_in(cx, |s, window, cx| s.open_history(window, cx));
    m.drop_connection(&build, cx);
    shell.update_in(cx, |s, window, cx| {
        let act = crate::history::HistoryAct::Continue(Box::new(past(1)));
        s.act_on_past(Hosted::new(build.clone(), act), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(m.root.read_with(cx, |r, _| r.active_host().clone()), here);
    assert!(shell.read_with(cx, |s, _| s.history.is_some()));
    // A directory of this machine that is gone is found out from a
    // server's view too.
    m.connect(&build, chats(&[1]), 1, cx);
    let there = m.shell(&build, cx);
    let host = build.clone();
    m.root
        .update_in(cx, |root, window, cx| root.activate_host(host, window, cx));
    there.update_in(cx, |s, window, cx| {
        s.open_history(window, cx);
        let gone = chasm_protocol::HistoryHit {
            cwd: Some("/no/such/directory".into()),
            ..past(3)
        };
        let act = crate::history::HistoryAct::Continue(Box::new(gone));
        s.act_on_past(Hosted::new(here.clone(), act), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(m.root.read_with(cx, |r, _| r.active_host().clone()), build);
    assert!(there.read_with(cx, |s, _| s.history.is_some()));
}

#[gpui::test]
fn an_archived_session_is_restored_on_its_machine(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[]), 1, cx);
    let mut rows = chats(&[1]);
    let mut old = titled(5, "old one");
    if let Row::Session(s) = &mut old {
        s.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 1 });
    }
    rows.push(old);
    m.connect(&build, rows, 1, cx);
    let shell = m.shell(&here, cx);
    // Nothing is archived on the machine in view.
    shell.update(cx, |s, cx| {
        let menu = SidebarEvent::OpenMenu(MenuTarget::Archived, Default::default());
        s.sidebar_event(menu, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("o l d enter");
    cx.run_until_parked();
    assert_eq!(m.root.read_with(cx, |r, _| r.active_host().clone()), build);
    m.hub(&build, cx).read_with(cx, |hub, _| {
        let restores =
            |a: &Action| matches!(a, Action::Restore { session, .. } if *session == sid(5));
        assert!(hub.acted().iter().any(|(_, a)| restores(a)));
    });
}

#[gpui::test]
fn history_follows_servers_as_they_come_and_go(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    m.connect(&build, chats(&[1]), 1, cx);
    let shell = m.shell(&here, cx);
    shell.update_in(cx, |s, window, cx| s.open_history(window, cx));
    let browses = |cx: &mut VisualTestContext| {
        m.hub(&build, cx).read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter_map(|(_, what)| match what {
                    FetchReq::BrowseHistory { query, .. } => Some(query.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let kind = |what: &FetchReq| matches!(what, FetchReq::BrowseHistory { .. });
    let page = |n| {
        Ok(FetchBody::BrowseHistory {
            hits: vec![past(n)],
            next: None,
            indexing: false,
        })
    };
    m.answer(&here, kind, page(2), cx);
    m.answer(&build, kind, page(1), cx);
    // A query typed while the server is away is asked of it once it's back,
    // though no machine has answered it yet.
    m.drop_connection(&build, cx);
    cx.simulate_keystrokes("y");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(browses(cx), [""]);
    m.connect(&build, chats(&[1]), 1, cx);
    assert_eq!(browses(cx), ["", "y"]);
    m.answer(&build, kind, page(1), cx);
    let previewed = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let history = s.history.as_ref().unwrap().view.read(cx);
            history.previewed().map(|(host, _)| host)
        })
    };
    assert_eq!(previewed(cx), Some(build.clone()));
    m.answer(&here, kind, page(2), cx);
    // What couldn't be read of its session is once it is back.
    m.answer(&build, kind, page(1), cx);
    m.drop_connection(&build, cx);
    let read = |what: &FetchReq| matches!(what, FetchReq::HistoryMessages { .. });
    let reads = |cx: &mut VisualTestContext| {
        m.hub(&build, cx).read_with(cx, |hub, _| {
            hub.asked().iter().filter(|(_, what)| read(what)).count()
        })
    };
    let away = Err(chasm_protocol::FetchError::Internal {
        message: "disconnected".into(),
    });
    m.answer(&build, read, away, cx);
    let before = reads(cx);
    m.connect(&build, chats(&[1]), 1, cx);
    assert_eq!(reads(cx), before + 1);
    // Its row goes with a server that is removed.
    m.reg.update(cx, |reg, cx| {
        reg.remove_remote(build.remote_id().unwrap(), cx).unwrap()
    });
    cx.run_until_parked();
    assert_eq!(previewed(cx), Some(here));
}

#[gpui::test]
fn a_side_chat_on_a_server_takes_the_attachments(cx: &mut TestAppContext) {
    use chasm_model::Attachment;
    let (m, cx) = mount(&["build"], cx);
    let build = server("build");
    m.connect(&HostId::Local, chats(&[1]), 1, cx);
    m.connect(&build, chats(&[2, 3]), 2, cx);
    m.go(&build, 2, cx);
    let shell = m.shell(&build, cx);
    let (parent, side) = (sid(2), sid(3));
    let image = Attachment::Image {
        blob: chasm_model::BlobId::try_from("a".repeat(64)).unwrap(),
        media_type: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 1,
        name: None,
        layout: None,
        callouts: None,
    };
    let actions = shell.read_with(cx, |s, _| s.actions.clone());
    actions.update(cx, |a, cx| {
        a.set_attachments(parent, vec![image.clone()], cx)
    });
    let chat = shell.read_with(cx, |s, _| {
        (s.slots.values().find_map(|slot| slot.chat.clone())).expect("a chat")
    });
    let asked = chat::SideChatRequested {
        question: None,
        draft: "/side".into(),
        attachments: vec![image.clone()],
    };
    let hub = m.hub(&build, cx);
    tests::serve_chats_of(&hub, crate::chat::tests::live(1, ""), cx);
    shell.update(cx, |s, cx| s.start_side_chat(parent, &asked, &chat, cx));
    hub.update(cx, |hub, cx| {
        let sent = (hub.acted().iter())
            .find(|(_, action)| matches!(action, Action::StartSideChat { .. }))
            .map(|(id, _)| *id)
            .expect("asked its server");
        let result = ActResult::Done {
            created: Some(Created::Placed {
                row: None,
                window: sid(50).to_string().parse().unwrap(),
                pane: sid(51).to_string().parse().unwrap(),
                resource: chasm_protocol::layout::Placed::Agent { session: side },
            }),
            draft_rev: None,
        };
        let ack = Event::Ack {
            action_id: sent,
            result,
        };
        hub.apply_events(vec![ack], cx);
    });
    cx.run_until_parked();
    let attached = |session, cx: &mut VisualTestContext| {
        actions.read_with(cx, |a, _| {
            (a.draft(session))
                .map(|d| d.attachments().to_vec())
                .unwrap_or_default()
        })
    };
    assert_eq!(attached(side, cx), [image]);
    assert_eq!(attached(parent, cx), []);
}

#[gpui::test]
fn the_usage_page_is_of_the_machine_in_view(cx: &mut TestAppContext) {
    let (m, cx) = mount(&["build"], cx);
    let (here, build) = (HostId::Local, server("build"));
    m.connect(&here, chats(&[1]), 1, cx);
    m.connect(&build, chats(&[2]), 1, cx);
    let host = build.clone();
    m.root
        .update_in(cx, |root, window, cx| root.activate_host(host, window, cx));
    let shell = m.shell(&build, cx);
    shell.update_in(cx, |s, window, cx| s.open_usage(None, window, cx));
    cx.run_until_parked();
    let asked = |host: &HostId, kind: fn(&FetchReq) -> bool, cx: &mut VisualTestContext| {
        (m.hub(host, cx)).read_with(cx, |hub, _| hub.asked().iter().any(|(_, what)| kind(what)))
    };
    let usage: fn(&FetchReq) -> bool = |what| matches!(what, FetchReq::Usage { .. });
    assert_eq!(
        (asked(&build, usage, cx), asked(&here, usage, cx)),
        (true, false)
    );
    assert!(cx.debug_bounds("usage-machine").is_some());
    // A session outside chasm is looked for, and shown, on that machine.
    let view = shell.read_with(cx, |s, _| s.usage.as_ref().unwrap().view.clone());
    view.update(cx, |_, cx| {
        cx.emit(crate::usage::UsageEvent::Open(
            crate::usage::figures::ChatKey::Outside(chasm_protocol::Harness::Claude, "s1".into()),
        ))
    });
    cx.run_until_parked();
    let session: fn(&FetchReq) -> bool = |what| matches!(what, FetchReq::HistorySession { .. });
    assert!(!asked(&here, session, cx));
    let hit = Box::new(past(1));
    m.answer(&build, session, Ok(FetchBody::HistorySession { hit }), cx);
    shell.read_with(cx, |s, _| assert!(s.usage.is_none() && s.history.is_some()));
}
