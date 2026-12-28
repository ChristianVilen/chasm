use std::cell::{Cell, RefCell};
use std::time::Instant;

use gpui::{
    EntityId, EntityInputHandler, FocusHandle, Modifiers, StyleRefinement, TestAppContext,
    VisualTestContext, point,
};

use super::*;
use crate::actions::draft::SAVE_DELAY;

thread_local! {
    /// How many times each chat rendered on this thread.
    pub static RENDERS: RefCell<HashMap<EntityId, usize>> = RefCell::default();
    /// How many rows of completion menus were built on this thread.
    pub static MENU_ROWS: Cell<usize> = const { Cell::new(0) };
}

/// How many times `chat` rendered.
pub fn renders(chat: &Entity<ChatView>) -> usize {
    RENDERS.with_borrow(|r| r.get(&chat.entity_id()).copied().unwrap_or(0))
}

/// Two chats side by side under a host holding focus, as a split
/// would mount them.
pub(super) struct Host {
    pub(super) focus: FocusHandle,
    pub(super) left: Entity<ChatView>,
    right: Entity<ChatView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .child(self.left.clone())
            .child(self.right.clone())
    }
}

pub(super) fn session(n: u8) -> SessionId {
    format!("{:026}", n).parse().unwrap()
}

pub(super) fn mount(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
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
    cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let left = cx.new(|cx| ChatView::new(session(1), Mode::Active, window, cx));
        let right = cx.new(|cx| ChatView::new(session(2), Mode::ReadOnly, window, cx));
        assert!(focus.is_focused(window), "a new chat took focus");
        Host { focus, left, right }
    })
}

/// Three chats side by side as cached views under a host that isn't,
/// in its own spin scope, with the spinners' layer over them, as the
/// shell shows a split.
struct Split {
    chats: Vec<Entity<ChatView>>,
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

pub(super) fn mount_split(
    cx: &mut TestAppContext,
) -> (Vec<Entity<ChatView>>, &mut VisualTestContext) {
    let (_, chats, cx) = mount_split_host(cx);
    (chats, cx)
}

fn mount_split_host(
    cx: &mut TestAppContext,
) -> (Entity<Split>, Vec<Entity<ChatView>>, &mut VisualTestContext) {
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
    let (split, cx) = cx.add_window_view(|window, cx| {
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
    cx.run_until_parked();
    let chats = split.read_with(cx, |split, _| split.chats.clone());
    (split, chats, cx)
}

/// Scrolls the transcript to its top and asks for the frame that shows it,
/// as scrolling a list alone doesn't.
fn scroll_to_top(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
    chat.update(cx, |chat, cx| {
        chat.list.scroll_by(px(-10000.));
        cx.notify();
    });
}

/// Each chat's renders so far.
fn all_renders(chats: &[Entity<ChatView>]) -> Vec<usize> {
    chats.iter().map(renders).collect()
}

/// chasmd's events serving `Live` of each `session(n)`: its snapshot at
/// `seq` 0, a delta after.
pub(super) fn serve_live(
    cx: &mut VisualTestContext,
    lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
    seq: u64,
) {
    serve_live_on(cx, lives, seq, 0)
}

/// [`serve_live`] on connection `n` from 0: its snapshots, at `seq` 0,
/// come on subscriptions of their own, as after a reconnect.
pub(super) fn serve_live_on(
    cx: &mut VisualTestContext,
    lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
    seq: u64,
    n: u32,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    serve_live_to(&hub, cx, lives, seq, n)
}

/// [`serve_live_on`], from the chasmd of `hub`.
fn serve_live_to(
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
    cx.run_until_parked();
}

pub(crate) fn live(rev: u64, text: &str) -> chasm_protocol::LiveSnapshot {
    chasm_protocol::LiveSnapshot {
        state: chasm_model::LiveState::default(),
        usage: None,
        draft: chasm_protocol::Draft {
            attachments: Vec::new(),
            rev: chasm_protocol::DraftRev(rev),
            text: text.into(),
        },
        queued: Vec::new(),
        edit: None,
        stash: Vec::new(),
        outbox: Vec::new(),
        resume_blocked: None,
        heartbeats: Vec::new(),
        ci_notices: Vec::new(),
        watches: Vec::new(),
        findings: Vec::new(),
        automations: Vec::new(),
        findings_older: false,
        speed: Default::default(),
        secret: None,
        mcp: Vec::new(),
        catalog: None,
    }
}

/// chasmd's snapshot of the main scope of `session(n)` holding `rows`,
/// once `serve_live` connected.
pub(super) fn serve_timeline(
    cx: &mut VisualTestContext,
    n: u8,
    rows: Vec<chasm_protocol::TimelineRow>,
) {
    serve_scope(cx, n, ScopeId::Main {}, u32::from(n) + 200, rows)
}

pub(super) fn serve_scope(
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
fn serve_scope_to(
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
    cx.run_until_parked();
}

pub(super) fn reply(
    pos: u64,
    text: &str,
    status: chasm_model::ItemStatus,
) -> chasm_protocol::TimelineRow {
    use chasm_model::{Item, ItemBody};
    use chasm_protocol::ItemRev;
    chasm_protocol::TimelineRow {
        pos: chasm_protocol::TimelinePos(pos),
        rev: ItemRev { epoch: 1, n: 1 },
        item: Item {
            id: ItemId::user(&format!("i{pos}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status,
            at_ms: 0,
            body: ItemBody::AssistantText {
                text: text.into(),
                resume_at: None,
            },
        },
        text_total: None,
    }
}

/// A chat says that the disk is full while it is.
#[gpui::test]
fn a_full_disk_shows_over_the_chat(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    let chat = host.read_with(cx, |host, _| host.left.clone());
    serve_live(cx, vec![(1, live(1, "")), (2, live(1, ""))], 0);
    for full in [true, false] {
        chat.update(cx, |chat, cx| {
            let mut facts = facts(chasm_model::Harness::Claude, String::new());
            facts.disk_full = full;
            chat.facts = Some(facts);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("disk-full").is_some(), full);
    }
}

/// A long prompt that didn't reach the agent shows folded, as a sent one
/// does, with the line that offers to send it again in view, and opens.
#[gpui::test]
fn an_unsent_prompt_folds_under_its_resend(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    let chat = host.read_with(cx, |host, _| host.left.clone());
    let mut failed = live(1, "");
    failed.outbox.push(chasm_protocol::OutboxRow {
        intent_id: "dispatch".into(),
        kind: "user".into(),
        status: chasm_protocol::OutboxStatus::Failed,
        created_ms: 0,
        text: Some("Look at **this**\n\n".repeat(60)),
        attachments: Vec::new(),
        action: None,
    });
    serve_live(cx, vec![(1, failed), (2, live(1, ""))], 0);
    serve_timeline(cx, 1, vec![]);
    let folded = cx.debug_bounds("prompt-bubble").unwrap().size.height;
    let line = cx.debug_bounds("unsent").unwrap();
    let edge = chat.read_with(cx, |chat, _| chat.list.viewport_bounds().bottom());
    assert!(
        line.top() >= edge,
        "{line:?} starts above the dock, at {edge}"
    );
    // Its text is selected apart from the transcript's.
    let at = cx.debug_bounds("prompt-bubble").unwrap().origin + point(px(20.), px(20.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        at + point(px(60.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at + point(px(60.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    chat.read_with(cx, |chat, cx| {
        assert!(chat.dragged(cx));
        assert!(
            !chat
                .unsent_text
                .selection
                .read(cx)
                .selected_text()
                .is_empty()
        );
        assert_eq!(chat.selection.read(cx).paragraphs().count(), 0);
    });
    chat.update(cx, |chat, cx| {
        chat.toggle(RowKey::Unsent("dispatch".into()), cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("prompt-bubble").unwrap().size.height > folded);
    let line = cx.debug_bounds("unsent").unwrap();
    let edge = chat.read_with(cx, |chat, _| chat.list.viewport_bounds().bottom());
    assert!(line.top() >= edge, "{line:?} is out of the dock, at {edge}");

    serve_live(cx, vec![(1, live(2, ""))], 1);
    assert!(cx.debug_bounds("unsent").is_none());
}

#[gpui::test]
fn opencode_session_fork_does_not_need_a_forkable_reply(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    let chat = host.read_with(cx, |host, _| host.left.clone());
    let mut idle = live(1, "");
    serve_live(cx, vec![(1, idle.clone()), (2, live(1, ""))], 0);
    serve_timeline(cx, 2, vec![]);
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(chasm_model::Harness::OpenCode, String::new()));
    });
    serve_timeline(
        cx,
        1,
        vec![
            reply(1, "First reply", chasm_model::ItemStatus::Complete),
            reply(2, "Second reply", chasm_model::ItemStatus::Complete),
        ],
    );
    let point = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, cx| chat.fork_point(cx));
    assert_eq!(point(cx), Err("The agent hasn't opened a session yet."));

    idle.state.provider_session = Some("ses_source".into());
    let mut busy = idle.clone();
    busy.state.turn = running_live().state.turn;
    serve_live(cx, vec![(1, busy)], 1);
    assert_eq!(point(cx), Err("Available when the agent is idle."));

    serve_live(cx, vec![(1, idle)], 2);
    assert_eq!(point(cx), Ok(None));

    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(chasm_model::Harness::Claude, String::new()));
    });
    assert_eq!(
        point(cx),
        Err("No reply of this session can be forked from.")
    );
}

pub(super) fn upsert(row: chasm_protocol::TimelineRow) -> chasm_protocol::Op {
    chasm_protocol::Op::Upsert(Box::new(chasm_protocol::Row::Item(row)))
}

pub(super) fn timeline_delta(cx: &mut VisualTestContext, seq: u64, op: chasm_protocol::Op) {
    scope_delta(cx, 1, ScopeId::Main {}, 201, seq, op)
}

pub(super) fn scope_delta(
    cx: &mut VisualTestContext,
    n: u8,
    scope: ScopeId,
    sub: u32,
    seq: u64,
    op: chasm_protocol::Op,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let handle = hub.read_with(cx, |hub, _| {
        hub.handle(&timeline(session(n), scope)).unwrap()
    });
    let delta = chasm_client::Event::Topic {
        handle,
        msg: chasm_protocol::ServerMsg::Delta {
            sub: chasm_protocol::SubId(sub),
            seq,
            ops: vec![op],
        },
    };
    hub.update(cx, |hub, cx| hub.apply_events(vec![delta], cx));
    cx.run_until_parked();
}

/// `session(1)`'s `Live` with an open question request for each of
/// `questions`, given as its options' count and whether several may
/// be chosen.
pub(crate) fn asking(questions: &[(usize, bool)]) -> chasm_protocol::LiveSnapshot {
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

pub(super) fn ask_id() -> RequestId {
    RequestId {
        run: chasm_model::RunSeq(1),
        provider: "ask-1".into(),
    }
}

/// The first chat, active, with its composer focused, showing `live`.
pub(crate) fn asked(
    cx: &mut TestAppContext,
    live: chasm_protocol::LiveSnapshot,
) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(
        cx,
        vec![(1, live), (2, self::live(1, "")), (3, self::live(1, ""))],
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
    cx.run_until_parked();
    (chat, cx)
}

pub(crate) fn approval(provider: &str, command: &str) -> chasm_model::OpenRequest {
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

fn answering(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        Actions::global(cx)
            .read(cx)
            .request_busy(session(1), &ask_id())
    })
}

pub(super) fn picks(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> dock::Picks {
    chat.read_with(cx, |chat, _| {
        chat.picks.get(&ask_id()).cloned().unwrap_or_default()
    })
}

/// `session(1)`'s `Live` with commands `compact` and `commit`, and
/// the agent `Explore`.
fn commanding() -> chasm_protocol::LiveSnapshot {
    use chasm_model::{AgentCommand, CommandKind};
    let command = |kind, name: &str| AgentCommand {
        kind,
        name: name.into(),
        description: Some(format!("{name}'s description")),
        argument_hint: None,
        source: None,
    };
    let state = chasm_model::LiveState {
        commands: vec![
            command(CommandKind::Command, "compact"),
            command(CommandKind::Command, "commit"),
            command(CommandKind::Agent, "Explore"),
        ],
        ..chasm_model::LiveState::default()
    };
    chasm_protocol::LiveSnapshot {
        state,
        ..live(1, "")
    }
}

pub(super) fn text(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> String {
    chat.read_with(cx, |chat, cx| chat.editor.read(cx).text().to_owned())
}

fn menu(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
    chat.read_with(cx, |chat, _| {
        let menu = &chat.completing;
        if !menu.showing() {
            return Vec::new();
        }
        menu.entries
            .iter()
            .enumerate()
            .map(|(ix, e)| {
                let name = match &e.choice {
                    completion::Choice::Command(c) if c.kind == chasm_model::CommandKind::Agent => {
                        c.name.clone()
                    }
                    completion::Choice::Command(c) => format!("/{}", c.name),
                    completion::Choice::File(p) => p.clone(),
                    completion::Choice::Reference(l) => l.reference.name.clone(),
                };
                if menu.chosen() == Some(ix) {
                    format!("[{name}]")
                } else {
                    name
                }
            })
            .collect()
    })
}

pub(super) fn sent(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| Actions::global(cx).read(cx).prompts.all(session(1)).count())
}

/// Whether the menu's Enter sends rather than chooses.
fn enter_sends(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
    chat.read_with(cx, |chat, cx| chat.typed_in_full(cx))
}

/// An attachment store in a temporary home, for pasted texts.
pub(super) fn store(
    cx: &mut VisualTestContext,
) -> (tempfile::TempDir, chasm_core::channel::ChannelPaths) {
    let home = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("dev-attach").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), 501);
    cx.update(|_, cx| attachments::init(paths.clone(), cx));
    (home, paths)
}

pub(super) fn chips(
    chat: &Entity<ChatView>,
    cx: &mut VisualTestContext,
) -> Vec<chasm_model::Attachment> {
    chat.read_with(cx, |chat, cx| chat.draft_attachments(cx))
}

fn picked(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<usize> {
    chat.read_with(cx, |chat, cx| chat.picked(cx))
}

/// Two pasted texts attached to the draft, `one` then `two`.
fn two_chips(
    chat: &Entity<ChatView>,
    cx: &mut VisualTestContext,
) -> (tempfile::TempDir, [chasm_model::Attachment; 2]) {
    let (home, paths) = store(cx);
    let made = ["one", "two"]
        .map(|t| attachments::import(&paths, attachments::Pending::Text(t.into())).unwrap());
    chat.update(cx, |chat, cx| {
        let session = chat.session;
        chat.actions
            .update(cx, |a, cx| a.set_attachments(session, made.to_vec(), cx));
    });
    (home, made)
}

/// The rows after a send of `id`: its row's index, and that the status
/// row ends them and nothing shows in the dock.
fn sent_frame(
    chat: &Entity<ChatView>,
    id: chasm_model::ActionId,
    cx: &mut VisualTestContext,
) -> usize {
    cx.run_until_parked();
    let bubble = cx.debug_bounds("prompt-bubble").unwrap();
    chat.update_in(cx, |chat, window, cx| {
        let origin = bubble
            .origin
            .scale(window.scale_factor())
            .map(|p| p.round());
        let fill = window
            .painted_quads()
            .into_iter()
            .find(|q| q.bounds.origin == origin)
            .expect("painted prompt bubble")
            .background
            .as_solid();
        assert_eq!(
            fill,
            Some(style::panel2().into()),
            "prompt changed brightness"
        );
        assert!(chat.dock(window, cx).is_none(), "the dock showed");
        let key = RowKey::Item(ScopeId::Main {}, ItemId::for_action(id));
        let rows: Vec<&RowKey> = chat.rows.iter().map(|r| &r.key).collect();
        assert_eq!(rows.last(), Some(&&RowKey::Status), "{rows:?}");
        chat.rows
            .iter()
            .position(|r| r.key == key)
            .unwrap_or_else(|| panic!("the prompt's row is missing: {rows:?}"))
    })
}

/// An idle session whose last turn ended as `outcome`, and its
/// transcript: the turn's prompt, then an error notice of `notice_turn`.
fn errored(
    outcome: chasm_model::TurnOutcome,
    notice_turn: Option<chasm_model::TurnId>,
) -> (
    chasm_protocol::LiveSnapshot,
    Vec<chasm_protocol::TimelineRow>,
) {
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    let mut l = live(1, "");
    l.state.last_turn = Some(turn);
    l.state.last_turn_end = Some(chasm_model::TurnEnd {
        turn,
        outcome,
        since_ms: 0,
        at_ms: 1000,
    });
    let mut prompt = reply(0, "", ItemStatus::Complete);
    prompt.item.turn = Some(turn);
    prompt.item.body = ItemBody::UserMessage {
        text: "fix the lexer".into(),
        attachments: Vec::new(),
        action: None,
        source: None,
        steers: None,
    };
    let mut error = reply(1, "", ItemStatus::Complete);
    error.item.turn = notice_turn;
    error.item.body = ItemBody::Notice {
        notice: chasm_model::Notice::Error {
            message: "API Error: 529 overloaded".into(),
        },
    };
    (l, vec![prompt, error])
}

/// `session(1)`'s chat, focused, with `live` and `rows`.
fn transcript(
    cx: &mut TestAppContext,
    live: chasm_protocol::LiveSnapshot,
    rows: Vec<chasm_protocol::TimelineRow>,
) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(
        cx,
        vec![(1, live), (2, self::live(1, "")), (3, self::live(1, ""))],
        0,
    );
    serve_timeline(cx, 1, rows);
    for n in 2..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = chats[0].clone();
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    find::tests::frames(cx);
    (chat, cx)
}

fn sends(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        (SyncHub::global(cx).read(cx).acted().iter())
            .filter_map(|(_, a)| match a {
                chasm_protocol::Action::Send { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    })
}

/// Answers the composer's ask for earlier prompts with `prompts`.
fn list_prompts(chat: &Entity<ChatView>, prompts: &[&str], cx: &mut VisualTestContext) {
    chat.update(cx, |chat, cx| {
        let (req, ..) = chat.recall.asked.clone().expect("prompts asked for");
        let body = Ok(chasm_protocol::FetchBody::PromptHistory {
            prompts: prompts.iter().map(|p| (*p).to_owned()).collect(),
        });
        chat.recall_listed(&crate::sync::Fetched { req, body }, cx);
    });
    cx.run_until_parked();
}

fn asked_prompts(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
    chat.read_with(cx, |chat, _| chat.recall.asked.is_some())
}

fn caret(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> usize {
    chat.read_with(cx, |chat, cx| chat.editor.read(cx).selected_range().start)
}

pub(crate) fn running_live() -> chasm_protocol::LiveSnapshot {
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

fn interrupting(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        Actions::global(cx)
            .read(cx)
            .is_busy(&crate::actions::Busy::Interrupt(session(1)))
    })
}

/// `chat` working in a new directory holding `files`, kept while the
/// returned guard lives.
fn in_files(
    chat: &Entity<ChatView>,
    files: &[&str],
    cx: &mut VisualTestContext,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for f in files {
        let path = dir.path().join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    let cwd = dir.path().to_str().unwrap().to_owned();
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(chasm_model::Harness::Claude, cwd));
    });
    dir
}

fn editor_chips(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<chasm_editor::Chip> {
    chat.read_with(cx, |chat, cx| chat.editor.read(cx).chips().to_vec())
}

fn caret_range(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> std::ops::Range<usize> {
    chat.read_with(cx, |chat, cx| chat.editor.read(cx).selected_range())
}

/// `chat` as a session of `harness`, working in `cwd`.
pub(super) fn facts(harness: chasm_model::Harness, cwd: String) -> Facts {
    Facts {
        harness,
        approvals: chasm_model::ApprovalMode::default(),
        run_approvals: None,
        model: None,
        mode: None,
        effort: None,
        defaults: Default::default(),
        blank: false,
        unprompted: false,
        limit: None,
        role: Default::default(),
        harnesses: Vec::new(),
        other_account: None,
        last_harness: None,
        project: None,
        project_name: None,
        worktree: None,
        place: None,
        cwd,
        worktrees: Vec::new(),
        env_hint_hidden: false,
        setup: None,
        starting: false,
        disk_full: false,
    }
}

/// The follow-up draft as `Actions` holds it.
fn follow_up(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        (Actions::global(cx).read(cx).draft(session(1)))
            .map(|d| d.text().to_owned())
            .unwrap_or_default()
    })
}

/// `session(1)` asking a form, its follow-up draft `draft`.
fn asking_form(draft: &str) -> chasm_protocol::LiveSnapshot {
    let mut live = asking(&[(2, false), (2, true)]);
    live.draft.text = draft.into();
    live
}

/// A Codex session with `draft` as its follow-up, the caret after its
/// fourth byte, then asking a form, whose first question the user has the
/// composer answer.
fn form_over<'a>(
    cx: &'a mut TestAppContext,
    draft: &str,
) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    let (chat, cx) = asked(cx, live(1, draft));
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()));
        chat.editor.update(cx, |e, cx| e.select_range(4..4, cx));
    });
    serve_live(cx, vec![(1, asking_form(draft))], 1);
    chat.update_in(cx, |chat, window, cx| {
        chat.write_own(&ask_id(), 0, window, cx)
    });
    cx.run_until_parked();
    (chat, cx)
}

fn own(chat: &Entity<ChatView>, qi: usize, cx: &mut VisualTestContext) -> String {
    chat.read_with(cx, |chat, _| {
        (chat.forms.get(&ask_id()))
            .and_then(|f| f.own.get(qi))
            .map(|o| o.text.clone())
            .unwrap_or_default()
    })
}

/// Time enough to read a request on screen, and for chasmd to save what was
/// typed before.
fn read_request(cx: &mut VisualTestContext) {
    find::tests::frames(cx);
    cx.executor().advance_clock(SETTLE);
    find::tests::frames(cx);
    save_draft(cx);
}

/// Has chasmd save `session(1)`'s draft. The app sends it when the delay
/// after the last key is over on the real clock, and what is sent while a
/// save is on its way waits for chasmd's answer.
fn save_draft(cx: &mut VisualTestContext) {
    let unsaved = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let actions = Actions::global(cx).read(cx);
            actions.draft(session(1)).is_some_and(|d| !d.settled())
        })
    };
    while unsaved(cx) {
        cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.flush(session(1), cx)));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let (action_id, action) = hub.acted().last().cloned().expect("a save");
            let chasm_protocol::Action::SetDraft { base_rev, .. } = action else {
                panic!("not a save: {action:?}");
            };
            let result = chasm_protocol::ActResult::Done {
                created: None,
                draft_rev: Some(chasm_protocol::DraftRev(base_rev.0 + 1)),
            };
            hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
        });
        find::tests::frames(cx);
    }
}

/// `session(1)` showing `live`, run by `harness`, and once the user had
/// time to read what it asks, `draft` written.
fn asked_of<'a>(
    cx: &'a mut TestAppContext,
    harness: chasm_model::Harness,
    mut live: chasm_protocol::LiveSnapshot,
    draft: &str,
) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    live.draft.text.clear();
    let (chat, cx) = asked(cx, live);
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(harness, String::new()));
        cx.notify();
    });
    read_request(cx);
    write_draft(draft, cx);
    (chat, cx)
}

/// Writes `draft` as `session(1)`'s follow-up, in one go as a paste does.
fn write_draft(draft: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.edited(session(1), draft, cx)));
    cx.run_until_parked();
}

fn acted(cx: &mut VisualTestContext) -> Vec<chasm_protocol::Action> {
    cx.update(|_, cx| {
        let hub = SyncHub::global(cx);
        (hub.read(cx).acted().iter())
            .map(|(_, action)| action.clone())
            .collect()
    })
}

/// The follow-up sent while a card question is open answers it in the
/// user's own words, as its "Something else" row would, instead of
/// going to an agent that waits on the answer.
fn follow_up_answers(cx: &mut TestAppContext, harness: chasm_model::Harness) {
    let live = if harness == chasm_model::Harness::Pi {
        // Pi's text dialog has no options.
        asking(&[(0, false)])
    } else {
        asking(&[(2, false)])
    };
    let (chat, cx) = asked_of(cx, harness, live, "Yes, add it");
    cx.simulate_keystrokes("enter");
    let answers: Vec<_> = (acted(cx).into_iter())
        .filter_map(|action| match action {
            chasm_protocol::Action::Answer { answers, .. } => Some(answers),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 1);
    assert!(answers[0][0].labels.is_empty());
    assert_eq!(answers[0][0].text.as_deref(), Some("Yes, add it"));
    assert_eq!(sent(cx), 0);
    assert_eq!(follow_up(cx), "");
    assert_eq!(text(&chat, cx), "");
}

/// A follow-up sent while an approval is open denies it: Claude takes
/// the text as the denial's feedback, the others get it as a prompt
/// after the denial.
fn follow_up_denies(cx: &mut TestAppContext, harness: chasm_model::Harness) {
    let mut live = live(1, "");
    live.state.open_requests = vec![approval("perm-1", "rm -rf build")];
    let (_chat, cx) = asked_of(cx, harness, live, "use cargo clean");
    cx.simulate_keystrokes("enter");
    let denials: Vec<_> = (acted(cx).into_iter())
        .filter_map(|action| match action {
            chasm_protocol::Action::Deny { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    if harness == chasm_model::Harness::Claude {
        assert_eq!(denials, [Some("use cargo clean".to_owned())]);
        assert_eq!(sent(cx), 0);
    } else {
        assert_eq!(denials, [None]);
        assert_eq!(sent(cx), 1);
    }
    assert_eq!(follow_up(cx), "");
}

/// Longer than a key's pick shows before it answers.
pub(super) const KEY_PICK_TIME: std::time::Duration = std::time::Duration::from_millis(250);

mod attaching;
mod dock_keys;
mod drafting;
mod findings;
mod forms;
mod hashing;
mod history;
mod lifecycle;
mod media;
mod mentioning;
mod on_send;
mod projection;
mod queued_edit;
mod redraws;
mod referring;
mod remote_files;
mod replies;
mod sending;
mod server_files;
mod slash;
mod stopping;
mod tool_cards;
mod watches;
