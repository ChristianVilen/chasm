//! Chats with what chasmd says of them, for the tests of the chat and of
//! what shows one.

use std::cell::RefCell;

use chasm_model::Harness;
use chasm_protocol::*;
use gpui::{EntityId, StyleRefinement, TestAppContext, VisualTestContext};

use super::*;
use crate::fixtures::live;

thread_local! {
    /// How many times each chat rendered on this thread.
    pub static RENDERS: RefCell<HashMap<EntityId, usize>> = RefCell::default();
}

/// How many times `chat` rendered.
pub fn renders(chat: &Entity<ChatView>) -> usize {
    RENDERS.with_borrow(|r| r.get(&chat.entity_id()).copied().unwrap_or(0))
}

pub fn session(n: u8) -> SessionId {
    format!("{:026}", n).parse().unwrap()
}

/// Three chats side by side as cached views under a host that isn't,
/// in its own spin scope, with the spinners' layer over them, as the
/// shell shows a split.
pub(super) struct Split {
    pub(super) chats: Vec<Entity<ChatView>>,
    layer: Entity<crate::icons::Spinners>,
}

impl Render for Split {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chats = div()
            .size_full()
            .flex()
            .children(self.chats.iter().map(|chat| {
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(chat.clone().cached(StyleRefinement::default().size_full()))
            }));
        div()
            .size_full()
            .relative()
            .child(spin_scope(cx.entity_id(), chats))
            .child(self.layer.clone())
    }
}

pub fn mount_split(cx: &mut TestAppContext) -> (Vec<Entity<ChatView>>, VisualTestContext) {
    let (_, chats, window_cx) = mount_split_host(cx);
    (chats, window_cx)
}

pub(super) fn mount_split_host(
    cx: &mut TestAppContext,
) -> (Entity<Split>, Vec<Entity<ChatView>>, VisualTestContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        composer::init(cx);
        find::init(cx);
        viewer::init(cx);
        markup::init(cx);
        output_view::init(cx);
        rewind::init(cx);
        minimap::init(cx);
        SyncHub::init_offline(cx);
        Actions::init(cx);
    });
    let (split, mut window_cx) = cx.add_window_view(|window, cx| {
        let chats: Vec<_> = (1..=3)
            .map(|n| {
                let mode = if n == 1 { Mode::Active } else { Mode::ReadOnly };
                cx.new(|cx| ChatView::new(session(n), mode, window, cx))
            })
            .collect();
        let scopes = std::iter::once(cx.entity_id())
            .chain(chats.iter().map(Entity::entity_id))
            .collect();
        let layer = cx.new(|_| crate::icons::Spinners::new(scopes));
        Split { chats, layer }
    });
    let cx = &mut window_cx;
    cx.run_until_parked_with_frame();
    let chats = split.read_with(cx, |split, _| split.chats.clone());
    (split, chats, window_cx)
}

/// Presses `keys` one after another and lets go of none.
pub fn hold(cx: &mut VisualTestContext, keys: &'static str) {
    for key in keys.split(' ') {
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.run_until_parked_with_frame();
    }
}

/// chasmd's events serving `Live` of each `session(n)`: its snapshot at
/// `seq` 0, a delta after.
pub fn serve_live(
    cx: &mut VisualTestContext,
    lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
    seq: u64,
) {
    serve_live_on(cx, lives, seq, 0)
}

/// [`serve_live`] on connection `n` from 0: its snapshots, at `seq` 0,
/// come on subscriptions of their own, as after a reconnect.
pub fn serve_live_on(
    cx: &mut VisualTestContext,
    lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
    seq: u64,
    n: u32,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    serve_live_to(&hub, cx, lives, seq, n)
}

/// [`serve_live_on`], from the chasmd of `hub`.
pub(super) fn serve_live_to(
    hub: &Entity<SyncHub>,
    cx: &mut VisualTestContext,
    lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
    seq: u64,
    n: u32,
) {
    use chasm_client::{ConnState, Event};
    let base = n * 1000;
    use chasm_protocol::{DaemonPhase, Op, Row, ServerMsg, SubId, TopicSnapshot};
    let mut events = Vec::new();
    if seq == 0 {
        events.extend([
            Event::State(ConnState::Connecting),
            Event::State(ConnState::Negotiating),
            Event::Welcome {
                instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                build_id: "b".into(),
                build_seq: 1,
                projection_epoch: 1,
                phase: DaemonPhase::Ready {},
                store_id: String::new(),
            },
            Event::State(ConnState::Synchronizing),
        ]);
        // The chats' facts come from the Index.
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        events.push(Event::Resubscribed {
            handle,
            sub: SubId(base + 99),
        });
        events.push(Event::Topic {
            handle,
            msg: ServerMsg::Snapshot {
                sub: SubId(base + 99),
                seq: 0,
                body: TopicSnapshot::Index { rows: Vec::new() },
            },
        });
        // And the modes new sessions start in from the Workspace.
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        events.push(Event::Resubscribed {
            handle,
            sub: SubId(base + 98),
        });
        events.push(Event::Topic {
            handle,
            msg: ServerMsg::Snapshot {
                sub: SubId(base + 98),
                seq: 0,
                body: TopicSnapshot::Workspace {
                    sidebar_projects: Vec::new(),
                    profile: None,
                    ui_state: None,
                    display: None,
                    config: None,
                    rows: Vec::new(),
                },
            },
        });
    }
    for (n, live) in lives {
        let session = session(n);
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Live { session }).unwrap());
        let sub = SubId(base + 100 + u32::from(n));
        let msg = if seq == 0 {
            events.push(Event::Resubscribed { handle, sub });
            ServerMsg::Snapshot {
                sub,
                seq,
                body: TopicSnapshot::Live {
                    live: Box::new(live),
                },
            }
        } else {
            ServerMsg::Delta {
                sub,
                seq,
                ops: vec![Op::Upsert(Box::new(Row::Live(Box::new(live))))],
            }
        };
        events.push(Event::Topic { handle, msg });
    }
    if seq == 0 {
        events.push(Event::State(ConnState::Ready));
    }
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
}

/// chasmd's snapshot of the main scope of `session(n)` holding `rows`,
/// once `serve_live` connected.
pub fn serve_timeline(cx: &mut VisualTestContext, n: u8, rows: Vec<chasm_protocol::TimelineRow>) {
    serve_scope(cx, n, ScopeId::Main {}, u32::from(n) + 200, rows)
}

pub fn serve_scope(
    cx: &mut VisualTestContext,
    n: u8,
    scope: ScopeId,
    sub: u32,
    rows: Vec<chasm_protocol::TimelineRow>,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    serve_scope_to(&hub, cx, n, scope, sub, rows)
}

/// [`serve_scope`], from the chasmd of `hub`.
pub(super) fn serve_scope_to(
    hub: &Entity<SyncHub>,
    cx: &mut VisualTestContext,
    n: u8,
    scope: ScopeId,
    sub: u32,
    rows: Vec<chasm_protocol::TimelineRow>,
) {
    use chasm_client::Event;
    use chasm_protocol::{ServerMsg, SubId, TopicSnapshot};
    let handle = hub.read_with(cx, |hub, _| {
        hub.handle(&timeline(session(n), scope)).unwrap()
    });
    let sub = SubId(sub);
    let len = rows.len() as u64;
    let events = vec![
        Event::Resubscribed { handle, sub },
        Event::Topic {
            handle,
            msg: ServerMsg::Snapshot {
                sub,
                seq: 0,
                body: TopicSnapshot::Timeline {
                    rows,
                    len,
                    older: None,
                },
            },
        },
    ];
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
}

/// `session(1)`'s `Live` with an open question request for each of
/// `questions`, given as its options' count and whether several may
/// be chosen.
pub fn asking(questions: &[(usize, bool)]) -> chasm_protocol::LiveSnapshot {
    let questions = questions
        .iter()
        .enumerate()
        .map(|(qi, &(n, multi_select))| chasm_model::Question {
            id: None,
            question: format!("q{qi}"),
            header: None,
            options: (0..n)
                .map(|oi| chasm_model::QuestionOption {
                    label: format!("o{oi}"),
                    description: None,
                })
                .collect(),
            multi_select,
        })
        .collect();
    let state = chasm_model::LiveState {
        open_requests: vec![chasm_model::OpenRequest {
            id: ask_id(),
            req: chasm_model::Request::Question { questions },
            opened_ms: 0,
        }],
        ..chasm_model::LiveState::default()
    };
    chasm_protocol::LiveSnapshot {
        state,
        ..live(1, "")
    }
}

pub fn ask_id() -> RequestId {
    RequestId {
        run: chasm_model::RunSeq(1),
        provider: "ask-1".into(),
    }
}

/// The first chat, active, with its composer focused, showing `live`.
pub fn asked(
    cx: &mut TestAppContext,
    live: chasm_protocol::LiveSnapshot,
) -> (Entity<ChatView>, VisualTestContext) {
    let (chats, mut window_cx) = mount_split(cx);
    let cx = &mut window_cx;
    serve_live(
        cx,
        vec![
            (1, live),
            (2, crate::fixtures::live(1, "")),
            (3, crate::fixtures::live(1, "")),
        ],
        0,
    );
    // Every view current, actions can go.
    for n in 1..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = chats[0].clone();
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked_with_frame();
    (chat, window_cx)
}

pub fn approval(provider: &str, command: &str) -> chasm_model::OpenRequest {
    chasm_model::OpenRequest {
        id: RequestId {
            provider: provider.into(),
            ..ask_id()
        },
        req: chasm_model::Request::Approval {
            tool: "Bash".into(),
            input: serde_json::json!({"command": command}),
            item: None,
            always: Some(chasm_model::AlwaysOffer::Rules {
                rules: vec![chasm_model::PermissionRule {
                    tool: "Bash".into(),
                    content: Some("echo:*".into()),
                }],
            }),
            options: None,
            subagent: None,
            flagged: None,
        },
        opened_ms: 0,
    }
}

pub fn running_live() -> chasm_protocol::LiveSnapshot {
    let mut l = live(1, "");
    l.state.turn = chasm_model::TurnState::Running {
        turn: chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        },
        cause: chasm_model::TurnCause::Prompt {
            action: None,
            message: None,
        },
        since_ms: 0,
        work: chasm_model::WorkClock::start(0),
    };
    l
}

pub fn summary(id: &str, state: WatchState) -> WatchSummary {
    WatchSummary {
        id: WatchId(id.into()),
        session: session(1),
        profile: "default".into(),
        title: format!("Crash reports {id}"),
        state,
        trigger: WatchTrigger::New {},
        lifetime: WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
        model: Some(WatchModel {
            harness: Harness::Claude,
            model: "haiku".into(),
        }),
        created_ms: 0,
        next_ms: None,
        last_attempt_ms: None,
        last_ok_ms: None,
        attempts: 0,
        failures: 0,
        max_runs: None,
        expires_ms: None,
        findings: 0,
        baselined: false,
    }
}

pub fn detail(summary: &WatchSummary) -> WatchDetail {
    WatchDetail {
        summary: summary.clone(),
        spec: WatchSpec {
            profile: "default".into(),
            proposal: WatchProposal {
                title: summary.title.clone(),
                brief: "Only crashes on startup. Skip duplicates.".into(),
                matches: "The issue reports a crash".into(),
                trigger: summary.trigger,
                lifetime: summary.lifetime,
                repeat: summary.repeat.clone(),
                sources: vec![WatchSource {
                    source: "issues".into(),
                    argv: vec!["feed".into(), "search".into(), "crash on start".into()],
                    output: Default::default(),
                    records: "/data/results".into(),
                    key: WatchKeyRule::Pointer {
                        pointer: "/number".into(),
                    },
                    link: Some("/url".into()),
                    fields: vec!["/title".into(), "/state".into()],
                    coverage: "newest 30 results".into(),
                }],
                model: summary.model.clone(),
                ignore: vec![],
                seeds: vec![],
                seeds_complete: false,
                max_runs: None,
                expires_in_ms: None,
                limits: WatchLimits::default(),
                caveats: vec![],
            },
        },
        runs: vec![],
    }
}
