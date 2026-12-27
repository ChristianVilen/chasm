//! Agents on servers draw attention as this machine's do: each host by
//! itself, and only for what arises while its server is connected.

use std::rc::Rc;
use std::time::Duration;

use chasm_client::{ConnState, Event};
use chasm_core::channel::Channel;
use chasm_protocol::{
    AttentionReason, EffectiveAttention, FetchError, ServerMsg, SessionStatus, SubId, TopicSnapshot,
};
use chasm_ui::notify::Given;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::hosts::ServerRecord;
use crate::shell::sidebar_view::tests::{index_events, mount};
use crate::sidebar::model::tests::{id, project, session};
use crate::sync::SyncHub;

fn server(name: &str) -> HostId {
    HostId::Remote(ServerId::parse(name).unwrap())
}

fn add_server(name: &str, cx: &mut VisualTestContext) -> HostId {
    let host = server(name);
    let record = ServerRecord::new(
        host.remote_id().unwrap().clone(),
        name,
        name,
        format!("store-{name}"),
        "stable",
    );
    let registry = cx.update(|_, cx| HostRegistry::global(cx));
    registry.update(cx, |registry, cx| {
        registry.attach_remote_offline(record, cx).unwrap();
    });
    cx.run_until_parked();
    host
}

/// The app with banners on, looked at by nobody.
fn app(cx: &mut TestAppContext) -> (Rc<Given>, WindowHandle<Root>, &mut VisualTestContext) {
    let (_, cx) = mount(cx);
    let dir = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    let (given, root) = cx.update(|window, cx| {
        let status = Status::Authorized {
            alerts: true,
            badges: true,
        };
        let given = notify::init_for_tests(cx, status);
        Notifier::init(&paths, cx);
        (given, window.window_handle().downcast::<Root>().unwrap())
    });
    cx.cx.update(|cx| {
        Notifier::attach(root, cx);
        Notifier::global(cx).update(cx, |this, _| this.enabled = true);
        notify::opt_in(cx).detach();
    });
    cx.deactivate_window();
    cx.run_until_parked();
    (given, root, cx)
}

fn asking(n: u8, cause: &str) -> Row {
    let Row::Session(mut row) = session(n, "/w", None, SessionStatus::Blocked {}) else {
        unreachable!()
    };
    let reason = AttentionReason::Question {};
    row.effective_attention = Some(EffectiveAttention {
        rank: reason.rank(),
        reason,
        cause_id: cause.into(),
        cause_ms: 1,
    });
    Row::Session(row)
}

fn calm(n: u8) -> Row {
    session(n, "/w", None, SessionStatus::New {})
}

fn raised(n: u8, cause: &str) -> Event {
    Event::Attention {
        cause_id: cause.into(),
        session: id(n),
        at_ms: 1,
        reason: None,
    }
}

fn hub(host: &HostId, cx: &mut VisualTestContext) -> Entity<SyncHub> {
    cx.update(|_, cx| {
        let registry = HostRegistry::global(cx).read(cx);
        registry.get(host).unwrap().hub().clone()
    })
}

fn apply(host: &HostId, events: Vec<Event>, cx: &mut VisualTestContext) {
    hub(host, cx).update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked();
}

/// The `Index` and `Workspace` subscriptions of `host`'s connection `ahead`
/// of the last: a client ignores those of an earlier one.
fn subs(host: &HostId, ahead: u64, cx: &mut VisualTestContext) -> (SubId, SubId) {
    let last = hub(host, cx).read_with(cx, |hub, _| hub.state().connection());
    let sub = u32::try_from((last + ahead) * 2).unwrap();
    (SubId(sub), SubId(sub + 1))
}

/// `events` of the `Index`, told under subscription `to`.
fn under(to: SubId, mut events: Vec<Event>) -> Vec<Event> {
    for event in &mut events {
        match event {
            Event::Resubscribed { sub, .. }
            | Event::Topic {
                msg: ServerMsg::Snapshot { sub, .. } | ServerMsg::Delta { sub, .. },
                ..
            } => *sub = to,
            _ => {}
        }
    }
    events
}

/// `host` connects and tells its `rows`.
fn connect(host: &HostId, rows: Vec<Row>, cx: &mut VisualTestContext) {
    let (index, workspace) = hub(host, cx).read_with(cx, |hub, _| {
        let handle = |topic| hub.handle(&topic).unwrap();
        (handle(Topic::Index {}), handle(Topic::Workspace {}))
    });
    let subs = subs(host, 1, cx);
    let mut events = under(subs.0, index_events(index, true, 0, rows));
    let sub = subs.1;
    let body = TopicSnapshot::Workspace {
        sidebar_projects: Vec::new(),
        profile: None,
        ui_state: None,
        display: None,
        config: None,
        rows: Vec::new(),
    };
    events.extend([
        Event::Resubscribed {
            handle: workspace,
            sub,
        },
        Event::Topic {
            handle: workspace,
            msg: ServerMsg::Snapshot { sub, seq: 0, body },
        },
    ]);
    apply(host, events, cx);
}

fn disconnect(host: &HostId, cx: &mut VisualTestContext) {
    apply(host, vec![Event::State(ConnState::Disconnected)], cx);
}

/// `row` changes on `host`, with `edges`.
fn change(host: &HostId, seq: u64, row: Row, edges: Vec<Event>, cx: &mut VisualTestContext) {
    let index = hub(host, cx).read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
    let subs = subs(host, 0, cx);
    let mut events = under(subs.0, index_events(index, false, seq, vec![row]));
    events.extend(edges);
    apply(host, events, cx);
}

/// Lets the bursts gathered end, and answers what the banners ask.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let handles = cx.update(|_, cx| HostRegistry::global(cx).read(cx).handles());
    for handle in handles {
        handle.hub().update(cx, |hub, cx| {
            for (req, what) in hub.asked().to_vec() {
                if matches!(what, FetchReq::Peek { .. }) {
                    hub.answer(req, Err(FetchError::NotFound {}), cx);
                }
            }
        });
    }
    cx.run_until_parked();
}

/// The agents whose banners were posted since the last call.
fn posted(given: &Given) -> Vec<Hosted<Selection>> {
    let posted = given.posted.take();
    let target = |(tag, _): (Tag, Content)| decode_target_tag(tag.session()).unwrap();
    posted.into_iter().map(target).collect()
}

fn dismissed(given: &Given) -> Vec<Hosted<Selection>> {
    let dismissed = given.dismissed.take();
    let target = |tag: Tag| decode_target_tag(tag.session()).unwrap();
    dismissed.into_iter().map(target).collect()
}

fn badge(cx: &mut VisualTestContext) -> Option<usize> {
    cx.update(|_, cx| Notifier::badge(cx))
}

fn agent(host: &HostId, n: u8) -> Hosted<Selection> {
    host.bind(Selection::Agent(id(n)))
}

fn click(target: &Hosted<Selection>, cx: &mut VisualTestContext) {
    let tag = Tag::new("test", encode_target_tag(target)).unwrap();
    cx.cx.update(|cx| Notifier::on_click(tag, None, cx));
    cx.run_until_parked();
}

/// The host the window shows and what is selected on it.
fn shown(root: WindowHandle<Root>, cx: &mut VisualTestContext) -> (HostId, Option<Selection>) {
    root.read_with(cx, |root, cx| {
        let selected = root.active_shell().read(cx).selected();
        (root.active_host().clone(), selected)
    })
    .unwrap()
}

#[gpui::test]
fn an_agent_on_a_server_raises_a_banner_naming_it_and_counts(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&HostId::Local, vec![asking(2, "old")], cx);
    connect(&build, vec![calm(1)], cx);
    change(&build, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    settle(cx);
    let banners = given.posted.borrow().clone();
    assert_eq!(banners.len(), 1);
    assert!(banners[0].1.subtitle.starts_with("build"));
    assert_eq!(posted(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(2));

    // Answered there: the banner and the count go.
    change(&build, 2, calm(1), vec![], cx);
    assert_eq!(dismissed(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(1));
}

#[gpui::test]
fn what_arose_before_a_server_connects_raises_nothing(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&build, vec![asking(1, "a"), asking(2, "b")], cx);
    settle(cx);
    assert_eq!(posted(&given), []);
    assert_eq!(badge(cx), Some(2));

    // One that is due when the connection goes is left to "While away".
    change(&build, 1, asking(3, "c"), vec![raised(3, "c")], cx);
    disconnect(&build, cx);
    settle(cx);
    assert_eq!(badge(cx), Some(0));
    connect(
        &build,
        vec![asking(1, "a"), asking(3, "c"), asking(4, "d")],
        cx,
    );
    settle(cx);
    assert_eq!(posted(&given), []);
    assert_eq!(badge(cx), Some(3));

    // What arises from then on does.
    change(&build, 1, asking(5, "e"), vec![raised(5, "e")], cx);
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 5)]);
}

#[gpui::test]
fn a_banner_outlasts_the_connection_until_its_answer_is_known(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&build, vec![calm(1)], cx);
    change(&build, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    settle(cx);
    disconnect(&build, cx);
    assert_eq!(dismissed(&given), []);
    connect(&build, vec![calm(1)], cx);
    assert_eq!(dismissed(&given), [agent(&build, 1)]);
}

#[gpui::test]
fn equal_session_ids_on_two_hosts_stay_apart(cx: &mut TestAppContext) {
    let (given, root, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&HostId::Local, vec![calm(1)], cx);
    connect(&build, vec![calm(1)], cx);
    // The user looks at this machine's.
    cx.update(|window, _| window.activate_window());
    let of = agent(&HostId::Local, 1);
    root.update(cx, |root, window, cx| {
        root.open_selection(of, window, cx);
        for shell in root.shells().cloned().collect::<Vec<_>>() {
            shell.update(cx, |shell, _| shell.show_window_for_tests());
        }
    })
    .unwrap();
    cx.run_until_parked();
    for host in [&HostId::Local, &build] {
        change(host, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    }
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(1));

    // Looking away, both ask again, and one is answered.
    cx.deactivate_window();
    for host in [&HostId::Local, &build] {
        change(host, 2, asking(1, "r"), vec![raised(1, "r")], cx);
    }
    settle(cx);
    assert_eq!(posted(&given), [agent(&HostId::Local, 1), agent(&build, 1)]);
    assert_eq!(badge(cx), Some(2));
    given.dismissed.take();
    change(&HostId::Local, 3, calm(1), vec![], cx);
    assert_eq!(dismissed(&given), [agent(&HostId::Local, 1)]);
    assert_eq!(badge(cx), Some(1));
}

#[gpui::test]
fn a_removed_server_takes_its_banners_along(cx: &mut TestAppContext) {
    let (given, root, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&HostId::Local, vec![calm(1)], cx);
    connect(&build, vec![calm(1), calm(2)], cx);
    change(&build, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 1)]);
    // Another is asked for when the server goes.
    change(&build, 2, asking(2, "p"), vec![raised(2, "p")], cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let gone = hub(&build, cx);
    let registry = cx.update(|_, cx| HostRegistry::global(cx));
    registry.update(cx, |registry, cx| {
        (registry.remove_remote(build.remote_id().unwrap(), cx)).unwrap();
    });
    cx.run_until_parked();
    gone.update(cx, |hub, cx| {
        for (req, _) in hub.asked().to_vec() {
            hub.answer(req, Err(FetchError::NotFound {}), cx);
        }
    });
    settle(cx);
    assert_eq!(posted(&given), []);
    assert_eq!(dismissed(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(0));
    let before = shown(root, cx);
    click(&agent(&build, 1), cx);
    assert_eq!(shown(root, cx), before);
}

#[gpui::test]
fn a_clicked_banner_opens_its_chat_on_its_server(cx: &mut TestAppContext) {
    let (_, root, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&HostId::Local, vec![calm(1), calm(2)], cx);
    connect(&build, vec![calm(1), calm(2)], cx);
    click(&agent(&build, 2), cx);
    let opened = (build.clone(), Some(Selection::Agent(id(2))));
    assert_eq!(shown(root, cx), opened);
    click(&agent(&HostId::Local, 1), cx);
    assert_eq!(shown(root, cx).0, HostId::Local);
    // What was last heard of the server is enough.
    disconnect(&build, cx);
    click(&agent(&build, 2), cx);
    assert_eq!(shown(root, cx), opened);
}

#[gpui::test]
fn a_click_waits_for_its_server_until_the_user_leaves_it(cx: &mut TestAppContext) {
    let (_, root, cx) = app(cx);
    let build = add_server("build", cx);
    let slow = add_server("slow", cx);
    connect(&HostId::Local, vec![calm(1)], cx);
    click(&agent(&build, 1), cx);
    assert_eq!(shown(root, cx).0, build);
    connect(&build, vec![calm(1), calm(2)], cx);
    let opened = (build.clone(), Some(Selection::Agent(id(1))));
    assert_eq!(shown(root, cx), opened);

    click(&agent(&slow, 1), cx);
    assert_eq!(shown(root, cx).0, slow);
    root.update(cx, |root, window, cx| {
        root.activate_host(HostId::Local, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    // Coming back doesn't bring the click back.
    root.update(cx, |root, window, cx| {
        root.activate_host(slow.clone(), window, cx);
    })
    .unwrap();
    connect(&slow, vec![calm(1)], cx);
    assert_eq!(shown(root, cx), (slow, None));
}

#[gpui::test]
fn a_server_paired_with_another_store_starts_afresh(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    connect(&build, vec![calm(1)], cx);
    change(&build, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 1)]);
    let registry = cx.update(|_, cx| HostRegistry::global(cx));
    registry.update(cx, |registry, cx| {
        let store = "00000000000000000000000000000002".to_owned();
        (registry.re_pair_remote(build.remote_id().unwrap(), store, None, cx)).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(dismissed(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(0));
    connect(&build, vec![calm(1)], cx);
    change(&build, 1, asking(1, "q"), vec![raised(1, "q")], cx);
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 1)]);
    assert_eq!(badge(cx), Some(1));
}

#[gpui::test]
fn a_program_on_a_server_names_it_in_its_banner(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    let terminal: TerminalId = "01JEB6Q8Z3M4N5P6Q7R8S9T0W1".parse().unwrap();
    cx.update(|_, cx| {
        Notifier::global(cx).update(cx, |this, cx| {
            this.post_notice(&build, terminal, "Tests", "passed", cx)
        })
    });
    let banners = given.posted.borrow().clone();
    assert_eq!(banners[0].1.subtitle, "build");
    assert_eq!(posted(&given), [build.bind(Selection::Terminal(terminal))]);
}

#[gpui::test]
fn a_project_muted_on_a_server_is_quiet_there_only(cx: &mut TestAppContext) {
    let alpha = |muted| {
        let Row::Project(mut p) = project("a", "alpha", "/w") else {
            unreachable!()
        };
        p.muted = muted;
        Row::Project(p)
    };
    let of_alpha = |mut row: Row| {
        if let Row::Session(s) = &mut row {
            s.project = Some(chasm_protocol::ProjectId("a".into()));
        }
        row
    };
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    let hosts = [HostId::Local, build.clone()];
    for host in &hosts {
        connect(host, vec![alpha(false), of_alpha(calm(1))], cx);
        change(host, 1, of_alpha(asking(1, "q")), vec![raised(1, "q")], cx);
    }
    settle(cx);
    assert_eq!(posted(&given), hosts.each_ref().map(|host| agent(host, 1)));

    // Its banner is taken back, and the next one doesn't show.
    change(&build, 2, alpha(true), vec![], cx);
    assert_eq!(dismissed(&given), [agent(&build, 1)]);
    change(&HostId::Local, 2, alpha(false), vec![], cx);
    for host in &hosts {
        change(host, 3, of_alpha(asking(1, "r")), vec![raised(1, "r")], cx);
    }
    settle(cx);
    assert_eq!(posted(&given), [agent(&HostId::Local, 1)]);
    assert_eq!(badge(cx), Some(2));
}

/// A worker's finish that its lead acts on: chasmd raises no cause for it.
#[gpui::test]
fn a_finish_reported_to_its_lead_on_a_server_is_quiet(cx: &mut TestAppContext) {
    let (given, _, cx) = app(cx);
    let build = add_server("build", cx);
    let done = |n| session(n, "/w", None, SessionStatus::Idle {});
    let unread = |n| {
        let Row::Session(mut row) = done(n) else {
            unreachable!()
        };
        let reason = AttentionReason::TurnCompleted {};
        row.effective_attention = Some(EffectiveAttention {
            rank: reason.rank(),
            reason,
            cause_id: "done".into(),
            cause_ms: 1,
        });
        Row::Session(row)
    };
    connect(&build, vec![calm(1), calm(2)], cx);
    change(&build, 1, done(1), vec![], cx);
    settle(cx);
    assert_eq!(posted(&given), []);
    assert_eq!(badge(cx), Some(0));
    change(&build, 2, unread(2), vec![raised(2, "done")], cx);
    settle(cx);
    assert_eq!(posted(&given), [agent(&build, 2)]);
}
