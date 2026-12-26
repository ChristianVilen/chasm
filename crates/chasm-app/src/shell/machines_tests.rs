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
    pub dir: tempfile::TempDir,
}

pub(super) fn server(name: &str) -> HostId {
    HostId::Remote(ServerId::parse(&format!("srv-{name}")).unwrap())
}

pub(super) fn mount<'a>(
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
        let reg = HostRegistry::init_offline(cx);
        crate::actions::Actions::init(cx);
        for name in servers {
            let id = server(name).remote_id().unwrap().clone();
            let record = ServerRecord::new(id, *name, *name, format!("store-{name}"), "stable");
            reg.update(cx, |r, cx| r.attach_remote_offline(record, cx).unwrap());
        }
        reg
    });
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();
    (Machines { root, reg, dir }, cx)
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
    let caught_up = |cx: &mut VisualTestContext| {
        let body = FetchBody::ActivitySince {
            rows: Vec::new(),
            seq: 0,
            truncated: false,
        };
        let kind = |what: &FetchReq| matches!(what, FetchReq::ActivitySince { .. });
        m.answer(&build, kind, Ok(body), cx);
        m.root.read_with(cx, |root, _| {
            let summary = root.while_away_for(build.remote_id().unwrap())?;
            let targets = summary.links.iter().map(|l| l.target).collect::<Vec<_>>();
            Some((summary.headline.clone(), targets))
        })
    };
    let mut rows = chats(&[1]);
    rows.push(done(2, 10));
    m.connect(&build, rows.clone(), 1, cx);
    // The first connection ever has nothing to compare with.
    assert_eq!(caught_up(cx), None);

    m.drop_connection(&build, cx);
    rows.push(done(3, 20));
    m.connect(&build, rows, 1, cx);
    assert_eq!(
        caught_up(cx),
        Some((
            "1 agent finished".to_owned(),
            vec![Selection::Agent(sid(3))]
        ))
    );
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
        let session = Hosted::new(host.clone(), sid(n));
        shell.update(cx, |shell, cx| {
            shell.status_bar_asked(&status_bar::bar::Asked::Open(session), cx)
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
